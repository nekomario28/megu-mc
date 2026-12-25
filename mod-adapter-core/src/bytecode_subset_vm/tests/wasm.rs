// SPDX-License-Identifier: LGPL-3.0-or-later
//! WebAssembly lowering, module structure, and the `megu_v1` rev3 host-import contract.

use super::*;

#[test]
fn emitted_module_is_structured_wasm_mvp() {
    let module = emit(&tick_plus_five_class(), "onTick", "(J)I");
    assert_valid_section_layout(&module);
    assert_eq!(module.exported_functions, vec![
        "megu_on_tick".to_string(),
        "megu_abi_version".to_string()
    ]);
    assert!(module.required_imports.is_empty(), "pure math needs no imports");
    assert_eq!(module.max_locals, 2);
    // Deterministic byte-for-byte output.
    let again = emit(&tick_plus_five_class(), "onTick", "(J)I");
    assert_eq!(module.wasm_bytes, again.wasm_bytes);
}

#[test]
fn emitted_module_executes_in_the_megu_wasm_runtime() {
    let module = emit(&tick_plus_five_class(), "onTick", "(J)I");
    let mut guest = load_into_runtime(&module);
    assert_eq!(guest.abi_version(), 1);
    assert_eq!(guest.on_tick(37).expect("tick runs"), 42);
    assert_eq!(guest.on_tick(0).expect("tick runs"), 5);
}

#[test]
fn emitted_branching_loop_and_switch_modules_load_and_run() {
    // Branch: (J)I -> tick > 100 ? 1 : 0
    let mut a = ClassAssembler::new("com/example/Gate");
    let hundred = a.cp.long(100);
    let body = code(&[
        &bc(LLOAD_0),
        &ldc2(hundred),
        &bc(LCMP),
        &branch(IFLE, 5), // ifle -> offset 10 (iconst_0)
        &bc(ICONST_1),
        &bc(IRETURN),
        &bc(ICONST_0),
        &bc(IRETURN),
    ]);
    let bytes = a.finish(&[MethodSpec::static_method("gate", "(J)I", 4, 2, body)]);
    let module = emit(&bytes, "gate", "(J)I");
    let mut guest = load_into_runtime(&module);
    assert_eq!(guest.on_tick(101).unwrap(), 1);
    assert_eq!(guest.on_tick(100).unwrap(), 0);

    // Loop: (J)I -> sum of 0..n
    //   0: iconst_0; 1: istore_3; 2: iconst_0; 3: istore_2;
    //   4: iload_2; 5: i2l; 6: lload_0; 7: lcmp; 8: ifge -> 21;
    //  11: iload_3; 12: iload_2; 13: iadd; 14: istore_3;
    //  15: iinc 2 1; 18: goto -> 4; 21: iload_3; 22: ireturn
    let a = ClassAssembler::new("com/example/Sum");
    let body = code(&[
        &bc(ICONST_0),
        &bc(ISTORE_3),
        &bc(ICONST_0),
        &bc(ISTORE_2),
        &bc(ILOAD_2),
        &bc(I2L),
        &bc(LLOAD_0),
        &bc(LCMP),
        &branch(IFGE, 13),
        &bc(ILOAD_3),
        &bc(ILOAD_2),
        &bc(IADD),
        &bc(ISTORE_3),
        &[IINC, 2, 1],
        &branch(GOTO, -14),
        &bc(ILOAD_3),
        &bc(IRETURN),
    ]);
    let bytes = a.finish(&[MethodSpec::static_method("sum", "(J)I", 4, 4, body)]);
    let module = emit(&bytes, "sum", "(J)I");
    let mut guest = load_into_runtime(&module);
    assert_eq!(guest.on_tick(5).unwrap(), 10);
    assert_eq!(guest.on_tick(1).unwrap(), 0);
    assert_eq!(guest.on_tick(0).unwrap(), 0);

    // Switch: (J)I -> tableswitch on `(int) tick`.
    let body = table_switch_body(&[LLOAD_0, L2I], 0);
    let a = ClassAssembler::new("com/example/SwitchTick");
    let bytes = a.finish(&[MethodSpec::static_method("pick", "(J)I", 2, 2, body)]);
    let module = emit(&bytes, "pick", "(J)I");
    let mut guest = load_into_runtime(&module);
    assert_eq!(guest.on_tick(0).unwrap(), 10);
    assert_eq!(guest.on_tick(2).unwrap(), 12);
    assert_eq!(guest.on_tick(9).unwrap(), 0);
}

