// SPDX-License-Identifier: LGPL-3.0-or-later
//! Arithmetic, conversions, switch dispatch, and the widened opcode profile gates.

use super::*;

#[test]
fn mod_host_rules_match_their_signatures() {
    assert!(
        MOD_HOST_ALLOWLIST.len() >= 40,
        "the multi-subsystem allowlist must cover the whole surface"
    );
    for row in MOD_HOST_ALLOWLIST {
        let sig = row.kind.signature();
        for descriptor in row.descriptors {
            assert!(
                sig.matches_descriptor(descriptor),
                "{:?} declares {descriptor} but its signature is {:?}->{:?}",
                row.kind,
                sig.params,
                sig.result
            );
        }
        assert!(
            !row.classes.is_empty() && !row.names.is_empty(),
            "{:?} has an empty class/name set",
            row.kind
        );
    }
    // Every declared kind must be reachable through at least one row.
    let mut kinds: Vec<ModHostCall> = MOD_HOST_ALLOWLIST.iter().map(|r| r.kind).collect();
    kinds.sort_by_key(|kind| kind.as_str());
    kinds.dedup();
    assert_eq!(kinds.len(), MOD_HOST_ALLOWLIST.len());
}

/// Import names are derived, deterministic, and unique.
#[test]
fn host_import_names_are_derived_snake_case() {
    assert_eq!(ModHostCall::EntityGetPosX.import_name(), "host_entity_get_pos_x");
    assert_eq!(
        ModHostCall::ItemStackIsTag.import_name(),
        "host_item_stack_is_tag"
    );
    assert_eq!(ModHostCall::MathClampDouble.import_name(), "host_math_clamp_double");
    assert_eq!(HostCallKind::EventGetDamage.import_name(), "host_event_get_damage");
    let mut names: Vec<String> = MOD_HOST_ALLOWLIST
        .iter()
        .map(|row| row.kind.import_name())
        .collect();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), MOD_HOST_ALLOWLIST.len());
}

#[test]
fn method_descriptors_parse_and_reject_garbage() {
    let parsed = parse_method_descriptor("(IJ)[Ljava/lang/String;").expect("parses");
    assert_eq!(
        parsed.params,
        vec![WideType::Int, WideType::Long]
    );
    assert_eq!(parsed.result, Some(WideType::Ref));
    let parsed = parse_method_descriptor("(Ljava/lang/String;D)V").expect("parses");
    assert_eq!(parsed.params, vec![WideType::Str, WideType::Double]);
    assert_eq!(parsed.result, None);
    for bad in ["", "I", "()", "(V)V", "(I", "(I)VV", "(I)Q"] {
        assert!(parse_method_descriptor(bad).is_none(), "{bad:?}");
    }
}

// -------------------------------------------------------------------
// long / double
// -------------------------------------------------------------------

#[test]
fn long_arithmetic_uses_dual_slot_values() {
    let mut a = ClassAssembler::new("com/example/LongMath");
    let seven = a.cp.long(7);
    // ldc2_w 7L; lconst_1; ladd; lreturn -> 8
    let body = code(&[&ldc2(seven), &bc(LCONST_1), &bc(LADD), &bc(LRETURN)]);
    let bytes = a.finish(&[MethodSpec::static_method("calc", "()J", 4, 0, body)]);
    let mut host = WideHost::default();
    let result = wide_run(&bytes, "calc", "()J", &[], &mut host);
    assert_eq!(result.return_value, Some(WideValue::Long(8)));

    // The same method must NOT run on the narrow executor, which would
    // otherwise invent a category-1 meaning for a category-2 value.
    let class = parse(&bytes);
    let method = verify_wide_method(&class, "calc", "()J").unwrap();
    assert!(method.needs_widened_executor());
    let mut host = WideHost::default();
    let error = execute_verified_method(&method, &[], &mut host, DEFAULT_FUEL)
        .expect_err("wide instructions must not narrow");
    assert!(matches!(error, VmError::TypeMismatch(_)), "{error:?}");
}

