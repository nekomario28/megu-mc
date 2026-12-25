// SPDX-License-Identifier: LGPL-3.0-or-later
//! `new`/`invokespecial` arena objects, `checkcast`/`instanceof`, and `invokedynamic`.

use super::*;

#[test]
fn object_init_verifies_and_executes_as_noop_while_rejecting_null_and_new_object() {
    let mut a = ClassAssembler::new("com/example/CtorMod");
    let obj_init = a.cp.method_ref("java/lang/Object", "<init>", "()V");
    let bytes = a.finish(&[MethodSpec::new(
        "<init>",
        "()V",
        2,
        1,
        code(&[&bc(ALOAD_0), &invoke(0xB7, obj_init), &bc(RETURN)]),
    )]);
    let class = parse(&bytes);
    let verified = verify_wide_method(&class, "<init>", "()V").expect("Object.<init> verifies");
    let mut host = TypedHost {
        classes: BTreeMap::new(),
    };
    assert_eq!(
        execute_verified_wide_method(&verified, &[WideValue::Ref(1)], &mut host, DEFAULT_FUEL)
            .expect("non-null this")
            .return_value,
        None
    );
    let null_err =
        execute_verified_wide_method(&verified, &[WideValue::Ref(0)], &mut host, DEFAULT_FUEL)
            .expect_err("null receiver must fail closed");
    assert!(matches!(null_err, VmError::TypeMismatch(_)), "got {null_err:?}");

    // `new java/lang/Object()` initializes a pure sentinel token cleanly, whereas
    // allocating an unbacked foreign class must stay rejected fail-closed.
    let mut sentinel = ClassAssembler::new("com/example/SentinelOk");
    let obj_cls = sentinel.cp.class("java/lang/Object");
    let obj_init = sentinel.cp.method_ref("java/lang/Object", "<init>", "()V");
    let sentinel_bytes = sentinel.finish(&[MethodSpec::static_method(
        "alloc",
        "()Ljava/lang/Object;",
        2,
        0,
        code(&[
            &[0xBB],
            &obj_cls.to_be_bytes(),
            &bc(0x59), // dup
            &invoke(0xB7, obj_init),
            &bc(0xB0), // areturn
        ]),
    )]);
    let sentinel_class = parse(&sentinel_bytes);
    let sentinel_vm = verify_wide_method(&sentinel_class, "alloc", "()Ljava/lang/Object;")
        .expect("new java/lang/Object() sentinel must verify");
    let sentinel_res = execute_verified_wide_method(&sentinel_vm, &[], &mut host, DEFAULT_FUEL)
        .expect("new java/lang/Object() sentinel must execute cleanly");
    assert!(matches!(sentinel_res.return_value, Some(WideValue::Ref(h)) if is_arena_handle(h)));

    let mut bad = ClassAssembler::new("com/example/NewForeignBad");
    let foreign_cls = bad.cp.class("com/example/UnbackedForeign");
    let foreign_init = bad
        .cp
        .method_ref("com/example/UnbackedForeign", "<init>", "()V");
    let bad_bytes = bad.finish(&[MethodSpec::static_method(
        "alloc",
        "()V",
        2,
        0,
        code(&[
            &[0xBB],
            &foreign_cls.to_be_bytes(),
            &bc(0x59), // dup
            &invoke(0xB7, foreign_init),
            &bc(0x57), // pop
            &bc(RETURN),
        ]),
    )]);
    let bad_class = parse(&bad_bytes);
    let err = verify_wide_method(&bad_class, "alloc", "()V")
        .expect_err("new com/example/UnbackedForeign must stay rejected");
    assert!(matches!(err, VmError::UnsupportedAllocation { .. }), "got {err:?}");
}

