// SPDX-License-Identifier: LGPL-3.0-or-later
//! Mod-owned field access, multi-subsystem host calls, and the forbidden host families.

use super::*;

#[test]
fn mod_owned_field_round_trip_through_the_field_store() {
    let mut a = ClassAssembler::new("com/example/Counter");
    let count = a.cp.field_ref("com/example/Counter", "count", "I");
    // bump(Ljava/lang/Object;)I:
    //   aload_0; aload_0; getfield count; iconst_1; iadd;
    //   putfield count; aload_0; getfield count; ireturn
    let bump = code(&[
        &bc(ALOAD_0),
        &bc(ALOAD_0),
        &field(GETFIELD, count),
        &bc(ICONST_1),
        &bc(IADD),
        &field(PUTFIELD, count),
        &bc(ALOAD_0),
        &field(GETFIELD, count),
        &bc(IRETURN),
    ]);
    let bytes = a.finish(&[MethodSpec::static_method("bump", "(Ljava/lang/Object;)I", 4, 1, bump)]);
    let class = parse(&bytes);
    let method = verify_wide_method(&class, "bump", "(Ljava/lang/Object;)I").unwrap();
    let mut host = ModFieldHost::new(WideHost::default());
    for want in [1, 2, 3] {
        let result =
            execute_verified_wide_method(&method, &[WideValue::Ref(1)], &mut host, DEFAULT_FUEL)
                .expect("bump runs");
        assert_eq!(result.return_value, Some(WideValue::Int(want)));
    }
    assert_eq!(host.fields().len(), 1);
}

#[test]
fn wide_mod_owned_fields_keep_category_2_values() {
    let mut a = ClassAssembler::new("com/example/Boss");
    let cooldown = a.cp.field_ref("com/example/Boss", "cooldown", "J");
    // set(Ljava/lang/Object;J)V: aload_0; lload_1; putfield cooldown; return
    // get(Ljava/lang/Object;)J:   aload_0; getfield cooldown; lreturn
    let set = code(&[
        &bc(ALOAD_0),
        &bc(0x1F), // lload_1
        &field(PUTFIELD, cooldown),
        &bc(RETURN),
    ]);
    let get = code(&[
        &bc(ALOAD_0),
        &field(GETFIELD, cooldown),
        &bc(LRETURN),
    ]);
    let bytes = a.finish(&[
        MethodSpec::static_method("set", "(Ljava/lang/Object;J)V", 4, 3, set),
        MethodSpec::static_method("get", "(Ljava/lang/Object;)J", 4, 1, get),
    ]);
    let class = parse(&bytes);
    let set = verify_wide_method(&class, "set", "(Ljava/lang/Object;J)V").unwrap();
    let get = verify_wide_method(&class, "get", "(Ljava/lang/Object;)J").unwrap();
    let mut host = ModFieldHost::new(WideHost::default());
    execute_verified_wide_method(
        &set,
        &[WideValue::Ref(1), WideValue::Long(1200)],
        &mut host,
        DEFAULT_FUEL,
    )
    .expect("set runs");
    let result = execute_verified_wide_method(
        &get,
        &[WideValue::Ref(1)],
        &mut host,
        DEFAULT_FUEL,
    )
    .expect("get runs");
    assert_eq!(result.return_value, Some(WideValue::Long(1200)));
}

#[test]
fn foreign_and_non_scalar_fields_are_rejected_statically() {
    for (owner, name, descriptor) in [
        ("net/minecraft/world/entity/Entity", "health", "F"),
        ("net/minecraft/world/entity/LivingEntity", "health", "F"),
        ("java/lang/System", "out", "Ljava/io/PrintStream;"),
        ("com/other/Mod", "secret", "I"),
        // A mod-owned object field is not a supported scalar.
        ("com/example/Owner", "pos", "Lnet/minecraft/core/BlockPos;"),
        // Array fields stay out of the scalar set.
        ("com/example/Owner", "slots", "[I"),
    ] {
        let mut a = ClassAssembler::new("com/example/Owner");
        let reference = a.cp.field_ref(owner, name, descriptor);
        let body = code(&[&bc(ALOAD_0), &field(GETFIELD, reference), &bc(RETURN)]);
        let bytes = a.finish(&[MethodSpec::static_method("read", "(Ljava/lang/Object;)V", 4, 1, body)]);
        let class = parse(&bytes);
        let error = verify_wide_method(&class, "read", "(Ljava/lang/Object;)V")
            .expect_err("field access must fail closed");
        assert!(
            matches!(error, VmError::ForbiddenFieldAccess { .. }),
            "{owner}.{name} {descriptor}: {error:?}"
        );
    }
}

