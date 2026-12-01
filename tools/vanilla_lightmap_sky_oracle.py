#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Extract and verify the pinned 1.21.1 light-map / sky / fog bytecode oracle.

    vanilla_lightmap_sky_oracle.py --verify [--strict] [--allow-missing-oracle]
    vanilla_lightmap_sky_oracle.py --dump
    vanilla_lightmap_sky_oracle.py --json PATH
    vanilla_lightmap_sky_oracle.py --emit-rust-test

Neither `assets/vanilla_graphics_facts_1211.json` nor
`assets/vanilla_world_facts_1211.json` carries the client's light-map table or
its sky/fog arithmetic, so `client-gpu/src/lightmap.rs` was the only authority
for both. This oracle reads the pinned client jar instead and turns the values
back into data with bytecode provenance:

  light_texture     `LightTexture.updateLightTexture` / `getBrightness` /
                    `calculateDarknessScale` / `getDarknessGamma` / `notGamma`:
                    every literal the 16x16 RGBA build uses (sky lift, torch
                    ramp, End tint, grey floor, darken-world tint, Darkness
                    shade) with the class, method, bytecode offset and opcode
                    it came from, plus the ordered opcode window of each
                    equation
  dimension_effects `DimensionSpecialEffects` (the base sunrise ramp,
                    Overworld `getBrightnessDependentFogColor`, End `* 0.15`,
                    Nether identity) and the three subclasses' constructor
                    flags (`forceBrightLightmap`, `constantAmbientLight`,
                    `hasGround`, `cloudLevel`, `SkyType`), joined to the
                    `effects` id each dimension type names
  fog_renderer      `FogRenderer.setupFog` (air / thick air / water / lava /
                    powder snow / blindness / darkness start+end), the `FogType`
                    and `FogMode` enumerations, and `setupColor`'s lava and
                    powder-snow colours plus the 5000 ms water-fog transition
  dimension_types   the jar's own `data/minecraft/dimension_type/*.json`:
                    `ambient_light`, `fixed_time` and `effects`, which is where
                    `DimensionType.ambientLight()` actually comes from
  reference         evaluated 16x16 light-map texels for canonical parameter
                    sets (Overworld noon/midnight/rain/thunder, Nether, End,
                    Night Vision, Darkness) computed from the extracted
                    constants under the extracted equations

`--verify` also compares every extracted value against
`client-gpu/src/lightmap.rs` (the owning module) and prints the
`client-gpu/src/atmosphere.rs` divergences it can prove from bytecode. A
mismatch is exit status 1. `--strict` additionally treats the registered known
divergences as failures, and refuses to degrade when the jar or the mappings
are missing (exit status 2) instead of reporting a partial pass.

Provenance rule: the pins are offsets *into the pinned jar*, never values.
Every number the oracle reports is read out of the class file at that offset,
and the pin only asserts that the instruction there is the one the equation
needs. The jar is pinned by sha1 and the mappings by sha256, so a jar swap
fails before a single pin is read.

