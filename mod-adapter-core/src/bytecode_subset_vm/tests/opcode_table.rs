// SPDX-License-Identifier: LGPL-3.0-or-later
//! The published Tier-2 opcode contract checked against every decode arm and the WASM
//! lowering table.

use super::*;

// -------------------------------------------------------------------
// Tier-2 opcode contract (audit P0-6)
// -------------------------------------------------------------------

/// The opcode table must be exactly the set `decode_insn` decodes.
///
/// The classifier (`tools/mod_tier_classifier.py`) reads the same
/// `match opcode` arms, so this test is what keeps the Rust table, the
/// decoder, and the Python pre-flight in one agreement instead of the
/// 15-opcode over-promise the audit found.
#[test]
fn tier2_supported_opcodes_match_every_decode_arm() {
    let source = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/bytecode_subset_vm.rs"
    ))
    .expect("VM source must be readable from the crate root");
    let start = source
        .find("fn decode_insn(ctx: &mut DecodeCtx<'_>, offset: usize) -> DResult<Decoded> {")
        .expect("decode_insn must exist");
    let open = source[start..].find('{').expect("body") + start;
    let mut depth = 0usize;
    let mut end = open;
    for (index, ch) in source[open..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    end = open + index;
                    break;
                }
            }
            _ => {}
        }
    }
    let body = &source[open..end];
    let mut arms: Vec<u8> = Vec::new();
    for line in body.lines() {
        // Top-level arms are indented by eight spaces and carry the
        // pattern before `=>`; nothing else in the body matches that.
        let indent = line.len() - line.trim_start().len();
        if indent != 8 || !line.contains("=>") {
            continue;
        }
        let pattern = line.split("=>").next().unwrap_or("");
        if !pattern
            .trim()
            .chars()
            .all(|c| c.is_ascii_hexdigit() || matches!(c, 'x' | 'X' | '.' | '=' | '|' | ' '))
        {
            continue;
        }
        // One `0xNN` token at `at`, or `None` when the text there is not an
        // opcode literal. Every arm in the decoder is spelled with that
        // prefix, so this is the only token shape to recognise.
        let opcode_at = |at: usize| -> Option<u8> {
            let bytes = pattern.as_bytes();
            if bytes.get(at) != Some(&b'0') {
                return None;
            }
            if !matches!(bytes.get(at + 1), Some(b'x' | b'X')) {
                return None;
            }
            let digits = pattern.get(at + 2..at + 4)?;
            u8::from_str_radix(digits, 16).ok()
        };
        let mut index = 0usize;
        while index < pattern.len() {
            let Some(low) = opcode_at(index) else {
                index += 1;
                continue;
            };
            arms.push(low);
            // `0xNN..=0xMM` repeats the `0x` prefix after the `..=`, so the
            // range end starts seven bytes into the token; a plain
            // `0xNN`, and each operand of an `A | B` pattern, is four.
            match opcode_at(index + 7) {
                Some(high) if pattern[index + 4..].starts_with("..=") => {
                    for opcode in low..=high {
                        arms.push(opcode);
                    }
                    index += 12;
                }
                _ => index += 4,
            }
        }
    }
    arms.sort_unstable();
    arms.dedup();
    assert!(!arms.is_empty(), "no decode arms parsed");
    assert_eq!(
        arms.as_slice(),
        TIER2_SUPPORTED_OPCODES,
        "TIER2_SUPPORTED_OPCODES must be exactly the decode_insn arm set"
    );
    // The table is searched with `binary_search`, so it must stay sorted
    // and duplicate-free.
    let mut sorted = TIER2_SUPPORTED_OPCODES.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.as_slice(), TIER2_SUPPORTED_OPCODES);
}

#[test]
fn no_wasm_lowering_opcodes_are_a_subset_of_the_supported_table() {
    for opcode in TIER2_NO_WASM_LOWERING_OPCODES {
        assert!(
            tier2_supported_opcode(*opcode),
            "0x{opcode:02X} is listed as unlowerable but is not decoded"
        );
        assert!(!tier2_lowerable_opcode(*opcode));
    }
    // `new`, `invokespecial`, every array opcode, `frem` and the
    // form-dependent shuffles are the group this widening added.
    for opcode in [0xBBu8, 0xB7, 0xBC, 0xBD, 0xBE, 0x2E, 0x35, 0x4F, 0x56, 0x72, 0x5B, 0x5D, 0x5E] {
        assert!(tier2_supported_opcode(opcode), "0x{opcode:02X}");
        assert!(!tier2_lowerable_opcode(opcode), "0x{opcode:02X}");
    }
    // The opcodes this lane added with a lowering stay lowerable.
    for opcode in [0x78u8, 0x7A, 0x7C, 0x7E, 0x80, 0x82, 0x91, 0x92, 0x93, 0x5A, 0xC8] {
        assert!(tier2_lowerable_opcode(opcode), "0x{opcode:02X}");
    }
}

// -------------------------------------------------------------------
// The widened numeric/stack opcodes (audit P0-5)
// -------------------------------------------------------------------

