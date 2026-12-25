// SPDX-License-Identifier: LGPL-3.0-or-later
//! Dedicated-server live offsets, absent optional deps, and StampedLock/collector execution.

use super::*;

#[test]
fn step_b_stamped_lock_and_collector_of_execution() {
    // Part 1: Deterministic single-thread StampedLock optimistic-read + write-invalidation semantics.
    let mut a = ClassAssembler::new("megu/test/StepBIntrinsics");
    let sl_cls = a.cp.class("java/util/concurrent/locks/StampedLock");
    let sl_init = a.cp.method_ref("java/util/concurrent/locks/StampedLock", "<init>", "()V");
    let sl_opt = a.cp.method_ref("java/util/concurrent/locks/StampedLock", "tryOptimisticRead", "()J");
    let sl_val = a.cp.method_ref("java/util/concurrent/locks/StampedLock", "validate", "(J)Z");
    let sl_wlock = a.cp.method_ref("java/util/concurrent/locks/StampedLock", "writeLock", "()J");
    let sl_isw = a.cp.method_ref("java/util/concurrent/locks/StampedLock", "isWriteLocked", "()Z");
    let sl_wunlock = a.cp.method_ref("java/util/concurrent/locks/StampedLock", "unlockWrite", "(J)V");
    let sl_rlock = a.cp.method_ref("java/util/concurrent/locks/StampedLock", "readLock", "()J");
    let sl_isr = a.cp.method_ref("java/util/concurrent/locks/StampedLock", "isReadLocked", "()Z");
    let sl_runlock = a.cp.method_ref("java/util/concurrent/locks/StampedLock", "unlockRead", "(J)V");
    let sl_as_rl = a.cp.method_ref(
        "java/util/concurrent/locks/StampedLock",
        "asReadLock",
        "()Ljava/util/concurrent/locks/Lock;",
    );
    let lock_lock = a.cp.interface_method_ref("java/util/concurrent/locks/Lock", "lock", "()V");
    let lock_unlock = a.cp.interface_method_ref("java/util/concurrent/locks/Lock", "unlock", "()V");

    // Bitmask result:
    //   bit 0: initial validate(opt) == true   (1)
    //   bit 1: isWriteLocked() after writeLock == true (2)
    //   bit 2: validate(old_opt) after unlockWrite == false -> !ok (4)
    //   bit 3: isReadLocked() after readLock == true (8)
    //   bit 4: !isReadLocked() after unlockRead (16)
    // Expected total = 1 + 2 + 4 + 8 + 16 = 31.
    // locals: 0=sl, 1..2=opt, 3..4=ws, 5=acc
    let sl_code = code(&[
        &[0xBB], &sl_cls.to_be_bytes(),
        &bc(0x59),
        &invoke(0xB7, sl_init),
        &bc(0x4B), // astore_0
        &bc(0x03), // iconst_0
        &[0x36, 5], // istore 5 (acc = 0)
        // opt = sl.tryOptimisticRead()
        &bc(0x2A), // aload_0
        &invoke(INVOKEVIRTUAL, sl_opt),
        &bc(0x40), // lstore_1
        // if sl.validate(opt) -> acc += 1
        &bc(0x2A),
        &bc(0x1F), // lload_1
        &invoke(INVOKEVIRTUAL, sl_val),
        &[0x15, 5], // iload 5
        &bc(IADD),
        &[0x36, 5],
        // ws = sl.writeLock()
        &bc(0x2A),
        &invoke(INVOKEVIRTUAL, sl_wlock),
        &bc(0x42), // lstore_3
        // acc += sl.isWriteLocked() * 2
        &bc(0x2A),
        &invoke(INVOKEVIRTUAL, sl_isw),
        &bc(0x05), // iconst_2
        &bc(0x68), // imul
        &[0x15, 5],
        &bc(IADD),
        &[0x36, 5],
        // sl.unlockWrite(ws)
        &bc(0x2A),
        &bc(0x21), // lload_3
        &invoke(INVOKEVIRTUAL, sl_wunlock),
        // acc += (1 - sl.validate(opt)) * 4
        &bc(0x04), // iconst_1
        &bc(0x2A),
        &bc(0x1F), // lload_1
        &invoke(INVOKEVIRTUAL, sl_val),
        &bc(0x64), // isub
        &bc(0x07), // iconst_4
        &bc(0x68), // imul
        &[0x15, 5],
        &bc(IADD),
        &[0x36, 5],
        // rs = sl.readLock() (reuse slot 3..4)
        &bc(0x2A),
        &invoke(INVOKEVIRTUAL, sl_rlock),
        &bc(0x42), // lstore_3
        // acc += sl.isReadLocked() * 8
        &bc(0x2A),
        &invoke(INVOKEVIRTUAL, sl_isr),
        &bc(BIPUSH), &[8],
        &bc(0x68), // imul
        &[0x15, 5],
        &bc(IADD),
        &[0x36, 5],
        // sl.unlockRead(rs)
        &bc(0x2A),
        &bc(0x21), // lload_3
        &invoke(INVOKEVIRTUAL, sl_runlock),
        // acc += (1 - sl.isReadLocked()) * 16
        &bc(0x04),
        &bc(0x2A),
        &invoke(INVOKEVIRTUAL, sl_isr),
        &bc(0x64), // isub
        &bc(BIPUSH), &[16],
        &bc(0x68), // imul
        &[0x15, 5],
        &bc(IADD),
        &[0x36, 5],
        // exercise asReadLock() Lock view
        &bc(0x2A),
        &invoke(INVOKEVIRTUAL, sl_as_rl),
        &bc(0x59),
        &[0xB9], &lock_lock.to_be_bytes(), &[1, 0],
        &[0xB9], &lock_unlock.to_be_bytes(), &[1, 0],
        &[0x15, 5],
        &bc(IRETURN),
    ]);
    let bytes = a.finish(&[MethodSpec::static_method("stampedLockTest", "()I", 8, 6, sl_code)]);
    let cls = parse(&bytes);
    let mut host = TypedHost {
        classes: BTreeMap::new(),
    };
    let v_sl = verify_wide_method(&cls, "stampedLockTest", "()I").unwrap();
    assert_eq!(
        execute_verified_wide_method(&v_sl, &[], &mut host, DEFAULT_FUEL)
            .unwrap()
            .return_value,
        Some(WideValue::Int(31))
    );

    // Part 2: Collector.of(Supplier, BiConsumer, BinaryOperator, Function, Characteristics...)
    // collects Stream.of("a", "b", "c") into a StringBuilder and finishes with toString() -> "abc".
    let mut entries: Vec<Vec<u8>> = Vec::new();
    let utf8 = |entries: &mut Vec<Vec<u8>>, s: &str| -> u16 {
        let mut e = vec![1u8];
        e.extend_from_slice(&(s.len() as u16).to_be_bytes());
        e.extend_from_slice(s.as_bytes());
        entries.push(e);
        entries.len() as u16
    };
    let cls_cp = |entries: &mut Vec<Vec<u8>>, s: &str| -> u16 {
        let u = utf8(entries, s);
        let mut e = vec![7u8];
        e.extend_from_slice(&u.to_be_bytes());
        entries.push(e);
        entries.len() as u16
    };
    let str_cp = |entries: &mut Vec<Vec<u8>>, s: &str| -> u16 {
        let u = utf8(entries, s);
        let mut e = vec![8u8];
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
        let c = cls_cp(entries, o);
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
    let add_indy = |entries: &mut Vec<Vec<u8>>, bsm_idx: u16, n: &str, d: &str| -> u16 {
        let nt = nat(entries, n, d);
        let mut e = vec![18u8];
        e.extend_from_slice(&bsm_idx.to_be_bytes());
        e.extend_from_slice(&nt.to_be_bytes());
        entries.push(e);
        entries.len() as u16
    };

    let this_idx = cls_cp(&mut entries, "megu/test/CollectorOfTest");
    let super_idx = cls_cp(&mut entries, "java/lang/Object");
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

    let sb_cls = cls_cp(&mut entries, "java/lang/StringBuilder");
    let sb_init = mref(&mut entries, "java/lang/StringBuilder", "<init>", "()V", 10);
    let sb_append = mref(
        &mut entries,
        "java/lang/StringBuilder",
        "append",
        "(Ljava/lang/String;)Ljava/lang/StringBuilder;",
        10,
    );
    let sb_tostr = mref(&mut entries, "java/lang/StringBuilder", "toString", "()Ljava/lang/String;", 10);
    let obj_cls = cls_cp(&mut entries, "java/lang/Object");
    let char_cls = cls_cp(&mut entries, "java/util/stream/Collector$Characteristics");
    let char_unordered = mref(
        &mut entries,
        "java/util/stream/Collector$Characteristics",
        "UNORDERED",
        "Ljava/util/stream/Collector$Characteristics;",
        9,
    );
    let list_of = mref(&mut entries, "java/util/List", "of", "([Ljava/lang/Object;)Ljava/util/List;", 11);
    let list_stream = mref(&mut entries, "java/util/List", "stream", "()Ljava/util/stream/Stream;", 11);
    let stream_collect = mref(
        &mut entries,
        "java/util/stream/Stream",
        "collect",
        "(Ljava/util/stream/Collector;)Ljava/lang/Object;",
        11,
    );
    let collector_of5 = mref(
        &mut entries,
        "java/util/stream/Collector",
        "of",
        "(Ljava/util/function/Supplier;Ljava/util/function/BiConsumer;Ljava/util/function/BinaryOperator;Ljava/util/function/Function;[Ljava/util/stream/Collector$Characteristics;)Ljava/util/stream/Collector;",
        11,
    );
    let s_a = str_cp(&mut entries, "a");
    let s_b = str_cp(&mut entries, "b");
    let s_c = str_cp(&mut entries, "c");

    // 4 lambdas on CollectorOfTest: sup, acc, comb, fin
    let sup_mt = mt(&mut entries, "()Ljava/lang/Object;");
    let sup_impl = mref(&mut entries, "megu/test/CollectorOfTest", "l_sup", "()Ljava/lang/StringBuilder;", 10);
    let sup_mh = mh(&mut entries, 6, sup_impl);
    let sup_imt = mt(&mut entries, "()Ljava/lang/StringBuilder;");

    let acc_mt = mt(&mut entries, "(Ljava/lang/Object;Ljava/lang/Object;)V");
    let acc_impl = mref(
        &mut entries,
        "megu/test/CollectorOfTest",
        "l_acc",
        "(Ljava/lang/StringBuilder;Ljava/lang/String;)V",
        10,
    );
    let acc_mh = mh(&mut entries, 6, acc_impl);
    let acc_imt = mt(&mut entries, "(Ljava/lang/StringBuilder;Ljava/lang/String;)V");

    let comb_mt = mt(&mut entries, "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;");
    let comb_impl = mref(
        &mut entries,
        "megu/test/CollectorOfTest",
        "l_comb",
        "(Ljava/lang/StringBuilder;Ljava/lang/StringBuilder;)Ljava/lang/StringBuilder;",
        10,
    );
    let comb_mh = mh(&mut entries, 6, comb_impl);
    let comb_imt = mt(
        &mut entries,
        "(Ljava/lang/StringBuilder;Ljava/lang/StringBuilder;)Ljava/lang/StringBuilder;",
    );

    let fin_mt = mt(&mut entries, "(Ljava/lang/Object;)Ljava/lang/Object;");
    let fin_impl = mref(
        &mut entries,
        "megu/test/CollectorOfTest",
        "l_fin",
        "(Ljava/lang/StringBuilder;)Ljava/lang/String;",
        10,
    );
    let fin_mh = mh(&mut entries, 6, fin_impl);
    let fin_imt = mt(&mut entries, "(Ljava/lang/StringBuilder;)Ljava/lang/String;");

    let indy_sup = add_indy(&mut entries, 0, "get", "()Ljava/util/function/Supplier;");
    let indy_acc = add_indy(&mut entries, 1, "accept", "()Ljava/util/function/BiConsumer;");
    let indy_comb = add_indy(&mut entries, 2, "apply", "()Ljava/util/function/BinaryOperator;");
    let indy_fin = add_indy(&mut entries, 3, "apply", "()Ljava/util/function/Function;");

    let m_run_n = utf8(&mut entries, "run");
    let m_run_d = utf8(&mut entries, "()Ljava/lang/Object;");
    let m_sup_n = utf8(&mut entries, "l_sup");
    let m_sup_d = utf8(&mut entries, "()Ljava/lang/StringBuilder;");
    let m_acc_n = utf8(&mut entries, "l_acc");
    let m_acc_d = utf8(&mut entries, "(Ljava/lang/StringBuilder;Ljava/lang/String;)V");
    let m_comb_n = utf8(&mut entries, "l_comb");
    let m_comb_d = utf8(&mut entries, "(Ljava/lang/StringBuilder;Ljava/lang/StringBuilder;)Ljava/lang/StringBuilder;");
    let m_fin_n = utf8(&mut entries, "l_fin");
    let m_fin_d = utf8(&mut entries, "(Ljava/lang/StringBuilder;)Ljava/lang/String;");

    let run_code = code(&[
        &bc(0x06), // iconst_3
        &[0xBD], &obj_cls.to_be_bytes(),
        &bc(0x59), &bc(0x03), &[0x13], &s_a.to_be_bytes(), &bc(0x53),
        &bc(0x59), &bc(0x04), &[0x13], &s_b.to_be_bytes(), &bc(0x53),
        &bc(0x59), &bc(0x05), &[0x13], &s_c.to_be_bytes(), &bc(0x53),
        &invoke(INVOKESTATIC, list_of),
        &[0xB9], &list_stream.to_be_bytes(), &[1, 0],
        &[0xBA], &indy_sup.to_be_bytes(), &[0, 0],
        &[0xBA], &indy_acc.to_be_bytes(), &[0, 0],
        &[0xBA], &indy_comb.to_be_bytes(), &[0, 0],
        &[0xBA], &indy_fin.to_be_bytes(), &[0, 0],
        &bc(0x04), // iconst_1
        &[0xBD], &char_cls.to_be_bytes(),
        &bc(0x59), &bc(0x03), &[0xB2], &char_unordered.to_be_bytes(), &bc(0x53),
        &invoke(INVOKESTATIC, collector_of5),
        &[0xB9], &stream_collect.to_be_bytes(), &[2, 0],
        &bc(0xB0),
    ]);
    let sup_code = code(&[
        &[0xBB], &sb_cls.to_be_bytes(),
        &bc(0x59),
        &invoke(0xB7, sb_init),
        &bc(0xB0),
    ]);
    let acc_code = code(&[
        &bc(0x2A), // aload_0
        &bc(0x2B), // aload_1
        &invoke(INVOKEVIRTUAL, sb_append),
        &bc(0x57),
        &bc(RETURN),
    ]);
    let comb_code = code(&[&bc(0x2A), &bc(0xB0)]);
    let fin_code = code(&[
        &bc(0x2A),
        &invoke(INVOKEVIRTUAL, sb_tostr),
        &bc(0xB0),
    ]);

    let mut out = Vec::new();
    out.extend_from_slice(&0xCAFE_BABEu32.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&65u16.to_be_bytes());
    out.extend_from_slice(&((entries.len() + 1) as u16).to_be_bytes());
    for e in &entries {
        out.extend_from_slice(e);
    }
    out.extend_from_slice(&0x0021u16.to_be_bytes());
    out.extend_from_slice(&this_idx.to_be_bytes());
    out.extend_from_slice(&super_idx.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&5u16.to_be_bytes());
    for (mn, md, ms, ml, mc) in [
        (m_run_n, m_run_d, 10u16, 1u16, &run_code),
        (m_sup_n, m_sup_d, 4u16, 0u16, &sup_code),
        (m_acc_n, m_acc_d, 4u16, 2u16, &acc_code),
        (m_comb_n, m_comb_d, 2u16, 2u16, &comb_code),
        (m_fin_n, m_fin_d, 2u16, 1u16, &fin_code),
    ] {
        out.extend_from_slice(&0x0009u16.to_be_bytes());
        out.extend_from_slice(&mn.to_be_bytes());
        out.extend_from_slice(&md.to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&code_idx.to_be_bytes());
        let mut body = Vec::new();
        body.extend_from_slice(&ms.to_be_bytes());
        body.extend_from_slice(&ml.to_be_bytes());
        body.extend_from_slice(&(mc.len() as u32).to_be_bytes());
        body.extend_from_slice(mc);
        body.extend_from_slice(&0u16.to_be_bytes());
        body.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(&body);
    }
    // BootstrapMethods attribute (4 lambdas)
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&bsm_attr_idx.to_be_bytes());
    let mut bsm_body = Vec::new();
    bsm_body.extend_from_slice(&4u16.to_be_bytes());
    for (a0, a1, a2) in [
        (sup_mt, sup_mh, sup_imt),
        (acc_mt, acc_mh, acc_imt),
        (comb_mt, comb_mh, comb_imt),
        (fin_mt, fin_mh, fin_imt),
    ] {
        bsm_body.extend_from_slice(&lmf_mh.to_be_bytes());
        bsm_body.extend_from_slice(&3u16.to_be_bytes());
        bsm_body.extend_from_slice(&a0.to_be_bytes());
        bsm_body.extend_from_slice(&a1.to_be_bytes());
        bsm_body.extend_from_slice(&a2.to_be_bytes());
    }
    out.extend_from_slice(&(bsm_body.len() as u32).to_be_bytes());
    out.extend_from_slice(&bsm_body);

    let col_cls = parse(&out);
    let v_col = verify_wide_method(&col_cls, "run", "()Ljava/lang/Object;").unwrap();
    assert_eq!(
        execute_verified_wide_method(&v_col, &[], &mut host, DEFAULT_FUEL)
            .unwrap()
            .return_value,
        Some(WideValue::Str("abc".to_string()))
    );
}