This tier owns no artifact and no pin file: the values it reports are the
client jar's own, and none of them is committed. `--dump` prints the facts and
`--json PATH` writes them wherever the caller points it, which is how the
`client-gpu` reference-vector test was generated. `--emit-rust-test` prints the
`#[test]` that pins those vectors, so a regeneration is a diff a reviewer can
read.
"""

import argparse
import hashlib
import io
import json
import math
import os
import re
import struct
import sys
import tempfile
import zipfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from vanilla_graphics_facts import (  # noqa: E402
    INSTRUCTION, METHOD_HEADER, Bytecode, FactsError, Mappings, constant, fail,
    pushed_double, sha256_file)

ROOT = Path(__file__).resolve().parent.parent
EXTRACTOR = "tools/vanilla_lightmap_sky_oracle.py"
EXTRACTOR_VERSION = 1
SCHEMA_FORMAT = 1
MC_VERSION = "1.21.1"
CLIENT_JAR_SHA1 = "30c73b1c5da787909b2f73340419fdf13b9def88"
LIGHTMAP_RS = ROOT / "client-gpu/src/lightmap.rs"
ATMOSPHERE_RS = ROOT / "client-gpu/src/atmosphere.rs"
KERNEL_RS = ROOT / "client-kernel/src/entity_interp.rs"

DEFAULT_JAR = Path(os.environ.get(
    "MEGU_VANILLA_CLIENT_JAR",
    str(Path.home() / ".minecraft/versions/megu-1.21.1/megu-1.21.1.jar")))
DEFAULT_MAPPINGS = Path(os.environ.get(
    "MEGU_VANILLA_MAPPINGS",
    str(Path.home() / ".cache/megu-audit/client-1.21.1.txt")))

# The classes the bytecode tier reads, by official name. Nothing pins an
# obfuscated name here: `resolve_classes` inverts the pinned mappings, so a
# mapping change either resolves or fails closed.
CLASSES = {
    "light_texture": "net.minecraft.client.renderer.LightTexture",
    "dimension_effects": "net.minecraft.client.renderer.DimensionSpecialEffects",
    "dimension_effects_end": "net.minecraft.client.renderer.DimensionSpecialEffects$EndEffects",
    "dimension_effects_nether":
        "net.minecraft.client.renderer.DimensionSpecialEffects$NetherEffects",
    "dimension_effects_overworld":
        "net.minecraft.client.renderer.DimensionSpecialEffects$OverworldEffects",
    "fog_renderer": "net.minecraft.client.renderer.FogRenderer",
    "fog_blindness": "net.minecraft.client.renderer.FogRenderer$BlindnessFogFunction",
    "fog_darkness": "net.minecraft.client.renderer.FogRenderer$DarknessFogFunction",
    "client_level": "net.minecraft.client.multiplayer.ClientLevel",
    "dimension_type": "net.minecraft.world.level.dimension.DimensionType",
    "game_renderer": "net.minecraft.client.renderer.GameRenderer",
    "biome_tags": "net.minecraft.tags.BiomeTags",
    "mth": "net.minecraft.util.Mth",
    "mob_effect_instance": "net.minecraft.world.effect.MobEffectInstance",
    "mob_effects": "net.minecraft.world.effect.MobEffects",
    "native_image": "com.mojang.blaze3d.platform.NativeImage",
    "options": "net.minecraft.client.Options",
    "sky_type": "net.minecraft.client.renderer.DimensionSpecialEffects$SkyType",
}

# The roles whose bytecode this tier disassembles. Every other role in CLASSES
# is only a name-resolution target; `class_chain` still disassembles an ancestor
# on demand when a member is inherited.
BODY_ROLES = (
    "light_texture", "dimension_effects", "dimension_effects_overworld",
    "dimension_effects_nether", "dimension_effects_end", "fog_renderer",
    "fog_blindness", "fog_darkness", "client_level", "game_renderer",
)

DIMENSION_MEMBERS = "data/minecraft/dimension_type/"
DIMENSION_TYPES = ("overworld", "overworld_caves", "the_nether", "the_end")
LIGHT_TEXTURE_SCOPES = ("light_texture.update", "light_texture.get_brightness",
                        "light_texture.not_gamma", "light_texture.darkness_scale",
                        "light_texture.darkness_gamma")
FOG_SCOPES = ("fog_renderer.setup_fog", "fog_blindness.setup", "fog_darkness.setup",
              "fog_renderer.setup_color")

# --- bytecode pins ---------------------------------------------------------

# (offset, opcode, javap literal text, name). The pinned text is what javap
# prints in the instruction's comment; the value that reaches the report is
# read out of the instruction itself.
CONSTANT_PINS = {
    "light_texture.update": (
        "public void a(float)",
        (
            (60, "ldc", "float 0.95f", "sky_lift"),
            (63, "ldc", "float 0.05f", "sky_bias"),
            (215, "ldc", "float 0.35f", "sky_tint_blend"),
            (226, "ldc", "float 1.5f", "flicker_bias"),
            (296, "ldc", "float 0.6f", "ramp_warm_mul"),
            (299, "ldc", "float 0.4f", "ramp_warm_bias"),
            (302, "ldc", "float 0.6f", "ramp_warm2_mul"),
            (305, "ldc", "float 0.4f", "ramp_warm2_bias"),
            (318, "ldc", "float 0.6f", "ramp_blue_mul"),
            (321, "ldc", "float 0.4f", "ramp_blue_bias"),
            (359, "ldc", "float 0.99f", "end_tint_r"),
            (361, "ldc", "float 1.12f", "end_tint_g"),
            (363, "fconst_1", "1.0", "end_tint_b"),
            (367, "ldc", "float 0.25f", "end_blend"),
            (411, "ldc_w", "float 0.75f", "grey_r"),
            (414, "ldc_w", "float 0.75f", "grey_g"),
            (417, "ldc_w", "float 0.75f", "grey_b"),
            (423, "ldc_w", "float 0.04f", "grey_blend"),
            (462, "ldc_w", "float 0.7f", "darken_world_r"),
            (465, "ldc", "float 0.6f", "darken_world_g"),
            (467, "ldc", "float 0.6f", "darken_world_b"),
            (665, "ldc_w", "float 0.75f", "grey_final_r"),
            (677, "ldc_w", "float 0.04f", "grey_final_blend"),
            (691, "ldc_w", "float 255.0f", "byte_scale"),
            (735, "ldc_w", "int -16777216", "alpha_bits"),
        ),
    ),
    "light_texture.get_brightness": (
        "public static float a(dwy, int)",
        (
            (2, "ldc_w", "float 15.0f", "level_scale"),
            (8, "ldc_w", "float 4.0f", "curve_four"),
            (11, "ldc_w", "float 3.0f", "curve_three"),
        ),
    ),
    "light_texture.not_gamma": ("private float c(float)", ()),
    "light_texture.darkness_gamma": ("private float b(float)", ()),
    "light_texture.darkness_scale": (
        "private float a(btn, float, float)",
        (
            (0, "ldc", "float 0.45f", "darkness_shade_scale"),
            (14, "ldc", "float 3.1415927f", "pi_f32"),
            (17, "ldc", "float 0.025f", "darkness_pulse_rate"),
        ),
    ),
    "dimension_effects.sunrise": (
        "public float[] a(float, float)",
        (
            (0, "ldc", "float 0.4f", "sunrise_window"),
            (4, "ldc", "float 6.2831855f", "tau_f32"),
            (10, "fconst_0", "0.0", "sunrise_window_zero"),
            (14, "ldc", "float -0.0f", "sunrise_zero"),
            (20, "ldc", "float -0.4f", "sunrise_low"),
            (28, "ldc", "float 0.4f", "sunrise_high"),
            (39, "ldc", "float 0.4f", "sunrise_span"),
            (42, "ldc", "float 0.5f", "sunrise_half"),
            (45, "ldc", "float 0.5f", "sunrise_half_bias"),
            (54, "ldc", "float 3.1415927f", "pi_f32"),
            (61, "ldc", "float 0.99f", "sunrise_alpha_gain"),
            (81, "ldc", "float 0.3f", "sunrise_red_mul"),
            (84, "ldc", "float 0.7f", "sunrise_red_bias"),
            (98, "ldc", "float 0.7f", "sunrise_green_mul"),
            (101, "ldc", "float 0.2f", "sunrise_green_bias"),
            (117, "ldc", "float 0.2f", "sunrise_blue"),
        ),
    ),
    "dimension_effects_overworld.fog_color": (
        "public exc a(exc, float)",
        (
            (2, "ldc", "float 0.94f", "overworld_fog_mul"),
            (5, "ldc", "float 0.06f", "overworld_fog_bias"),
            (10, "ldc", "float 0.94f", "overworld_fog_mul_g"),
            (13, "ldc", "float 0.06f", "overworld_fog_bias_g"),
            (18, "ldc", "float 0.91f", "overworld_fog_mul_b"),
            (21, "ldc", "float 0.09f", "overworld_fog_bias_b"),
        ),
    ),
    "dimension_effects_end.fog_color": (
        "public exc a(exc, float)",
        ((1, "ldc2_w", "double 0.15000000596046448d", "end_fog_scale"),),
    ),
    "fog_renderer.setup_fog": (
        "public static void a(ffy, ger$d, float, boolean, float)",
        (
            (49, "ldc_w", "float -8.0f", "fog_wide_start"),
            (58, "ldc", "float 0.5f", "fog_wide_end_scale"),
            (97, "ldc_w", "float 5.0f", "lava_fire_resistance_end"),
            (108, "ldc", "float 0.25f", "lava_default_start"),
            (115, "fconst_1", "1.0", "lava_default_end"),
            (140, "ldc_w", "float -8.0f", "powder_wide_start"),
            (149, "ldc", "float 0.5f", "powder_wide_end_scale"),
            (160, "fconst_0", "0.0", "powder_start"),
            (166, "fconst_2", "2.0", "powder_end"),
            (233, "ldc_w", "float -8.0f", "water_start"),
            (241, "ldc_w", "float 96.0f", "water_end"),
            (268, "ldc", "float 0.25f", "water_vision_floor"),
            (316, "ldc_w", "float 0.85f", "water_closer_fog_scale"),
            (357, "ldc_w", "float 0.05f", "thick_fog_start_scale"),
            (367, "ldc_w", "float 192.0f", "thick_fog_end_cap"),
            (373, "ldc", "float 0.5f", "thick_fog_end_scale"),
            (391, "fconst_0", "0.0", "air_start"),
            (413, "ldc_w", "float 10.0f", "air_terrain_divisor"),
            (417, "ldc_w", "float 4.0f", "air_terrain_min"),
            (420, "ldc_w", "float 64.0f", "air_terrain_max"),
        ),
    ),
    "fog_blindness.setup": (
        "public void a(ger$c, btn, brz, float, float)",
        (
            (7, "ldc", "float 5.0f", "blindness_infinite_end"),
            (18, "ldc", "float 20.0f", "blindness_tick_divisor"),
            (26, "ldc", "float 5.0f", "blindness_end"),
            (51, "ldc", "float 0.8f", "blindness_sky_end_scale"),
            (63, "ldc", "float 0.25f", "blindness_terrain_start_scale"),
        ),
    ),
    "fog_darkness.setup": (
        "public void a(ger$c, btn, brz, float, float)",
        (
            (9, "ldc", "float 15.0f", "darkness_fog_end"),
            (33, "ldc", "float 0.75f", "darkness_terrain_start_scale"),
        ),
    ),
    "fog_renderer.setup_color": (
        "public static void a(ffy, float, fzf, int, float)",
        (
            (145, "ldc", "float 5000.0f", "biome_fog_transition_ms"),
            (196, "ldc", "float 255.0f", "fog_byte_scale"),
            (273, "ldc", "float 0.6f", "lava_fog_r"),
            (278, "ldc", "float 0.1f", "lava_fog_g"),
            (283, "fconst_0", "0.0", "lava_fog_b"),
            (304, "ldc", "float 0.623f", "powder_fog_r"),
            (309, "ldc", "float 0.734f", "powder_fog_g"),
            (314, "ldc", "float 0.785f", "powder_fog_b"),
            (341, "ldc", "float 0.25f", "render_distance_floor"),
            (343, "ldc", "float 0.75f", "render_distance_gain"),
            (348, "ldc", "float 32.0f", "render_distance_divisor"),
            (358, "ldc2_w", "double 0.25d", "render_distance_exponent"),
            (408, "ldc", "float 6.2831855f", "tau_f32"),
            (416, "ldc", "float 0.5f", "daylight_bias"),
            (518, "ldc", "float -1.0f", "sun_axis_dawn"),
            (971, "ldc_w", "float 0.7f", "darken_world_r"),
            (993, "ldc", "float 0.6f", "darken_world_g"),
            (1014, "ldc", "float 0.6f", "darken_world_b"),
        ),
    ),
    "game_renderer.night_vision": (
        "public static float a(btn, float)",
        (
            (20, "ldc_w", "float 0.7f", "night_vision_base"),
            (30, "ldc_w", "float 3.1415927f", "pi_f32"),
            (34, "ldc_w", "float 0.2f", "night_vision_rate"),
            (41, "ldc_w", "float 0.3f", "night_vision_amplitude"),
        ),
    ),
    "client_level.sky_darken": (
        "public float g(float)",
        (
            (8, "ldc_w", "float 6.2831855f", "tau_f32"),
            (17, "ldc_w", "float 0.2f", "sky_darken_bias"),
            (41, "ldc_w", "float 5.0f", "weather_dim"),
            (45, "ldc_w", "float 16.0f", "weather_denominator"),
            (59, "ldc_w", "float 5.0f", "thunder_dim"),
            (63, "ldc_w", "float 16.0f", "thunder_denominator"),
            (71, "ldc_w", "float 0.8f", "sky_darken_gain"),
            (75, "ldc_w", "float 0.2f", "sky_darken_floor"),
        ),
    ),
}

# (offset, opcode, class role, member name). The target is resolved through the
# pinned mappings and compared by official name, so no obfuscated name is
# hardcoded and a mapping drift fails closed.
MEMBER_PINS = {
    "light_texture.update": (
        "public void a(float)",
        (
            (42, "invokevirtual", "client_level", "getSkyDarken"),
            (47, "invokevirtual", "client_level", "getSkyFlashTime"),
            (75, "invokevirtual", "options", "darknessEffectScale"),
            (110, "invokevirtual", "light_texture", "calculateDarknessScale"),
            (137, "getstatic", "mob_effects", "NIGHT_VISION"),
            (154, "invokestatic", "game_renderer", "getNightVisionScale"),
            (176, "getstatic", "mob_effects", "CONDUIT_POWER"),
            (261, "invokevirtual", "client_level", "dimensionType"),
            (343, "invokevirtual", "dimension_effects", "forceBrightLightmap"),
            (435, "invokevirtual", "game_renderer", "getDarkenWorldAmount"),
            (592, "invokevirtual", "options", "gamma"),
            (616, "invokevirtual", "light_texture", "notGamma"),
            (753, "invokevirtual", "native_image", "setPixelRGBA"),
        ),
    ),
    "light_texture.get_brightness": (
        "public static float a(dwy, int)",
        (
            (20, "invokevirtual", "dimension_type", "ambientLight"),
            (25, "invokestatic", "mth", "lerp"),
        ),
    ),
    "light_texture.darkness_gamma": (
        "private float b(float)",
        (
            (7, "getstatic", "mob_effects", "DARKNESS"),
            (27, "invokevirtual", "mob_effect_instance", "getBlendFactor"),
        ),
    ),
    "light_texture.darkness_scale": (
        "private float a(btn, float, float)",
        (
            (8, "getfield", "living_entity", "tickCount"),
            (20, "invokestatic", "mth", "cos"),
        ),
    ),
    "dimension_effects.sunrise": (
        "public float[] a(float, float)",
        (
            (7, "invokestatic", "mth", "cos"),
            (57, "invokestatic", "mth", "sin"),
        ),
    ),
    "fog_renderer.setup_fog": (
        "public static void a(ffy, ger$d, float, boolean, float)",
        (
            (41, "invokevirtual", "net.minecraft.world.entity.Entity", "isSpectator"),
            (80, "getstatic", "mob_effects", "FIRE_RESISTANCE"),
            (272, "invokevirtual", "local_player", "getWaterVision"),
            (292, "invokevirtual", "level", "getBiome"),
            (299, "getstatic", "biome_tags", "HAS_CLOSER_WATER_FOG"),
        ),
    ),
    "fog_renderer.setup_color": (
        "public static void a(ffy, float, fzf, int, float)",
        (
            (507, "invokevirtual", "client_level", "getSunAngle"),
            (510, "invokestatic", "mth", "sin"),
            (573, "invokevirtual", "client_level", "getTimeOfDay"),
            (577, "invokevirtual", "dimension_effects", "getSunriseColor"),
        ),
    ),
    "game_renderer.night_vision": (
        "public static float a(btn, float)",
        (
            (1, "getstatic", "mob_effects", "NIGHT_VISION"),
            (38, "invokestatic", "mth", "sin"),
        ),
    ),
    "client_level.sky_darken": (
        "public float g(float)",
        (
            (2, "invokevirtual", "client_level", "getTimeOfDay"),
            (12, "invokestatic", "mth", "cos"),
            (26, "invokestatic", "mth", "clamp"),
            (38, "invokevirtual", "client_level", "getRainLevel"),
            (56, "invokevirtual", "client_level", "getThunderLevel"),
        ),
    ),
}

# Roles whose official class name is not in CLASSES (they are only pinned as
# the owner of one member reference).
EXTRA_OWNER_ROLES = {
    "level": "net.minecraft.world.level.Level",
    "living_entity": "net.minecraft.world.entity.LivingEntity",
    "local_player": "net.minecraft.client.player.LocalPlayer",
}

# Ordered opcode windows: the equation, as the JVM executes it.
SHAPE_PINS = {
    ("light_texture.update", "sky_brightness"): """
        40 aload_2 41 fconst_1 42 invokevirtual 45 fstore_3 46 aload_2 47 invokevirtual
        50 ifle 53 fconst_1 54 fstore 56 goto 59 fload_3 60 ldc 62 fmul 63 ldc 65 fadd
        66 fstore
    """,
    ("light_texture.update", "sky_tint"): """
        195 new 198 dup 199 fload_3 200 fload_3 201 fconst_1 202 invokespecial
        205 new 208 dup 209 fconst_1 210 fconst_1 211 fconst_1 212 invokespecial
        215 ldc 217 invokevirtual 220 astore 222 aload_0 223 getfield 226 ldc 228 fadd
        229 fstore
    """,
    ("light_texture.update", "texel_ramp"): """
        288 fload 290 fstore 292 fload 294 fload 296 ldc 298 fmul 299 ldc 301 fadd
        302 ldc 304 fmul 305 ldc 307 fadd 308 fmul 309 fstore 311 fload 313 fload
        315 fload 317 fmul 318 ldc 320 fmul 321 ldc 323 fadd 324 fmul 325 fstore
    """,
    ("light_texture.update", "end_constant_tint"): """
        353 aload 355 new 358 dup 359 ldc 361 ldc 363 fconst_1 364 invokespecial
        367 ldc 369 invokevirtual 372 pop 373 aload 375 invokestatic 378 goto
    """,
    ("light_texture.update", "sky_term_and_grey"): """
        381 new 384 dup 385 aload 387 invokespecial 390 fload 392 invokevirtual
        395 astore 397 aload 399 aload 401 invokevirtual 404 pop 405 aload 407 new
        410 dup 411 ldc_w 414 ldc_w 417 ldc_w 420 invokespecial 423 ldc_w
        426 invokevirtual 429 pop
    """,
    ("light_texture.update", "darken_world"): """
        430 aload_0 431 getfield 434 fload_1 435 invokevirtual 438 fconst_0 439 fcmpl
        440 ifle 443 aload_0 444 getfield 447 fload_1 448 invokevirtual 451 fstore
        453 new 456 dup 457 aload 459 invokespecial 462 ldc_w 465 ldc 467 ldc
        469 invokevirtual 472 astore 474 aload 476 aload 478 fload 480 invokevirtual
        483 pop
    """,
    ("light_texture.update", "night_vision"): """
        484 fload 486 fconst_0 487 fcmpl 488 ifle 491 aload 493 invokevirtual 496 aload
        498 invokevirtual 501 aload 503 invokevirtual 506 invokestatic 509 invokestatic
        512 fstore 514 fload 516 fconst_1 517 fcmpg 518 ifge 521 fconst_1 522 fload
        524 fdiv 525 fstore 527 new 530 dup 531 aload 533 invokespecial 536 fload
        538 invokevirtual 541 astore 543 aload 545 aload 547 fload 549 invokevirtual
        552 pop
    """,
    ("light_texture.update", "darkness_shade_and_clamp"): """
        553 iload 555 ifne 558 fload 560 fconst_0 561 fcmpl 562 ifle 565 aload 567 fload
        569 fneg 570 fload 572 fneg 573 fload 575 fneg 576 invokevirtual 579 pop
        580 aload 582 invokestatic
    """,
    ("light_texture.update", "not_gamma"): """
        585 aload_0 586 getfield 589 getfield 592 invokevirtual 595 invokevirtual
        598 checkcast 601 invokevirtual 604 fstore 606 new 609 dup 610 aload_0
        611 aload 613 getfield 616 invokevirtual 619 aload_0 620 aload 622 getfield
        625 invokevirtual 628 aload_0 629 aload 631 getfield 634 invokevirtual
        637 invokespecial 640 astore 642 aload 644 aload 646 fconst_0 647 fload
        649 fload 651 fsub 652 invokestatic 655 invokevirtual 658 pop
    """,
    ("light_texture.update", "final_grey_and_scale"): """
        659 aload 661 new 664 dup 665 ldc_w 668 ldc_w 671 ldc_w 674 invokespecial
        677 ldc_w 680 invokevirtual 683 pop 684 aload 686 invokestatic 689 aload
        691 ldc_w 694 invokevirtual 697 pop
    """,
    ("light_texture.update", "pack_pixel"): """
        698 sipush 701 istore 703 aload 705 invokevirtual 708 f2i 709 istore 711 aload
        713 invokevirtual 716 f2i 717 istore 719 aload 721 invokevirtual 724 f2i
        725 istore 727 aload_0 728 getfield 731 iload 733 iload 735 ldc_w 738 iload
        740 bipush 742 ishl 743 ior 744 iload 746 bipush 748 ishl 749 ior 750 iload
        752 ior 753 invokevirtual
    """,
    ("light_texture.get_brightness", "curve"): """
        0 iload_1 1 i2f 2 ldc_w 5 fdiv 6 fstore_2 7 fload_2 8 ldc_w 11 ldc_w 14 fload_2
        15 fmul 16 fsub 17 fdiv 18 fstore_3 19 aload_0 20 invokevirtual 23 fload_3
        24 fconst_1 25 invokestatic 28 freturn
    """,
    ("light_texture.not_gamma", "gamma_curve"): """
        0 fconst_1 1 fload_1 2 fsub 3 fstore_2 4 fconst_1 5 fload_2 6 fload_2 7 fmul
        8 fload_2 9 fmul 10 fload_2 11 fmul 12 fsub 13 freturn
    """,
    ("light_texture.darkness_scale", "cosine_gate"): """
        0 ldc 2 fload_2 3 fmul 4 fstore 6 fconst_0 7 aload_1 8 getfield 11 i2f 12 fload_3
        13 fsub 14 ldc 16 fmul 17 ldc 19 fmul 20 invokestatic 23 fload 25 fmul
        26 invokestatic 29 freturn
    """,
    ("dimension_effects.sunrise", "window"): """
        0 ldc 2 fstore_3 3 fload_1 4 ldc 6 fmul 7 invokestatic 10 fconst_0 11 fsub
        12 fstore 14 ldc 16 fstore 18 fload 20 ldc 22 fcmpl 23 iflt 26 fload 28 ldc
        30 fcmpg 31 ifgt
    """,
    ("dimension_effects.sunrise", "ramp"): """
        34 fload 36 ldc 38 fsub 39 ldc 41 fdiv 42 ldc 44 fmul 45 ldc 47 fadd
        48 fstore 50 fconst_1 51 fconst_1 52 fload 54 ldc 56 fmul 57 invokestatic
        60 fsub 61 ldc 63 fmul 64 fsub 65 fstore 67 fload 69 fload 71 fmul 72 fstore
    """,
    ("dimension_effects.sunrise", "write"): """
        74 aload_0 75 getfield 78 iconst_0 79 fload 81 ldc 83 fmul 84 ldc 86 fadd
        87 fastore 88 aload_0 89 getfield 92 iconst_1 93 fload 95 fload 97 fmul
        98 ldc 100 fmul 101 ldc 103 fadd 104 fastore 105 aload_0 106 getfield
        109 iconst_2 110 fload 112 fload 114 fmul 115 fconst_0 116 fmul 117 ldc
        119 fadd 120 fastore 121 aload_0 122 getfield 125 iconst_3 126 fload
        128 fastore 129 aload_0 130 getfield 133 areturn
    """,
    ("fog_renderer.setup_fog", "lava"): """
        31 aload 33 getstatic 36 if_acmpne 39 aload 41 invokevirtual 44 ifeq 47 aload
        49 ldc_w 52 putfield 55 aload 57 fload_2 58 ldc 60 fmul 61 putfield 64 goto
        67 aload 69 instanceof 72 ifeq 75 aload 77 checkcast 80 getstatic
        83 invokevirtual 86 ifeq 89 aload 91 fconst_0 92 putfield 95 aload 97 ldc_w
        100 putfield 103 goto 106 aload 108 ldc 110 putfield 113 aload 115 fconst_1
        116 putfield 119 goto
    """,
    ("fog_renderer.setup_fog", "powder_snow"): """
        122 aload 124 getstatic 127 if_acmpne 130 aload 132 invokevirtual 135 ifeq
        138 aload 140 ldc_w 143 putfield 146 aload 148 fload_2 149 ldc 151 fmul
        152 putfield 155 goto 158 aload 160 fconst_0 161 putfield 164 aload 166 fconst_2
        167 putfield 170 goto
    """,
    ("fog_renderer.setup_fog", "water"): """
        223 aload 225 getstatic 228 if_acmpne 231 aload 233 ldc_w 236 putfield 239 aload
        241 ldc_w 244 putfield 247 aload 249 instanceof 252 ifeq 255 aload 257 checkcast
        260 astore 262 aload 264 dup 265 getfield 268 ldc 270 aload 272 invokevirtual
        275 invokestatic 278 fmul 279 putfield 282 aload 284 invokevirtual 287 aload
        289 invokevirtual 292 invokevirtual 295 astore 297 aload 299 getstatic
        302 invokeinterface 307 ifeq 310 aload 312 dup 313 getfield 316 ldc_w 319 fmul
        320 putfield 323 aload 325 getfield 328 fload_2 329 fcmpl 330 ifle 333 aload
        335 fload_2 336 putfield 339 aload 341 getstatic 344 putfield 347 goto
    """,
    ("fog_renderer.setup_fog", "air"): """
        350 iload_3 351 ifeq 354 aload 356 fload_2 357 ldc_w 360 fmul 361 putfield
        364 aload 366 fload_2 367 ldc_w 370 invokestatic 373 ldc 375 fmul 376 putfield
        379 goto 382 aload_1 383 getstatic 386 if_acmpne 389 aload 391 fconst_0
        392 putfield 395 aload 397 fload_2 398 putfield 401 aload 403 getstatic
        406 putfield 409 goto 412 fload_2 413 ldc_w 416 fdiv 417 ldc_w 420 ldc_w
        423 invokestatic 426 fstore 428 aload 430 fload_2 431 fload 433 fsub
        434 putfield 437 aload 439 fload_2 440 putfield 443 aload 445 getstatic
        448 putfield
    """,
    ("fog_renderer.setup_fog", "apply"): """
        451 aload 453 getfield 456 invokestatic 459 aload 461 getfield 464 invokestatic
        467 aload 469 getfield 472 invokestatic 475 return
    """,
    ("fog_blindness.setup", "factor"): """
        0 aload_3 1 invokevirtual 4 ifeq 7 ldc 9 goto 12 fconst_1 13 aload_3
        14 invokevirtual 17 i2f 18 ldc 20 fdiv 21 invokestatic 24 fload 26 ldc
        28 invokestatic 31 fstore
    """,
    ("fog_blindness.setup", "mode"): """
        33 aload_1 34 getfield 37 getstatic 40 if_acmpne 43 aload_1 44 fconst_0
        45 putfield 48 aload_1 49 fload 51 ldc 53 fmul 54 putfield 57 goto 60 aload_1
        61 fload 63 ldc 65 fmul 66 putfield 69 aload_1 70 fload 72 putfield 75 return
    """,
    ("fog_darkness.setup", "end"): """
        0 aload_3 1 aload_2 2 fload 4 invokevirtual 7 fload 9 ldc 11 invokestatic
        14 fstore
    """,
    ("fog_darkness.setup", "mode"): """
        16 aload_1 17 aload_1 18 getfield 21 getstatic 24 if_acmpne 27 fconst_0
        28 goto 31 fload 33 ldc 35 fmul 36 putfield 39 aload_1 40 fload 42 putfield
        45 return
    """,
    ("fog_renderer.setup_color", "water_transition"): """
        341 ldc 343 ldc 345 iload_3 346 i2f 347 fmul 348 ldc 350 fdiv 351 fadd 352 fstore
    """,
    ("fog_renderer.setup_color", "lava"): """
        265 aload 267 getstatic 270 if_acmpne 273 ldc 275 putstatic 278 ldc 280 putstatic
        283 fconst_0 284 putstatic 287 ldc2_w 290 putstatic 293 goto
    """,
    ("fog_renderer.setup_color", "powder_snow"): """
        296 aload 298 getstatic 301 if_acmpne 304 ldc 306 putstatic 309 ldc 311 putstatic
        314 ldc 316 putstatic 319 ldc2_w 322 putstatic 325 getstatic 328 getstatic
        331 getstatic 334 fconst_0 335 invokestatic 338 goto
    """,
    ("fog_renderer.setup_color", "sun_axis"): """
        500 iload_3 501 iconst_4 502 if_icmplt 505 aload_2 506 fload_1 507 invokevirtual
        510 invokestatic 513 fconst_0 514 fcmpl 515 ifle 518 ldc 520 goto 523 fconst_1
        524 fstore
    """,
    ("fog_renderer.setup_color", "sunrise_blend"): """
        567 aload_2 568 invokevirtual 571 aload_2 572 fload_1 573 invokevirtual
        576 fload_1 577 invokevirtual 580 astore 582 aload 584 ifnull 587 fload
        589 aload 591 iconst_3 592 faload 593 fmul 594 fstore 596 getstatic
        599 fconst_1 600 fload 602 fsub 603 fmul 604 aload 606 iconst_0 607 faload
        608 fload 610 fmul 611 fadd 612 putstatic
    """,
    ("fog_renderer.setup_color", "darken_world"): """
        953 fload 955 fconst_0 956 fcmpl 957 ifle 960 getstatic 963 fconst_1
        964 fload 966 fsub 967 fmul 968 getstatic 971 ldc_w 974 fmul 975 fload
        977 fmul 978 fadd 979 putstatic
    """,
    ("fog_renderer.setup_color", "night_vision"): """
        1110 getstatic 1113 fconst_0 1114 fcmpl 1115 ifeq 1118 getstatic 1121 fconst_0
        1122 fcmpl 1123 ifeq 1126 getstatic 1129 fconst_0 1130 fcmpl 1131 ifeq
        1134 fconst_1 1135 getstatic 1138 fdiv 1139 fconst_1 1140 getstatic 1143 fdiv
        1144 fconst_1 1145 getstatic 1148 fdiv 1149 invokestatic 1152 invokestatic
        1155 fstore 1157 getstatic 1160 fconst_1 1161 fload 1163 fsub 1164 fmul
        1165 getstatic 1168 fload 1170 fmul 1171 fload 1173 fmul 1174 fadd 1175 putstatic
    """,
    ("client_level.sky_darken", "weather"): """
        0 aload_0 1 fload_1 2 invokevirtual 5 fstore_2 6 fconst_1 7 fload_2 8 ldc_w
        11 fmul 12 invokestatic 15 fconst_2 16 fmul 17 ldc_w 20 fadd 21 fsub
        22 fstore_3 23 fload_3 24 fconst_0 25 fconst_1 26 invokestatic 29 fstore_3
        30 fconst_1 31 fload_3 32 fsub 33 fstore_3 34 fload_3 35 fconst_1 36 aload_0
        37 fload_1 38 invokevirtual 41 ldc_w 44 fmul 45 ldc_w 48 fdiv 49 fsub 50 fmul
        51 fstore_3 52 fload_3 53 fconst_1 54 aload_0 55 fload_1 56 invokevirtual
        59 ldc_w 62 fmul 63 ldc_w 66 fdiv 67 fsub 68 fmul 69 fstore_3 70 fload_3
        71 ldc_w 74 fmul 75 ldc_w 78 fadd 79 freturn
    """,
}

# Divergences that are already understood and registered. `--verify` prints
# them; `--strict` fails on them. Each names the vanilla owner, the Megu owner
# and why it cannot be fixed inside this oracle's lane.
KNOWN_DIVERGENCES = (
    {
        "id": "end-ambient-light",
        "constant": "END_AMBIENT_LIGHT",
        "megu_value": 0.25,
        "vanilla": "data/minecraft/dimension_type/the_end.json ambient_light = 0.0 "
                   "(the server jar agrees); LightTexture.getBrightness reads "
                   "DimensionType.ambientLight()",
        "megu": "client-gpu/src/lightmap.rs END_AMBIENT_LIGHT = 0.25, and "
                "client-gpu/tests/sky_atmosphere_tests.rs pins the 0.25 floor",
        "why": "the dimension floor is a datapack fact, not a constant: it has to "
               "travel from the dimension_type registry (src/worldgen.rs "
               "DimensionSpec.ambient_light) through the session to the light-map "
               "key. Replacing the literal here would only pin another invented "
               "number, and its assertion lives in another lane's test file",
    },
)

# --- extraction ------------------------------------------------------------

def resolve_classes(mappings):
    """{role: obf} for every class this tier reads, from the mappings alone."""
    by_name = {named: obf for obf, named in mappings.classes.items()}
    resolved = {}
    for role, named in CLASSES.items():
        obf = by_name.get(named)
        if obf is None:
            fail(f"pinned mappings do not name {named}")
        resolved[role] = obf
    return resolved


def disassemble(bytecode, obf):
    """javap `-p -c -constants` text -> {signature: [(offset, opcode, operand)]}.

    `vanilla_graphics_facts.parse_methods` drops the offsets; the pins here are
    offsets into the pinned class file, so this tier keeps them.
    """
    methods = {}
    lines = bytecode.text(obf).splitlines()
    index = 0
    while index < len(lines):
        header = METHOD_HEADER.match(lines[index])
        if not header or index + 1 >= len(lines) or lines[index + 1].strip() != "Code:":
            index += 1
            continue
        signature = header.group("signature").strip()
        body = []
        index += 2
        while index < len(lines):
            match = INSTRUCTION.match(lines[index])
            if not match:
                if not lines[index].strip():
                    index += 1
                    continue
                break
            body.append((int(match.group("offset")), match.group("opcode"),
                         (match.group("operand") or "").strip()))
            index += 1
        if signature in methods:
            fail(f"javap printed method {signature} twice in {obf}")
        methods[signature] = body
    if not methods:
        fail(f"javap printed no code for {obf}")
    return methods


def method_body(bodies, signature, scope):
    body = bodies.get(signature)
    if body is None:
        simple = signature.split("(")[0].split()[-1]
        hints = sorted(sig for sig in bodies
                       if sig.split("(")[0].split()[-1] == simple)
        fail(f"{scope}: no method {signature} in the pinned class "
             f"(siblings: {hints})")
    return body


def instruction_at(body, offset, scope):
    for instruction in body:
        if instruction[0] == offset:
            return instruction
    fail(f"{scope}: no instruction at bytecode offset {offset}")


def literal_value(instruction):
    """The typed constant one instruction pushes: ("float"|"int"|"double", v)."""
    opcode, operand = instruction[1], instruction[2]
    if opcode in ("fconst_0", "fconst_1", "fconst_2"):
        return "float", float(opcode[-1])
    if opcode in ("dconst_0", "dconst_1"):
        return "double", float(opcode[-1])
    if opcode.startswith("iconst_"):
        return "int", -1 if opcode == "iconst_m1" else int(opcode[-1])
    if opcode in ("bipush", "sipush"):
        digits = operand.split()[0] if operand else ""
        if not re.fullmatch(r"-?\d+", digits):
            fail(f"{opcode} at {instruction[0]} is not a small int: {operand}")
        return "int", int(digits)
    if opcode == "ldc2_w":
        value = pushed_double((opcode, operand))
        if value is None:
            fail(f"{opcode} at {instruction[0]} is not a double: {operand}")
        return "double", value
    kind, value = constant(operand)
    if kind is None:
        fail(f"{opcode} at {instruction[0]} is not a constant: {operand}")
    return kind, value


def f32(value):
    """Round to IEEE-754 binary32, the width the JVM and Rust both compute in."""
    return struct.unpack("<f", struct.pack("<f", float(value)))[0]


def f32_bits(value):
    return struct.unpack("<I", struct.pack("<f", float(value)))[0]


def same_constant(expected, actual):
    """Exact comparison of one extracted constant against a pinned literal."""
    kind, actual_value = actual[0], actual[1]
    if kind == "float":
        return f32_bits(actual_value) == f32_bits(float(expected))
    if kind == "double":
        return struct.pack("<d", float(actual_value)) == struct.pack("<d", float(expected))
    return int(actual_value) == int(expected)


def extract_constants(bodies, scope, pins, signature, klass):
    rows = {}
    for offset, opcode, text, name in pins:
        instruction = instruction_at(bodies, offset, scope)
        if instruction[1] != opcode:
            fail(f"{scope}: offset {offset} is {instruction[1]}, pinned {opcode}")
        if opcode.startswith("ldc") and text not in instruction[2]:
            fail(f"{scope}: offset {offset} literal is {instruction[2]!r}, "
                 f"pinned {text!r}")
        kind, value = literal_value(instruction)
        if name in rows:
            if not same_constant(rows[name]["value"], (kind, value)):
                fail(f"{scope}: {name} is pinned twice with different values")
            rows[name]["also_at"] = sorted(set(rows[name].get("also_at", []) + [offset]))
            continue
        rows[name] = {"value": value, "literal": f"{kind} {text}", "offset": offset,
                      "opcode": opcode, "class": klass, "method": signature}
    return rows


def class_parents(bytecode, obf):
    """The superclass and interfaces javap prints in the class header."""
    for line in bytecode.text(obf).splitlines():
        if not line.rstrip().endswith("{") or not re.search(r"\b(class|interface)\b", line):
            continue
        parents = []
        match = re.search(r"\bextends ([^{]+?)(?:\s+implements\s|\s*\{)", line)
        if match:
            parents += [part.strip() for part in match.group(1).split(",")]
        match = re.search(r"\bimplements ([^{]+)", line)
        if match:
            parents += [part.strip() for part in match.group(1).split(",")]
        return [parent for parent in parents
                if bytecode.jar.has(parent + ".class")]
    return []


def class_chain(bytecode, obf):
    """`obf` plus its superclasses and interfaces, from the class headers.

    A member javap attributes to the receiver is often declared on an ancestor
    (`ClientLevel.dimensionType` comes from `Level`, `getTimeOfDay` from
    `LevelTimeAccess`), and the descriptor alone is ambiguous across the jar.
    """
    if obf is None:
        return ()
    chain = []
    queue = [obf]
    while queue:
        current = queue.pop(0)
        if current in chain or not bytecode.jar.has(current + ".class"):
            continue
        chain.append(current)
        queue.extend(class_parents(bytecode, current))
    return tuple(chain)


def member_target(mappings, instruction, current, bytecode):
    """Resolve a field/method instruction to (official class, member name).

    javap drops the owner when it is the class being disassembled, so `current`
    supplies it then, exactly like `vanilla_graphics_facts.field_ref`.
    """
    opcode, operand = instruction[1], instruction[2]
    if opcode.startswith("get") or opcode.startswith("put"):
        match = re.search(r"// Field (?:([\w$]+)\.)?([\w$]+):", operand)
        if not match:
            fail(f"unreadable field reference: {operand}")
        owner, name = match.group(1) or current, match.group(2)
        return mappings.named_class(owner), resolve_field(
            mappings, owner, name, class_chain(bytecode, owner))
    match = re.search(
        r"// (?:Interface)?Method (?:([\w$]+)\.)?([\w$]+):(\([^)]*\)\S+)", operand)
    if not match:
        fail(f"unreadable method reference: {operand}")
    owner, name, descriptor = match.group(1) or current, match.group(2), match.group(3)
    return mappings.named_class(owner), resolve_overload(
        mappings, owner, name, descriptor, class_chain(bytecode, owner))


def resolve_field(mappings, owner, obf, chain):
    """The official name of a field declared on `owner` or an ancestor.

    Field obfuscated names are reused across unrelated classes (`ai` alone
    names forty different fields), so a global lookup would guess. The class
    file's own `extends` chain narrows it to the declaration site.
    """
    for candidate in chain:
        names = sorted(set(mappings.fields.get(candidate, {}).get(obf, [])))
        if len(names) == 1:
            return names[0]
        if len(names) > 1:
            fail(f"mapping names {candidate}.{obf} more than once: {names}")
    fail(f"mapping has no field {owner}.{obf} on the class or its ancestors {chain}")


def resolve_overload(mappings, owner, obf, descriptor, chain):
    """The official name of `(obf, descriptor)`, declared or inherited.

    `Mappings.overload_name` only reads the members a class declares, and javap
    prints the *receiver* class (for example `ClientLevel.dimensionType`, which
    is declared by `Level`), so the class's own ancestor chain is searched and
    the descriptor must still be unambiguous on every link it passes.
    """
    for candidate in chain:
        names = sorted(mappings.descriptor_names(candidate, obf, descriptor))
        if len(names) == 1:
            return names[0]
        if len(names) > 1:
            fail(f"descriptor {descriptor} of {candidate}.{obf} names several "
                 f"members: {names}")
    fail(f"descriptor {descriptor} of {owner}.{obf} is not on the class or its "
         f"ancestors {chain}")


def expected_class(role):
    if role in CLASSES:
        return CLASSES[role]
    if role in EXTRA_OWNER_ROLES:
        return EXTRA_OWNER_ROLES[role]
    return role


def extract_members(mappings, bodies, scope, pins, current, bytecode):
    rows = []
    for offset, opcode, role, member in pins:
        instruction = instruction_at(bodies, offset, scope)
        if instruction[1] != opcode:
            fail(f"{scope}: offset {offset} is {instruction[1]}, pinned {opcode}")
        owner, named = member_target(mappings, instruction, current, bytecode)
        if owner != expected_class(role):
            fail(f"{scope}: offset {offset} reads {owner}, pinned {expected_class(role)}")
        if named != member:
            fail(f"{scope}: offset {offset} names {named}, pinned {member}")
        rows.append({"offset": offset, "opcode": opcode, "class": owner,
                     "member": named})
    return rows


def parse_shape(text):
    tokens = text.split()
    if len(tokens) % 2:
        fail(f"a shape pin has an odd token count: {text!r}")
    return [(int(tokens[i]), tokens[i + 1]) for i in range(0, len(tokens), 2)]


def verify_shape(body, scope, name, shape):
    by_offset = {instruction[0]: instruction[1] for instruction in body}
    for offset, opcode in shape:
        actual = by_offset.get(offset)
        if actual is None:
            fail(f"{scope}/{name}: no instruction at offset {offset}")
        if actual != opcode:
            fail(f"{scope}/{name}: offset {offset} is {actual}, pinned {opcode}")


# --- dimension types -------------------------------------------------------

def dimension_types(jar):
    """The jar's own dimension_type JSON: ambient light, fixed time, effects."""
    rows = {}
    for name in DIMENSION_TYPES:
        member = DIMENSION_MEMBERS + name + ".json"
        if not jar.has(member):
            fail(f"client jar has no {member}")
        data = jar.json(member)
        for key in ("ambient_light", "effects"):
            if key not in data:
                fail(f"{member} has no {key}")
        rows[name] = {
            "ambient_light": data["ambient_light"],
            "fixed_time": data.get("fixed_time"),
            "effects": data["effects"],
            "has_skylight": data.get("has_skylight"),
            "has_ceiling": data.get("has_ceiling"),
            "natural": data.get("natural"),
            "source": member,
        }
    return rows