#[test]
fn int_bitwise_shift_and_narrowing_opcodes_verify_execute_and_lower() {
    // `(II)I` → `a ^ b` through ixor.
    let a = ClassAssembler::new("com/example/Bitwise");
    let bytes = a.finish(&[MethodSpec::static_method(
        "xor",
        "(II)I",
        2,
        2,
        code(&[&bc(ILOAD_0), &bc(ILOAD_1), &bc(0x82), &bc(IRETURN)]),
    )]);
    let class = parse(&bytes);
    let method = verify_wide_method(&class, "xor", "(II)I").expect("ixor verifies");
    assert!(tier2_lowerable_opcode(0x82));
    emit_wasm_from_verified(&method, &WasmEmitOptions::default()).expect("ixor lowers");
    let mut host = WideHost::default();
    let result = wide_run(
        &bytes,
        "xor",
        "(II)I",
        &[WideValue::Int(0b1100), WideValue::Int(0b1010)],
        &mut host,
    );
    assert_eq!(result.return_value, Some(WideValue::Int(0b0110)));

    // `(I)I` → `1 << value` through ishl.
    let a = ClassAssembler::new("com/example/Shift");
    let bytes = a.finish(&[MethodSpec::static_method(
        "shift",
        "(I)I",
        2,
        1,
        code(&[&bc(ICONST_1), &bc(ILOAD_0), &bc(0x78), &bc(IRETURN)]),
    )]);
    let mut host = WideHost::default();
    let result = wide_run(&bytes, "shift", "(I)I", &[WideValue::Int(4)], &mut host);
    assert_eq!(result.return_value, Some(WideValue::Int(16)));
    // `iushr` is the logical shift: 0x8000_0000 >> 31 == 1.
    let a = ClassAssembler::new("com/example/ULogShift");
    let bytes = a.finish(&[MethodSpec::static_method(
        "shift",
        "(I)I",
        2,
        1,
        code(&[&bc(ILOAD_0), &bc(BIPUSH), &[31], &bc(0x7C), &bc(IRETURN)]),
    )]);
    let mut host = WideHost::default();
    let result = wide_run(&bytes, "shift", "(I)I", &[WideValue::Int(i32::MIN)], &mut host);
    assert_eq!(result.return_value, Some(WideValue::Int(1)));
    // `ishr` is arithmetic: 0x8000_0000 >> 31 == -1.
    let a = ClassAssembler::new("com/example/LogShift");
    let bytes = a.finish(&[MethodSpec::static_method(
        "shift",
        "(I)I",
        2,
        1,
        code(&[&bc(ILOAD_0), &bc(BIPUSH), &[31], &bc(0x7A), &bc(IRETURN)]),
    )]);
    let mut host = WideHost::default();
    let result = wide_run(&bytes, "shift", "(I)I", &[WideValue::Int(i32::MIN)], &mut host);
    assert_eq!(result.return_value, Some(WideValue::Int(-1)));

    // Narrowing: `0x1FF` through i2b is `-1`, through i2c is `0x1FF`,
    // through i2s is `0x1FF`; `0x1_8001` through i2s is `-32767`.
    for (opcode, input, expected) in [
        (0x91u8, 0x1FFi32, -1i32),
        (0x92, 0x1_8001, 0x8001),
        (0x93, 0x1_8001, -32767),
    ] {
        let a = ClassAssembler::new("com/example/Narrow");
        let bytes = a.finish(&[MethodSpec::static_method(
            "narrow",
            "(I)I",
            2,
            1,
            code(&[&bc(ILOAD_0), &bc(opcode), &bc(IRETURN)]),
        )]);
        let mut host = WideHost::default();
        let result = wide_run(&bytes, "narrow", "(I)I", &[WideValue::Int(input)], &mut host);
        assert_eq!(
            result.return_value,
            Some(WideValue::Int(expected)),
            "opcode 0x{opcode:02X}"
        );
    }
}

#[test]
fn frem_is_the_ieee_remainder_and_lowers_fail_closed() {
    let a = ClassAssembler::new("com/example/Rem");
    let bytes = a.finish(&[MethodSpec::static_method(
        "rem",
        "(FF)F",
        2,
        2,
        code(&[&bc(0x22), &bc(0x23), &bc(0x72), &bc(0xAE)]), // fload_0, fload_1, frem, freturn
    )]);
    let class = parse(&bytes);
    let method = verify_wide_method(&class, "rem", "(FF)F").expect("frem verifies");
    // No MVP `frem`: the lowering must fail closed, not approximate.
    let error = emit_wasm_from_verified(&method, &WasmEmitOptions::default())
        .expect_err("frem has no MVP opcode");
    assert!(matches!(error, VmError::UnsupportedWasmLowering(_)));
    let mut host = WideHost::default();
    let result = wide_run(
        &bytes,
        "rem",
        "(FF)F",
        &[WideValue::Float(7.5), WideValue::Float(2.0)],
        &mut host,
    );
    assert_eq!(result.return_value, Some(WideValue::Float(1.5)));
}