#[test]
fn long_divide_wraps_on_min_div_minus_one() {
    let mut a = ClassAssembler::new("com/example/LongDiv");
    let min = a.cp.long(i64::MIN);
    let body = code(&[&ldc2(min), &bc(LCONST_1), &bc(0x75), &bc(0x6D), &bc(LRETURN)]);
    // ldc2_w MIN; lconst_1; lneg; ldiv; lreturn -> MIN / -1 == MIN
    let bytes = a.finish(&[MethodSpec::static_method("calc", "()J", 6, 0, body)]);
    let mut host = WideHost::default();
    let result = wide_run(&bytes, "calc", "()J", &[], &mut host);
    assert_eq!(result.return_value, Some(WideValue::Long(i64::MIN)));

    // Zero divisor is a clean error, never a panic.
    let a = ClassAssembler::new("com/example/LongDivZero");
    let body = code(&[&bc(LCONST_1), &bc(0x09), &bc(0x6D), &bc(LRETURN)]);
    let bytes = a.finish(&[MethodSpec::static_method("calc", "()J", 4, 0, body)]);
    let class = parse(&bytes);
    let method = verify_wide_method(&class, "calc", "()J").unwrap();
    let mut host = WideHost::default();
    assert_eq!(
        execute_verified_wide_method(&method, &[], &mut host, DEFAULT_FUEL)
            .expect_err("long divide by zero"),
        VmError::ArithmeticDivByZero
    );
}

#[test]
fn long_shifts_mask_the_distance_to_six_bits() {
    // (JI)J: lload_0; iload_2; lushr; lreturn
    let body = code(&[&bc(LLOAD_0), &bc(ILOAD_2), &bc(LUSHR), &bc(LRETURN)]);
    let a = ClassAssembler::new("com/example/LongShift");
    let bytes = a.finish(&[MethodSpec::static_method("calc", "(JI)J", 4, 3, body)]);
    let mut host = WideHost::default();
    // -1 >>> 63 == 1, and 64 is masked to 0 like the JVM.
    let result = wide_run(
        &bytes,
        "calc",
        "(JI)J",
        &[WideValue::Long(-1), WideValue::Int(63)],
        &mut host,
    );
    assert_eq!(result.return_value, Some(WideValue::Long(1)));
    let result = wide_run(
        &bytes,
        "calc",
        "(JI)J",
        &[WideValue::Long(-1), WideValue::Int(64)],
        &mut host,
    );
    assert_eq!(result.return_value, Some(WideValue::Long(-1)));

    // lshl keeps sign-preserving wrap.
    let body = code(&[&bc(LLOAD_0), &bc(ILOAD_2), &bc(LSHL), &bc(LRETURN)]);
    let a = ClassAssembler::new("com/example/LongShl");
    let bytes = a.finish(&[MethodSpec::static_method("calc", "(JI)J", 4, 3, body)]);
    let result = wide_run(
        &bytes,
        "calc",
        "(JI)J",
        &[WideValue::Long(1), WideValue::Int(62)],
        &mut host,
    );
    assert_eq!(
        result.return_value,
        Some(WideValue::Long(1i64 << 62))
    );
}

#[test]
fn double_arithmetic_and_nan_comparison_polarity() {
    let mut a = ClassAssembler::new("com/example/DoubleMath");
    let quarter = a.cp.double(0.25);
    let body = code(&[&ldc2(quarter), &bc(DCONST_1), &bc(DADD), &bc(DRETURN)]);
    let bytes = a.finish(&[MethodSpec::static_method("calc", "()D", 4, 0, body)]);
    let mut host = WideHost::default();
    let result = wide_run(&bytes, "calc", "()D", &[], &mut host);
    assert_eq!(result.return_value, Some(WideValue::Double(1.25)));

    // dcmpl(NaN, NaN) == -1; dcmpg(NaN, NaN) == 1 (JVMS NaN polarity).
    let mut a = ClassAssembler::new("com/example/DoubleCmp");
    let nan = a.cp.double(f64::NAN);
    let g = code(&[&ldc2(nan), &ldc2(nan), &bc(DCMPG), &bc(IRETURN)]);
    let l = code(&[&ldc2(nan), &ldc2(nan), &bc(DCMPL), &bc(IRETURN)]);
    let bytes = a.finish(&[
        MethodSpec::static_method("g", "()I", 4, 0, g),
        MethodSpec::static_method("l", "()I", 4, 0, l),
    ]);
    assert_eq!(
        wide_run(&bytes, "g", "()I", &[], &mut host).return_value,
        Some(WideValue::Int(1))
    );
    assert_eq!(
        wide_run(&bytes, "l", "()I", &[], &mut host).return_value,
        Some(WideValue::Int(-1))
    );
    // fcmpg on NaN pushes 1.
    let mut a = ClassAssembler::new("com/example/FloatCmp");
    let fnan = a.cp.float(f32::NAN);
    let g = code(&[&[0x12, fnan as u8], &[0x12, fnan as u8], &bc(FCMPG), &bc(IRETURN)]);
    let bytes = a.finish(&[MethodSpec::static_method("g", "()I", 4, 0, g)]);
    assert_eq!(
        wide_run(&bytes, "g", "()I", &[], &mut host).return_value,
        Some(WideValue::Int(1))
    );
}

