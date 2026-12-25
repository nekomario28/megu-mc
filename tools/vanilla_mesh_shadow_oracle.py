#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Extract and verify the pinned 1.21.1 block-model shadow / AO bytecode oracle.

    vanilla_mesh_shadow_oracle.py --verify [--strict] [--allow-missing-oracle]
    vanilla_mesh_shadow_oracle.py --dump
    vanilla_mesh_shadow_oracle.py --json PATH
    vanilla_mesh_shadow_oracle.py --emit-rust-test

Neither `assets/vanilla_graphics_facts_1211.json` nor
`assets/vanilla_world_facts_1211.json` carries the block-model shading facts, so
`client-port/src/ambient_occlusion.rs` (the baked path) and
`client-port/src/mesh.rs`'s `AO_LUT`/`shade_fast` (the greedy path) were two
independent hand-written authorities for one vanilla rule. They disagreed, and a
pinning test certified the disagreement. The greedy ramp is now gone:
`shade_fast` samples the four vanilla terms (two sides, the gated diagonal and
the centre), packs a three-bit five-level corner, and `ao_slot` is the single
place the mesh quantizes onto the four-slot wire. This oracle reads the pinned
client jar and turns the rule back into data with bytecode provenance:

  directions        `Direction`'s own `<clinit>`: declaration order, the
                    `get3DDataValue` index that keys every table below, and the
                    unit step of each face normal (the `Vec3i` each constant
                    builds), so no step vector is written down by hand
  shade_brightness  `BlockBehaviour.getShadeBrightness`: the whole predicate,
                    `isCollisionShapeFullBlock ? 0.2 : 1.0`
  ambient_occlusion_face
                    `ModelBlockRenderer$AmbientOcclusionFace`: the `0.25` corner
                    weight, the local slot every sample is read from, the four
                    corner windows `(sideA + sideB + diagonal + centre) * 0.25`,
                    the four `blend` call sites, the diagonal gate pairs
                    (`open[0] || open[2]`, ...), the gate fallback to side
                    sample 0, the `bits.get(0)` centre selection, and the
                    closing `brightness *= level.getShade(direction, shade)`
  blend             `AmbientOcclusionFace.blend(IIII)`: zero substitutes the
                    centre sample, `>> 2`, `& 0xFF00FF`; and
                    `blend(IIIIFFFF)`: the per-lane weighted sum, `f2i`, mask
  shape_blend       the `bits.get(1)` branch and the `SizeInfo` weights:
                    `shape[vi.m] * shape[vj.m]` per corner, then a weighted sum
  adjacency         `ModelBlockRenderer$AdjacencyInfo`: the four in-plane sample
                    directions, `doNonCubicWeight`, and the four eight-entry
                    `SizeInfo` weight tables
  size_info         `ModelBlockRenderer$SizeInfo`: `m = data3d + 6 * flip`, the
                    index the weight tables select the shape array by
  vertex_remap      `ModelBlockRenderer$AmbientVertexRemap`: which emitted vertex
                    each corner's brightness and light are written to
  ao_gate           `ModelBlockRenderer.tesselateBlock` offsets 0..27:
                    `Minecraft.useAmbientOcclusion() && state.getLightEmission()
                    == 0 && model.useAmbientOcclusion()`
  face_shade        `ClientLevel.getShade(Direction, shaded)`: the per-direction
                    table, the `constantAmbientLight` variant and the unshaded
                    `0.9`/`1.0`, resolved through `ClientLevel$1`'s synthetic
                    switch map so the direction names come from the jar
  light_color       `LevelRenderer.getLightColor`: the emissive shortcut
                    `15728880`, `block << 20 | sky << 4`, the emission-into-sky
                    clamp
  quad_flip         the *absence* of a diagonal-selection comparison:
                    `calculate` and `VertexConsumer.putBulkData` contain no
                    float compare and the corner values reach the vertices
                    through a permutation, so a quad's diagonal is baked

`--verify` compares the extracted values against
`client-port/src/ambient_occlusion.rs` (the owning faithful module), checks that
`SHAPE_WEIGHT_INDICES` is the jar's `AdjacencyInfo` tables entry for entry,
checks that the two `AO_SHADE` copies still match the ramp they encode, and
checks that `client-port/src/mesh.rs`'s greedy rule is still the vanilla
four-term average rather than the occupancy-count ramp. A mismatch is exit
status 1. `--strict` additionally fails on a regression of any rule this tier
owns, and refuses to degrade when the jar or the mappings are missing (exit
status 2) instead of reporting a partial pass. Whatever is left is listed in
`BLOCKED_UPSTREAM`: the five-level mesh is clamped onto the four-slot
`AO_SHADE` wire, and the emissive half of the AO admission test has no
`Block.getLightEmission()` fact to read. Both name the file that owns them, and
`--strict` fails when the part this tier does own disappears.

Provenance rule: the pins are offsets *into the pinned jar*, never values. Every
number the oracle reports is read out of the class file at that offset, and the
pin only asserts that the instruction there is the one the equation needs. The
jar is pinned by sha1 and the mappings by sha256, so a jar swap fails before a
single pin is read. Direction names, sample directions, weight tables and the
bytecode's own `data3d` indices are read out of the enum `<clinit>` bodies
rather than transcribed.