def effects_registry(bytecode, classes, mappings):
    """`DimensionSpecialEffects.<clinit>`: effects id -> serving subclass."""
    methods = bytecode.methods(classes["dimension_effects"])
    # The registrations sit in the static-initialiser lambda, which proguard
    # renames to a plain single-letter member, so the bodies are selected by the
    # effect subclasses they allocate rather than by name.
    entries = list(methods.values())
    if not entries:
        fail("DimensionSpecialEffects has no code")
    rows = {}
    pending = None
    for opcode, operand in [instruction for body in entries for instruction in body]:
        if opcode == "getstatic":
            field = re.search(r"// Field (?:([\w$]+)\.)?([\w$]+):", operand)
            if field:
                owner = field.group(1) or classes["dimension_effects"]
                pending = mappings.named_field(owner, field.group(2))
        elif opcode == "new":
            match = re.search(r"// class ([\w$/]+)$", operand)
            if match and pending is not None:
                rows.setdefault(pending, match.group(1))
                pending = None
    resolved = {}
    by_obf = {obf: named for obf, named in mappings.classes.items()}
    for role in ("dimension_effects_overworld", "dimension_effects_nether",
                 "dimension_effects_end"):
        short = by_obf[classes[role]].rsplit(".", 1)[-1].split("$")[-1]
        for key, obf in rows.items():
            if obf == classes[role]:
                resolved[key] = short
    if not resolved:
        fail("DimensionSpecialEffects.<clinit> names no effects subclass")
    return resolved