#[test]
fn conversions_match_jvms_saturation_and_truncation() {
    let mut a = ClassAssembler::new("com/example/Convert");
    let big = a.cp.float(1e20);
    let neg = a.cp.float(-1e20);
    let nan = a.cp.float(f32::NAN);
    let wide = a.cp.double(1e300);
    // (I)I: iconst_1; i2l; l2i; ireturn -> 1
    let round_trip = code(&[&bc(ICONST_1), &bc(I2L), &bc(L2I), &bc(IRETURN)]);
    // ()I: ldc 1e20f; f2i; ireturn -> i32::MAX
    let saturate = code(&[&[0x12, big as u8], &bc(F2I), &bc(IRETURN)]);
    // ()I: ldc -1e20f; f2i; ireturn -> i32::MIN
    let saturate_neg = code(&[&[0x12, neg as u8], &bc(F2I), &bc(IRETURN)]);
    // ()I: ldc NaNf; f2i; ireturn -> 0
    let nan_to_zero = code(&[&[0x12, nan as u8], &bc(F2I), &bc(IRETURN)]);
    // ()I: ldc2_w 1e300; d2i; ireturn -> i32::MAX
    let double_saturate = code(&[&ldc2(wide), &bc(D2I), &bc(IRETURN)]);
    // ()F: iconst_1; i2f; freturn -> 1.0
    let int_to_float = code(&[&bc(ICONST_1), &bc(I2F), &bc(0xAE)]);
    let bytes = a.finish(&[
        MethodSpec::static_method("round_trip", "(I)I", 4, 1, round_trip),
        MethodSpec::static_method("saturate", "()I", 2, 0, saturate),
        MethodSpec::static_method("saturate_neg", "()I", 2, 0, saturate_neg),
        MethodSpec::static_method("nan_to_zero", "()I", 2, 0, nan_to_zero),
        MethodSpec::static_method("double_saturate", "()I", 4, 0, double_saturate),
        MethodSpec::static_method("int_to_float", "()F", 2, 0, int_to_float),
    ]);
    let mut host = WideHost::default();
    assert_eq!(
        wide_run(&bytes, "round_trip", "(I)I", &[WideValue::Int(1)], &mut host)
            .return_value,
        Some(WideValue::Int(1))
    );
    assert_eq!(
        wide_run(&bytes, "saturate", "()I", &[], &mut host).return_value,
        Some(WideValue::Int(i32::MAX))
    );
    assert_eq!(
        wide_run(&bytes, "saturate_neg", "()I", &[], &mut host).return_value,
        Some(WideValue::Int(i32::MIN))
    );
    assert_eq!(
        wide_run(&bytes, "nan_to_zero", "()I", &[], &mut host).return_value,
        Some(WideValue::Int(0))
    );
    assert_eq!(
        wide_run(&bytes, "double_saturate", "()I", &[], &mut host).return_value,
        Some(WideValue::Int(i32::MAX))
    );
    assert_eq!(
        wide_run(&bytes, "int_to_float", "()F", &[], &mut host).return_value,
        Some(WideValue::Float(1.0))
    );
}

