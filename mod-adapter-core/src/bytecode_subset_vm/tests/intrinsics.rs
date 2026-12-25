// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pure-JDK, arena collection, string builder, exception, and widened intrinsic execution.

use super::*;

#[test]
fn invokedynamic_bounded_lambda_metafactory_executes_same_class_capture() {
    let lambda_bytes = build_indy_class(
        "com/example/LambdaMod",
        "java/lang/invoke/LambdaMetafactory",
        "metafactory",
        "(Ljava/lang/invoke/MethodHandles$Lookup;Ljava/lang/String;Ljava/lang/invoke/MethodType;Ljava/lang/invoke/MethodType;Ljava/lang/invoke/MethodHandle;Ljava/lang/invoke/MethodType;)Ljava/lang/invoke/CallSite;",
        &[
            ("(I)I", 16),
            ("com/example/LambdaMod#lambda$run$0#(II)I", 6),
            ("(I)I", 16),
        ],
        "applyAsInt",
        "(I)Ljava/util/function/IntUnaryOperator;",
        "(II)I",
        // iload_0 (capture); indy -> IntUnaryOperator; iload_1 (arg); invokeinterface applyAsInt(I)I; ireturn
        &[
            ILOAD_0, 0xBA, 0xFF, 0xFE, 0x00, 0x00, ILOAD_1, 0xB9, 0xFF, 0xFD, 2, 0, IRETURN,
        ],
        // private static int lambda$run$0(int cap, int x) { return cap + x; }
        Some(("lambda$run$0", "(II)I", 2, 2, &[ILOAD_0, ILOAD_1, IADD, IRETURN])),
    );
    let class = parse(&lambda_bytes);
    let verified = verify_wide_method(&class, "run", "(II)I").expect("lambda verifies");
    let mut host = TypedHost {
        classes: BTreeMap::new(),
    };
    let out = execute_verified_wide_method(
        &verified,
        &[WideValue::Int(10), WideValue::Int(32)],
        &mut host,
        DEFAULT_FUEL,
    )
    .expect("lambda executes");
    assert_eq!(out.return_value, Some(WideValue::Int(42)));
}

#[test]
fn pure_jdk_intrinsics_execute_zero_jvm() {
    let mut a = ClassAssembler::new("com/example/PureJdk");
    let box_int = a.cp.method_ref("java/lang/Integer", "valueOf", "(I)Ljava/lang/Integer;");
    let unbox_int = a.cp.method_ref("java/lang/Integer", "intValue", "()I");
    let str_len = a.cp.method_ref("java/lang/String", "length", "()I");
    let bytes = a.finish(&[
        MethodSpec::static_method(
            "roundTripBox",
            "(I)I",
            2,
            1,
            code(&[
                &bc(ILOAD_0),
                &invoke(INVOKESTATIC, box_int),
                &invoke(INVOKEVIRTUAL, unbox_int),
                &bc(IRETURN),
            ]),
        ),
        MethodSpec::static_method(
            "strLen",
            "(Ljava/lang/String;)I",
            2,
            1,
            code(&[&bc(ALOAD_0), &invoke(INVOKEVIRTUAL, str_len), &bc(IRETURN)]),
        ),
    ]);
    let class = parse(&bytes);
    let mut host = TypedHost {
        classes: BTreeMap::new(),
    };
    let v_box = verify_wide_method(&class, "roundTripBox", "(I)I").expect("verify box");
    assert_eq!(
        execute_verified_wide_method(&v_box, &[WideValue::Int(-77)], &mut host, DEFAULT_FUEL)
            .expect("box/unbox")
            .return_value,
        Some(WideValue::Int(-77))
    );
    let v_len = verify_wide_method(&class, "strLen", "(Ljava/lang/String;)I").expect("verify len");
    assert_eq!(
        execute_verified_wide_method(
            &v_len,
            &[WideValue::Str("megu-tier2".to_string())],
            &mut host,
            DEFAULT_FUEL
        )
        .expect("strLen")
        .return_value,
        Some(WideValue::Int(10))
    );
}