#[test]
fn static_mod_fields_and_unset_reads_are_zero() {
    let mut a = ClassAssembler::new("com/example/Flags");
    let ready = a.cp.field_ref("com/example/Flags", "ready", "J");
    let get = code(&[&field(GETSTATIC, ready), &bc(LRETURN)]);
    let set = code(&[&bc(LCONST_1), &field(PUTSTATIC, ready), &bc(RETURN)]);
    let bytes = a.finish(&[
        MethodSpec::static_method("get", "()J", 2, 0, get),
        MethodSpec::static_method("set", "()V", 2, 0, set),
    ]);
    let class = parse(&bytes);
    let get = verify_wide_method(&class, "get", "()J").unwrap();
    let set = verify_wide_method(&class, "set", "()V").unwrap();
    let mut host = ModFieldHost::new(WideHost::default());
    // JVMS zero value before the first write.
    assert_eq!(
        execute_verified_wide_method(&get, &[], &mut host, DEFAULT_FUEL)
            .unwrap()
            .return_value,
        Some(WideValue::Long(0))
    );
    execute_verified_wide_method(&set, &[], &mut host, DEFAULT_FUEL).unwrap();
    assert_eq!(
        execute_verified_wide_method(&get, &[], &mut host, DEFAULT_FUEL)
            .unwrap()
            .return_value,
        Some(WideValue::Long(1))
    );
    // A host with no field backing fails closed instead of guessing.
    let mut bare = WideHost::default();
    let error = execute_verified_wide_method(&get, &[], &mut bare, DEFAULT_FUEL)
        .expect_err("no field state");
    assert!(matches!(error, VmError::HostError(_)), "{error:?}");
}

// -------------------------------------------------------------------
// multi-subsystem host calls
// -------------------------------------------------------------------

#[test]
fn multi_subsystem_host_calls_verify_and_execute() {
    let mut a = ClassAssembler::new("com/example/Multi");
    let entity_x = a.cp.method_ref("net/minecraft/world/entity/Entity", "getX", "()D");
    let game_time = a.cp.method_ref("net/minecraft/world/level/Level", "getGameTime", "()J");
    let next_int = a.cp.interface_method_ref("net/minecraft/util/RandomSource", "nextInt", "(I)I");
    let clamp = a.cp.method_ref("net/minecraft/util/Mth", "clamp", "(III)I");
    let count = a.cp.method_ref("net/minecraft/world/item/ItemStack", "getCount", "()I");
    // x(Ljava/lang/Object;)D: aload_0; invokevirtual getX; dreturn
    let x = code(&[&bc(ALOAD_0), &invoke(INVOKEVIRTUAL, entity_x), &bc(DRETURN)]);
    // time(Ljava/lang/Object;)J: aload_0; invokevirtual getGameTime; lreturn
    let time = code(&[&bc(ALOAD_0), &invoke(INVOKEVIRTUAL, game_time), &bc(LRETURN)]);
    // roll(Ljava/lang/Object;)I: aload_0; bipush 10; invokeinterface; ireturn
    let roll = code(&[
        &bc(ALOAD_0),
        &[BIPUSH, 10],
        &invokeinterface(next_int, 2),
        &bc(IRETURN),
    ]);
    // clamp(): bipush 99; bipush 0; bipush 20; invokestatic clamp; ireturn
    let clamped = code(&[
        &[BIPUSH, 99],
        &[BIPUSH, 0],
        &[BIPUSH, 20],
        &invoke(INVOKESTATIC, clamp),
        &bc(IRETURN),
    ]);
    // size(Ljava/lang/Object;)I: aload_0; invokevirtual getCount; ireturn
    let size = code(&[&bc(ALOAD_0), &invoke(INVOKEVIRTUAL, count), &bc(IRETURN)]);
    let bytes = a.finish(&[
        MethodSpec::static_method("x", "(Ljava/lang/Object;)D", 2, 1, x),
        MethodSpec::static_method("time", "(Ljava/lang/Object;)J", 2, 1, time),
        MethodSpec::static_method("roll", "(Ljava/lang/Object;)I", 2, 1, roll),
        MethodSpec::static_method("clamped", "()I", 4, 0, clamped),
        MethodSpec::static_method("size", "(Ljava/lang/Object;)I", 2, 1, size),
    ]);
    let mut host = WideHost {
        entity_x: 12.5,
        game_time: 72000,
        rng: 7,
        stack_count: 16,
        ..WideHost::default()
    };
    assert_eq!(
        wide_run(&bytes, "x", "(Ljava/lang/Object;)D", &[WideValue::Ref(1)], &mut host)
            .return_value,
        Some(WideValue::Double(12.5))
    );
    assert_eq!(
        wide_run(&bytes, "time", "(Ljava/lang/Object;)J", &[WideValue::Ref(1)], &mut host)
            .return_value,
        Some(WideValue::Long(72000))
    );
    assert_eq!(
        wide_run(&bytes, "roll", "(Ljava/lang/Object;)I", &[WideValue::Ref(2)], &mut host)
            .return_value,
        Some(WideValue::Int(7))
    );
    assert_eq!(
        wide_run(&bytes, "clamped", "()I", &[], &mut host).return_value,
        Some(WideValue::Int(20))
    );
    assert_eq!(
        wide_run(&bytes, "size", "(Ljava/lang/Object;)I", &[WideValue::Ref(3)], &mut host)
            .return_value,
        Some(WideValue::Int(16))
    );
    assert_eq!(
        host.calls,
        vec![
            ModHostCall::EntityGetPosX,
            ModHostCall::LevelGetGameTime,
            ModHostCall::RandomNextInt,
            ModHostCall::MathClampInt,
            ModHostCall::ItemStackGetCount,
        ]
    );
}