#[test]
fn emitted_module_reports_host_imports_and_fails_closed_without_abi_extension() {
    let mut a = ClassAssembler::new("com/example/Timer");
    let game_time = a.cp.method_ref("net/minecraft/world/level/Level", "getGameTime", "()J");
    let body = code(&[
        &bc(ALOAD_0),
        &invoke(INVOKEVIRTUAL, game_time),
        &bc(L2I),
        &bc(IRETURN),
    ]);
    let bytes = a.finish(&[MethodSpec::static_method("time", "(Ljava/lang/Object;)I", 2, 1, body)]);
    let class = parse(&bytes);
    let method = verify_wide_method(&class, "time", "(Ljava/lang/Object;)I").unwrap();
    let module = emit_wasm_from_verified(
        &method,
        &WasmEmitOptions {
            // A non-ABI name keeps the ABI signature check out of the way
            // so the assertion below is about the unbound import.
            export_name: "megu_hook_entry".to_string(),
            emit_abi_version_export: true,
            import_module: "megu_v1".to_string(),
            ..WasmEmitOptions::default()
        },
    )
    .expect("method lowers");
    assert_valid_section_layout(&module);
    assert_eq!(
        module.required_imports,
        vec!["host_level_get_game_time".to_string()]
    );
    assert!(wasm_sections(&module.wasm_bytes)
        .iter()
        .any(|(id, _)| *id == 2));
    // The current ABI does not bind `host_level_get_game_time`, so the
    // runtime must reject the module instead of silently skipping work.
    let outcome = megu_wasm_mod_runtime::WasmMod::from_wasm(
        &module.wasm_bytes,
        stub_host(),
        megu_wasm_mod_runtime::CapabilitySet::default(),
        megu_wasm_mod_runtime::ModConfig::default(),
    );
    assert!(outcome.is_err(), "unbound imports must fail closed");
}

#[test]
fn emitted_loops_are_fuel_bounded_in_the_runtime() {
    // goto 0 is a legal infinite loop the verifier accepts; the runtime
    // fuel budget must stop it, not the host tick loop.
    let a = ClassAssembler::new("com/example/Spin");
    let body = vec![GOTO, 0, 0];
    let bytes = a.finish(&[MethodSpec::static_method("spin", "(J)I", 1, 2, body)]);
    let module = emit(&bytes, "spin", "(J)I");
    let mut guest = load_into_runtime(&module);
    assert!(guest.on_tick(1).is_err(), "infinite loop must fault");
    assert!(guest.quarantined().is_some(), "mod must be quarantined");
}

#[test]
fn lowering_fails_closed_for_constructs_it_cannot_represent() {
    // A `ldc` string constant has no data segment.
    let mut a = ClassAssembler::new("com/example/Str");
    let message = a.cp.string("hello");
    let body = code(&[
        &[0x12, message as u8], // ldc "hello"
        &bc(0x57),              // pop
        &bc(ICONST_0),
        &bc(IRETURN),
    ]);
    let bytes = a.finish(&[MethodSpec::static_method("has", "(J)I", 2, 2, body)]);
    let class = parse(&bytes);
    let method = verify_wide_method(&class, "has", "(J)I").expect("verifies");
    let error = emit_wasm_from_verified(&method, &WasmEmitOptions::default())
        .expect_err("string constants must not lower");
    assert!(
        matches!(error, VmError::UnsupportedWasmLowering(_)),
        "{error:?}"
    );

    // Mod-owned field access has no memory layout yet.
    let mut a = ClassAssembler::new("com/example/Field");
    let count = a.cp.field_ref("com/example/Field", "count", "I");
    let body = code(&[&bc(ALOAD_0), &field(GETFIELD, count), &bc(IRETURN)]);
    let bytes = a.finish(&[MethodSpec::static_method("count", "(Ljava/lang/Object;)I", 2, 1, body)]);
    let class = parse(&bytes);
    let method = verify_wide_method(&class, "count", "(Ljava/lang/Object;)I").unwrap();
    let error = emit_wasm_from_verified(&method, &WasmEmitOptions::default())
        .expect_err("field access must not lower");
    assert!(
        matches!(error, VmError::UnsupportedWasmLowering(_)),
        "{error:?}"
    );

    // `drem` has no MVP opcode.
    let a = ClassAssembler::new("com/example/Rem");
    let body = code(&[&bc(DCONST_1), &bc(DCONST_1), &bc(0x73), &bc(DRETURN)]);
    let bytes = a.finish(&[MethodSpec::static_method("rem", "(J)D", 4, 2, body)]);
    let class = parse(&bytes);
    let method = verify_wide_method(&class, "rem", "(J)D").unwrap();
    let error = emit_wasm_from_verified(&method, &WasmEmitOptions::default())
        .expect_err("drem must not lower");
    assert!(
        matches!(error, VmError::UnsupportedWasmLowering(_)),
        "{error:?}"
    );
}

