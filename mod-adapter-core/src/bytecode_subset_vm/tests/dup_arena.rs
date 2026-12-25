// SPDX-License-Identifier: LGPL-3.0-or-later
//! Operand-stack shuffles and hook-local arena allocation limits.

use super::*;

#[test]
fn dup_x1_and_the_form_dependent_shuffles_execute_exactly() {
    // `(II)I` → `iload_0; iload_1; dup_x1; iadd; iadd` == a + 2b.
    let a = ClassAssembler::new("com/example/DupX1");
    let bytes = a.finish(&[MethodSpec::static_method(
        "shuffle",
        "(II)I",
        3,
        2,
        code(&[&bc(ILOAD_0), &bc(ILOAD_1), &bc(0x5A), &bc(IADD), &bc(IADD), &bc(IRETURN)]),
    )]);
    let class = parse(&bytes);
    let method = verify_wide_method(&class, "shuffle", "(II)I").expect("dup_x1 verifies");
    emit_wasm_from_verified(&method, &WasmEmitOptions::default()).expect("dup_x1 lowers");
    let mut host = WideHost::default();
    let result = wide_run(
        &bytes,
        "shuffle",
        "(II)I",
        &[WideValue::Int(3), WideValue::Int(5)],
        &mut host,
    );
    assert_eq!(result.return_value, Some(WideValue::Int(13)));

    // `dup2_x1` over two ints and one int: `a, b, c` -> `b, c, a, b, c`.
    // The interpreter form selection is what the depth-only verifier
    // cannot prove, so this pins the executor exactly.
    let mut stack = vec![
        WideValue::Int(1),
        WideValue::Int(2),
        WideValue::Int(3),
    ];
    dup_x(&mut stack, DupX::Dup2X1).expect("form 1");
    assert_eq!(
        stack,
        vec![
            WideValue::Int(2),
            WideValue::Int(3),
            WideValue::Int(1),
            WideValue::Int(2),
            WideValue::Int(3)
        ]
    );
    // `dup2_x2` form 4: `value2(cat2), value1(cat2)` -> `v1, v2, v1`.
    let mut stack = vec![WideValue::Long(9), WideValue::Double(1.5)];
    dup_x(&mut stack, DupX::Dup2X2).expect("form 4");
    assert_eq!(
        stack,
        vec![
            WideValue::Double(1.5),
            WideValue::Long(9),
            WideValue::Double(1.5)
        ]
    );
    // `dup_x2` form 2: `value2(cat2), value1(cat1)` -> `v1, v2, v1`.
    let mut stack = vec![WideValue::Double(1.5), WideValue::Int(7)];
    dup_x(&mut stack, DupX::X2).expect("form 2");
    assert_eq!(
        stack,
        vec![WideValue::Int(7), WideValue::Double(1.5), WideValue::Int(7)]
    );
    // `dup_x1` on a category-2 value is a type error, not a guess.
    let mut stack = vec![WideValue::Long(1), WideValue::Int(2)];
    assert!(dup_x(&mut stack, DupX::X1).is_err());
}

// -------------------------------------------------------------------
// Hook-local arena: primitive arrays and `new` value objects
// -------------------------------------------------------------------

