// SPDX-License-Identifier: LGPL-3.0-or-later
//! Bounds, fuel, and the Tier-2 opcode contract: the single source of truth for which
//! JVMS opcodes the subset verifier accepts and how large a method may be.

use super::*;

// ---------------------------------------------------------------------------
// The Tier-2 opcode contract (one source of truth)
// ---------------------------------------------------------------------------
//
// [`decode_insn`] is the single place an opcode becomes part of the zero-JVM
// subset, and [`TIER2_SUPPORTED_OPCODES`] is the same set as data: `decode_insn`
// rejects anything outside it before decoding an operand, and
// `tests::tier2_supported_opcodes_match_every_decode_arm` proves the two agree
// with each other (it re-reads this file and diffs the table against the
// `match opcode` arms). `tools/mod_tier_classifier.py` reads the same arms, so
// the Python pre-flight classifier and this VM cannot diverge in the
// over-promising direction again (audit P0-6).
//
// Before this table the Python classifier blessed 15 opcodes the VM rejected,
// including `new`/`invokespecial`: a mod was classified Tier 2 and then failed
// at run time instead of escalating to Tier 3.

/// Every JVM opcode the widened Tier-2 profile decodes, ascending.
///
/// `0x2E..=0x35` (`*aload`), `0x4F..=0x56` (`*astore`), `0x5A`/`0x5B`/`0x5D`/
/// `0x5E` (the `dup*_x*` shuffles), `0x72` (`frem`), `0x78`/`0x7A`/`0x7C`/
/// `0x7E`/`0x80`/`0x82` (`int` bitwise/shift), `0x91..=0x93` (`i2b`/`i2c`/
/// `i2s`), `0xB7` (`invokespecial <init>`), `0xBA` (`invokedynamic` allowlist),
/// `0xBB..=0xBE` (`new`, `newarray`, `anewarray`, `arraylength`), `0xBF`
/// (`athrow` + local `Code.exception_table`), `0xC0`/`0xC1` (`checkcast`/
/// `instanceof`), `0xC2`/`0xC3` (`monitorenter`/`monitorexit`), `0xC4`
/// (`wide`), `0xC5` (`multianewarray`), and `0xC8` (`goto_w`) are the widening
/// this table records (all 199 non-deprecated JVM 21 opcodes).
/// Still absent, deliberately: deprecated pre-Java-6 `jsr`/`ret`/`jsr_w`
/// (`0xA8`/`0xA9`/`0xC9`) and debugger `breakpoint` (`0xCA`).
pub const TIER2_SUPPORTED_OPCODES: &[u8] = &[
    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D,
    0x0E, 0x0F, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x1B,
    0x1C, 0x1D, 0x1E, 0x1F, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x29,
    0x2A, 0x2B, 0x2C, 0x2D, 0x2E, 0x2F, 0x30, 0x31, 0x32, 0x33, 0x34, 0x35, 0x36, 0x37,
    0x38, 0x39, 0x3A, 0x3B, 0x3C, 0x3D, 0x3E, 0x3F, 0x40, 0x41, 0x42, 0x43, 0x44, 0x45,
    0x46, 0x47, 0x48, 0x49, 0x4A, 0x4B, 0x4C, 0x4D, 0x4E, 0x4F, 0x50, 0x51, 0x52, 0x53,
    0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5A, 0x5B, 0x5C, 0x5D, 0x5E, 0x5F, 0x60, 0x61,
    0x62, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6A, 0x6B, 0x6C, 0x6D, 0x6E, 0x6F,
    0x70, 0x71, 0x72, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7A, 0x7B, 0x7C, 0x7D,
    0x7E, 0x7F, 0x80, 0x81, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8A, 0x8B,
    0x8C, 0x8D, 0x8E, 0x8F, 0x90, 0x91, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99,
    0x9A, 0x9B, 0x9C, 0x9D, 0x9E, 0x9F, 0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7,
    0xAA, 0xAB, 0xAC, 0xAD, 0xAE, 0xAF, 0xB0, 0xB1, 0xB2, 0xB3, 0xB4, 0xB5, 0xB6, 0xB7,
    0xB8, 0xB9, 0xBA, 0xBB, 0xBC, 0xBD, 0xBE, 0xBF, 0xC0, 0xC1, 0xC2, 0xC3, 0xC4, 0xC5,
    0xC6, 0xC7, 0xC8,
];

