// SPDX-License-Identifier: LGPL-3.0-or-later
use super::*;

#[test]
fn category_ids_are_the_vanilla_sound_source_ordinals() {
    // `avq` declaration order: MASTER, MUSIC, RECORD, WEATHER, BLOCK,
    // HOSTILE, NEUTRAL, PLAYER, AMBIENT, VOICE.
    for (index, id) in SOUND_CATEGORY_IDS.iter().enumerate() {
        assert_eq!(*id, index as i32, "category id order");
    }
    assert_eq!(SOUND_CATEGORY_MASTER, 0);
    assert_eq!(SOUND_CATEGORY_MUSIC, 1);
    assert_eq!(SOUND_CATEGORY_RECORD, 2);
    assert_eq!(SOUND_CATEGORY_WEATHER, 3);
    assert_eq!(SOUND_CATEGORY_BLOCK, 4);
    assert_eq!(SOUND_CATEGORY_HOSTILE, 5);
    assert_eq!(SOUND_CATEGORY_NEUTRAL, 6);
    assert_eq!(SOUND_CATEGORY_PLAYERS, 7);
    assert_eq!(SOUND_CATEGORY_AMBIENT, 8);
    assert_eq!(SOUND_CATEGORY_VOICE, 9);
}

#[test]
fn gain_table_keeps_master_out_of_the_categories_and_clamps() {
    let mut gains = [1.0f32; 10];
    gains[SOUND_CATEGORY_MASTER as usize] = 0.5;
    gains[SOUND_CATEGORY_RECORD as usize] = 0.25;
    gains[SOUND_CATEGORY_VOICE as usize] = f32::NAN;
    let (master, categories) = category_gain_table(gains);
    assert_eq!(master, 0.5);
    // The master slot never doubles into the category table.
    assert_eq!(categories[SOUND_CATEGORY_MASTER as usize], 1.0);
    assert_eq!(categories[SOUND_CATEGORY_RECORD as usize], 0.25);
    assert_eq!(categories[SOUND_CATEGORY_VOICE as usize], 0.0);
    assert_eq!(categories[SOUND_CATEGORY_MUSIC as usize], 1.0);
}
