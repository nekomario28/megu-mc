// SPDX-License-Identifier: LGPL-3.0-or-later
//! The Wave 6–8 pure intrinsics and the hybrid-dispatch fallback boundary.

use super::*;

#[test]
fn wave6_to_8_pure_intrinsics_and_fail_closed_boundaries() {
    let mut a = ClassAssembler::new("megu/test/Wave8Test");
    // 1. java/awt/Point: new Point(3, 4); p.x = 7; p.translate(1, 2); return (int)p.getX() + p.y -> 8 + 6 = 14
    let pt_cls = a.cp.class("java/awt/Point");
    let pt_init = a.cp.method_ref("java/awt/Point", "<init>", "(II)V");
    let pt_x = a.cp.field_ref("java/awt/Point", "x", "I");
    let pt_y = a.cp.field_ref("java/awt/Point", "y", "I");
    let pt_translate = a.cp.method_ref("java/awt/Point", "translate", "(II)V");
    let pt_get_x = a.cp.method_ref("java/awt/Point", "getX", "()D");

    // 2. java/util/zip/CRC32 IEEE 802.3 golden vector ("123456789" -> 0xCBF43926 = 3421780262)
    let crc_cls = a.cp.class("java/util/zip/CRC32");
    let crc_init = a.cp.method_ref("java/util/zip/CRC32", "<init>", "()V");
    let crc_update = a.cp.method_ref("java/util/zip/CRC32", "update", "([B)V");
    let crc_val = a.cp.method_ref("java/util/zip/CRC32", "getValue", "()J");
    let str_bytes = a.cp.method_ref("java/lang/String", "getBytes", "()[B");
    let s_digits = a.cp.string("123456789");

    // 3. AbstractMap$SimpleEntry: new SimpleEntry("k", "v").setValue("v2") -> getValue() == "v2"
    let se_cls = a.cp.class("java/util/AbstractMap$SimpleEntry");
    let se_init = a.cp.method_ref(
        "java/util/AbstractMap$SimpleEntry",
        "<init>",
        "(Ljava/lang/Object;Ljava/lang/Object;)V",
    );
    let se_set = a.cp.method_ref(
        "java/util/AbstractMap$SimpleEntry",
        "setValue",
        "(Ljava/lang/Object;)Ljava/lang/Object;",
    );
    let se_get = a.cp.method_ref(
        "java/util/AbstractMap$SimpleEntry",
        "getValue",
        "()Ljava/lang/Object;",
    );
    let s_k = a.cp.string("k");
    let s_v1 = a.cp.string("v1");
    let s_v2 = a.cp.string("v2");

    // 4. java/time/Month.JANUARY.getValue() + ChronoUnit.SECONDS.getDuration().get(ChronoUnit.SECONDS) == 2
    let month_jan = a.cp.field_ref("java/time/Month", "JANUARY", "Ljava/time/Month;");
    let month_val = a.cp.method_ref("java/time/Month", "getValue", "()I");
    let cu_sec = a.cp.field_ref(
        "java/time/temporal/ChronoUnit",
        "SECONDS",
        "Ljava/time/temporal/ChronoUnit;",
    );
    let cu_dur = a.cp.method_ref(
        "java/time/temporal/ChronoUnit",
        "getDuration",
        "()Ljava/time/Duration;",
    );
    let ta_get = a.cp.interface_method_ref(
        "java/time/temporal/TemporalAmount",
        "get",
        "(Ljava/time/temporal/TemporalUnit;)J",
    );

    // 5. TypeToken.get(String.class).getRawType().getName() == "java.lang.String"
    let str_cls = a.cp.class("java/lang/String");
    let tt_get = a.cp.method_ref(
        "com/google/gson/reflect/TypeToken",
        "get",
        "(Ljava/lang/Class;)Lcom/google/gson/reflect/TypeToken;",
    );
    let tt_raw = a.cp.method_ref(
        "com/google/gson/reflect/TypeToken",
        "getRawType",
        "()Ljava/lang/Class;",
    );
    let cls_name = a.cp.method_ref("java/lang/Class", "getName", "()Ljava/lang/String;");

    // 6. InvocationTargetException(new IllegalStateException("boom")).getTargetException().getMessage()
    let ite_cls = a.cp.class("java/lang/reflect/InvocationTargetException");
    let ite_init = a.cp.method_ref(
        "java/lang/reflect/InvocationTargetException",
        "<init>",
        "(Ljava/lang/Throwable;)V",
    );
    let ite_target = a.cp.method_ref(
        "java/lang/reflect/InvocationTargetException",
        "getTargetException",
        "()Ljava/lang/Throwable;",
    );
    let ise_cls = a.cp.class("java/lang/IllegalStateException");
    let ise_init = a.cp.method_ref(
        "java/lang/IllegalStateException",
        "<init>",
        "(Ljava/lang/String;)V",
    );
    let thr_msg = a.cp.method_ref("java/lang/Throwable", "getMessage", "()Ljava/lang/String;");
    let s_boom = a.cp.string("boom");

    // 7. Fail-closed: java/lang/reflect/Method.invoke & java/io/FileInputStream.<init> must stay rejected
    let reflect_invoke = a.cp.method_ref(
        "java/lang/reflect/Method",
        "invoke",
        "(Ljava/lang/Object;[Ljava/lang/Object;)Ljava/lang/Object;",
    );
    let fis_cls = a.cp.class("java/io/FileInputStream");
    let fis_init = a.cp.method_ref("java/io/FileInputStream", "<init>", "(Ljava/lang/String;)V");

    let point_code = code(&[
        &[0xBB], &pt_cls.to_be_bytes(),
        &bc(0x59),
        &bc(0x06), // iconst_3
        &bc(0x07), // iconst_4
        &invoke(0xB7, pt_init),
        &bc(0x59),
        &bc(BIPUSH), &[7],
        &[0xB5], &pt_x.to_be_bytes(),
        &bc(0x59),
        &bc(ICONST_1),
        &bc(0x05), // iconst_2
        &invoke(INVOKEVIRTUAL, pt_translate),
        &bc(0x59),
        &invoke(INVOKEVIRTUAL, pt_get_x),
        &bc(0x8E), // d2i -> 8
        &bc(0x5F), // swap -> [8, pt]
        &[0xB4], &pt_y.to_be_bytes(), // -> 6
        &bc(IADD),
        &bc(IRETURN),
    ]);

    let crc_code = code(&[
        &[0xBB], &crc_cls.to_be_bytes(),
        &bc(0x59),
        &invoke(0xB7, crc_init),
        &bc(0x59),
        &[0x13], &s_digits.to_be_bytes(),
        &invoke(INVOKEVIRTUAL, str_bytes),
        &invoke(INVOKEVIRTUAL, crc_update),
        &invoke(INVOKEVIRTUAL, crc_val),
        &bc(0xAD), // lreturn
    ]);

    let se_code = code(&[
        &[0xBB], &se_cls.to_be_bytes(),
        &bc(0x59),
        &[0x13], &s_k.to_be_bytes(),
        &[0x13], &s_v1.to_be_bytes(),
        &invoke(0xB7, se_init),
        &bc(0x59),
        &[0x13], &s_v2.to_be_bytes(),
        &invoke(INVOKEVIRTUAL, se_set),
        &bc(0x57), // pop old value
        &invoke(INVOKEVIRTUAL, se_get),
        &bc(0xB0), // areturn
    ]);

    let time_code = code(&[
        &[0xB2], &month_jan.to_be_bytes(),
        &invoke(INVOKEVIRTUAL, month_val),
        &[0xB2], &cu_sec.to_be_bytes(),
        &invoke(INVOKEVIRTUAL, cu_dur),
        &[0xB2], &cu_sec.to_be_bytes(),
        &[0xB9], &ta_get.to_be_bytes(), &[2, 0],
        &bc(0x88), // l2i
        &bc(IADD),
        &bc(IRETURN),
    ]);

    let tt_code = code(&[
        &[0x13], &str_cls.to_be_bytes(),
        &invoke(INVOKESTATIC, tt_get),
        &invoke(INVOKEVIRTUAL, tt_raw),
        &invoke(INVOKEVIRTUAL, cls_name),
        &bc(0xB0),
    ]);

    let ite_code = code(&[
        &[0xBB], &ite_cls.to_be_bytes(),
        &bc(0x59),
        &[0xBB], &ise_cls.to_be_bytes(),
        &bc(0x59),
        &[0x13], &s_boom.to_be_bytes(),
        &invoke(0xB7, ise_init),
        &invoke(0xB7, ite_init),
        &invoke(INVOKEVIRTUAL, ite_target),
        &invoke(INVOKEVIRTUAL, thr_msg),
        &bc(0xB0),
    ]);

    let bad_reflect = code(&[
        &bc(0x01), // aconst_null (Method)
        &bc(0x01), // aconst_null (obj)
        &bc(0x01), // aconst_null (args)
        &invoke(INVOKEVIRTUAL, reflect_invoke),
        &bc(0x57),
        &bc(RETURN),
    ]);

    let bad_fis = code(&[
        &[0xBB], &fis_cls.to_be_bytes(),
        &bc(0x59),
        &[0x13], &s_k.to_be_bytes(),
        &invoke(0xB7, fis_init),
        &bc(0x57),
        &bc(RETURN),
    ]);

    let bytes = a.finish(&[
        MethodSpec::static_method("pointTest", "()I", 6, 0, point_code),
        MethodSpec::static_method("crcTest", "()J", 6, 0, crc_code),
        MethodSpec::static_method("entryTest", "()Ljava/lang/Object;", 6, 0, se_code),
        MethodSpec::static_method("timeTest", "()I", 6, 0, time_code),
        MethodSpec::static_method("typeTokenTest", "()Ljava/lang/String;", 4, 0, tt_code),
        MethodSpec::static_method("iteTest", "()Ljava/lang/String;", 6, 0, ite_code),
        MethodSpec::static_method("badReflect", "()V", 4, 0, bad_reflect),
        MethodSpec::static_method("badFis", "()V", 4, 0, bad_fis),
    ]);
    let class = parse(&bytes);
    let mut host = TypedHost {
        classes: BTreeMap::new(),
    };

    let vp = verify_wide_method(&class, "pointTest", "()I").unwrap();
    assert_eq!(
        execute_verified_wide_method(&vp, &[], &mut host, DEFAULT_FUEL)
            .unwrap()
            .return_value,
        Some(WideValue::Int(14))
    );
    let vc = verify_wide_method(&class, "crcTest", "()J").unwrap();
    assert_eq!(
        execute_verified_wide_method(&vc, &[], &mut host, DEFAULT_FUEL)
            .unwrap()
            .return_value,
        Some(WideValue::Long(0xCBF4_3926))
    );
    let ve = verify_wide_method(&class, "entryTest", "()Ljava/lang/Object;").unwrap();
    assert_eq!(
        execute_verified_wide_method(&ve, &[], &mut host, DEFAULT_FUEL)
            .unwrap()
            .return_value,
        Some(WideValue::Str("v2".to_string()))
    );
    let vt = verify_wide_method(&class, "timeTest", "()I").unwrap();
    assert_eq!(
        execute_verified_wide_method(&vt, &[], &mut host, DEFAULT_FUEL)
            .unwrap()
            .return_value,
        Some(WideValue::Int(2))
    );
    let vtt = verify_wide_method(&class, "typeTokenTest", "()Ljava/lang/String;").unwrap();
    assert_eq!(
        execute_verified_wide_method(&vtt, &[], &mut host, DEFAULT_FUEL)
            .unwrap()
            .return_value,
        Some(WideValue::Str("java.lang.String".to_string()))
    );
    let vite = verify_wide_method(&class, "iteTest", "()Ljava/lang/String;").unwrap();
    assert_eq!(
        execute_verified_wide_method(&vite, &[], &mut host, DEFAULT_FUEL)
            .unwrap()
            .return_value,
        Some(WideValue::Str("boom".to_string()))
    );
    assert!(
        verify_wide_method(&class, "badReflect", "()V").is_err(),
        "java/lang/reflect/Method.invoke must stay fail-closed"
    );
    assert!(
        verify_wide_method(&class, "badFis", "()V").is_err(),
        "java/io/FileInputStream must stay fail-closed"
    );
}