#[test]
fn emitted_idiv_keeps_the_jvm_min_div_minus_one_wrap() {
    // (J)I: (-2147483648 / -1) must wrap to i32::MIN, not trap.
    let mut a = ClassAssembler::new("com/example/Div");
    let min = a.cp.int(i32::MIN);
    let body = code(&[
        &[0x12, min as u8],
        &bc(0x02), // iconst_m1
        &bc(0x6C), // idiv
        &bc(IRETURN),
    ]);
    let bytes = a.finish(&[MethodSpec::static_method("div", "(J)I", 2, 2, body)]);
    let module = emit(&bytes, "div", "(J)I");
    let mut guest = load_into_runtime(&module);
    assert_eq!(guest.on_tick(0).unwrap(), i32::MIN);
}

#[test]
fn emitted_nan_comparison_matches_the_interpreter() {
    // ()I with `dcmpl(NaN, NaN)` and `dcmpg(NaN, NaN)` lowered, then made
    // callable through the tick ABI by ignoring the tick argument.
    let mut a = ClassAssembler::new("com/example/Cmp");
    let nan = a.cp.double(f64::NAN);
    let body = code(&[
        &ldc2(nan),
        &ldc2(nan),
        &bc(DCMPL),
        &bc(IRETURN),
    ]);
    let bytes = a.clone().finish(&[MethodSpec::static_method("cmp", "(J)I", 4, 2, body)]);
    let module = emit(&bytes, "cmp", "(J)I");
    let mut guest = load_into_runtime(&module);
    assert_eq!(guest.on_tick(0).unwrap(), -1);

    let body = code(&[&ldc2(nan), &ldc2(nan), &bc(DCMPG), &bc(IRETURN)]);
    let bytes = a.clone().finish(&[MethodSpec::static_method("cmp", "(J)I", 4, 2, body)]);
    let module = emit(&bytes, "cmp", "(J)I");
    let mut guest = load_into_runtime(&module);
    assert_eq!(guest.on_tick(0).unwrap(), 1);
}

#[test]
fn emitted_saturating_conversions_match_the_interpreter() {
    let mut a = ClassAssembler::new("com/example/Sat");
    let big = a.cp.float(1e20);
    let nan = a.cp.float(f32::NAN);
    let body = code(&[&[0x12, big as u8], &bc(F2I), &bc(IRETURN)]);
    let bytes = a.clone().finish(&[MethodSpec::static_method("max", "(J)I", 2, 2, body)]);
    let module = emit(&bytes, "max", "(J)I");
    let mut guest = load_into_runtime(&module);
    assert_eq!(guest.on_tick(0).unwrap(), i32::MAX);

    let body = code(&[&[0x12, nan as u8], &bc(F2I), &bc(IRETURN)]);
    let bytes = a.finish(&[MethodSpec::static_method("nan", "(J)I", 2, 2, body)]);
    let module = emit(&bytes, "nan", "(J)I");
    let mut guest = load_into_runtime(&module);
    assert_eq!(guest.on_tick(0).unwrap(), 0);
}

#[test]
fn emitted_long_shifts_match_the_interpreter() {
    // (J)I: (int)(tick >>> 32) exercises i64 shift + wrap.
    let a = ClassAssembler::new("com/example/Shift");
    let body = code(&[
        &bc(LLOAD_0),
        &[BIPUSH, 32],
        &bc(LUSHR),
        &bc(L2I),
        &bc(IRETURN),
    ]);
    let bytes = a.finish(&[MethodSpec::static_method("high", "(J)I", 4, 2, body)]);
    let module = emit(&bytes, "high", "(J)I");
    let mut guest = load_into_runtime(&module);
    assert_eq!(guest.on_tick(1i64 << 40).unwrap(), 1 << 8);
}