This tier owns no artifact and no pin file: the values it reports are the client
jar's own, and none of them is committed. `--dump` prints the facts and
`--json PATH` writes them wherever the caller points it. `--emit-rust-test`
prints the `#[test]` that pins the canonical vectors, so a regeneration is a
diff a reviewer can read.
"""

import argparse
import hashlib
import io
import json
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
    sha256_file)

ROOT = Path(__file__).resolve().parent.parent
EXTRACTOR = "tools/vanilla_mesh_shadow_oracle.py"
EXTRACTOR_VERSION = 1
SCHEMA_FORMAT = 1
MC_VERSION = "1.21.1"
CLIENT_JAR_SHA1 = "30c73b1c5da787909b2f73340419fdf13b9def88"
OCCLUSION_RS = ROOT / "client-port/src/ambient_occlusion.rs"
MESH_RS = ROOT / "client-port/src/mesh.rs"
RENDERER_RS = ROOT / "client-gpu/src/renderer.rs"
SUBWORLD_RS = ROOT / "client-gpu/src/subworld_render.rs"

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
    "direction": "net.minecraft.core.Direction",
    "block_behaviour": "net.minecraft.world.level.block.state.BlockBehaviour",
    "block_state": "net.minecraft.world.level.block.state.BlockState",
    "model_block_renderer": "net.minecraft.client.renderer.block.ModelBlockRenderer",
    "ao_face": "net.minecraft.client.renderer.block.ModelBlockRenderer$AmbientOcclusionFace",
    "adjacency": "net.minecraft.client.renderer.block.ModelBlockRenderer$AdjacencyInfo",
    "vertex_remap": "net.minecraft.client.renderer.block.ModelBlockRenderer$AmbientVertexRemap",
    "size_info": "net.minecraft.client.renderer.block.ModelBlockRenderer$SizeInfo",
    "cache": "net.minecraft.client.renderer.block.ModelBlockRenderer$Cache",
    "client_level": "net.minecraft.client.multiplayer.ClientLevel",
    "client_level_switch": "net.minecraft.client.multiplayer.ClientLevel$1",
    "minecraft": "net.minecraft.client.Minecraft",
    "baked_model": "net.minecraft.client.resources.model.BakedModel",
    "vertex_consumer": "com.mojang.blaze3d.vertex.VertexConsumer",
    "level_renderer": "net.minecraft.client.renderer.LevelRenderer",
    "baked_quad": "net.minecraft.client.renderer.block.model.BakedQuad",
    "dimension_effects": "net.minecraft.client.renderer.DimensionSpecialEffects",
}

# Roles whose official class name is not in CLASSES (they are only pinned as the
# owner of one member reference).
EXTRA_OWNER_ROLES = {
    "block_and_tint_getter": "net.minecraft.world.level.BlockAndTintGetter",
}

# The classes whose method bodies this tier reads. Every other role in CLASSES
# is pinned as the owner of a member reference and is never disassembled, so an
# interface with no code cannot fail the extraction.
BODY_ROLES = (
    "direction", "adjacency", "size_info", "vertex_remap", "ao_face",
    "model_block_renderer", "block_behaviour", "client_level",
    "client_level_switch", "level_renderer", "vertex_consumer",
)

# The six faces, in `Direction.values()` order. `direction_table` proves the
# order and the `data3d` index from the jar rather than assuming them.
FACES = ("DOWN", "UP", "NORTH", "SOUTH", "WEST", "EAST")

# The four `AmbientOcclusionFace` corners, in the order the class writes them.
CORNERS = ("g", "h", "i", "j")

# --- pins ------------------------------------------------------------------

# (offset, opcode, literal text, name). The literal must appear in the javap
# operand exactly as pinned, so a recompiled class cannot silently move a value.
CONSTANT_PINS = {
    "ao_face.calculate": (
        "public void a(dbz, dtc, jd, ji, float[], java.util.BitSet, boolean)",
        ((928, "ldc", "float 0.25f", "corner_weight"),),
    ),
    "ao_face.blend": (
        "private int a(int, int, int, int)",
        (
            (29, "iconst_2", "2", "blend_shift"),
            (31, "ldc", "int 16711935", "blend_mask"),
        ),
    ),
    "ao_face.blend_weights": (
        "private int a(int, int, int, int, float, float, float, float)",
        (
            (1, "bipush", "16", "weight_lane_shift"),
            (4, "sipush", "255", "weight_lane_mask"),
            (26, "bipush", "16", "weight_second_lane_shift"),
            (29, "sipush", "255", "weight_second_lane_mask"),
        ),
    ),
    "block_behaviour.shade_brightness": (
        "protected float d(dtc, dcc, jd)",
        (
            (9, "ldc_w", "float 0.2f", "shade_brightness_full_cube"),
            (15, "fconst_1", "1.0", "shade_brightness_open"),
        ),
    ),
    "model_block_renderer.calculate_shape": (
        "private void a(dbz, dtc, jd, int[], ji, float[], java.util.BitSet)",
        (
            (315, "ldc_w", "float 1.0E-4f", "shape_epsilon"),
            (320, "ldc_w", "float 0.9999f", "shape_upper"),
        ),
    ),
    "client_level.get_shade": (
        "public float a(ji, boolean)",
        (
            (16, "ldc_w", "float 0.9f", "constant_ambient_shade"),
            (22, "fconst_1", "1.0", "unshaded_open"),
            (76, "ldc_w", "float 0.9f", "down_constant_ambient"),
            (82, "ldc_w", "float 0.5f", "down_shade"),
            (90, "ldc_w", "float 0.9f", "up_constant_ambient"),
            (96, "fconst_1", "1.0", "up_shade"),
            (98, "ldc_w", "float 0.8f", "north_shade"),
            (98, "ldc_w", "float 0.8f", "south_shade"),
            (102, "ldc_w", "float 0.6f", "west_shade"),
            (102, "ldc_w", "float 0.6f", "east_shade"),
            (106, "fconst_1", "1.0", "shade_default"),
        ),
    ),
    "level_renderer.get_light_color": (
        "public static int a(dbz, dtc, jd)",
        (
            (9, "ldc_w", "int 15728880", "emissive_light"),
            (54, "bipush", "20", "block_light_shift"),
            (59, "iconst_4", "4", "sky_light_shift"),
        ),
    ),
    "model_block_renderer.tesselate": (
        "public void a(dbz, gsm, dtc, jd, fbi, fbm, boolean, ayw, long, int)",
        ((22, "iconst_1", "1", "ao_enabled"),),
    ),
}

# (offset, opcode, class role, member name).
MEMBER_PINS = {
    "ao_face.calculate": (
        "public void a(dbz, dtc, jd, ji, float[], java.util.BitSet, boolean)",
        (
            (80, "invokevirtual", "cache", "getLightColor", "(Ldtc;Ldbz;Ljd;)I"),
            (92, "invokevirtual", "cache", "getShadeBrightness", "(Ldtc;Ldbz;Ljd;)F"),
            (276, "invokevirtual", "block_state", "isViewBlocking", "(Ldcc;Ljd;)Z"),
            (287, "invokevirtual", "block_state", "getLightBlock", "(Ldcc;Ljd;)I"),
            (831, "invokevirtual", "block_state", "isSolidRender", "(Ldcc;Ljd;)Z"),
            (871, "invokevirtual", "cache", "getShadeBrightness", "(Ldtc;Ldbz;Ljd;)F"),
            (1969, "invokeinterface", "block_and_tint_getter", "getShade", "(Lji;Z)F"),
        ),
    ),
    "model_block_renderer.calculate_shape": (
        "private void a(dbz, dtc, jd, int[], ji, float[], java.util.BitSet)",
        (
            (442, "invokevirtual", "block_state", "isCollisionShapeFullBlock",
             "(Ldcc;Ljd;)Z"),
            (529, "invokevirtual", "block_state", "isCollisionShapeFullBlock",
             "(Ldcc;Ljd;)Z"),
            (616, "invokevirtual", "block_state", "isCollisionShapeFullBlock",
             "(Ldcc;Ljd;)Z"),
            (703, "invokevirtual", "block_state", "isCollisionShapeFullBlock",
             "(Ldcc;Ljd;)Z"),
            (790, "invokevirtual", "block_state", "isCollisionShapeFullBlock",
             "(Ldcc;Ljd;)Z"),
            (877, "invokevirtual", "block_state", "isCollisionShapeFullBlock",
             "(Ldcc;Ljd;)Z"),
        ),
    ),
    "block_behaviour.shade_brightness": (
        "protected float d(dtc, dcc, jd)",
        ((3, "invokevirtual", "block_state", "isCollisionShapeFullBlock",
          "(Ldcc;Ljd;)Z"),),
    ),
    "model_block_renderer.tesselate": (
        "public void a(dbz, gsm, dtc, jd, fbi, fbm, boolean, ayw, long, int)",
        (
            (0, "invokestatic", "minecraft", "useAmbientOcclusion", "()Z"),
            (7, "invokevirtual", "block_state", "getLightEmission", "()I"),
            (14, "invokeinterface", "baked_model", "useAmbientOcclusion", "()Z"),
        ),
    ),
    "client_level.get_shade": (
        "public float a(ji, boolean)",
        (
            (1, "invokevirtual", "client_level", "effects", ")Lgeo;"),
            (4, "invokevirtual", "dimension_effects", "constantAmbientLight", "()Z"),
        ),
    ),
    "vertex_consumer.put_bulk_data": (
        "public default void a(fbi$a, gfw, float[], float, float, float, float, "
        "int[], int, boolean)",
        (
            (1, "invokevirtual", "baked_quad", "getVertices", "()[I"),
            (7, "invokevirtual", "baked_quad", "getDirection", ")Lji;"),
        ),
    ),
}

# Method scopes whose body must contain no floating-point comparison at all.
# The quad diagonal vanilla renders is the bake-time vertex order; a render-time
# `a + d > b + c` test would be an invented rule, so the tier fails closed if one
# ever appears in either half of the AO path.
NO_COMPARE_SCOPES = (
    ("ao_face", "public void a(dbz, dtc, jd, ji, float[], java.util.BitSet, "
                "boolean)"),
    ("vertex_consumer", "public default void a(fbi$a, gfw, float[], float, float, "
                        "float, float, int[], int, boolean)"),
)

# The local slot every ambient-occlusion sample is read from. These are the
# evidence for the corner windows below: `side0_light` and so on.
LOCAL_PINS = (
    (83, "istore", "13", "side0_light"),
    (95, "fstore", "14", "side0_brightness"),
    (132, "istore", "16", "side1_light"),
    (144, "fstore", "17", "side1_brightness"),
    (181, "istore", "19", "side2_light"),
    (193, "fstore", "20", "side2_brightness"),
    (230, "istore", "22", "side3_light"),
    (242, "fstore", "23", "side3_brightness"),
    (298, "istore", "25", "open0"),
    (354, "istore", "27", "open1"),
    (410, "istore", "29", "open2"),
    (466, "istore", "31", "open3"),
    (523, "fstore", "32", "diagonal0_brightness"),
    (535, "istore", "36", "diagonal0_light"),
    (603, "fstore", "33", "diagonal1_brightness"),
    (615, "istore", "37", "diagonal1_light"),
    (683, "fstore", "34", "diagonal2_brightness"),
    (695, "istore", "38", "diagonal2_light"),
    (763, "fstore", "35", "diagonal3_brightness"),
    (775, "istore", "39", "diagonal3_light"),
    (796, "istore", "40", "centre_light"),
    (891, "fstore", "42", "centre_brightness"),
)

# The `bits.get(0)` centre selection and the `getShade` multiply that closes the
# method.
CENTRE_PINS = (
    (820, "invokevirtual", "Method java/util/BitSet.get:(I)Z", "centre_bit"),
    (831, "invokevirtual", "Method dtc.i:(Ldcc;Ljd;)Z", "centre_solid_render"),
    (844, "invokevirtual", "Method gfv$d.a:(Ldtc;Ldbz;Ljd;)I", "centre_light_override"),
    (852, "invokevirtual", "Method java/util/BitSet.get:(I)Z", "centre_brightness_bit"),
    (1969, "invokeinterface", "Method dbz.a:(Lji;Z)F", "face_shade"),
)

# The diagonal gate of each corner: `if (open[b] || open[a]) <diagonal> else
# <side sample 0>`. The fallback is pinned because it is the whole reason a
# both-sides-occluded corner reads side 0 rather than its own diagonal.
GATE_PINS = (
    (468, "iload", "29", "diagonal0_gate_open_b"),
    (473, "iload", "25", "diagonal0_gate_open_a"),
    (548, "iload", "31", "diagonal1_gate_open_b"),
    (553, "iload", "25", "diagonal1_gate_open_a"),
    (628, "iload", "29", "diagonal2_gate_open_b"),
    (633, "iload", "27", "diagonal2_gate_open_a"),
    (708, "iload", "31", "diagonal3_gate_open_b"),
    (713, "iload", "27", "diagonal3_gate_open_a"),
    (540, "fload", "14", "diagonal0_fallback"),
    (620, "fload", "14", "diagonal1_fallback"),
    (700, "fload", "14", "diagonal2_fallback"),
    (780, "fload", "14", "diagonal3_fallback"),
)

# Corner windows: the four operands of one `(a + b + c + d) * 0.25f`, the weight
# and the store slot.
CORNER_WINDOWS = {
    "g": (
        (917, "fload", "23", "side3_brightness"),
        (919, "fload", "14", "side0_brightness"),
        (922, "fload", "33", "diagonal1_brightness"),
        (925, "fload", "42", "centre_brightness"),
        (928, "ldc", "float 0.25f", "corner_weight"),
        (931, "fstore", "44", "corner_g_brightness"),
    ),
    "h": (
        (933, "fload", "20", "side2_brightness"),
        (935, "fload", "14", "side0_brightness"),
        (938, "fload", "32", "diagonal0_brightness"),
        (941, "fload", "42", "centre_brightness"),
        (944, "ldc", "float 0.25f", "corner_weight"),
        (947, "fstore", "45", "corner_h_brightness"),
    ),
    "i": (
        (949, "fload", "20", "side2_brightness"),
        (951, "fload", "17", "side1_brightness"),
        (954, "fload", "34", "diagonal2_brightness"),
        (957, "fload", "42", "centre_brightness"),
        (960, "ldc", "float 0.25f", "corner_weight"),
        (963, "fstore", "46", "corner_i_brightness"),
    ),
    "j": (
        (965, "fload", "23", "side3_brightness"),
        (967, "fload", "17", "side1_brightness"),
        (970, "fload", "35", "diagonal3_brightness"),
        (973, "fload", "42", "centre_brightness"),
        (976, "ldc", "float 0.25f", "corner_weight"),
        (979, "fstore", "47", "corner_j_brightness"),
    ),
}

# The four `blend(lightA, lightB, lightDiagonal, centre)` call sites.
BLEND_WINDOWS = {
    "g": (
        (991, "iload", "22", "side3_light"),
        (993, "iload", "13", "side0_light"),
        (995, "iload", "37", "diagonal1_light"),
        (997, "iload", "40", "centre_light"),
    ),
    "h": (
        (1013, "iload", "19", "side2_light"),
        (1015, "iload", "13", "side0_light"),
        (1017, "iload", "36", "diagonal0_light"),
        (1019, "iload", "40", "centre_light"),
    ),
    "i": (
        (1035, "iload", "19", "side2_light"),
        (1037, "iload", "16", "side1_light"),
        (1039, "iload", "38", "diagonal2_light"),
        (1041, "iload", "40", "centre_light"),
    ),
    "j": (
        (1057, "iload", "22", "side3_light"),
        (1059, "iload", "16", "side1_light"),
        (1061, "iload", "39", "diagonal3_light"),
        (1063, "iload", "40", "centre_light"),
    ),
}

# The `AmbientVertexRemap` field each corner's brightness and light are stored
# through, which is what fixes the corner -> vertex mapping.
VERTEX_WINDOWS = {
    "g": ((987, "getfield", "Field gfv$c.g:I", "corner_g_vertex"),
          (1075, "getfield", "Field gfv$c.g:I", "corner_g_brightness")),
    "h": ((1009, "getfield", "Field gfv$c.h:I", "corner_h_vertex"),
          (1087, "getfield", "Field gfv$c.h:I", "corner_h_brightness")),
    "i": ((1031, "getfield", "Field gfv$c.i:I", "corner_i_vertex"),
          (1099, "getfield", "Field gfv$c.i:I", "corner_i_brightness")),
    "j": ((1053, "getfield", "Field gfv$c.j:I", "corner_j_vertex"),
          (1111, "getfield", "Field gfv$c.j:I", "corner_j_brightness")),
}

# `calculateShape`'s per-direction bit windows: the in-plane bounds, the
# `bits.set(1, <not the full face rect>)` test and the `bits.set(0, <on the
# block's own face plane>)` test. Each entry is one `if` a port has to honour.
# `calculateShape`'s per-direction bit windows. Each face asks two questions:
# `bits.set(1, <the quad does not span the face rectangle>)` from the four
# in-plane bounds against `1.0E-4`/`0.9999`, and `bits.set(0, <the quad lies on
# the block's own face plane>)` from the quad's own plane plus
# `isCollisionShapeFullBlock`.
SHAPE_WINDOWS = {
    "DOWN": (
        (374, "iconst_1"),
        (377, "ldc_w", "float 1.0E-4f"),
        (395, "ldc_w", "float 0.9999f"),
        (416, "invokevirtual", "Method java/util/BitSet.set:(IZ)V"),
        (421, "iconst_0"),
        (442, "invokevirtual", "Method dtc.r:(Ldcc;Ljd;)Z"),
        (453, "invokevirtual", "Method java/util/BitSet.set:(IZ)V"),
    ),
    "UP": (
        (461, "iconst_1"),
        (464, "ldc_w", "float 1.0E-4f"),
        (482, "ldc_w", "float 0.9999f"),
        (503, "invokevirtual", "Method java/util/BitSet.set:(IZ)V"),
        (508, "iconst_0"),
        (529, "invokevirtual", "Method dtc.r:(Ldcc;Ljd;)Z"),
        (540, "invokevirtual", "Method java/util/BitSet.set:(IZ)V"),
    ),
    "NORTH": (
        (548, "iconst_1"),
        (551, "ldc_w", "float 1.0E-4f"),
        (569, "ldc_w", "float 0.9999f"),
        (590, "invokevirtual", "Method java/util/BitSet.set:(IZ)V"),
        (595, "iconst_0"),
        (616, "invokevirtual", "Method dtc.r:(Ldcc;Ljd;)Z"),
        (627, "invokevirtual", "Method java/util/BitSet.set:(IZ)V"),
    ),
    "SOUTH": (
        (635, "iconst_1"),
        (638, "ldc_w", "float 1.0E-4f"),
        (656, "ldc_w", "float 0.9999f"),
        (677, "invokevirtual", "Method java/util/BitSet.set:(IZ)V"),
        (682, "iconst_0"),
        (703, "invokevirtual", "Method dtc.r:(Ldcc;Ljd;)Z"),
        (714, "invokevirtual", "Method java/util/BitSet.set:(IZ)V"),
    ),
    "WEST": (
        (722, "iconst_1"),
        (725, "ldc_w", "float 1.0E-4f"),
        (743, "ldc_w", "float 0.9999f"),
        (764, "invokevirtual", "Method java/util/BitSet.set:(IZ)V"),
        (769, "iconst_0"),
        (790, "invokevirtual", "Method dtc.r:(Ldcc;Ljd;)Z"),
        (801, "invokevirtual", "Method java/util/BitSet.set:(IZ)V"),
    ),
    "EAST": (
        (809, "iconst_1"),
        (812, "ldc_w", "float 1.0E-4f"),
        (830, "ldc_w", "float 0.9999f"),
        (851, "invokevirtual", "Method java/util/BitSet.set:(IZ)V"),
        (856, "iconst_0"),
        (877, "invokevirtual", "Method dtc.r:(Ldcc;Ljd;)Z"),
        (888, "invokevirtual", "Method java/util/BitSet.set:(IZ)V"),
    ),
}

# The expression window that *is* the shape blend's weighting rule.
SHAPE_BLEND_PINS = (
    (1184, "aload", "5", "shape_array"),
    (1186, "aload", "9", "adjacency"),
    (1188, "getfield", "Field gfv$a.i:[Lgfv$e;", "vert0_weights"),
    (1193, "getfield", "Field gfv$e.m:I", "size_info_index"),
    (1196, "faload", None),
    (1197, "aload", "5", "shape_array"),
    (1210, "fmul", None),
    (1211, "fstore", "48", "vert0_weight_corner0"),
    (1306, "getfield", "Field gfv$a.j:[Lgfv$e;", "vert1_weights"),
    (1424, "getfield", "Field gfv$a.k:[Lgfv$e;", "vert2_weights"),
    (1542, "getfield", "Field gfv$a.l:[Lgfv$e;", "vert3_weights"),
    (1656, "aload_0", None),
    (1657, "getfield", "Field a:[F", "brightness_out"),
    (1667, "fload", "48", "corner0_times_vert0"),
    (1688, "fastore", None),
    (1845, "getfield", "Field b:[I", "light_out"),
    (1870, "invokevirtual", "Method a:(IIIIFFFF)I", "blend_light_weights"),
)

# The enum `<clinit>` bodies this tier parses structurally instead of by offset,
# and the constructors whose field order those parses rely on.
ENUM_SCOPES = {
    "direction": "static {}",
    "adjacency": "static {}",
    "size_info": "static {}",
    "vertex_remap": "static {}",
}

# Divergences the greedy mesher and the faithful module used to carry, with the
# owner of whatever is left. `--verify` and `--strict` both print these, and
# `--strict` fails when the *part this tier can own* is missing from the source:
# each entry's `requires` are the landmarks the fixed code must keep, so a
# regression reopens the item instead of leaving a stale list.
#
# Neither entry is a live divergence in `client-port`: they are the two links
# that leave the mesher for a file this tier does not edit.
BLOCKED_UPSTREAM = (
    {
        "id": "greedy-ao-wire-is-four-slot",
        "reason": "client-port/src/mesh.rs computes and packs all five "
                  "vanilla corner levels (three bits per corner), and "
                  "`ao_slot` maps the darkest 0.2 onto the 0.4 slot because the "
                  "terrain wire carries a four-entry `AO_SHADE` ramp",
        "owner": "client-gpu/src/renderer.rs (`AO_SHADE`), "
                 "client-gpu/src/subworld_render.rs and "
                 "client-app/src/shaders.rs (WGSL), client-app/src/render.rs, "
                 "client-port/src/compact_vertex.rs (2-bit `ao` field)",
        "requires": ("ao_slot", "AO_LEVEL_CLOSED", "& 7)"),
    },
    {
        "id": "emissive-blocks-take-ao",
        "reason": "`ambient_occlusion::ao_enabled` is the exact three-way "
                  "admission test, but the mesher cannot read "
                  "`Block.getLightEmission()`: `section::Block` has no emission "
                  "field, so `mesh::block_light_emission` returns 0",
        "owner": "client-port/src/section.rs (`Block`), "
                 "client-app/src/world.rs (the registry that fills it from "
                 "`assets/block_states_1211.json`'s `luminance`)",
        "requires": ("fn ao_enabled(", "block_light_emission(", "ao_enabled("),
    },
)

# --- javap ----------------------------------------------------------------


def disassemble(bytecode, obf):
    """javap `-p -c -constants` text -> ({signature: instructions}, switches).

    `vanilla_graphics_facts.parse_methods` drops the offsets; the pins here are
    offsets into the pinned class file, so this tier keeps them, and it keeps a
    `tableswitch`'s case targets while dropping its case lines, which would
    otherwise parse as instructions of their own.
    """
    methods = {}
    switches = {}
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
            offset = int(match.group("offset"))
            opcode = match.group("opcode")
            operand = (match.group("operand") or "").strip()
            body.append((offset, opcode, operand))
            index += 1
            if opcode in ("tableswitch", "lookupswitch"):
                index = _read_switch(lines, index, offset, switches)
        if signature in methods:
            fail(f"javap printed method {signature} twice in {obf}")
        methods[signature] = body
    return methods, switches


def _read_switch(lines, index, offset, switches):
    """Consume a switch's case table; return the index of the next instruction."""
    cases = {}
    default = None
    while index < len(lines):
        line = lines[index].strip()
        if not line:
            index += 1
            continue
        if line.startswith("}"):
            index += 1
            break
        match = re.fullmatch(r"(\d+): (\d+)", line)
        if match:
            cases[int(match.group(1))] = int(match.group(2))
            index += 1
            continue
        match = re.fullmatch(r"default: (\d+)", line)
        if match:
            default = int(match.group(1))
            index += 1
            continue
        break
    if default is None or not cases:
        fail(f"switch at offset {offset} printed no case table")
    switches[offset] = {"cases": cases, "default": default}
    return index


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