#[test]
fn arena_collections_list_map_set_iterator_and_caps_execute_and_fail_closed() {
    let mut a = ClassAssembler::new("com/example/CollectionsMod");
    let array_list = a.cp.class("java/util/ArrayList");
    let array_list_init = a.cp.method_ref("java/util/ArrayList", "<init>", "()V");
    let list_add = a
        .cp
        .interface_method_ref("java/util/List", "add", "(Ljava/lang/Object;)Z");
    let list_iter = a
        .cp
        .interface_method_ref("java/util/List", "iterator", "()Ljava/util/Iterator;");
    let iter_has_next = a
        .cp
        .interface_method_ref("java/util/Iterator", "hasNext", "()Z");
    let iter_next = a
        .cp
        .interface_method_ref("java/util/Iterator", "next", "()Ljava/lang/Object;");
    let int_box = a
        .cp
        .method_ref("java/lang/Integer", "valueOf", "(I)Ljava/lang/Integer;");
    let int_unbox = a.cp.method_ref("java/lang/Integer", "intValue", "()I");
    let int_cls = a.cp.class("java/lang/Integer");
    let list_cls = a.cp.class("java/util/List");
    let iterable_cls = a.cp.class("java/lang/Iterable");

    let hash_map = a.cp.class("java/util/HashMap");
    let hash_map_init = a.cp.method_ref("java/util/HashMap", "<init>", "()V");
    let map_put = a.cp.interface_method_ref(
        "java/util/Map",
        "put",
        "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;",
    );
    let map_get = a.cp.interface_method_ref(
        "java/util/Map",
        "get",
        "(Ljava/lang/Object;)Ljava/lang/Object;",
    );
    let k_a = a.cp.string("a");
    let k_b = a.cp.string("b");

    let invoke_iface = |idx: u16, count: u8| -> [u8; 5] {
        let [hi, lo] = idx.to_be_bytes();
        [0xB9, hi, lo, count, 0]
    };

    // sumList(): ArrayList list = new ArrayList(); list.add(10); list.add(32);
    // sum over iterator -> 42; also verifies instanceof List & Iterable == 1
    // Byte offsets:
    // 0:  new ArrayList (3)
    // 3:  dup (1)
    // 4:  invokespecial <init>()V (3)
    // 7:  astore_0 (1)
    // 8:  aload_0 (1)
    // 9:  bipush 10 (2)
    // 11: invokestatic Integer.valueOf (3)
    // 14: invokeinterface List.add (5)
    // 19: pop (1)
    // 20: aload_0 (1)
    // 21: bipush 32 (2)
    // 23: invokestatic Integer.valueOf (3)
    // 26: invokeinterface List.add (5)
    // 31: pop (1)
    // 32: iconst_0 (1)
    // 33: istore_1 (1) ; sum = 0
    // 34: aload_0 (1)
    // 35: invokeinterface List.iterator (5)
    // 40: astore_2 (1) ; it
    // 41: aload_2 (1)  ; loop header
    // 42: invokeinterface Iterator.hasNext (5)
    // 47: ifeq -> 69 (+22) (3)
    // 50: iload_1 (1)
    // 51: aload_2 (1)
    // 52: invokeinterface Iterator.next (5)
    // 57: checkcast Integer (3)
    // 60: invokevirtual Integer.intValue (3)
    // 63: iadd (1)
    // 64: istore_1 (1)
    // 65: goto -> 41 (-24) (3)
    // 68: (wait: 65+3 = 68! So ifeq target is 68, offset = 68 - 47 = 21!)
    // 68: iload_1 (1)
    // 69: aload_0 (1)
    // 70: instanceof List (3)
    // 73: iadd (1)
    // 74: aload_0 (1)
    // 75: instanceof Iterable (3)
    // 78: iadd (1)
    // 79: ireturn (1) => returns 42 + 1 + 1 = 44
    let sum_list_code = code(&[
        &[0xBB],
        &array_list.to_be_bytes(),
        &bc(0x59),
        &invoke(0xB7, array_list_init),
        &bc(0x4B), // astore_0
        &bc(ALOAD_0),
        &bc(BIPUSH),
        &[10],
        &invoke(INVOKESTATIC, int_box),
        &invoke_iface(list_add, 2),
        &bc(0x57), // pop
        &bc(ALOAD_0),
        &bc(BIPUSH),
        &[32],
        &invoke(INVOKESTATIC, int_box),
        &invoke_iface(list_add, 2),
        &bc(0x57), // pop
        &bc(ICONST_0),
        &bc(0x3C), // istore_1
        &bc(ALOAD_0),
        &invoke_iface(list_iter, 1),
        &bc(0x4D), // astore_2
        &bc(0x2C), // aload_2 (offset 41)
        &invoke_iface(iter_has_next, 1),
        &[0x99, 0x00, 21], // ifeq +21 -> 68
        &bc(0x1B),         // iload_1
        &bc(0x2C),         // aload_2
        &invoke_iface(iter_next, 1),
        &[0xC0],
        &int_cls.to_be_bytes(),
        &invoke(INVOKEVIRTUAL, int_unbox),
        &bc(0x60),         // iadd
        &bc(0x3C),         // istore_1
        &[0xA7, 0xFF, 0xE8], // goto -24 -> 41
        &bc(0x1B),         // iload_1 (offset 68)
        &bc(ALOAD_0),
        &[0xC1],
        &list_cls.to_be_bytes(),
        &bc(0x60),
        &bc(ALOAD_0),
        &[0xC1],
        &iterable_cls.to_be_bytes(),
        &bc(0x60),
        &bc(IRETURN),
    ]);

    // mapRoundTrip(): HashMap m = new HashMap(); m.put("a", 7); m.put("b", 9); return m.get("a") + m.get("b");
    let map_code = code(&[
        &[0xBB],
        &hash_map.to_be_bytes(),
        &bc(0x59),
        &invoke(0xB7, hash_map_init),
        &bc(0x4B), // astore_0
        &bc(ALOAD_0),
        &[0x12, k_a as u8],
        &bc(BIPUSH),
        &[7],
        &invoke(INVOKESTATIC, int_box),
        &invoke_iface(map_put, 3),
        &bc(0x57),
        &bc(ALOAD_0),
        &[0x12, k_b as u8],
        &bc(BIPUSH),
        &[9],
        &invoke(INVOKESTATIC, int_box),
        &invoke_iface(map_put, 3),
        &bc(0x57),
        &bc(ALOAD_0),
        &[0x12, k_a as u8],
        &invoke_iface(map_get, 2),
        &[0xC0],
        &int_cls.to_be_bytes(),
        &invoke(INVOKEVIRTUAL, int_unbox),
        &bc(ALOAD_0),
        &[0x12, k_b as u8],
        &invoke_iface(map_get, 2),
        &[0xC0],
        &int_cls.to_be_bytes(),
        &invoke(INVOKEVIRTUAL, int_unbox),
        &bc(0x60),
        &bc(IRETURN),
    ]);

    // capOverflow(): loop adding > MAX_ARENA_ARRAY_LEN items -> must fail closed with ArenaExhausted!
    // 0: new ArrayList (3), 3: dup (1), 4: invokespecial (3), 7: astore_0 (1)
    // 8: aload_0 (1), 9: aconst_null (1), 10: invokeinterface List.add (5), 15: pop (1), 16: goto -8 (3)
    let cap_code = code(&[
        &[0xBB],
        &array_list.to_be_bytes(),
        &bc(0x59),
        &invoke(0xB7, array_list_init),
        &bc(0x4B), // astore_0
        &bc(ALOAD_0),
        &bc(0x01), // aconst_null
        &invoke_iface(list_add, 2),
        &bc(0x57),
        &[0xA7, 0xFF, 0xF8], // goto -8 -> 8
    ]);

    let bytes = a.finish(&[
        MethodSpec::static_method("sumList", "()I", 6, 3, sum_list_code),
        MethodSpec::static_method("mapRoundTrip", "()I", 6, 1, map_code),
        MethodSpec::static_method("capOverflow", "()V", 4, 1, cap_code),
    ]);
    let class = parse(&bytes);
    let mut host = TypedHost {
        classes: BTreeMap::new(),
    };

    let v_sum = verify_wide_method(&class, "sumList", "()I").expect("verify sumList");
    assert_eq!(
        execute_verified_wide_method(&v_sum, &[], &mut host, DEFAULT_FUEL)
            .expect("sumList")
            .return_value,
        Some(WideValue::Int(44))
    );

    let v_map = verify_wide_method(&class, "mapRoundTrip", "()I").expect("verify map");
    assert_eq!(
        execute_verified_wide_method(&v_map, &[], &mut host, DEFAULT_FUEL)
            .expect("mapRoundTrip")
            .return_value,
        Some(WideValue::Int(16))
    );

    let v_cap = verify_wide_method(&class, "capOverflow", "()V").expect("verify cap");
    let err = execute_verified_wide_method(&v_cap, &[], &mut host, 10_000)
        .expect_err("list growth past MAX_ARENA_ARRAY_LEN must fail closed");
    assert!(matches!(err, VmError::ArenaExhausted(_)), "got {err:?}");
}