#[test]
fn static_and_instance_call_forms_are_enforced_for_mod_calls() {
    // `getGameTime` invoked with `invokestatic` has no receiver — the
    // descriptor alone cannot catch that, so the opcode form is checked.
    let mut a = ClassAssembler::new("com/example/BadForm");
    let game_time = a.cp.method_ref("net/minecraft/world/level/Level", "getGameTime", "()J");
    let body = code(&[&invoke(INVOKESTATIC, game_time), &bc(LRETURN)]);
    let bytes = a.finish(&[MethodSpec::static_method("time", "()J", 2, 0, body)]);
    let class = parse(&bytes);
    let error =
        verify_wide_method(&class, "time", "()J").expect_err("static form of instance call");
    assert!(matches!(error, VmError::HostSignatureMismatch { .. }), "{error:?}");
}

#[test]
fn forbidden_host_families_stay_rejected_in_the_widened_profile() {
    for (class, name, descriptor) in [
        ("java/lang/Runtime", "exec", "(Ljava/lang/String;)Ljava/lang/Process;"),
        ("java/lang/ProcessBuilder", "start", "()Ljava/lang/Process;"),
        ("sun/misc/Unsafe", "allocateMemory", "(J)J"),
        ("java/lang/reflect/Method", "invoke", "()Ljava/lang/Object;"),
        ("javax/naming/InitialContext", "lookup", "(Ljava/lang/String;)Ljava/lang/Object;"),
        ("java/io/File", "delete", "()Z"),
        ("com/evil/Pwn", "pwn", "()V"),
    ] {
        let mut a = ClassAssembler::new("com/evil/Wide");
        let target = a.cp.method_ref(class, name, descriptor);
        let body = code(&[&invoke(INVOKESTATIC, target), &bc(RETURN)]);
        let bytes = a.finish(&[MethodSpec::static_method("run", "()V", 8, 0, body)]);
        let parsed = parse(&bytes);
        let error = verify_wide_method(&parsed, "run", "()V")
            .expect_err("forbidden/unknown host call");
        assert!(
            matches!(
                error,
                VmError::ForbiddenHostClass { .. } | VmError::UnknownHostCall { .. }
            ),
            "{class}.{name}: {error:?}"
        );
    }
}

/// The widened profile still rejects every exception, monitor, dynamic-call
/// and type-check opcode.
///
/// `new` (0xBB), `invokespecial <init>` (0xB7), `newarray` (0xBC),
/// `anewarray` (0xBD) and `arraylength` (0xBE) are *not* in this list any
/// more: they decode, but only against the loaded shim surface, so their
/// rejection path is `allocation_outside_the_shim_surface_fails_closed`
/// (`VmError::UnsupportedAllocation`) rather than an opcode-level refusal.
/// A bare opcode byte is also no longer a valid fixture for them, because
/// they carry a constant-pool operand: the decoder's first answer is
/// [`VmError::TruncatedInstruction`], which the verifier reports for a
/// truncated body.
#[test]
fn exception_lock_dynamic_and_type_check_opcodes_stay_rejected_in_the_widened_profile() {
    for (opcode, label) in [
        (0xA8u8, "jsr"),
        (0xA9, "ret"),
        (0xC9, "jsr_w"),
        (0xCA, "breakpoint"),
    ] {
        let a = ClassAssembler::new("com/evil/WideOpcode");
        let bytes = a.finish(&[MethodSpec::static_method("run", "()V", 8, 1, vec![opcode])]);
        let parsed = parse(&bytes);
        let error = verify_wide_method(&parsed, "run", "()V").expect_err(label);
        assert!(
            matches!(error, VmError::DisallowedOpcode { opcode: op, .. } if op == opcode),
            "{label}: {error:?}"
        );
    }
}