def constructor_row(bodies, obf, role, mappings, current, bytecode):
    """The constructor's flags, in the order `DimensionSpecialEffects.<init>` takes."""
    signature = next((sig for sig in bodies
                      if sig.endswith("()") and sig.split("(")[0].split()[-1] == obf),
                     None)
    if signature is None:
        fail(f"{role}: no constructor")
    floats = []
    ints = []
    sky_type = None
    sky_type_owner = None
    for instruction in bodies[signature]:
        if instruction[1] in ("ldc", "ldc_w", "ldc2_w") or \
                instruction[1].startswith("fconst"):
            kind, value = literal_value(instruction)
            if kind == "float":
                floats.append(value)
        elif instruction[1].startswith("iconst_"):
            ints.append(literal_value(instruction)[1])
        elif instruction[1] == "getstatic" and sky_type is None:
            match = re.search(r"// Field (?:([\w$]+)\.)?([\w$]+):", instruction[2])
            if match:
                sky_type_owner = match.group(1) or current
                sky_type = match.group(2)
    if len(ints) < 3:
        fail(f"{role}: constructor does not set three booleans: {signature}")
    cloud = floats[0] if floats else None
    if cloud is not None and not math.isfinite(cloud):
        cloud = None
    sky_type_name = None
    if sky_type is not None:
        sky_type_name = resolve_field(
            mappings, sky_type_owner, sky_type,
            class_chain(bytecode, sky_type_owner))
    return {
        "constructor": signature,
        "cloud_level": cloud,
        "has_ground": bool(ints[0]),
        "sky_type": sky_type_name,
        "force_bright_lightmap": bool(ints[1]),
        "constant_ambient_light": bool(ints[2]),
    }