#[test]
fn wave6_hybrid_dispatch_returns_tier3_fallback_on_unverified_impl() {
    // Build an interface `megu/test/HCalc`, a clean Tier-2 impl `HGood`, and an
    // unverified Tier-3 impl `HBad` (calls FileInputStream), plus a caller that
    // dispatches polymorphically via `invokeinterface HCalc.calc()I`.
    fn build_iface(name: &str) -> Vec<u8> {
        let mut cp: Vec<Vec<u8>> = Vec::new();
        let add_utf8 = |cp: &mut Vec<Vec<u8>>, s: &str| -> u16 {
            let mut e = vec![1u8];
            e.extend_from_slice(&(s.len() as u16).to_be_bytes());
            e.extend_from_slice(s.as_bytes());
            cp.push(e);
            cp.len() as u16
        };
        let add_cls = |cp: &mut Vec<Vec<u8>>, s: &str| -> u16 {
            let u = add_utf8(cp, s);
            let mut e = vec![7u8];
            e.extend_from_slice(&u.to_be_bytes());
            cp.push(e);
            cp.len() as u16
        };
        let this_i = add_cls(&mut cp, name);
        let sup_i = add_cls(&mut cp, "java/lang/Object");
        let mname = add_utf8(&mut cp, "calc");
        let mdesc = add_utf8(&mut cp, "()I");
        let mut out = Vec::new();
        out.extend_from_slice(&0xCAFE_BABEu32.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&65u16.to_be_bytes());
        out.extend_from_slice(&((cp.len() + 1) as u16).to_be_bytes());
        for e in &cp {
            out.extend_from_slice(e);
        }
        out.extend_from_slice(&0x0601u16.to_be_bytes()); // PUBLIC | INTERFACE | ABSTRACT
        out.extend_from_slice(&this_i.to_be_bytes());
        out.extend_from_slice(&sup_i.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes()); // interfaces
        out.extend_from_slice(&0u16.to_be_bytes()); // fields
        out.extend_from_slice(&1u16.to_be_bytes()); // 1 abstract method
        out.extend_from_slice(&0x0401u16.to_be_bytes());
        out.extend_from_slice(&mname.to_be_bytes());
        out.extend_from_slice(&mdesc.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes()); // class attrs
        out
    }

    fn build_impl(name: &str, iface: &str, bad: bool) -> Vec<u8> {
        let mut cp: Vec<Vec<u8>> = Vec::new();
        let add_utf8 = |cp: &mut Vec<Vec<u8>>, s: &str| -> u16 {
            let mut e = vec![1u8];
            e.extend_from_slice(&(s.len() as u16).to_be_bytes());
            e.extend_from_slice(s.as_bytes());
            cp.push(e);
            cp.len() as u16
        };
        let add_cls = |cp: &mut Vec<Vec<u8>>, s: &str| -> u16 {
            let u = add_utf8(cp, s);
            let mut e = vec![7u8];
            e.extend_from_slice(&u.to_be_bytes());
            cp.push(e);
            cp.len() as u16
        };
        let add_nat = |cp: &mut Vec<Vec<u8>>, n: &str, d: &str| -> u16 {
            let nu = add_utf8(cp, n);
            let du = add_utf8(cp, d);
            let mut e = vec![12u8];
            e.extend_from_slice(&nu.to_be_bytes());
            e.extend_from_slice(&du.to_be_bytes());
            cp.push(e);
            cp.len() as u16
        };
        let add_mref = |cp: &mut Vec<Vec<u8>>, o: &str, n: &str, d: &str| -> u16 {
            let c = add_cls(cp, o);
            let nt = add_nat(cp, n, d);
            let mut e = vec![10u8];
            e.extend_from_slice(&c.to_be_bytes());
            e.extend_from_slice(&nt.to_be_bytes());
            cp.push(e);
            cp.len() as u16
        };
        let this_i = add_cls(&mut cp, name);
        let sup_i = add_cls(&mut cp, "java/lang/Object");
        let if_i = add_cls(&mut cp, iface);
        let code_u = add_utf8(&mut cp, "Code");
        let init_n = add_utf8(&mut cp, "<init>");
        let init_d = add_utf8(&mut cp, "()V");
        let obj_init = add_mref(&mut cp, "java/lang/Object", "<init>", "()V");
        let calc_n = add_utf8(&mut cp, "calc");
        let calc_d = add_utf8(&mut cp, "()I");
        let calc_code = if bad {
            let fis_cls = add_cls(&mut cp, "java/io/FileInputStream");
            let fis_init = add_mref(&mut cp, "java/io/FileInputStream", "<init>", "(Ljava/lang/String;)V");
            let mut c = vec![0xBB];
            c.extend_from_slice(&fis_cls.to_be_bytes());
            c.push(0x59);
            c.push(0x01); // aconst_null
            c.push(0xB7);
            c.extend_from_slice(&fis_init.to_be_bytes());
            c.push(0x57);
            c.push(0x03);
            c.push(0xAC);
            c
        } else {
            vec![0x10, 42, 0xAC] // bipush 42; ireturn
        };
        let mut init_code = vec![0x2A, 0xB7];
        init_code.extend_from_slice(&obj_init.to_be_bytes());
        init_code.push(0xB1);

        let mut out = Vec::new();
        out.extend_from_slice(&0xCAFE_BABEu32.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&65u16.to_be_bytes());
        out.extend_from_slice(&((cp.len() + 1) as u16).to_be_bytes());
        for e in &cp {
            out.extend_from_slice(e);
        }
        out.extend_from_slice(&0x0021u16.to_be_bytes());
        out.extend_from_slice(&this_i.to_be_bytes());
        out.extend_from_slice(&sup_i.to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&if_i.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes()); // fields
        out.extend_from_slice(&2u16.to_be_bytes()); // <init> + calc
        for (mn, md, mc) in [(init_n, init_d, init_code), (calc_n, calc_d, calc_code)] {
            let mut attr = Vec::new();
            attr.extend_from_slice(&4u16.to_be_bytes());
            attr.extend_from_slice(&2u16.to_be_bytes());
            attr.extend_from_slice(&(mc.len() as u32).to_be_bytes());
            attr.extend_from_slice(&mc);
            attr.extend_from_slice(&0u16.to_be_bytes());
            attr.extend_from_slice(&0u16.to_be_bytes());
            out.extend_from_slice(&0x0001u16.to_be_bytes());
            out.extend_from_slice(&mn.to_be_bytes());
            out.extend_from_slice(&md.to_be_bytes());
            out.extend_from_slice(&1u16.to_be_bytes());
            out.extend_from_slice(&code_u.to_be_bytes());
            out.extend_from_slice(&(attr.len() as u32).to_be_bytes());
            out.extend_from_slice(&attr);
        }
        out.extend_from_slice(&0u16.to_be_bytes());
        out
    }

    let mut caller = ClassAssembler::new("megu/test/HCaller");
    let good_cls = caller.cp.class("megu/test/HGood");
    let good_init = caller.cp.method_ref("megu/test/HGood", "<init>", "()V");
    let bad_cls = caller.cp.class("megu/test/HBad");
    let bad_init = caller.cp.method_ref("megu/test/HBad", "<init>", "()V");
    let if_calc = caller.cp.interface_method_ref("megu/test/HCalc", "calc", "()I");

    // run(int pick): if pick == 0 -> new HGood().calc() else new HBad().calc() via HCalc interface
    // Note: HBad.<init> is clean Tier-2; only HBad.calc() is Tier-3!
    let run_code = code(&[
        &bc(ILOAD_0),
        &[0x9A, 0x00, 0x0D], // ifne -> offset 14 (1 + 13)
        &[0xBB], &good_cls.to_be_bytes(),
        &bc(0x59),
        &invoke(0xB7, good_init),
        &[0xA7, 0x00, 0x0A], // goto -> offset 21 (11 + 10)
        &[0xBB], &bad_cls.to_be_bytes(),
        &bc(0x59),
        &invoke(0xB7, bad_init),
        &[0xB9], &if_calc.to_be_bytes(), &[1, 0],
        &bc(IRETURN),
    ]);
    let caller_bytes = caller.finish(&[MethodSpec::static_method("run", "(I)I", 4, 1, run_code)]);

    let mut pool = VerifiedClassPool::new();
    pool.insert_bytes(&build_iface("megu/test/HCalc")).unwrap();
    pool.insert_bytes(&build_impl("megu/test/HGood", "megu/test/HCalc", false))
        .unwrap();
    pool.insert_bytes(&build_impl("megu/test/HBad", "megu/test/HCalc", true))
        .unwrap();
    pool.insert_bytes(&caller_bytes).unwrap();

    // Strict all-overrides closure must fail closed because HBad.calc() uses FileInputStream.
    assert!(pool.verify_method_closure("megu/test/HCaller", "run", "(I)I").is_err());

    // Per-method hybrid verification succeeds because HGood.calc() verifies cleanly.
    let hybrid = pool
        .verify_method_hybrid("megu/test/HCaller", "run", "(I)I")
        .expect("hybrid verification should accept partial polymorphic closure");
    let mut host = TypedHost {
        classes: BTreeMap::new(),
    };
    assert_eq!(
        execute_verified_wide_method(&hybrid, &[WideValue::Int(0)], &mut host, DEFAULT_FUEL)
            .unwrap()
            .return_value,
        Some(WideValue::Int(42))
    );
    // Dispatching onto unverified HBad must fail closed with Tier3DispatchFallback!
    assert!(
        matches!(
            execute_verified_wide_method(&hybrid, &[WideValue::Int(1)], &mut host, DEFAULT_FUEL),
            Err(VmError::Tier3DispatchFallback { .. })
        ),
        "dispatching onto an unverified override must return VmError::Tier3DispatchFallback"
    );
}