#[test]
fn primitive_arrays_allocate_store_and_load_in_the_hook_arena() {
    // `()I`: `int[] a = new int[3]; a[1] = 42; return a[1];`
    let a = ClassAssembler::new("com/example/IntArray");
    let bytes = a.finish(&[MethodSpec::static_method(
        "fill",
        "()I",
        3,
        1,
        code(&[
            &bc(ICONST_1),
            &bc(ICONST_1),
            &bc(IADD),
            &bc(ICONST_1),
            &bc(IADD), // 3 elements
            &bc(0xBC),
            &[10],    // newarray int
            &bc(0x4B), // astore_0
            &bc(ALOAD_0),
            &bc(ICONST_1),
            &bc(BIPUSH),
            &[42],
            &bc(0x4F), // iastore
            &bc(ALOAD_0),
            &bc(ICONST_1),
            &bc(0x2E), // iaload
            &bc(IRETURN),
        ]),
    )]);
    let class = parse(&bytes);
    let method = verify_wide_method(&class, "fill", "()I").expect("arrays verify");
    // Arena arrays have no lowering yet: fail closed, never approximate.
    let error = emit_wasm_from_verified(&method, &WasmEmitOptions::default())
        .expect_err("arena arrays are interpreter-only");
    assert!(matches!(error, VmError::UnsupportedWasmLowering(_)));
    let mut host = WideHost::default();
    let result = wide_run(&bytes, "fill", "()I", &[], &mut host);
    assert_eq!(result.return_value, Some(WideValue::Int(42)));
    assert_eq!(result.arena.live(), 1);
    let (handle, payload) = result.arena.entries().next().expect("one array");
    assert!(is_arena_handle(handle));
    match payload {
        ArenaPayload::Array { kind, elements, .. } => {
            assert_eq!(*kind, ArrayKind::Int);
            assert_eq!(elements.len(), 3);
            assert_eq!(elements[1], WideValue::Int(42));
        }
        other => panic!("expected an array, got {other:?}"),
    }

    // `()I`: `boolean[] a = new boolean[5]; a[1] = (boolean) 3;
    // return a[1];` — `bastore` keeps the low bit, so the answer is 1.
    let a = ClassAssembler::new("com/example/BoolArray");
    let bytes = a.finish(&[MethodSpec::static_method(
        "canon",
        "()I",
        3,
        1,
        code(&[
            &bc(ICONST_1),
            &bc(ICONST_1),
            &bc(IADD),
            &bc(ICONST_1),
            &bc(IADD),
            &bc(ICONST_1),
            &bc(IADD),
            &bc(ICONST_1),
            &bc(IADD), // 5 elements
            &bc(0xBC),
            &[4],     // newarray boolean
            &bc(0x4B), // astore_0
            &bc(ALOAD_0),
            &bc(ICONST_1),
            &bc(BIPUSH),
            &[3],
            &bc(0x54), // bastore
            &bc(ALOAD_0),
            &bc(ICONST_1),
            &bc(0x33), // baload
            &bc(IRETURN),
        ]),
    )]);
    let mut host = WideHost::default();
    let result = wide_run(&bytes, "canon", "()I", &[], &mut host);
    assert_eq!(result.return_value, Some(WideValue::Int(1)));

    // `arraylength` on a fresh `new int[5]`.
    let a = ClassAssembler::new("com/example/ArrayLength");
    let bytes = a.finish(&[MethodSpec::static_method(
        "len",
        "()I",
        2,
        1,
        code(&[
            &bc(ICONST_1),
            &bc(ICONST_1),
            &bc(IADD),
            &bc(ICONST_1),
            &bc(IADD),
            &bc(ICONST_1),
            &bc(IADD),
            &bc(ICONST_1),
            &bc(IADD), // 5
            &bc(0xBC),
            &[10], // newarray int
            &bc(0xBE), // arraylength
            &bc(IRETURN),
        ]),
    )]);
    let mut host = WideHost::default();
    let result = wide_run(&bytes, "len", "()I", &[], &mut host);
    assert_eq!(result.return_value, Some(WideValue::Int(5)));

    // An index outside the array is a hard error, not a read of
    // neighbouring arena state.
    let a = ClassAssembler::new("com/example/BadIndex");
    let bytes = a.finish(&[MethodSpec::static_method(
        "read",
        "()I",
        2,
        1,
        code(&[
            &bc(ICONST_1),
            &bc(0xBC),
            &[10],
            &bc(0x4B),
            &bc(ALOAD_0),
            &bc(ICONST_1), // index 1 in a length-1 array
            &bc(0x2E),
            &bc(IRETURN),
        ]),
    )]);
    let class = parse(&bytes);
    let method = verify_wide_method(&class, "read", "()I").expect("verifies");
    let mut host = WideHost::default();
    let error = execute_verified_wide_method(&method, &[], &mut host, DEFAULT_FUEL)
        .expect_err("out-of-bounds index");
    assert!(matches!(error, VmError::TypeMismatch(_)), "{error:?}");
}