def extract_constants(body, scope, pins, signature, klass):
    rows = {}
    for offset, opcode, text, name in pins:
        instruction = instruction_at(body, offset, scope)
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
    """`obf` plus its superclasses and interfaces, from the class headers."""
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


def member_target(mappings, instruction, current, bytecode, strict=True):
    """Resolve a field/method instruction to (official class, member name).

    With `strict=False` a method whose descriptor the mappings do not index
    resolves to a `None` name instead of failing, so the caller can still verify
    the owner class and the descriptor text.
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
    chain = class_chain(bytecode, owner)
    if not strict and not any(mappings.descriptor_names(candidate, name, descriptor)
                              for candidate in chain):
        return mappings.named_class(owner), None
    return mappings.named_class(owner), resolve_overload(
        mappings, owner, name, descriptor, chain)


def resolve_field(mappings, owner, obf, chain):
    """The official name of a field declared on `owner` or an ancestor."""
    for candidate in chain:
        names = sorted(set(mappings.fields.get(candidate, {}).get(obf, [])))
        if len(names) == 1:
            return names[0]
        if len(names) > 1:
            fail(f"mapping names {candidate}.{obf} more than once: {names}")
    fail(f"mapping has no field {owner}.{obf} on the class or its ancestors {chain}")


def resolve_overload(mappings, owner, obf, descriptor, chain):
    """The official name of `(obf, descriptor)`, declared or inherited."""
    for candidate in chain:
        names = sorted(mappings.descriptor_names(candidate, obf, descriptor))
        if len(names) == 1:
            return names[0]
        if len(names) > 1:
            fail(f"descriptor {descriptor} of {candidate}.{obf} names several "
                 f"members: {names}")
    fail(f"descriptor {descriptor} of {owner}.{obf} is not on the class or its "
         f"ancestors {chain}")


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


def expected_class(role):
    if role in CLASSES:
        return CLASSES[role]
    if role in EXTRA_OWNER_ROLES:
        return EXTRA_OWNER_ROLES[role]
    return role


def extract_members(mappings, bodies, scope, pins, current, bytecode):
    """Verify every member reference an equation makes, by owner and name.

    Where the pinned mappings file carries only an unnumbered entry for a member,
    which `vanilla_graphics_facts.Mappings` does not index, the descriptor needle
    carries the evidence and `named_by_mappings` records that the official name
    could not be confirmed from the mappings alone.
    """
    rows = []
    for offset, opcode, role, member, descriptor in pins:
        instruction = instruction_at(bodies, offset, scope)
        if instruction[1] != opcode:
            fail(f"{scope}: offset {offset} is {instruction[1]}, pinned {opcode}")
        if descriptor is not None and descriptor not in instruction[2]:
            fail(f"{scope}: offset {offset} operand is {instruction[2]!r}, "
                 f"pinned descriptor {descriptor!r}")
        owner, named = member_target(mappings, instruction, current, bytecode,
                                     strict=False)
        if owner != expected_class(role):
            fail(f"{scope}: offset {offset} reads {owner}, pinned {expected_class(role)}")
        if named is not None and member is not None and named != member:
            fail(f"{scope}: offset {offset} names {named}, pinned {member}")
        rows.append({"offset": offset, "opcode": opcode, "class": owner,
                     "member": named if named is not None else member,
                     "descriptor": descriptor, "named_by_mappings": named is not None})
    return rows


def verify_window(body, scope, name, window):
    """One expression window: opcode plus an operand needle, by exact offset."""
    by_offset = {instruction[0]: instruction for instruction in body}
    for entry in window:
        offset, opcode = entry[0], entry[1]
        needle = entry[2] if len(entry) > 2 else None
        actual = by_offset.get(offset)
        if actual is None:
            fail(f"{scope}/{name}: no instruction at offset {offset}")
        if actual[1] != opcode:
            fail(f"{scope}/{name}: offset {offset} is {actual[1]}, pinned {opcode}")
        if needle is not None and needle not in actual[2]:
            fail(f"{scope}/{name}: offset {offset} operand is {actual[2]!r}, "
                 f"pinned {needle!r}")


def verify_no_comparison(body, scope):
    """Refuse a render-time diagonal comparison: vanilla's diagonal is baked."""
    offending = [instruction[0] for instruction in body
                 if instruction[1] in ("fcmpl", "fcmpg", "dcmpl", "dcmpg")]
    if offending:
        fail(f"{scope}: compares floats at {offending}; the quad diagonal is "
             f"fixed at bake time and no render-time test exists")


# --- enum extraction -------------------------------------------------------


def push_tokens(mappings, body, bytecode, scope, current):
    """Every enum constant's name plus its pushed constructor arguments.

    The three tables this tier reads are enums with a literal constructor
    signature, so the argument list is exactly the `new`/`dup`/`ldc String`/pushes
    run between one `new` and the matching `putstatic`. Parsing it keeps the
    direction names, the sample order and the weight tables out of this file.
    """
    entries = []
    current_entry = None
    for offset, opcode, operand in body:
        if current_entry is None:
            if opcode == "new":
                current_entry = {"offset": offset, "name": None, "tokens": [],
                                 "field": None}
            continue
        instruction = (offset, opcode, operand)
        if opcode.startswith("ldc") and "// String " in operand:
            label = operand.split("// String ", 1)[1].strip().strip('"')
            if current_entry["name"] is None:
                current_entry["name"] = label
            else:
                current_entry["tokens"].append(("string", label))
            continue
        if opcode.startswith("ldc") or opcode.startswith("iconst") or \
                opcode.startswith("fconst") or opcode.startswith("dconst") or \
                opcode in ("bipush", "sipush"):
            current_entry["tokens"].append(literal_value(instruction))
            continue
        if opcode == "getstatic":
            owner, named = member_target(mappings, instruction, current, bytecode)
            current_entry["tokens"].append(("field", owner, named))
            continue
        if opcode == "putstatic":
            owner, named = member_target(mappings, instruction, current, bytecode)
            current_entry["field"] = named
            entries.append(current_entry)
            current_entry = None
    if current_entry is not None:
        fail(f"{scope}: an enum constant was never stored")
    if not entries:
        fail(f"{scope}: the pinned class declares no enum constants")
    return entries


