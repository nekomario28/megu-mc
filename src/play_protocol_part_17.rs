// SPDX-License-Identifier: LGPL-3.0-or-later

const _: fn(&[u8]) -> Option<ServerboundInteract> = decode_serverbound_interact;

fn play_c2s_world_interaction(
    cx: &mut PlayPacketContext<'_>,
    pid: i64,
    b: &[u8],
) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    with_inventory_resync(&me, || play_c2s_world_interaction_inner(cx, pid, b))
}

fn play_c2s_world_interaction_inner(
    cx: &mut PlayPacketContext<'_>,
    pid: i64,
    b: &[u8],
) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    let held_slot = *cx.held_slot;
    match pid {
        0x24 => {
            // block_dig
            let mut sl = b;
            let status = read_varint(&mut sl).unwrap_or(-1);
            let Some((x, y, z)) = decode_block_pos(sl) else {
                return PlayPacketControl::Skip;
            };
            let seq = if sl.len() >= 9 {
                let mut s2 = &sl[9..];
                read_varint(&mut s2).unwrap_or(0)
            } else {
                0
            };
            if me.is_spectator() {
                if matches!(status, 0..=2) {
                    let dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
                    ac_resync_block(&me, dim, (x, y, z));
                }
                let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                return PlayPacketControl::Handled;
            }
            if status == 5 {
                // finish using item (bow release / lower shield)
                // `LivingEntity.completeUsingItem` -> `gameEvent
                // (GameEvent.ITEM_INTERACT_FINISH, pos, player)`.
                {
                    let (ix, iy, iz, ..) = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
                    let use_dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
                    emit_game_event_at(use_dim, "item_interact_finish", [ix, iy, iz]);
                }
                *me.blocking.lock().unwrap_or_else(|e| e.into_inner()) = false;
                let eat0 = me.eat_start.lock().unwrap_or_else(|e| e.into_inner()).take();
                if let Some(_t0) = eat0 {
                    // Vanilla `FoodProperties.eatDurationTicks`: `(int)(eatSeconds * 20.0f)`
                    // (e.g. dried_kelp = 16, honey_bottle = 40), defaulting to 32 ticks
                    // for drinks/milk; an earlier release cancels consumption cleanly.
                    let eat_hand = use_item_hand_store()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&me.eid)
                        .copied()
                        .unwrap_or(0);
                    let eat_slot = held_player_menu_slot(if eat_hand == 1 {
                        OFFHAND_USE_INDEX
                    } else {
                        held_slot
                    });
                    let req_gt = {
                        let inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                        inv.get(&eat_slot)
                            .and_then(stack_food)
                            .map(|fc| ((fc.eat_seconds.max(0.0) * 20.0) as u64).max(1))
                            .unwrap_or(32)
                    };
                    if take_item_use_ticks(&me).is_some_and(|ticks| ticks >= server_ticks(req_gt)) {
                        // `LivingEntity.eat` -> `gameEvent(GameEvent.EAT)`; the
                        // zero-nutrition consumables take the drinkable event
                        // instead. Both rows are frequency 8 in the pinned
                        // sound facts.
                        let (event, eaten_item) = {
                            let inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                            let st = inv.get(&eat_slot);
                            let item = st.map(|s| s.0).unwrap_or(0);
                            let ev = match st.and_then(stack_food) {
                                Some(food) if food.nutrition > 0 => "eat",
                                _ => "drink",
                            };
                            (ev, item)
                        };
                        let (ix, iy, iz, ..) = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
                        let use_dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
                        emit_game_event_at(use_dim, event, [ix, iy, iz]);
                        air_use_item(&me, held_slot, seq, None, true);
                        if eaten_item > 0 {
                            adv_event_item(&me.name, "consume_item", eaten_item);
                        }
                        return PlayPacketControl::Skip;
                    }
                }
                let hand = stop_active_item_use(&me).unwrap_or(0);
                let held_slot = if hand == 1 { OFFHAND_USE_INDEX } else { held_slot };
                let draw_started = me
                    .bow_draw
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take()
                    .is_some();
                let draw_t = if draw_started {
                    take_item_use_ticks(&me).unwrap_or(0)
                } else {
                    0
                };
                if draw_t > 0 {
                    let arrow_slot = {
                        let inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                        let is_arrow = |i: i64| {
                            matches!(
                                item_to_name(i),
                                Some("arrow" | "tipped_arrow" | "spectral_arrow")
                            )
                        };
                        // Vanilla `Player.getProjectile`: check offhand (45),
                        // hotbar (36..=44), then main inventory (9..=35).
                        std::iter::once(45i16)
                            .chain(36i16..=44)
                            .chain(9i16..=35)
                            .find(|sl| inv.get(sl).is_some_and(|(i, c, _)| *c > 0 && is_arrow(*i)))
                    };
                    let (hit, _) = {
                        let inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                        (inv.get(&held_player_menu_slot(held_slot)).map(|v| v.0).unwrap_or(0), 0)
                    };
                    let bow_full_ticks = server_ticks(20).max(1);
                    let charge_t = ((draw_t as f32) / bow_full_ticks as f32).min(1.0);
                    // `BowItem.a(int)`: `(t² + 2t) / 3` capped at 1.0; the
                    // release fires only when that power reaches 0.1.
                    let pow_f = (charge_t * charge_t + 2.0 * charge_t) / 3.0;
                    let qc = {
                        let i2 = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                        enchant_level(
                            &i2.get(&held_player_menu_slot(held_slot))
                                .map(|v| v.2.clone())
                                .unwrap_or_default(),
                            29,
                        )
                    };
                    let quick_charge_ticks = u64::from((qc as u8).min(5)) * 5;
                    let crossbow_charge_ticks = server_ticks(25_u64.saturating_sub(quick_charge_ticks).max(1));
                    // Which release rule applies is a registry fact, not an id
                    // literal: `BowItem` releases on the drawn power, `CrossbowItem`
                    // on its charge time, and a creative crossbow charges the
                    // registry's own `arrow` from an empty inventory.
                    let bow_item = BOW_ITEM.id("bow");
                    let crossbow_item = CROSSBOW_ITEM.id("crossbow");
                    let arrow_item = ARROW_ITEM.id("arrow");
                    let held_role = Some(hit);
                    let can_fire = if held_role == bow_item {
                        pow_f >= 0.1
                    } else {
                        draw_t >= crossbow_charge_ticks
                    };
                    if held_role == crossbow_item && can_fire {
                        // Crossbows charge into `charged_projectiles` here;
                        // the next right-click is what fires. Multishot stores
                        // the vanilla three projectile entries.
                        let selected = held_player_menu_slot(held_slot);
                        let creative = *me.gm.lock().unwrap_or_else(|e| e.into_inner()) == 1;
                        let ammo = arrow_slot.and_then(|slot| {
                            me.inv.lock().unwrap_or_else(|e| e.into_inner()).get(&slot).cloned().map(|stack| (slot, stack))
                        });
                        if creative || ammo.is_some() {
                            let projectile = ammo
                                .as_ref()
                                .map(|(_, stack)| (stack.0, 1, stack.2.clone()))
                                .unwrap_or((arrow_item.unwrap_or(0), 1, Vec::new()));
                            if !creative {
                                if let Some((slot, _)) = ammo {
                                    let consumed = {
                                        let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                                        if let Some(stack) = inv.get_mut(&slot) {
                                            stack.1 = stack.1.saturating_sub(1);
                                            if stack.1 == 0 {
                                                inv.remove(&slot);
                                            }
                                            true
                                        } else {
                                            false
                                        }
                                    };
                                    if consumed {
                                        inventory_slot_resync(&me, slot);
                                    }
                                }
                            }
                            let multishot = {
                                let inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                                enchant_level(&inv.get(&selected).map(|v| v.2.clone()).unwrap_or_default(), 23) > 0
                            };
                            let projectiles = if multishot {
                                vec![projectile.clone(), projectile.clone(), projectile]
                            } else {
                                vec![projectile]
                            };
                            let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                            if let Some(crossbow) = inv.get_mut(&selected) {
                                comp_set(
                                    &mut crossbow.2,
                                    COMP_CHARGED_PROJECTILES,
                                    encode_stack_list(&projectiles),
                                );
                            }
                            drop(inv);
                            inventory_slot_resync(&me, held_player_menu_slot(held_slot));
                        }
                        return PlayPacketControl::Skip;
                    }
                    let holds_launcher = held_role == bow_item || held_role == crossbow_item;
                    let creative = *me.gm.lock().unwrap_or_else(|e| e.into_inner()) == 1;
                    if holds_launcher && can_fire && (creative || arrow_slot.is_some()) {
                        let ammo_stack = arrow_slot
                            .and_then(|asl| {
                                me.inv
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .get(&asl)
                                    .cloned()
                            })
                            .unwrap_or((arrow_item.unwrap_or(0), 1, Vec::new()));
                        let ammo_name = item_to_name(ammo_stack.0).unwrap_or("arrow");
                        let arrow_kind: u8 = if ammo_name == "spectral_arrow" { 2 } else { 0 };
                        let arrow_comps: Comps = if ammo_name == "tipped_arrow" {
                            ammo_stack.2
                        } else {
                            Vec::new()
                        };
                        let inf = {
                            let i2 = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                            enchant_level(
                                &i2.get(&held_player_menu_slot(held_slot))
                                    .map(|v| v.2.clone())
                                    .unwrap_or_default(),
                                16,
                            ) > 0
                        };
                        // Vanilla: Creative and Infinity spare plain arrows; non-creative consumes.
                        if !creative && !(inf && ammo_name == "arrow") {
                            if let Some(asl) = arrow_slot {
                                let consumed = {
                                    let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                                    if let Some(stack) = inv.get_mut(&asl) {
                                        stack.1 = stack.1.saturating_sub(1);
                                        if stack.1 == 0 {
                                            inv.remove(&asl);
                                        }
                                        true
                                    } else {
                                        false
                                    }
                                };
                                if consumed {
                                    inventory_slot_resync(&me, asl);
                                }
                            }
                        }
                        let (x, y, z, yaw, pitch, _g) = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
                        let yr = (yaw as f64).to_radians();
                        let pr = (pitch as f64).to_radians();
                        // bow enchants: power scales arrow dmg, flame ignites, punch knocks
                        let held_c = {
                            let i2 = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                            i2.get(&held_player_menu_slot(held_slot))
                                .map(|v| v.2.clone())
                                .unwrap_or_default()
                        };
                        let pw = enchant_level(&held_c, 25);
                        let fl = enchant_level(&held_c, 12);
                        let pu = enchant_level(&held_c, 28);
                        let pi = if held_role == crossbow_item {
                            enchant_level(&held_c, 24)
                        } else {
                            0
                        };
                        let projectile_dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
                        // `BowItem.releaseUsing`/`performShooting`: velocity
                        // is power*3.0 (bow) or 3.15 (crossbow), inaccuracy
                        // 1.0 through `Projectile.shoot`'s triangular spread,
                        // and `critArrow` only on a fully-drawn bow.
                        let pow = f64::from(pow_f);
                        let (velocity, crit) = if held_role == crossbow_item {
                            (3.15 * pow, false)
                        } else {
                            (3.0 * pow, pow_f >= 1.0)
                        };
                        let aim = [-yr.sin() * pr.cos(), -pr.sin(), yr.cos() * pr.cos()];
                        let [dx, dy, dz] = projectile_launch_velocity(aim, velocity, 1.0);
                        let a = Arrow {
                            eid: NEXT_EID.fetch_add(1, Ordering::SeqCst),
                            owner: me.eid,
                            x,
                            y: y + 1.52,
                            z,
                            dx,
                            dy,
                            dz,
                            ttl: server_ticks(ARROW_TTL_GT) as i32,
                            dmg: 6.0 * pow_f * (1.0 + 0.25 * pw as f32),
                            // `AbstractArrow.baseDamage` 2.0 plus the power
                            // enchantment's `+0.5*level` on `#minecraft:arrows`.
                            dmg_base: 2.0 + 0.5 * pw as f32,
                            fire: if fl > 0 { server_ticks(100) as i32 } else { 0 },
                            punch: pu as i32,
                            kind: arrow_kind,
                            loy: 0,
                            ret_item: 0,
                            ret_comps: arrow_comps.clone(),
                            pierce: pi as i32,
                            last_hit: -1,
                            stuck: false,
                            crit,
                            shake: 0,
                            pickup: 1,
                        };
                        let (admg, afire, apunch, apierce, adbase, acrit) =
                            (a.dmg, a.fire, a.punch, a.pierce, a.dmg_base, a.crit);
                        let arrow_eid = a.eid;
                        arrows().lock().unwrap_or_else(|e| e.into_inner()).push(a);
                        set_entity_dim(arrow_eid, projectile_dim);
                        // multishot (crossbow): `cvn.a(Laqu;…)` fans the
                        // projectiles by rotating the view vector about
                        // `getUpVector` — `projectile_spread_degrees` gives
                        // {0, -10, +10} for the three `projectile_count`
                        // entries multishot's `+2` effect produces.
                        if held_role == crossbow_item && enchant_level(&held_c, 23) > 0 {
                            let up = megu_core::projectile::up_vector(
                                f64::from(pitch),
                                f64::from(yaw),
                            );
                            for index in 1..3usize {
                                let dir = megu_core::projectile::spread_projectile_direction(
                                    aim,
                                    up,
                                    megu_core::projectile::projectile_spread_degrees(
                                        index, 3, 10.0,
                                    ),
                                );
                                let [dx2, dy2, dz2] = projectile_launch_velocity(dir, 3.15, 1.0);
                                let eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
                                arrows().lock().unwrap_or_else(|e| e.into_inner()).push(Arrow {
                                    eid,
                                    owner: me.eid,
                                    x,
                                    y: y + 1.52,
                                    z,
                                    dx: dx2,
                                    dy: dy2,
                                    dz: dz2,
                                    ttl: server_ticks(ARROW_TTL_GT) as i32,
                                    dmg: admg,
                                    dmg_base: adbase,
                                    fire: afire,
                                    punch: apunch,
                                    kind: arrow_kind,
                                    loy: 0,
                                    ret_item: 0,
                                    ret_comps: arrow_comps.clone(),
                                    pierce: apierce,
                                    last_hit: -1,
                                    stuck: false,
                                    crit: acrit,
                                    shake: 0,
                                    pickup: 1,
                                });
                                set_entity_dim(eid, projectile_dim);
                            }
                        }
                        // spawn streams via interest_tick
                        play_world_sound(
                            projectile_dim,
                            if held_role == crossbow_item {
                                "item.crossbow.shoot"
                            } else {
                                "entity.arrow.shoot"
                            },
                            SOUND_SOURCE_PLAYERS,
                            x,
                            y + 1.0,
                            z,
                            1.0,
                            1.0,
                        );
                        // `Projectile.shoot` -> `gameEvent(GameEvent
                        // .PROJECTILE_SHOOT, pos, owner)` at the shooter.
                        emit_game_event_at(projectile_dim, "projectile_shoot", [x, y + 1.0, z]);
                        // vanilla: firing a bow/crossbow wears it
                        if damage_inv_slot(&me, held_player_menu_slot(held_slot)) {
                            let sound_dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
                            play_world_sound(
                                sound_dim,
                                "entity.item.break",
                                SOUND_SOURCE_PLAYERS,
                                x,
                                y + 1.0,
                                z,
                                1.0,
                                1.0,
                            );
                        }
                        inventory_slot_resync(&me, held_player_menu_slot(held_slot));
                        if let Some(asl) = arrow_slot {
                            inventory_slot_resync(&me, asl);
                        }
                    }
                    if hit == name_to_item("trident").unwrap_or(-9) && draw_t >= server_ticks(10) {
                        // trident throw / riptide launch
                        let hs = held_player_menu_slot(held_slot);
                        let held_st = {
                            let i2 = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                            i2.get(&hs).cloned().unwrap_or((0, 0, Vec::new()))
                        };
                        let riptide = enchant_level(&held_st.2, 31);
                        if (1..=3).contains(&riptide) {
                            let (x, y, z, yaw, pitch, on_ground) =
                                *me.pos.lock().unwrap_or_else(|e| e.into_inner());
                            let (yr, pr) = ((yaw as f64).to_radians(), (pitch as f64).to_radians());
                            let eval = evaluate_trident_special(&TridentSpecialCtx {
                                riptide,
                                too_damaged: trident_too_damaged(&held_st.2),
                                wet: trident_thrower_wet(&me),
                                on_ground,
                                look: [-yr.sin() * pr.cos(), -pr.sin(), yr.cos() * pr.cos()],
                                ..Default::default()
                            });
                            if let RiptideOutcome::Launch(launch) = eval.riptide {
                                let pkt = velocity_pkt(
                                    me.eid,
                                    (launch.velocity[0] * 8000.0) as i16,
                                    (launch.velocity[1] * 8000.0) as i16,
                                    (launch.velocity[2] * 8000.0) as i16,
                                );
                                if let Ok(mut w) = me.sock.lock() {
                                    let _ = send_packet(&mut w, 0x5a, pkt.clone());
                                }
                                broadcast_seen_ex_packet(me.eid, me.eid, 0x5a, &pkt);
                                riptide_spin().lock().unwrap_or_else(|e| e.into_inner()).insert(
                                    me.eid,
                                    TICK_IDX.load(Ordering::Relaxed)
                                        + server_ticks(u64::from(launch.spin_ticks)),
                                );
                                broadcast_spin_flags(&me, true);
                                if launch.ground_boost > 0.0 {
                                    let mut p = me.pos.lock().unwrap_or_else(|e| e.into_inner());
                                    p.1 += launch.ground_boost;
                                }
                                let snd = sound_pkt_named_ex(
                                    &format!("item.trident.riptide_{riptide}"),
                                    SOUND_SOURCE_PLAYERS,
                                    x,
                                    y,
                                    z,
                                    1.0,
                                    1.0,
                                );
                                broadcast_seen_packet(me.eid, 0x68, &snd);
                                if *me.gm.lock().unwrap_or_else(|e| e.into_inner()) != 1 {
                                    damage_inv_slot(&me, hs);
                                    inventory_slot_resync(&me, hs);
                                }
                            }
                        } else {
                            let loy = enchant_level(&held_st.2, 19);
                            let imp = enchant_level(&held_st.2, 15) as f32 * 2.5;
                            let chan = enchant_level(&held_st.2, 5);
                            // survival consumes the thrown trident; it lands as a
                            // pickupable drop (or returns at owner's feet w/ loyalty)
                            if *me.gm.lock().unwrap_or_else(|e| e.into_inner()) != 1 {
                                let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                                if let Some(st) = inv.get_mut(&hs) {
                                    if st.1 <= 1 {
                                        inv.remove(&hs);
                                    } else {
                                        st.1 -= 1;
                                    }
                                }
                            }
                            let (x, y, z, yaw, pitch, _g) = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
                            let yr = (yaw as f64).to_radians();
                            let pr = (pitch as f64).to_radians();
                            let projectile_dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
                            let eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
                            // `TridentItem.releaseUsing`: `shootFromRotation(…,
                            // 2.5, 1.0)`; creative holders get
                            // `Pickup.CREATIVE_ONLY` (`cnd$a.c`).
                            let aim = [-yr.sin() * pr.cos(), -pr.sin(), yr.cos() * pr.cos()];
                            let [dx, dy, dz] = projectile_launch_velocity(aim, 2.5, 1.0);
                            let pickup: u8 = if *me.gm.lock().unwrap_or_else(|e| e.into_inner()) == 1 {
                                2
                            } else {
                                1
                            };
                            arrows().lock().unwrap_or_else(|e| e.into_inner()).push(Arrow {
                                eid,
                                owner: me.eid,
                                x,
                                y: y + 1.5,
                                z,
                                dx,
                                dy,
                                dz,
                                ttl: server_ticks(ARROW_TTL_GT) as i32,
                                dmg: 8.0 + imp,
                                dmg_base: 0.0,
                                fire: 0,
                                punch: chan as i32,
                                kind: 1,
                                loy,
                                ret_item: held_st.0,
                                ret_comps: held_st.2.clone(),
                                pierce: 0,
                                last_hit: -1,
                                stuck: false,
                                crit: false,
                                shake: 0,
                                pickup,
                            });
                            set_entity_dim(eid, projectile_dim);
                            inventory_slot_resync(&me, hs);
                        }
                    }
                }
            }
            if status == 6 {
                // swap_item_in_hand: held <-> offhand (F key)
                let hs = held_player_menu_slot(held_slot);
                let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                let a = inv.remove(&hs).unwrap_or((0, 0, Vec::new()));
                let offhand_stack = inv.remove(&45i16).unwrap_or((0, 0, Vec::new()));
                if offhand_stack.1 > 0 {
                    inv.insert(hs, offhand_stack.clone());
                }
                if a.1 > 0 {
                    inv.insert(45, a.clone());
                }
                drop(inv);
                resync_slot(&me, 0, hs, &offhand_stack);
                resync_slot(&me, 0, 45, &a);
            }
            if status == 3 || status == 4 {
                // DROP_ALL_ITEMS (ctrl+Q) / DROP_ITEM (Q)
                {
                    // vanilla: Q-drop works in creative too
                    let hs = held_player_menu_slot(held_slot);
                    let it = {
                        let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                        if let std::collections::hash_map::Entry::Occupied(mut entry) = inv.entry(hs) {
                            let (item, held_count, comps) = entry.get();
                            let count = if status == 3 { *held_count } else { 1 };
                            let dropped = (*item, count, comps.clone());
                            if *held_count <= count {
                                entry.remove();
                            } else {
                                entry.get_mut().1 -= count;
                            }
                            Some(dropped)
                        } else {
                            None
                        }
                    };
                    if let Some((item, cnt, comps)) = it {
                        let (px, py, pz, yaw, pitch, _) =
                            *me.pos.lock().unwrap_or_else(|e| e.into_inner());
                        let dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
                        let yr = f64::from(yaw).to_radians();
                        let pr = f64::from(pitch).to_radians();
                        let mut dx = -yr.sin() * pr.cos() * 0.3;
                        let mut dy = -pr.sin() * 0.3 + 0.1;
                        let mut dz = yr.cos() * pr.cos() * 0.3;
                        let (mut tx, mut ty, mut tz) = (px, py + 1.32, pz);
                        if let Some(reg) = breg() {
                            let solid = |x: f64, y: f64, z: f64| {
                                let st = block_at_dim(
                                    dim,
                                    x.floor() as i32,
                                    y.floor() as i32,
                                    z.floor() as i32,
                                );
                                !reg.is_air(st) && !reg.is_collision_empty(st)
                            };
                            for _ in 0..20 {
                                dy -= 0.04;
                                let nx = tx + dx;
                                if !solid(nx, ty, tz) {
                                    tx = nx;
                                } else {
                                    dx = 0.0;
                                }
                                let nz = tz + dz;
                                if !solid(tx, ty, nz) {
                                    tz = nz;
                                } else {
                                    dz = 0.0;
                                }
                                let ny = ty + dy;
                                if dy < 0.0 && solid(tx, ny, tz) {
                                    ty = ny.floor() + 1.0;
                                    dy = 0.0;
                                    dx *= 0.6;
                                    dz *= 0.6;
                                } else if !solid(tx, ny, tz) {
                                    ty = ny;
                                } else {
                                    dy = 0.0;
                                }
                                dx *= 0.98;
                                dy *= 0.98;
                                dz *= 0.98;
                            }
                        }
                        let eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
                        drops().lock().unwrap_or_else(|e| e.into_inner()).push(Drop {
                            eid,
                            x: tx,
                            y: ty,
                            z: tz,
                            item,
                            cnt,
                            comps,
                            // Vanilla `Player.drop` uses 40-tick pickup delay (30 + PICKUP_DELAY_GT 10).
                            age: -(server_ticks(30) as i32),
                            target: None,
                            thrower: Some(me.uuid),
                        });
                        note_drop_dim(eid, dim);
                        // `Player.drop` -> `awardStat(Stats.ITEM_DROPPED.get
                        // (item), count)` for the player who threw it.
                        if let Ok(item_id) = i32::try_from(item) {
                            stat_increment(&me, StatCategory::Dropped, item_id, i32::from(cnt));
                        }
                        // Vanilla `ServerPlayer.drop` calls `containerMenu.setRemoteSlot`
                        // without sending `S2C_CONTAINER_SET_SLOT` (0x15), leaving the
                        // hotbar decrement to client prediction.
                    }
                }
            }
            if status == 1 {
                // aborted dig: `Level.destroyBlockProgress(-1)` clears the
                // cracks on every viewer the stage broadcasts reached.
                mining_progress_clear(me.eid);
                if let Some(dig) = me.dig.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    broadcast_block_destroy(
                        &client_snapshot(),
                        dig.pos.0,
                        (dig.pos.1, dig.pos.2, dig.pos.3),
                        me.eid,
                        -1,
                    );
                }
            }
            let mut instant_possible = true;
            if status == 0 || status == 2 {
                if status == 0 {
                    mining_progress_clear(me.eid);
                }
                // Vanilla `ServerPlayerGameMode.handleBlockBreakAction`:
                // `player.canInteractWithBlock(pos, 1.0)` (AABB nearest point).
                let (px, py, pz, _, _, on_ground) = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
                let game_mode = *me.gm.lock().unwrap_or_else(|e| e.into_inner());
                let gm_creative = game_mode == 1;
                let dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
                let eye_y = client_eye_y(&me, dim, px, py, pz);
                let in_range = can_interact_with_block(&me, (x, y, z), 1.0);
                let old = block_at_dim(dim, x, y, z);
                let held = {
                    let inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                    inv.get(&held_player_menu_slot(held_slot))
                        .cloned()
                        .unwrap_or((0, 0, Vec::new()))
                };
                let (req, instant) = if in_range {
                    let (haste, fatigue) = {
                        let effects = me.effs.lock().unwrap_or_else(|e| e.into_inner());
                        let haste = effects
                            .iter()
                            .filter(|effect| effect.id == 2 || effect.id == 28)
                            .map(|effect| effect.amp)
                            .max();
                        let fatigue = effects
                            .iter()
                            .find(|effect| effect.id == 3)
                            .map(|effect| effect.amp);
                        (haste, fatigue)
                    };
                    let underwater = block_registry::breg().is_some_and(|registry| {
                        let (bx, by, bz) = (
                            px.floor() as i32,
                            eye_y.floor() as i32,
                            pz.floor() as i32,
                        );
                        registry.has_water(block_at_dim(dim, bx, by, bz))
                    });
                    let aqua_affinity = me.inv.lock().unwrap_or_else(|e| e.into_inner()).get(&5)
                        .is_some_and(|helmet| enchant_level(&helmet.2, 0) > 0);
                    let base_speed = tool_dig_speed(&held, old as i64);
                    let modified_speed = mining_speed_with_modifiers(
                        base_speed,
                        false,
                        0,
                        haste,
                        fatigue,
                        underwater && !aqua_affinity,
                        on_ground,
                    );
                    // One canonical break-progress model for every tool
                    // and breaker: `destroy_progress_per_tick` decides
                    // insta-mine directly in `f32`, never via a
                    // seconds round-trip.
                    let can = block_registry::breg()
                        .is_none_or(|reg| block_has_correct_tool_for_drops(reg, old, &held));
                    (
                        dig_seconds_for_can_harvest(old as i64, &held, can).map(|seconds| {
                            seconds * base_speed / modified_speed.max(f32::MIN_POSITIVE)
                        }),
                        instant_mining_break(
                            modified_speed,
                            block_hardness(old as i64),
                            can,
                        ) || (block_registry::breg().is_some_and(|reg| {
                            matches!(
                                reg.name_of(old),
                                "minecraft:bamboo" | "minecraft:bamboo_sapling"
                            )
                        }) && item_to_name(held.0)
                            .is_some_and(|n| n.ends_with("_sword"))),
                    )
                } else {
                    (None, false)
                };
                instant_possible = instant || !in_range;
                // vanilla dig timing: survival needs the destroy duration for
                // the block+tool; finish packets arriving early are rejected.
                let mut break_now = false;
                let mut delayed_scheduled = false;
                // Adventure `mayDestroy`: only a held stack whose
                // can_break predicates match the block may dig it.
                let may_destroy = game_mode != 2
                    || block_registry::breg().is_some_and(|reg| {
                        adventure_stack_allows(
                            reg,
                            AdventureTarget::at(old, dim, x, y, z),
                            &held,
                            COMP_CAN_BREAK,
                        )
                    });
                // MEGA-W2 §3.1: claim/spawn protection — a non-OP dig inside
                // a protected chunk never mutates the world; the client
                // gets the authoritative block resynced instead.
                let can_modify = can_player_modify_block(
                    dim,
                    x,
                    z,
                    &me.name,
                    client_permission_level(&me),
                );
                let mut dig_started = false;
                if in_range && old != 0 && may_destroy && can_modify {
                    // `ServerPlayerGameMode`: an insta-minable block
                    // breaks on START_DESTROY_BLOCK — the insta-mine
                    // client never sends STOP_DESTROY_BLOCK.
                    //
                    // `ServerPlayerGameMode.destroyBlock` asks the held stack
                    // first: `ItemStack.canAttackBlock` -> `Item.canAttackBlock`,
                    // which swords, tridents and maces answer `!isCreative()`
                    // and the debug stick answers `false` for everyone. Only the
                    // creative arms change (a survival player passes), so a
                    // creative sword starts no destroy — not even on a
                    // hardness-0 block that the `instant` arm would break.
                    // The override set is `assets/item_facts_1211.json`
                    // `block_attack`, not a list in this file.
                    let creative_may_attack = !gm_creative
                        || item_to_name(held.0)
                            .is_none_or(item_can_attack_block_in_creative);
                    let current_tick = TICK_IDX.load(Ordering::Relaxed);
                    if creative_may_attack && status == 0 && (gm_creative || instant) {
                        break_now = true;
                    } else if let Some(t) = req {
                        if status == 0 {
                            let per_tick = destroy_progress_per_tick_for_seconds(t);
                            *me.dig.lock().unwrap_or_else(|e| e.into_inner()) = Some(PendingDig {
                                pos: (dim, x, y, z),
                                state: old,
                                start_tick: current_tick,
                                seconds: t,
                                last_stage: -1,
                            });
                            mining_progress_start(
                                me.eid,
                                (dim, x, y, z),
                                current_tick,
                                old,
                                per_tick,
                            );
                            dig_started = true;
                        } else {
                            // `ServerPlayerGameMode.handleBlockBreakAction`:
                            // `STOP_DESTROY_BLOCK` only applies to the recorded
                            // `destroyPos`, finishes immediately at >= 0.7, and
                            // otherwise schedules the delayed tick break.
                            let progress = mining_progress_get(me.eid).filter(|state| {
                                state.is_destroying_block
                                    && state.destroy_pos == Some((dim, x, y, z))
                            });
                            if let Some(state) = progress {
                                let per_tick = destroy_progress_per_tick_for_seconds(t);
                                let elapsed = current_tick
                                    .saturating_sub(state.destroy_progress_start)
                                    + 1;
                                if per_tick * elapsed as f32 >= 0.7 {
                                    mining_progress_clear(me.eid);
                                    let finished_dig =
                                        me.dig.lock().unwrap_or_else(|e| e.into_inner()).take();
                                    if let Some(dig) = finished_dig {
                                        broadcast_block_destroy(
                                            &client_snapshot(),
                                            dig.pos.0,
                                            (dig.pos.1, dig.pos.2, dig.pos.3),
                                            me.eid,
                                            -1,
                                        );
                                    }
                                    break_now = true;
                                } else {
                                    if !state.has_delayed_destroy {
                                        mining_progress_schedule_delayed(
                                            me.eid,
                                            (dim, x, y, z),
                                            state.destroy_progress_start,
                                            per_tick,
                                        );
                                    }
                                    delayed_scheduled = true;
                                }
                            }
                        }
                    }
                }
                if break_now {
                    *me.dig.lock().unwrap_or_else(|e| e.into_inner()) = None;
                    mining_progress_clear(me.eid);
                }
                // Universal block-break seam: the loader-agnostic hook family
                // answers `Pass`/`Cancel` here, before the world write. An
                // unmodded server pays one relaxed gate load and no lock; a
                // cancel leaves the world untouched and resyncs the
                // authoritative block, exactly like every other rejected dig.
                let break_cancelled = break_now
                    && live_mod_dispatch_block_break_pre(
                        dim,
                        x,
                        y,
                        z,
                        old,
                        held.0,
                        me.eid,
                    ) == LIVE_HOOK_CANCEL;
                if break_cancelled {
                    break_now = false;
                }
                // Canonical resync-before-ack: EVERY rejected dig
                // outcome — a denied insta-mine START, an early FINISH,
                // a claim or reach failure, a mod cancel — resyncs the
                // authoritative block BEFORE the 0x05 sequence ack, so the
                // client can never keep a phantom hole. An accepted non-instant
                // START (`dig_started`) sends no 0x09 (Vanilla
                // `ServerPlayerGameMode.handleBlockBreakAction`).
                if break_cancelled {
                    ac_resync_block(&me, dim, (x, y, z));
                } else if !break_now && !dig_started && !delayed_scheduled && old != 0 {
                    note_block_update_dim(dim, x, y, z, old);
                }
                if break_now {
                    finish_block_break(&me, dim, x, y, z, old);
                    record_live_block_audit(
                        dim,
                        (x, y, z),
                        &me.name,
                        old,
                        block_at_dim(dim, x, y, z),
                        TICK_IDX.load(Ordering::Relaxed),
                    );
                    live_mod_dispatch_block_break_post(dim, x, y, z, old, me.eid);
                }
            }
            ac_v2_note_dig(&me, status, instant_possible, seq);
            let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
            PlayPacketControl::Handled
        }
        0x38 => {
            // block_place
            let mut sl = b;
            let Some(hand @ (0 | 1)) = read_varint(&mut sl) else {
                return PlayPacketControl::Skip;
            };
            let hotbar_slot = held_slot;
            let held_slot = if hand == 1 { OFFHAND_USE_INDEX } else { held_slot };
            let Some((x, y, z)) = decode_block_pos(sl) else {
                return PlayPacketControl::Skip;
            };
            let mut s2 = &sl[8..];
            // face is a protocol i32 VarInt: sign-extend so the air-use
            // sentinel 0xFFFFFFFF decodes to -1, not 4294967295.
            let face = read_varint(&mut s2)
                .map(|v| v as u32 as i32 as i64)
                .unwrap_or(1);
            // cursor (3x f32) + inside-block byte feed the placement
            // family's click-point rules (slab absorb, door hinge).
            let (cursor, seq) = if let Some((hit, mut tail)) = s2.split_first_chunk::<13>() {
                let ([x, y, z], [_]) = hit.as_chunks::<4>() else {
                    return PlayPacketControl::Skip;
                };
                let cursor = (f32::from_be_bytes(*x), f32::from_be_bytes(*y), f32::from_be_bytes(*z));
                (cursor, read_varint(&mut tail).unwrap_or(0))
            } else {
                ((0.5, 0.5, 0.5), 0)
            };
            // air-use form (1.21+): use_item arrives as block_place
            // {-1,255,-1}, face -1 — dispatch to the shared item-use path
            if x == -1 && y == 255 && z == -1 && face == -1 {
                use_air_item_from_hand(&me, hotbar_slot, hand, seq);
                return PlayPacketControl::Skip;
            }
            // Vanilla `ServerGamePacketListenerImpl.handleUseItemOn`:
            // `player.canInteractWithBlock(pos, 1.0)` (AABB nearest point).
            {
                let dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
                if !can_interact_with_block(&me, (x, y, z), 1.0) {
                    // Rejected place: the client predicted the placement;
                    // resync the clicked cell before the ack so it never
                    // keeps a phantom block.
                    ac_resync_block(&me, dim, (x, y, z));
                    let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                    return PlayPacketControl::Skip;
                }
                let yaw = me.pos.lock().unwrap_or_else(|e| e.into_inner()).3;
                ac_v2_note_use_on(&me, face, seq, yaw);
            }
            let (dx, dy, dz) = FACE_OFF[(face.clamp(0, 5)) as usize];
            let (tx, ty, tz) = (x + dx, y + dy, z + dz);
            let dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
            // `handleUseItemOn` resends the clicked and face-adjacent cell
            // states after the interaction; the next flush emits them so
            // they carry the post-write states like vanilla's tail sends.
            *me.use_on_resend.lock().unwrap_or_else(|e| e.into_inner()) =
                Some((dim, x, y, z, face));
            let clicked = block_at_dim(dim, x, y, z);
            if me.is_spectator() {
                if !try_open_storage(&me, (dim, x, y, z), clicked)
                    && (furnace_named(clicked) || opens_container_window(clicked))
                {
                    open_live_block_menu_for_hand(&me, (dim, x, y, z), clicked, held_slot, true);
                }
                let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                return PlayPacketControl::Handled;
            }
            // ServerPlayerGameMode.useItemOn checks secondary use and both stacks.
            let block_use = !skip_block_use(&me, hotbar_slot);
            let default_block_use = block_use && hand == 0;
            // Universal block-use seam: `UseBlockCallback` /
            // `PlayerInteractEvent.RightClickBlock` as one verdict word. An
            // unmodded server pays one relaxed gate load here and dispatches
            // nothing; a mod that consumed the click keeps every vanilla
            // block/placement family below out of it, and a cancel resyncs the
            // clicked cell before the ack so the client keeps no phantom state.
            let held_hook_item = me
                .inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&held_player_menu_slot(held_slot))
                .map_or(0, |stack| stack.0);
            match live_mod_dispatch_block_use_pre(
                dim,
                x,
                y,
                z,
                clicked,
                held_hook_item,
                u8::try_from(hand).unwrap_or(0),
                me.eid,
            ) {
                LIVE_HOOK_CANCEL => {
                    ac_resync_block(&me, dim, (x, y, z));
                    let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                    return PlayPacketControl::Handled;
                }
                LIVE_HOOK_CONSUME => {
                    let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                    return PlayPacketControl::Handled;
                }
                _ => {}
            }
            #[cfg(feature = "neoforge-events")]
            if !neoforge_right_click_block(&me, dim, x, y, z, clicked, face as i32, hand as i32) {
                let _ = send_packet(
                    &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                    0x05,
                    ack(seq),
                );
                return PlayPacketControl::Handled;
            }
            #[cfg(feature = "mod-suite")]
            if block_use && LIVE_MOD_BLOCK_HOOKS_ACTIVE.load(Ordering::Relaxed) {
                let held_name = if held_hook_item == 0 {
                    String::new()
                } else {
                    live_cap_item_name(held_hook_item)
                };
                let seed = TICK_IDX.load(Ordering::Relaxed) ^ u64::try_from(me.eid).unwrap_or(0);
                if live_mod_block_on_use(dim.raw(), x, y, z, &held_name, &held_name, seed).is_some()
                {
                    let _ = send_packet(
                        &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                        0x05,
                        ack(seq),
                    );
                    return PlayPacketControl::Handled;
                }
                let block_name = live_mod_block_name_of(clicked);
                let _holiday_chest = live_mod_chest_holiday_variant(&block_name, 1, 1);
                let _qol_harvest = live_mod_try_qol_right_click_harvest(
                    false,
                    &block_name,
                    0,
                    7,
                    "",
                    "",
                    0,
                    0,
                );
            }
            // `EndPortalFrameBlock.useItemOn`: an `ender_eye` on an eyeless
            // frame sets its eye and tries the 5x5 ring activation.
            if block_use && try_insert_ender_eye(&me, dim, x, y, z, clicked, held_slot, seq) {
                return PlayPacketControl::Skip;
            }
            // `CompassItem.useOn`: a compass on a lodestone binds the item's
            // `lodestone_tracker` component to this dimension and position.
            if block_use && try_bind_lodestone_compass(&me, dim, (x, y, z), clicked, held_slot, seq)
            {
                return PlayPacketControl::Skip;
            }
            // `create:wrench` (`mod-suite`): right-clicking a tracked
            // Create block cycles axis/facing and re-solves its kinetic
            // network; the world write resyncs the blockstate.
            #[cfg(feature = "mod-suite")]
            if live_create_wrench_use(&me, dim, x, y, z, clicked, held_slot) {
                let mut socket = me.sock.lock().unwrap_or_else(|e| e.into_inner());
                let _ = send_packet(&mut socket, 0x05, ack(seq));
                return PlayPacketControl::Skip;
            }
            // `create:depot`/`create:mechanical_belt`/`create:basin`
            // (`mod-suite`): right-click inserts one held item into the
            // machine slot; empty-handed or sneak-clicking pulls the
            // stored/processed item back into the inventory.
            #[cfg(feature = "mod-suite")]
            if live_create_interact_block(&me, dim, x, y, z, clicked, held_slot) {
                let mut socket = me.sock.lock().unwrap_or_else(|e| e.into_inner());
                let _ = send_packet(&mut socket, 0x05, ack(seq));
                return PlayPacketControl::Skip;
            }
            // `megu:mod_menu_open_v1` (`DMO1`): a modded block whose
            // `BlockBehaviorProfile` declares a dynamic container screen opens
            // it on right-click — the loader owns the declaration
            // (`declare_mod_dynamic_menu`), this seam owns the click. A block
            // with no declared screen answers `false` and falls through to
            // vanilla placement/interaction unchanged. `block_use` is
            // `useItemOn`'s own gate: a sneaking player with a stack in hand
            // bypasses the block, so no screen opens for them either.
            if block_use && modded_block_dynamic_menu(&me, clicked) {
                let mut socket = me.sock.lock().unwrap_or_else(|e| e.into_inner());
                let _ = send_packet(&mut socket, 0x05, ack(seq));
                return PlayPacketControl::Skip;
            }
            let place_inner = |pos: BlockPos, state, check_hook: bool| {
                // Universal block-place seam: every placement family funnels
                // through this closure (or the pre-check ahead of
                // `try_live_block_placement`), so `UseBlockCallback`-style
                // vetoes are answered once. An unmodded server pays one relaxed
                // gate load and dispatches nothing; a cancel resyncs the target
                // cell and lets the caller ack the sequence without a write.
                if check_hook {
                    let placed_hook_item = me
                        .inv
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&held_player_menu_slot(held_slot))
                        .map_or(0, |stack| stack.0);
                    if live_mod_dispatch_block_place_pre(
                        dim,
                        pos.0,
                        pos.1,
                        pos.2,
                        state,
                        placed_hook_item,
                        me.eid,
                    ) == LIVE_HOOK_CANCEL
                    {
                        ac_resync_block(&me, dim, pos);
                        return false;
                    }
                }
                // MEGA-W2 §3.1: claim/spawn protection on the placement
                // target — the predicate is authoritative and a denied
                // place resyncs the client truth without mutating.
                let old_at = block_at_dim(dim, pos.0, pos.1, pos.2);
                if !can_player_modify_block(
                    dim,
                    pos.0,
                    pos.2,
                    &me.name,
                    client_permission_level(&me),
                ) {
                    ac_resync_block(&me, dim, pos);
                    return false;
                }
                if *me.gm.lock().unwrap_or_else(|e| e.into_inner()) == 2 {
                    // Adventure `mayPlace`: the held stack's can_place_on
                    // predicates must match the clicked block.
                    let held = me
                        .inv
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&held_player_menu_slot(held_slot))
                        .cloned()
                        .unwrap_or((0, 0, Vec::new()));
                    let allowed = block_registry::breg().is_some_and(|reg| {
                        adventure_stack_allows(
                            reg,
                            AdventureTarget::at(clicked, dim, x, y, z),
                            &held,
                            COMP_CAN_PLACE_ON,
                        )
                    });
                    if !allowed {
                        return false;
                    }
                }
                if !ac_check_place(&me, dim, (x, y, z), clicked, pos) {
                    ac_resync_block(&me, dim, pos);
                    return false;
                }
                if block_registry::breg()
                    .is_some_and(|reg| placement_intersects_entity(reg, dim, &[(pos, state)]))
                {
                    ac_resync_block(&me, dim, pos);
                    return false;
                }
                #[cfg(feature = "neoforge-events")]
                if java_compat::NEOFORGE.get().is_some() {
                    let (x, y, z) = pos;
                    let old = block_at_dim(dim, x, y, z);
                    if !neoforge_place_allowed(&me, (dim, x, y, z), old, state, clicked) {
                        return false;
                    }
                    if !set_block_if_dim(dim, x, y, z, state, Some(old)) {
                        neoforge_resync_block(&me, dim, pos);
                        return false;
                    }
                    note_block_update_dim(dim, x, y, z, block_at_dim(dim, x, y, z));
                    return true;
                }
                place_block_dim(dim, pos.0, pos.1, pos.2, state);
                record_live_block_audit(
                    dim,
                    pos,
                    &me.name,
                    old_at,
                    block_at_dim(dim, pos.0, pos.1, pos.2),
                    TICK_IDX.load(Ordering::Relaxed),
                );
                true
            };
            let place = |pos: BlockPos, state| place_inner(pos, state, true);
            // `EndCrystalItem.useOn`: crystals place on bedrock or obsidian
            // in any dimension with air at the cell above — the End-only
            // respawn-ritual feed stays gated on `DimId::End` below.
            if crate::block_registry::breg().is_some_and(|reg| {
                    matches!(reg.name_of(clicked), "minecraft:bedrock" | "minecraft:obsidian")
                })
                && me.inv.lock().unwrap_or_else(|e| e.into_inner())
                    .get(&held_player_menu_slot(held_slot))
                    .and_then(|stack| item_to_name(stack.0))
                    == Some("end_crystal")
                && crate::block_registry::breg().is_some_and(|reg| reg.is_air(block_at_dim(dim, tx, ty, tz)))
            {
                let occupied = mobs().lock().unwrap_or_else(|e| e.into_inner()).iter().any(|mob| {
                    if mob.dim != dim || !etype_is(mob.etype, "end_crystal") {
                        return false;
                    }
                    let (mx, my, mz, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
                    (mx.floor() as i32, my.floor() as i32, mz.floor() as i32) == (tx, ty, tz)
                });
                if !occupied {
                    let position = [tx as f64 + 0.5, ty as f64, tz as f64 + 0.5];
                    if spawn_end_crystal_entity(dim, position) {
                        if dim == DimId::End {
                            let accepted = {
                                let mut slot = live_end_dragon_fight_controller();
                                slot.as_mut().is_some_and(|fight| fight.on_end_crystal_placed(tx, ty, tz))
                            };
                            if accepted {
                                let slot = live_end_dragon_fight_controller();
                                if let Some(fight) = slot.as_ref() {
                                    persist_end_dragon_fight(fight);
                                }
                            }
                        }
                        consume_one_held_item(&me, held_slot);
                    }
                }
                let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                return PlayPacketControl::Skip;
            }
            // `ComposterBlock.useItemOn`: compostables advance levels 0..6;
            // level 7 is randomly ticked to 8 by the crop/random-tick owner,
            // and level 8 harvests one bone meal and resets the composter.
            if block_use && crate::block_registry::breg().is_some_and(|reg| reg.name_of(clicked) == "minecraft:composter") {
                let mut handled = false;
                if let Some(reg) = crate::block_registry::breg() {
                    let level = reg
                        .get_prop(clicked, "level")
                        .and_then(|value| value.parse::<u8>().ok())
                        .unwrap_or(0);
                    if level == 8 {
                        if let Some((new_level, item)) = composter_harvest(level) {
                            let new_state = reg.with_prop(clicked, "level", &new_level.to_string());
                            if set_block_if_dim(dim, x, y, z, new_state, Some(clicked)) {
                                note_block_update_dim(dim, x, y, z, new_state);
                                drop_live_stack_dim(
                                    dim,
                                    (x as f64 + 0.5, y as f64 + 1.0, z as f64 + 0.5),
                                    (name_to_item(item.strip_prefix("minecraft:").unwrap_or(item)).unwrap_or(0), 1, Vec::new()),
                                );
                            }
                        }
                        handled = true;
                    } else {
                        let held_item = me
                            .inv
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .get(&held_player_menu_slot(held_slot))
                            .and_then(|stack| item_to_name(stack.0).map(str::to_owned));
                        if let Some(item) = held_item {
                            let roll = f64::from(world_rng::next_below(1_000_000)) / 1_000_000.0;
                            match composter_insert(level, &format!("minecraft:{item}"), roll) {
                                ComposterInsert::Rejected => {}
                                ComposterInsert::ConsumedNoAdvance => {
                                    consume_one_held_item(&me, held_slot);
                                    handled = true;
                                }
                                ComposterInsert::Advanced { new_level, .. } => {
                                    let new_state = reg.with_prop(clicked, "level", &new_level.to_string());
                                    if set_block_if_dim(dim, x, y, z, new_state, Some(clicked)) {
                                        note_block_update_dim(dim, x, y, z, new_state);
                                        if new_level == 7 {
                                            schedule_composter_ready(
                                                dim,
                                                x,
                                                y,
                                                z,
                                                reg.state_of("minecraft:composter", None),
                                            );
                                        }
                                        consume_one_held_item(&me, held_slot);
                                    }
                                    handled = true;
                                }
                            }
                        }
                    }
                }
                if handled {
                    let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                    return PlayPacketControl::Skip;
                }
            }
            // `RespawnAnchorBlock.useItemOn`: glowstone charges the anchor;
            // a charged anchor sets the typed respawn target where anchors
            // work and explodes where they do not.
            if block_use && crate::block_registry::breg().is_some_and(|reg| reg.name_of(clicked) == "minecraft:respawn_anchor") {
                if let Some(reg) = crate::block_registry::breg() {
                    let charges = reg
                        .get_prop(clicked, "charges")
                        .and_then(|value| value.parse::<u8>().ok())
                        .unwrap_or(0);
                    let held_item = me
                        .inv
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&held_player_menu_slot(held_slot))
                        .and_then(|stack| item_to_name(stack.0).map(str::to_owned));
                    let anchors_work = crate::worldgen::dim_respawn_anchor_works(dim);
                    match respawn_anchor_use(charges, held_item.as_deref(), anchors_work) {
                        AnchorOutcome::Charged { charges: new_charges } => {
                            let new_state = reg.with_prop(clicked, "charges", &new_charges.to_string());
                            if set_block_if_dim(dim, x, y, z, new_state, Some(clicked)) {
                                note_block_update_dim(dim, x, y, z, new_state);
                                consume_one_held_item(&me, held_slot);
                            }
                        }
                        AnchorOutcome::RespawnSet => {
                            let angle = me.pos.lock().unwrap_or_else(|e| e.into_inner()).3;
                            let position = (x as f64 + 0.5, y as f64 + 1.0, z as f64 + 0.5);
                            *me.spawn_pt.lock().unwrap_or_else(|e| e.into_inner()) = Some((position.0, position.1, position.2, angle));
                            *me.spawn_dim.lock().unwrap_or_else(|e| e.into_inner()) = dim;
                            let inventory = me.inv.lock().unwrap_or_else(|e| e.into_inner()).clone();
                            let mut snapshot = PlayerSave::capture(&me, client_dim_pos(&me), &inventory);
                            snapshot.respawn = Some(SpawnTarget { kind: SpawnTargetKind::Anchor, dim, position, angle, forced: false });
                            saved_players().lock().unwrap_or_else(|e| e.into_inner()).insert(me.uuid, snapshot);
                            let mut spawn = Vec::new();
                            write_pos(&mut spawn, x, y, z);
                            spawn.extend_from_slice(&angle.to_be_bytes());
                            let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x56, spawn);
                            let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x6c, system_chat("Respawn point set"));
                        }
                        AnchorOutcome::Explode { power } => {
                            set_block_dim(dim, x, y, z, 0);
                            note_block_update_dim(dim, x, y, z, 0);
                            let (ex, ey, ez) = (x as f64 + 0.5, y as f64 + 0.5, z as f64 + 0.5);
                            // `RespawnAnchorBlock`: `Level.explode(null,
                            // damageSources().badRespawnPointExplosion(...), null,
                            // x, y, z, power, true, BLOCK)` — the fire flag is on.
                            explode_level(
                                &ExplosionSpec::new(
                                    dim,
                                    [ex, ey, ez],
                                    power,
                                    ExplosionInteraction::Block,
                                    DamageSource::new("bad_respawn_point"),
                                )
                                .with_fire(true),
                            );
                            // The anchor blast's `gameEvent(GameEvent.EXPLODE,
                            // pos)` at the anchor cell.
                            emit_game_event(dim, "explode", x, y, z);
                        }
                        AnchorOutcome::Pass => {}
                    }
                    let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                    return PlayPacketControl::Skip;
                }
            }
            // `CakeBlock.useItemOn`: placing a candle onto an uneaten cake
            // converts it into `minecraft:*candle_cake[lit=false]` before eating.
            if block_use && try_place_candle_on_cake(&me, dim, (x, y, z), clicked, held_slot) {
                let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                return PlayPacketControl::Skip;
            }
            // `CandleCakeBlock.useItemOn` returns `SKIP_DEFAULT_BLOCK_INTERACTION`
            // for flint_and_steel / fire_charge so the igniter lights the candle
            // instead of eating the cake when the player is hungry.
            let lighting_candle_cake = breg().is_some_and(|reg| candle_cake_named(reg.name_of(clicked)))
                && me
                    .inv
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&held_player_menu_slot(held_slot))
                    .and_then(|stack| item_to_name(stack.0))
                    .is_some_and(|n| matches!(n, "flint_and_steel" | "fire_charge"));
            // `CakeBlock.useWithoutItem` -> `CakeBlock.eat`: a slice tops the food
            // bar up by 2 food and 0.4 saturation, advances `bites`, and removes
            // the block on the last slice. A candle cake eats slice zero and
            // leaves `cake[bites=1]` behind.
            if block_use && !lighting_candle_cake && try_eat_cake(&me, dim, (x, y, z), clicked) {
                let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                return PlayPacketControl::Skip;
            }
            // `FlowerPotBlock`: potting and unpotting both swap the cell for the
            // registry's own `potted_*`/`flower_pot` state before the generic
            // placement fallback can claim the click.
            if block_use
                && breg().is_some_and(|reg| {
                    let name = reg.name_of(clicked);
                    name == "minecraft:flower_pot" || name.starts_with("minecraft:potted_")
                })
            {
                let held_item = me
                    .inv
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&held_player_menu_slot(held_slot))
                    .map(|stack| stack.0)
                    .unwrap_or(0);
                if try_use_flower_pot(&me, dim, (x, y, z), clicked, held_slot, held_item) {
                    let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                    return PlayPacketControl::Skip;
                }
            }
            // `BellBlock.useWithoutItem` -> `onHit`: a proper side hit under the
            // lip rings the bell, which is the `block.bell.use` sound plus the
            // raider highlight around it.
            if block_use
                && try_ring_bell(
                    dim,
                    (x, y, z),
                    clicked,
                    face.clamp(0, 5) as usize,
                    f64::from(cursor.1),
                )
            {
                let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                return PlayPacketControl::Skip;
            }
            // `FenceBlock.useItemOn` -> `LeadItem.bindPlayerMobs`: a fence
            // right-click while this player holds leashed mobs spawns (or
            // reuses) the `leash_knot` on the clicked fence and re-anchors
            // every held tether onto it.
            if default_block_use
                && crate::block_registry::breg().is_some_and(|reg| {
                    reg.name_of(clicked).ends_with("_fence")
                })
                && hitch_player_tethers(me.eid, dim, (x, y, z))
            {
                let _ = send_packet(
                    &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                    0x05,
                    ack(seq),
                );
                return PlayPacketControl::Skip;
            }
            if default_block_use
                && live_block_entity_id(
                    crate::block_registry::breg().map(|reg| reg.name_of(clicked)).unwrap_or(""),
                ) == Some("minecraft:beacon")
            {
                // Recording the menu anchor must not swallow the click:
                // the dispatcher below still opens `LiveMenu::Beacon`.
                beacon_menu_anchors()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(me.eid, (dim, x, y, z));
            }
            let packet_hit = match face {
                0 => Some(RsDir::Down),
                1 => Some(RsDir::Up),
                2 => Some(RsDir::North),
                3 => Some(RsDir::South),
                4 => Some(RsDir::West),
                5 => Some(RsDir::East),
                _ => None,
            }
            .map(|dir| (dir, [f64::from(cursor.0), f64::from(cursor.1), f64::from(cursor.2)]));
            if (block_use
                && open_live_block_menu_for_hit(
                    &me,
                    (dim, x, y, z),
                    clicked,
                    held_slot,
                    default_block_use,
                    packet_hit,
                ))
                || (default_block_use && use_redstone_component(&me, (dim, x, y, z), clicked))
            {
                let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                return PlayPacketControl::Skip;
            }
            // `useItemOn`/`useWithoutItem` block families whose vanilla click is
            // a state flip, harvest, prime, or teleport — name-keyed through
            // the block registry inside `try_use_block_family`.
            if block_use
                && try_use_block_family(
                    &me,
                    dim,
                    (x, y, z),
                    clicked,
                    held_slot,
                    face.clamp(0, 5) as usize,
                )
            {
                let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                return PlayPacketControl::Skip;
            }
            // Sign applicators run before the editor path, as in
            // SignBlock.useItemOn followed by useWithoutItem.
            if block_use && is_sign_block_state(clicked) {
                if use_sign_item(&me, dim, x, y, z, held_slot, seq) {
                    return PlayPacketControl::Skip;
                }
                let gm = *me.gm.lock().unwrap_or_else(|e| e.into_inner());
                let can_edit = default_block_use && matches!(gm, 0 | 1)
                    && can_player_modify_block(dim, x, z, &me.name, client_permission_level(&me));
                if can_edit {
                    let (px, _, pz, ..) = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
                    let front = sign_facing_front(x, z, clicked, px, pz);
                    send_sign_editor(&me, (x, y, z), front);
                }
                if can_edit || gm == 3 {
                    let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                    return PlayPacketControl::Skip;
                }
            }
            if default_block_use && try_open_storage(&me, (dim, x, y, z), clicked) {
                let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                return PlayPacketControl::Skip;
            }
            // The older right-click handlers use Overworld-only block state.
            // In another dimension, route the newly supported items before them.
            if dim != DimId::Overworld {
                let held = me.inv.lock().unwrap_or_else(|e| e.into_inner()).get(&held_player_menu_slot(held_slot)).map(|s| s.0);
                if let Some(item) = held {
                    if try_live_block_placement(
                        &me,
                        (dim, x, y, z),
                        face.clamp(0, 5) as usize,
                        cursor,
                        held_slot,
                        item,
                        clicked,
                    ) {
                        let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                        return PlayPacketControl::Skip;
                    }
                }
            }
            // `TntBlock.useItemOn` priming lives in `try_use_block_family`
            // above — name-keyed, fire-charge aware, and damage-aware.
            if default_block_use && clicked == name_to_state("crafting_table").unwrap_or(u32::MAX) {
                close_live_menu(&me, false, true);
                *me.open_table.lock().unwrap_or_else(|e| e.into_inner()) = true;
                menu_state_reset(&me, 3);
                let mut p = Vec::new();
                write_varint(&mut p, 3); // windowId 3
                write_varint(&mut p, 12); // crafting menu
                p.extend_from_slice(&translate_component_nbt("container.crafting"));
                let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x33, p);
                // Vanilla `ServerPlayer.openMenu` -> `initMenu` -> `sendAllDataToRemote`:
                // send a single `S2C_CONTAINER_SET_CONTENT` (0x13) with the empty 3x3
                // grid (slots 0..10) and the player's live inventory (slots 10..46).
                let inv = me.inv.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let mut r = vec![3u8];
                write_varint(&mut r, i64::from(menu_state_next(&me, 3)));
                write_varint(&mut r, 46);
                for _ in 0..10 {
                    r.extend_from_slice(&slot_wire(&(0, 0, Vec::new())));
                }
                for wsl in 10..46i16 {
                    let (it, c, _cc) =
                        inv.get(&(wsl - 1)).cloned().unwrap_or((0, 0, Vec::new()));
                    r.extend_from_slice(&slot_wire(&(it, c, _cc)));
                }
                r.extend_from_slice(&slot_wire(&(0, 0, Vec::new())));
                let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x13, r);
                let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                return PlayPacketControl::Skip;
            }
            if default_block_use && clicked == name_to_state("furnace").unwrap_or(u32::MAX) {
                // Persistent claims: furnace open is a container
                // interact on the clicked cell.
                if !can_player_open_container(
                    dim,
                    x,
                    z,
                    &uuid_text(&me.uuid),
                    &me.name,
                    client_permission_level(&me) >= 4,
                ) {
                    let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                    return PlayPacketControl::Skip;
                }
                close_live_menu(&me, false, true);
                *me.open_furnace.lock().unwrap_or_else(|e| e.into_inner()) = Some((dim, x, y, z));
                let inv = me.inv.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let slots = furnace_slot_snapshot_dim(dim, (x, y, z));
                open_furnace_window(&me, &inv, &slots);
                let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                return PlayPacketControl::Skip;
            }
            // `BottleItem.use`: a glass bottle on a `#minecraft:water` source
            // (vanilla ray-traces `Fluid.SOURCE_ONLY`, then tests
            // `fluidState.is(FluidTags.WATER)`) becomes a water bottle through
            // `PotionContents.createItemStack(Items.POTION, Potions.WATER)`.
            if try_fill_water_bottle(&me, dim, (x, y, z), held_slot) {
                let _ = send_packet(
                    &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                    0x05,
                    ack(seq),
                );
                return PlayPacketControl::Skip;
            }
            // Fluid and mob buckets (`BucketItem` and `MobBucketItem`) return
            // `InteractionResult.PASS` from `useOn` (`0x38`) and resolve through
            // `BucketItem.use` (`0x39` -> `try_use_bucket_air`) with POV raycasting.
            // Bed interaction resolves the pair before occupancy or respawn state.
            if default_block_use && block_registry::breg().is_some_and(|registry| {
                let name = registry.name_of(clicked);
                registry.in_tag(clicked, "minecraft:beds") || name.ends_with("_bed")
            }) {
                let state = block_at_dim(dim, x, y, z);
                let pair = block_registry::breg().and_then(|registry| {
                    bed_head_and_foot(
                        x, y, z,
                        &registry.get_prop(state, "part")?,
                        &registry.get_prop(state, "facing")?,
                    )
                });
                let Some((head, foot)) = pair else {
                    let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                    return PlayPacketControl::Skip;
                };
                let bed_works = crate::worldgen::dim_bed_works(dim);
                if !bed_works {
                    explode_nonworking_bed(dim, head, foot, x, y, z);
                } else {
                    let occupied = client_snapshot().iter().any(|c| {
                        c.eid != me.eid && c.sleeping.lock().unwrap_or_else(|e| e.into_inner())
                            .is_some_and(|s| s.bed == head)
                    });
                    let angle = me.pos.lock().unwrap_or_else(|e| e.into_inner()).3;
                    let position = (head.0 as f64 + 0.5, head.1 as f64 + 1.0, head.2 as f64 + 0.5);
                    *me.spawn_pt.lock().unwrap_or_else(|e| e.into_inner()) = Some((position.0, position.1, position.2, angle));
                    *me.spawn_dim.lock().unwrap_or_else(|e| e.into_inner()) = dim;
                    let inventory = me.inv.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    let mut snapshot = PlayerSave::capture(&me, client_dim_pos(&me), &inventory);
                    snapshot.respawn = Some(SpawnTarget { kind: SpawnTargetKind::Bed, dim, position, angle, forced: false });
                    saved_players().lock().unwrap_or_else(|e| e.into_inner()).insert(me.uuid, snapshot);
                    let mut spawn = Vec::new();
                    write_pos(&mut spawn, head.0, head.1, head.2);
                    spawn.extend_from_slice(&angle.to_be_bytes());
                    let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x56, spawn);
                    let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x6c, system_chat("Respawn point set"));
                    let sleep_ok = sleep_window_open();
                    let creative = *me.gm.lock().unwrap_or_else(|e| e.into_inner()) == 1;
                    let monsters_nearby = !creative && {
                        let (bx, by, bz) = (f64::from(head.0) + 0.5, f64::from(head.1), f64::from(head.2) + 0.5);
                        mobs().lock().unwrap_or_else(|e| e.into_inner()).iter().any(|m| {
                            if m.dim != dim
                                || *m.hp.lock().unwrap_or_else(|e| e.into_inner()) <= 0.0
                                || entity_category_1211(m.etype) != EntityMobCategory::Monster
                            {
                                return false;
                            }
                            let (mx, my, mz, ..) = *m.pos.lock().unwrap_or_else(|e| e.into_inner());
                            (mx - bx).abs() <= 8.0 && (my - by).abs() <= 5.0 && (mz - bz).abs() <= 8.0
                        })
                    };
                    if sleep_ok && !occupied && !monsters_nearby {
                        enter_bed(&me, head.0, head.1, head.2);
                    } else {
                        let key = if occupied {
                            "block.minecraft.bed.occupied"
                        } else if !sleep_ok {
                            "block.minecraft.bed.no_sleep"
                        } else {
                            "block.minecraft.bed.not_safe"
                        };
                        let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x4c, translate_component_nbt(key));
                    }
                }
                let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                return PlayPacketControl::Skip;
            }
            // door toggle: flip `open` on both halves + play vanilla open/close sound.
            if let Some(base) = door_base(clicked).filter(|_| default_block_use) {
                let mut opened = None;
                let mut toggle_sound: Option<&'static str> = None;
                if let Some(reg) = block_registry::breg() {
                    let clicked = block_at_dim(dim, x, y, z);
                    let was_open = reg.get_prop(clicked, "open").as_deref() == Some("true");
                    let to = if was_open { "false" } else { "true" };
                    let now_open = !was_open;
                    opened = Some(now_open);
                    toggle_sound = block_behaviour_facts()
                        .and_then(|facts| facts.block(reg.name_of(clicked)))
                        .and_then(|fact| if now_open { fact.open_sound } else { fact.close_sound });
                    for dy in [-1i32, 0, 1] {
                        let st = block_at_dim(dim, x, y + dy, z);
                        if door_base(st) == Some(base) {
                            let nst = reg.with_prop(st, "open", to);
                            set_block_dim(dim, x, y + dy, z, nst);
                            note_block_update_dim(dim, x, y + dy, z, nst);
                        }
                    }
                }
                if let Some(open) = opened {
                    if let Some(snd) = toggle_sound {
                        let pitch = 0.9 + ((WORLD_TIME.load(Ordering::Relaxed).wrapping_mul(31) % 100) as f32) * 0.001;
                        play_world_sound(dim, snd, SOUND_SOURCE_BLOCKS, f64::from(x) + 0.5, f64::from(y) + 0.5, f64::from(z) + 0.5, 1.0, pitch);
                    }
                    emit_game_event(dim, if open { "block_open" } else { "block_close" }, x, y, z);
                }
                let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                return PlayPacketControl::Skip;
            }
            if default_block_use && trapdoor_state(clicked) {
                if let Some(reg) = block_registry::breg() {
                    let was_open = reg.get_prop(clicked, "open").as_deref() == Some("true");
                    if try_toggle_trapdoor(dim, x, y, z) {
                        let now_open = !was_open;
                        if let Some(snd) = block_behaviour_facts()
                            .and_then(|facts| facts.block(reg.name_of(clicked)))
                            .and_then(|fact| if now_open { fact.open_sound } else { fact.close_sound })
                        {
                            let pitch = 0.9 + ((WORLD_TIME.load(Ordering::Relaxed).wrapping_mul(31) % 100) as f32) * 0.001;
                            play_world_sound(dim, snd, SOUND_SOURCE_BLOCKS, f64::from(x) + 0.5, f64::from(y) + 0.5, f64::from(z) + 0.5, 1.0, pitch);
                        }
                        emit_game_event(dim, if now_open { "block_open" } else { "block_close" }, x, y, z);
                    }
                } else {
                    try_toggle_trapdoor(dim, x, y, z);
                }
                let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                return PlayPacketControl::Skip;
            }
            // hotbar slots are window slots 36..=44
            let held = {
                let inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                inv.get(&held_player_menu_slot(held_slot)).cloned()
            };
            // `BoneMealItem.useOn`: growth runs before generic placement,
            // and exactly one item is consumed only when the target can
            // actually grow. Mature crops pass the interaction through.
            if let Some((item, _, _)) = held {
                if item_to_name(item) == Some("bone_meal") && try_bonemeal_growth(dim, x, y, z) {
                    consume_one_held_item(&me, held_slot);
                    let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                    return PlayPacketControl::Skip;
                }
            }
            // `AxeItem`/`HoeItem`/`ShovelItem`/`HoneycombItem.useOn`: strip,
            // scrape, wax-off, till, flatten, extinguish and copper waxing
            // are the jar-extracted `tool_block_transform` table — the old
            // numeric-id hoe arm only covered three states.
            if let Some((item, _, _)) = held {
                if try_tool_block_use(&me, dim, (x, y, z), face, held_slot, seq, &place) {
                    return PlayPacketControl::Skip;
                }
                // Farmland crop seeds (`#minecraft:crops`) on any farmland
                // moisture state -> place age-0 crop + register + consume seed.
                if let Some((reg, item_name)) =
                    crate::block_registry::breg().zip(item_to_name(item))
                {
                    if reg.name_of(clicked) == "minecraft:farmland" {
                        if let Some(crop_state) = placement_block_name(item_name, 1)
                            .and_then(|crop_name| name_to_state(&crop_name))
                            .filter(|&st| reg.in_tag(st, "minecraft:crops"))
                        {
                            if !place((tx, ty, tz), crop_state) {
                                let _ = send_packet(
                                    &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                                    0x05,
                                    ack(seq),
                                );
                                return PlayPacketControl::Skip;
                            }
                            crops()
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert((dim, tx, ty, tz), 0);
                            consume_one_held_item(&me, held_slot);
                            let _ = send_packet(
                                &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                                0x05,
                                ack(seq),
                            );
                            return PlayPacketControl::Skip;
                        }
                    }
                }
            }
            if let Some(held_stack) = held.as_ref() {
                let item = held_stack.0;
                if let Some(sb) = sign_base_for_item(item) {
                    let gm = *me.gm.lock().unwrap_or_else(|e| e.into_inner());
                    if gm == 3 {
                        let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                        return PlayPacketControl::Skip;
                    }
                    let yaw = {
                        let p = me.pos.lock().unwrap_or_else(|e| e.into_inner());
                        p.3
                    } as f64;
                    let rot = (((180.0 + yaw) * 16.0 / 360.0 + 0.5) as i64 & 15) as u32;
                    let st = sb + rot * 2 + 1;
                    if !place((tx, ty, tz), st) {
                        let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                        return PlayPacketControl::Skip;
                    }
                    // `SignItem` is a `BlockItem`: vanilla places through
                    // `BlockItem.place`, whose `updateCustomBlockEntityTag` half
                    // applies the stack's `minecraft:block_entity_data` to the new
                    // block entity — that is how a ctrl-picked or `/give`d signed
                    // sign keeps its text. This arm wrote the blockstate and
                    // returned before any component applicator, so the text died
                    // with the item. Same applicator, and the same
                    // `BlockEntity.setChanged` wake, that
                    // `try_live_block_placement` uses.
                    let components_applied = apply_placed_block_entity_components(
                        dim,
                        (tx, ty, tz),
                        block_at_dim(dim, tx, ty, tz),
                        held_stack,
                    );
                    ac_consume_placed_item(&me, held_slot);
                    if components_applied {
                        // `LevelChunk.blockEntityChanged`: the `0x07` update the
                        // sign editor and the dye/glow applicators broadcast, so
                        // a client that already holds the chunk renders the
                        // restored text instead of an empty sign.
                        let sign_pkt = sign_entity_pkt(dim, tx, ty, tz);
                        broadcast_chunk_dim_packet(
                            dim,
                            tx.div_euclid(16),
                            tz.div_euclid(16),
                            0x07,
                            &sign_pkt,
                        );
                        wake_comparator_output_signal(dim, (tx, ty, tz));
                    }
                    // `SignItem.updateCustomBlockEntityTag` opens the editor only
                    // when the stack carried no block-entity data (`!flag`): its
                    // client copy of a restored sign is empty, so an editor here
                    // would overwrite the text on Done.
                    if !components_applied && matches!(gm, 0 | 1) {
                        send_sign_editor(&me, (tx, ty, tz), true);
                    }
                    let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                    return PlayPacketControl::Skip;
                }
                // `FlintAndSteelItem.useOn` / `FireChargeItem`: fire on the
                // face-adjacent cell — soul_fire when clicked soul soil/sand.
                // Inside a complete obsidian frame the fire ignites the
                // portal (soul fire does not). Block interactions above keep
                // priority; the TNT special case is already handled.
                if let Some(igniter @ ("flint_and_steel" | "fire_charge")) = item_to_name(item) {
                    if let Some(reg) = crate::block_registry::breg() {
                        let cname = reg.name_of(clicked);
                        let lightable = (cname == "minecraft:candle"
                            || cname.ends_with("_candle")
                            || candle_cake_named(cname)
                            || cname == "minecraft:campfire"
                            || cname == "minecraft:soul_campfire")
                            && reg.get_prop(clicked, "lit").as_deref() == Some("false")
                            && reg.get_prop(clicked, "waterlogged").as_deref() != Some("true");
                        if lightable {
                            if can_player_modify_block(
                                dim,
                                x,
                                z,
                                &me.name,
                                client_permission_level(&me),
                            ) {
                                let next = reg.with_prop(clicked, "lit", "true");
                                if next != clicked
                                    && set_block_if_dim(dim, x, y, z, next, Some(clicked))
                                {
                                    note_block_update_dim(dim, x, y, z, next);
                                    play_world_sound(
                                        dim,
                                        if igniter == "fire_charge" {
                                            "item.firecharge.use"
                                        } else {
                                            "item.flintandsteel.use"
                                        },
                                        SOUND_SOURCE_BLOCKS,
                                        f64::from(x) + 0.5,
                                        f64::from(y) + 0.5,
                                        f64::from(z) + 0.5,
                                        1.0,
                                        1.0,
                                    );
                                    if igniter == "fire_charge" {
                                        consume_one_held_item(&me, held_slot);
                                    } else if *me.gm.lock().unwrap_or_else(|e| e.into_inner()) != 1
                                    {
                                        let slot = held_player_menu_slot(held_slot);
                                        damage_inv_slot(&me, slot);
                                        inventory_slot_resync(&me, slot);
                                    }
                                }
                            }
                            let _ = send_packet(
                                &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                                0x05,
                                ack(seq),
                            );
                            return PlayPacketControl::Skip;
                        }
                    }
                    let soul = crate::block_registry::breg().is_some_and(|reg| {
                        matches!(
                            reg.name_of(clicked),
                            "minecraft:soul_sand" | "minecraft:soul_soil"
                        )
                    });
                    let fire = name_to_state(if soul { "soul_fire" } else { "fire" })
                        .unwrap_or(u32::MAX);
                    let target_st = block_at_dim(dim, tx, ty, tz);
                    let can_place = crate::block_registry::breg()
                        .is_some_and(|reg| reg.is_replaceable(target_st));
                    if fire != u32::MAX && can_place && place((tx, ty, tz), fire) {
                        if !soul {
                            if let Some(reg) = crate::block_registry::breg() {
                                try_ignite_nether_portal(reg, dim, tx, ty, tz);
                            }
                        }
                        if igniter == "fire_charge" {
                            consume_one_held_item(&me, held_slot);
                        } else if *me.gm.lock().unwrap_or_else(|e| e.into_inner()) != 1 {
                            damage_inv_slot(&me, held_player_menu_slot(held_slot));
                            inventory_slot_resync(&me, held_player_menu_slot(held_slot));
                        }
                    }
                    let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                    return PlayPacketControl::Skip;
                }
                // `FireworkRocketItem.useOn`: launch a firework rocket from the
                // clicked block face hit point, broadcast `add_entity`, play the
                // launch sound, and consume one rocket in non-creative mode.
                if item_to_name(item) == Some("firework_rocket") {
                    firework_rocket_use_on(
                        &me,
                        dim,
                        (x, y, z),
                        face.clamp(0, 5) as usize,
                        cursor,
                        held_player_menu_slot(held_slot),
                    );
                    let _ = send_packet(
                        &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                        0x05,
                        ack(seq),
                    );
                    return PlayPacketControl::Skip;
                }
                // `ArmorStandItem.useOn`, `HangingEntityItem.useOn` and the
                // `ItemFrameItem`/`PaintingItem` subclasses place an entity
                // rather than a block: the stand, the frame and the painting
                // each own their clearance rule, their synced entity data,
                // their placement sound and their one-item cost.
                if try_place_decoration(
                    &me,
                    dim,
                    (x, y, z),
                    face.clamp(0, 5) as usize,
                    held_slot,
                    item,
                    block_use,
                ) {
                    let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                    return PlayPacketControl::Skip;
                }
                // `SpawnEggItem.useOn`: the egg's `EntityType` spawns in the
                // clicked cell when the block's `getCollisionShape` is empty,
                // otherwise in the face-adjacent cell, and `EntityType.spawn`
                // applies the stack's `custom_name` and `minecraft:entity_data`.
                if try_spawn_egg_use(
                    &me,
                    dim,
                    (x, y, z),
                    face.clamp(0, 5) as usize,
                    held_slot,
                ) {
                    let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                    return PlayPacketControl::Skip;
                }
                let place_checked = if let Some(preview_state) = item_to_state(item) {
                    if live_mod_dispatch_block_place_pre(
                        dim,
                        tx,
                        ty,
                        tz,
                        preview_state,
                        item,
                        me.eid,
                    ) == LIVE_HOOK_CANCEL
                    {
                        ac_resync_block(&me, dim, (tx, ty, tz));
                        let _ = send_packet(
                            &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                            0x05,
                            ack(seq),
                        );
                        return PlayPacketControl::Skip;
                    }
                    true
                } else {
                    false
                };
                if item_to_name(item) == Some("scaffolding") {
                    if let Some(reg) = crate::block_registry::breg() {
                        let yaw = me.pos.lock().unwrap_or_else(|e| e.into_inner()).3;
                        let sneaking = *me.sneaking.lock().unwrap_or_else(|e| e.into_inner());
                        let face_u = face.clamp(0, 5) as usize;
                        let target_pos = if reg.name_of(clicked) == "minecraft:scaffolding" {
                            // Vanilla `ScaffoldingBlockItem.updatePlacementContext`:
                            // clicking the top face (`face=1`) while not sneaking extends
                            // horizontally in the player's facing direction up to 7 blocks;
                            // clicking any other face while not sneaking stacks upward.
                            let dir = if sneaking {
                                FACE_OFF[face_u]
                            } else if face_u == 1 {
                                let q = ((yaw % 360.0) + 360.0) % 360.0;
                                if !(45.0..315.0).contains(&q) {
                                    (0, 0, 1) // south
                                } else if q < 135.0 {
                                    (-1, 0, 0) // west
                                } else if q < 225.0 {
                                    (0, 0, -1) // north
                                } else {
                                    (1, 0, 0) // east
                                }
                            } else {
                                (0, 1, 0)
                            };
                            let horiz = dir.1 == 0;
                            let mut cur = (x + dir.0, y + dir.1, z + dir.2);
                            let mut steps = 0u8;
                            let mut found = None;
                            while steps < 7 && cur.1 >= dim.min_y() && cur.1 < dim.min_y() + dim.height() {
                                let st_cur = block_at_dim(dim, cur.0, cur.1, cur.2);
                                if reg.name_of(st_cur) != "minecraft:scaffolding" {
                                    if st_cur == 0 || reg.is_replaceable(st_cur) {
                                        found = Some(cur);
                                    }
                                    break;
                                }
                                cur = (cur.0 + dir.0, cur.1 + dir.1, cur.2 + dir.2);
                                if horiz {
                                    steps += 1;
                                }
                            }
                            found
                        } else if clicked == 0 || reg.is_replaceable(clicked) {
                            Some((x, y, z))
                        } else {
                            Some((tx, ty, tz))
                        };
                        if let Some((px, py, pz)) = target_pos {
                            let dist = scaffolding_distance(reg, dim, px, py, pz);
                            if dist < 7 {
                                let below = block_at_dim(dim, px, py - 1, pz);
                                let bottom = dist > 0 && reg.name_of(below) != "minecraft:scaffolding";
                                let cur_at = block_at_dim(dim, px, py, pz);
                                let waterlogged = reg.name_of(cur_at) == "minecraft:water";
                                let mut st = reg.state_of("minecraft:scaffolding", None);
                                st = reg.with_prop(st, "distance", &dist.to_string());
                                st = reg.with_prop(st, "bottom", if bottom { "true" } else { "false" });
                                st = reg.with_prop(
                                    st,
                                    "waterlogged",
                                    if waterlogged { "true" } else { "false" },
                                );
                                if place_inner((px, py, pz), st, !place_checked) {
                                    ac_consume_placed_item(&me, held_slot);
                                    dispatch_player_shrieker_vibration(
                                        &me,
                                        (px as f64 + 0.5, py as f64 + 0.5, pz as f64 + 0.5),
                                    );
                                    emit_game_event(dim, "block_place", px, py, pz);
                                }
                            }
                        }
                        let _ = send_packet(
                            &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                            0x05,
                            ack(seq),
                        );
                        return PlayPacketControl::Handled;
                    }
                }
                if try_live_block_placement(
                    &me,
                    (dim, x, y, z),
                    face.clamp(0, 5) as usize,
                    cursor,
                    held_slot,
                    item,
                    clicked,
                ) {
                    let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
                    return PlayPacketControl::Skip;
                }
                if let Some(st) = item_to_state(item) {
                    // A chest is placed with the state vanilla computes for it:
                    // facing from the player (opposite of the look direction),
                    // `type` from the neighbour it may pair with, and
                    // `waterlogged` from the fluid it replaces.
                    let st = match chest_kind(st) {
                        Some(name) => {
                            let yaw = me.pos.lock().unwrap_or_else(|e| e.into_inner()).3;
                            let sneaking = *me.sneaking.lock().unwrap_or_else(|e| e.into_inner());
                            chest_placement_state_dim(
                                dim,
                                name,
                                (tx, ty, tz),
                                yaw,
                                sneaking,
                                face.clamp(0, 5) as u8,
                            )
                        }
                        None => st,
                    };
                    if place_inner((tx, ty, tz), st, !place_checked) {
                        ac_consume_placed_item(&me, held_slot);
                        if matches!(item_to_name(item), Some("wither_skeleton_skull" | "wither_skeleton_wall_skull"))
                            && consume_wither_pattern_at(dim, (tx, ty, tz))
                        {
                            // `WitherBoss` construction: `ServerLevel.globalLevelEvent(1023,
                            // pos, 0)` is the `globalSoundEvents`-gated broadcast every
                            // player in every dimension hears, plus the `ENTITY_PLACE`
                            // game event the placed skull cells emitted.
                            sync_world_event(dim, tx, ty, tz, 1023, 0);
                            emit_game_event(dim, "entity_place", tx, ty, tz);
                        }
                        dispatch_player_shrieker_vibration(&me, (tx as f64 + 0.5, ty as f64 + 0.5, tz as f64 + 0.5));
                        emit_game_event(dim, "block_place", tx, ty, tz);
                    }
                }
            }
            let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x05, ack(seq));
            PlayPacketControl::Handled
        }
        _ => PlayPacketControl::Handled,
    }
}
// ---------- Vanilla 1.21.1 block breaking / placement ownership ----------

