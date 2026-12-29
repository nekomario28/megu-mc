// SPDX-License-Identifier: LGPL-3.0-or-later
use super::*;
use crate::server_config::server_config_parse;

fn cfg(text: &str, env: &[(&str, &str)]) -> AcConfig {
    let (doc, _) = server_config_parse(text);
    AcConfig::from_doc(&doc, |k| {
        env.iter()
            .find(|(n, _)| *n == k)
            .map(|(_, v)| v.to_string())
    })
}

#[test]
fn toggles_old_keys_and_env_precedence() {
    let d = cfg("", &[]);
    assert_eq!(d, AcConfig::default());
    assert_eq!(
        (
            d.preset,
            d.anti_xray,
            d.anti_fullbright,
            d.check_ops,
            d.alerts
        ),
        (AcPreset::Standard, false, false, false, true)
    );
    assert!(!d.hide_underground, "anti-xray family defaults off");
    let c = cfg(
        "[anticheat]\nantixray = false\nantifullbright = false\ncheck_ops = true\n",
        &[],
    );
    assert_eq!(
        (c.preset, c.anti_xray, c.anti_fullbright, c.check_ops),
        (AcPreset::Standard, false, false, true)
    );
    assert!(c.notes.is_empty(), "{:?}", c.notes);
    let c = cfg(
        "[anticheat]\npreset = \"off\"\nalerts = false\nexempt_ops = false\nexempt = [\"Steve\", \"\"]\nanti_xray = false\n",
        &[],
    );
    assert_eq!(
        (
            c.preset,
            c.alerts,
            c.check_ops,
            c.exempt.clone(),
            c.anti_xray
        ),
        (AcPreset::Off, false, true, vec!["steve".to_owned()], false)
    );
    assert_eq!(c.notes.len(), 5, "{:?}", c.notes);
    assert!(c.notes.iter().all(|n| n.contains("deprecated")));
    assert!(!cfg("[anticheat]\nops_bypass = true\n", &[]).check_ops);
    let c = cfg("[anticheat]\nenabled = false\n", &[]);
    assert_eq!(c.preset, AcPreset::Off);
    assert!(c.notes.is_empty(), "{:?}", c.notes);
    for old in ["light", "standard", "strict"] {
        let c = cfg(&format!("[anticheat]\npreset = \"{old}\"\n"), &[]);
        assert_eq!(c.preset, AcPreset::Standard, "{old}");
    }
    let c = cfg("[anticheat]\nantixray = \"yes\"\n", &[]);
    assert!(!c.anti_xray && c.notes.len() == 1, "{:?}", c.notes);
    let c = cfg(
        "[anticheat]\nantixray = true\nantifullbright = true\nhide_underground = true\n",
        &[],
    );
    assert!(c.anti_xray && c.anti_fullbright && c.hide_underground);
    let env = [
        ("MEGU_ANTICHEAT", "off"),
        ("MEGU_ANTI_XRAY", "0"),
        ("MEGU_ANTI_FULLBRIGHT", "false"),
    ];
    let c = cfg("[anticheat]\nantixray = true\n", &env);
    assert_eq!(
        (c.preset, c.anti_xray, c.anti_fullbright),
        (AcPreset::Off, false, false)
    );
    let c = cfg(
        "[anticheat]\nenabled = false\n",
        &[("MEGU_ANTICHEAT", "strict")],
    );
    assert_eq!(c.preset, AcPreset::Standard);
    let c = cfg("", &[("MEGU_ANTICHEAT", "sideways")]);
    assert_eq!((c.preset, c.notes.len()), (AcPreset::Standard, 1));
}

#[test]
fn registry_is_off_or_on_and_never_kicks() {
    assert_eq!(AC_REGISTRY.map(|r| r.id), AcCheckId::ALL);
    for check in AcCheckId::ALL {
        assert!(ac_policy(check, AcPreset::Off).is_none(), "{check:?}");
        assert!(ac_policy(check, AcPreset::Standard).is_some(), "{check:?}");
    }
    assert_eq!(ac_action(AcCheckId::Movement), Action::Setback);
    assert_eq!(ac_action(AcCheckId::Place), Action::Cancel);
    assert_eq!(ac_action(AcCheckId::NoFall), Action::Correct);
    assert_eq!(ac_action(AcCheckId::Attack), Action::Cancel);
}