#[test]
fn arena_string_builder_optional_and_enum_execute_and_fail_closed() {
    let mut a = ClassAssembler::new("com/example/StdJdkMod");
    let sb_cls = a.cp.class("java/lang/StringBuilder");
    let sb_init = a.cp.method_ref("java/lang/StringBuilder", "<init>", "()V");
    let sb_app_str = a.cp.method_ref(
        "java/lang/StringBuilder",
        "append",
        "(Ljava/lang/String;)Ljava/lang/StringBuilder;",
    );
    let sb_app_int = a.cp.method_ref(
        "java/lang/StringBuilder",
        "append",
        "(I)Ljava/lang/StringBuilder;",
    );
    let sb_to_str = a
        .cp
        .method_ref("java/lang/StringBuilder", "toString", "()Ljava/lang/String;");
    let opt_empty = a
        .cp
        .method_ref("java/util/Optional", "empty", "()Ljava/util/Optional;");
    let opt_of = a.cp.method_ref(
        "java/util/Optional",
        "of",
        "(Ljava/lang/Object;)Ljava/util/Optional;",
    );
    let opt_or_else = a.cp.method_ref(
        "java/util/Optional",
        "orElse",
        "(Ljava/lang/Object;)Ljava/lang/Object;",
    );
    let opt_get = a
        .cp
        .method_ref("java/util/Optional", "get", "()Ljava/lang/Object;");
    let enum_init = a
        .cp
        .method_ref("java/lang/Enum", "<init>", "(Ljava/lang/String;I)V");
    let prefix = a.cp.string("tick=");
    let fallback = a.cp.string("fallback");

    let sb_code = code(&[
        &[0xBB],
        &sb_cls.to_be_bytes(),
        &bc(0x59),
        &invoke(0xB7, sb_init),
        &[0x12, prefix as u8],
        &invoke(INVOKEVIRTUAL, sb_app_str),
        &bc(ILOAD_0),
        &invoke(INVOKEVIRTUAL, sb_app_int),
        &invoke(INVOKEVIRTUAL, sb_to_str),
        &bc(0xB0), // areturn
    ]);
    let opt_code = code(&[
        &invoke(INVOKESTATIC, opt_empty),
        &[0x12, fallback as u8],
        &invoke(INVOKEVIRTUAL, opt_or_else),
        &bc(0xB0),
    ]);
    let opt_empty_get = code(&[
        &invoke(INVOKESTATIC, opt_empty),
        &invoke(INVOKEVIRTUAL, opt_get),
        &bc(0xB0),
    ]);
    let opt_of_null = code(&[
        &bc(0x01), // aconst_null
        &invoke(INVOKESTATIC, opt_of),
        &bc(0xB0),
    ]);
    let enum_ctor_code = code(&[
        &bc(ALOAD_0),
        &bc(0x2B), // aload_1
        &bc(0x1C), // iload_2
        &invoke(0xB7, enum_init),
        &bc(RETURN),
    ]);

    let bytes = a.finish(&[
        MethodSpec::static_method("buildStr", "(I)Ljava/lang/String;", 4, 1, sb_code),
        MethodSpec::static_method("optFallback", "()Ljava/lang/Object;", 4, 0, opt_code),
        MethodSpec::static_method("optEmptyGet", "()Ljava/lang/Object;", 4, 0, opt_empty_get),
        MethodSpec::static_method("optOfNull", "()Ljava/lang/Object;", 4, 0, opt_of_null),
        MethodSpec::new("<init>", "(Ljava/lang/String;I)V", 4, 3, enum_ctor_code),
    ]);
    let class = parse(&bytes);
    let mut host = TypedHost {
        classes: BTreeMap::new(),
    };

    let v_sb = verify_wide_method(&class, "buildStr", "(I)Ljava/lang/String;").expect("sb");
    assert_eq!(
        execute_verified_wide_method(&v_sb, &[WideValue::Int(99)], &mut host, DEFAULT_FUEL)
            .expect("sb run")
            .return_value,
        Some(WideValue::Str("tick=99".to_string()))
    );

    let v_opt = verify_wide_method(&class, "optFallback", "()Ljava/lang/Object;").expect("opt");
    assert_eq!(
        execute_verified_wide_method(&v_opt, &[], &mut host, DEFAULT_FUEL)
            .expect("opt run")
            .return_value,
        Some(WideValue::Str("fallback".to_string()))
    );

    let v_bad_get =
        verify_wide_method(&class, "optEmptyGet", "()Ljava/lang/Object;").expect("opt get");
    assert!(execute_verified_wide_method(&v_bad_get, &[], &mut host, DEFAULT_FUEL).is_err());

    let v_bad_of =
        verify_wide_method(&class, "optOfNull", "()Ljava/lang/Object;").expect("opt of");
    assert!(execute_verified_wide_method(&v_bad_of, &[], &mut host, DEFAULT_FUEL).is_err());

    let v_enum =
        verify_wide_method(&class, "<init>", "(Ljava/lang/String;I)V").expect("enum init");
    execute_verified_wide_method(
        &v_enum,
        &[
            WideValue::Ref(1),
            WideValue::Str("NORTH".to_string()),
            WideValue::Int(2),
        ],
        &mut host,
        DEFAULT_FUEL,
    )
    .expect("enum super init runs");
}