/// `ServerPlayerGameMode` destroy state: the active `destroyPos` /
/// `destroyProgressStart` pair and the delayed destroy scheduled when a
/// `STOP_DESTROY_BLOCK` arrives before 0.7 progress.
#[derive(Clone, Copy, Debug, Default)]
struct MiningProgressState {
    destroy_pos: Option<DimBlockPos>,
    destroy_progress_start: u64,
    is_destroying_block: bool,
    has_delayed_destroy: bool,
    delayed_destroy_pos: Option<DimBlockPos>,
    delayed_tick_start: u64,
    progress_per_tick: f32,
    state: u32,
}

/// Bound on the eid-keyed mining table; the tick sweep also retains only live
/// clients, so rows follow online players rather than connection churn.
const MINING_STATES_MAX: usize = 1024;
static MINING_STATES: OnceLock<Mutex<HashMap<i32, MiningProgressState>>> = OnceLock::new();

fn mining_states() -> &'static Mutex<HashMap<i32, MiningProgressState>> {
    MINING_STATES.get_or_init(|| Mutex::new(HashMap::new()))
}
fn mining_progress_clear(eid: i32) {
    mining_states().lock().unwrap_or_else(|e| e.into_inner()).remove(&eid);
}
fn mining_progress_get(eid: i32) -> Option<MiningProgressState> {
    mining_states().lock().unwrap_or_else(|e| e.into_inner()).get(&eid).copied()
}
fn mining_progress_start(eid: i32, pos: DimBlockPos, tick: u64, state: u32, per_tick: f32) {
    let mut states = mining_states().lock().unwrap_or_else(|e| e.into_inner());
    if states.len() >= MINING_STATES_MAX && !states.contains_key(&eid) {
        if let Some(stale) = states.keys().next().copied() { states.remove(&stale); }
    }
    states.insert(eid, MiningProgressState {
        destroy_pos: Some(pos),
        destroy_progress_start: tick,
        is_destroying_block: true,
        has_delayed_destroy: false,
        delayed_destroy_pos: None,
        delayed_tick_start: 0,
        progress_per_tick: per_tick,
        state,
    });
}
fn mining_progress_schedule_delayed(eid: i32, pos: DimBlockPos, tick: u64, per_tick: f32) {
    if let Some(st) = mining_states().lock().unwrap_or_else(|e| e.into_inner()).get_mut(&eid) {
        if !st.has_delayed_destroy {
            st.is_destroying_block = false;
            st.has_delayed_destroy = true;
            st.delayed_destroy_pos = Some(pos);
            st.delayed_tick_start = tick;
            st.progress_per_tick = per_tick;
        }
    }
}
/// One tick's `getDestroyProgress`: `1 / (seconds * 20)`, at least 1.0 for an
/// instant (zero-second) block.
fn destroy_progress_per_tick_for_seconds(seconds: f32) -> f32 {
    if seconds <= 0.0 { 1.0 } else { 1.0 / (seconds * 20.0) }
}
/// `requiresCorrectToolForDrops` from the registry's `harvestTools` row: a
/// negative sentinel item is never in any row, so `can_harvest` false means the
/// block requires a correct tool (empty row = any item harvests it).
fn block_requires_correct_tool_for_drops(reg: &crate::block_registry::BReg, state: u32) -> bool {
    !reg.can_harvest(state, i64::MIN)
}
/// `Player.hasCorrectToolForDrops`: true whenever the state does not require
/// the correct tool; only then do the held tool component / harvest set decide.
fn block_has_correct_tool_for_drops(
    reg: &crate::block_registry::BReg,
    state: u32,
    held: &Stack,
) -> bool {
    if !block_requires_correct_tool_for_drops(reg, state) { return true; }
    if let Some(tool) = tool_component_for(held) {
        tool_component_correct(&tool, state, reg)
    } else {
        reg.can_harvest(state, held.0)
    }
}
fn dig_seconds_for_can_harvest(block: i64, held: &Stack, can: bool) -> Option<f32> {
    let h = block_hardness(block);
    if h < 0.0 { return None; }
    if h == 0.0 { return Some(0.0); }
    let speed = tool_dig_speed(held, block);
    Some(h * if can { 1.5 } else { 5.0 } / speed)
}
fn clear_dig_record_and_cracks(me: &Arc<Client>) {
    if let Some(dig) = me.dig.lock().unwrap_or_else(|e| e.into_inner()).take() {
        broadcast_block_destroy(&client_snapshot(), dig.pos.0,
            (dig.pos.1, dig.pos.2, dig.pos.3), me.eid, -1);
    }
}
fn finish_delayed_block_break(me: &Arc<Client>, dim: DimId, (x, y, z): (i32, i32, i32), old: u32) {
    let held = {
        let held_slot = *me.held.lock().unwrap_or_else(|e| e.into_inner());
        let inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
        inv.get(&held_player_menu_slot(held_slot)).cloned().unwrap_or((0, 0, Vec::new()))
    };
    if live_mod_dispatch_block_break_pre(dim, x, y, z, old, held.0, me.eid) == LIVE_HOOK_CANCEL {
        ac_resync_block(me, dim, (x, y, z));
        return;
    }
    finish_block_break(me, dim, x, y, z, old);
    record_live_block_audit(dim, (x, y, z), &me.name, old,
        block_at_dim(dim, x, y, z), TICK_IDX.load(Ordering::Relaxed));
    live_mod_dispatch_block_break_post(dim, x, y, z, old, me.eid);
}
/// Per-tick `ServerPlayerGameMode.tick` delayed-destroy sweep: completes a
/// delayed break once its progress reaches 1.0, and reaps disconnected,
/// dimension-changed, spectator, air, unbreakable, changed or out-of-reach digs.
fn tick_delayed_block_destroys() {
    let cls = client_snapshot();
    tick_delayed_block_destroys_in(&cls);
}
fn tick_delayed_block_destroys_in(cls: &[Arc<Client>]) {
    {
        let live: HashSet<i32> = cls.iter().map(|c| c.eid).collect();
        let mut states = mining_states().lock().unwrap_or_else(|e| e.into_inner());
        states.retain(|eid, _| live.contains(eid));
        while states.len() > MINING_STATES_MAX {
            let Some(stale) = states.keys().next().copied() else { break; };
            states.remove(&stale);
        }
    }
    let now = TICK_IDX.load(Ordering::Relaxed);
    for c in cls {
        let Some(st) = mining_progress_get(c.eid) else { continue; };
        let dim = *c.dim.lock().unwrap_or_else(|e| e.into_inner());
        if c.is_spectator() {
            mining_progress_clear(c.eid);
            clear_dig_record_and_cracks(c);
            continue;
        }
        if st.has_delayed_destroy {
            let Some((pdim, x, y, z)) = st.delayed_destroy_pos else {
                mining_progress_clear(c.eid); continue;
            };
            let current = block_at_dim(pdim, x, y, z);
            let invalid = pdim != dim
                || block_registry::breg().is_none_or(|r| r.is_air(current) || r.hardness_of(current) < 0.0)
                || current != st.state
                || !can_interact_with_block(c, (x, y, z), 1.0);
            if invalid {
                mining_progress_clear(c.eid);
                clear_dig_record_and_cracks(c);
                continue;
            }
            let elapsed = (now.saturating_sub(st.delayed_tick_start) + 1) as f32;
            if st.progress_per_tick * elapsed >= 1.0 {
                mining_progress_clear(c.eid);
                clear_dig_record_and_cracks(c);
                finish_delayed_block_break(c, pdim, (x, y, z), current);
            }
        } else if st.is_destroying_block {
            let Some((pdim, x, y, z)) = st.destroy_pos else {
                mining_progress_clear(c.eid); continue;
            };
            let current = block_at_dim(pdim, x, y, z);
            let stale = pdim != dim
                || block_registry::breg().is_some_and(|r| r.is_air(current))
                || c.dig.lock().unwrap_or_else(|e| e.into_inner()).is_none();
            if stale {
                mining_progress_clear(c.eid);
                clear_dig_record_and_cracks(c);
            }
        }
    }
}
/// `Level.isUnobstructed` player bounds through the canonical pose resolver:
/// sleeping 0.2x0.2, crouching 0.6x1.5, swimming/elytra/riptide 0.6x0.6,
/// standing 0.6x1.8, with the headroom cascade consulting real block shapes.
fn player_obstruction_box(client: &Client, dim: DimId, px: f64, py: f64, pz: f64) -> EntityAabb {
    if client.sleeping.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
        let dims = megu_core::pose_ray::PlayerPoseKind::Sleeping.dimensions();
        return EntityAabb::from_dimensions(px, py, pz, dims.width, dims.height);
    }
    let sneaking = *client.sneaking.lock().unwrap_or_else(|e| e.into_inner());
    let fall_flying = *client.fall_fly.lock().unwrap_or_else(|e| e.into_inner());
    let sprinting = *client.sprinting.lock().unwrap_or_else(|e| e.into_inner());
    let swimming = sprinting && aabb_in_water_dim(dim, player_bounding_box(px, py, pz, false, false));
    let riptide = riptide_spin().lock().unwrap_or_else(|e| e.into_inner()).get(&client.eid)
        .is_some_and(|until| *until > TICK_IDX.load(Ordering::Relaxed));
    let pose = megu_core::pose_ray::movement_pose_for_state(
        megu_core::pose_ray::PoseInput {
            crouching: sneaking,
            swimming: swimming || riptide,
            fall_flying,
            abilities_flying: client_abilities_flying_bit(client.eid),
        },
        |candidate| player_pose_fits(dim, px, py, pz, f64::from(candidate.dimensions().height)),
    );
    let dims = pose.dimensions();
    EntityAabb::from_dimensions(px, py, pz, dims.width, dims.height)
}
/// Whether `item_name` is the item `Block.asItem()` returns for `state`'s
/// block, including `placement_block_name` aliases (`redstone`, wall variants).
fn block_item_name_matches_state(reg: &crate::block_registry::BReg, state: u32, item_name: &str) -> bool {
    let block_name = reg.name_of(state);
    let bare = block_name.strip_prefix("minecraft:").unwrap_or(block_name);
    item_name == bare
        || (0u8..=5).any(|face| placement_block_name(item_name, face).is_some_and(|placed| placed == bare))
}
/// `BlockBehaviour.canBeReplaced(state, ctx)` for a resolved held item name.
fn block_replaceable_by_item_name(reg: &crate::block_registry::BReg, state: u32, item_name: &str) -> bool {
    reg.is_replaceable(state) && !block_item_name_matches_state(reg, state, item_name)
}
/// Item-id form; an empty stack (id 0) always permits a replaceable cell.
fn block_replaceable_by_item(reg: &crate::block_registry::BReg, state: u32, held_item: i64) -> bool {
    reg.is_replaceable(state)
        && (held_item == 0
            || item_to_name(held_item).is_none_or(|name| !block_item_name_matches_state(reg, state, name)))
}