#[test]
fn attack_angle_follows_protocol_yaw_and_pitch() {
    let eye = [0.0, 1.62, 0.0];
    assert!(attack_angle_off_axis(0.0, 0.0, eye, [0.0, 1.62, 3.0]).unwrap() < 0.01);
    assert!(attack_angle_off_axis(90.0, 0.0, eye, [-3.0, 1.62, 0.0]).unwrap() < 0.01);
    assert!(attack_angle_off_axis(0.0, 0.0, eye, [0.0, 1.62, -3.0]).unwrap() > 170.0);
    assert_eq!(attack_angle_off_axis(0.0, 0.0, eye, eye), None);
}

#[test]
fn attack_solid_line_of_sight_excludes_target_cell() {
    let eye = [0.5, 1.5, 0.5];
    let target = [3.5, 1.5, 0.5];
    assert!(attack_segment_obstructed(eye, target, |x, _, _| x == 2));
    assert!(!attack_segment_obstructed(eye, target, |x, _, _| x == 3));
    assert!(!attack_segment_obstructed(eye, target, |_, _, _| false));
}

#[test]
fn attack_clicks_keep_bounded_sliding_second() {
    let now = Instant::now();
    let mut clicks = VecDeque::new();
    for _ in 0..26 {
        attack_click_window(&mut clicks, now);
    }
    assert_eq!(clicks.len(), 26);
    assert_eq!(attack_click_window(&mut clicks, now + Duration::from_secs(1)), 1);
    for _ in 0..100 {
        attack_click_window(&mut clicks, now + Duration::from_secs(2));
    }
    assert_eq!(clicks.len(), 32);
}

#[test]
fn allowance_follows_attributes_and_effects_and_never_drops_below_vanilla() {
    let base = AcAllowance::from_state(&AcMoverState::vanilla());
    assert!(base.horizontal > 0.45 && base.horizontal < 0.7, "{base:?}");
    assert!((base.down - 4.2).abs() < 0.1, "{base:?}");
    let mut s = AcMoverState::vanilla();
    s.movement_speed = 0.3;
    s.speed_level = 2;
    let fast = AcAllowance::from_state(&s);
    assert!(fast.horizontal > base.horizontal * 3.5, "{fast:?}");
    let mut s = AcMoverState::vanilla();
    s.movement_speed = 0.01;
    assert_eq!(AcAllowance::from_state(&s), base);
    let mut s = AcMoverState::vanilla();
    s.jump_level = 3;
    s.jump_strength = 0.8;
    assert!(AcAllowance::from_state(&s).up > base.up * 1.8);
    let mut s = AcMoverState::vanilla();
    s.unknown_modifiers = true;
    let lenient = AcAllowance::from_state(&s);
    assert!(lenient.horizontal >= base.horizontal * 2.0 - 1e-9);
    let mut s = AcMoverState::vanilla();
    s.gliding = true;
    assert!(AcAllowance::from_state(&s).horizontal >= 4.0);
}

#[test]
fn credit_absorbs_lag_bursts_but_not_teleports() {
    let p = MovementCheck::policy(AcPreset::Standard).unwrap();
    let a = AcAllowance::from_state(&AcMoverState::vanilla());
    let t0 = Instant::now();
    let mut m = AcMoveState::default();
    assert_eq!(m.evaluate(t0, &a, &p, [0.0; 3]), None);
    let t1 = t0 + Duration::from_secs(2);
    for _ in 0..40 {
        assert_eq!(m.evaluate(t1, &a, &p, [0.36, 0.0, 0.0]), None);
    }
    let mut t = t1;
    for _ in 0..1200 {
        t += Duration::from_millis(50);
        assert_eq!(m.evaluate(t, &a, &p, [0.36, 0.0, 0.0]), None);
    }
    t += Duration::from_millis(50);
    assert!(m.evaluate(t, &a, &p, [100.0, 0.0, 0.0]).is_some());
    let mut caught = false;
    for _ in 0..400 {
        t += Duration::from_millis(50);
        if m.evaluate(t, &a, &p, [0.9, 0.0, 0.0]).is_some() {
            caught = true;
            break;
        }
    }
    assert!(caught);
    let mut f = AcMoveState::default();
    assert!(f.evaluate(t0, &a, &p, [100.0, 0.0, 0.0]).is_some());
    assert_eq!(f.evaluate(t0, &a, &p, [5.0, 0.0, 0.0]), None);
}

#[test]
fn server_velocity_and_grace_are_spent_before_flagging() {
    let p = MovementCheck::policy(AcPreset::Standard).unwrap();
    let a = AcAllowance::from_state(&AcMoverState::vanilla());
    let t0 = Instant::now();
    let mut m = AcMoveState::default();
    m.evaluate(t0, &a, &p, [0.0; 3]);
    let t = t0 + Duration::from_millis(50);
    assert!(m.clone().evaluate(t, &a, &p, [40.0, 0.0, 0.0]).is_some());
    m.grant([24.0, 0.0, 0.0], t0);
    assert_eq!(m.evaluate(t, &a, &p, [40.0, 0.0, 0.0]), None);
    let mut g = AcMoveState::default();
    g.evaluate(t0, &a, &p, [0.0; 3]);
    g.grace_until = Some(t0 + Duration::from_secs(1));
    assert_eq!(g.evaluate(t, &a, &p, [500.0, 0.0, 0.0]), None);
}