#[test]
fn local_exceptions_try_catch_finally_and_uncaught_fail_closed() {
    let mut a = ClassAssembler::new("com/example/ExnMod");
    let iae_cls = a.cp.class("java/lang/IllegalArgumentException");
    let runtime_ex_cls = a.cp.class("java/lang/RuntimeException");
    let forbidden_cls = a.cp.class("java/lang/Runtime");
    let iae_init = a.cp.method_ref(
        "java/lang/IllegalArgumentException",
        "<init>",
        "(Ljava/lang/String;)V",
    );
    let get_msg = a
        .cp
        .method_ref("java/lang/Throwable", "getMessage", "()Ljava/lang/String;");
    let boom = a.cp.string("bad-pos");

    // try { throw new IllegalArgumentException("bad-pos"); }
    // catch (RuntimeException e) { return e.getMessage(); }
    // Byte offsets:
    // 0: new IAE (3)
    // 3: dup (1)
    // 4: ldc "bad-pos" (2)
    // 6: invokespecial IAE.<init>(String)V (3)
    // 9: athrow (1)
    // 10: invokevirtual Throwable.getMessage()String (3)  <-- handler_pc = 10
    // 13: areturn (1)
    let caught_code = code(&[
        &[0xBB],
        &iae_cls.to_be_bytes(),
        &bc(0x59),
        &[0x12, boom as u8],
        &invoke(0xB7, iae_init),
        &bc(0xBF),
        &invoke(INVOKEVIRTUAL, get_msg),
        &bc(0xB0),
    ]);

    // Uncaught athrow: no exception_table entry -> must return VmError::UncaughtException!
    let uncaught_code = code(&[
        &[0xBB],
        &iae_cls.to_be_bytes(),
        &bc(0x59),
        &[0x12, boom as u8],
        &invoke(0xB7, iae_init),
        &bc(0xBF),
    ]);

    // Catch-all finally (catch_type = 0): returns 77
    let finally_code = code(&[
        &[0xBB],
        &iae_cls.to_be_bytes(),
        &bc(0x59),
        &[0x12, boom as u8],
        &invoke(0xB7, iae_init),
        &bc(0xBF),
        &bc(0x57), // pop exception at offset 10
        &bc(BIPUSH),
        &[77],
        &bc(IRETURN),
    ]);

    // Forbidden catch_type (java/lang/Runtime) -> verify must fail closed!
    let forbidden_catch_code = code(&[
        &[0xBB],
        &iae_cls.to_be_bytes(),
        &bc(0x59),
        &[0x12, boom as u8],
        &invoke(0xB7, iae_init),
        &bc(0xBF),
        &bc(0x57),
        &bc(RETURN),
    ]);

    // Malformed exception_table range (start >= end) -> verify must fail closed!
    let bad_range_code = code(&[&bc(RETURN)]);

    let bytes = a.finish(&[
        MethodSpec::static_method("caught", "()Ljava/lang/String;", 4, 0, caught_code)
            .with_exception_table(vec![(0, 10, 10, runtime_ex_cls)]),
        MethodSpec::static_method("uncaught", "()V", 4, 0, uncaught_code),
        MethodSpec::static_method("catchAll", "()I", 4, 0, finally_code)
            .with_exception_table(vec![(0, 10, 10, 0)]),
        MethodSpec::static_method("badCatchType", "()V", 4, 0, forbidden_catch_code)
            .with_exception_table(vec![(0, 10, 10, forbidden_cls)]),
        MethodSpec::static_method("badRange", "()V", 1, 0, bad_range_code)
            .with_exception_table(vec![(1, 0, 0, 0)]),
    ]);
    let class = parse(&bytes);
    let mut host = TypedHost {
        classes: BTreeMap::new(),
    };

    let v_caught =
        verify_wide_method(&class, "caught", "()Ljava/lang/String;").expect("verify caught");
    assert_eq!(
        execute_verified_wide_method(&v_caught, &[], &mut host, DEFAULT_FUEL)
            .expect("caught runs")
            .return_value,
        Some(WideValue::Str("bad-pos".to_string()))
    );
    // WASM MVP emitter must reject methods with exception_handlers cleanly.
    assert!(matches!(
        emit_wasm_from_verified(&v_caught, &WasmEmitOptions::default()),
        Err(VmError::UnsupportedWasmLowering(_))
    ));

    let v_uncaught = verify_wide_method(&class, "uncaught", "()V").expect("verify uncaught");
    let err = execute_verified_wide_method(&v_uncaught, &[], &mut host, DEFAULT_FUEL)
        .expect_err("uncaught athrow must fail closed");
    assert!(
        matches!(
            err,
            VmError::UncaughtException { ref class, ref message }
                if class == "java/lang/IllegalArgumentException"
                    && message.as_deref() == Some("bad-pos")
        ),
        "got {err:?}"
    );

    let v_all = verify_wide_method(&class, "catchAll", "()I").expect("verify catchAll");
    assert_eq!(
        execute_verified_wide_method(&v_all, &[], &mut host, DEFAULT_FUEL)
            .expect("catchAll runs")
            .return_value,
        Some(WideValue::Int(77))
    );

    let err_forb = verify_wide_method(&class, "badCatchType", "()V")
        .expect_err("forbidden catch_type must fail closed");
    assert!(
        matches!(err_forb, VmError::ForbiddenHostClass { .. }),
        "got {err_forb:?}"
    );

    let err_range = verify_wide_method(&class, "badRange", "()V")
        .expect_err("malformed exception_table range must fail closed");
    assert!(matches!(err_range, VmError::Malformed(_)), "got {err_range:?}");
}