#[cfg(all(test, megu_vanilla_data))]
mod block_break_place_parity_tests {
    use super::*;

    #[test]
    fn survival_stop_requires_progress_and_completes_delayed_destroy() {
        crate::test_support::require_vanilla_data();
        let _guard = crate::world_guard();
        let Some(reg) = breg() else { return };
        let eid = 9_871_001;
        mining_progress_clear(eid);
        let (me, _peer) = crate::effect_tests::client_pair_with_eid(eid);
        let me = Arc::new(me);
        let dim = DimId::Overworld;
        let pos = (0, 70, 1);
        let old = block_at_dim(dim, pos.0, pos.1, pos.2);
        let saved_tick = TICK_IDX.load(Ordering::Relaxed);
        let old_drops = std::mem::take(&mut *drops().lock().unwrap_or_else(|e| e.into_inner()));
        let dirt = reg.state_of("minecraft:dirt", None);
        set_block_dim(dim, pos.0, pos.1, pos.2, dirt);
        // STOP without START must not break.
        crate::mod_lifecycle_wire_tests::dig(&me, 0, 2, pos, 1);
        assert_eq!(block_at_dim(dim, pos.0, pos.1, pos.2), dirt, "unmatched STOP");
        // dirt bare hand = 0.75s = 15 ticks; elapsed 11 crosses 0.7 and breaks now.
        TICK_IDX.store(saved_tick, Ordering::Relaxed);
        crate::mod_lifecycle_wire_tests::dig(&me, 0, 0, pos, 2);
        TICK_IDX.store(saved_tick + 10, Ordering::Relaxed);
        crate::mod_lifecycle_wire_tests::dig(&me, 0, 2, pos, 3);
        assert_eq!(block_at_dim(dim, pos.0, pos.1, pos.2), 0, "STOP >= 0.7 breaks");
        // Same-tick START + STOP is early (< 0.7) and schedules delayed destroy.
        TICK_IDX.store(saved_tick, Ordering::Relaxed);
        set_block_dim(dim, pos.0, pos.1, pos.2, dirt);
        crate::mod_lifecycle_wire_tests::dig(&me, 0, 0, pos, 4);
        crate::mod_lifecycle_wire_tests::dig(&me, 0, 2, pos, 5);
        assert_eq!(block_at_dim(dim, pos.0, pos.1, pos.2), dirt, "early STOP defers");
        let st = mining_progress_get(eid).expect("delayed state");
        assert!(st.has_delayed_destroy && !st.is_destroying_block);
        TICK_IDX.store(saved_tick + 13, Ordering::Relaxed);
        tick_delayed_block_destroys_in(std::slice::from_ref(&me));
        assert_eq!(block_at_dim(dim, pos.0, pos.1, pos.2), dirt, "elapsed 14 < 15");
        TICK_IDX.store(saved_tick + 14, Ordering::Relaxed);
        tick_delayed_block_destroys_in(std::slice::from_ref(&me));
        assert_eq!(block_at_dim(dim, pos.0, pos.1, pos.2), 0, "elapsed 15 breaks");
        mining_progress_clear(eid);
        *drops().lock().unwrap_or_else(|e| e.into_inner()) = old_drops;
        TICK_IDX.store(saved_tick, Ordering::Relaxed);
        set_block_dim(dim, pos.0, pos.1, pos.2, old);
    }