def direction_table(mappings, bodies, bytecode, klass):
    """`Direction`: declaration order, `get3DDataValue`, and the normal step."""
    body = method_body(bodies["direction"], ENUM_SCOPES["direction"], "direction")
    getter = method_body(bodies["direction"], "public int d()", "direction")
    verify_window(getter, "direction", "data3d", ((0, "aload_0", None),
                                                  (1, "getfield", "Field k:I"),
                                                  (4, "ireturn", None)))
    rows = {}
    order = []
    for entry in push_tokens(mappings, body, bytecode, "direction", klass):
        ints = [token[1] for token in entry["tokens"] if token[0] == "int"]
        if len(ints) < 7:
            fail(f"direction: {entry['name']} pushes {ints}, expected (ordinal, "
                 f"data3d, opposite, axis, normal x, y, z)")
        ordinal, data3d, opposite, axis = ints[0], ints[1], ints[2], ints[3]
        step = tuple(ints[-3:])
        if ordinal != len(order):
            fail(f"direction: {entry['name']} ordinal {ordinal}, "
                 f"expected {len(order)}")
        if any(component not in (-1, 0, 1) for component in step):
            fail(f"direction: {entry['name']} normal step {step} is not a unit move")
        if sum(abs(component) for component in step) != 1:
            fail(f"direction: {entry['name']} normal step {step} is not axial")
        rows[entry["name"]] = {
            "ordinal": ordinal, "data3d": data3d, "opposite": opposite,
            "axis_direction": axis, "step": list(step),
        }
        order.append(entry["name"])
    if sorted(row["data3d"] for row in rows.values()) != list(range(len(rows))):
        fail("direction: get3DDataValue is not a permutation: "
             f"{ {name: row['data3d'] for name, row in rows.items()} }")
    if tuple(order) != FACES:
        fail(f"direction: declaration order is {order}, expected {list(FACES)}")
    return rows, order


def size_info_table(mappings, bodies, bytecode, directions, klass):
    """`SizeInfo`: `m = get3DDataValue() + (flip ? Direction.values().length : 0)`."""
    ctor = method_body(bodies["size_info"], "private gfv$e(ji, boolean)", "size_info")
    verify_window(ctor, "size_info", "m", ((25, "putfield", "Field m:I"),))
    if not any("Method ji.d:()I" in instruction[2] for instruction in ctor):
        fail("size_info: the constructor does not read Direction.get3DDataValue")
    if not any("Field gfv.c:[Lji;" in instruction[2] for instruction in ctor):
        fail("size_info: the constructor does not add Direction.values().length")
    body = method_body(bodies["size_info"], ENUM_SCOPES["size_info"], "size_info")
    rows = {}
    for entry in push_tokens(mappings, body, bytecode, "size_info", klass):
        kinds = [token[0] for token in entry["tokens"]]
        if kinds != ["int", "field", "int"]:
            fail(f"size_info: {entry['name']} pushes {kinds}, expected "
                 f"(ordinal, Direction, flip)")
        direction = entry["tokens"][1][2]
        if direction not in directions:
            fail(f"size_info: {entry['name']} names {direction}, not a Direction")
        flip = bool(entry["tokens"][2][1])
        rows[entry["name"]] = {
            "direction": direction, "flip": flip,
            "m": directions[direction]["data3d"] + (len(directions) if flip else 0),
        }
    if sorted(row["m"] for row in rows.values()) != list(range(len(rows))):
        fail("size_info: the m indices are not a permutation: "
             f"{ {name: row['m'] for name, row in rows.items()} }")
    return rows


def adjacency_table(mappings, bodies, bytecode, directions, sizes, klass):
    """`AdjacencyInfo`: the four sample directions, the flag, four weight tables."""
    rows = {}
    body = method_body(bodies["adjacency"], ENUM_SCOPES["adjacency"], "adjacency")
    for entry in push_tokens(mappings, body, bytecode, "adjacency", klass):
        tokens = entry["tokens"]
        floats = [token[1] for token in tokens if token[0] == "float"]
        sample_dirs = [token[2] for token in tokens if token[0] == "field"
                       and token[1] == CLASSES["direction"]]
        weights = [token[2] for token in tokens if token[0] == "field"
                   and token[1] == CLASSES["size_info"]]
        if len(sample_dirs) != 4:
            fail(f"adjacency: {entry['name']} names {len(sample_dirs)} sample "
                 f"directions, expected 4: {sample_dirs}")
        if len(weights) != 32:
            fail(f"adjacency: {entry['name']} names {len(weights)} SizeInfo "
                 f"entries, expected 32")
        if len(floats) != 1:
            fail(f"adjacency: {entry['name']} pushes {len(floats)} floats, expected 1")
        flag_index = next(index for index, token in enumerate(tokens)
                          if token[0] == "float") + 1
        if tokens[flag_index][0] != "int":
            fail(f"adjacency: {entry['name']} pushes no boolean after the float")
        flag = bool(tokens[flag_index][1])
        if len(sample_dirs) != len(set(sample_dirs)):
            fail(f"adjacency: {entry['name']} repeats a sample direction")
        if any(name not in directions for name in sample_dirs):
            fail(f"adjacency: {entry['name']} names an unknown direction "
                 f"{sample_dirs}")
        rows[entry["name"]] = {
            "directions": sample_dirs,
            "do_non_cubic_weight": flag,
            "shape_parameter": floats[0],
            "weights": {
                key: weights[index * 8:(index + 1) * 8]
                for index, key in enumerate(("vert0", "vert1", "vert2", "vert3"))
            },
            "indices": {
                key: [sizes[name]["m"] for name in weights[index * 8:(index + 1) * 8]]
                for index, key in enumerate(("vert0", "vert1", "vert2", "vert3"))
            },
        }
    return rows


def vertex_remap_table(mappings, bodies, bytecode, klass):
    """`AmbientVertexRemap`: the vertex each corner is written to."""
    rows = {}
    body = method_body(bodies["vertex_remap"], ENUM_SCOPES["vertex_remap"],
                       "vertex_remap")
    for entry in push_tokens(mappings, body, bytecode, "vertex_remap", klass):
        ints = [token[1] for token in entry["tokens"] if token[0] == "int"]
        if len(ints) < 5:
            fail(f"vertex_remap: {entry['name']} pushes {ints}, expected "
                 f"(ordinal, g, h, i, j)")
        if sorted(ints[1:5]) != [0, 1, 2, 3]:
            fail(f"vertex_remap: {entry['name']} is not a permutation of the four "
                 f"vertices: {ints[1:5]}")
        rows[entry["name"]] = ints[1:5]
    return rows


def switch_map(mappings, body, bytecode, scope, direction_obf):
    """`ClientLevel$1`'s synthetic `Direction ordinal -> case` map.

    Only the direction constants are resolved: the class also reads its own
    synthetic switch array, which the mappings do not name.
    """
    case_of = {}
    pending = None
    for offset, opcode, operand in body:
        if opcode == "getstatic":
            match = re.search(r"// Field (?:([\w$]+)\.)?([\w$]+):", operand)
            if not match:
                fail(f"{scope}: unreadable field reference: {operand}")
            if match.group(1) != direction_obf:
                continue
            _owner, named = member_target(mappings, (offset, opcode, operand),
                                          direction_obf, bytecode)
            pending = named
            continue
        if opcode.startswith("iconst_") or opcode in ("bipush", "sipush"):
            if pending is not None:
                case_of[pending] = literal_value((offset, opcode, operand))[1]
                pending = None
    if not case_of:
        fail(f"{scope}: the switch map names no direction")
    return case_of


def read_arm(body, target, scope):
    """One `getShade` arm: the constant it returns and whether it is conditional."""
    by_offset = {instruction[0]: instruction for instruction in body}
    constants = []
    conditional = False
    offset = target
    while offset in by_offset:
        instruction = by_offset[offset]
        if instruction[1] == "iload_3":
            conditional = True
        if instruction[1] in ("freturn", "areturn", "ireturn"):
            break
        if instruction[1].startswith("ldc") or instruction[1].startswith("fconst"):
            constants.append(literal_value(instruction)[1])
        offset = next_offset(body, offset)
    if not constants:
        fail(f"{scope}: the arm at {target} returns no constant")
    return {"conditional": conditional,
            "values": [f32(value) for value in constants]}


def next_offset(body, offset):
    for index, instruction in enumerate(body):
        if instruction[0] == offset and index + 1 < len(body):
            return body[index + 1][0]
    return -1


def merged_values(scopes):
    """One name -> value table, refusing two different values under one name."""
    values = {}
    for rows in scopes.values():
        for name, row in rows.items():
            if name in values and f32_bits(values[name]) != f32_bits(row["value"]):
                fail(f"constant {name} means {values[name]} in one method and "
                     f"{row['value']} in another")
            values[name] = row["value"]
    return values


def _equation_windows():
    """Every ordered expression window the tier verifies, by name."""
    windows = {}
    for corner, window in CORNER_WINDOWS.items():
        windows[f"ao_face.calculate/corner_{corner}"] = window
    for corner, window in BLEND_WINDOWS.items():
        windows[f"ao_face.calculate/blend_{corner}"] = window
    for corner, window in VERTEX_WINDOWS.items():
        windows[f"ao_face.calculate/vertex_{corner}"] = window
    for direction, window in SHAPE_WINDOWS.items():
        windows[f"calculate_shape/{direction}"] = window
    windows["ao_face.calculate/shape_blend"] = SHAPE_BLEND_PINS
    windows["ao_face.calculate/centre"] = tuple(
        (offset, opcode, needle) for offset, opcode, needle, _name in CENTRE_PINS)
    windows["ao_face.calculate/gate"] = tuple(
        (offset, opcode, operand) for offset, opcode, operand, _name in GATE_PINS)
    return windows


