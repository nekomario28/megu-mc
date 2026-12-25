// SPDX-License-Identifier: LGPL-3.0-or-later
//! World-environment tests: weather, biome tinting, lighting, ambience and sky.

use super::*;

#[test]
pub(in crate::window) fn rain_stays_live_then_drains_smoothly_over_twenty_seconds() {
    let mut ramp = RainWetnessRamp::default();
    assert_eq!(ramp.update(1.0, 1.0 / 60.0), 1.0);
    let after_stop = (0..10).fold(0.0, |_, _| ramp.update(0.0, 1.0));
    assert!((after_stop - 0.5).abs() < 0.001);
    let fully_dry = (0..10).fold(0.0, |_, _| ramp.update(0.0, 1.0));
    assert_eq!(fully_dry, 0.0);
    assert_eq!(ramp.update(0.0, 1.0), 0.0);
}

/// `biome_visuals` drives the camera `SpecialEffects` colours: swamp
/// and nether_wastes must not collapse onto the plains defaults the
/// renderer falls back to, and the palette id lookup must land on the
/// artifact's own `0xRRGGBB` values.
#[test]
#[cfg(megu_vanilla_data)]
pub(in crate::window) fn biome_atmosphere_colors_come_from_world_facts() {
    let facts = world_facts_test();
    // Palette ids are the alphabetical registry order: plains = 39,
    // swamp = 53, nether_wastes = 34 (pinned by
    // `VANILLA_BIOME_CLIMATES_1_21_1`'s positions).
    let plains = facts.biome_sky_fog(39).expect("plains biome visuals");
    let swamp = facts.biome_sky_fog(53).expect("swamp biome visuals");
    let nether = facts
        .biome_sky_fog(34)
        .expect("nether_wastes biome visuals");
    // Swamp shares plains' sky/fog but not its water-fog; the Nether
    // biome differs on sky and fog.
    assert_ne!(swamp.water_fog, plains.water_fog);
    assert_ne!(nether.sky, plains.sky);
    assert_ne!(nether.fog, plains.fog);
    // `live_biome_atmosphere` converts the artifact's `0xRRGGBB` into
    // the sRGB floats `set_biome_sky_fog_colors` consumes; with no
    // resident chunk column it must degrade to `None`, not a guess.
    let live = LiveSession::offline_with_null_audio();
    assert!(live_biome_atmosphere(&live, [0.5, 64.0, 0.5]).is_none());
}

/// R-2: the animated path covers the families that used to fall through
/// `live_animated_ber_state`'s catch-all — the state mapping must produce a
/// BER state for each of them.
#[test]
pub(in crate::window) fn animated_ber_state_covers_the_dropped_families() {
    use megu_client::world::BlockEntityVisualState as V;
    let identity = &mut |_: [i32; 3], target: f32| target;
    let inputs = BerVisualInputs {
        snapshot: None,
        beacon_yaw_rad: 0.0,
        sign_hanging: false,
    };
    let cases = [
        (V::Conduit { active: true }, VanillaBerExtendedKind::Conduit),
        (
            V::Piston {
                extending: true,
                facing: 1,
            },
            VanillaBerExtendedKind::MovingPiston,
        ),
        (V::EndPortal, VanillaBerExtendedKind::EndPortal),
        (V::EndGateway, VanillaBerExtendedKind::EndGateway),
    ];
    for (visual, expected) in cases {
        let state = animated_ber_state(visual, [3, 64, -7], 0.25, &inputs, identity)
            .unwrap_or_else(|| panic!("no BER state for {expected:?}"));
        assert_eq!(state.kind(), expected);
        assert!(!build_extended_ber_mesh(expected, state).quads.is_empty());
    }
    // A piston extension starts at progress 0 and parks at 1.
    let extended = animated_ber_state(
        V::Piston {
            extending: true,
            facing: 1,
        },
        [0; 3],
        0.0,
        &inputs,
        identity,
    );
    let parked = animated_ber_state(
        V::Piston {
            extending: false,
            facing: 1,
        },
        [0; 3],
        0.0,
        &inputs,
        identity,
    );
    assert!(matches!(
        extended,
        Some(VanillaBerExtendedState::MovingPistonHead {
            facing: VanillaBerFacing::Up,
            progress: 1.0,
            extending: true,
            ..
        })
    ));
    assert!(matches!(
        parked,
        Some(VanillaBerExtendedState::MovingPistonHead {
            progress: 0.0,
            extending: false,
            ..
        })
    ));
    // Without a snapshot a banner still owns an animated arm — the dye
    // comes from the decoded NBT and the orientation falls back to the
    // block state's standing default.
    assert!(matches!(
        animated_ber_state(
            V::Banner {
                base_color: 0,
                pattern_count: 0
            },
            [0; 3],
            0.0,
            &inputs,
            identity
        ),
        Some(VanillaBerExtendedState::Banner {
            wall: false,
            dye: BerDyeColor::White,
            ..
        })
    ));
    // A generic visual with no snapshot keeps returning `None` so the
    // staging loop still draws the family template.
    assert_eq!(
        animated_ber_state(V::Generic, [0; 3], 0.0, &inputs, identity),
        None
    );
    // A campfire's food count is decoded state, so it owns an arm.
    assert!(matches!(
        animated_ber_state(
            V::Campfire { item_count: 3 },
            [0; 3],
            0.0,
            &inputs,
            identity
        ),
        Some(VanillaBerExtendedState::Campfire { item_count: 3, .. })
    ));
    // A bed owns its dye through the animated path (the material slot
    // resolves the sheet) but not the head/foot split without the
    // snapshot's `part` bit.
    assert!(matches!(
        animated_ber_state(V::Bed { color: 11 }, [0; 3], 0.0, &inputs, identity),
        Some(VanillaBerExtendedState::Bed {
            is_head: false,
            dye: BerDyeColor::Blue,
            ..
        })
    ));
}