#[test]
fn ops2_lag_compensation_returns_exact_base_when_healthy() {
    let state = LagCompensationState::default();
    for (tick, rtt) in [(0, 0), (50, 0), (55, 150), (30, 149), (1, 60)] {
        assert_eq!(state.effective_speed_allowance(0.5641, tick, rtt), 0.5641);
    }
    assert_eq!(state.effective_speed_allowance(0.0, 500, 600), 0.0);
    assert_eq!(state.effective_speed_allowance(-2.0, 500, 600), -2.0);
    assert!(state.effective_speed_allowance(f64::NAN, 500, 600).is_nan());
}

#[test]
fn ops2_lag_compensation_scales_by_missed_ticks_bounded_by_cap() {
    let state = LagCompensationState::default();
    assert_eq!(state.effective_speed_allowance(0.5, 100, 0), 1.0);
    assert_eq!(state.effective_speed_allowance(0.5, 150, 0), 1.5);
    assert_eq!(state.effective_speed_allowance(0.5, 500, 0), 1.5);
    assert_eq!(state.effective_speed_allowance(0.5, 60_000, 0), 1.5);
    assert_eq!(state.effective_speed_allowance(0.5, 0, 300), 0.5);
    assert_eq!(state.effective_speed_allowance(0.5, 0, 600), 0.5);
    assert_eq!(state.effective_speed_allowance(0.5, 0, 999_999), 0.5);
    assert_eq!(state.effective_speed_allowance(0.5, 500, 600), 1.5);
    assert!(state.effective_speed_allowance(0.5, 60, 0) > 0.5);
    assert_eq!(ac_rtt_burst_ticks(150), 0.0);
    assert!(ac_rtt_burst_ticks(250) > 0.0);
    assert_eq!(ac_rtt_burst_ticks(999_999), LAG_RTT_BURST_MAX_TICKS);
}

#[test]
fn ops2_lag_compensation_spike_window_bounds_abuse() {
    let mut state = LagCompensationState::default();
    state.note_tick(120);
    assert!(state.multiplier(120, 0) > 1.0);
    for _ in 0..MAX_CONSECUTIVE_LAG_SPIKES {
        state.note_tick(120);
    }
    assert_eq!(state.effective_speed_allowance(0.5, 120, 0), 0.5);
    assert_eq!(state.multiplier(300, 0), 1.0);
    state.note_tick(50);
    state.note_tick(120);
    assert!(state.effective_speed_allowance(0.5, 120, 0) > 0.5);
}

#[test]
fn ops2_lag_compensation_prevents_rubberband_but_catches_sustained_hacks() {
    let state = LagCompensationState::default();
    let p = MovementCheck::policy(AcPreset::Standard).unwrap();
    let base = AcAllowance::from_state(&AcMoverState::vanilla());
    let mult = state.effective_speed_allowance(1.0, 150, 0);
    assert_eq!(mult, MAX_LAG_COMP_MULTIPLIER);
    let lagged = AcAllowance {
        horizontal: base.horizontal * mult,
        up: base.up * mult,
        down: base.down * mult,
    };

    let honest = [base.horizontal * 2.6, 0.0, 0.0];
    let t0 = Instant::now();
    let mut strict = AcMoveState::default();
    strict.evaluate(t0, &base, &p, [0.0; 3]);
    let mut flagged = false;
    let mut t = t0;
    for _ in 0..60 {
        t += Duration::from_millis(50);
        if strict.evaluate(t, &base, &p, honest).is_some() {
            flagged = true;
            break;
        }
    }
    assert!(flagged);
    let mut compensated = AcMoveState::default();
    compensated.evaluate(t0, &lagged, &p, [0.0; 3]);
    let mut t = t0;
    for _ in 0..200 {
        t += Duration::from_millis(50);
        assert_eq!(compensated.evaluate(t, &lagged, &p, honest), None);
    }

    let hack = [base.horizontal * 4.0, 0.0, 0.0];
    let mut hacker = AcMoveState::default();
    hacker.evaluate(t0, &lagged, &p, [0.0; 3]);
    let mut t = t0;
    let mut caught = false;
    for _ in 0..400 {
        t += Duration::from_millis(50);
        if hacker.evaluate(t, &lagged, &p, hack).is_some() {
            caught = true;
            break;
        }
    }
    assert!(caught);
}