// -------------------------------------------------------------------
// Rev-3 (`megu_v1` contract revision 3) import bindings and the entry
// trampoline
// -------------------------------------------------------------------

#[test]
fn rev3_bindings_match_the_wire_contract() {
    let set_canceled = HostCallKind::EventSetCanceled
        .rev3_binding()
        .expect("bound");
    assert_eq!(set_canceled.import, "host_event_set_i32");
    assert_eq!(
        set_canceled.params,
        vec![WideType::Ref, WideType::Int, WideType::Int]
    );
    assert_eq!(set_canceled.result, Some(WideType::Int));
    assert_eq!(
        set_canceled.layout,
        ImportLayout::EventField(REV3_EVENT_FIELD_CANCELLED)
    );
    assert_eq!(set_canceled.bridge, ImportResultBridge::DropStatus);

    let cancel = HostCallKind::EventCancel.rev3_binding().expect("bound");
    assert_eq!(cancel.import, "host_event_cancel");
    assert_eq!(cancel.params, vec![WideType::Ref]);
    assert_eq!(cancel.result, Some(WideType::Int));
    assert_eq!(cancel.bridge, ImportResultBridge::DropStatus);

    let is_canceled = HostCallKind::EventIsCanceled
        .rev3_binding()
        .expect("bound");
    assert_eq!(is_canceled.import, "host_event_get_i32");
    assert_eq!(
        is_canceled.layout,
        ImportLayout::EventField(REV3_EVENT_FIELD_CANCELLED)
    );

    let get_damage = HostCallKind::EventGetDamage
        .rev3_binding()
        .expect("bound");
    assert_eq!(get_damage.import, "host_event_get_f32");
    assert_eq!(get_damage.result, Some(WideType::Float));
    assert_eq!(
        get_damage.layout,
        ImportLayout::EventField(REV3_EVENT_FIELD_DAMAGE)
    );
    let set_damage = HostCallKind::EventSetDamage
        .rev3_binding()
        .expect("bound");
    assert_eq!(set_damage.import, "host_event_set_f32");
    assert_eq!(set_damage.bridge, ImportResultBridge::DropStatus);

    let get_entity = HostCallKind::EventGetEntity
        .rev3_binding()
        .expect("bound");
    assert_eq!(
        get_entity.layout,
        ImportLayout::EventField(REV3_EVENT_FIELD_ENTITY_HANDLE)
    );
    let get_player = HostCallKind::EventGetPlayer
        .rev3_binding()
        .expect("bound");
    assert_eq!(
        get_player.layout,
        ImportLayout::EventField(REV3_EVENT_FIELD_PLAYER_HANDLE)
    );

    let get_health = HostCallKind::PlayerGetHealth
        .rev3_binding()
        .expect("bound");
    assert_eq!(get_health.import, "host_entity_get_health");
    assert_eq!(get_health.result, Some(WideType::Float));
    let set_health = HostCallKind::PlayerSetHealth
        .rev3_binding()
        .expect("bound");
    assert_eq!(set_health.import, "host_entity_set_health");
    assert_eq!(set_health.bridge, ImportResultBridge::DropStatus);

    let hurt = ModHostCall::EntityHurt.rev3_binding().expect("bound");
    assert_eq!(hurt.import, "host_entity_hurt");
    assert_eq!(hurt.bridge, ImportResultBridge::StatusAsBool);

    // Everything the contract does not bind fails the lowering instead of
    // emitting an import the runtime would reject.
    assert!(HostCallKind::EventGetPos.rev3_binding().is_err());
    assert!(HostCallKind::EventGetLevel.rev3_binding().is_err());
    assert!(HostCallKind::EventGetBlockState.rev3_binding().is_err());
    assert!(HostCallKind::PlayerSendMessage.rev3_binding().is_err());
    assert!(HostCallKind::MathMaxFloat.rev3_binding().is_err());
    assert!(ModHostCall::EntityGetPosY.rev3_binding().is_err());
}