# --- the reference evaluator ----------------------------------------------

def get_brightness(values, ambient_light, light_level):
    """`LightTexture.getBrightness` in JVM order (`gey.a(dwy,I)` 0..28)."""
    level = f32(f32(light_level) / values["level_scale"])
    curve = f32(level / f32(values["curve_four"] - f32(values["curve_three"] * level)))
    return f32(curve + f32(ambient_light * f32(1.0 - curve)))


def gamma_curve(value):
    """`LightTexture.notGamma` (`gey.c(F)` 0..13): `1 - (1 - x)^4`."""
    inverse = f32(1.0 - value)
    return f32(1.0 - f32(f32(f32(inverse * inverse) * inverse) * inverse))


def sky_brightness(values, sky_darken, sky_flash):
    """`updateLightTexture` 40..66: `skyDarken * 0.95 + 0.05`, `1.0` on a flash."""
    if sky_flash:
        return 1.0
    return f32(f32(sky_darken * values["sky_lift"]) + values["sky_bias"])


def lightmap_rgb(values, params, block_light, sky_light):
    """One texel, in the JVM's float order (`updateLightTexture` 243..697)."""
    sky_term = f32(get_brightness(values, params["ambient_light"], sky_light)
                   * sky_brightness(values, params["sky_darken"], params["sky_flash"]))
    flicker = f32(params["block_flicker"] + values["flicker_bias"])
    ramp = f32(get_brightness(values, params["ambient_light"], block_light) * flicker)
    red = ramp
    green = f32(ramp * f32(f32(f32(ramp * values["ramp_warm_mul"])
                                + values["ramp_warm_bias"]) * values["ramp_warm2_mul"]
                            + values["ramp_warm2_bias"]))
    blue = f32(ramp * f32(f32(f32(ramp * ramp) * values["ramp_blue_mul"])
                          + values["ramp_blue_bias"]))
    color = [red, green, blue]
    if params["force_bright_lightmap"]:
        tint = [values["end_tint_r"], values["end_tint_g"], values["end_tint_b"]]
        color = [clamp01(f32(c + f32(f32(t - c) * values["end_blend"])))
                 for c, t in zip(color, tint)]
    else:
        tint = [f32(s + f32(f32(1.0 - s) * values["sky_tint_blend"]))
                for s in (params["sky_darken"], params["sky_darken"], 1.0)]
        color = [f32(c + f32(t * sky_term)) for c, t in zip(color, tint)]
        color = [lerp_grey(c, values["grey_r"], values["grey_blend"]) for c in color]
        darken = params["darken_world"]
        if darken > 0.0:
            dimmed = [f32(c * t) for c, t in zip(
                color, (values["darken_world_r"], values["darken_world_g"],
                        values["darken_world_b"]))]
            color = [f32(c + f32(f32(d - c) * darken)) for c, d in zip(color, dimmed)]
    night_vision = params["night_vision_factor"]
    if night_vision > 0.0:
        brightest = max(color)
        if brightest < 1.0:
            scale = f32(1.0 / brightest)
            normalized = [f32(c * scale) for c in color]
            color = [f32(c + f32(f32(n - c) * night_vision))
                     for c, n in zip(color, normalized)]
    if not params["force_bright_lightmap"]:
        shade = darkness_shade(values, params)
        if shade > 0.0:
            color = [f32(c - shade) for c in color]
        color = [clamp01(c) for c in color]
    gamma = params["gamma"]
    weight = max(0.0, f32(gamma - params["darkness_factor"]))
    curved = [gamma_curve(c) for c in color]
    color = [f32(c + f32(f32(n - c) * weight)) for c, n in zip(color, curved)]
    color = [lerp_grey(c, values["grey_final_r"], values["grey_final_blend"])
             for c in color]
    return [clamp01(c) for c in color]


def clamp01(value):
    if not math.isfinite(value):
        return 0.0
    return min(1.0, max(0.0, value))


def lerp_grey(channel, grey, blend):
    return f32(channel + f32(f32(grey - channel) * blend))


def darkness_shade(values, params):
    """`calculateDarknessScale` * the blend already folded in (`gey.a(btn,FF)`)."""
    pulse = params["darkness_pulse"]
    return max(0.0, f32(f32(values["darkness_shade_scale"]
                            * params["darkness_factor"]) * pulse))


def srgb_to_linear(channel):
    if channel <= 0.04045:
        return f32(channel / 12.92)
    return f32(f32(f32(channel + 0.055) / 1.055) ** 2.4)


def vanilla_gamma_bytes(rgb):
    """The byte vanilla stores: `(int)(channel * 255)`, truncated."""
    return [min(255, max(0, int(c * 255.0))) for c in rgb]


def stored_linear_bytes(rgb):
    """The byte `client-gpu` stores: `round(srgb_to_linear(c) * 255)`, half up."""
    out = []
    for channel in rgb:
        scaled = f32(srgb_to_linear(channel) * 255.0)
        out.append(min(255, max(0, int(math.floor(scaled + 0.5)))))
    return out


def round_trip_gamma(stored):
    """The display value a stored linear byte encodes, back in gamma codes."""
    channel = f32(stored / 255.0)
    if channel <= 0.0031308:
        encoded = f32(channel * 12.92)
    else:
        encoded = f32(f32(1.055 * f32(channel ** (1.0 / 2.4))) - 0.055)
    return encoded * 255.0


def vanilla_time_of_day(day_time):
    """`DimensionType.timeOfDay(long)` (`dwy.a(J)F`), the 1.21.1 easing."""
    phase = day_time / 24000.0 - 0.25
    phase = phase - math.floor(phase)
    eased = 0.5 - math.cos(phase * math.pi) / 2.0
    return f32((phase * 2.0 + eased) / 3.0)


def sky_darken(values, day_time, rain_level, thunder_level):
    """`ClientLevel.getSkyDarken` (`fzf.g(F)` 0..79)."""
    time_of_day = vanilla_time_of_day(day_time)
    brightness = f32(1.0 - f32(f32(math.cos(f32(f32(time_of_day * values["tau_f32"])))
                                   * 2.0) + values["sky_darken_bias"]))
    brightness = clamp01(brightness)
    brightness = f32(1.0 - brightness)
    rain = clamp01(rain_level)
    thunder = clamp01(thunder_level)
    brightness = f32(brightness * f32(
        1.0 - f32(f32(rain * values["weather_dim"]) / values["weather_denominator"])))
    brightness = f32(brightness * f32(
        1.0 - f32(f32(thunder * values["thunder_dim"]) / values["thunder_denominator"])))
    return f32(f32(brightness * values["sky_darken_gain"]) + values["sky_darken_floor"])


def parameter_sets(values, dimensions):
    """Canonical parameter sets, keyed to the jar's own dimension types."""
    overworld = dimensions["overworld"]
    nether = dimensions["the_nether"]
    end = dimensions["the_end"]
    base = {
        "sky_flash": False,
        "block_flicker": 0.0,
        "gamma": 0.5,
        "night_vision_factor": 0.0,
        "darkness_factor": 0.0,
        "darkness_pulse": 0.0,
        "darken_world": 0.0,
    }

    def row(name, description, ambient, force_bright, day_time, rain, thunder, **extra):
        params = dict(base)
        params.update({
            "ambient_light": ambient,
            "force_bright_lightmap": force_bright,
            "sky_darken": sky_darken(values, day_time, rain, thunder),
        })
        params.update(extra)
        return {"name": name, "description": description, "params": params,
                "clock": {"day_time": day_time, "rain": rain, "thunder": thunder}}

    return [
        row("overworld_noon", "Overworld, day time 6000, clear",
            overworld["ambient_light"], False, 6000, 0.0, 0.0),
        row("overworld_midnight", "Overworld, day time 18000, clear",
            overworld["ambient_light"], False, 18000, 0.0, 0.0),
        row("overworld_rain", "Overworld, day time 6000, rain 1.0",
            overworld["ambient_light"], False, 6000, 1.0, 0.0),
        row("overworld_thunder", "Overworld, day time 6000, rain and thunder 1.0",
            overworld["ambient_light"], False, 6000, 1.0, 1.0),
        row("nether", "Nether, fixed time 18000, clear", nether["ambient_light"],
            False, nether["fixed_time"], 0.0, 0.0),
        row("end", "The End, fixed time 6000, forceBrightLightmap",
            end["ambient_light"], True, end["fixed_time"], 0.0, 0.0),
        row("overworld_night_vision", "Overworld midnight with Night Vision 1.0",
            overworld["ambient_light"], False, 18000, 0.0, 0.0,
            night_vision_factor=1.0),
        row("overworld_darkness", "Overworld noon with a fully blended Darkness effect",
            overworld["ambient_light"], False, 6000, 0.0, 0.0,
            darkness_factor=1.0, darkness_pulse=1.0),
    ]


def texel_samples():
    """The texels the reference vectors cover: corners, warm mid ramp, mixed."""
    return ((0, 0), (0, 15), (7, 0), (15, 0), (4, 9))