#[test]
fn new_and_invokespecial_record_an_arena_value_object() {
    // `(III)V`: `new BlockPos; dup; iload_0..2; invokespecial <init>(III)V`
    let block_pos = "net/minecraft/core/BlockPos";
    let mut a = ClassAssembler::new("com/example/ValueObject");
    let block_pos_class = a.cp.class(block_pos);
    let init = a.cp.method_ref(block_pos, "<init>", "(III)V");
    let bytes = a.finish(&[MethodSpec::static_method(
        "make",
        "(III)V",
        5,
        4,
        code(&[
            &invoke(0xBB, block_pos_class),
            &bc(0x59), // dup
            &bc(ILOAD_0),
            &bc(ILOAD_1),
            &bc(ILOAD_2),
            &invoke(0xB7, init),
            &bc(0x4E), // astore_3
            &bc(RETURN),
        ]),
    )]);
    let class = parse(&bytes);
    let method = verify_wide_method(&class, "make", "(III)V").expect("new/<init> verifies");
    let error = emit_wasm_from_verified(&method, &WasmEmitOptions::default())
        .expect_err("arena value objects need a construct import");
    assert!(matches!(error, VmError::UnsupportedWasmLowering(_)));
    let mut host = WideHost::default();
    let result = wide_run(
        &bytes,
        "make",
        "(III)V",
        &[WideValue::Int(1), WideValue::Int(2), WideValue::Int(3)],
        &mut host,
    );
    let (handle, payload) = result.arena.entries().next().expect("one value object");
    assert!(is_arena_handle(handle));
    match payload {
        ArenaPayload::Object {
            class,
            descriptor,
            args,
        } => {
            assert_eq!(class, block_pos);
            assert_eq!(descriptor.as_deref(), Some("(III)V"));
            assert_eq!(
                args,
                &vec![WideValue::Int(1), WideValue::Int(2), WideValue::Int(3)]
            );
        }
        other => panic!("expected an object record, got {other:?}"),
    }

    // The constructor must be the one the surface declares: a made-up
    // `(DD)V` is rejected before execution.
    let mut a = ClassAssembler::new("com/example/WrongCtor");
    let block_pos_class = a.cp.class(block_pos);
    let init = a.cp.method_ref(block_pos, "<init>", "(DD)V");
    let bytes = a.finish(&[MethodSpec::static_method(
        "make",
        "()V",
        6,
        1,
        code(&[
            &invoke(0xBB, block_pos_class),
            &bc(0x57), // pop
            &invoke(0xB7, init),
            &bc(RETURN),
        ]),
    )]);
    let class = parse(&bytes);
    let error =
        verify_wide_method(&class, "make", "()V").expect_err("undeclared ctor must fail");
    assert!(matches!(error, VmError::UnsupportedAllocation { .. }));
}

#[test]
fn allocation_outside_the_shim_surface_fails_closed() {
    for class in [
        "com/example/UnbackedForeign",
        "java/lang/Thread",
        "java/lang/Runtime",
    ] {
        let mut a = ClassAssembler::new("com/example/BadAlloc");
        let class_index = a.cp.class(class);
        let bytes = a.finish(&[MethodSpec::static_method(
            "make",
            "()V",
            2,
            1,
            code(&[&invoke(0xBB, class_index), &bc(0x57), &bc(RETURN)]),
        )]);
        let class_file = parse(&bytes);
        let error = verify_wide_method(&class_file, "make", "()V")
            .expect_err("arbitrary allocation must not verify");
        assert!(
            matches!(
                error,
                VmError::UnsupportedAllocation { .. } | VmError::ForbiddenHostClass { .. }
            ),
            "{class}: got {error:?}"
        );
    }
}

#[test]
fn an_arena_handle_cannot_escape_into_a_host_call() {
    // `new BlockPos(...)` used as an event receiver: the VM must refuse
    // instead of letting an arena record look like an engine object.
    let block_pos = "net/minecraft/core/BlockPos";
    let event = "net/neoforged/neoforge/event/level/BlockEvent$BreakEvent";
    let mut a = ClassAssembler::new("com/example/Escape");
    let block_pos_class = a.cp.class(block_pos);
    let init = a.cp.method_ref(block_pos, "<init>", "(III)V");
    let get_pos = a.cp.method_ref(event, "getPos", "()Lnet/minecraft/core/BlockPos;");
    let bytes = a.finish(&[MethodSpec::static_method(
        "hook",
        "()V",
        5,
        1,
        code(&[
            &invoke(0xBB, block_pos_class),
            &bc(0x59),
            &bc(ICONST_0),
            &bc(ICONST_0),
            &bc(ICONST_0),
            &invoke(0xB7, init),
            &invoke(INVOKEVIRTUAL, get_pos),
            &bc(0x57),
            &bc(RETURN),
        ]),
    )]);
    let class = parse(&bytes);
    let method = verify_wide_method(&class, "hook", "()V").expect("verifies");
    let mut host = WideHost::default();
    let error = execute_verified_wide_method(&method, &[], &mut host, DEFAULT_FUEL)
        .expect_err("arena handles must not reach a host call");
    assert!(matches!(error, VmError::ArenaHandleEscaped(_)), "{error:?}");
}

// -------------------------------------------------------------------
// Data-driven event surface (audit P0-8, P0-10)
// -------------------------------------------------------------------