def build(jar, mappings):
    classes = resolve_classes(mappings)
    bytecode = Bytecode(jar.payload, jar.work)
    bodies = {}
    switches = {}
    for role in BODY_ROLES:
        bodies[role], switches[role] = disassemble(bytecode, classes[role])

    facts = {
        "about": "Vanilla 1.21.1 block-model shadow and ambient-occlusion facts, "
                 "read out of the pinned client jar at the bytecode offsets the "
                 "equations execute at.",
        "format": SCHEMA_FORMAT,
        "minecraft": MC_VERSION,
        "jar_sha1": CLIENT_JAR_SHA1,
        "mappings_sha256": None,
        "extractor": EXTRACTOR,
        "extractor_version": EXTRACTOR_VERSION,
        "classes": classes,
    }

    # -- directions --------------------------------------------------------
    directions, order = direction_table(mappings, bodies, bytecode,
                                        classes["direction"])
    facts["directions"] = {
        "order": list(order),
        "table": directions,
        "semantic": "Direction's own <clinit>: declaration order, "
                    "get3DDataValue and the face normal's unit step",
    }

    # -- constants and members --------------------------------------------
    scopes = {}
    for scope, (signature, pins) in CONSTANT_PINS.items():
        role = scope.split(".")[0]
        body = method_body(bodies[role], signature, scope)
        scopes[scope] = extract_constants(body, scope, pins, signature, classes[role])
    members = {}
    for scope, (signature, pins) in MEMBER_PINS.items():
        role = scope.split(".")[0]
        body = method_body(bodies[role], signature, scope)
        members[scope] = extract_members(mappings, body, scope, pins,
                                         classes[role], bytecode)
    values = merged_values(scopes)

    # -- the equations -----------------------------------------------------
    calculate = method_body(bodies["ao_face"],
                            CONSTANT_PINS["ao_face.calculate"][0],
                            "ao_face.calculate")
    for offset, opcode, operand, _name in LOCAL_PINS:
        verify_window(calculate, "ao_face.calculate", "locals",
                      ((offset, opcode, operand),))
    for name, window in _equation_windows().items():
        if name.startswith("ao_face."):
            verify_window(calculate, "ao_face.calculate", name, window)
    for role, signature in NO_COMPARE_SCOPES:
        verify_no_comparison(method_body(bodies[role], signature, role), role)

    shape_body = method_body(bodies["model_block_renderer"],
                             CONSTANT_PINS["model_block_renderer.calculate_shape"][0],
                             "model_block_renderer.calculate_shape")
    for direction, window in SHAPE_WINDOWS.items():
        verify_window(shape_body, "calculate_shape", direction, window)

    locals_by_name = {name: {"slot": slot, "offset": offset, "opcode": opcode}
                      for offset, opcode, slot, name in LOCAL_PINS}
    # The corner windows are pinned by the *slot* each operand is read from, so
    # the side/diagonal/index numbering is recovered from the pinned local names
    # instead of being written down twice.
    slot_role = {int(slot): name for _offset, _opcode, slot, name in LOCAL_PINS}
    side_of_slot = {}
    diagonal_of_slot = {}
    for slot, name in slot_role.items():
        if name.startswith("side") and name.endswith(("_brightness", "_light")):
            side_of_slot[slot] = int(name[4])
        elif name.startswith("diagonal") and name.endswith(("_brightness", "_light")):
            diagonal_of_slot[slot] = int(name[8])
    open_of_slot = {slot: int(name[4:]) for slot, name in slot_role.items()
                    if name.startswith("open") and name[4:].isdigit()}
    if set(side_of_slot.values()) != {0, 1, 2, 3}:
        fail("the side sample slots are not four")
    if set(diagonal_of_slot.values()) != {0, 1, 2, 3}:
        fail("the diagonal sample slots are not four")
    if set(open_of_slot.values()) != {0, 1, 2, 3}:
        fail("the open flags are not four")
    facts["shade_brightness"] = {
        "full_cube": f32(values["shade_brightness_full_cube"]),
        "open": f32(values["shade_brightness_open"]),
        "predicate": "isCollisionShapeFullBlock(level, pos) ? 0.2 : 1.0",
        "method": "BlockBehaviour.getShadeBrightness",
        "members": members["block_behaviour.shade_brightness"],
    }
    facts["ambient_occlusion_face"] = {
        "method": CONSTANT_PINS["ao_face.calculate"][0],
        "corner_weight": f32(values["corner_weight"]),
        "equation": "corner = (sideA + sideB + diagonal + centre) * 0.25",
        "locals": locals_by_name,
        "corners": {
            corner: {
                "sides": [side_of_slot[int(entry[2])]
                          for entry in CORNER_WINDOWS[corner][:2]],
                "diagonal": diagonal_of_slot[int(CORNER_WINDOWS[corner][2][2])],
                "centre_slot": int(CORNER_WINDOWS[corner][3][2]),
                "brightness_slot": int(CORNER_WINDOWS[corner][5][2]),
                "light_sides": [side_of_slot[int(entry[2])]
                                for entry in BLEND_WINDOWS[corner][:2]],
                "light_diagonal": diagonal_of_slot[int(BLEND_WINDOWS[corner][2][2])],
                "vertex_field": VERTEX_WINDOWS[corner][0][2],
            }
            for corner in CORNERS
        },
        "diagonal_gate": {
            "equation": "diagonal[k] participates when open[a] || open[b]; "
                        "otherwise the corner reads side sample 0",
            "pairs": {
                str(index): [open_of_slot[int(GATE_PINS[index * 2][2])],
                             open_of_slot[int(GATE_PINS[index * 2 + 1][2])]]
                for index in range(4)
            },
            "fallback_slot": int(GATE_PINS[8][2]),
            "open_condition": "!(isViewBlocking(level, pos) && "
                              "getLightBlock(level, pos) != 0)",
            "members": members["ao_face.calculate"],
        },
        "centre": {
            "bit": 0,
            "light": "bits.get(0) || !front.isSolidRender(level, pos) "
                     "? getLightColor(front) : getLightColor(pos)",
            "brightness": "bits.get(0) ? shadeBrightness(front) "
                          ": shadeBrightness(pos)",
            "semantic": "bit 0 is set by calculateShape when the quad lies on "
                        "the block's own face plane",
        },
        "face_shade": {
            "equation": "brightness[i] *= level.getShade(direction, "
                        "quad.isShaded())",
            "member": members["ao_face.calculate"][-1],
        },
        "blend": {
            "equation": "zero -> centre, then (a + b + c + d) >> 2, masked 0xFF00FF",
            "shift": int(values["blend_shift"]),
            "mask": int(values["blend_mask"]),
        },
        "shape_blend": {
            "bit": 1,
            "equation": "brightness[corner] = sum(brightness_k * weight_vk) where "
                        "weight_vk = shape[vk[0].m] * shape[vk[1].m]",
            "requires": "bits.get(1) && adjacency.doNonCubicWeight",
            "weights_method": CONSTANT_PINS["ao_face.blend_weights"][0],
            "lane_shift": int(values["weight_lane_shift"]),
            "lane_mask": int(values["weight_lane_mask"]),
        },
    }

    # -- the tables --------------------------------------------------------
    sizes = size_info_table(mappings, bodies, bytecode, directions,
                            classes["size_info"])
    adjacency = adjacency_table(mappings, bodies, bytecode, directions, sizes,
                                classes["adjacency"])
    remap = vertex_remap_table(mappings, bodies, bytecode, classes["vertex_remap"])
    facts["size_info"] = {
        "semantic": "SizeInfo.m = get3DDataValue() + (flip ? 6 : 0), the index the "
                    "shape-weight tables select the shape array by",
        "table": sizes,
    }
    facts["adjacency"] = {
        "semantic": "AmbientOcclusionFace's in-plane sample order per face",
        "table": adjacency,
    }
    facts["vertex_remap"] = {
        "semantic": "AmbientVertexRemap: corner (g, h, i, j) -> emitted vertex",
        "table": remap,
    }

    # -- the gate ----------------------------------------------------------
    facts["ao_gate"] = {
        "equation": "Minecraft.useAmbientOcclusion() && "
                    "state.getLightEmission() == 0 && model.useAmbientOcclusion()",
        "members": members["model_block_renderer.tesselate"],
        "method": CONSTANT_PINS["model_block_renderer.tesselate"][0],
    }

    # -- face shade --------------------------------------------------------
    shade_body = method_body(bodies["client_level"],
                             CONSTANT_PINS["client_level.get_shade"][0],
                             "client_level.get_shade")
    switch = None
    for offset, opcode, _operand in shade_body:
        if opcode == "tableswitch":
            switch = switches["client_level"].get(offset)
            break
    if switch is None:
        fail("client_level.get_shade: no direction switch")
    cases = switch_map(
        mappings,
        method_body(bodies["client_level_switch"], "static {}",
                    "client_level_switch"),
        bytecode, "client_level.get_shade", classes["direction"])
    arms = {name: read_arm(shade_body, switch["cases"][case],
                           "client_level.get_shade")
            for name, case in cases.items()}
    facts["face_shade"] = {
        "semantic": "ClientLevel.getShade(Direction, shaded)",
        "constant_ambient_light": f32(values["constant_ambient_shade"]),
        "unshaded": [f32(values["unshaded_open"]),
                     f32(values["constant_ambient_shade"])],
        "directions": arms,
        "default": read_arm(shade_body, switch["default"],
                            "client_level.get_shade"),
        "switch_cases": cases,
        "members": members["client_level.get_shade"],
    }

    # -- packed light ------------------------------------------------------
    facts["light_color"] = {
        "semantic": "LevelRenderer.getLightColor(level, state, pos)",
        "emissive_light": int(values["emissive_light"]),
        "block_shift": int(values["block_light_shift"]),
        "sky_shift": int(values["sky_light_shift"]),
        "equation": "emissiveRendering ? 15728880 : "
                    "(block << 20) | (max(sky, getLightEmission()) << 4)",
        "method": CONSTANT_PINS["level_renderer.get_light_color"][0],
    }

    # -- the diagonal ------------------------------------------------------
    facts["quad_flip"] = {
        "present": False,
        "semantic": "ModelBlockRenderer never compares corner brightness to pick "
                    "a diagonal: the corner values reach the four vertices "
                    "through AmbientVertexRemap and VertexConsumer.putBulkData "
                    "emits them in the baked vertex order.",
        "no_compare_scopes": [role for role, _signature in NO_COMPARE_SCOPES],
        "bulk_data_members": members["vertex_consumer.put_bulk_data"],
    }

    facts["shape_gate"] = {
        "semantic": "calculateShape's per-direction bit pair",
        "epsilon": f32(values["shape_epsilon"]),
        "upper": f32(values["shape_upper"]),
        "bit0": "the quad lies on the block's own face plane",
        "bit1": "the quad does not span the whole face rectangle",
        "members": members["model_block_renderer.calculate_shape"],
    }

    facts["values"] = values
    facts["equation_shapes"] = {
        key: [{"offset": entry[0], "opcode": entry[1]}
              for entry in window]
        for key, window in _equation_windows().items()
    }
    facts["pins"] = {
        "constants": {scope: [{"offset": offset, "opcode": opcode, "literal": text,
                               "name": name}
                              for offset, opcode, text, name in pins]
                      for scope, (_signature, pins) in CONSTANT_PINS.items()},
        "members": {scope: [{"offset": offset, "opcode": opcode,
                             "class": expected_class(role), "member": name,
                             "descriptor": descriptor}
                            for offset, opcode, role, name, descriptor in pins]
                    for scope, (_signature, pins) in MEMBER_PINS.items()},
        "locals": [{"offset": offset, "opcode": opcode, "slot": slot, "name": name}
                   for offset, opcode, slot, name in LOCAL_PINS],
        "gates": [{"offset": offset, "opcode": opcode, "operand": operand,
                   "name": name}
                  for offset, opcode, operand, name in GATE_PINS],
        "corners": {corner: [{"offset": entry[0], "opcode": entry[1],
                              "operand": entry[2], "name": entry[3]}
                             for entry in window]
                    for corner, window in CORNER_WINDOWS.items()},
        "blend": {corner: [{"offset": entry[0], "opcode": entry[1],
                            "operand": entry[2], "name": entry[3]}
                           for entry in window]
                  for corner, window in BLEND_WINDOWS.items()},
        "shape": {direction: [{"offset": entry[0], "opcode": entry[1],
                               "needle": entry[2] if len(entry) > 2 else None}
                              for entry in window]
                  for direction, window in SHAPE_WINDOWS.items()},
    }
    self_check(facts)
    facts["canonical"] = canonical_vectors(facts)
    facts["count_ramp"] = count_ramp_comparison(facts)
    return facts


def self_check(facts):
    """Refuse a fact set that cannot describe vanilla's rule."""
    weight = facts["ambient_occlusion_face"]["corner_weight"]
    if f32_bits(weight) != f32_bits(0.25):
        fail(f"corner weight is {weight}, expected 0.25")
    full = facts["shade_brightness"]["full_cube"]
    open_ = facts["shade_brightness"]["open"]
    if f32_bits(full) != f32_bits(0.2) or f32_bits(open_) != f32_bits(1.0):
        fail(f"getShadeBrightness is {full}/{open_}, expected 0.2/1.0")
    if len(facts["directions"]["order"]) != len(FACES):
        fail("the direction table is not six faces long")
    for name in FACES:
        for key in ("adjacency", "vertex_remap"):
            if name not in facts[key]["table"]:
                fail(f"{key} has no {name} row")
        if name not in facts["face_shade"]["directions"]:
            fail(f"getShade has no {name} arm")
        row = facts["adjacency"]["table"][name]
        if len(row["directions"]) != 4:
            fail(f"adjacency {name} has {len(row['directions'])} samples")
        if len(set(row["directions"])) != 4:
            fail(f"adjacency {name} repeats a sample direction")
        for key in ("vert0", "vert1", "vert2", "vert3"):
            if len(row["weights"][key]) != 8:
                fail(f"adjacency {name}/{key} is not eight weights long")
            if len(row["indices"][key]) != 8:
                fail(f"adjacency {name}/{key} has no shape indices")
    if not facts["face_shade"]["directions"]["DOWN"]["conditional"]:
        fail("the DOWN shade must depend on constantAmbientLight")
    if not facts["face_shade"]["directions"]["UP"]["conditional"]:
        fail("the UP shade must depend on constantAmbientLight")
    for name in ("NORTH", "SOUTH", "WEST", "EAST"):
        if facts["face_shade"]["directions"][name]["conditional"]:
            fail(f"the {name} shade must not depend on constantAmbientLight")
    if facts["quad_flip"]["present"]:
        fail("a render-time quad diagonal test appeared; vanilla has none")
    if facts["light_color"]["block_shift"] != 20:
        fail("the packed block-light shift is not 20")
    if facts["light_color"]["sky_shift"] != 4:
        fail("the packed sky-light shift is not 4")
    constants = set(facts["ambient_occlusion_face"]["corners"][corner]["sides"][0]
                    for corner in CORNERS)
    if len(constants) < 2:
        fail("every corner reads the same first side sample")