/// The real `seedprotect` handler shape — an *instance* method whose
/// `aload_1` is the event argument — lowered through the rev-3 trampoline.
#[test]
fn rev3_entry_trampoline_lowers_a_lifted_instance_handler() {
    const TRAMPLE: &str =
        "net/neoforged/neoforge/event/level/BlockEvent$FarmlandTrampleEvent";
    const TRAMPLE_DESC: &str = "(Lnet/neoforged/neoforge/event/level/BlockEvent$FarmlandTrampleEvent;)V";
    let mut a = ClassAssembler::new("com/example/SeedProtect");
    let set_canceled = a.cp.method_ref(TRAMPLE, "setCanceled", "(Z)V");
    let bytes = a.finish(&[MethodSpec::new(
        "onFarmlandTrample",
        TRAMPLE_DESC,
        2,
        2,
        code(&[
            &bc(ALOAD_1),
            &bc(ICONST_1),
            &invoke(INVOKEVIRTUAL, set_canceled),
            &bc(RETURN),
        ]),
    )]);
    let class = parse(&bytes);
    let method = verify_wide_method(&class, "onFarmlandTrample", TRAMPLE_DESC)
        .expect("handler verifies");
    let module = emit_wasm_from_verified(
        &method,
        &WasmEmitOptions {
            export_name: "megu_on_event".to_string(),
            emit_abi_version_export: true,
            import_module: "megu_v1".to_string(),
            import_abi: WasmImportAbi::Rev3,
            instance_method: true,
            event_entry_trampoline: true,
        },
    )
    .expect("handler lowers");
    assert_valid_section_layout(&module);
    assert_eq!(
        module.exported_functions,
        vec!["megu_on_event".to_string(), "megu_abi_version".to_string()]
    );
    assert_eq!(
        module.required_imports,
        vec![
            "host_event_set_i32".to_string(),
            "host_event_get_i32".to_string()
        ]
    );

    let host = Rev3RecordingHost::default();
    let calls = host.calls.clone();
    let cancelled = host.cancelled.clone();
    let mut guest = rev3_guest(&module, host);
    assert_eq!(guest.on_event(1, 9).expect("event runs"), 1);
    assert_eq!(&*cancelled.borrow(), &vec![9]);
    assert_eq!(
        &*calls.borrow(),
        &vec![
            "event_set_i32(9,7,1)".to_string(),
            "event_get_i32(9,7)".to_string(),
        ]
    );
}

#[test]
fn rev3_entry_trampoline_reports_allow_for_a_damage_only_body() {
    const DAMAGE: &str =
        "net/neoforged/neoforge/event/entity/living/LivingDamageEvent$Pre";
    const DAMAGE_DESC: &str =
        "(Lnet/neoforged/neoforge/event/entity/living/LivingDamageEvent$Pre;)V";
    let mut a = ClassAssembler::new("com/example/DamageHook");
    let get_new = a.cp.method_ref(DAMAGE, "getNewDamage", "()F");
    let set_new = a.cp.method_ref(DAMAGE, "setNewDamage", "(F)V");
    let half = a.cp.float(0.5);
    let bytes = a.finish(&[MethodSpec::new(
        "onDamage",
        DAMAGE_DESC,
        3,
        2,
        code(&[
            &bc(ALOAD_1),
            &bc(ALOAD_1),
            &invoke(INVOKEVIRTUAL, get_new),
            &[0x12, half as u8],    // ldc 0.5f
            &bc(0x6A),             // fmul
            &invoke(INVOKEVIRTUAL, set_new),
            &bc(RETURN),
        ]),
    )]);
    let class = parse(&bytes);
    let method = verify_wide_method(&class, "onDamage", DAMAGE_DESC).expect("verifies");
    let module = emit_wasm_from_verified(
        &method,
        &WasmEmitOptions {
            export_name: "megu_on_event".to_string(),
            emit_abi_version_export: true,
            import_module: "megu_v1".to_string(),
            import_abi: WasmImportAbi::Rev3,
            instance_method: true,
            event_entry_trampoline: true,
        },
    )
    .expect("lowers");
    assert_eq!(
        module.required_imports,
        vec![
            "host_event_get_f32".to_string(),
            "host_event_set_f32".to_string()
        ],
        "a body that never touches cancellation must not read the flag"
    );

    let host = Rev3RecordingHost::default();
    *host.damage.borrow_mut() = 8.0;
    let damage = host.damage.clone();
    let calls = host.calls.clone();
    let mut guest = rev3_guest(&module, host);
    assert_eq!(
        guest.on_event(1, 4).expect("event runs"),
        0,
        "EVENT_RESULT_ALLOW when the body only rewrites damage"
    );
    assert_eq!(*damage.borrow(), 4.0);
    assert_eq!(
        &*calls.borrow(),
        &vec![
            "event_get_f32(4,1)".to_string(),
            "event_set_f32(4,1,4)".to_string(),
        ]
    );
}

