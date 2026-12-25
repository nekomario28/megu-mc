// SPDX-License-Identifier: LGPL-3.0-or-later
//! Decoder scaffolding shared by every `decode_*` family: the error type, the decoded
//! instruction record, and the operand readers.

use super::*;

// The opcode table lives inside `decode_insn` (further below) as one big
// `match` plus the [`WidenProfile`] gate. Anything absent from
// [`TIER2_SUPPORTED_OPCODES`] is `VmError::DisallowedOpcode`, and the table is
// exactly the arm set (`tier2_supported_opcodes_match_every_decode_arm`).
//
// The narrow profile ([`verify_subset_method`]) deliberately excludes even
// JVMS-valid opcodes: `aconst_null`, `ldc_w`/`ldc2_w`, `l*`/`d*`
// arithmetic and conversions, every array opcode, `get*`/`put*` field
// access, `if_acmp*`/`ifnull`/`ifnonnull`, `tableswitch`/`lookupswitch`,
// `goto_w`/`jsr`/`ret`, `areturn`/`lreturn`/`dreturn`, `athrow`,
// `invokespecial`/`invokedynamic`, `new`/`anewarray`/`newarray`/
// `multianewarray`, `checkcast`/`instanceof`, `monitorenter`/
// `monitorexit`, and `wide`.
//
// The widened profile ([`verify_wide_method`]) adds the category-2, switch,
// mod-field, and branch/return forms listed on that function, the int
// bitwise/shift/narrowing forms, the `dup*_x*` shuffles, `frem`, and the
// hook-local arena forms (`new` + `invokespecial <init>` against a class the
// loaded shim surface declares an `<init>` for, `newarray`/`anewarray`,
// `arraylength`, and the `*aload`/`*astore` array element accesses). It still
// rejects every exception, monitor, lock, dynamic-call, and type-check opcode.
pub(super) enum DecodeError {
    Vm(VmError),
}

pub(super) type DResult<T> = Result<T, DecodeError>;

pub(super) fn verr(e: VmError) -> DecodeError {
    DecodeError::Vm(e)
}

/// Decoded result of one instruction: the [`Insn`] plus its byte width.
pub(super) struct Decoded {
    pub(super) insn: Insn,
    pub(super) width: usize,
}

pub(super) fn operand_u1_at(code: &[u8], at: usize, i: usize) -> DResult<u8> {
    code.get(at + 1 + i)
        .copied()
        .ok_or_else(|| verr(VmError::TruncatedInstruction { offset: at }))
}

impl From<VmError> for DecodeError {
    fn from(e: VmError) -> Self {
        DecodeError::Vm(e)
    }
}

impl From<DecodeError> for VmError {
    fn from(e: DecodeError) -> Self {
        match e {
            DecodeError::Vm(v) => v,
        }
    }
}

/// One verified local `try`/`catch`/`finally` handler on instruction indices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct VerifiedExceptionHandler {
    pub(super) start_idx: usize,
    pub(super) end_idx: usize,
    pub(super) handler_idx: usize,
    pub(super) catch_type: Option<String>,
}

/// Maximum number of parsed classes held in one [`VerifiedClassPool`].
pub const MAX_POOL_CLASSES: usize = 8192;

/// Maximum number of transitively verified methods in one multi-class closure.
pub const MAX_CLOSURE_METHODS: usize = 256;
