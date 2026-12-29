// SPDX-License-Identifier: LGPL-3.0-or-later
//! Regression tests proving formerly self-deadlocking production paths complete
//! cleanly without re-entering their own mutex.

use super::*;

#[test]
fn pearl_lethal_landing_does_not_deadlock() {
    let _guard = world_guard();
    let (me, _peer) = crate::effect_tests::client_pair();
    let me = Arc::new(me);
    *me.hp_guard() = 4.0;
    me.gm.set(0);
    *me.dim_guard() = DimId::Overworld;
    *me.pos_guard() = (0.5, 80.0, 0.5, 0.0, 0.0, true);
    death_drop_marks().remove(&me.eid);
    set_block_dim(DimId::Overworld, 0, 80, 0, 0);
    set_block_dim(DimId::Overworld, 0, 81, 0, 0);

    let p1_eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
    let p2_eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
    set_entity_dim(p1_eid, DimId::Overworld);
    set_entity_dim(p2_eid, DimId::Overworld);
    {
        let mut pl = pearls().lock_unpoison();
        pl.push(Pearl {
            eid: p1_eid,
            owner: me.eid,
            x: 0.5,
            y: 80.0,
            z: 0.5,
            dx: 0.0,
            dy: 0.0,
            dz: 0.0,
            ttl: 1,
        });
        pl.push(Pearl {
            eid: p2_eid,
            owner: me.eid,
            x: 2.5,
            y: 80.0,
            z: 2.5,
            dx: 0.0,
            dy: 0.0,
            dz: 0.0,
            ttl: 40,
        });
    }
    let mut reg = Region {
        hot: CoordSet::default(),
        warm: CoordSet::default(),
        sig: None,
    };
    reg.hot.insert((0, 0));

    // Previously self-deadlocked: `tick_environment_pearls` held `pearls()`
    // across `drop_player_items_on_death` -> `enderPearlsVanishOnDeath` -> `pearls()`.
    tick_environment_pearls(&reg, std::slice::from_ref(&me));

    assert!(*me.hp_guard() <= 0.0, "5 HP pearl landing should kill 4 HP player");
    let remaining: Vec<i32> = pearls()
        .lock_unpoison()
        .iter()
        .filter(|p| p.eid == p1_eid || p.eid == p2_eid)
        .map(|p| p.eid)
        .collect();
    assert!(
        remaining.is_empty(),
        "both landed pearl and remaining in-flight pearl should be cleared on death, got {remaining:?}"
    );
    clear_entity_dim(p1_eid);
    clear_entity_dim(p2_eid);
    death_drop_marks().remove(&me.eid);
}

#[test]
fn note_block_near_allay_does_not_deadlock() {
    let _guard = world_guard();
    let Some(reg) = breg() else { return };
    let Some(allay_etype) = name_to_etype("allay") else { return };
    let pos = (20, 80, 20);
    let prev_base = block_at_dim(DimId::Overworld, pos.0, pos.1 - 1, pos.2);
    let prev_nb = block_at_dim(DimId::Overworld, pos.0, pos.1, pos.2);
    let prev_above = block_at_dim(DimId::Overworld, pos.0, pos.1 + 1, pos.2);

    set_block_dim(DimId::Overworld, pos.0, pos.1 - 1, pos.2, reg.state_of("minecraft:stone", None));
    set_block_dim(DimId::Overworld, pos.0, pos.1, pos.2, reg.state_of("minecraft:note_block", None));
    set_block_dim(DimId::Overworld, pos.0, pos.1 + 1, pos.2, 0);

    let allay = {
        let mut list = mobs().lock_unpoison();
        let mob = new_live_mob(allay_etype, DimId::Overworld, (22.0, 80.0, 20.0, 0.0, 0.0), 20.0, None);
        list.push(mob.clone());
        mob
    };

    // Previously self-deadlocked: `note_block_play_effect_dim` iterated
    // `mobs().lock_unpoison().iter()` and called `live_allay_note` -> `live_native_mob` -> `mobs()`.
    let played = note_block_play_effect_dim(DimId::Overworld, pos);
    assert!(played, "note block with air above should play and notify nearby allay");

    let _ = remove_live_mob(allay.eid);
    set_block_dim(DimId::Overworld, pos.0, pos.1 - 1, pos.2, prev_base);
    set_block_dim(DimId::Overworld, pos.0, pos.1, pos.2, prev_nb);
    set_block_dim(DimId::Overworld, pos.0, pos.1 + 1, pos.2, prev_above);
}

#[test]
fn firework_explode_near_mob_does_not_deadlock() {
    let _guard = world_guard();
    let Some(zombie_etype) = name_to_etype("zombie") else { return };
    set_block_dim(DimId::Overworld, 30, 80, 30, 0);
    set_block_dim(DimId::Overworld, 30, 81, 30, 0);

    let zombie = {
        let mut list = mobs().lock_unpoison();
        let mob = new_live_mob(zombie_etype, DimId::Overworld, (30.5, 80.0, 30.5, 0.0, 0.0), 20.0, None);
        list.push(mob.clone());
        mob
    };

    // Previously self-deadlocked: `firework_explode` iterated `mobs().lock_unpoison().iter()`
    // and called `mob_mitigate_damage` -> ... -> `attr_instance_default` -> `mobs()`.
    crate::combat_and_health::firework_explode(DimId::Overworld, 30.5, 80.5, 30.5, 1, -1);

    let hp_after = *zombie.hp.lock_unpoison();
    assert!(hp_after < 20.0, "firework blast should damage nearby mob, hp={hp_after}");
    let _ = remove_live_mob(zombie.eid);
}