#[test]
fn wide_class_token_enum_value_of_pure_consts_and_format() {
    let mut a = ClassAssembler::new("megu/test/ClassTokenTest");
    let dir_cls = a.cp.class("net/minecraft/core/Direction");
    let runtime_cls = a.cp.class("java/lang/Runtime");
    let obj_cls = a.cp.class("java/lang/Object");
    let class_simple = a
        .cp
        .method_ref("java/lang/Class", "getSimpleName", "()Ljava/lang/String;");
    let class_for_name = a.cp.method_ref(
        "java/lang/Class",
        "forName",
        "(Ljava/lang/String;)Ljava/lang/Class;",
    );
    let enum_value_of = a.cp.method_ref(
        "java/lang/Enum",
        "valueOf",
        "(Ljava/lang/Class;Ljava/lang/String;)Ljava/lang/Enum;",
    );
    let enum_name = a
        .cp
        .method_ref("java/lang/Enum", "name", "()Ljava/lang/String;");
    let bool_true = a
        .cp
        .field_ref("java/lang/Boolean", "TRUE", "Ljava/lang/Boolean;");
    let bool_val = a.cp.method_ref("java/lang/Boolean", "booleanValue", "()Z");
    let locale_root = a
        .cp
        .field_ref("java/util/Locale", "ROOT", "Ljava/util/Locale;");
    let int_box = a
        .cp
        .method_ref("java/lang/Integer", "valueOf", "(I)Ljava/lang/Integer;");
    let str_fmt = a.cp.method_ref(
        "java/lang/String",
        "format",
        "(Ljava/util/Locale;Ljava/lang/String;[Ljava/lang/Object;)Ljava/lang/String;",
    );
    let north_str = a.cp.string("NORTH");
    let fmt_str = a.cp.string("dir=%s#%02d");

    // 1. ldc Direction.class -> getSimpleName() -> "Direction"
    let simple_code = code(&[
        &[0x12, dir_cls as u8],
        &invoke(INVOKEVIRTUAL, class_simple),
        &bc(0xB0),
    ]);

    // 2. Enum.valueOf(Direction.class, "NORTH").name() -> "NORTH"
    let enum_code = code(&[
        &[0x12, dir_cls as u8],
        &[0x12, north_str as u8],
        &invoke(INVOKESTATIC, enum_value_of),
        &invoke(INVOKEVIRTUAL, enum_name),
        &bc(0xB0),
    ]);

    // 3. Boolean.TRUE.booleanValue() -> 1
    let bool_code = code(&[
        &[0xB2],
        &bool_true.to_be_bytes(),
        &invoke(INVOKEVIRTUAL, bool_val),
        &bc(IRETURN),
    ]);

    // 4. String.format(Locale.ROOT, "dir=%s#%02d", new Object[]{"NORTH", Integer.valueOf(7)})
    let fmt_code = code(&[
        &[0xB2],
        &locale_root.to_be_bytes(),
        &[0x12, fmt_str as u8],
        &bc(0x05), // iconst_2
        &[0xBD],
        &obj_cls.to_be_bytes(),
        &bc(0x59), // dup
        &bc(0x03), // iconst_0
        &[0x12, north_str as u8],
        &bc(0x53), // aastore
        &bc(0x59), // dup
        &bc(0x04), // iconst_1
        &bc(BIPUSH),
        &[7],
        &invoke(INVOKESTATIC, int_box),
        &bc(0x53), // aastore
        &invoke(INVOKESTATIC, str_fmt),
        &bc(0xB0),
    ]);

    // 5. Fail-closed: ldc Runtime.class must reject with ForbiddenHostClass
    let bad_ldc = code(&[&[0x12, runtime_cls as u8], &bc(0x57), &bc(RETURN)]);

    // 6. Fail-closed: Class.forName("x") must reject with ForbiddenHostClass
    let bad_for_name = code(&[
        &[0x12, north_str as u8],
        &invoke(INVOKESTATIC, class_for_name),
        &bc(0x57),
        &bc(RETURN),
    ]);

    // 7. Fail-closed: putstatic Boolean.TRUE must reject
    let bad_put = code(&[
        &bc(0x01),
        &[0xB3],
        &bool_true.to_be_bytes(),
        &bc(RETURN),
    ]);

    let bytes = a.finish(&[
        MethodSpec::static_method("simpleName", "()Ljava/lang/String;", 2, 0, simple_code),
        MethodSpec::static_method("enumVal", "()Ljava/lang/String;", 3, 0, enum_code),
        MethodSpec::static_method("boolConst", "()I", 2, 0, bool_code),
        MethodSpec::static_method("fmt", "()Ljava/lang/String;", 6, 0, fmt_code),
        MethodSpec::static_method("badLdc", "()V", 2, 0, bad_ldc),
        MethodSpec::static_method("badForName", "()V", 2, 0, bad_for_name),
        MethodSpec::static_method("badPut", "()V", 2, 0, bad_put),
    ]);
    let class = parse(&bytes);
    let mut host = TypedHost {
        classes: BTreeMap::new(),
    };

    let v1 = verify_wide_method(&class, "simpleName", "()Ljava/lang/String;").unwrap();
    assert_eq!(
        execute_verified_wide_method(&v1, &[], &mut host, DEFAULT_FUEL)
            .unwrap()
            .return_value,
        Some(WideValue::Str("Direction".to_string()))
    );
    let v2 = verify_wide_method(&class, "enumVal", "()Ljava/lang/String;").unwrap();
    assert_eq!(
        execute_verified_wide_method(&v2, &[], &mut host, DEFAULT_FUEL)
            .unwrap()
            .return_value,
        Some(WideValue::Str("NORTH".to_string()))
    );
    let v3 = verify_wide_method(&class, "boolConst", "()I").unwrap();
    assert_eq!(
        execute_verified_wide_method(&v3, &[], &mut host, DEFAULT_FUEL)
            .unwrap()
            .return_value,
        Some(WideValue::Int(1))
    );
    let v4 = verify_wide_method(&class, "fmt", "()Ljava/lang/String;").unwrap();
    assert_eq!(
        execute_verified_wide_method(&v4, &[], &mut host, DEFAULT_FUEL)
            .unwrap()
            .return_value,
        Some(WideValue::Str("dir=NORTH#07".to_string()))
    );

    assert!(matches!(
        verify_wide_method(&class, "badLdc", "()V"),
        Err(VmError::ForbiddenHostClass { .. })
    ));
    assert!(matches!(
        verify_wide_method(&class, "badForName", "()V"),
        Err(VmError::ForbiddenHostClass { .. })
    ));
    assert!(verify_wide_method(&class, "badPut", "()V").is_err());
}