    #[test]
    fn correct_tool_gate_ignores_required_tool_when_block_needs_none() {
        crate::test_support::require_vanilla_data();
        let _guard = crate::world_guard();
        let Some(reg) = breg() else { return };
        let dirt = reg.state_of("minecraft:dirt", None);
        let stone = reg.state_of("minecraft:stone", None);
        let dirt_id = i64::from(reg.block_id_of(dirt).unwrap());
        let mut payload = Vec::new();
        write_varint(&mut payload, 1);
        write_varint(&mut payload, 2);
        write_varint(&mut payload, dirt_id);
        payload.push(1);
        payload.extend_from_slice(&4.0f32.to_be_bytes());
        payload.push(1);
        payload.push(0);
        payload.extend_from_slice(&1.0f32.to_be_bytes());
        write_varint(&mut payload, 1);
        let held = (name_to_item("stick").unwrap(), 1, vec![(COMP_TOOL, payload)]);
        assert!(!block_requires_correct_tool_for_drops(reg, dirt));
        assert!(block_requires_correct_tool_for_drops(reg, stone));
        assert!(block_has_correct_tool_for_drops(reg, dirt, &held), "dirt requires no tool");
        let fast = dig_seconds_for_can_harvest(dirt as i64, &held, true).unwrap();
        let slow = dig_seconds_for_can_harvest(dirt as i64, &held, false).unwrap();
        assert!(slow > fast * 3.0);
        assert_eq!(fast, block_hardness(dirt as i64) * 1.5 / tool_dig_speed(&held, dirt as i64));
    }