#[test]
fn rev3_lowering_fails_closed_for_calls_the_contract_does_not_bind() {
    const TRAMPLE: &str =
        "net/neoforged/neoforge/event/level/BlockEvent$FarmlandTrampleEvent";
    const TRAMPLE_DESC: &str = "(Lnet/neoforged/neoforge/event/level/BlockEvent$FarmlandTrampleEvent;)V";
    let mut a = ClassAssembler::new("com/example/PosHook");
    let get_pos = a.cp.method_ref(TRAMPLE, "getPos", "()Lnet/minecraft/core/BlockPos;");
    let bytes = a.finish(&[MethodSpec::new(
        "onTrample",
        TRAMPLE_DESC,
        1,
        2,
        code(&[
            &bc(ALOAD_1),
            &invoke(INVOKEVIRTUAL, get_pos),
            &bc(0x57), // pop
            &bc(RETURN),
        ]),
    )]);
    let class = parse(&bytes);
    let method = verify_wide_method(&class, "onTrample", TRAMPLE_DESC).expect("verifies");
    let error = emit_wasm_from_verified(
        &method,
        &WasmEmitOptions {
            export_name: "megu_on_event".to_string(),
            emit_abi_version_export: true,
            import_module: "megu_v1".to_string(),
            import_abi: WasmImportAbi::Rev3,
            instance_method: true,
            event_entry_trampoline: true,
        },
    )
    .expect_err("rev 3 cannot express an object-handle event accessor");
    assert!(
        matches!(&error, VmError::UnsupportedWasmLowering(message) if message.contains("object handle")),
        "{error:?}"
    );

    // The trampoline is a rev-3 shape; the VM vocabulary cannot report a
    // cancellation status, so the combination fails instead of guessing.
    let module_error = emit_wasm_from_verified(
        &method,
        &WasmEmitOptions {
            export_name: "megu_on_event".to_string(),
            emit_abi_version_export: true,
            import_module: "megu_v1".to_string(),
            import_abi: WasmImportAbi::Vm,
            instance_method: true,
            event_entry_trampoline: true,
        },
    )
    .expect_err("the trampoline needs the rev-3 contract");
    assert!(
        matches!(module_error, VmError::UnsupportedWasmLowering(_)),
        "{module_error:?}"
    );

    // An instance handler that reads `this` has no representation: the
    // emitted function carries no receiver parameter, so the lowering
    // fails closed instead of letting the body read a null handle.
    let a = ClassAssembler::new("com/example/ThisHook");
    let bytes = a.finish(&[MethodSpec::new(
        "onTrample",
        TRAMPLE_DESC,
        1,
        2,
        code(&[&bc(ALOAD_0), &bc(0x57), &bc(RETURN)]),
    )]);
    let class = parse(&bytes);
    let method = verify_wide_method(&class, "onTrample", TRAMPLE_DESC).expect("verifies");
    let this_error = emit_wasm_from_verified(
        &method,
        &WasmEmitOptions {
            export_name: "megu_on_event".to_string(),
            emit_abi_version_export: true,
            import_module: "megu_v1".to_string(),
            import_abi: WasmImportAbi::Rev3,
            instance_method: true,
            event_entry_trampoline: true,
        },
    )
    .expect_err("reading `this` must not lower");
    assert!(
        matches!(&this_error, VmError::UnsupportedWasmLowering(message) if message.contains("`this`")),
        "{this_error:?}"
    );
}

#[test]
fn abi_version_export_is_optional() {
    let class = parse(&tick_plus_five_class());
    let method = verify_wide_method(&class, "onTick", "(J)I").unwrap();
    let module = emit_wasm_from_verified(
        &method,
        &WasmEmitOptions {
            export_name: "megu_custom".to_string(),
            emit_abi_version_export: false,
            import_module: "env".to_string(),
            ..WasmEmitOptions::default()
        },
    )
    .expect("lowers");
    assert_eq!(module.exported_functions, vec!["megu_custom".to_string()]);
    assert_valid_section_layout(&module);
    let sections = wasm_sections(&module.wasm_bytes);
    assert!(sections.iter().all(|(id, _)| *id != 2), "no imports emitted");
}