#[test]
fn wide_stream_int_stream_collectors_and_optional_lambda() {
    // Part 1: IntStream.range + Collectors.joining + consumed-stream fail-closed via ClassAssembler
    let mut a = ClassAssembler::new("megu/test/StreamTest");
    let is_range = a.cp.interface_method_ref(
        "java/util/stream/IntStream",
        "range",
        "(II)Ljava/util/stream/IntStream;",
    );
    let is_sum = a
        .cp
        .interface_method_ref("java/util/stream/IntStream", "sum", "()I");
    let list_of3 = a.cp.interface_method_ref(
        "java/util/List",
        "of",
        "(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)Ljava/util/List;",
    );
    let col_stream = a
        .cp
        .interface_method_ref("java/util/List", "stream", "()Ljava/util/stream/Stream;");
    let join1 = a.cp.method_ref(
        "java/util/stream/Collectors",
        "joining",
        "(Ljava/lang/CharSequence;)Ljava/util/stream/Collector;",
    );
    let st_collect = a.cp.interface_method_ref(
        "java/util/stream/Stream",
        "collect",
        "(Ljava/util/stream/Collector;)Ljava/lang/Object;",
    );
    let s_a = a.cp.string("a");
    let s_b = a.cp.string("b");
    let s_c = a.cp.string("c");
    let s_comma = a.cp.string(",");

    let range_sum_code = code(&[
        &bc(0x04), // iconst_1
        &bc(BIPUSH),
        &[6],
        &invoke(INVOKESTATIC, is_range),
        &[0xB9],
        &is_sum.to_be_bytes(),
        &[1, 0],
        &bc(IRETURN),
    ]);
    let join_code = code(&[
        &[0x12, s_a as u8],
        &[0x12, s_b as u8],
        &[0x12, s_c as u8],
        &invoke(INVOKESTATIC, list_of3),
        &[0xB9],
        &col_stream.to_be_bytes(),
        &[1, 0],
        &[0x12, s_comma as u8],
        &invoke(INVOKESTATIC, join1),
        &[0xB9],
        &st_collect.to_be_bytes(),
        &[2, 0],
        &bc(0xB0),
    ]);
    let reuse_code = code(&[
        &bc(0x04),
        &bc(0x05),
        &invoke(INVOKESTATIC, is_range),
        &bc(0x59), // dup stream
        &[0xB9],
        &is_sum.to_be_bytes(),
        &[1, 0],
        &bc(0x57), // pop sum
        &[0xB9],
        &is_sum.to_be_bytes(),
        &[1, 0],
        &bc(IRETURN),
    ]);

    let bytes = a.finish(&[
        MethodSpec::static_method("rangeSum", "()I", 4, 0, range_sum_code),
        MethodSpec::static_method("joinList", "()Ljava/lang/String;", 4, 0, join_code),
        MethodSpec::static_method("reuseStream", "()I", 4, 0, reuse_code),
    ]);
    let class = parse(&bytes);
    let mut host = TypedHost {
        classes: BTreeMap::new(),
    };

    let v1 = verify_wide_method(&class, "rangeSum", "()I").unwrap();
    assert_eq!(
        execute_verified_wide_method(&v1, &[], &mut host, DEFAULT_FUEL)
            .unwrap()
            .return_value,
        Some(WideValue::Int(15))
    );
    let v2 = verify_wide_method(&class, "joinList", "()Ljava/lang/String;").unwrap();
    assert_eq!(
        execute_verified_wide_method(&v2, &[], &mut host, DEFAULT_FUEL)
            .unwrap()
            .return_value,
        Some(WideValue::Str("a,b,c".to_string()))
    );
    let v3 = verify_wide_method(&class, "reuseStream", "()I").unwrap();
    assert!(
        execute_verified_wide_method(&v3, &[], &mut host, DEFAULT_FUEL).is_err(),
        "reusing consumed IntStream must trap fail-closed"
    );

    // Part 2: Stream.filter/map/reduce/Optional.map reusing LambdaMetafactory + invoke_arena_lambda
    // Build a class calling Optional.of("hello").map(String::length).orElse(0)
    // via LambdaMetafactory targeting pure JDK `String.length()I` / same-class lambda!
    let mut entries: Vec<Vec<u8>> = Vec::new();
    let utf8 = |entries: &mut Vec<Vec<u8>>, s: &str| -> u16 {
        let mut e = vec![1u8];
        e.extend_from_slice(&(s.len() as u16).to_be_bytes());
        e.extend_from_slice(s.as_bytes());
        entries.push(e);
        entries.len() as u16
    };
    let cls = |entries: &mut Vec<Vec<u8>>, name: &str| -> u16 {
        let u = utf8(entries, name);
        let mut e = vec![7u8];
        e.extend_from_slice(&u.to_be_bytes());
        entries.push(e);
        entries.len() as u16
    };
    let nat = |entries: &mut Vec<Vec<u8>>, n: &str, d: &str| -> u16 {
        let nu = utf8(entries, n);
        let du = utf8(entries, d);
        let mut e = vec![12u8];
        e.extend_from_slice(&nu.to_be_bytes());
        e.extend_from_slice(&du.to_be_bytes());
        entries.push(e);
        entries.len() as u16
    };
    let mref = |entries: &mut Vec<Vec<u8>>, o: &str, n: &str, d: &str, tag: u8| -> u16 {
        let c = cls(entries, o);
        let nt = nat(entries, n, d);
        let mut e = vec![tag];
        e.extend_from_slice(&c.to_be_bytes());
        e.extend_from_slice(&nt.to_be_bytes());
        entries.push(e);
        entries.len() as u16
    };
    let mh = |entries: &mut Vec<Vec<u8>>, kind: u8, idx: u16| -> u16 {
        let mut e = vec![15u8, kind];
        e.extend_from_slice(&idx.to_be_bytes());
        entries.push(e);
        entries.len() as u16
    };
    let mt = |entries: &mut Vec<Vec<u8>>, d: &str| -> u16 {
        let du = utf8(entries, d);
        let mut e = vec![16u8];
        e.extend_from_slice(&du.to_be_bytes());
        entries.push(e);
        entries.len() as u16
    };
    let this_idx = cls(&mut entries, "megu/test/StreamLambdaTest");
    let super_idx = cls(&mut entries, "java/lang/Object");
    let code_idx = utf8(&mut entries, "Code");
    let bsm_attr_idx = utf8(&mut entries, "BootstrapMethods");
    let lmf_ref = mref(
        &mut entries,
        "java/lang/invoke/LambdaMetafactory",
        "metafactory",
        "(Ljava/lang/invoke/MethodHandles$Lookup;Ljava/lang/String;Ljava/lang/invoke/MethodType;Ljava/lang/invoke/MethodType;Ljava/lang/invoke/MethodHandle;Ljava/lang/invoke/MethodType;)Ljava/lang/invoke/CallSite;",
        10,
    );
    let lmf_mh = mh(&mut entries, 6, lmf_ref);
    let pred_mt = mt(&mut entries, "(I)Z");
    let pred_impl = mref(&mut entries, "megu/test/StreamLambdaTest", "lambda$gt2", "(I)Z", 10);
    let pred_mh = mh(&mut entries, 6, pred_impl);
    let unary_mt = mt(&mut entries, "(I)I");
    let unary_impl = mref(&mut entries, "megu/test/StreamLambdaTest", "lambda$mul10", "(I)I", 10);
    let unary_mh = mh(&mut entries, 6, unary_impl);
    let indy_pred_nat = nat(&mut entries, "test", "()Ljava/util/function/IntPredicate;");
    let mut indy_pred_e = vec![18u8];
    indy_pred_e.extend_from_slice(&0u16.to_be_bytes());
    indy_pred_e.extend_from_slice(&indy_pred_nat.to_be_bytes());
    entries.push(indy_pred_e);
    let indy_pred = entries.len() as u16;
    let indy_unary_nat = nat(&mut entries, "applyAsInt", "()Ljava/util/function/IntUnaryOperator;");
    let mut indy_unary_e = vec![18u8];
    indy_unary_e.extend_from_slice(&1u16.to_be_bytes());
    indy_unary_e.extend_from_slice(&indy_unary_nat.to_be_bytes());
    entries.push(indy_unary_e);
    let indy_unary = entries.len() as u16;
    let irange = mref(&mut entries, "java/util/stream/IntStream", "range", "(II)Ljava/util/stream/IntStream;", 11);
    let ifilter = mref(&mut entries, "java/util/stream/IntStream", "filter", "(Ljava/util/function/IntPredicate;)Ljava/util/stream/IntStream;", 11);
    let imap = mref(&mut entries, "java/util/stream/IntStream", "map", "(Ljava/util/function/IntUnaryOperator;)Ljava/util/stream/IntStream;", 11);
    let isum = mref(&mut entries, "java/util/stream/IntStream", "sum", "()I", 11);
    let run_name = utf8(&mut entries, "pipeline");
    let run_desc = utf8(&mut entries, "()I");
    let gt2_name = utf8(&mut entries, "lambda$gt2");
    let gt2_desc = utf8(&mut entries, "(I)Z");
    let mul10_name = utf8(&mut entries, "lambda$mul10");
    let mul10_desc = utf8(&mut entries, "(I)I");

    let pipeline_code = code(&[
        &bc(0x04), // iconst_1
        &bc(BIPUSH),
        &[6],
        &invoke(INVOKESTATIC, irange),
        &[0xBA],
        &indy_pred.to_be_bytes(),
        &[0, 0],
        &[0xB9],
        &ifilter.to_be_bytes(),
        &[2, 0],
        &[0xBA],
        &indy_unary.to_be_bytes(),
        &[0, 0],
        &[0xB9],
        &imap.to_be_bytes(),
        &[2, 0],
        &[0xB9],
        &isum.to_be_bytes(),
        &[1, 0],
        &bc(IRETURN),
    ]);
    let gt2_code = code(&[
        &bc(ILOAD_0),
        &bc(0x05), // iconst_2
        &[0xA4, 0, 5], // if_icmple -> offset 7
        &bc(0x04),
        &bc(IRETURN),
        &bc(0x03),
        &bc(IRETURN),
    ]);
    let mul10_code = code(&[&bc(ILOAD_0), &bc(BIPUSH), &[10], &bc(0x68), &bc(IRETURN)]);

    let enc_code = |ms: u16, ml: u16, cb: &[u8]| -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&ms.to_be_bytes());
        b.extend_from_slice(&ml.to_be_bytes());
        b.extend_from_slice(&(cb.len() as u32).to_be_bytes());
        b.extend_from_slice(cb);
        b.extend_from_slice(&0u16.to_be_bytes());
        b.extend_from_slice(&0u16.to_be_bytes());
        let mut attr = Vec::new();
        attr.extend_from_slice(&code_idx.to_be_bytes());
        attr.extend_from_slice(&(b.len() as u32).to_be_bytes());
        attr.extend_from_slice(&b);
        attr
    };
    let mut raw = Vec::new();
    raw.extend_from_slice(&0xCAFE_BABEu32.to_be_bytes());
    raw.extend_from_slice(&0u16.to_be_bytes());
    raw.extend_from_slice(&65u16.to_be_bytes());
    raw.extend_from_slice(&((entries.len() + 1) as u16).to_be_bytes());
    for e in &entries {
        raw.extend_from_slice(e);
    }
    raw.extend_from_slice(&0x0021u16.to_be_bytes());
    raw.extend_from_slice(&this_idx.to_be_bytes());
    raw.extend_from_slice(&super_idx.to_be_bytes());
    raw.extend_from_slice(&0u16.to_be_bytes()); // interfaces
    raw.extend_from_slice(&0u16.to_be_bytes()); // fields
    raw.extend_from_slice(&3u16.to_be_bytes()); // methods
    for (flags, n_i, d_i, ms, ml, cb) in [
        (0x0009u16, run_name, run_desc, 4u16, 0u16, pipeline_code.as_slice()),
        (0x000Au16, gt2_name, gt2_desc, 2u16, 1u16, gt2_code.as_slice()),
        (0x000Au16, mul10_name, mul10_desc, 2u16, 1u16, mul10_code.as_slice()),
    ] {
        raw.extend_from_slice(&flags.to_be_bytes());
        raw.extend_from_slice(&n_i.to_be_bytes());
        raw.extend_from_slice(&d_i.to_be_bytes());
        raw.extend_from_slice(&1u16.to_be_bytes());
        raw.extend_from_slice(&enc_code(ms, ml, cb));
    }
    raw.extend_from_slice(&1u16.to_be_bytes()); // 1 class attr: BootstrapMethods
    let mut bsm = Vec::new();
    bsm.extend_from_slice(&2u16.to_be_bytes());
    for (m1, mh_i, m2) in [(pred_mt, pred_mh, pred_mt), (unary_mt, unary_mh, unary_mt)] {
        bsm.extend_from_slice(&lmf_mh.to_be_bytes());
        bsm.extend_from_slice(&3u16.to_be_bytes());
        bsm.extend_from_slice(&m1.to_be_bytes());
        bsm.extend_from_slice(&mh_i.to_be_bytes());
        bsm.extend_from_slice(&m2.to_be_bytes());
    }
    raw.extend_from_slice(&bsm_attr_idx.to_be_bytes());
    raw.extend_from_slice(&(bsm.len() as u32).to_be_bytes());
    raw.extend_from_slice(&bsm);

    let lam_cls = parse(&raw);
    let v_pipe = verify_wide_method(&lam_cls, "pipeline", "()I").unwrap();
    // IntStream.range(1, 6).filter(x -> x > 2).map(x -> x * 10).sum() == (3+4+5)*10 == 120
    assert_eq!(
        execute_verified_wide_method(&v_pipe, &[], &mut host, DEFAULT_FUEL)
            .unwrap()
            .return_value,
        Some(WideValue::Int(120))
    );
}