    #[test]
    fn unobstructed_player_box_uses_live_pose_dimensions() {
        crate::test_support::require_vanilla_data();
        let _guard = crate::world_guard();
        let Some(reg) = breg() else { return };
        let eid = 9_871_003;
        let (me, _peer) = crate::effect_tests::client_pair_with_eid(eid);
        let dim = DimId::Overworld;
        let (x, y, z) = (0.5, 200.0, 0.5);
        *me.pos.lock().unwrap_or_else(|e| e.into_inner()) = (x, y, z, 0.0, 0.0, true);
        let height = |b: EntityAabb| b.max_y - b.min_y;
        let width = |b: EntityAabb| b.max_x - b.min_x;
        let standing = player_obstruction_box(&me, dim, x, y, z);
        assert!((height(standing) - 1.8).abs() < 1e-6 && (width(standing) - 0.6).abs() < 1e-6);
        *me.sneaking.lock().unwrap_or_else(|e| e.into_inner()) = true;
        assert!((height(player_obstruction_box(&me, dim, x, y, z)) - 1.5).abs() < 1e-6);
        *me.sneaking.lock().unwrap_or_else(|e| e.into_inner()) = false;
        *me.fall_fly.lock().unwrap_or_else(|e| e.into_inner()) = true;
        assert!((height(player_obstruction_box(&me, dim, x, y, z)) - 0.6).abs() < 1e-6);
        *me.fall_fly.lock().unwrap_or_else(|e| e.into_inner()) = false;
        *me.sleeping.lock().unwrap_or_else(|e| e.into_inner()) = Some(Sleeping {
            bed: (0, 200, 0),
            ticks: 0,
            last_hurt: 0.0,
            had_bed: true,
        });
        let sleep = player_obstruction_box(&me, dim, x, y, z);
        assert!((height(sleep) - 0.2).abs() < 1e-6 && (width(sleep) - 0.2).abs() < 1e-6);
        *me.sleeping.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let top_slab = reg.with_prop(reg.state_of("minecraft:oak_slab", None), "type", "top");
        let old_slab = block_at_dim(dim, 0, 201, 0);
        set_block_dim(dim, 0, 201, 0, top_slab);
        assert!((height(player_obstruction_box(&me, dim, x, y, z)) - 1.5).abs() < 1e-6);
        set_block_dim(dim, 0, 201, 0, old_slab);
    }

    #[test]
    fn replaceable_block_excludes_same_item_placement() {
        crate::test_support::require_vanilla_data();
        let _guard = crate::world_guard();
        let Some(reg) = breg() else { return };
        let grass_state = reg.state_of("minecraft:short_grass", None);
        assert!(reg.is_replaceable(grass_state));
        assert!(!block_replaceable_by_item_name(reg, grass_state, "short_grass"));
        assert!(block_replaceable_by_item_name(reg, grass_state, "stone"));
        let grass_item = name_to_item("short_grass").unwrap();
        let stone_item = name_to_item("stone").unwrap();
        assert!(!block_replaceable_by_item(reg, grass_state, grass_item));
        assert!(block_replaceable_by_item(reg, grass_state, stone_item));
        assert!(block_replaceable_by_item(reg, grass_state, 0));
        let wire = reg.state_of("minecraft:redstone_wire", None);
        assert!(block_item_name_matches_state(reg, wire, "redstone"));
        assert!(!block_item_name_matches_state(reg, wire, "stone"));
        assert!(block_replaceable_by_item(reg, reg.state_of("minecraft:air", None), stone_item));
    }
}