#[test]
fn ops_ac5_sign_strips_section_codes_for_non_op_and_allows_op() {
    let r = ac_sanitize_sign_line("§4red §lbold\u{7}bell", 0);
    assert_eq!(r.line, "red boldbell");
    assert!(r.was_sanitized);
    let r = ac_sanitize_sign_line("costs §5 gold", 1);
    assert_eq!(r.line, "costs  gold");
    assert!(r.was_sanitized);
    let r = ac_sanitize_sign_line("§4red\u{1}§l!", 2);
    assert_eq!(r.line, "§4red§l!");
    assert!(r.was_sanitized);
    let r = ac_sanitize_sign_line("plain §akill\u{7f}", 4);
    assert_eq!(r.line, "plain §akill");
    assert!(r.was_sanitized);
    let long = "x".repeat(500);
    for level in [0, 3] {
        let r = ac_sanitize_sign_line(&long, level);
        assert_eq!(r.line.chars().count(), 384);
        assert!(r.was_sanitized);
    }
    let mut edge = "y".repeat(383);
    edge.push('§');
    edge.push('4');
    edge.push('z');
    let r = ac_sanitize_sign_line(&edge, 2);
    assert_eq!(r.line.chars().count(), 383);
    assert!(!r.line.ends_with('§'));
    assert!(r.was_sanitized);
    assert_eq!(
        ac_sanitize_sign_line("hello", 0),
        AcSignLine {
            line: "hello".to_owned(),
            was_sanitized: false
        }
    );
}

#[test]
fn ops_ac5_killaura_ignores_normal_pvp_and_alerts_sustained_snap_switch() {
    let t0 = Instant::now();
    let mut ka = AcKillAuraState::default();
    for i in 0..20 {
        let now = t0 + Duration::from_millis(500 * i);
        assert_eq!(
            ka.record_attack(now, 10.0 + i as f32 * 0.5, (4, 8, 12), Some(5.0)),
            None
        );
    }
    for _ in 0..8 {
        assert_eq!(
            ka.record_attack(t0 + Duration::from_secs(20), 10.0, (4, 8, 12), None),
            None
        );
    }
    let mut odd = AcKillAuraState::default();
    assert_eq!(odd.record_attack(t0, 0.0, (1, 1, 1), None), None);
    assert_eq!(
        odd.record_attack(t0 + Duration::from_millis(100), 200.0, (9, 9, 9), Some(80.0)),
        None
    );
    let mut aura = AcKillAuraState::default();
    let mut alerts = Vec::new();
    for i in 0..12 {
        let now = t0 + Duration::from_millis(80 * i);
        let (yaw, target) = if i % 2 == 0 {
            (0.0, (1, 1, 1))
        } else {
            (200.0, (9, 9, 9))
        };
        if let Some(alert) = aura.record_attack(now, yaw, target, Some(80.0)) {
            alerts.push((i, alert));
        }
    }
    assert_eq!(alerts.len(), 1);
    assert!(alerts[0].1.contains("kill-aura"));
    assert!(alerts[0].0 >= 2);
    let mut spam = AcKillAuraState::default();
    let mut count = 0;
    for i in 0..40 {
        let now = t0 + Duration::from_millis(80 * i);
        let (yaw, target) = if i % 2 == 0 {
            (0.0, (1, 1, 1))
        } else {
            (200.0, (9, 9, 9))
        };
        if spam.record_attack(now, yaw, target, Some(80.0)).is_some() {
            count += 1;
        }
    }
    assert!(count <= 2);
}

#[test]
fn w7_solid_block_collision_exempts_from_cells_and_flags_new_walls() {
    let full_cube = [([0.0, 0.0, 0.0], [1.0, 1.0, 1.0])];
    let wall_at_x2 = |bx: i32, by: i32, _bz: i32| {
        if bx == 2 && (by == 64 || by == 65) {
            full_cube.as_slice().iter().copied()
        } else {
            [].as_slice().iter().copied()
        }
    };
    assert!(!ac_aabb_collides_new_solid(
        (1.4, 64.0, 0.5),
        (1.7, 64.0, 0.5),
        1.8,
        wall_at_x2
    ));
    assert!(ac_aabb_collides_new_solid(
        (1.5, 64.0, 0.5),
        (1.9, 64.0, 0.5),
        1.8,
        wall_at_x2
    ));
    assert!(!ac_aabb_collides_new_solid(
        (1.85, 64.0, 0.5),
        (1.95, 64.0, 0.5),
        1.8,
        wall_at_x2
    ));
}