def reference_vectors(values, dimensions):
    rows = []
    for entry in parameter_sets(values, dimensions):
        texels = []
        for block, sky in texel_samples():
            rgb = lightmap_rgb(values, entry["params"], block, sky)
            stored = stored_linear_bytes(rgb)
            texels.append({
                "block_light": block,
                "sky_light": sky,
                "rgb": rgb,
                "vanilla_rgba": vanilla_gamma_bytes(rgb) + [255],
                "stored_rgba": stored + [255],
                "round_trip_gamma": [round_trip_gamma(value) for value in stored],
            })
        rows.append({"name": entry["name"], "description": entry["description"],
                     "params": entry["params"], "clock": entry["clock"],
                     "texels": texels})
    return rows


def stored_margin(channel):
    """How far the linear byte's pre-round value sits from a .5 boundary."""
    scaled = f32(srgb_to_linear(channel) * 255.0)
    return abs(scaled - math.floor(scaled) - 0.5)


def validate_reference(rows):
    """The reference table must be monotone, finite and quantisation-honest."""
    for entry in rows:
        for texel in entry["texels"]:
            rgb = texel["rgb"]
            if not all(math.isfinite(channel) for channel in rgb):
                fail(f"reference {entry['name']} ({texel['block_light']},"
                     f"{texel['sky_light']}) is not finite")
            if not all(0.0 <= channel <= 1.0 for channel in rgb):
                fail(f"reference {entry['name']} ({texel['block_light']},"
                     f"{texel['sky_light']}) left the unit cube")
            # The Rust pin compares bytes exactly, so the pre-round value must
            # not sit near a rounding boundary where an f32 `powf` ulp could
            # flip the byte between this evaluator and Rust. The smallest margin
            # in the table is 1.25e-3 codes; an f32 ulp at that magnitude is
            # ~3e-5 codes, and a numpy.float32 `**` cross-check agrees on every
            # byte, so the bound holds with two orders of magnitude to spare.
            for channel in rgb:
                margin = stored_margin(channel)
                if margin < 1.0e-3:
                    fail(f"reference {entry['name']} ({texel['block_light']},"
                         f"{texel['sky_light']}) channel {channel!r} sits "
                         f"{margin:.4f} codes from a rounding boundary")
            for channel, vanilla, stored, displayed in zip(
                    range(3), texel["vanilla_rgba"], texel["stored_rgba"],
                    texel["round_trip_gamma"]):
                # The linear byte costs half a linear code (times the OETF slope)
                # plus vanilla's truncation of up to one display code; anything
                # beyond that bound is a wrong transfer function, not storage.
                slope = abs(round_trip_gamma(stored + 1) - round_trip_gamma(stored))
                tolerance = 1.25 + 0.5 * slope
                if abs(displayed - vanilla) > tolerance:
                    fail(f"reference {entry['name']} ({texel['block_light']},"
                         f"{texel['sky_light']}) channel {channel} displays "
                         f"{displayed:.2f} for a vanilla byte of {vanilla}")
        by_texel = {(texel["block_light"], texel["sky_light"]): texel
                    for texel in entry["texels"]}
        if (15, 0) in by_texel and (7, 0) in by_texel:
            if by_texel[(15, 0)]["rgb"][0] < by_texel[(7, 0)]["rgb"][0]:
                fail(f"reference {entry['name']}: block light is not monotone")
        if (0, 15) in by_texel and (0, 0) in by_texel:
            if by_texel[(0, 15)]["rgb"][2] < by_texel[(0, 0)]["rgb"][2] - 1.0e-6:
                fail(f"reference {entry['name']}: sky light does not brighten blue")


# --- fog and sunrise reference tables -------------------------------------

def fog_table(values, render_distance):
    """`FogRenderer.setupFog` for one view distance, from the pinned constants."""
    view = max(render_distance, 32.0)
    terrain_near = min(max(view / values["air_terrain_divisor"],
                           values["air_terrain_min"]), values["air_terrain_max"])
    rows = [
        {"kind": "air", "mode": "terrain", "start": view - terrain_near, "end": view},
        {"kind": "air", "mode": "sky", "start": values["air_start"], "end": view},
        {"kind": "air", "mode": "thick_terrain",
         "start": view * values["thick_fog_start_scale"],
         "end": min(view, values["thick_fog_end_cap"]) * values["thick_fog_end_scale"]},
        {"kind": "water", "mode": "terrain", "start": values["water_start"],
         "end": min(values["water_end"], view)},
        {"kind": "water", "mode": "terrain_vision_floor",
         "start": values["water_start"],
         "end": min(values["water_end"] * values["water_vision_floor"], view)},
        {"kind": "lava", "mode": "terrain", "start": values["lava_default_start"],
         "end": values["lava_default_end"]},
        {"kind": "lava", "mode": "spectator", "start": values["fog_wide_start"],
         "end": view * values["fog_wide_end_scale"]},
        {"kind": "lava", "mode": "fire_resistance", "start": values["air_start"],
         "end": values["lava_fire_resistance_end"]},
        {"kind": "powder_snow", "mode": "terrain", "start": values["powder_start"],
         "end": values["powder_end"]},
        {"kind": "powder_snow", "mode": "spectator",
         "start": values["powder_wide_start"],
         "end": view * values["powder_wide_end_scale"]},
        {"kind": "blindness", "mode": "terrain",
         "start": values["blindness_end"] * values["blindness_terrain_start_scale"],
         "end": values["blindness_end"]},
        {"kind": "blindness", "mode": "sky", "start": values["air_start"],
         "end": values["blindness_end"] * values["blindness_sky_end_scale"]},
        {"kind": "darkness", "mode": "terrain",
         "start": values["darkness_fog_end"] * values["darkness_terrain_start_scale"],
         "end": values["darkness_fog_end"]},
        {"kind": "darkness", "mode": "sky", "start": values["air_start"],
         "end": values["darkness_fog_end"]},
    ]
    for row in rows:
        row["render_distance"] = view
    return rows


def fog_colors(values):
    return {
        "lava": [values["lava_fog_r"], values["lava_fog_g"], values["lava_fog_b"]],
        "powder_snow": [values["powder_fog_r"], values["powder_fog_g"],
                        values["powder_fog_b"]],
        "water_transition_ms": values["biome_fog_transition_ms"],
    }


def sunrise_table(values):
    """`DimensionSpecialEffects.getSunriseColor` across the day, from bytecode."""
    rows = []
    for ticks in range(0, 24000, 1000):
        time_of_day = vanilla_time_of_day(ticks)
        g = f32(math.cos(f32(f32(time_of_day * values["tau_f32"])))
                - values["sunrise_window_zero"])
        if not (values["sunrise_low"] <= g <= values["sunrise_high"]):
            rows.append({"ticks": ticks, "time_of_day": time_of_day, "rgba": None})
            continue
        i = f32(f32(f32(f32(g - values["sunrise_zero"]) / values["sunrise_span"])
                    * values["sunrise_half"]) + values["sunrise_half_bias"])
        alpha = f32(1.0 - f32(f32(1.0 - math.sin(f32(i * values["pi_f32"])))
                              * values["sunrise_alpha_gain"]))
        alpha = f32(alpha * alpha)
        rows.append({
            "ticks": ticks,
            "time_of_day": time_of_day,
            "rgba": [f32(f32(i * values["sunrise_red_mul"]) + values["sunrise_red_bias"]),
                     f32(f32(f32(i * i) * values["sunrise_green_mul"])
                         + values["sunrise_green_bias"]),
                     values["sunrise_blue"], alpha],
        })
    return rows


# --- the Rust owner -------------------------------------------------------

def rust_constants(source):
    """`const NAME: f32 = ...;` / `[f32; 3] = [..]` from one Rust source file."""
    scalars = {}
    vectors = {}
    for match in re.finditer(r"(?m)^\s*(?:pub )?const ([A-Z0-9_]+): f32 = ([^;]+);", source):
        scalars[match.group(1)] = float(match.group(2).strip().rstrip("f"))
    for match in re.finditer(
            r"(?m)^\s*(?:pub )?const ([A-Z0-9_]+): \[f32; 3\] = \[([^\]]+)\];", source):
        body = match.group(2).strip()
        repeat = re.fullmatch(r"([^;]+);\s*(\d+)", body)
        if repeat:
            vectors[match.group(1)] = [float(repeat.group(1).strip().rstrip("f"))] * int(
                repeat.group(2))
            continue
        values = [part.strip().rstrip("f") for part in body.split(",")]
        if len(values) == 1:
            values = values * 3
        vectors[match.group(1)] = [float(value) for value in values]
    return scalars, vectors


def rust_function_body(source, name):
    """The body of `fn name(...)` by brace matching, or None."""
    match = re.search(r"(?m)^\s*(?:pub )?fn " + re.escape(name) + r"\(", source)
    if not match:
        return None
    start = source.find("{", match.end())
    if start < 0:
        return None
    depth = 0
    for index in range(start, len(source)):
        if source[index] == "{":
            depth += 1
        elif source[index] == "}":
            depth -= 1
            if depth == 0:
                return source[start:index + 1]
    return None


def normalize(source):
    """Collapse whitespace so a landmark survives rustfmt's line breaking."""
    collapsed = re.sub(r"\s+", " ", source).strip()
    collapsed = re.sub(r"\(\s+", "(", collapsed)
    collapsed = re.sub(r"\s+\)", ")", collapsed)
    return re.sub(r",\s*\)", ")", collapsed)


def strip_line_comments(source):
    return "\n".join(line.split("//", 1)[0] for line in source.splitlines())


# Landmarks that pin the light-map equations to the bytecode windows they port.
EQUATION_LANDMARKS = (
    ("light_curve", "l / (4.0 - 3.0 * l)"),
    ("get_brightness", "curve + ambient * (1.0 - curve)"),
    ("gamma_curve", "1.0 - inverse * inverse * inverse * inverse"),
    ("darkness_pulse", "(phase * std::f32::consts::PI * 0.025).cos().max(0.0)"),
    ("night_vision_scale", "0.7 + 0.3 * (remaining * std::f32::consts::PI * 0.2).sin()"),
    ("sky_brightness", "level(self.sky_darken) * 0.95 + 0.05"),
    ("flicker_scale", "(flicker + 1.5).max(0.0)"),
    ("darkness_shade", "(0.45 * self.darkness_amount() * pulse).max(0.0)"),
    ("lightmap_rgb", "get_brightness(params.ambient_light, sky_light) * sky_brightness"),
    ("lightmap_rgb",
     "get_brightness(params.ambient_light, block_light) * params.flicker_scale()"),
    ("lightmap_rgb", "let green = ramp * ((ramp * 0.6 + 0.4) * 0.6 + 0.4);"),
    ("lightmap_rgb", "let blue = ramp * (ramp * ramp * 0.6 + 0.4);"),
    ("lightmap_rgb", "[sky_darken, sky_darken, 1.0], [1.0; 3], 0.35"),
    ("lightmap_rgb",
     "color = clamp3(lerp3(color, END_CONSTANT_AMBIENT_TINT, END_CONSTANT_AMBIENT_BLEND))"),
    ("lightmap_rgb", "color[0] + sky_tint[0] * sky_term"),
    ("lightmap_rgb", "lerp3(color, LIGHTMAP_GREY, LIGHTMAP_GREY_BLEND)"),
    ("lightmap_rgb", "color[0] * DARKEN_WORLD_TINT[0]"),
    ("lightmap_rgb", "let weight = (gamma - params.darkness_amount()).max(0.0);"),
    ("lightmap_rgb", "lerp3(color, curved, weight)"),
    ("lightmap_rgb", "clamp3(lerp3(color, LIGHTMAP_GREY, LIGHTMAP_GREY_BLEND))"),
    ("lightmap_rgba", "srgb_to_linear(rgb[0]) * 255.0).round() as u8"),
)

# Literals a light-map texel may legitimately involve. Anything else inside
# `lightmap_rgb` is an invented weight; the guard fails closed on it.
ALLOWED_RGB_LITERALS = {
    0.0, 1.0, 3.0, 4.0, 15.0, 255.0,
    0.95, 0.05, 0.35, 1.5, 0.6, 0.4, 0.99, 1.12, 0.25, 0.75, 0.04, 0.7, 0.45,
}


def numeric_literals(body):
    """Plain decimal literals in one function body, comments stripped."""
    literals = set()
    for match in re.finditer(r"(?<![\w.:])(\d+\.\d+)(?:f32)?", strip_line_comments(body)):
        literals.add(float(match.group(1)))
    return literals