#[test]
fn wide_logger_callback_info_readonly_aabb_and_dfu_codec() {
    let mut a = ClassAssembler::new("megu/test/SliceCTest");
    let get_logger = a.cp.method_ref(
        "org/slf4j/LoggerFactory",
        "getLogger",
        "(Ljava/lang/String;)Lorg/slf4j/Logger;",
    );
    let log_info = a.cp.interface_method_ref(
        "org/slf4j/Logger",
        "info",
        "(Ljava/lang/String;Ljava/lang/Object;)V",
    );
    let log_is_debug = a
        .cp
        .interface_method_ref("org/slf4j/Logger", "isDebugEnabled", "()Z");

    let cir_cls = a
        .cp
        .class("org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable");
    let cir_init = a.cp.method_ref(
        "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
        "<init>",
        "(Ljava/lang/String;Z)V",
    );
    let cir_set = a.cp.method_ref(
        "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
        "setReturnValue",
        "(Ljava/lang/Object;)V",
    );
    let cir_get_i = a.cp.method_ref(
        "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
        "getReturnValueI",
        "()I",
    );
    let int_box = a
        .cp
        .method_ref("java/lang/Integer", "valueOf", "(I)Ljava/lang/Integer;");

    let dr_success = a.cp.method_ref(
        "com/mojang/serialization/DataResult",
        "success",
        "(Ljava/lang/Object;)Lcom/mojang/serialization/DataResult;",
    );
    let dr_is_ok = a.cp.interface_method_ref(
        "com/mojang/serialization/DataResult",
        "isSuccess",
        "()Z",
    );
    let codec_int = a.cp.field_ref(
        "com/mojang/serialization/Codec",
        "INT",
        "Lcom/mojang/serialization/codecs/PrimitiveCodec;",
    );
    let codec_field = a.cp.interface_method_ref(
        "com/mojang/serialization/codecs/PrimitiveCodec",
        "fieldOf",
        "(Ljava/lang/String;)Lcom/mojang/serialization/MapCodec;",
    );
    let mc_codec = a.cp.method_ref(
        "com/mojang/serialization/MapCodec",
        "codec",
        "()Lcom/mojang/serialization/Codec;",
    );
    let guava_list = a.cp.method_ref(
        "com/google/common/collect/Lists",
        "newArrayList",
        "()Ljava/util/ArrayList;",
    );
    let list_size = a
        .cp
        .interface_method_ref("java/util/List", "size", "()I");
    let aabb_max_x = a
        .cp
        .field_ref("net/minecraft/world/phys/AABB", "maxX", "D");

    let s_name = a.cp.string("megu");
    let s_msg = a.cp.string("val={}");
    let s_val = a.cp.string("ok");

    // 1. Logger sink: getLogger -> info("val={}", "ok") -> isDebugEnabled() == 0
    let log_code = code(&[
        &[0x12, s_name as u8],
        &invoke(INVOKESTATIC, get_logger),
        &bc(0x59),
        &[0x12, s_msg as u8],
        &[0x12, s_val as u8],
        &[0xB9],
        &log_info.to_be_bytes(),
        &[3, 0],
        &[0xB9],
        &log_is_debug.to_be_bytes(),
        &[1, 0],
        &bc(IRETURN),
    ]);

    // 2. CallbackInfoReturnable("megu", true) -> setReturnValue(42) -> getReturnValueI() == 42
    let cir_code = code(&[
        &[0xBB],
        &cir_cls.to_be_bytes(),
        &bc(0x59),
        &[0x12, s_name as u8],
        &bc(0x04), // cancellable = true
        &invoke(0xB7, cir_init),
        &bc(0x59),
        &bc(BIPUSH),
        &[42],
        &invoke(INVOKESTATIC, int_box),
        &invoke(INVOKEVIRTUAL, cir_set),
        &invoke(INVOKEVIRTUAL, cir_get_i),
        &bc(IRETURN),
    ]);

    // 3. Non-cancellable CallbackInfoReturnable.setReturnValue traps fail-closed
    let cir_noncancel_code = code(&[
        &[0xBB],
        &cir_cls.to_be_bytes(),
        &bc(0x59),
        &[0x12, s_name as u8],
        &bc(0x03), // cancellable = false
        &invoke(0xB7, cir_init),
        &bc(BIPUSH),
        &[1],
        &invoke(INVOKESTATIC, int_box),
        &invoke(INVOKEVIRTUAL, cir_set),
        &bc(RETURN),
    ]);

    // 4. DFU Codec.INT.fieldOf("megu").codec() + DataResult.success("ok").isSuccess() + Lists.newArrayList().size() == 1
    let dfu_code = code(&[
        &[0xB2],
        &codec_int.to_be_bytes(),
        &[0x12, s_name as u8],
        &[0xB9],
        &codec_field.to_be_bytes(),
        &[2, 0],
        &invoke(INVOKEVIRTUAL, mc_codec),
        &bc(0x57), // pop Codec
        &invoke(INVOKESTATIC, guava_list),
        &[0xB9],
        &list_size.to_be_bytes(),
        &[1, 0],
        &[0x12, s_val as u8],
        &invoke(INVOKESTATIC, dr_success),
        &[0xB9],
        &dr_is_ok.to_be_bytes(),
        &[1, 0],
        &bc(0x60), // iadd (0 + 1 = 1)
        &bc(IRETURN),
    ]);

    // 5. Fail-closed: putfield AABB.maxX must reject at verification!
    let bad_aabb_write = code(&[
        &bc(0x01), // aconst_null
        &bc(0x0E), // dconst_0
        &[0xB5],
        &aabb_max_x.to_be_bytes(),
        &bc(RETURN),
    ]);

    let bytes = a.finish(&[
        MethodSpec::static_method("logTest", "()I", 4, 0, log_code),
        MethodSpec::static_method("cirTest", "()I", 5, 0, cir_code),
        MethodSpec::static_method("cirNonCancel", "()V", 5, 0, cir_noncancel_code),
        MethodSpec::static_method("dfuAndGuava", "()I", 4, 0, dfu_code),
        MethodSpec::static_method("badAabbPut", "()V", 4, 0, bad_aabb_write),
    ]);
    let class = parse(&bytes);
    let mut host = TypedHost {
        classes: BTreeMap::new(),
    };

    let v1 = verify_wide_method(&class, "logTest", "()I").unwrap();
    assert_eq!(
        execute_verified_wide_method(&v1, &[], &mut host, DEFAULT_FUEL)
            .unwrap()
            .return_value,
        Some(WideValue::Int(0))
    );
    let v2 = verify_wide_method(&class, "cirTest", "()I").unwrap();
    assert_eq!(
        execute_verified_wide_method(&v2, &[], &mut host, DEFAULT_FUEL)
            .unwrap()
            .return_value,
        Some(WideValue::Int(42))
    );
    let v3 = verify_wide_method(&class, "cirNonCancel", "()V").unwrap();
    assert!(
        execute_verified_wide_method(&v3, &[], &mut host, DEFAULT_FUEL).is_err(),
        "non-cancellable CallbackInfoReturnable.setReturnValue must fail closed"
    );
    let v4 = verify_wide_method(&class, "dfuAndGuava", "()I").unwrap();
    assert_eq!(
        execute_verified_wide_method(&v4, &[], &mut host, DEFAULT_FUEL)
            .unwrap()
            .return_value,
        Some(WideValue::Int(1))
    );
    assert!(verify_wide_method(&class, "badAabbPut", "()V").is_err());
}