#[test]
fn step_b_pillar1_cold_deopt_pillar2_absent_dep_and_fail_closed() {
    // Class `megu/test/BadTier3` has a method `boom()I` that opens a FileInputStream (Tier-3).
    let mut bad = ClassAssembler::new("megu/test/BadTier3");
    let fis_cls = bad.cp.class("java/io/FileInputStream");
    let fis_init = bad
        .cp
        .method_ref("java/io/FileInputStream", "<init>", "(Ljava/lang/String;)V");
    let s_path = bad.cp.string("/etc/passwd");
    let boom_code = code(&[
        &[0xBB], &fis_cls.to_be_bytes(),
        &bc(0x59),
        &[0x13], &s_path.to_be_bytes(),
        &invoke(0xB7, fis_init),
        &bc(0x57),
        &bc(0x03), // iconst_0
        &bc(IRETURN),
    ]);
    let bad_bytes = bad.finish(&[MethodSpec::static_method("boom", "()I", 4, 0, boom_code)]);

    // Class `megu/test/StepBCaller`:
    // - `coldDeopt(I)I`: if arg != 0 -> calls BadTier3.boom() (cold branch -> Tier3CallTrap), else returns 77.
    // - `uncondTier3()I`: unconditionally calls BadTier3.boom() -> MUST FAIL verification.
    // - `directColdIo(I)I`: directly constructs FileInputStream on a cold branch -> MUST FAIL verification.
    // - `coldAbsentDep(I)I`: if arg != 0 -> calls dev/emi/emi/api/EmiRegistry.init()V (absent optional dep), else returns 88.
    // - `uncondAbsentDep()I`: unconditionally calls absent optional dep -> MUST FAIL verification.
    let mut caller = ClassAssembler::new("megu/test/StepBCaller");
    let bad_boom = caller.cp.method_ref("megu/test/BadTier3", "boom", "()I");
    let c_fis = caller.cp.class("java/io/FileInputStream");
    let c_fis_init = caller
        .cp
        .method_ref("java/io/FileInputStream", "<init>", "(Ljava/lang/String;)V");
    let c_path = caller.cp.string("/tmp/nope");
    let emi_init = caller
        .cp
        .method_ref("dev/emi/emi/api/EmiRegistry", "register", "()V");

    // coldDeopt(int flag):
    //   0: iload_0         (1)
    //   1: ifeq +7 -> 8    (3)
    //   4: invokestatic BadTier3.boom (3)
    //   7: ireturn         (1)
    //   8: bipush 77       (2)
    //  10: ireturn         (1)
    let cold_deopt_code = code(&[
        &bc(ILOAD_0),
        &[0x99, 0x00, 0x07], // ifeq +7
        &invoke(INVOKESTATIC, bad_boom),
        &bc(IRETURN),
        &bc(BIPUSH), &[77],
        &bc(IRETURN),
    ]);
    let uncond_tier3_code = code(&[
        &invoke(INVOKESTATIC, bad_boom),
        &bc(IRETURN),
    ]);
    let direct_cold_io_code = code(&[
        &bc(ILOAD_0),
        &[0x99, 0x00, 0x0D], // ifeq +13 -> offset 14
        &[0xBB], &c_fis.to_be_bytes(),
        &bc(0x59),
        &[0x13], &c_path.to_be_bytes(),
        &invoke(0xB7, c_fis_init),
        &bc(0x57),
        &bc(BIPUSH), &[99],
        &bc(IRETURN),
    ]);
    // coldAbsentDep(int flag):
    //   0: iload_0         (1)
    //   1: ifeq +8 -> 9    (3)
    //   4: invokestatic EmiRegistry.register (3)
    //   7: iconst_0        (1)
    //   8: ireturn         (1)
    //   9: bipush 88       (2)
    //  11: ireturn         (1)
    let cold_absent_code = code(&[
        &bc(ILOAD_0),
        &[0x99, 0x00, 0x08], // ifeq +8
        &invoke(INVOKESTATIC, emi_init),
        &bc(0x03), // iconst_0
        &bc(IRETURN),
        &bc(BIPUSH), &[88],
        &bc(IRETURN),
    ]);
    let uncond_absent_code = code(&[
        &invoke(INVOKESTATIC, emi_init),
        &bc(0x03),
        &bc(IRETURN),
    ]);
    let caller_bytes = caller.finish(&[
        MethodSpec::static_method("coldDeopt", "(I)I", 4, 1, cold_deopt_code),
        MethodSpec::static_method("uncondTier3", "()I", 4, 0, uncond_tier3_code),
        MethodSpec::static_method("directColdIo", "(I)I", 4, 1, direct_cold_io_code),
        MethodSpec::static_method("coldAbsentDep", "(I)I", 4, 1, cold_absent_code),
        MethodSpec::static_method("uncondAbsentDep", "()I", 4, 0, uncond_absent_code),
    ]);

    let mut pool = VerifiedClassPool::new();
    pool.set_closed_world_optional_deps(true);
    pool.insert_bytes(&bad_bytes).unwrap();
    pool.insert_bytes(&caller_bytes).unwrap();

    let mut host = TypedHost {
        classes: BTreeMap::new(),
    };

    // 1. Pillar 1 positive: cold-branch Tier-3 call verifies via Insn::Tier3CallTrap.
    let v_cold = pool
        .verify_method_hybrid("megu/test/StepBCaller", "coldDeopt", "(I)I")
        .expect("cold-branch Tier-3 pool call must verify via Tier3CallTrap");
    assert!(
        v_cold
            .insns
            .iter()
            .any(|i| matches!(i, Insn::Tier3CallTrap { .. })),
        "expected at least one Insn::Tier3CallTrap"
    );
    assert_eq!(
        execute_verified_wide_method(&v_cold, &[WideValue::Int(0)], &mut host, DEFAULT_FUEL)
            .unwrap()
            .return_value,
        Some(WideValue::Int(77))
    );
    assert!(
        matches!(
            execute_verified_wide_method(&v_cold, &[WideValue::Int(1)], &mut host, DEFAULT_FUEL),
            Err(VmError::Tier3DispatchFallback { .. })
        ),
        "entering cold Tier3CallTrap branch must return VmError::Tier3DispatchFallback"
    );

    // 2. Pillar 1 fail-closed: unconditional Tier-3 call & direct cold IO MUST be rejected.
    assert!(
        pool.verify_method_hybrid("megu/test/StepBCaller", "uncondTier3", "()I")
            .is_err(),
        "unconditional Tier-3 pool call must fail verification"
    );
    assert!(
        pool.verify_method_hybrid("megu/test/StepBCaller", "directColdIo", "(I)I")
            .is_err(),
        "direct FileInputStream on a cold branch must never be trapped"
    );

    // 3. Pillar 2 positive + fail-closed: guarded absent optional dep traps cleanly; unconditional fails.
    let v_abs = pool
        .verify_method_hybrid("megu/test/StepBCaller", "coldAbsentDep", "(I)I")
        .expect("guarded absent optional dep call must verify via AbsentOptionalDepTrap");
    assert!(
        v_abs
            .insns
            .iter()
            .any(|i| matches!(i, Insn::AbsentOptionalDepTrap { .. })),
        "expected at least one Insn::AbsentOptionalDepTrap"
    );
    assert_eq!(
        execute_verified_wide_method(&v_abs, &[WideValue::Int(0)], &mut host, DEFAULT_FUEL)
            .unwrap()
            .return_value,
        Some(WideValue::Int(88))
    );
    assert!(
        matches!(
            execute_verified_wide_method(&v_abs, &[WideValue::Int(1)], &mut host, DEFAULT_FUEL),
            Err(VmError::AbsentOptionalDepOnServer { .. })
        ),
        "entering AbsentOptionalDepTrap must return VmError::AbsentOptionalDepOnServer"
    );
    assert!(
        pool.verify_method_hybrid("megu/test/StepBCaller", "uncondAbsentDep", "()I")
            .is_err(),
        "unconditional absent optional dep call must fail closed"
    );
}