def registered_mismatch(constant, actual):
    """The known-divergence entry that owns this value, if any."""
    for entry in KNOWN_DIVERGENCES:
        if entry.get("constant") == constant and \
                f32_bits(entry["megu_value"]) == f32_bits(actual):
            return entry
    return None


def check_lightmap_rust(source, facts):
    """Compare every extracted light-map value against client-gpu/src/lightmap.rs."""
    problems = []
    scalars, vectors = rust_constants(source)
    values = facts["light_texture"]["values"]

    def want_scalar(name, expected, why):
        if name not in scalars:
            problems.append(f"lightmap.rs: constant {name} is missing ({why})")
        elif f32_bits(scalars[name]) != f32_bits(expected):
            # A registered divergence is debt the ledger already owns; it is
            # printed by --verify and fails --strict, but it is not a second
            # finding when the value is exactly the registered one.
            if registered_mismatch(name, scalars[name]) is None:
                problems.append(
                    f"lightmap.rs: {name} = {scalars[name]!r}, bytecode/datapack "
                    f"says {expected!r} ({why})")

    def want_vector(name, expected, why):
        if name not in vectors:
            problems.append(f"lightmap.rs: constant {name} is missing ({why})")
        elif [f32_bits(v) for v in vectors[name]] != [f32_bits(v) for v in expected]:
            problems.append(
                f"lightmap.rs: {name} = {vectors[name]!r}, bytecode says {expected!r} ({why})")

    want_vector("END_CONSTANT_AMBIENT_TINT",
                [values["end_tint_r"], values["end_tint_g"], values["end_tint_b"]],
                "updateLightTexture 359..363 lerp target")
    want_scalar("END_CONSTANT_AMBIENT_BLEND", values["end_blend"],
                "updateLightTexture 367 lerp delta")
    want_vector("LIGHTMAP_GREY", [values["grey_r"], values["grey_g"], values["grey_b"]],
                "updateLightTexture 411..417 and 665..671 lerp target")
    want_scalar("LIGHTMAP_GREY_BLEND", values["grey_blend"],
                "updateLightTexture 423 and 677 lerp delta")
    want_vector("DARKEN_WORLD_TINT",
                [values["darken_world_r"], values["darken_world_g"],
                 values["darken_world_b"]], "updateLightTexture 462..467 mul")

    dimensions = facts["dimension_types"]
    for name, dimension in (("OVERWORLD_AMBIENT_LIGHT", "overworld"),
                            ("NETHER_AMBIENT_LIGHT", "the_nether"),
                            ("END_AMBIENT_LIGHT", "the_end")):
        want_scalar(name, dimensions[dimension]["ambient_light"],
                    dimensions[dimension]["source"])

    # The dimension predicates are the DimensionSpecialEffects constructor
    # booleans, not a hand table.
    effects = facts["dimension_effects"]["dimensions"]
    for function, flag, kind in (
            ("dimension_force_bright_lightmap", "force_bright_lightmap", "2"),
            ("dimension_constant_ambient_light", "constant_ambient_light", "1")):
        body = rust_function_body(source, function)
        if body is None:
            problems.append(f"lightmap.rs: fn {function} is missing")
            continue
        for label in ("overworld", "nether", "end"):
            if not effects[label][flag]:
                continue
            if f"dimension_kind == {kind}" not in normalize(body):
                problems.append(
                    f"lightmap.rs: fn {function} no longer returns true for "
                    f"dimension kind {kind} ({label} {flag} = True)")

    for function, landmark in EQUATION_LANDMARKS:
        body = rust_function_body(source, function)
        if body is None:
            problems.append(f"lightmap.rs: fn {function} is missing")
            continue
        if normalize(landmark) not in normalize(body):
            problems.append(f"lightmap.rs: fn {function} lost the equation {landmark!r}")

    body = rust_function_body(source, "lightmap_rgb")
    if body is not None:
        extra = sorted(numeric_literals(body) - ALLOWED_RGB_LITERALS)
        if extra:
            problems.append(
                f"lightmap.rs: lightmap_rgb carries literals with no bytecode "
                f"owner: {extra}")

    body = rust_function_body(source, "vanilla_sky_darken")
    if body is not None:
        normalized = normalize(body)
        for landmark in ("1.0 - ((time_of_day * std::f32::consts::TAU).cos() * 2.0 + 0.2)",
                         "rain * 5.0 / 16.0", "thunder * 5.0 / 16.0",
                         "brightness * 0.8 + 0.2"):
            if landmark not in normalized:
                problems.append(
                    f"lightmap.rs: vanilla_sky_darken lost the equation {landmark!r}")
        if "vanilla_time_of_day" not in normalized:
            problems.append(
                "lightmap.rs: vanilla_sky_darken does not start from "
                "DimensionType.timeOfDay (ClientLevel.getSkyDarken -> "
                "LevelTimeAccess.getTimeOfDay -> DimensionType.timeOfDay), so the "
                "day curve is not vanilla")
    return problems


# Divergences this oracle can prove and that live in files outside the lane that
# owns `lightmap.rs`; printed by `--verify`, never edited here.
ATMOSPHERE_CHECKS = (
    ("client-gpu/src/atmosphere.rs: vanilla_sunrise_color negates the cosine "
     "(`let g = -(time_of_day * TAU).cos()`), bytecode computes "
     "`g = Mth.cos(timeOfDay * TAU) - 0.0f` (geo.a(FF) offsets 3..12). Window "
     "membership is symmetric so the current test still passes, but the ramp "
     "index is mirrored: at day time 0 it reads 0.22 instead of 0.78, which is "
     "a different dawn/dusk RGB.",
     r"let g = -\(time_of_day \* std::f32::consts::TAU\)\.cos\(\);"),
    ("client-gpu/src/atmosphere.rs: the Lava fog override paints "
     "`fog_rgb: [0.6, 0.14, 0.02]`; FogRenderer.setupColor writes "
     "(0.6, 0.1, 0.0) (ger.a(ffy,F,fzf,I,F) offsets 273..284).",
     r"fog_rgb: \[0\.6, 0\.14, 0\.02\]"),
    ("client-gpu/src/atmosphere.rs: the PowderSnow fog override paints "
     "`fog_rgb: [0.78, 0.88, 0.96]`; FogRenderer.setupColor writes "
     "(0.623, 0.734, 0.785) (offsets 304..316).",
     r"fog_rgb: \[0\.78, 0\.88, 0\.96\]"),
)

# The two sunrise-cosine spellings this oracle can judge: the bytecode form and
# the known mirrored one. A third spelling would silently drop the finding, so
# that case is reported instead.
SUNRISE_KNOWN_FORMS = (
    r"let g = \(time_of_day \* std::f32::consts::TAU\)\.cos\(\);",
    r"let g = -\(time_of_day \* std::f32::consts::TAU\)\.cos\(\);",
)


def check_atmosphere_rust(source):
    findings = [message for message, pattern in ATMOSPHERE_CHECKS
                if re.search(pattern, source)]
    if not any(re.search(pattern, source) for pattern in SUNRISE_KNOWN_FORMS):
        findings.append(
            "client-gpu/src/atmosphere.rs: vanilla_sunrise_color's cosine term is "
            "neither the bytecode form (`Mth.cos(timeOfDay * TAU)`) nor the known "
            "mirrored form, so this oracle can no longer judge it")
    return findings


KERNEL_LANDMARKS = (
    ("air terrain band `view - clamp(view / 10, 4, 64)`",
     r"view - \(view / {air_terrain_divisor}\)\.clamp\({air_terrain_min}, {air_terrain_max}\)"),
    ("thick air `(view * 0.05, min(view, 192) * 0.5)`",
     r"\(view \* {thick_fog_start_scale}, view\.min\({thick_fog_end_cap}\) \* {thick_fog_end_scale}\)"),
    ("water end `96 * vision * breathing`",
     r"{water_end} \* vision \* breathing"),
    ("water vision floor `clamp(0.25, 1.0)`",
     r"clamp\({water_vision_floor}, {lava_default_end}\)"),
    ("lava `(0.25, 1.0)`", r"\({lava_default_start}, {lava_default_end}\)"),
    ("spectator wide `(-8, view * 0.5)`", r"\(-8\.0, view \* 0\.5\)"),
    ("powder snow `(0.0, 2.0)`", r"\({powder_start}, {powder_end}\)"),
    ("blindness terrain `(end * 0.25, end)`",
     r"\(end \* {blindness_terrain_start_scale}, end\)"),
    ("darkness terrain `(end * 0.75, end)`",
     r"\(end \* {darkness_terrain_start_scale}, end\)"),
)


def check_kernel_rust(source, values):
    """Advisory comparison of `megu_kernel`'s fog table with the bytecode one."""
    findings = []
    numbers = {name: f32_literal(value) for name, value in values.items()}
    for label, template in KERNEL_LANDMARKS:
        if not re.search(template.format(**numbers), source):
            findings.append(
                f"client-kernel/src/entity_interp.rs does not match the bytecode "
                f"fog table for {label} (FogRenderer.setupFog 31..448)")
    # `0.85` is the `BiomeTags.HAS_CLOSER_WATER_FOG` factor, not water breathing.
    if re.search(r"if water_breathing \{ 0\.85 \} else \{ 1\.0 \}", source):
        findings.append(
            "client-kernel/src/entity_interp.rs: `VanillaFogKind::Water` multiplies "
            "the fog end by 0.85 for `water_breathing`; bytecode multiplies it when "
            "the biome is in BiomeTags.HAS_CLOSER_WATER_FOG (FogRenderer.setupFog "
            "282..320), and water breathing never changes the fog distance")
    return findings


# --- assembly -------------------------------------------------------------

class PinnedJar:
    """The pinned client jar: members, JSON access and a scratch dir for javap."""

    def __init__(self, payload, work):
        self.payload = payload
        self.work = work
        if hashlib.sha1(payload).hexdigest() != CLIENT_JAR_SHA1:
            fail("not the pinned 1.21.1 client jar")
        self.archive = zipfile.ZipFile(io.BytesIO(payload))
        self.members = set(self.archive.namelist())

    def has(self, member):
        return member in self.members

    def json(self, member):
        return json.loads(self.archive.read(member))


def merged_values(scopes):
    """One name -> value table, refusing two different values under one name."""
    values = {}
    for scope, rows in scopes.items():
        for name, row in rows.items():
            if name in values and f32_bits(values[name]) != f32_bits(row["value"]):
                fail(f"constant {name} means {values[name]} in one method and "
                     f"{row['value']} in another")
            values[name] = row["value"]
    return values