# --- evaluation ------------------------------------------------------------
#
# Everything below is arithmetic over the extracted facts. Nothing here is a
# second copy of a vanilla value: the weights, the tables and the sample order
# all come from `facts`.

AIR = {"collision_full": False, "solid_render": False, "view_blocking": False,
       "light_block": 0, "light": 0x00F0, "emission": 0}


def cell(**overrides):
    """One sampled cell: the three predicates vanilla asks plus its packed light."""
    merged = dict(AIR)
    merged.update(overrides)
    return merged


def opaque(light=0x00F0, emission=0):
    """A full cube: collision-full, shape-full occluder, view blocking, light 15."""
    return cell(collision_full=True, solid_render=True, view_blocking=True,
                light_block=15, light=light, emission=emission)


def glass(light=0x00F0):
    """Collision-full but not view blocking: `getShadeBrightness` is still 0.2."""
    return cell(collision_full=True, solid_render=False, view_blocking=False,
                light_block=0, light=light)


class World:
    """A neighbourhood addressed by offsets from the block being meshed."""

    def __init__(self, cells=None):
        self.cells = dict(cells or {})

    def get(self, offset):
        return self.cells.get(tuple(offset), dict(AIR))


def shade_brightness(facts, sample):
    """`BlockBehaviour.getShadeBrightness`: the two values the term takes."""
    return facts["shade_brightness"]["full_cube"] if sample["collision_full"] \
        else facts["shade_brightness"]["open"]


def pack_light(facts, block, sky):
    return ((block & 15) << facts["light_color"]["block_shift"]
            | (sky & 15) << facts["light_color"]["sky_shift"])


def get_light_color(facts, sample):
    """`LevelRenderer.getLightColor`: emissive shortcut and the emission clamp."""
    if sample.get("emissive_rendering"):
        return facts["light_color"]["emissive_light"]
    block = sample["light"] >> facts["light_color"]["block_shift"] & 15
    sky = sample["light"] >> facts["light_color"]["sky_shift"] & 15
    return pack_light(facts, block, max(sky, sample["emission"]))


def blend_light(facts, a, b, c, centre):
    """`AmbientOcclusionFace.blend(IIII)`, evaluated per lane.

    A zero operand reads the centre sample; the four terms are then summed and
    shifted right, which truncates. The lanes cannot carry into each other
    because each is a nibble, so the per-lane form is the packed form.
    """
    shift = facts["ambient_occlusion_face"]["blend"]["shift"]
    terms = [centre if value == 0 else value for value in (a, b, c)]
    lanes = []
    for bits in (facts["light_color"]["block_shift"],
                 facts["light_color"]["sky_shift"]):
        total = sum(value >> bits & 15 for value in terms)
        total += centre >> bits & 15
        lanes.append(total >> shift & 15)
    return pack_light(facts, lanes[0], lanes[1])


def blend_light_weights(facts, lights, weights):
    """`blend(IIIIFFFF)`: the per-lane weighted sum, truncated like `f2i`."""
    block_bits = facts["light_color"]["block_shift"]
    sky_bits = facts["light_color"]["sky_shift"]
    block = int(sum((lights[index] >> block_bits & 15) * weights[index]
                    for index in range(4))) & 15
    sky = int(sum((lights[index] >> sky_bits & 15) * weights[index]
                  for index in range(4))) & 15
    return pack_light(facts, block, sky)


def face_shade(facts, direction, shaded=True, constant_ambient=False):
    """`ClientLevel.getShade(Direction, shaded)`."""
    arm = facts["face_shade"]["directions"][direction]
    if shaded:
        if arm["conditional"]:
            return arm["values"][0] if constant_ambient else arm["values"][1]
        return arm["values"][0]
    open_, ambient = facts["face_shade"]["unshaded"]
    return ambient if constant_ambient else open_


def ao_gate(facts, *, use_ambient_occlusion=True, emission=0,
            model_ambient_occlusion=True):
    """`ModelBlockRenderer.tesselateBlock`: the three-way AO admission test."""
    return bool(use_ambient_occlusion and emission == 0 and model_ambient_occlusion)


def _step(facts, direction):
    return tuple(facts["directions"]["table"][direction]["step"])


def _add(*vectors):
    total = [0, 0, 0]
    for vector in vectors:
        for index in range(3):
            total[index] += vector[index]
    return tuple(total)


def face_world(facts, direction, *, bit0=True, sides=(), gates=(), ring=(),
               kind=opaque, block=None):
    """The neighbourhood the named samples address on one face.

    `sides`/`gates`/`ring` are indices into the face's own `adjacency`
    directions and diagonal pairs, so a fixture never names a direction.
    """
    adjacency = facts["adjacency"]["table"][direction]
    names = adjacency["directions"]
    normal = _step(facts, direction)
    base = normal if bit0 else (0, 0, 0)
    cells = {}
    if block is not None:
        cells[(0, 0, 0)] = block
    for index in sides:
        cells[_add(base, _step(facts, names[index]))] = kind()
    for index in gates:
        cells[_add(_add(base, _step(facts, names[index])), normal)] = kind()
    pairs = facts["ambient_occlusion_face"]["diagonal_gate"]["pairs"]
    for index in ring:
        first, second = pairs[str(index)]
        cells[_add(base, _step(facts, names[first]),
                   _step(facts, names[second]))] = kind()
    return World(cells)


SHAPE_BOUNDS = {
    "DOWN": (1, "min"), "UP": (1, "max"),
    "NORTH": (2, "min"), "SOUTH": (2, "max"),
    "WEST": (0, "min"), "EAST": (0, "max"),
}


def shape_array(facts, bounds):
    """`calculateShape`'s twelve-entry array for a quad's block-space bounds.

    `shape[data3d]` is the bound the face reports and `shape[data3d + 6]` is
    `1 -` it, so a vertex's weight is the product of two inset fractions.
    """
    shape = [0.0] * (len(FACES) * 2)
    for name, (axis, bound) in SHAPE_BOUNDS.items():
        value = bounds[bound][axis]
        index = facts["directions"]["table"][name]["data3d"]
        shape[index] = value
        shape[index + len(FACES)] = 1.0 - value
    return shape


def calculate(facts, world, direction, *, bit0=True, shaded=True,
              constant_ambient=False, shape=None):
    """`AmbientOcclusionFace.calculate` for one face, in vanilla's own order.

    `bit0` is `calculateShape`'s bit 0: true when the quad lies on the block's
    own face plane, which is the case for every face of a full cube. `shape` is
    the twelve-entry array when the quad is a non-square face and
    `doNonCubicWeight` applies; `None` disables the blend.
    """
    adjacency = facts["adjacency"]["table"][direction]
    normal = _step(facts, direction)
    base = normal if bit0 else (0, 0, 0)
    sides = [_add(base, _step(facts, name)) for name in adjacency["directions"]]
    open_flags = [
        not (world.get(_add(side, normal))["view_blocking"]
             and world.get(_add(side, normal))["light_block"] != 0)
        for side in sides
    ]
    side_samples = [world.get(offset) for offset in sides]
    side_brightness = [shade_brightness(facts, sample) for sample in side_samples]
    side_light = [sample["light"] for sample in side_samples]
    pairs = facts["ambient_occlusion_face"]["diagonal_gate"]["pairs"]
    diagonal_brightness = []
    diagonal_light = []
    for index in range(4):
        first, second = pairs[str(index)]
        if open_flags[first] or open_flags[second]:
            offset = _add(sides[first], _step(facts, adjacency["directions"][second]))
            sample = world.get(offset)
            diagonal_brightness.append(shade_brightness(facts, sample))
            diagonal_light.append(sample["light"])
        else:
            diagonal_brightness.append(side_brightness[0])
            diagonal_light.append(side_light[0])
    front = normal
    centre_light = get_light_color(facts, world.get((0, 0, 0)))
    if bit0 or not world.get(front)["solid_render"]:
        centre_light = get_light_color(facts, world.get(front))
    centre_brightness = shade_brightness(
        facts, world.get(base if bit0 else (0, 0, 0)))
    weight = facts["ambient_occlusion_face"]["corner_weight"]
    corners = {}
    for corner in CORNERS:
        spec = facts["ambient_occlusion_face"]["corners"][corner]
        side_a, side_b = spec["sides"]
        diagonal = spec["diagonal"]
        brightness = (side_brightness[side_a] + side_brightness[side_b]
                      + diagonal_brightness[diagonal] + centre_brightness) * weight
        corners[corner] = {
            "brightness": f32(brightness),
            "light": blend_light(facts, side_light[side_a], side_light[side_b],
                                 diagonal_light[diagonal], centre_light),
        }
    if shape is not None and adjacency["do_non_cubic_weight"]:
        corners = _blend_shape(facts, corners, shape, adjacency)
    unshaded = {corner: corners[corner]["brightness"] for corner in CORNERS}
    shade = face_shade(facts, direction, shaded, constant_ambient)
    for corner in CORNERS:
        corners[corner]["brightness"] = f32(corners[corner]["brightness"] * shade)
        corners[corner]["shade"] = shade
    return {
        "direction": direction,
        "bit0": bit0,
        "open": open_flags,
        "samples": {
            "sides": [f32(value) for value in side_brightness],
            "diagonals": [f32(value) for value in diagonal_brightness],
            "centre": f32(centre_brightness),
        },
        "corners": corners,
        "unshaded": unshaded,
        "vertices": {corner: facts["vertex_remap"]["table"][direction][index]
                     for index, corner in enumerate(CORNERS)},
    }


def _blend_shape(facts, corners, shape, adjacency):
    """The `bits.get(1) && doNonCubicWeight` bilinear blend of the corners."""
    reference = [corners[corner]["brightness"] for corner in CORNERS]
    lights = [corners[corner]["light"] for corner in CORNERS]
    blended = {}
    for corner, key in zip(CORNERS, ("vert0", "vert1", "vert2", "vert3")):
        indices = adjacency["indices"][key]
        weights = [f32(shape[indices[index]] * shape[indices[index + 1]])
                   for index in (0, 2, 4, 6)]
        blended[corner] = {
            "brightness": f32(sum(f32(reference[index] * weights[index])
                                  for index in range(4))),
            "light": blend_light_weights(facts, lights, weights),
            "weights": weights,
        }
    return blended


def count_ramp(*, sides, diagonal, both):
    """The greedy mesher's rule: `if both { 0 } else { 3 - a - b - d }`.

    This is `client-port/src/mesh.rs`'s `AO_LUT`, transcribed as arithmetic so
    the oracle can diff it against vanilla instead of guessing at it. `sides` is
    the count of occluded in-plane sides (`a + b`) and `diagonal` the occluded
    diagonal bit.
    """
    if both:
        return 0
    return 3 - sides - diagonal


def count_ramp_values(facts):
    """The four values a two-bit ramp can carry, darkest first."""
    return [f32(0.4 + 0.2 * step) for step in range(4)]