/// Opcodes this subset decodes, but which [`emit_wasm_from_verified`] cannot
/// express yet: the hook-local arena forms (`new` + `invokespecial <init>`,
/// `newarray`/`anewarray`/`multianewarray`, `*aload`/`*astore`, `arraylength`),
/// allowlisted `invokedynamic`, bounded `athrow` / local exception handlers,
/// deterministic single-thread `monitorenter`/`monitorexit`, `wide`,
/// runtime type checks (`checkcast`/`instanceof`),
/// the form-dependent shuffles (`dup_x2`, `dup2_x1`, `dup2_x2`), and `frem`.
///
/// They run on the interpreter ([`execute_verified_wide_method`]); the AOT
/// pipeline escalates the hook to Tier 3 instead of emitting a module that
/// would be wrong. The pre-existing emitter limitations (`pop2`/`dup2`, string
/// constants, mod-owned fields, `drem`) stay out of this list because the
/// emitter reports those per instruction with its own message.
pub const TIER2_NO_WASM_LOWERING_OPCODES: &[u8] = &[
    0x2E, 0x2F, 0x30, 0x31, 0x32, 0x33, 0x34, 0x35, // *aload
    0x4F, 0x50, 0x51, 0x52, 0x53, 0x54, 0x55, 0x56, // *astore
    0x5B, 0x5D, 0x5E, // dup_x2 / dup2_x1 / dup2_x2
    0x72, // frem
    0xB7, // invokespecial <init>
    0xBA, // invokedynamic (StringConcatFactory / ObjectMethods / SwitchBootstraps / bounded LambdaMetafactory)
    0xBB, 0xBC, 0xBD, 0xBE, // new / newarray / anewarray / arraylength
    0xBF, // athrow (bounded local exception dispatch)
    0xC0, 0xC1, // checkcast / instanceof
    0xC2, 0xC3, // monitorenter / monitorexit (deterministic single-thread hook-local)
    0xC4, // wide
    0xC5, // multianewarray
];

/// `true` when `opcode` is inside the zero-JVM Tier-2 subset, i.e. when
/// [`decode_insn`] has an arm for it in the widened profile.
pub fn tier2_supported_opcode(opcode: u8) -> bool {
    TIER2_SUPPORTED_OPCODES.binary_search(&opcode).is_ok()
}

/// `true` when `opcode` is decoded *and* the WebAssembly lowering can express
/// it. This is the gate the Tier-2 pipeline applies before promising a hook is
/// zero-JVM ready; [`tier2_supported_opcode`] minus this is exactly
/// [`TIER2_NO_WASM_LOWERING_OPCODES`].
pub fn tier2_lowerable_opcode(opcode: u8) -> bool {
    tier2_supported_opcode(opcode) && TIER2_NO_WASM_LOWERING_OPCODES.binary_search(&opcode).is_err()
}

/// Scan one method's `(byte offset, opcode)` stream against
/// [`tier2_supported_opcode`] without verifying it.
///
/// The pipeline uses this as a pre-flight Tier-3 escalation: a hook whose
/// bytecode contains an opcode outside the shared table is escalated *by
/// opcode*, so the classifier and the compiler report the same reason instead
/// of one blessing a hook the other cannot decode.
pub fn scan_method_opcodes(
    class: &ParsedClassMethods,
    name: &str,
    descriptor: &str,
) -> Result<Vec<(usize, u8)>, VmError> {
    let method = class
        .methods
        .iter()
        .find(|method| method.name == name && method.descriptor == descriptor)
        .ok_or_else(|| VmError::MethodNotFound(format!("{name}{descriptor}")))?;
    if method.code.is_empty() {
        return Err(VmError::MethodHasNoCode(format!("{name}{descriptor}")));
    }
    let mut ctx = DecodeCtx {
        code: &method.code,
        cp: &class.cp,
        own_class: &class.class_name,
        bootstrap_methods: &class.bootstrap_methods,
        class_methods: &class.methods,
        profile: WidenProfile::Wide,
        pool: None,
        branches: Vec::new(),
    };
    let mut opcodes = Vec::new();
    let mut pos = 0usize;
    while pos < method.code.len() {
        let decoded = decode_insn(&mut ctx, pos).map_err(VmError::from)?;
        opcodes.push((pos, method.code[pos]));
        pos += decoded.width;
    }
    Ok(opcodes)
}

// ---------------------------------------------------------------------------
// Bounds & limits
// ---------------------------------------------------------------------------

/// Largest `code_length` the narrow verifier accepts (JVMS `u4`, subset cap).
pub const MAX_CODE_LENGTH: usize = 4096;

/// Largest `code_length` the widened verifier accepts.
pub const MAX_WIDE_CODE_LENGTH: usize = 16384;

/// Largest `max_stack` the verifier accepts.
pub const MAX_OPERAND_STACK: usize = 64;

/// Largest `max_locals` the narrow verifier accepts.
pub const MAX_LOCAL_SLOTS: usize = 64;

/// Largest `max_locals` the widened verifier accepts (supports `0xC4 wide`).
pub const MAX_WIDE_LOCAL_SLOTS: usize = 512;

/// Default instruction budget for [`execute_verified_method`].
pub const DEFAULT_FUEL: u32 = 10_000;

/// Largest UTF-8 byte length a runtime string concatenation or record
/// `toString()` may produce.
pub const MAX_STRING_LEN: usize = 4096;

/// Largest nested SAM lambda invocation depth inside one hook execution.
pub const MAX_LAMBDA_CALL_DEPTH: usize = 8;

// Parse-time structural caps (defense in depth on top of `u16` counts).
pub(super) const MAX_CONSTANT_POOL: usize = 8192;
pub(super) const MAX_METHODS: usize = 2048;
pub(super) const MAX_FIELDS: usize = 2048;
pub(super) const MAX_INTERFACES: usize = 256;
pub(super) const MAX_ATTRIBUTES: usize = 512;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------