def build(jar, mappings):
    classes = resolve_classes(mappings)
    bytecode = Bytecode(jar.payload, jar.work)
    bodies = {role: disassemble(bytecode, classes[role]) for role in BODY_ROLES}

    facts = {
        "about": "Vanilla 1.21.1 light-map, sky and fog constants, read out of the "
                 "pinned client jar at the bytecode offsets the equations execute at.",
        "format": SCHEMA_FORMAT,
        "minecraft": MC_VERSION,
        "jar_sha1": CLIENT_JAR_SHA1,
        "mappings_sha256": None,
        "extractor": EXTRACTOR,
        "extractor_version": EXTRACTOR_VERSION,
        "classes": classes,
    }

    scopes = {}
    for scope, (signature, pins) in CONSTANT_PINS.items():
        body = method_body(bodies[scope.split(".")[0]], signature, scope)
        scopes[scope] = extract_constants(
            body, scope, pins, signature, classes[scope.split(".")[0]])
    members = {}
    for scope, (signature, pins) in MEMBER_PINS.items():
        members[scope] = extract_members(
            mappings, method_body(bodies[scope.split(".")[0]], signature, scope),
            scope, pins, classes[scope.split(".")[0]], bytecode)
    shapes = {}
    for (scope, name), text in SHAPE_PINS.items():
        signature = CONSTANT_PINS.get(scope, MEMBER_PINS.get(scope))[0]
        verify_shape(method_body(bodies[scope.split(".")[0]], signature, scope),
                     scope, name, parse_shape(text))
        shapes[f"{scope}/{name}"] = parse_shape(text)
    values = merged_values(scopes)

    facts["values"] = values
    facts["light_texture"] = {
        "methods": {scope.split(".", 1)[1]: CONSTANT_PINS[scope][0]
                    for scope in LIGHT_TEXTURE_SCOPES},
        "constants": {f"{scope.split('.', 1)[1]}.{name}": row
                      for scope in LIGHT_TEXTURE_SCOPES
                      for name, row in scopes.get(scope, {}).items()},
        "values": {name: row["value"]
                   for scope in LIGHT_TEXTURE_SCOPES
                   for name, row in scopes.get(scope, {}).items()},
        "members": {scope.split(".", 1)[1]: rows for scope, rows in members.items()
                    if scope in LIGHT_TEXTURE_SCOPES},
    }

    effects = {
        "sunrise": {name: row for name, row in scopes["dimension_effects.sunrise"].items()},
        "overworld_fog_color": scopes["dimension_effects_overworld.fog_color"],
        "end_fog_scale": scopes["dimension_effects_end.fog_color"]["end_fog_scale"],
        "dimensions": {
            "overworld": constructor_row(
                bodies["dimension_effects_overworld"],
                classes["dimension_effects_overworld"], "overworld", mappings,
                classes["dimension_effects"], bytecode),
            "nether": constructor_row(
                bodies["dimension_effects_nether"],
                classes["dimension_effects_nether"], "nether", mappings,
                classes["dimension_effects"], bytecode),
            "end": constructor_row(
                bodies["dimension_effects_end"],
                classes["dimension_effects_end"], "end", mappings,
                classes["dimension_effects"], bytecode),
        },
        "registry": effects_registry(bytecode, classes, mappings),
        "sunrise_members": members["dimension_effects.sunrise"],
    }
    # The flags are only meaningful when the constructor chain matches vanilla's;
    # a silent flip would repaint a whole dimension.
    expect = {"overworld": (False, False), "nether": (False, True),
              "end": (True, False)}
    for label, (force_bright, constant_ambient) in expect.items():
        row = effects["dimensions"][label]
        if row["force_bright_lightmap"] != force_bright:
            fail(f"{label} forceBrightLightmap = {row['force_bright_lightmap']}, "
                 f"pinned {force_bright}")
        if row["constant_ambient_light"] != constant_ambient:
            fail(f"{label} constantAmbientLight = {row['constant_ambient_light']}, "
                 f"pinned {constant_ambient}")
    facts["dimension_effects"] = effects

    fog = {
        "constants": {scope: scopes[scope] for scope in FOG_SCOPES},
        "values": {name: row["value"] for scope in FOG_SCOPES
                   for name, row in scopes[scope].items()},
        "members": {scope: rows for scope, rows in members.items() if scope in FOG_SCOPES},
    }
    facts["fog_renderer"] = fog

    facts["dimension_types"] = dimension_types(jar)
    reference = reference_vectors(values, facts["dimension_types"])
    validate_reference(reference)
    facts["reference"] = {
        "parameter_sets": reference,
        "fog_table_32": fog_table(fog["values"], 32.0),
        "fog_table_192": fog_table(fog["values"], 192.0),
        "fog_colors": fog_colors(fog["values"]),
        "sunrise": sunrise_table(values),
    }
    facts["equation_shapes"] = {
        key: [{"offset": offset, "opcode": opcode} for offset, opcode in shape]
        for key, shape in shapes.items()}
    facts["pins"] = {
        "constants": {scope: [{"offset": offset, "opcode": opcode, "literal": text,
                               "name": name}
                              for offset, opcode, text, name in pins]
                      for scope, (_, pins) in CONSTANT_PINS.items()},
        "members": {scope: [{"offset": offset, "opcode": opcode,
                             "class": expected_class(role), "member": name}
                            for offset, opcode, role, name in pins]
                    for scope, (_, pins) in MEMBER_PINS.items()},
    }
    return facts


def verify(facts, strict):
    status = 0
    problems = check_lightmap_rust(LIGHTMAP_RS.read_text(), facts)
    for problem in problems:
        print(f"lightmap: {problem}", file=sys.stderr)
    if problems:
        status = 1
    else:
        print(f"{LIGHTMAP_RS.relative_to(ROOT)} matches the bytecode oracle "
              f"({len(facts['values'])} pinned constants, "
              f"{len(facts['equation_shapes'])} equation windows, "
              f"{len(facts['reference']['parameter_sets'])} reference sets)")
    for message in check_atmosphere_rust(ATMOSPHERE_RS.read_text()):
        print(f"atmosphere (report-only): {message}", file=sys.stderr)
    if KERNEL_RS.is_file():
        for message in check_kernel_rust(KERNEL_RS.read_text(),
                                         facts["fog_renderer"]["values"]):
            print(f"kernel (report-only): {message}", file=sys.stderr)
    for entry in KNOWN_DIVERGENCES:
        print(f"known divergence [{entry['id']}]: {entry['megu']} vs "
              f"{entry['vanilla']}", file=sys.stderr)
    if strict and KNOWN_DIVERGENCES:
        status = 1
    return status


def f32_literal(value):
    """The shortest decimal that parses back to the same f32."""
    target = f32_bits(value)
    for digits in range(1, 10):
        text = f"{value:.{digits}g}"
        if "e" in text or "E" in text:
            continue
        if f32_bits(float(text)) == target:
            return text if "." in text else text + ".0"
    return f"{value!r}"


def rust_value(value):
    if value is True:
        return "true"
    if value is False:
        return "false"
    return f32_literal(value)


def emit_rust_test(facts):
    """Print a `#[test]` pinning the reference vectors for lightmap.rs."""
    defaults = {
        "sky_darken": 1.0, "sky_flash": False, "block_flicker": 0.0, "gamma": 0.5,
        "night_vision_factor": 0.0, "darkness_factor": 0.0, "darkness_pulse": 0.0,
        "darken_world": 0.0, "ambient_light": 0.0, "force_bright_lightmap": False,
    }
    lines = [
        "    /// Bytecode-verified reference vectors from the pinned 1.21.1 client jar.",
        "    ///",
        "    /// Generated by `tools/vanilla_lightmap_sky_oracle.py "
        "--emit-rust-test`: every",
        "    /// constant is read out of the class file at the offset the JVM executes",
        "    /// it (`LightTexture.updateLightTexture` / `getBrightness` /",
        "    /// `calculateDarknessScale`, `ClientLevel.getSkyDarken`), so this pin",
        "    /// fails when the jar, a constant or the equation order drifts.",
        "    ///",
        "    /// Each vector is `(block_light, sky_light, vanilla RGBA, stored RGBA)`,",
        "    /// where `vanilla` is the byte `NativeImage.setPixelRGBA` receives",
        "    /// (`(int)(channel * 255)`) and `stored` is the linear byte this module",
        "    /// uploads (`round(srgb_to_linear(channel) * 255)`).",
        "    fn assert_reference(params: &LightTextureParams, vectors: &[(u8, u8, [u8; 4], [u8; 4])]) {",
        "        for &(block, sky, vanilla, stored) in vectors {",
        "            let rgb = lightmap_rgb(params, block, sky);",
        "            for channel in 0..3 {",
        "                assert_eq!(",
        "                    (rgb[channel] * 255.0) as u8,",
        "                    vanilla[channel],",
        "                    \"vanilla byte at ({block}, {sky})\"",
        "                );",
        "            }",
        "            assert_eq!(",
        "                lightmap_rgba(params, block, sky),",
        "                stored,",
        "                \"stored byte at ({block}, {sky})\"",
        "            );",
        "        }",
        "    }",
        "",
        "    #[test]",
        "    fn reference_vectors_match_the_bytecode_oracle() {",
    ]
    for entry in facts["reference"]["parameter_sets"]:
        params = entry["params"]
        clock = entry["clock"]
        changed = [(key, params[key]) for key in defaults
                   if params[key] != defaults[key]]
        lines.append("        {")
        lines.append(f"            // {entry['description']}.")
        lines.append(
            f"            // clock: day time {clock['day_time']}, rain {clock['rain']}, "
            f"thunder {clock['thunder']} -> sky darken {f32_literal(params['sky_darken'])}.")
        if not changed:
            lines.append("            let params = LightTextureParams::default();")
        else:
            lines.append("            let params = LightTextureParams {")
            for key, value in changed:
                lines.append(f"                {key}: {rust_value(value)},")
            lines.append("                ..LightTextureParams::default()")
            lines.append("            };")
        lines.append("            assert_reference(")
        lines.append("                &params,")
        lines.append("                &[")
        for texel in entry["texels"]:
            lines.append(
                f"                    ({texel['block_light']}u8, {texel['sky_light']}u8, "
                f"{texel['vanilla_rgba']}, {texel['stored_rgba']}),")
        lines.append("                ],")
        lines.append("            );")
        lines.append("        }")
    lines.append("    }")
    print("\n".join(lines))


def load_inputs(args):
    if not args.jar.is_file():
        fail(f"missing client jar: {args.jar} (set MEGU_VANILLA_CLIENT_JAR)")
    if not args.mappings.is_file():
        fail(f"missing mappings: {args.mappings} (set MEGU_VANILLA_MAPPINGS)")
    payload = args.jar.read_bytes()
    digest = hashlib.sha1(payload).hexdigest()
    if digest != CLIENT_JAR_SHA1:
        fail(f"not the pinned 1.21.1 client jar: sha1 {digest}, "
             f"expected {CLIENT_JAR_SHA1}")
    return payload, Mappings(args.mappings.read_text())


def main(argv=None):
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--jar", type=Path, default=DEFAULT_JAR)
    parser.add_argument("--mappings", type=Path, default=DEFAULT_MAPPINGS)
    parser.add_argument("--verify", action="store_true",
                        help="compare the bytecode facts with client-gpu/src/lightmap.rs")
    parser.add_argument("--strict", action="store_true",
                        help="with --verify: fail on a missing oracle input and on "
                             "the registered known divergences")
    parser.add_argument("--allow-missing-oracle", action="store_true",
                        help="with --verify: pass when the jar or mappings are absent")
    parser.add_argument("--dump", action="store_true", help="print the extracted facts")
    parser.add_argument("--json", type=Path, help="write the extracted facts here")
    parser.add_argument("--emit-rust-test", action="store_true",
                        help="print a lightmap.rs test pinning the reference vectors")
    args = parser.parse_args(argv)
    if not (args.verify or args.dump or args.emit_rust_test or args.json):
        parser.error("one of --verify, --dump, --json or --emit-rust-test is required")
    if args.verify and not (args.jar.is_file() and args.mappings.is_file()):
        if args.allow_missing_oracle and not args.strict:
            print("bytecode tier unverified: the pinned jar or mappings are absent "
                  f"({args.jar}, {args.mappings})", file=sys.stderr)
            return 0
        present = []
        if not args.jar.is_file():
            present.append(f"jar {args.jar}")
        if not args.mappings.is_file():
            present.append(f"mappings {args.mappings}")
        print(f"vanilla_lightmap_sky_oracle: missing {', '.join(present)} "
              f"(set MEGU_VANILLA_CLIENT_JAR / MEGU_VANILLA_MAPPINGS)", file=sys.stderr)
        return 2
    try:
        payload, mappings = load_inputs(args)
        with tempfile.TemporaryDirectory(prefix="megu-lightmap-oracle-") as work:
            facts = build(PinnedJar(payload, Path(work)), mappings)
        facts["mappings_sha256"] = sha256_file(args.mappings)
        if args.dump or args.json:
            rendered = json.dumps(facts, indent=2, sort_keys=True,
                                  ensure_ascii=False) + "\n"
            if args.json:
                args.json.write_text(rendered)
                print(f"wrote {args.json} ({len(rendered)} bytes)")
            else:
                print(rendered, end="")
        if args.emit_rust_test:
            emit_rust_test(facts)
        if args.verify:
            return verify(facts, args.strict)
        return 0
    except FactsError as error:
        print(f"vanilla_lightmap_sky_oracle: {error}", file=sys.stderr)
        return 2
    except OSError as error:
        print(f"vanilla_lightmap_sky_oracle: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