#[test]
fn checkcast_and_instanceof_use_data_driven_hierarchy_and_fail_closed() {
    let mut a = ClassAssembler::new("com/example/TypeChecks");
    let block_event = a.cp.class("net/neoforged/neoforge/event/level/BlockEvent");
    let block_pos = a.cp.class("net/minecraft/core/BlockPos");
    let bytes = a.finish(&[
        MethodSpec::static_method(
            "isBlockEvent",
            "(Ljava/lang/Object;)I",
            2,
            1,
            code(&[&bc(ALOAD_0), &[0xC1], &block_event.to_be_bytes(), &bc(IRETURN)]),
        ),
        MethodSpec::static_method(
            "castBlockEvent",
            "(Ljava/lang/Object;)Ljava/lang/Object;",
            2,
            1,
            code(&[&bc(ALOAD_0), &[0xC0], &block_event.to_be_bytes(), &bc(0xB0)]),
        ),
        MethodSpec::static_method(
            "castBlockPos",
            "(Ljava/lang/Object;)Ljava/lang/Object;",
            2,
            1,
            code(&[&bc(ALOAD_0), &[0xC0], &block_pos.to_be_bytes(), &bc(0xB0)]),
        ),
    ]);
    let class = parse(&bytes);
    let is_be = verify_wide_method(&class, "isBlockEvent", "(Ljava/lang/Object;)I").expect("verify");
    let cast_be =
        verify_wide_method(&class, "castBlockEvent", "(Ljava/lang/Object;)Ljava/lang/Object;")
            .expect("verify");
    let cast_pos =
        verify_wide_method(&class, "castBlockPos", "(Ljava/lang/Object;)Ljava/lang/Object;")
            .expect("verify");

    let mut host = TypedHost {
        classes: BTreeMap::from([(
            7,
            "net/neoforged/neoforge/event/level/BlockEvent$FarmlandTrampleEvent".to_string(),
        )]),
    };
    assert_eq!(
        execute_verified_wide_method(&is_be, &[WideValue::Ref(7)], &mut host, DEFAULT_FUEL)
            .expect("instanceof")
            .return_value,
        Some(WideValue::Int(1))
    );
    assert_eq!(
        execute_verified_wide_method(&is_be, &[WideValue::Ref(0)], &mut host, DEFAULT_FUEL)
            .expect("null instanceof")
            .return_value,
        Some(WideValue::Int(0))
    );
    assert_eq!(
        execute_verified_wide_method(&cast_be, &[WideValue::Ref(7)], &mut host, DEFAULT_FUEL)
            .expect("valid checkcast")
            .return_value,
        Some(WideValue::Ref(7))
    );
    assert_eq!(
        execute_verified_wide_method(&cast_pos, &[WideValue::Ref(0)], &mut host, DEFAULT_FUEL)
            .expect("null checkcast")
            .return_value,
        Some(WideValue::Ref(0))
    );
    let bad_cast =
        execute_verified_wide_method(&cast_pos, &[WideValue::Ref(7)], &mut host, DEFAULT_FUEL)
            .expect_err("wrong type checkcast must fail closed");
    assert!(matches!(bad_cast, VmError::ClassCastFailed { .. }), "got {bad_cast:?}");
    // Untyped handle (99) fails closed on checkcast to non-Object class
    let untyped_err =
        execute_verified_wide_method(&cast_be, &[WideValue::Ref(99)], &mut host, DEFAULT_FUEL)
            .expect_err("untyped host handle must fail closed");
    assert!(matches!(untyped_err, VmError::ClassCastFailed { .. }), "got {untyped_err:?}");

    // Forbidden class checkcast is rejected at verification time
    let mut forb = ClassAssembler::new("com/example/ForbiddenCast");
    let runtime_cls = forb.cp.class("java/lang/Runtime");
    let forb_bytes = forb.finish(&[MethodSpec::static_method(
        "badCast",
        "(Ljava/lang/Object;)Ljava/lang/Object;",
        2,
        1,
        code(&[&bc(ALOAD_0), &[0xC0], &runtime_cls.to_be_bytes(), &bc(0xB0)]),
    )]);
    let forb_class = parse(&forb_bytes);
    let err = verify_wide_method(&forb_class, "badCast", "(Ljava/lang/Object;)Ljava/lang/Object;")
        .expect_err("forbidden class cast must be rejected");
    assert!(matches!(err, VmError::ForbiddenHostClass { .. }), "got {err:?}");
}

#[test]
fn invokedynamic_string_concat_and_unknown_bootstrap_fail_closed() {
    let concat_bytes = build_indy_class(
        "com/example/ConcatMod",
        "java/lang/invoke/StringConcatFactory",
        "makeConcatWithConstants",
        "(Ljava/lang/invoke/MethodHandles$Lookup;Ljava/lang/String;Ljava/lang/invoke/MethodType;Ljava/lang/String;[Ljava/lang/Object;)Ljava/lang/invoke/CallSite;",
        &[("hp=\u{0001}!", 8)],
        "makeConcatWithConstants",
        "(I)Ljava/lang/String;",
        "(I)Ljava/lang/String;",
        &[ILOAD_0, 0xBA, 0xFF, 0xFE, 0x00, 0x00, 0xB0],
        None,
    );
    let class = parse(&concat_bytes);
    let verified =
        verify_wide_method(&class, "run", "(I)Ljava/lang/String;").expect("concat verifies");
    let mut host = TypedHost {
        classes: BTreeMap::new(),
    };
    let out = execute_verified_wide_method(&verified, &[WideValue::Int(42)], &mut host, DEFAULT_FUEL)
        .expect("concat executes");
    assert_eq!(out.return_value, Some(WideValue::Str("hp=42!".to_string())));

    // Unknown bootstrap fails closed at verify time.
    let bad_bytes = build_indy_class(
        "com/example/EvilIndy",
        "com/evil/DynamicLoader",
        "bootstrap",
        "(Ljava/lang/invoke/MethodHandles$Lookup;Ljava/lang/String;Ljava/lang/invoke/MethodType;)Ljava/lang/invoke/CallSite;",
        &[],
        "runEvil",
        "(I)Ljava/lang/String;",
        "(I)Ljava/lang/String;",
        &[ILOAD_0, 0xBA, 0xFF, 0xFE, 0x00, 0x00, 0xB0],
        None,
    );
    let bad_class = parse(&bad_bytes);
    let err = verify_wide_method(&bad_class, "run", "(I)Ljava/lang/String;")
        .expect_err("unknown indy bootstrap must fail closed");
    assert!(matches!(err, VmError::UnsupportedInvokeDynamic { .. }), "got {err:?}");
}
