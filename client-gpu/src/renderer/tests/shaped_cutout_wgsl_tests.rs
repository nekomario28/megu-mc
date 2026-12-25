// SPDX-License-Identifier: LGPL-3.0-or-later

use super::super::{lit_wgsl, shaped_cutout_lit_wgsl};

#[test]
fn shaped_cutout_shader_reads_texture_alpha_before_discard() {
    for shader_f16 in [false, true] {
        let shaped = shaped_cutout_lit_wgsl(&lit_wgsl(shader_f16));
        assert!(
            shaped.contains("fn shaped_atlas_sample"),
            "alpha-aware sampler missing (f16={shader_f16})"
        );
        assert!(
            shaped.contains("let sprite_id = sprite & 0x7fffffffu;"),
            "the sampler must mask the render-type bit off the sprite index (f16={shader_f16})"
        );
        assert!(
            shaped.contains("var texel = shaped_atlas_sample(in.atlas_index, in.uv);"),
            "fragment does not use alpha-aware sampler (f16={shader_f16})"
        );
        assert!(
            !shaped
                .contains("var texel = vec4<f32>(atlas_sample(in.atlas_index, in.uv), 1.0);"),
            "alpha-dropping texel assignment survived (f16={shader_f16})"
        );
        // Vanilla has two cutout thresholds and
        // `ItemBlockRenderTypes.getChunkRenderType` picks between them
        // per block state; the splice reads that bit instead of
        // collapsing every shaped face onto `rendertype_cutout`.
        assert!(
            shaped.contains(
                "if texel.a < select(0.1, 0.5, (in.atlas_index & 0x80000000u) != 0u) {"
            ),
            "the shaped discard must select the vanilla cutout threshold from \
             the render-type bit (f16={shader_f16})"
        );
        assert!(
            shaped.contains("if texel.a < 0.1 {"),
            "the BER/entity lanes keep vanilla rendertype_cutout's 0.1 (f16={shader_f16})"
        );
    }
}