#[test]
fn arrow_target_to_dispenser_does_not_deadlock() {
    let _guard = world_guard();
    let Some(reg) = breg() else { return };
    let Some(arrow_item) = name_to_item("arrow") else { return };
    let target_pos = (40, 80, 40);
    let disp_pos = (41, 80, 40);
    let air_pos = (42, 80, 40);

    let target_st = reg.state_of("minecraft:target", None);
    let disp_st = reg.with_prop(
        reg.with_prop(reg.state_of("minecraft:dispenser", None), "facing", "east"),
        "triggered",
        "false",
    );
    set_block_dim(DimId::Overworld, target_pos.0, target_pos.1, target_pos.2, target_st);
    set_block_dim(DimId::Overworld, disp_pos.0, disp_pos.1, disp_pos.2, disp_st);
    set_block_dim(DimId::Overworld, air_pos.0, air_pos.1, air_pos.2, 0);
    set_block_dim(DimId::Overworld, air_pos.0 + 1, air_pos.1, air_pos.2, 0);

    let disp_key = (DimId::Overworld, disp_pos.0, disp_pos.1, disp_pos.2);
    unified_block_entities()
        .lock_unpoison()
        .insert_container_items(disp_key, SlotMap::from_iter([(0i16, (arrow_item, 1, Vec::new()))]));

    let hit_eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
    set_entity_dim(hit_eid, DimId::Overworld);
    {
        let mut list = arrows().lock_unpoison();
        list.push(Arrow {
            eid: hit_eid,
            owner: -1,
            x: 40.5,
            y: 80.5,
            z: 40.5,
            dx: 0.0,
            dy: 0.0,
            dz: 0.0,
            ttl: 200,
            dmg: 2.0,
            fire: 0,
            punch: 0,
            kind: 0,
            loy: 0,
            ret_item: 0,
            ret_comps: Vec::new(),
            pierce: 0,
            last_hit: -1,
            stuck: true,
            dmg_base: 2.0,
            crit: false,
            shake: 0,
            pickup: 1,
        });
    }
    let mut before = HashMap::new();
    before.insert(hit_eid, ([39.5, 80.5, 40.5, 1.0, 0.0, 0.0], false));

    // Previously self-deadlocked: `w1_arrow_tick_inner` held `arrows()` across
    // `w1_live_target_projectile_hit` -> `commit_live_redstone_effects`.
    let prev_tick = TICK_IDX.load(Ordering::Relaxed);
    w1_arrow_tick_inner(&mut before);

    let target_after = block_at_dim(DimId::Overworld, target_pos.0, target_pos.1, target_pos.2);
    let disp_after = block_at_dim(DimId::Overworld, disp_pos.0, disp_pos.1, disp_pos.2);
    assert_ne!(
        reg.get_prop(target_after, "power").as_deref(),
        Some("0"),
        "hit target should output non-zero redstone power"
    );
    assert_eq!(
        reg.get_prop(disp_after, "triggered").as_deref(),
        Some("true"),
        "dispenser adjacent to hit target should be triggered"
    );

    TICK_IDX.store(prev_tick + 4, Ordering::Relaxed);
    live_redstone_tick();
    TICK_IDX.store(prev_tick, Ordering::Relaxed);

    let fired_new = {
        let mut list = arrows().lock_unpoison();
        let has_new = list.iter().any(|a| a.eid != hit_eid && (a.x - 42.0).abs() < 4.0);
        list.retain(|a| a.eid != hit_eid && (a.x - 42.0).abs() >= 4.0);
        has_new
    };
    assert!(fired_new, "scheduled dispenser tick should launch a new arrow without deadlocking");
    clear_entity_dim(hit_eid);
    unified_block_entities().lock_unpoison().remove(disp_key);
    set_block_dim(DimId::Overworld, target_pos.0, target_pos.1, target_pos.2, 0);
    set_block_dim(DimId::Overworld, disp_pos.0, disp_pos.1, disp_pos.2, 0);
}

#[test]
fn mob_hurt_window_cauldron_quench_does_not_deadlock() {
    let _guard = world_guard();
    let Some(reg) = breg() else { return };
    let Some(zombie_etype) = name_to_etype("zombie") else { return };
    let pos = (50, 80, 50);
    let prev = block_at_dim(DimId::Overworld, pos.0, pos.1, pos.2);
    let cauldron = reg.with_prop(reg.state_of("minecraft:water_cauldron", None), "level", "3");
    set_block_dim(DimId::Overworld, pos.0, pos.1, pos.2, cauldron);

    let zombie = {
        let mut list = mobs().lock_unpoison();
        let mob = new_live_mob(zombie_etype, DimId::Overworld, (50.5, 80.1, 50.5, 0.0, 0.0), 20.0, None);
        mob.fire_ticks.set(40);
        list.push(mob.clone());
        mob
    };

    // Previously held `mobs()` across `set_block_dim` -> redstone -> `note_block_play_effect_dim` -> `mobs()`.
    crate::combat_and_health::mob_hurt_window_tick();

    assert_eq!(zombie.fire_ticks.get(), 0, "water cauldron should extinguish burning mob");
    let after = block_at_dim(DimId::Overworld, pos.0, pos.1, pos.2);
    assert_eq!(
        reg.get_prop(after, "level").as_deref(),
        Some("2"),
        "water cauldron level should drop 3 -> 2 on extinguish"
    );

    let _ = remove_live_mob(zombie.eid);
    set_block_dim(DimId::Overworld, pos.0, pos.1, pos.2, prev);
}