#[test]
fn lcmp_and_long_locals_round_trip_across_two_slots() {
    // (JJ)I: lload_0; lload_2; lcmp; ireturn
    let body = code(&[&bc(LLOAD_0), &bc(LLOAD_2), &bc(LCMP), &bc(IRETURN)]);
    let a = ClassAssembler::new("com/example/LongCmp");
    let bytes = a.finish(&[MethodSpec::static_method("cmp", "(JJ)I", 4, 4, body)]);
    let mut host = WideHost::default();
    for (left, right, want) in [(3i64, 7i64, -1), (7, 7, 0), (9, 7, 1), (i64::MIN, i64::MAX, -1)] {
        let result = wide_run(
            &bytes,
            "cmp",
            "(JJ)I",
            &[WideValue::Long(left), WideValue::Long(right)],
            &mut host,
        );
        assert_eq!(result.return_value, Some(WideValue::Int(want)), "{left} vs {right}");
    }

    // Dual-slot local store: (J)J: lload_0; lconst_1; ladd; lstore_2;
    // lload_2; lreturn
    let body = code(&[
        &bc(LLOAD_0),
        &bc(LCONST_1),
        &bc(LADD),
        &bc(LSTORE_2),
        &bc(LLOAD_2),
        &bc(LRETURN),
    ]);
    let a = ClassAssembler::new("com/example/LongLocal");
    let bytes = a.finish(&[MethodSpec::static_method("calc", "(J)J", 4, 4, body.clone())]);
    let result = wide_run(&bytes, "calc", "(J)J", &[WideValue::Long(41)], &mut host);
    assert_eq!(result.return_value, Some(WideValue::Long(42)));

    // A `long` store whose second slot is outside max_locals fails the
    // verifier instead of writing past the frame.
    let a = ClassAssembler::new("com/example/LongLocal");
    let bytes = a.finish(&[MethodSpec::static_method("calc", "(J)J", 4, 3, body)]);
    let class = parse(&bytes);
    assert_eq!(
        verify_wide_method(&class, "calc", "(J)J").expect_err("wide slot bound"),
        VmError::LocalIndexOutOfBounds { index: 2 }
    );
}

#[test]
fn tableswitch_dispatches_with_alignment_padding() {
    for extra_nops in [0usize, 1, 2, 3] {
        let bytes = table_switch_class(extra_nops);
        let mut host = WideHost::default();
        for (key, want) in [(0, 10), (1, 11), (2, 12), (3, 0), (-5, 0)] {
            let result = wide_run(
                &bytes,
                "pick",
                "(I)I",
                &[WideValue::Int(key)],
                &mut host,
            );
            assert_eq!(
                result.return_value,
                Some(WideValue::Int(want)),
                "nops {extra_nops}, key {key}"
            );
        }
    }
}

#[test]
fn lookupswitch_dispatches_and_rejects_unsorted_keys() {
    let bytes = lookup_switch_class(&[1, 2, 3]);
    let mut host = WideHost::default();
    for (key, want) in [(1, 10), (2, 11), (3, 12), (4, 0), (0, 0)] {
        let result = wide_run(&bytes, "pick", "(I)I", &[WideValue::Int(key)], &mut host);
        assert_eq!(result.return_value, Some(WideValue::Int(want)), "key {key}");
    }

    // Unsorted `match` keys are malformed bytecode (JVMS §6.5).
    let bytes = lookup_switch_class(&[2, 1, 3]);
    let class = parse(&bytes);
    let error = verify_wide_method(&class, "pick", "(I)I").expect_err("unsorted keys");
    assert!(matches!(error, VmError::MalformedSwitch { .. }), "{error:?}");
}

// -------------------------------------------------------------------
// mod-owned fields
// -------------------------------------------------------------------