def count_ramp_comparison(facts):
    """Exhaustive diff: the greedy ramp against vanilla over the sample domain.

    The domain is every combination of occluded in-plane sides, an occluded
    diagonal cell, and occluded front-adjacent gate cells -- the five bits that
    decide one corner. It is a *derived* comparison: the cases the ramp gets
    wrong are recomputed from the extracted formula, so a fix in the greedy path
    empties this table without an edit here.
    """
    weight = facts["ambient_occlusion_face"]["corner_weight"]
    full = facts["shade_brightness"]["full_cube"]
    open_ = facts["shade_brightness"]["open"]
    reachable = [f32((full * count + open_ * (3 - count) + open_) * weight)
                 for count in range(4)]
    divergent = []
    for side_a in (0, 1):
        for side_b in (0, 1):
            for diagonal in (0, 1):
                for gate_a in (0, 1):
                    for gate_b in (0, 1):
                        gated = diagonal if not (gate_a and gate_b) else side_a
                        occluded = side_a + side_b + gated
                        vanilla = f32((full * occluded
                                       + open_ * (3 - occluded) + open_) * weight)
                        both = bool(side_a and side_b)
                        ramp = count_ramp(sides=side_a + side_b,
                                          diagonal=diagonal, both=both)
                        megu = count_ramp_values(facts)[ramp]
                        if f32_bits(vanilla) != f32_bits(megu):
                            divergent.append({
                                "sides_occluded": side_a + side_b,
                                "sides": [side_a, side_b],
                                "diagonal_occluded": diagonal,
                                "gate_cells_occluded": gate_a + gate_b,
                                "both_sides_occluded": both,
                                "vanilla": vanilla,
                                "count_ramp": megu,
                                "delta": f32(vanilla - megu),
                            })
    return {
        "semantic": "client-port/src/mesh.rs AO_LUT/shade_fast evaluated against "
                    "AmbientOcclusionFace over the on-plane full-cube domain",
        "domain": "on-plane full cube: bit0 true, centre 1.0, and the five bits "
                  "that decide one corner (two sides, the diagonal cell and the "
                  "two front-adjacent gate cells)",
        "cases": 32,
        "reachable_corner_values": reachable,
        "divergences": divergent,
        "divergence_count": len(divergent),
    }


def canonical_vectors(facts):
    """The reference cases a Rust test pins, evaluated from the extracted facts."""
    cases = []

    def record(name, result, note):
        cases.append({
            "name": name,
            "note": note,
            "direction": result["direction"],
            "bit0": result["bit0"],
            "open": result["open"],
            "samples": result["samples"],
            "brightness": {corner: result["corners"][corner]["brightness"]
                           for corner in CORNERS},
            "unshaded": dict(result["unshaded"]),
            "light": {corner: result["corners"][corner]["light"]
                      for corner in CORNERS},
            "shade": result["corners"]["g"]["shade"],
            "vertices": result["vertices"],
        })

    record("open_top", calculate(facts, World(), "UP"),
           "every sample open: one brightness, the face's own shade")
    record("one_side", calculate(facts, face_world(facts, "UP", sides=(0,)), "UP"),
           "one in-plane side occluded by a full cube, its gate cell open")
    # The two `two_sides` rows populate corner `h` (sides 0 and 2, diagonal 0),
    # which is corner 0 of `client-port/src/ambient_occlusion.rs`, so the same
    # fixture pins both sides of the seam.
    record("two_sides_open_gate",
           calculate(facts, face_world(facts, "UP", sides=(0, 2)), "UP"),
           "two occluded sides with their gate cells open: vanilla keeps the "
           "diagonal, so the corner is 0.6 and not the ramp's 0.4")
    record("two_sides_closed_ring",
           calculate(facts, face_world(facts, "UP", sides=(0, 2), ring=(0,)), "UP"),
           "the same two occluded sides with the diagonal cell also occluding: "
           "0.4, the darkest an on-plane face reaches")
    record("down_face",
           calculate(facts, face_world(facts, "DOWN", sides=(0,)), "DOWN"),
           "the same rule on DOWN, sampled through DOWN's own adjacency table")
    record("inset_face",
           calculate(facts, face_world(facts, "UP", bit0=False, block=opaque()),
                     "UP", bit0=False),
           "a quad inset from the block's face plane samples the block itself "
           "for the centre term, so a collision-full block contributes 0.2")
    record("inset_darkest",
           calculate(facts, face_world(facts, "UP", bit0=False, block=opaque(),
                                       sides=(0, 1, 2, 3), ring=(0, 1, 2, 3)),
                     "UP", bit0=False),
           "the darkest reachable corner: four closed samples against the "
           "block's own 0.2 centre")
    record("glass_gate",
           calculate(facts, face_world(facts, "UP", sides=(0,), gates=(0,),
                                       ring=(0,), kind=glass), "UP"),
           "glass is collision-full but not view blocking, so the gate stays "
           "open while the brightness term is still 0.2")
    record("nether_shade",
           calculate(facts, face_world(facts, "UP"), "UP", constant_ambient=True),
           "constantAmbientLight lifts the face shade to 0.9")
    record("unshaded", calculate(facts, face_world(facts, "DOWN"), "DOWN",
                                 shaded=False),
           "an unshaded quad takes 1.0 (0.9 under constantAmbientLight)")
    record("inset_shape_blend",
           calculate(facts, face_world(facts, "UP", bit0=False, block=opaque(),
                                       sides=(0,)), "UP", bit0=False,
                     shape=shape_array(facts, {"min": [0.0, 0.0, 0.0],
                                               "max": [0.5, 0.0, 0.25]})),
           "an inset quad that does not span the face rectangle: the "
           "doNonCubicWeight blend fades the four corners instead of snapping "
           "each vertex to one of them")
    return cases


# --- verification ----------------------------------------------------------


def rust_constants(source):
    """`const NAME: f32 = ...;` and `[f32; N]` tables from one Rust source file."""
    scalars = {}
    vectors = {}
    for match in re.finditer(r"(?m)^\s*(?:pub )?const ([A-Z0-9_]+): f32 = ([^;]+);",
                             source):
        value = _rust_float(match.group(2))
        if value is not None:
            scalars[match.group(1)] = value
    for match in re.finditer(
            r"(?m)^\s*(?:pub )?const ([A-Z0-9_]+): \[f32; (\d+)\] = \[([^\]]+)\];",
            source):
        body = match.group(3).strip()
        repeat = re.fullmatch(r"([^;]+);\s*(\d+)", body)
        if repeat:
            value = _rust_float(repeat.group(1))
            if value is not None:
                vectors[match.group(1)] = [value] * int(repeat.group(2))
            continue
        values = [part.strip() for part in body.split(",") if part.strip()]
        if len(values) == 1 and match.group(2) != "1":
            values = values * int(match.group(2))
        parsed = [_rust_float(value) for value in values]
        if all(value is not None for value in parsed):
            vectors[match.group(1)] = parsed
    return scalars, vectors


def _rust_float(text):
    """One plain Rust float literal, or None when the initializer is an expression."""
    literal = text.strip().replace("_", "")
    if literal.endswith(("f32", "f64")):
        literal = literal[:-3]
    try:
        return f32(float(literal))
    except ValueError:
        return None


def rust_function_body(source, name):
    """The body of `fn name(...)` by brace matching, or None."""
    match = re.search(
        r"(?m)^\s*(?:pub )?(?:const )?(?:unsafe )?fn " + re.escape(name) + r"\(",
        source)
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


def strip_line_comments(source):
    return "\n".join(line.split("//", 1)[0] for line in source.splitlines())


def normalize(source):
    """Collapse whitespace so a landmark survives rustfmt's line breaking."""
    collapsed = re.sub(r"\s+", " ", source).strip()
    collapsed = re.sub(r"\(\s+", "(", collapsed)
    collapsed = re.sub(r"\s+\)", ")", collapsed)
    return re.sub(r",\s*\)", ")", collapsed)


def check_occlusion_rust(source, facts):
    """Compare every value the owning faithful module carries against the jar."""
    problems = []
    scalars, vectors = rust_constants(source)
    brightness = facts["shade_brightness"]
    bands = brightness_bands(facts)
    if f32_bits(scalars.get("SHADE_BRIGHTNESS_FULL_CUBE", -1.0)) != \
            f32_bits(brightness["full_cube"]):
        problems.append(
            "ambient_occlusion.rs: SHADE_BRIGHTNESS_FULL_CUBE is "
            f"{scalars.get('SHADE_BRIGHTNESS_FULL_CUBE')}, oracle "
            f"{brightness['full_cube']}")
    if f32_bits(scalars.get("SHADE_BRIGHTNESS_OPEN", -1.0)) != \
            f32_bits(brightness["open"]):
        problems.append(
            "ambient_occlusion.rs: SHADE_BRIGHTNESS_OPEN is "
            f"{scalars.get('SHADE_BRIGHTNESS_OPEN')}, oracle {brightness['open']}")
    table = vectors.get("AO_BRIGHTNESS")
    if table is None:
        problems.append("ambient_occlusion.rs: AO_BRIGHTNESS is missing")
    elif [f32_bits(value) for value in table] != [f32_bits(value) for value in bands]:
        problems.append(
            f"ambient_occlusion.rs: AO_BRIGHTNESS is {table}, oracle {bands}")
    body = rust_function_body(source, "blend")
    if body is None:
        problems.append("ambient_occlusion.rs: blend is missing")
    else:
        normalized = normalize(strip_line_comments(body))
        shift = facts["ambient_occlusion_face"]["blend"]["shift"]
        if f">> {shift}" not in normalized:
            problems.append(
                f"ambient_occlusion.rs: blend does not shift by {shift}")
        if "== 0" not in normalized:
            problems.append(
                "ambient_occlusion.rs: blend does not substitute a zero sample")
    corners = rust_function_body(source, "face_corners")
    if corners is None:
        problems.append("ambient_occlusion.rs: face_corners is missing")
    else:
        normalized = normalize(strip_line_comments(corners))
        if "samples.sides[0]" not in normalized:
            problems.append(
                "ambient_occlusion.rs: the closed gate does not fall back to "
                "side sample 0")
    if "AO_BRIGHTNESS" not in source and \
            f32_bits(scalars.get("SHADE_BRIGHTNESS_FULL_CUBE", -1.0)) != \
            f32_bits(brightness["full_cube"]):
        problems.append("ambient_occlusion.rs: the corner ramp is nowhere in the "
                        "module")
    return problems


def brightness_bands(facts):
    """The five corner brightness values the four weighted terms can produce.

    A corner is `(sum of four terms) * 0.25` and each term is `0.2` or `1.0`, so
    the whole domain is the count of full-cube samples, brightest first. The
    module folds the weight into this table instead of multiplying per corner,
    which is why the check compares the table and not the per-corner call.
    """
    full = facts["shade_brightness"]["full_cube"]
    open_ = facts["shade_brightness"]["open"]
    weight = facts["ambient_occlusion_face"]["corner_weight"]
    bands = [f32((full * count + open_ * (4 - count)) * weight)
             for count in range(5)]
    if f32_bits(bands[0]) != f32_bits(open_):
        fail(f"the brightest corner is {bands[0]}, not {open_}")
    if f32_bits(bands[-1]) != f32_bits(full):
        fail(f"the darkest corner is {bands[-1]}, not {full}")
    if any(bands[index] <= bands[index + 1] for index in range(4)):
        fail(f"the corner brightness table is not strictly descending: {bands}")
    return bands


def occlusion_gaps(source):
    """Gaps in the faithful module that are real but not value mismatches.

    Landmark matching is case-insensitive so `DO_NON_CUBIC_WEIGHT` counts as the
    ported `doNonCubicWeight`, the same way `view_blocking` counts as the gate
    predicate. Each gap closes when the module owns the behaviour, so a
    regression reopens it.
    """
    gaps = []
    lowered = source.lower()
    if "do_non_cubic_weight" not in lowered:
        gaps.append("ambient_occlusion.rs: the bits.get(1)/doNonCubicWeight shape "
                    "blend is not ported, so a non-square quad snaps each vertex "
                    "to one corner")
    if "diagonal_open" in source and "view_blocking" not in source:
        gaps.append("ambient_occlusion.rs: the gate arrives as `diagonal_open[4]` "
                    "from the caller while `AoSample`'s single bool drives "
                    "`getShadeBrightness`, but vanilla asks two independent "
                    "predicates — the gate is `!(isViewBlocking && "
                    "getLightBlock() != 0)` and the brightness term is "
                    "`isCollisionShapeFullBlock` — so a caller that derives both "
                    "from one opacity test diverges on glass and on leaves")
    if "shape_blend" not in source:
        gaps.append("ambient_occlusion.rs: the shape blend is not exposed, so an "
                    "inset quad cannot blend its four corners")
    return gaps