#[test]
fn w7_world_border_allows_margin_and_strictly_inward_recovery() {
    let bounds = (-100.0, -100.0, 100.0, 100.0);
    assert!(!ac_world_border_violation((99.5, 64.0, 0.0), (100.4, 64.0, 0.0), bounds));
    assert!(ac_world_border_violation((99.5, 64.0, 0.0), (101.0, 64.0, 0.0), bounds));
    assert!(!ac_world_border_violation((105.0, 64.0, 0.0), (104.5, 64.0, 0.0), bounds));
    assert!(ac_world_border_violation((105.0, 64.0, 0.0), (105.5, 64.0, 0.0), bounds));
    assert!(ac_world_border_violation((105.0, 64.0, 0.0), (105.0, 64.0, 1.0), bounds));
}

#[test]
fn w7_riptide_and_soul_speed_gated_on_environment() {
    assert!(!ac_riptide_active(true, false, false));
    assert!(ac_riptide_active(true, true, false));
    assert!(ac_riptide_active(true, false, true));
    assert!(!ac_riptide_active(false, true, true));
    assert_eq!(ac_soul_speed_effective(3, false), 0);
    assert_eq!(ac_soul_speed_effective(3, true), 3);
}

#[test]
fn ac_entity_interaction_reach_honors_creative_and_attribute_bonuses() {
    assert_eq!(ac_entity_interaction_reach_for(false, 3.0), 4.0);
    assert_eq!(ac_entity_interaction_reach_for(false, 5.5), 6.5);
    assert_eq!(ac_entity_interaction_reach_for(true, 3.0), 6.0);
    assert_eq!(ac_entity_interaction_reach_for(true, 8.0), 9.0);
    assert_eq!(ac_entity_interaction_reach_for(false, f64::NAN), 4.0);
    assert_eq!(ac_entity_interaction_reach_for(false, 0.0), 4.0);
}

#[test]
fn vanilla_sprint_jump_and_blue_ice_prediction_never_triggers_rubberband() {
    let policy = MovementCheck::policy(AcPreset::Standard).expect("standard policy");
    let cases = [
        ("normal_sprint_jump", 0.6_f64, 0, false, false),
        ("headhitter_2high", 0.6_f64, 0, false, true),
        ("speed2_sprint_jump", 0.6_f64, 2, false, false),
        ("blue_ice_sprint_jump", 0.989_f64, 0, true, false),
        ("blue_ice_headhitter", 0.989_f64, 0, true, true),
    ];
    for (label, friction, speed_level, slippery, ceiling_2high) in cases {
        let mut mover = AcMoverState::vanilla();
        mover.speed_level = speed_level;
        mover.slippery = slippery;
        let allowance = AcAllowance::from_state(&mover);
        let mut state = AcMoveState::default();
        let mut now = Instant::now();
        let attr_speed = 0.1 * 1.3 * (1.0 + 0.2 * f64::from(speed_level));
        let (mut vx, mut vy, mut y) = (0.0_f64, 0.0_f64, 0.0_f64);
        let (mut on_ground, mut no_jump_delay) = (true, 0_u32);
        for tick in 0..200 {
            if no_jump_delay > 0 {
                no_jump_delay -= 1;
            }
            let started_on_ground = on_ground;
            if on_ground && no_jump_delay == 0 {
                vy = 0.42;
                vx += 0.2;
                no_jump_delay = 10;
            }
            if started_on_ground {
                vx += 0.98 * attr_speed * (0.21600002 / friction.powi(3));
            } else {
                vx += 0.98 * 0.025999999;
            }
            let dy_up = vy.max(0.0);
            let dy_down = (-vy).max(0.0);
            now += Duration::from_millis(50);
            let excess = state.evaluate(now, &allowance, &policy, [vx.abs(), dy_up, dy_down]);
            assert!(
                excess.is_none(),
                "{label} triggered false setback at tick {tick}: excess={excess:?}, vx={vx:.4}, rate={:.4}",
                allowance.horizontal * policy.slack
            );
            if ceiling_2high && vy > 0.0 {
                y = (y + vy).min(0.2);
                if y >= 0.2 {
                    vy = 0.0;
                }
            } else {
                y += vy;
            }
            if y <= 0.0 {
                y = 0.0;
                vy = 0.0;
                on_ground = true;
            } else {
                on_ground = false;
            }
            vx *= if started_on_ground { friction * 0.91 } else { 0.91 };
            if !on_ground {
                vy = (vy - 0.08) * 0.98;
            }
        }
    }
}
