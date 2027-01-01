// SPDX-License-Identifier: LGPL-3.0-or-later
//! Regression tests for Vanilla 1.21.1 lighting parity uncovered by
//! `tools/vanilla_light_nibble_oracle.py`.

use megu_core::lighting::{Face, FaceOcclusion, Half, LightBlock};

#[test]
fn opaque_full_cube_emitter_radiates_through_all_six_faces() {
    let air = LightBlock::new(0, 0);
    // Vanilla `LightEngine.isEmptyShape`: full opaque emitters (sculk_catalyst,
    // glowstone, sea_lantern, magma_block, redstone_lamp) have `opacity = 15`
    // and `useShapeForLightOcclusion() == false`, so they radiate outward while
    // blocking inbound light via `target.opacity == 15`.
    let sculk_catalyst = LightBlock::with_occlusion(15, 6, FaceOcclusion::FULL);
    let top_slab = LightBlock::with_occlusion(0, 0, FaceOcclusion::slab(Half::Top));
    assert_eq!(sculk_catalyst.transmitted(Face::North, air, 6), 5);
    assert_eq!(sculk_catalyst.transmitted(Face::Down, air, 6), 5);
    assert_eq!(
        sculk_catalyst.transmitted(Face::Down, top_slab, 6),
        0,
        "neighbor full UP face must still seal downward emission"
    );
    assert_eq!(air.transmitted(Face::South, sculk_catalyst, 15), 0);
}
