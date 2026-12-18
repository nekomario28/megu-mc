// SPDX-License-Identifier: LGPL-3.0-or-later
//! Audit `gfx-texture-filtering-mipmap` **TF-1**: vanilla has two cutout alpha
//! thresholds and the chunk render type picks between them.
//!
//! `rendertype_cutout.fsh` discards `alpha < 0.1`, `rendertype_cutout_mipped.fsh`
//! discards `alpha < 0.5`, and `ItemBlockRenderTypes.getChunkRenderType`
//! resolves the mipped one from the block's class facts (every other cutout
//! block falls through to `cutout` or `solid`). Megu's merged terrain module
//! therefore carries the decision per material — bit 30 of the face-table word,
//! forwarded to the fragment in the sprite frame's free `anim.z` lane — and the
//! shaped-terrain splice reads the same bit from bit 31 of the vertex's
//! `atlas_index` (`SHAPED_CUTOUT_MIPPED_BIT`; the renderer's own
//! `shaped_cutout_wgsl_tests` pins that splice). The remaining non-mipped
//! consumers — `lit_fs`'s entity/BER lanes — keep vanilla `cutout`'s 0.1.

use megu_client_gpu::subworld_render::{
    lit_wgsl, lit_wgsl_f16, COMPOSITE_LIT_WGSL, COMPOSITE_TERRAIN_WGSL,
};
use wgpu::naga::{
    front::wgsl,
    valid::{Capabilities, ValidationFlags, Validator},
};

fn parse(name: &str, source: &str) {
    let module = wgsl::parse_str(source).unwrap_or_else(|err| {
        panic!(
            "{name}: naga WGSL parse failed:\n{}",
            err.emit_to_string(source)
        )
    });
    Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .unwrap_or_else(|err| {
            panic!(
                "{name}: naga validation failed:\n{}",
                err.emit_to_string(source)
            )
        });
}

/// `terrain_fs` reads the material's `cutout_mipped` bit and selects between
/// the two vanilla thresholds; the frame table keeps the sprite index maskable
/// next to that bit.
#[test]
fn terrain_alpha_test_selects_between_the_two_vanilla_cutout_thresholds() {
    let source = COMPOSITE_TERRAIN_WGSL;
    assert!(
        source.contains("if texel.a < select(0.1, 0.5, in.atlas_anim.z > 0.5) {"),
        "terrain_fs must pick the vanilla cutout threshold from the material flag"
    );
    assert!(
        source.contains("let sprite_id = material & 0x3fffffffu;"),
        "the sprite index must mask off both material bits"
    );
    assert!(
        source.contains("frame.anim.z = select(0.0, 1.0, (material & 0x40000000u) != 0u);"),
        "the cutout_mipped bit must reach the fragment through `anim.z`"
    );
    // The out-of-range sentinel is all index bits set, so a missing face still
    // lands past the table (zero frame = white) instead of aliasing a sprite
    // index or the flag bits.
    assert!(
        source.contains("return 0x3fffffffu;"),
        "the missing-face sentinel must match the sprite-index mask"
    );
    parse("COMPOSITE_TERRAIN_WGSL", source);
}

/// `cutout_mipped` is a chunk-render-type decision, and shaped terrain now
/// selects it per block state (see the module doc); entity/BER geometry stays
/// vanilla `cutout`/`entity_cutout`, where every block keeps 0.1 — a blanket
/// 0.5 would erase partial-coverage plant and pane texels.
#[test]
fn lit_and_entity_ber_fragments_keep_the_vanilla_cutout_threshold() {
    for (name, source) in [
        ("COMPOSITE_LIT_WGSL", COMPOSITE_LIT_WGSL.to_string()),
        ("lit_wgsl_f16", lit_wgsl_f16()),
        ("lit_wgsl_f32", lit_wgsl(false).into_owned()),
    ] {
        assert!(
            source.contains("if texel.a < 0.1 {"),
            "{name} lost the vanilla cutout threshold"
        );
        assert!(
            !source.contains("0.5, in.atlas_anim.z"),
            "{name} must not inherit the mipped cutout threshold"
        );
        parse(name, &source);
    }
}