#[test]
fn ifnull_and_if_acmp_branch_on_reference_handles() {
    // isNull(Ljava/lang/Object;)I: aload_0; ifnonnull L; iconst_1; ireturn;
    // L: iconst_0; ireturn
    let body = code(&[
        &bc(ALOAD_0),
        &branch(0xC7, 5), // ifnonnull -> offset 8
        &bc(ICONST_1),
        &bc(IRETURN),
        &bc(ICONST_0),
        &bc(IRETURN),
    ]);
    let a = ClassAssembler::new("com/example/NullCheck");
    let bytes = a.finish(&[MethodSpec::static_method("isNull", "(Ljava/lang/Object;)I", 2, 1, body)]);
    let mut host = WideHost::default();
    assert_eq!(
        wide_run(&bytes, "isNull", "(Ljava/lang/Object;)I", &[WideValue::Ref(0)], &mut host)
            .return_value,
        Some(WideValue::Int(1))
    );
    assert_eq!(
        wide_run(&bytes, "isNull", "(Ljava/lang/Object;)I", &[WideValue::Ref(9)], &mut host)
            .return_value,
        Some(WideValue::Int(0))
    );

    // acmp(Ljava/lang/Object;Ljava/lang/Object;)I:
    //   aload_0; aload_1; if_acmpne L; iconst_1; ireturn; L: iconst_0; ireturn
    let body = code(&[
        &bc(ALOAD_0),
        &bc(0x2B), // aload_1
        &branch(0xA6, 5),
        &bc(ICONST_1),
        &bc(IRETURN),
        &bc(ICONST_0),
        &bc(IRETURN),
    ]);
    let a = ClassAssembler::new("com/example/RefEq");
    let bytes = a.finish(&[MethodSpec::static_method(
        "same",
        "(Ljava/lang/Object;Ljava/lang/Object;)I",
        2,
        2,
        body,
    )]);
    let args = [WideValue::Ref(4), WideValue::Ref(4)];
    assert_eq!(
        wide_run(&bytes, "same", "(Ljava/lang/Object;Ljava/lang/Object;)I", &args, &mut host)
            .return_value,
        Some(WideValue::Int(1))
    );
    let args = [WideValue::Ref(4), WideValue::Ref(5)];
    assert_eq!(
        wide_run(&bytes, "same", "(Ljava/lang/Object;Ljava/lang/Object;)I", &args, &mut host)
            .return_value,
        Some(WideValue::Int(0))
    );
}

#[test]
fn areturn_returns_reference_handles() {
    let body = code(&[&bc(ALOAD_0), &bc(0xB0)]);
    let a = ClassAssembler::new("com/example/Identity");
    let bytes = a.finish(&[MethodSpec::static_method(
        "same",
        "(Ljava/lang/Object;)Ljava/lang/Object;",
        1,
        1,
        body,
    )]);
    let class = parse(&bytes);
    let method = verify_wide_method(&class, "same", "(Ljava/lang/Object;)Ljava/lang/Object;")
        .unwrap();
    let mut host = WideHost::default();
    let result = execute_verified_wide_method(
        &method,
        &[WideValue::Ref(11)],
        &mut host,
        DEFAULT_FUEL,
    )
    .unwrap();
    assert_eq!(result.return_value, Some(WideValue::Ref(11)));
}

// -------------------------------------------------------------------
// The historical narrow profile is unchanged
// -------------------------------------------------------------------

#[test]
fn narrow_profile_still_rejects_every_widened_opcode() {
    for (opcode, label) in [
        (0x01u8, "aconst_null"),
        (0x09, "lconst_0"),
        (0x0E, "dconst_0"),
        (0x14, "ldc2_w"),
        (0x58, "pop2"),
        (0x5C, "dup2"),
        (0x61, "ladd"),
        (0x63, "dadd"),
        (0xA5, "if_acmpeq"),
        (0xC6, "ifnull"),
        (0xAA, "tableswitch"),
        (0xAB, "lookupswitch"),
        (0xAD, "lreturn"),
        (0xAF, "dreturn"),
        (0xB0, "areturn"),
        (0xB4, "getfield"),
        (0xB2, "getstatic"),
    ] {
        let a = ClassAssembler::new("com/example/Narrow");
        let bytes = a.finish(&[MethodSpec::static_method("run", "()V", 8, 1, vec![opcode])]);
        let class = parse(&bytes);
        let error = verify_subset_method(&class, "run", "()V").expect_err(label);
        assert!(
            matches!(error, VmError::DisallowedOpcode { opcode: op, .. } if op == opcode),
            "{label}: {error:?}"
        );
    }
}

// -------------------------------------------------------------------
// WASM lowering
// -------------------------------------------------------------------