# The landmarks the greedy path must carry once it implements
# `AmbientOcclusionFace`: the four-term sum with its centre and gate, the
# five-level corner encode, and the shared admission test.
GREEDY_LANDMARKS = (
    ("CORNER_SAMPLES", "the per-corner (side, side, diagonal) pairing"),
    ("centre_full", "the centre term of the four-sample sum"),
    ("gate_open", "the diagonal gate predicate"),
    ("ao_slot", "the five-level encode onto the four-slot wire"),
    ("AO_LEVEL_CLOSED", "the darkest 0.2 step"),
)

# The ramp that the greedy path used to carry: `if both { 0 } else { 3 - a - b
# - d }` over three samples. Its presence means the defect class came back.
LEGACY_RAMP_LANDMARKS = ("if both", "3 - ")


def check_mesh_rust(source, facts):
    """Report a regression of the greedy AO rule, or an unrecognised one.

    The greedy path is the default for every opaque full cube
    (`vanilla_block_models.rs` returns `None` for them), so this comparison is
    the P0 the audit left open. It is derived twice over: the occupancy-count
    ramp is recognised by its own landmarks and the vanilla shape by its, and
    the 32-case table the ramp got wrong is recomputed from the extracted
    formula, so a re-read of the bytecode empties it without an edit here.
    """
    body = normalize(strip_line_comments("\n".join(
        part for part in (rust_function_body(source, "build_ao_lut"),
                          rust_function_body(source, "shade_fast")) if part)))
    if not body:
        return [{"text": "mesh.rs: no shade_fast to compare; the greedy AO path "
                         "cannot be certified"}]
    if any(landmark in body for landmark in LEGACY_RAMP_LANDMARKS):
        ramp = facts["count_ramp"]
        detail = ", ".join(
            f"sides={row['sides']} diagonal_occluded="
            f"{row['diagonal_occluded']} gate_cells_occluded="
            f"{row['gate_cells_occluded']}: vanilla "
            f"{f32_literal(row['vanilla'])} vs ramp "
            f"{f32_literal(row['count_ramp'])}"
            for row in ramp["divergences"][:3])
        return [{"text": "mesh.rs: the occupancy-count AO ramp is back; it "
                         "diverges from AmbientOcclusionFace in "
                         f"{ramp['divergence_count']} of the enumerated "
                         f"on-plane full-cube cases ({detail}"
                         f"{', ...' if ramp['divergence_count'] > 3 else ''})"}]
    missing = [f"{name} ({why})" for name, why in GREEDY_LANDMARKS
               if name not in source]
    if missing:
        return [{"text": "mesh.rs: the greedy AO rule is not the vanilla "
                         "four-term average (missing " + ", ".join(missing) +
                         "). Re-read "
                         "ModelBlockRenderer$AmbientOcclusionFace and extend "
                         "this check instead of assuming the greedy path is "
                         "exact"}]
    return []


def check_shape_weight_table(source, facts):
    """Compare `SHAPE_WEIGHT_INDICES` against the jar's `AdjacencyInfo` tables.

    The table is vanilla content, so it may only live in Rust when the oracle
    re-derives every entry from the pinned jar; this is that derivation.
    """
    match = re.search(
        r"pub const SHAPE_WEIGHT_INDICES: \[\[\[u8; 8\]; 4\]; 6\] = \[(.*?)\n\];",
        source, re.S)
    if match is None:
        return ["ambient_occlusion.rs: SHAPE_WEIGHT_INDICES is missing, so the "
                "shape blend has no `SizeInfo` weights"]
    text = re.sub(r"//[^\n]*", "", match.group(1))
    found = [int(value) for value in re.findall(r"\d+", text)]
    expected = []
    for name in FACES:
        row = facts["adjacency"]["table"][name]["indices"]
        for corner in ("vert0", "vert1", "vert2", "vert3"):
            expected.extend(row[corner])
    if found != expected:
        return [f"ambient_occlusion.rs: SHAPE_WEIGHT_INDICES is {found[:8]}..., "
                f"the jar's AdjacencyInfo is {expected[:8]}..."]
    return []


def check_blocked_upstream(mesh_source, occlusion_source):
    """Fail when a blocked item's owning landmark is gone; print it otherwise.

    Each entry names the file that still has to change. The part this tier can
    own is the predicate or the encode it requires, so losing that landmark is
    what makes the item fail again.
    """
    problems = []
    for entry in BLOCKED_UPSTREAM:
        joined = mesh_source + "\n" + occlusion_source
        missing = [name for name in entry["requires"] if name not in joined]
        if missing:
            problems.append(
                f"{entry['id']}: the owning landmark {missing} is missing from "
                f"client-port; {entry['reason']}")
    return problems


def check_ao_shade(source, facts, path):
    """The two 2-bit `AO_SHADE` copies must at least match the ramp they encode."""
    ramp = count_ramp_values(facts)
    table = None
    scalars, vectors = rust_constants(source)
    if "AO_SHADE" in vectors:
        table = vectors["AO_SHADE"]
    else:
        match = re.search(r"const AO_SHADE = array<f32, 4>\(([^)]*)\)", source)
        if match:
            table = [_rust_float(part) for part in match.group(1).split(",")
                     if part.strip()]
    if table is None:
        return []
    if [f32_bits(value) for value in table] != [f32_bits(value) for value in ramp]:
        return [f"{path}: AO_SHADE is {table}, the count ramp is {ramp}; a two-bit "
                f"encoding cannot carry any other value"]
    return []


def verify(facts, strict):
    failures = []
    warnings = []
    occlusion_source = OCCLUSION_RS.read_text()
    mesh_source = MESH_RS.read_text() if MESH_RS.is_file() else ""
    failures.extend(check_occlusion_rust(occlusion_source, facts))
    failures.extend(check_shape_weight_table(occlusion_source, facts))
    failures.extend(check_blocked_upstream(mesh_source, occlusion_source))
    from rust_module_files import read_rust_module_text

    for path in (RENDERER_RS, SUBWORLD_RS):
        if path.is_file():
            failures.extend(check_ao_shade(read_rust_module_text(path), facts,
                                           str(path.relative_to(ROOT))))
    if MESH_RS.is_file():
        for entry in check_mesh_rust(mesh_source, facts):
            # A regression of a rule this tier owns is a failure; an
            # unrecognised rule is reported and refuses `--strict`.
            failures.append(entry["text"])

    for text in failures:
        print(f"divergence: {text}", file=sys.stderr)
    for text in warnings:
        print(f"open (owns another lane): {text}", file=sys.stderr)
    for text in occlusion_gaps(occlusion_source):
        print(f"note: {text}", file=sys.stderr)
    for entry in BLOCKED_UPSTREAM:
        print(f"blocked upstream [{entry['id']}]: {entry['reason']} "
              f"-- owner: {entry['owner']}", file=sys.stderr)

    if not failures:
        print("client-port/src/ambient_occlusion.rs matches the bytecode oracle "
              f"({len(facts['values'])} pinned constants, "
              f"{len(facts['canonical'])} canonical faces, "
              f"{len(facts['directions']['order'])} faces, "
              f"{sum(len(row['directions']) for row in facts['adjacency']['table'].values())} "
              "sample directions)")
    ramp = facts["count_ramp"]
    if ramp["divergence_count"] == 0:
        print("the greedy AO ramp agrees with AmbientOcclusionFace on every "
              "enumerated on-plane full-cube case")
    status = 1 if failures else 0
    if strict and (failures or warnings):
        status = 1
        print("strict: refusing to pass while the divergences above are open",
              file=sys.stderr)
    return status


# --- output ----------------------------------------------------------------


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


def emit_rust_test(facts):
    """Print the corner-0 vectors as a `#[test]` a reviewer can diff.

    Corner 0 of `client-port/src/ambient_occlusion.rs` is
    `(side -u, side -v, diagonal -u-v, centre)`, which is the oracle's `h`
    corner, so each row is one canonical case expressed in the module's own
    indexing. The committed test is the authority; this is the regeneration
    path, so a re-read of the bytecode shows up as a diff of these numbers.

    Cases that differ only in `getShade` (`down_face`, `nether_shade`,
    `unshaded`) share their corner vector with a case already emitted, so the
    rows are deduplicated by fixture: those cases are pinned by the shade
    assertions in `tests/vanilla_mesh_shadow_oracle_test.py`, not here.
    """
    full = facts["shade_brightness"]["full_cube"]
    rows = []
    seen = set()
    for case in facts["canonical"]:
        if case["name"] == "inset_shape_blend":
            continue
        samples = case["samples"]
        row = (
            case["name"],
            samples["sides"][0] == full,
            samples["sides"][2] == full,
            samples["diagonals"][0] == full,
            samples["centre"] == full,
            case["unshaded"]["h"],
        )
        if row[1:] in seen:
            continue
        seen.add(row[1:])
        rows.append(row)
    lines = [
        "    /// Bytecode-oracle vectors from `tools/vanilla_mesh_shadow_oracle.py`.",
        "    ///",
        "    /// Each row is `(name, side -u full, side -v full, diagonal full,",
        "    /// centre full, expected corner 0)`; vanilla is",
        "    /// `(sideA + sideB + gatedDiagonal + centre) * 0.25` with the gate on the",
        "    /// front-adjacent cells and the centre term the front cell (1.0) or the",
        "    /// block itself (0.2).",
        "    #[test]",
        "    fn oracle_canonical_corners_match_the_bytecode_vectors() {",
        "        const CASES: [(&str, bool, bool, bool, bool, f32); {}] = ["
        .format(len(rows)),
    ]
    for name, side_u, side_v, diagonal, centre, expected in rows:
        lines.append(
            '            ("{}", {}, {}, {}, {}, {}),'.format(
                name, str(side_u).lower(), str(side_v).lower(),
                str(diagonal).lower(), str(centre).lower(),
                f32_literal(expected)))
    lines.extend([
        "        ];",
        "        for (name, side_u, side_v, diagonal, centre, expected) in CASES {",
        "            let brightness = first_corner(side_u, side_v, diagonal, centre);",
        "            assert!(",
        "                (brightness - expected).abs() < 1.0e-6,",
        '                "{name}: {brightness} vs {expected}"',
        "            );",
        "        }",
        "    }",
    ])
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


class PinnedJar:
    """The pinned client jar: members plus a scratch dir for javap."""

    def __init__(self, payload, work):
        self.payload = payload
        self.work = work
        if hashlib.sha1(payload).hexdigest() != CLIENT_JAR_SHA1:
            fail("not the pinned 1.21.1 client jar")
        self.archive = zipfile.ZipFile(io.BytesIO(payload))
        self.members = set(self.archive.namelist())

    def has(self, member):
        return member in self.members


def main(argv=None):
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--jar", type=Path, default=DEFAULT_JAR)
    parser.add_argument("--mappings", type=Path, default=DEFAULT_MAPPINGS)
    parser.add_argument("--verify", action="store_true",
                        help="compare the bytecode facts with the mesher and "
                             "ambient_occlusion.rs")
    parser.add_argument("--strict", action="store_true",
                        help="with --verify: fail on a missing oracle input and on "
                             "the proven greedy-path divergences")
    parser.add_argument("--allow-missing-oracle", action="store_true",
                        help="with --verify: pass when the jar or mappings are absent")
    parser.add_argument("--dump", action="store_true", help="print the extracted facts")
    parser.add_argument("--json", type=Path, help="write the extracted facts here")
    parser.add_argument("--emit-rust-test", action="store_true",
                        help="print the Rust test pinning the canonical vectors")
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
        print(f"vanilla_mesh_shadow_oracle: missing {', '.join(present)} "
              f"(set MEGU_VANILLA_CLIENT_JAR / MEGU_VANILLA_MAPPINGS)",
              file=sys.stderr)
        return 2
    try:
        payload, mappings = load_inputs(args)
        with tempfile.TemporaryDirectory(prefix="megu-mesh-shadow-oracle-") as work:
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
        print(f"vanilla_mesh_shadow_oracle: {error}", file=sys.stderr)
        return 2
    except OSError as error:
        print(f"vanilla_mesh_shadow_oracle: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
