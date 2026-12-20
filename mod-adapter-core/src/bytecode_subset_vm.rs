// SPDX-License-Identifier: LGPL-3.0-or-later

//! Pure-`std`, zero-JVM bounded `.class` bytecode subset evaluator.
//!
//! Runs *safe* mod event/logic methods — damage modifiers, right-click
//! handlers, simple arithmetic gates — without ever launching a JVM.
//! Three fail-closed stages stand between a mod JAR and a server tick:
//!
//! 1. [`parse_class_methods`] parses real JVMS §4 `.class` bytes (magic
//!    `0xCAFEBABE`, the full constant-pool tag set with dual-slot
//!    `Long`/`Double` handling, methods, and each method's `Code`
//!    attribute) using the same clean-room conventions as
//!    [`crate::class_mixin_scanner`]. Truncation, bad magic, oversized
//!    counts, and malformed modified UTF-8 are hard errors — never a
//!    panic, never a partial class.
//! 2. [`verify_subset_method`] statically verifies a method **before a
//!    single opcode executes**: every instruction is inside an explicit
//!    `ALLOWED` opcode table, every `u8`/`u16` operand is bounds-checked,
//!    every branch target lands exactly on an instruction boundary inside
//!    the code array, every `ldc`/`invoke*` constant-pool index resolves
//!    to the tag the opcode requires, `code_length <=
//!    [`MAX_CODE_LENGTH`]`, `max_stack <= [`MAX_OPERAND_STACK`]`,
//!    `max_locals <= [`MAX_LOCAL_SLOTS`]`, a dataflow pass proves the
//!    operand-stack depth never exceeds `max_stack` and agrees at every
//!    merge point, and every `invokestatic`/`invokevirtual`/
//!    `invokeinterface` target resolves through `resolve_host_call` to an
//!    allowlisted [`HostCallKind`] — Mojang and clean symbolic
//!    descriptors alike. Reflection (`java/lang/reflect/*`,
//!    `java/lang/Class`, `java/lang/invoke/*`), process/OS/IO/network
//!    classes (`java/lang/Runtime`, `java/lang/ProcessBuilder`,
//!    `java/io/*`, `java/nio/*`, `java/net/*`, `javax/naming/*`,
//!    `sun/misc/Unsafe`, ...), and *any* unknown class or method are hard
//!    rejections — as are `new`, `anewarray`, `athrow`, `monitorenter`,
//!    `invokedynamic`, field access, `l*`/`d*`/`a*return` forms, and
//!    every other opcode outside the table.
//! 3. [`execute_verified_method`] interprets the verified instruction
//!    list on a deterministic [`VmValue`] stack with exact Java semantics
//!    (`wrapping_*` integer arithmetic, `i32::MIN / -1` wraparound,
//!    divide/remainder-by-zero errors, `f2i` saturation, `fcmpl`/`fcmpg`
//!    NaN polarity) under a strict instruction fuel cap — an infinite
//!    `goto` loop ends in [`VmError::OutOfFuel`], never in a hung tick.
//!
//! The only way bytecode touches the outside world is the allowlisted
//! [`SubsetVmHost`] bridge: player/level/event accessors, bounded float
//! math, and (through [`WideSubsetVmHost`]) the multi-subsystem
//! [`ModHostCall`] surface. There is no heap, no allocation opcode, no
//! exception mechanism, no reflection, and no native call — a Megu2Shell-
//! style `InitialContext.lookup` or `Runtime.exec` payload is rejected by
//! the verifier before its first instruction executes.
//!
//! Two verification profiles share this one implementation:
//!
//! - [`verify_subset_method`] is the original category-1 subset. Its
//!   accepted language is unchanged, byte for byte.
//! - [`verify_wide_method`] additionally accepts JVMS §2.11.1 category-2
//!   `long`/`double` values (with dual-slot local/stack accounting),
//!   `tableswitch`/`lookupswitch`, `if_acmp*`/`ifnull`/`ifnonnull`,
//!   `aconst_null`, `ldc2_w`, `pop2`/`dup2`, `areturn`/`lreturn`/
//!   `dreturn`, mod-owned scalar field access
//!   (`getfield`/`putfield`/`getstatic`/`putstatic` whose owner *is* the
//!   class under verification), and the multi-subsystem host calls.
//!   [`execute_verified_wide_method`] runs those methods;
//!   [`emit_wasm_from_verified`] lowers the representable ones to a
//!   WebAssembly MVP module for `megu-wasm-mod-runtime`.
//!
//! That lowering has two host-import contracts ([`WasmImportAbi`]): the VM's
//! own vocabulary (the default, byte-stable) and `megu_v1` contract revision 3
//! (`host_event_*`/`host_entity_*`, what the runtime actually binds). It can
//! also wrap a `(L<event>;)V` handler in the runtime's
//! `megu_on_event(i32, i32) -> i32` entry shape
//! ([`WasmEmitOptions::event_entry_trampoline`]), which is what makes a lifted
//! NeoForge `@SubscribeEvent` handler dispatchable with no JVM.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fmt;
use std::sync::OnceLock;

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
/// `instanceof`), and `0xC8` (`goto_w`) are the widening this table records.
/// Still absent, deliberately: `jsr`/`ret` (`0xA8`/`0xA9`),
/// `monitorenter`/`monitorexit` (`0xC2`/`0xC3`), `wide` (`0xC4`),
/// `multianewarray` (`0xC5`), `jsr_w` (`0xC9`), and `breakpoint` (`0xCA`).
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
    0xB8, 0xB9, 0xBA, 0xBB, 0xBC, 0xBD, 0xBE, 0xBF, 0xC0, 0xC1, 0xC6, 0xC7, 0xC8,
];

/// Opcodes this subset decodes, but which [`emit_wasm_from_verified`] cannot
/// express yet: the hook-local arena forms (`new` + `invokespecial <init>`,
/// `newarray`/`anewarray`, `*aload`/`*astore`, `arraylength`),
/// allowlisted `invokedynamic`, bounded `athrow` / local exception handlers,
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
    0xBA, // invokedynamic (StringConcatFactory / ObjectMethods / bounded LambdaMetafactory)
    0xBB, 0xBC, 0xBD, 0xBE, // new / newarray / anewarray / arraylength
    0xBF, // athrow (bounded local exception dispatch)
    0xC0, 0xC1, // checkcast / instanceof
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

/// Largest `code_length` the verifier accepts (JVMS `u4`, subset cap).
pub const MAX_CODE_LENGTH: usize = 4096;

/// Largest `max_stack` the verifier accepts.
pub const MAX_OPERAND_STACK: usize = 64;

/// Largest `max_locals` the verifier accepts.
pub const MAX_LOCAL_SLOTS: usize = 64;

/// Default instruction budget for [`execute_verified_method`].
pub const DEFAULT_FUEL: u32 = 10_000;

/// Largest UTF-8 byte length a runtime string concatenation or record
/// `toString()` may produce.
pub const MAX_STRING_LEN: usize = 4096;

/// Largest nested SAM lambda invocation depth inside one hook execution.
pub const MAX_LAMBDA_CALL_DEPTH: usize = 8;

// Parse-time structural caps (defense in depth on top of `u16` counts).
const MAX_CONSTANT_POOL: usize = 8192;
const MAX_METHODS: usize = 2048;
const MAX_FIELDS: usize = 2048;
const MAX_INTERFACES: usize = 256;
const MAX_ATTRIBUTES: usize = 512;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Why a `.class` parse, verification, or bounded execution failed.
/// Every variant is terminal: nothing partially verified or partially
/// executed is ever treated as success.
#[derive(Clone, Debug, PartialEq)]
pub enum VmError {
    /// `magic != 0xCAFEBABE` — not a JVM class file.
    BadMagic,
    /// Fewer bytes than the JVMS §4 structure being read requires.
    Truncated(&'static str),
    /// A constant-pool index was 0 or past `constant_pool_count - 1`.
    BadConstantPoolIndex(&'static str),
    /// A constant-pool slot held a tag other than the consumer requires.
    BadConstantPoolTag(&'static str),
    /// Constant-pool tag byte outside the standard `1..=20` set.
    UnsupportedConstantPoolTag(u8),
    /// A `CONSTANT_Utf8` payload is not well-formed modified UTF-8.
    InvalidUtf8,
    /// Structurally invalid in some other way; the string names where.
    Malformed(&'static str),
    /// A `u16` count exceeded the module's structural cap.
    LimitExceeded(&'static str),
    /// No method matched the requested `(name, descriptor)` pair.
    MethodNotFound(String),
    /// The matched method has no `Code` attribute (abstract/native).
    MethodHasNoCode(String),
    /// `code_length` exceeded [`MAX_CODE_LENGTH`].
    CodeTooLong { length: usize, max: usize },
    /// `max_stack` exceeded [`MAX_OPERAND_STACK`].
    StackTooDeep { max_stack: usize, max: usize },
    /// `max_locals` exceeded [`MAX_LOCAL_SLOTS`].
    TooManyLocals { max_locals: usize, max: usize },
    /// An opcode outside the subset allowlist was found during
    /// verification — the instruction never executes.
    DisallowedOpcode { offset: usize, opcode: u8 },
    /// A multi-byte instruction ran past `code_length`.
    TruncatedInstruction { offset: usize },
    /// A branch target was outside the code array or landed inside a
    /// multi-byte instruction rather than on an instruction boundary.
    BadBranchTarget { offset: usize, target: i64 },
    /// An `invoke*` constant-pool index did not resolve to a
    /// `Methodref`/`InterfaceMethodref` (or `ldc` to a loadable
    /// `Integer`/`Float`/`String` constant).
    BadConstantKind { offset: usize, ctx: &'static str },
    /// The invocation target names an explicitly forbidden class family
    /// (reflection, process/IO/network, `sun.misc.Unsafe`, JNDI, ...).
    ForbiddenHostClass { offset: usize, class: String },
    /// The invocation target is not on the [`HostCallKind`] allowlist.
    UnknownHostCall {
        offset: usize,
        class: String,
        method: String,
        descriptor: String,
    },
    /// `(class, name)` matched an allowlisted host method but the
    /// descriptor did not — the call is rejected rather than coerced.
    HostSignatureMismatch {
        offset: usize,
        class: String,
        method: String,
        descriptor: String,
    },
    /// An `invokeinterface` `count` operand disagreed with the resolved
    /// host signature (`count` must be args + receiver per JVMS §6.5).
    BadInterfaceCount {
        offset: usize,
        count: u8,
        expected: usize,
    },
    /// The dataflow verifier proved an instruction can run with fewer
    /// operands on the stack than it pops.
    VerifyStackUnderflow { offset: usize },
    /// The dataflow verifier proved an instruction can leave the operand
    /// stack deeper than the method's declared `max_stack`.
    VerifyStackOverflow { offset: usize },
    /// Two control-flow paths reach one instruction with different
    /// operand-stack depths — unverifiable, so rejected.
    VerifyStackMerge {
        offset: usize,
        depth_a: usize,
        depth_b: usize,
    },
    /// Execution would fall off the end of the code array (the JVMS
    /// forbids the last instruction from completing normally).
    VerifyFallThrough { offset: usize },
    /// A load/store/`iinc`/argument slot was outside `max_locals`.
    LocalIndexOutOfBounds { index: usize },
    /// The instruction fuel budget was exhausted — a `goto`-self loop or
    /// runaway branch cannot hang the server tick.
    OutOfFuel,
    /// `idiv`/`irem` with a zero divisor.
    ArithmeticDivByZero,
    /// The operand stack underflowed or overflowed at run time. Verified
    /// code never reaches this; it is defense in depth.
    StackUnderflow,
    /// A value of the wrong [`VmValue`] kind reached an instruction or
    /// host call (`fload` on an `Int` local, an `Int` receiver, ...).
    TypeMismatch(&'static str),
    /// A host bridge returned an error or a value of the wrong kind.
    HostError(String),
    /// `ireturn`/`freturn` completed without a value, or `return` on a
    /// method the caller asked for a value from — defensive only.
    MissingReturnValue,
    /// A `getfield`/`putfield`/`getstatic`/`putstatic` named a class other
    /// than the class under verification, or a descriptor outside the
    /// mod-owned scalar set. Only a mod's *own* scalar fields may be read
    /// or written; vanilla, JDK, loader, and foreign object state stay
    /// unreachable.
    ForbiddenFieldAccess {
        offset: usize,
        class: String,
        field: String,
    },
    /// A `tableswitch`/`lookupswitch` operand was structurally invalid:
    /// a truncated jump table, `low > high`, unsorted `lookupswitch`
    /// keys, or a non-zero `tableswitch` padding byte.
    MalformedSwitch { offset: usize },
    /// The WebAssembly lowering cannot represent a verified construct
    /// exactly. Fail-closed: no approximate `.wasm` is ever emitted.
    UnsupportedWasmLowering(&'static str),
    /// A `new` (or `newarray`/`anewarray`) named a class the loaded shim
    /// surface does not carry an `<init>` for, so the arena record cannot
    /// be described authoritatively. JVMS `new` on an arbitrary
    /// JDK/reflection target stays forbidden outright.
    UnsupportedAllocation { offset: usize, class: String },
    /// The hook-local arena is full: too many live objects or too many
    /// elements in one array. Never grows past the documented cap.
    ArenaExhausted(&'static str),
    /// A tagged hook-local arena handle (an array or an arena value
    /// object) would have escaped into a host call. The VM keeps those
    /// values private to the hook, so a host never sees a forged engine
    /// object; a host that wants to resolve them opts in with
    /// [`WideSubsetVmHost::accepts_arena_handles`].
    ArenaHandleEscaped(String),
    /// `checkcast` failed because the runtime object type is not assignable to
    /// the target JVM type. Fail-closed: never silently casts.
    ClassCastFailed { actual: String, expected: String },
    /// `invokedynamic` targeted a bootstrap factory outside the bounded safe
    /// allowlist (`StringConcatFactory`, `ObjectMethods.bootstrap`, and
    /// same-class/allowlisted `LambdaMetafactory`).
    UnsupportedInvokeDynamic { offset: usize, bootstrap: String },
    /// A runtime string concatenation exceeded [`MAX_STRING_LEN`].
    StringTooLong { len: usize, max: usize },
    /// Nested SAM lambda execution exceeded [`MAX_LAMBDA_CALL_DEPTH`].
    CallDepthExceeded { depth: usize, max: usize },
    /// `athrow` escaped all local `try`/`catch`/`finally` handlers in this method.
    /// Fail-closed: triggers hook quarantine and transaction rollback upstream.
    UncaughtException {
        class: String,
        message: Option<String>,
    },
}

impl fmt::Display for VmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadMagic => f.write_str("bad magic (not a 0xCAFEBABE class file)"),
            Self::Truncated(what) => write!(f, "truncated class file reading {what}"),
            Self::BadConstantPoolIndex(ctx) => {
                write!(f, "constant-pool index out of range for {ctx}")
            }
            Self::BadConstantPoolTag(ctx) => {
                write!(f, "constant-pool slot has the wrong tag for {ctx}")
            }
            Self::UnsupportedConstantPoolTag(tag) => {
                write!(f, "unsupported constant-pool tag {tag}")
            }
            Self::InvalidUtf8 => f.write_str("invalid modified UTF-8 in CONSTANT_Utf8"),
            Self::Malformed(what) => write!(f, "malformed input: {what}"),
            Self::LimitExceeded(what) => write!(f, "structural limit exceeded: {what}"),
            Self::MethodNotFound(sig) => write!(f, "no such method: {sig}"),
            Self::MethodHasNoCode(sig) => write!(f, "method has no Code attribute: {sig}"),
            Self::CodeTooLong { length, max } => {
                write!(f, "code_length {length} exceeds bound {max}")
            }
            Self::StackTooDeep { max_stack, max } => {
                write!(f, "max_stack {max_stack} exceeds bound {max}")
            }
            Self::TooManyLocals { max_locals, max } => {
                write!(f, "max_locals {max_locals} exceeds bound {max}")
            }
            Self::DisallowedOpcode { offset, opcode } => {
                write!(f, "disallowed opcode 0x{opcode:02X} at offset {offset}")
            }
            Self::TruncatedInstruction { offset } => {
                write!(f, "instruction at offset {offset} runs past code_length")
            }
            Self::BadBranchTarget { offset, target } => {
                write!(f, "branch at offset {offset} targets invalid offset {target}")
            }
            Self::BadConstantKind { offset, ctx } => {
                write!(f, "bad constant-pool kind for {ctx} at offset {offset}")
            }
            Self::ForbiddenHostClass { offset, class } => {
                write!(f, "forbidden host class {class} at offset {offset}")
            }
            Self::UnknownHostCall {
                offset,
                class,
                method,
                descriptor,
            } => write!(
                f,
                "call to non-allowlisted method {class}.{method}{descriptor} at offset {offset}"
            ),
            Self::HostSignatureMismatch {
                offset,
                class,
                method,
                descriptor,
            } => write!(
                f,
                "host method {class}.{method} does not support descriptor {descriptor} (offset {offset})"
            ),
            Self::BadInterfaceCount {
                offset,
                count,
                expected,
            } => write!(
                f,
                "invokeinterface count {count} != expected {expected} at offset {offset}"
            ),
            Self::VerifyStackUnderflow { offset } => {
                write!(f, "operand stack underflow at offset {offset}")
            }
            Self::VerifyStackOverflow { offset } => {
                write!(f, "operand stack exceeds max_stack at offset {offset}")
            }
            Self::VerifyStackMerge {
                offset,
                depth_a,
                depth_b,
            } => write!(
                f,
                "inconsistent stack depths {depth_a} vs {depth_b} merging at offset {offset}"
            ),
            Self::VerifyFallThrough { offset } => {
                write!(f, "execution can fall off the end after offset {offset}")
            }
            Self::LocalIndexOutOfBounds { index } => {
                write!(f, "local slot {index} out of bounds")
            }
            Self::OutOfFuel => f.write_str("instruction fuel exhausted"),
            Self::ArithmeticDivByZero => f.write_str("integer division by zero"),
            Self::StackUnderflow => f.write_str("operand stack underflow"),
            Self::TypeMismatch(ctx) => write!(f, "type mismatch: {ctx}"),
            Self::HostError(msg) => write!(f, "host bridge error: {msg}"),
            Self::MissingReturnValue => f.write_str("method returned no value"),
            Self::ForbiddenFieldAccess {
                offset,
                class,
                field,
            } => write!(
                f,
                "forbidden field access {class}.{field} at offset {offset}"
            ),
            Self::MalformedSwitch { offset } => {
                write!(f, "malformed switch operand at offset {offset}")
            }
            Self::UnsupportedWasmLowering(what) => {
                write!(f, "method cannot be lowered to WebAssembly: {what}")
            }
            Self::UnsupportedAllocation { offset, class } => write!(
                f,
                "allocation of {class} at offset {offset} has no shim-surface <init> record"
            ),
            Self::ArenaExhausted(what) => write!(f, "hook-local arena exhausted: {what}"),
            Self::ArenaHandleEscaped(what) => {
                write!(f, "hook-local arena handle escaped into a host call: {what}")
            }
            Self::ClassCastFailed { actual, expected } => {
                write!(f, "class cast failed: cannot cast {actual} to {expected}")
            }
            Self::UnsupportedInvokeDynamic { offset, bootstrap } => {
                write!(
                    f,
                    "unsupported invokedynamic bootstrap {bootstrap} at offset {offset}"
                )
            }
            Self::StringTooLong { len, max } => {
                write!(f, "string length {len} exceeds bound {max}")
            }
            Self::CallDepthExceeded { depth, max } => {
                write!(f, "lambda call depth {depth} exceeds bound {max}")
            }
            Self::UncaughtException { class, message } => match message {
                Some(msg) => write!(f, "uncaught JVM exception {class}: {msg}"),
                None => write!(f, "uncaught JVM exception {class}"),
            },
        }
    }
}

impl std::error::Error for VmError {}

// ---------------------------------------------------------------------------
// Values & types
// ---------------------------------------------------------------------------

/// The category-1 value universe of the subset VM. `Ref` is an opaque
/// host handle (player, level, event) that bytecode can store, move, and
/// pass back to the host — never inspect, mutate, or forge. `Str`
/// carries `ldc` string constants into host calls such as
/// [`HostCallKind::PlayerSendMessage`].
#[derive(Clone, Debug, PartialEq)]
pub enum VmValue {
    Int(i32),
    Float(f32),
    /// Opaque host object handle; `0` is the JVM `null` and compares
    /// unequal to any live handle.
    Ref(u32),
    Str(String),
}

/// Expected shape of a [`VmValue`] for type checking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VmType {
    Int,
    Float,
    Ref,
    Str,
}

impl VmValue {
    fn ty(&self) -> VmType {
        match self {
            Self::Int(_) => VmType::Int,
            Self::Float(_) => VmType::Float,
            Self::Ref(_) => VmType::Ref,
            Self::Str(_) => VmType::Str,
        }
    }

    fn is_ref_kind(&self) -> bool {
        matches!(self, Self::Ref(_) | Self::Str(_))
    }

    /// Widen into the category-1/2 value universe. Always lossless.
    pub fn to_wide(&self) -> WideValue {
        match self {
            Self::Int(v) => WideValue::Int(*v),
            Self::Float(v) => WideValue::Float(*v),
            Self::Ref(v) => WideValue::Ref(*v),
            Self::Str(v) => WideValue::Str(v.clone()),
        }
    }
}

// ---------------------------------------------------------------------------
// Widened (category-1 and category-2) value universe
// ---------------------------------------------------------------------------

/// The value universe of the widened subset: the four original
/// category-1 shapes plus JVMS §2.11.1 category-2 `long`/`double`.
///
/// `VmType`/`VmValue` keep their historical four variants because their
/// variant set is matched exhaustively by callers outside this module;
/// the widened subset therefore carries its own value pair instead of
/// silently overloading the narrow one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WideType {
    Int,
    Long,
    Float,
    Double,
    /// An opaque host object handle (JVMS reference, category 1).
    Ref,
    /// A `java/lang/String` constant (category 1).
    Str,
}

impl WideType {
    /// JVMS §2.6.1 operand-stack / local-slot width: `long` and `double`
    /// occupy two slots, everything else one.
    pub fn slot_width(self) -> usize {
        match self {
            Self::Long | Self::Double => 2,
            _ => 1,
        }
    }

    /// Classify a scalar field descriptor (JVMS §4.3.2). Only the
    /// mod-owned scalar set is supported: `I`, `Z`, `B`, `S`, `C`, `J`,
    /// `F`, `D`, and `Ljava/lang/String;`. Object fields of any other
    /// type, and array fields, are rejected rather than guessed.
    pub fn from_scalar_field_descriptor(descriptor: &str) -> Option<Self> {
        match descriptor {
            "I" | "Z" | "B" | "S" | "C" => Some(Self::Int),
            "J" => Some(Self::Long),
            "F" => Some(Self::Float),
            "D" => Some(Self::Double),
            "Ljava/lang/String;" => Some(Self::Str),
            _ => None,
        }
    }

    /// The narrow (`VmType`) view of a category-1 widened type.
    pub fn to_narrow(self) -> Option<VmType> {
        match self {
            Self::Int => Some(VmType::Int),
            Self::Float => Some(VmType::Float),
            Self::Ref => Some(VmType::Ref),
            Self::Str => Some(VmType::Str),
            Self::Long | Self::Double => None,
        }
    }
}

impl From<VmType> for WideType {
    fn from(ty: VmType) -> Self {
        match ty {
            VmType::Int => Self::Int,
            VmType::Float => Self::Float,
            VmType::Ref => Self::Ref,
            VmType::Str => Self::Str,
        }
    }
}

/// One value in the widened VM. `Ref` is an opaque host handle where `0`
/// is `null`; `Str` is a `ldc` string constant.
#[derive(Clone, Debug, PartialEq)]
pub enum WideValue {
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    Ref(u32),
    Str(String),
}

impl WideValue {
    /// The declared type of this value.
    pub fn ty(&self) -> WideType {
        match self {
            Self::Int(_) => WideType::Int,
            Self::Long(_) => WideType::Long,
            Self::Float(_) => WideType::Float,
            Self::Double(_) => WideType::Double,
            Self::Ref(_) => WideType::Ref,
            Self::Str(_) => WideType::Str,
        }
    }

    /// `true` for the two reference-shaped kinds (`Ref`/`Str`).
    pub fn is_ref_kind(&self) -> bool {
        matches!(self, Self::Ref(_) | Self::Str(_))
    }

    /// The zero/default value of a slot type (JVMS initial locals).
    pub fn zero_of(ty: WideType) -> Self {
        match ty {
            WideType::Int => Self::Int(0),
            WideType::Long => Self::Long(0),
            WideType::Float => Self::Float(0.0),
            WideType::Double => Self::Double(0.0),
            WideType::Ref => Self::Ref(0),
            WideType::Str => Self::Str(String::new()),
        }
    }

    /// Narrow into the category-1 universe. `Long`/`Double` have no
    /// narrow representation and are reported instead of truncated.
    pub fn to_narrow(&self) -> Result<VmValue, VmError> {
        match self {
            Self::Int(v) => Ok(VmValue::Int(*v)),
            Self::Float(v) => Ok(VmValue::Float(*v)),
            Self::Ref(v) => Ok(VmValue::Ref(*v)),
            Self::Str(v) => Ok(VmValue::Str(v.clone())),
            Self::Long(_) | Self::Double(_) => Err(VmError::TypeMismatch(
                "category-2 value has no narrow (VmValue) representation",
            )),
        }
    }
}

// ---------------------------------------------------------------------------
// Hook-local arena: primitive arrays and arena value objects
// ---------------------------------------------------------------------------

/// Element kind of one primitive or reference array.
///
/// The `boolean`/`byte`/`char`/`short` kinds exist because JVMS §6.5
/// `newarray` carries an `atype` byte for each of them and `baload`/`caload`/
/// `saload` widen their elements to `int`; storing through `bastore`/
/// `castore`/`sastore` narrows again exactly as the JVMS specifies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArrayKind {
    /// `newarray` atype 4.
    Boolean,
    /// `newarray` atype 8.
    Byte,
    /// `newarray` atype 5.
    Char,
    /// `newarray` atype 9.
    Short,
    /// `newarray` atype 10.
    Int,
    /// `newarray` atype 6.
    Float,
    /// `newarray` atype 11.
    Long,
    /// `newarray` atype 7.
    Double,
    /// `anewarray` (element handles and string constants).
    Ref,
}

impl ArrayKind {
    /// The JVMS §6.5 `newarray` `atype` table, or `None` for a value the
    /// JVMS does not define (the instruction is then malformed).
    pub fn from_atype(atype: u8) -> Option<Self> {
        Some(match atype {
            4 => Self::Boolean,
            5 => Self::Char,
            6 => Self::Float,
            7 => Self::Double,
            8 => Self::Byte,
            9 => Self::Short,
            10 => Self::Int,
            11 => Self::Long,
            _ => return None,
        })
    }

    /// JVMS array element width in operand-stack slots (the value an
    /// `*aload` pushes and a `*astore` pops).
    pub fn value_width(self) -> usize {
        match self {
            Self::Long | Self::Double => 2,
            _ => 1,
        }
    }

    /// The element a freshly allocated array is filled with (JVMS §2.4).
    pub fn zero(self) -> WideValue {
        match self {
            Self::Boolean | Self::Byte | Self::Char | Self::Short | Self::Int => WideValue::Int(0),
            Self::Float => WideValue::Float(0.0),
            Self::Long => WideValue::Long(0),
            Self::Double => WideValue::Double(0.0),
            Self::Ref => WideValue::Ref(0),
        }
    }

    /// Narrow `value` to this element kind, exactly as the JVMS store
    /// instruction does (`bastore` truncates to `byte`, `castore` to
    /// `char`, `sastore` to `short`, and `bastore` on a `boolean[]` keeps
    /// the low bit). A value of the wrong operand kind is a type error,
    /// never a reinterpretation.
    pub fn coerce(self, value: &WideValue) -> Result<WideValue, VmError> {
        Ok(match (self, value) {
            (Self::Boolean, WideValue::Int(v)) => WideValue::Int(v & 1),
            (Self::Byte, WideValue::Int(v)) => WideValue::Int(i32::from(*v as i8)),
            (Self::Char, WideValue::Int(v)) => WideValue::Int(i32::from(*v as u16)),
            (Self::Short, WideValue::Int(v)) => WideValue::Int(i32::from(*v as i16)),
            (Self::Int, WideValue::Int(v)) => WideValue::Int(*v),
            (Self::Float, WideValue::Float(v)) => WideValue::Float(*v),
            (Self::Long, WideValue::Long(v)) => WideValue::Long(*v),
            (Self::Double, WideValue::Double(v)) => WideValue::Double(*v),
            (Self::Ref, value) if value.is_ref_kind() => value.clone(),
            _ => return Err(VmError::TypeMismatch("array element kind")),
        })
    }

    /// Operator-facing name, used in diagnostics only.
    pub fn name(self) -> &'static str {
        match self {
            Self::Boolean => "boolean[]",
            Self::Byte => "byte[]",
            Self::Char => "char[]",
            Self::Short => "short[]",
            Self::Int => "int[]",
            Self::Float => "float[]",
            Self::Long => "long[]",
            Self::Double => "double[]",
            Self::Ref => "Object[]",
        }
    }
}

/// One live value in a [`HookArena`].
#[derive(Clone, Debug, PartialEq)]
pub enum ArenaPayload {
    /// An allocation: `new <class>` reserves the slot and
    /// `invokespecial <init>` fills in the constructor record. The record
    /// carries the exact `(class, descriptor, arguments)` the bytecode
    /// passed, so nothing downstream has to guess a vanilla field layout.
    Object {
        /// Internal name of the class the bytecode allocated.
        class: String,
        /// The `<init>` descriptor once the constructor ran; `None` while
        /// the slot is still uninitialized.
        descriptor: Option<String>,
        /// Constructor arguments, in declaration order.
        args: Vec<WideValue>,
    },
    /// A primitive or reference array.
    Array {
        /// Element kind.
        kind: ArrayKind,
        /// Element JVM internal name for `anewarray` (`None` for primitive arrays).
        element_class: Option<String>,
        /// Elements, exactly `length` of them after allocation.
        elements: Vec<WideValue>,
    },
    /// A bounded closure created by `LambdaMetafactory` inside this hook.
    Lambda {
        /// Functional interface internal name (e.g. `java/util/function/Supplier`).
        sam_interface: String,
        /// Functional interface SAM method name (e.g. `get`).
        sam_method: String,
        /// Owner of the implementation method (same class or allowlisted host).
        impl_owner: String,
        /// Implementation method name.
        impl_name: String,
        /// Implementation method descriptor.
        impl_descriptor: String,
        /// Whether the implementation handle is `REF_invokeStatic`.
        impl_is_static: bool,
        /// Captured arguments bound at the `invokedynamic` site.
        captures: Vec<WideValue>,
    },
    /// A pure boxed primitive wrapper (`Integer.valueOf`, `Boolean.valueOf`,
    /// etc.) scoped to the hook-local arena.
    Boxed {
        /// Exact wrapper internal name (e.g. `java/lang/Integer`).
        class: &'static str,
        /// The wrapped scalar value.
        value: WideValue,
    },
    /// A bounded hook-local `List` (`ArrayList` / `LinkedList` / `List.of`).
    List {
        class: &'static str,
        items: Vec<WideValue>,
    },
    /// A bounded hook-local `Map` (`HashMap` / `LinkedHashMap` / `Map.of`).
    Map {
        class: &'static str,
        entries: Vec<(WideValue, WideValue)>,
    },
    /// A bounded hook-local `Set` (`HashSet` / `LinkedHashSet` / `Set.of`).
    Set {
        class: &'static str,
        items: Vec<WideValue>,
    },
    /// A bounded hook-local `Iterator` over a `List`, `Set`, or `Map` view.
    Iterator {
        items: Vec<WideValue>,
        index: usize,
        source: Option<u32>,
        last_removed: bool,
    },
    /// A bounded hook-local `java/util/Map$Entry` snapshot.
    MapEntry {
        key: WideValue,
        value: WideValue,
    },
    /// A bounded hook-local `java/lang/StringBuilder` (capped at `MAX_STRING_LEN`).
    StringBuilder {
        buf: String,
    },
    /// A bounded hook-local `java/util/Optional`.
    Optional {
        value: Option<WideValue>,
    },
    /// An arena-initialized `java/lang/Enum` instance.
    EnumInstance {
        class: String,
        name: String,
        ordinal: i32,
    },
    /// A non-reflective, interned class identity token (`ldc <Class>` / `Object.getClass()`).
    /// Supports identity, name, and non-reflective assignability checks only; all
    /// reflective `java/lang/Class` methods remain strictly forbidden.
    ClassToken {
        class: String,
    },
    /// A bounded hook-local `java/util/stream/Stream` (eagerly bounded at `MAX_ARENA_ARRAY_LEN`).
    Stream {
        items: Vec<WideValue>,
        consumed: bool,
    },
    /// A bounded hook-local `java/util/stream/IntStream`.
    IntStream {
        items: Vec<i32>,
        consumed: bool,
    },
    /// A bounded hook-local `java/util/stream/Collector`.
    Collector {
        kind: StreamCollectorKind,
    },
    /// A bounded hook-local `java/util/Comparator` built from `Comparator.*` helpers.
    Comparator {
        kind: ArenaComparatorKind,
    },
    /// A bounded hook-local pure logger sink (SLF4J / Log4j); writes only to the
    /// bounded per-hook log buffer, never to host IO.
    Logger {
        class: &'static str,
        name: String,
    },
    /// A bounded hook-local Mixin `CallbackInfo` / `CallbackInfoReturnable`.
    CallbackInfo {
        class: &'static str,
        id: String,
        cancellable: bool,
        cancelled: bool,
        has_return_value: bool,
        return_value: Option<WideValue>,
    },
    /// A bounded hook-local `com/mojang/serialization/DataResult`.
    DataResult {
        ok: Option<WideValue>,
        err: Option<String>,
    },
    /// A pure declarative `com/mojang/serialization` Codec / MapCodec / Products descriptor AST.
    Codec {
        class: &'static str,
        desc: CodecDescriptor,
    },
    /// A pure immutable JDK / Kotlin / logging singleton constant token.
    ConstToken {
        class: &'static str,
        tag: &'static str,
    },
}

/// Supported pure `java/util/stream/Collectors` collector descriptors.
#[derive(Clone, Debug, PartialEq)]
pub enum StreamCollectorKind {
    ToList,
    ToUnmodifiableList,
    ToSet,
    ToUnmodifiableSet,
    Joining {
        delimiter: String,
        prefix: String,
        suffix: String,
    },
    ToMap {
        key_fn: WideValue,
        val_fn: WideValue,
        merge_fn: Option<WideValue>,
    },
    Counting,
}

/// Supported pure `java/util/Comparator` descriptors.
#[derive(Clone, Debug, PartialEq)]
pub enum ArenaComparatorKind {
    Natural,
    Reverse,
    KeyExtractor { key_fn: WideValue, reversed: bool },
    IntKeyExtractor { key_fn: WideValue, reversed: bool },
}

/// Pure declarative `com/mojang/serialization` Codec descriptor tree built inside `HookArena`.
#[derive(Clone, Debug, PartialEq)]
pub enum CodecDescriptor {
    Primitive(&'static str),
    Field {
        name: String,
        inner: Box<CodecDescriptor>,
        optional: bool,
        default_val: Option<WideValue>,
    },
    ForGetter {
        codec: Box<CodecDescriptor>,
        getter: WideValue,
    },
    ListOf(Box<CodecDescriptor>),
    Xmap {
        inner: Box<CodecDescriptor>,
        to_fn: WideValue,
        from_fn: WideValue,
    },
    Unit(WideValue),
    RecordBuilderInstance,
    RecordGroup(Vec<CodecDescriptor>),
    RecordApplied {
        fields: Vec<CodecDescriptor>,
        ctor: WideValue,
    },
    CodecView(Box<CodecDescriptor>),
}

impl ArenaPayload {
    /// Class name for an object, lambda, boxed wrapper, or collection; `None` for an array.
    pub fn class(&self) -> Option<&str> {
        match self {
            Self::Object { class, .. } => Some(class.as_str()),
            Self::Lambda { sam_interface, .. } => Some(sam_interface.as_str()),
            Self::Boxed { class, .. }
            | Self::List { class, .. }
            | Self::Map { class, .. }
            | Self::Set { class, .. }
            | Self::Logger { class, .. }
            | Self::CallbackInfo { class, .. }
            | Self::Codec { class, .. }
            | Self::ConstToken { class, .. } => Some(*class),
            Self::Iterator { .. } => Some("java/util/Iterator"),
            Self::MapEntry { .. } => Some("java/util/Map$Entry"),
            Self::StringBuilder { .. } => Some("java/lang/StringBuilder"),
            Self::Optional { .. } => Some("java/util/Optional"),
            Self::EnumInstance { class, .. } => Some(class.as_str()),
            Self::ClassToken { .. } => Some("java/lang/Class"),
            Self::Stream { .. } => Some("java/util/stream/Stream"),
            Self::IntStream { .. } => Some("java/util/stream/IntStream"),
            Self::Collector { .. } => Some("java/util/stream/Collector"),
            Self::Comparator { .. } => Some("java/util/Comparator"),
            Self::DataResult { .. } => Some("com/mojang/serialization/DataResult"),
            Self::Array { .. } => None,
        }
    }

    /// Exact JVM internal class/array name used by `checkcast`/`instanceof`.
    pub fn runtime_class(&self) -> Cow<'_, str> {
        match self {
            Self::Object { class, .. } => Cow::Borrowed(class.as_str()),
            Self::Lambda { sam_interface, .. } => Cow::Borrowed(sam_interface.as_str()),
            Self::Boxed { class, .. }
            | Self::List { class, .. }
            | Self::Map { class, .. }
            | Self::Set { class, .. }
            | Self::Logger { class, .. }
            | Self::CallbackInfo { class, .. }
            | Self::Codec { class, .. }
            | Self::ConstToken { class, .. } => Cow::Borrowed(*class),
            Self::Iterator { .. } => Cow::Borrowed("java/util/Iterator"),
            Self::MapEntry { .. } => Cow::Borrowed("java/util/Map$Entry"),
            Self::StringBuilder { .. } => Cow::Borrowed("java/lang/StringBuilder"),
            Self::Optional { .. } => Cow::Borrowed("java/util/Optional"),
            Self::EnumInstance { class, .. } => Cow::Borrowed(class.as_str()),
            Self::ClassToken { .. } => Cow::Borrowed("java/lang/Class"),
            Self::Stream { .. } => Cow::Borrowed("java/util/stream/Stream"),
            Self::IntStream { .. } => Cow::Borrowed("java/util/stream/IntStream"),
            Self::Collector { .. } => Cow::Borrowed("java/util/stream/Collector"),
            Self::Comparator { .. } => Cow::Borrowed("java/util/Comparator"),
            Self::DataResult { .. } => Cow::Borrowed("com/mojang/serialization/DataResult"),
            Self::Array {
                kind,
                element_class,
                ..
            } => match kind {
                ArrayKind::Boolean => Cow::Borrowed("[Z"),
                ArrayKind::Byte => Cow::Borrowed("[B"),
                ArrayKind::Char => Cow::Borrowed("[C"),
                ArrayKind::Short => Cow::Borrowed("[S"),
                ArrayKind::Int => Cow::Borrowed("[I"),
                ArrayKind::Float => Cow::Borrowed("[F"),
                ArrayKind::Long => Cow::Borrowed("[J"),
                ArrayKind::Double => Cow::Borrowed("[D"),
                ArrayKind::Ref => match element_class.as_deref() {
                    Some(elem) if elem.starts_with('[') => Cow::Owned(format!("[{elem}")),
                    Some(elem) => Cow::Owned(format!("[L{elem};")),
                    None => Cow::Borrowed("[Ljava/lang/Object;"),
                },
            },
        }
    }

    /// Declared `<init>` descriptor, `None` before the constructor ran (or
    /// for an array/lambda/boxed primitive/collection).
    pub fn ctor_descriptor(&self) -> Option<&str> {
        match self {
            Self::Object { descriptor, .. } => descriptor.as_deref(),
            _ => None,
        }
    }
}

/// High bit of a [`HookArena`] handle. Host handles never set it (the VM
/// rejects a host handle that does), so an arena value stays distinguishable
/// from a live engine object at every seam.
pub const ARENA_HANDLE_TAG: u32 = 0x8000_0000;

/// Largest number of live arena values in one hook execution.
pub const MAX_ARENA_OBJECTS: usize = 64;

/// Largest element count of one arena array.
pub const MAX_ARENA_ARRAY_LEN: usize = 256;

/// Largest number of hook-local log sink entries retained per hook execution.
pub const MAX_HOOK_LOG_MESSAGES: usize = 16;

/// `true` when `handle` names a hook-local arena value rather than a host
/// handle (`0` is `null` and is neither).
pub fn is_arena_handle(handle: u32) -> bool {
    handle != 0 && handle & ARENA_HANDLE_TAG != 0
}

/// The bounded hook-local arena an execution allocates from.
///
/// Every value is reachable only through a tagged [`ARENA_HANDLE_TAG`]
/// handle: the array/object state lives here, never in the operand stack and
/// never in host state, so an allocation cannot forge an engine object. The
/// arena is bounded by [`MAX_ARENA_OBJECTS`]/[`MAX_ARENA_ARRAY_LEN`] and
/// never reuses a slot, so a stale handle can never alias a fresh value.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HookArena {
    slots: Vec<Option<ArenaPayload>>,
    log_messages: Vec<String>,
}

impl HookArena {
    /// A new, empty arena.
    pub fn new() -> Self {
        Self {
            slots: Vec::new(),
            log_messages: Vec::new(),
        }
    }

    /// Bounded per-hook logger messages captured by SLF4J/Log4j sinks.
    pub fn log_messages(&self) -> &[String] {
        &self.log_messages
    }

    fn record_log(&mut self, msg: String) {
        if self.log_messages.len() < MAX_HOOK_LOG_MESSAGES {
            let truncated = if msg.len() > MAX_STRING_LEN {
                let mut end = MAX_STRING_LEN;
                while end > 0 && !msg.is_char_boundary(end) {
                    end -= 1;
                }
                msg[..end].to_string()
            } else {
                msg
            };
            self.log_messages.push(truncated);
        }
    }

    /// Intern one non-reflective `ClassToken` so `Foo.class == Foo.class` and
    /// `a.getClass() == b.getClass()` preserve Java identity semantics.
    fn intern_class_token(&mut self, class: &str) -> Result<u32, VmError> {
        for (idx, slot) in self.slots.iter().enumerate() {
            if let Some(ArenaPayload::ClassToken { class: existing }) = slot {
                if existing == class {
                    return Ok(ARENA_HANDLE_TAG | (idx as u32 + 1));
                }
            }
        }
        self.alloc(ArenaPayload::ClassToken {
            class: class.to_string(),
        })
    }

    fn alloc_stream(&mut self, items: Vec<WideValue>) -> Result<u32, VmError> {
        if items.len() > MAX_ARENA_ARRAY_LEN {
            return Err(VmError::ArenaExhausted("arena stream element cap"));
        }
        self.alloc(ArenaPayload::Stream {
            items,
            consumed: false,
        })
    }

    fn alloc_int_stream(&mut self, items: Vec<i32>) -> Result<u32, VmError> {
        if items.len() > MAX_ARENA_ARRAY_LEN {
            return Err(VmError::ArenaExhausted("arena int-stream element cap"));
        }
        self.alloc(ArenaPayload::IntStream {
            items,
            consumed: false,
        })
    }

    fn alloc_collector(&mut self, kind: StreamCollectorKind) -> Result<u32, VmError> {
        self.alloc(ArenaPayload::Collector { kind })
    }

    fn alloc_comparator(&mut self, kind: ArenaComparatorKind) -> Result<u32, VmError> {
        self.alloc(ArenaPayload::Comparator { kind })
    }

    fn alloc_logger(&mut self, class: &'static str, name: String) -> Result<u32, VmError> {
        self.alloc(ArenaPayload::Logger { class, name })
    }

    fn alloc_data_result(
        &mut self,
        ok: Option<WideValue>,
        err: Option<String>,
    ) -> Result<u32, VmError> {
        self.alloc(ArenaPayload::DataResult { ok, err })
    }

    fn alloc_codec(&mut self, class: &'static str, desc: CodecDescriptor) -> Result<u32, VmError> {
        self.alloc(ArenaPayload::Codec { class, desc })
    }

    fn alloc_const_token(&mut self, class: &'static str, tag: &'static str) -> Result<u32, VmError> {
        for (idx, slot) in self.slots.iter().enumerate() {
            if let Some(ArenaPayload::ConstToken { class: c, tag: t }) = slot {
                if *c == class && *t == tag {
                    return Ok(ARENA_HANDLE_TAG | (idx as u32 + 1));
                }
            }
        }
        self.alloc(ArenaPayload::ConstToken { class, tag })
    }

    /// Reserve one slot for `payload`, returning its tagged handle.
    fn alloc(&mut self, payload: ArenaPayload) -> Result<u32, VmError> {
        if self.live() >= MAX_ARENA_OBJECTS {
            return Err(VmError::ArenaExhausted("arena object cap"));
        }
        self.slots.push(Some(payload));
        // `slots.len() >= 1`, and the index is < MAX_ARENA_OBJECTS, so the
        // tagged handle never overflows.
        Ok(ARENA_HANDLE_TAG | self.slots.len() as u32)
    }

    /// Allocate a not-yet-constructed object slot for `class`.
    fn alloc_object(&mut self, class: &str) -> Result<u32, VmError> {
        self.alloc(ArenaPayload::Object {
            class: class.to_string(),
            descriptor: None,
            args: Vec::new(),
        })
    }

    /// Allocate a new array of `kind` with `count` zeroed elements.
    fn alloc_array(
        &mut self,
        kind: ArrayKind,
        element_class: Option<String>,
        count: usize,
    ) -> Result<u32, VmError> {
        if count > MAX_ARENA_ARRAY_LEN {
            return Err(VmError::ArenaExhausted("arena array element cap"));
        }
        let elements = vec![kind.zero(); count];
        self.alloc(ArenaPayload::Array {
            kind,
            element_class,
            elements,
        })
    }

    /// Allocate one bounded lambda closure handle in the arena.
    #[allow(clippy::too_many_arguments)]
    fn alloc_lambda(
        &mut self,
        sam_interface: String,
        sam_method: String,
        impl_owner: String,
        impl_name: String,
        impl_descriptor: String,
        impl_is_static: bool,
        captures: Vec<WideValue>,
    ) -> Result<u32, VmError> {
        self.alloc(ArenaPayload::Lambda {
            sam_interface,
            sam_method,
            impl_owner,
            impl_name,
            impl_descriptor,
            impl_is_static,
            captures,
        })
    }

    /// Allocate one pure boxed primitive wrapper in the arena.
    fn alloc_boxed(&mut self, class: &'static str, value: WideValue) -> Result<u32, VmError> {
        self.alloc(ArenaPayload::Boxed { class, value })
    }

    fn alloc_list(&mut self, class: &'static str, items: Vec<WideValue>) -> Result<u32, VmError> {
        if items.len() > MAX_ARENA_ARRAY_LEN {
            return Err(VmError::ArenaExhausted("arena list element cap"));
        }
        self.alloc(ArenaPayload::List { class, items })
    }

    fn alloc_map(
        &mut self,
        class: &'static str,
        entries: Vec<(WideValue, WideValue)>,
    ) -> Result<u32, VmError> {
        if entries.len() > MAX_ARENA_ARRAY_LEN {
            return Err(VmError::ArenaExhausted("arena map entry cap"));
        }
        self.alloc(ArenaPayload::Map { class, entries })
    }

    fn alloc_set(&mut self, class: &'static str, items: Vec<WideValue>) -> Result<u32, VmError> {
        if items.len() > MAX_ARENA_ARRAY_LEN {
            return Err(VmError::ArenaExhausted("arena set element cap"));
        }
        self.alloc(ArenaPayload::Set { class, items })
    }

    fn alloc_iterator(
        &mut self,
        items: Vec<WideValue>,
        source: Option<u32>,
    ) -> Result<u32, VmError> {
        self.alloc(ArenaPayload::Iterator {
            items,
            index: 0,
            source,
            last_removed: true,
        })
    }

    fn alloc_map_entry(&mut self, key: WideValue, value: WideValue) -> Result<u32, VmError> {
        self.alloc(ArenaPayload::MapEntry { key, value })
    }

    fn alloc_optional(&mut self, value: Option<WideValue>) -> Result<u32, VmError> {
        self.alloc(ArenaPayload::Optional { value })
    }

    /// Resolve one handle allocated by this arena.
    pub fn get(&self, handle: u32) -> Option<&ArenaPayload> {
        if !is_arena_handle(handle) {
            return None;
        }
        let index = (handle & !ARENA_HANDLE_TAG) as usize;
        self.slots.get(index.checked_sub(1)?)?.as_ref()
    }

    /// Resolve one handle mutably.
    pub fn get_mut(&mut self, handle: u32) -> Option<&mut ArenaPayload> {
        if !is_arena_handle(handle) {
            return None;
        }
        let index = (handle & !ARENA_HANDLE_TAG) as usize;
        self.slots.get_mut(index.checked_sub(1)?)?.as_mut()
    }

    /// Number of live values.
    pub fn live(&self) -> usize {
        self.slots.iter().filter(|slot| slot.is_some()).count()
    }

    /// `true` when nothing was allocated.
    pub fn is_empty(&self) -> bool {
        self.live() == 0
    }

    /// Every live `(handle, payload)` pair, in allocation order.
    pub fn entries(&self) -> impl Iterator<Item = (u32, &ArenaPayload)> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| {
                slot.as_ref()
                    .map(|payload| (ARENA_HANDLE_TAG | (index as u32 + 1), payload))
            })
    }
}

// ---------------------------------------------------------------------------
// Host calls
// ---------------------------------------------------------------------------

/// The complete host-call allowlist. Every `invoke*` instruction in a
/// verified method resolves to exactly one of these; anything else is a
/// verification failure. Static kinds take only their declared
/// parameters; the instance kinds take their receiver as `args[0]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HostCallKind {
    /// `player.getHealth()F` → `Float`.
    PlayerGetHealth,
    /// `player.setHealth(F)V`.
    PlayerSetHealth,
    /// `player.sendMessage(Ljava/lang/String;)V`.
    PlayerSendMessage,
    /// `player.giveItem(Ljava/lang/String;I)V` — item id + count.
    PlayerGiveItem,
    /// `level.getBlockId(III)Ljava/lang/String;` → block id `Str`.
    LevelGetBlock,
    /// `level.setBlock(IIILjava/lang/String;)V` — x, y, z, block id.
    LevelSetBlock,
    /// `event.getDamage()F` → `Float`.
    EventGetDamage,
    /// `event.setDamage(F)V`.
    EventSetDamage,
    /// `event.cancel()V`.
    EventCancel,
    /// `event.getPlayer()L.../Player;` → `Ref` (NeoForge 1.21.1
    /// player-causal events: `BreakEvent`, `RightClickBlock`, ...).
    EventGetPlayer,
    /// `event.getEntity()L.../Entity;` → `Ref` (`EntityJoinLevelEvent`,
    /// `LivingDeathEvent`, `LivingDamageEvent$Pre`, ...).
    EventGetEntity,
    /// `event.getLevel()L.../Level(Accessor)?;` → `Ref`.
    EventGetLevel,
    /// `event.getPos()Lnet/minecraft/core/BlockPos;` → `Ref`.
    EventGetPos,
    /// `event.getState()L.../BlockState;` → `Ref`.
    EventGetBlockState,
    /// `event.getServer()Lnet/minecraft/server/MinecraftServer;` → `Ref`
    /// (`ServerTickEvent$Pre`/`$Post`).
    EventGetServer,
    /// `event.getDispatcher()Lcom/mojang/brigadier/CommandDispatcher;` →
    /// `Ref` (`RegisterCommandsEvent`).
    EventGetDispatcher,
    /// `event.isCanceled()Z` → `Int` (NeoForge `ICancellableEvent`).
    EventIsCanceled,
    /// `event.setCanceled(Z)V` (NeoForge `ICancellableEvent`).
    EventSetCanceled,
    /// `Math.max(FF)F` / `Mth.max(FF)F` → `Float`.
    MathMaxFloat,
    /// `Math.min(FF)F` / `Mth.min(FF)F` → `Float`.
    MathMinFloat,
    /// `Mth.clamp(FFF)F` → `Float`.
    MathClampFloat,
}

/// Signature of one [`HostCallKind`] in [`VmType`] terms.
pub struct HostSig {
    /// `Some(VmType::Ref)` for instance (virtual/interface) calls.
    pub receiver: Option<VmType>,
    /// Declared parameters, left-to-right push order.
    pub params: &'static [VmType],
    /// `Some` when the call pushes a result.
    pub result: Option<VmType>,
}

use VmType::{Float as FT, Int as IT, Ref as RT, Str as ST};

impl HostCallKind {
    /// The VM-level signature used for both stack-effect verification
    /// and run-time type checking of arguments and results.
    pub fn signature(self) -> HostSig {
        match self {
            Self::PlayerGetHealth => HostSig {
                receiver: Some(RT),
                params: &[],
                result: Some(FT),
            },
            Self::PlayerSetHealth => HostSig {
                receiver: Some(RT),
                params: &[FT],
                result: None,
            },
            Self::PlayerSendMessage => HostSig {
                receiver: Some(RT),
                params: &[ST],
                result: None,
            },
            Self::PlayerGiveItem => HostSig {
                receiver: Some(RT),
                params: &[ST, IT],
                result: None,
            },
            Self::LevelGetBlock => HostSig {
                receiver: Some(RT),
                params: &[IT, IT, IT],
                result: Some(ST),
            },
            Self::LevelSetBlock => HostSig {
                receiver: Some(RT),
                params: &[IT, IT, IT, ST],
                result: None,
            },
            Self::EventGetDamage => HostSig {
                receiver: Some(RT),
                params: &[],
                result: Some(FT),
            },
            Self::EventSetDamage => HostSig {
                receiver: Some(RT),
                params: &[FT],
                result: None,
            },
            Self::EventCancel => HostSig {
                receiver: Some(RT),
                params: &[],
                result: None,
            },
            Self::EventGetPlayer
            | Self::EventGetEntity
            | Self::EventGetLevel
            | Self::EventGetPos
            | Self::EventGetBlockState
            | Self::EventGetServer
            | Self::EventGetDispatcher => HostSig {
                receiver: Some(RT),
                params: &[],
                result: Some(RT),
            },
            Self::EventIsCanceled => HostSig {
                receiver: Some(RT),
                params: &[],
                result: Some(IT),
            },
            Self::EventSetCanceled => HostSig {
                receiver: Some(RT),
                params: &[IT],
                result: None,
            },
            Self::MathMaxFloat | Self::MathMinFloat => HostSig {
                receiver: None,
                params: &[FT, FT],
                result: Some(FT),
            },
            Self::MathClampFloat => HostSig {
                receiver: None,
                params: &[FT, FT, FT],
                result: Some(FT),
            },
        }
    }
}

/// Class families that are forbidden outright, checked before the
/// allowlist so the error names the attack rather than "not found".
/// Match is exact-name or `prefix/` — `java/lang/Runtime` covers
/// `java/lang/Runtime` itself but not `java/lang/RuntimePermission`
/// (denied anyway by the allowlist catch-all).
const FORBIDDEN_CLASS_PREFIXES: &[&str] = &[
    "java/lang/reflect/",
    "java/lang/invoke/",
    "java/lang/classfile/",
    "java/lang/foreign/",
    "java/lang/Class",
    "java/lang/ClassLoader",
    "java/lang/ClassValue",
    "java/lang/Module",
    "java/lang/Runtime",
    "java/lang/Process",
    "java/lang/ProcessBuilder",
    "java/lang/ProcessHandle",
    "java/lang/System",
    "java/lang/Thread",
    "java/lang/ThreadGroup",
    "java/lang/ThreadLocal",
    "java/lang/InheritableThreadLocal",
    "java/lang/SecurityManager",
    "java/lang/Compiler",
    "java/lang/Package",
    "java/io/",
    "java/nio/",
    "java/net/",
    "java/sql/",
    "java/security/",
    "javax/",
    "sun/",
    "com/sun/",
    "jdk/",
    "org/w3c/",
    "org/xml/",
];

fn is_forbidden_class(internal: &str) -> bool {
    FORBIDDEN_CLASS_PREFIXES.iter().any(|p| {
        if p.ends_with('/') {
            internal.starts_with(p)
        } else {
            internal == *p
                || internal
                    .strip_prefix(p)
                    .is_some_and(|rest| rest.starts_with('$'))
        }
    })
}

/// `true` when `internal` names a class family the subset VM forbids
/// outright (reflection, process/OS/IO/network, `sun.misc.Unsafe`, JNDI,
/// class-file/foreign APIs, ...). Exposed so static extractors apply the
/// exact same boundary instead of re-deriving it.
pub fn is_forbidden_host_class(internal: &str) -> bool {
    is_forbidden_class(internal)
}

// ---------------------------------------------------------------------------
// Extracted shim surfaces — the event & cancellability data path
// ---------------------------------------------------------------------------
//
// Owner of the *fact*: `compat/neoforge-events/shim-surface.json` and
// `compat/fabric-probe/shim-surface.json`, both produced by the loader probes
// and both already consumed by `tools/mod_tier_classifier.py`,
// `tools/shimcheck.py` and `compat/*/fabric_shimcheck.py`.
// Owner of the *use*: this module's event accessor / cancellability
// resolution.
//
// Before this data path the same facts were eight hand-written `const` arrays
// here (~40 class names), and the cancellability array had drifted: it
// declared `ServerTickEvent$Pre/$Post`, `RegisterCommandsEvent` and both
// `LivingDamageEvent` subclasses as `ICancellableEvent` implementors, so
// `event.setCanceled(true)` on a tick event verified and was then silently
// dropped at run time. The surface carries the truth per class (a class is
// cancellable exactly when javap shows `setCanceled(Z)V` + `isCanceled()Z`),
// so the loader is now the only source.
//
// The embedded copies are the compile-time `include_str!` bytes, used only
// when the checked-in files cannot be read (an isolated test checkout), and
// that fallback is logged — never silent.

/// The NeoForge 1.21.1 shim surface, compiled in so a binary built from this
/// tree always carries the exact checked-in facts.
pub const EMBEDDED_NEOFORGE_SHIM_SURFACE: &str =
    include_str!("../../compat/neoforge-events/shim-surface.json");

/// The Fabric shim surface, compiled in for the same reason.
pub const EMBEDDED_FABRIC_SHIM_SURFACE: &str =
    include_str!("../../compat/fabric-probe/shim-surface.json");

/// Backing level of a class entry in `shim-surface.json` (or a local generated
/// overlay). Only backed entries grant executable/constructible permissions;
/// `SignatureOnlyUnbacked` supplies static inheritance metadata for
/// `checkcast`/`instanceof` while staying strictly fail-closed for calls and
/// allocations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShimBacking {
    /// Hand-wired core boundary backed directly by Megu's Rust engine.
    #[default]
    BackedCore,
    /// Auto-generated pure value/enum/record/DTO class with deterministic behavior.
    GeneratedPure,
    /// Auto-generated thin delegating facade wired onto a `BackedCore` seam.
    GeneratedDelegating,
    /// Extracted vanilla/NeoForge signature & hierarchy only — unbacked at runtime.
    SignatureOnlyUnbacked,
}

impl ShimBacking {
    /// `true` when this entry carries executable/constructible runtime backing.
    pub fn is_backed(self) -> bool {
        !matches!(self, Self::SignatureOnlyUnbacked)
    }

    fn precedence(self) -> u8 {
        match self {
            Self::SignatureOnlyUnbacked => 0,
            Self::GeneratedPure => 1,
            Self::GeneratedDelegating => 2,
            Self::BackedCore => 3,
        }
    }

    fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "backed_core" => Ok(Self::BackedCore),
            "generated_pure" => Ok(Self::GeneratedPure),
            "generated_delegating" => Ok(Self::GeneratedDelegating),
            "signature_only_unbacked" => Ok(Self::SignatureOnlyUnbacked),
            other => Err(format!("unknown backing level {other:?}")),
        }
    }
}

/// One class row of a loaded shim surface.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShimClassSurface {
    /// `name(descriptor)` entries, exactly as the probe recorded them.
    pub methods: Vec<String>,
    /// `name:descriptor` field entries.
    pub fields: Vec<String>,
    /// Direct JVM internal superclass name (when known from surface metadata).
    pub super_class: Option<String>,
    /// Directly implemented JVM internal interface names.
    pub interfaces: Vec<String>,
    /// Runtime backing level (`BackedCore` by default for checked-in surfaces).
    pub backing: ShimBacking,
}

impl ShimClassSurface {
    /// `true` when the surface declares `name` with `descriptor`.
    pub fn declares_method(&self, name: &str, descriptor: &str) -> bool {
        self.backing.is_backed()
            && self
                .methods
                .iter()
                .any(|entry| entry == &format!("{name}{descriptor}"))
    }

    /// Every `<init>` descriptor the surface declares for this class.
    pub fn ctor_descriptors(&self) -> impl Iterator<Item = &str> {
        let backed = self.backing.is_backed();
        self.methods
            .iter()
            .filter(move |_| backed)
            .filter_map(|entry| entry.strip_prefix("<init>"))
    }
}

/// The merged `compat/*/shim-surface.json` class tables.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShimSurface {
    classes: BTreeMap<String, ShimClassSurface>,
}

impl ShimSurface {
    /// The class row for `class`, if the surface declares it.
    pub fn class(&self, class: &str) -> Option<&ShimClassSurface> {
        self.classes.get(class)
    }

    /// Every declared class name.
    pub fn class_names(&self) -> impl Iterator<Item = &str> {
        self.classes.keys().map(String::as_str)
    }

    /// Number of declared classes.
    pub fn len(&self) -> usize {
        self.classes.len()
    }

    /// `true` when no class was loaded at all.
    pub fn is_empty(&self) -> bool {
        self.classes.is_empty()
    }

    /// `true` when `actual` is assignable to `target` per JVMS §6.5
    /// (`checkcast` / `instanceof`), resolved strictly from loaded surface
    /// inheritance metadata (`super` / `interfaces`) rather than hardcoded
    /// vanilla class tables.
    pub fn is_assignable(&self, actual: &str, target: &str) -> bool {
        self.is_assignable_with_extra(actual, target, None)
    }

    /// Same as [`Self::is_assignable`], additionally incorporating the currently
    /// executing mod class's own `(class_name, super_class)` edge.
    pub fn is_assignable_with_extra(
        &self,
        actual: &str,
        target: &str,
        extra_edge: Option<(&str, Option<&str>)>,
    ) -> bool {
        self.is_assignable_depth(actual, target, extra_edge, 0)
    }

    fn is_assignable_depth(
        &self,
        actual: &str,
        target: &str,
        extra_edge: Option<(&str, Option<&str>)>,
        depth: usize,
    ) -> bool {
        if depth > 16 {
            return false;
        }
        if actual == target || target == "java/lang/Object" {
            return true;
        }
        if actual.starts_with('[') {
            if matches!(target, "java/lang/Cloneable" | "java/io/Serializable") {
                return true;
            }
            if !target.starts_with('[') {
                return false;
            }
            let actual_elem = &actual[1..];
            let target_elem = &target[1..];
            if actual_elem.starts_with('[') && target_elem.starts_with('[') {
                return self.is_assignable_depth(actual_elem, target_elem, extra_edge, depth + 1);
            }
            if let (Some(a_cls), Some(t_cls)) = (
                actual_elem
                    .strip_prefix('L')
                    .and_then(|s| s.strip_suffix(';')),
                target_elem
                    .strip_prefix('L')
                    .and_then(|s| s.strip_suffix(';')),
            ) {
                return self.is_assignable_depth(a_cls, t_cls, extra_edge, depth + 1);
            }
            return actual_elem == target_elem;
        }
        if target.starts_with('[') {
            return false;
        }
        // Standard JDK root hierarchy for JVM string literals (`WideValue::Str`)
        // and pure boxed wrappers (`ArenaPayload::Boxed`).
        if actual == "java/lang/String"
            && matches!(
                target,
                "java/io/Serializable"
                    | "java/lang/Comparable"
                    | "java/lang/CharSequence"
                    | "java/lang/constant/Constable"
                    | "java/lang/constant/ConstantDesc"
            )
        {
            return true;
        }
        if matches!(
            actual,
            "java/lang/Byte"
                | "java/lang/Short"
                | "java/lang/Integer"
                | "java/lang/Long"
                | "java/lang/Float"
                | "java/lang/Double"
        ) && matches!(
            target,
            "java/lang/Number" | "java/lang/Comparable" | "java/io/Serializable"
        ) {
            return true;
        }
        if matches!(actual, "java/lang/Boolean" | "java/lang/Character")
            && matches!(target, "java/lang/Comparable" | "java/io/Serializable")
        {
            return true;
        }
        if let Some(sup_chain) = standard_jdk_supertypes(actual) {
            if sup_chain.contains(&target) {
                return true;
            }
        }
        let mut visited: BTreeSet<&str> = BTreeSet::new();
        let mut queue: VecDeque<&str> = VecDeque::new();
        visited.insert(actual);
        queue.push_back(actual);
        while let Some(current) = queue.pop_front() {
            if visited.len() > 64 {
                break;
            }
            if let Some((extra_cls, Some(extra_sup))) = extra_edge {
                if current == extra_cls {
                    if extra_sup == target {
                        return true;
                    }
                    if visited.insert(extra_sup) {
                        queue.push_back(extra_sup);
                    }
                }
            }
            if let Some(row) = self.classes.get(current) {
                if let Some(sup) = row.super_class.as_deref() {
                    if sup == target {
                        return true;
                    }
                    if visited.insert(sup) {
                        queue.push_back(sup);
                    }
                }
                for iface in &row.interfaces {
                    let iface = iface.as_str();
                    if iface == target {
                        return true;
                    }
                    if visited.insert(iface) {
                        queue.push_back(iface);
                    }
                }
            }
        }
        false
    }

    /// `true` when the surface proves `class` implements
    /// `net/neoforged/bus/api/ICancellableEvent`, i.e. javap shows both
    /// `setCanceled(Z)V` and `isCanceled()Z` on it. Every other class —
    /// including the tick, command-registration and living-damage events —
    /// is *not* cancellable, so `setCanceled` on it is rejected at verify
    /// time instead of being accepted and dropped at run time.
    pub fn is_cancellable_event(&self, class: &str) -> bool {
        match self.class(class) {
            Some(row) => {
                row.backing.is_backed()
                    && row.declares_method("setCanceled", "(Z)V")
                    && row.declares_method("isCanceled", "()Z")
            }
            None => false,
        }
    }

    /// `true` when the surface declares an `<init>` for `class` that can
    /// back a hook-local arena value object. `descriptor` narrows the check
    /// to one constructor; `None` accepts any declared `<init>`.
    pub fn arena_constructible(&self, class: &str, descriptor: Option<&str>) -> bool {
        let Some(row) = self.class(class) else {
            return false;
        };
        if !row.backing.is_backed() {
            return false;
        }
        match descriptor {
            Some(descriptor) => row.methods.iter().any(|entry| entry == &format!("<init>{descriptor}")),
            None => row.ctor_descriptors().next().is_some(),
        }
    }

    /// Accessor grants this surface proves: every `(class, name, descriptor)`
    /// whose declaration maps onto a [`HostCallKind`] event accessor, scoped
    /// to the classes the loaders place in their event packages.
    pub fn event_accessor_grants(&self) -> Vec<(String, String, String, HostCallKind)> {
        let mut grants = Vec::new();
        for (class, row) in &self.classes {
            if !row.backing.is_backed() || !is_loader_event_class(class) {
                continue;
            }
            for entry in &row.methods {
                let Some((name, descriptor)) = split_method_entry(entry) else {
                    continue;
                };
                if let Some(kind) = event_accessor_kind(name, descriptor) {
                    grants.push((class.clone(), name.to_string(), descriptor.to_string(), kind));
                }
            }
        }
        grants
    }
}

/// Where the loaded [`ShimSurface`] came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShimSurfaceProvenance {
    /// Read from the checked-in files at run time, so editing the JSON changes
    /// the VM's behaviour without a rebuild.
    Files {
        /// The exact paths that were read.
        paths: Vec<String>,
    },
    /// The checked-in files were unreadable; the compile-time embedded copies
    /// are in use. Logged when it happens.
    EmbeddedFallback {
        /// One message per path that could not be read.
        errors: Vec<String>,
    },
}

impl ShimSurfaceProvenance {
    /// `true` when the surface is the embedded one (degraded, logged).
    pub fn is_embedded_fallback(&self) -> bool {
        matches!(self, Self::EmbeddedFallback { .. })
    }
}

/// A class counts as a loader event when the surface places it in either
/// loader's event package. That is the loaders' own structural convention
/// (`net/neoforged/neoforge/event/**`, `net/fabricmc/fabric/api/event/**`),
/// so no per-class membership list is needed — and it is what keeps
/// `BlockEntity.getLevel()` or `DamageContainer.getNewDamage()` from being
/// blessed as *event* accessors.
pub fn is_loader_event_class(class: &str) -> bool {
    class.contains("/event/")
}

/// Accessor kinds the VM can lower, keyed by the exact
/// `(method name, descriptor)` a loader event declares.
///
/// This is the *algorithmic* half of the mapping (the JVM name/descriptor a
/// host accessor is spelled with); which classes carry each accessor is the
/// surface's data, never a table here.
fn event_accessor_kind(name: &str, descriptor: &str) -> Option<HostCallKind> {
    Some(match (name, descriptor) {
        ("getPlayer", "()Lnet/minecraft/world/entity/player/Player;")
        | ("getPlayer", "()Lnet/minecraft/server/level/ServerPlayer;")
        // `PlayerEvent.getEntity()` returns the player: the player-causal
        // events (`PlayerLoggedInEvent`, `PlayerLoggedOutEvent`, ...) declare
        // exactly this descriptor, so it is the same host fact as `getPlayer`.
        | ("getEntity", "()Lnet/minecraft/world/entity/player/Player;") => {
            HostCallKind::EventGetPlayer
        }
        ("getEntity", "()Lnet/minecraft/world/entity/Entity;")
        | ("getEntity", "()Lnet/minecraft/world/entity/LivingEntity;")
        | ("getLivingEntity", "()Lnet/minecraft/world/entity/LivingEntity;") => {
            HostCallKind::EventGetEntity
        }
        ("getLevel", "()Lnet/minecraft/world/level/Level;")
        | ("getLevel", "()Lnet/minecraft/world/level/LevelAccessor;")
        | ("getLevel", "()Lnet/minecraft/server/level/ServerLevel;")
        | ("getWorld", "()Lnet/minecraft/world/level/Level;") => HostCallKind::EventGetLevel,
        ("getPos", "()Lnet/minecraft/core/BlockPos;")
        | ("getBlockPos", "()Lnet/minecraft/core/BlockPos;") => HostCallKind::EventGetPos,
        ("getState", "()Lnet/minecraft/world/level/block/state/BlockState;")
        | ("getBlockState", "()Lnet/minecraft/world/level/block/state/BlockState;") => {
            HostCallKind::EventGetBlockState
        }
        ("getServer", "()Lnet/minecraft/server/MinecraftServer;") => HostCallKind::EventGetServer,
        ("getDispatcher", "()Lcom/mojang/brigadier/CommandDispatcher;") => {
            HostCallKind::EventGetDispatcher
        }
        ("isCanceled", "()Z") | ("isCancelled", "()Z") => HostCallKind::EventIsCanceled,
        ("setCanceled", "(Z)V") | ("setCancelled", "(Z)V") => HostCallKind::EventSetCanceled,
        ("getDamage", "()F") | ("getOriginalDamage", "()F") | ("getNewDamage", "()F") => {
            HostCallKind::EventGetDamage
        }
        ("setDamage", "(F)V") | ("setNewDamage", "(F)V") => HostCallKind::EventSetDamage,
        _ => return None,
    })
}

/// Split one surface method entry (`getPos()Lnet/minecraft/core/BlockPos;`)
/// into its name and descriptor.
fn split_method_entry(entry: &str) -> Option<(&str, &str)> {
    let open = entry.find('(')?;
    Some((&entry[..open], &entry[open..]))
}

/// Accessor rows for loader events the checked-in surfaces do **not** carry.
///
/// Debt, named: the NeoForge probe class set
/// (`compat/neoforge-events/java/**` + `dependencies.json`) does not include
/// `PlayerInteractEvent*`, `EntityMultiPlaceEvent`, `LivingDeathEvent`,
/// `EntityJoinLevelEvent`, `LivingDamageEvent$Post`, and it does not model
/// `net/minecraft/server/MinecraftServer` (so `ServerTickEvent.getServer()`
/// has no row). Extending the probe is the fix; until then these rows are the
/// declared, counted exception rather than a silent second table. Every row
/// below is `javap`-verified against `neoforge-21.1.172-universal.jar`; a row
/// whose method the class does not declare would show up as a
/// `SignatureMismatch` in `tests/` (the `shim_surface_gap_rows_are_declared`
/// test pins the count so an addition is a review event).
const SURFACE_GAP_EVENT_ROWS: &[(&str, &str, &str, HostCallKind)] = &[
    // ServerTickEvent declares getServer()Lnet/minecraft/server/MinecraftServer;
    // the surface has no MinecraftServer row.
    (
        "net/neoforged/neoforge/event/tick/ServerTickEvent$Pre",
        "getServer",
        "()Lnet/minecraft/server/MinecraftServer;",
        HostCallKind::EventGetServer,
    ),
    (
        "net/neoforged/neoforge/event/tick/ServerTickEvent$Post",
        "getServer",
        "()Lnet/minecraft/server/MinecraftServer;",
        HostCallKind::EventGetServer,
    ),
    // PlayerInteractEvent inherits pos/level/player accessors and implements
    // ICancellableEvent.
    (
        "net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickBlock",
        "getPlayer",
        "()Lnet/minecraft/world/entity/player/Player;",
        HostCallKind::EventGetPlayer,
    ),
    (
        "net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickBlock",
        "getPos",
        "()Lnet/minecraft/core/BlockPos;",
        HostCallKind::EventGetPos,
    ),
    (
        "net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickBlock",
        "getLevel",
        "()Lnet/minecraft/world/level/Level;",
        HostCallKind::EventGetLevel,
    ),
    (
        "net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickBlock",
        "setCanceled",
        "(Z)V",
        HostCallKind::EventSetCanceled,
    ),
    (
        "net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickBlock",
        "isCanceled",
        "()Z",
        HostCallKind::EventIsCanceled,
    ),
    (
        "net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickItem",
        "getPlayer",
        "()Lnet/minecraft/world/entity/player/Player;",
        HostCallKind::EventGetPlayer,
    ),
    (
        "net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickItem",
        "getLevel",
        "()Lnet/minecraft/world/level/Level;",
        HostCallKind::EventGetLevel,
    ),
    (
        "net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickItem",
        "setCanceled",
        "(Z)V",
        HostCallKind::EventSetCanceled,
    ),
    (
        "net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickItem",
        "isCanceled",
        "()Z",
        HostCallKind::EventIsCanceled,
    ),
    // BlockEvent.EntityMultiPlaceEvent inherits BreakEvent-shaped accessors
    // and stays cancellable through EntityPlaceEvent.
    (
        "net/neoforged/neoforge/event/level/BlockEvent$EntityMultiPlaceEvent",
        "getEntity",
        "()Lnet/minecraft/world/entity/Entity;",
        HostCallKind::EventGetEntity,
    ),
    (
        "net/neoforged/neoforge/event/level/BlockEvent$EntityMultiPlaceEvent",
        "getPos",
        "()Lnet/minecraft/core/BlockPos;",
        HostCallKind::EventGetPos,
    ),
    (
        "net/neoforged/neoforge/event/level/BlockEvent$EntityMultiPlaceEvent",
        "getState",
        "()Lnet/minecraft/world/level/block/state/BlockState;",
        HostCallKind::EventGetBlockState,
    ),
    (
        "net/neoforged/neoforge/event/level/BlockEvent$EntityMultiPlaceEvent",
        "getLevel",
        "()Lnet/minecraft/world/level/LevelAccessor;",
        HostCallKind::EventGetLevel,
    ),
    (
        "net/neoforged/neoforge/event/level/BlockEvent$EntityMultiPlaceEvent",
        "setCanceled",
        "(Z)V",
        HostCallKind::EventSetCanceled,
    ),
    (
        "net/neoforged/neoforge/event/level/BlockEvent$EntityMultiPlaceEvent",
        "isCanceled",
        "()Z",
        HostCallKind::EventIsCanceled,
    ),
    // LivingDeathEvent: `getEntity()` only; not cancellable in 1.21.1.
    (
        "net/neoforged/neoforge/event/entity/living/LivingDeathEvent",
        "getEntity",
        "()Lnet/minecraft/world/entity/LivingEntity;",
        HostCallKind::EventGetEntity,
    ),
    // EntityJoinLevelEvent: entity + level, and it does implement
    // ICancellableEvent.
    (
        "net/neoforged/neoforge/event/entity/EntityJoinLevelEvent",
        "getEntity",
        "()Lnet/minecraft/world/entity/Entity;",
        HostCallKind::EventGetEntity,
    ),
    (
        "net/neoforged/neoforge/event/entity/EntityJoinLevelEvent",
        "getLevel",
        "()Lnet/minecraft/world/level/Level;",
        HostCallKind::EventGetLevel,
    ),
    (
        "net/neoforged/neoforge/event/entity/EntityJoinLevelEvent",
        "setCanceled",
        "(Z)V",
        HostCallKind::EventSetCanceled,
    ),
    (
        "net/neoforged/neoforge/event/entity/EntityJoinLevelEvent",
        "isCanceled",
        "()Z",
        HostCallKind::EventIsCanceled,
    ),
    // LivingDamageEvent$Post carries the damage accessors; not cancellable.
    (
        "net/neoforged/neoforge/event/entity/living/LivingDamageEvent$Post",
        "getEntity",
        "()Lnet/minecraft/world/entity/LivingEntity;",
        HostCallKind::EventGetEntity,
    ),
    (
        "net/neoforged/neoforge/event/entity/living/LivingDamageEvent$Post",
        "getNewDamage",
        "()F",
        HostCallKind::EventGetDamage,
    ),
];

/// Locations the loader tries, in order: `MEGU_SHIM_SURFACE_DIR` when set
/// (one directory holding `neoforge-events/` and `fabric-probe/`), then
/// `<crate>/../compat`, then `./compat`.
fn loader_surface_search_paths() -> Vec<std::path::PathBuf> {
    let mut paths = Vec::new();
    if let Ok(dir) = std::env::var("MEGU_SHIM_SURFACE_DIR") {
        let dir = std::path::PathBuf::from(dir);
        paths.push(dir.join("neoforge-events").join("shim-surface.json"));
        paths.push(dir.join("fabric-probe").join("shim-surface.json"));
        return paths;
    }
    let mut roots: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(manifest) = std::env::var("CARGO_MANIFEST_DIR") {
        // `mod-adapter-core/` → repository root.
        roots.push(std::path::PathBuf::from(manifest).join(".."));
    }
    roots.push(std::path::PathBuf::from("."));
    for root in roots {
        let compat = root.join("compat");
        paths.push(compat.join("neoforge-events").join("shim-surface.json"));
        paths.push(compat.join("fabric-probe").join("shim-surface.json"));
    }
    paths
}

/// Minimal JSON reader for the surface files.
///
/// The crate has no `serde` dependency (path-local only), and the surface
/// schema is a two-level object of string arrays, so a bounded recursive
/// descent parser is the smallest exact reader. Errors are strings because a
/// malformed surface is an operator error, not a VM failure.
mod shim_json {
    use std::collections::BTreeMap;

    /// One JSON value.
    #[derive(Clone, Debug, PartialEq)]
    pub enum Json {
        /// `null`.
        Null,
        /// `true` / `false`.
        Bool(bool),
        /// A number (only object keys and string arrays matter here).
        Number(f64),
        /// A string, with escapes already resolved.
        String(String),
        /// An array.
        Array(Vec<Json>),
        /// An object, key-sorted so parsing is deterministic.
        Object(BTreeMap<String, Json>),
    }

    impl Json {
        /// The value as an object.
        pub fn as_object(&self) -> Option<&BTreeMap<String, Json>> {
            match self {
                Self::Object(map) => Some(map),
                _ => None,
            }
        }

        /// The value as an array.
        pub fn as_array(&self) -> Option<&[Json]> {
            match self {
                Self::Array(items) => Some(items),
                _ => None,
            }
        }

        /// The value as a string.
        pub fn as_str(&self) -> Option<&str> {
            match self {
                Self::String(text) => Some(text),
                _ => None,
            }
        }
    }

    /// Parse one complete JSON document.
    pub fn parse(text: &str) -> Result<Json, String> {
        let bytes = text.as_bytes();
        let mut pos = 0usize;
        let value = parse_value(bytes, &mut pos)?;
        skip_ws(bytes, &mut pos);
        if pos != bytes.len() {
            return Err(format!("trailing bytes at {pos}"));
        }
        Ok(value)
    }

    fn skip_ws(bytes: &[u8], pos: &mut usize) {
        while *pos < bytes.len() && matches!(bytes[*pos], b' ' | b'\t' | b'\n' | b'\r') {
            *pos += 1;
        }
    }

    fn parse_value(bytes: &[u8], pos: &mut usize) -> Result<Json, String> {
        skip_ws(bytes, pos);
        let Some(byte) = bytes.get(*pos).copied() else {
            return Err("unexpected end of input".to_string());
        };
        match byte {
            b'{' => parse_object(bytes, pos),
            b'[' => parse_array(bytes, pos),
            b'"' => Ok(Json::String(parse_string(bytes, pos)?)),
            b't' => {
                expect_literal(bytes, pos, "true")?;
                Ok(Json::Bool(true))
            }
            b'f' => {
                expect_literal(bytes, pos, "false")?;
                Ok(Json::Bool(false))
            }
            b'n' => {
                expect_literal(bytes, pos, "null")?;
                Ok(Json::Null)
            }
            b'-' | b'0'..=b'9' => parse_number(bytes, pos),
            other => Err(format!("unexpected byte 0x{other:02x} at {pos}")),
        }
    }

    fn expect_literal(bytes: &[u8], pos: &mut usize, literal: &str) -> Result<(), String> {
        if bytes[*pos..].starts_with(literal.as_bytes()) {
            *pos += literal.len();
            Ok(())
        } else {
            Err(format!("expected {literal} at {pos}"))
        }
    }

    fn parse_object(bytes: &[u8], pos: &mut usize) -> Result<Json, String> {
        *pos += 1; // '{'
        let mut map = BTreeMap::new();
        skip_ws(bytes, pos);
        if bytes.get(*pos) == Some(&b'}') {
            *pos += 1;
            return Ok(Json::Object(map));
        }
        loop {
            skip_ws(bytes, pos);
            let key = parse_string(bytes, pos)?;
            skip_ws(bytes, pos);
            if bytes.get(*pos) != Some(&b':') {
                return Err(format!("expected ':' at {pos}"));
            }
            *pos += 1;
            let value = parse_value(bytes, pos)?;
            map.insert(key, value);
            skip_ws(bytes, pos);
            match bytes.get(*pos) {
                Some(b',') => {
                    *pos += 1;
                }
                Some(b'}') => {
                    *pos += 1;
                    return Ok(Json::Object(map));
                }
                _ => return Err(format!("expected ',' or '}}' at {pos}")),
            }
        }
    }

    fn parse_array(bytes: &[u8], pos: &mut usize) -> Result<Json, String> {
        *pos += 1; // '['
        let mut items = Vec::new();
        skip_ws(bytes, pos);
        if bytes.get(*pos) == Some(&b']') {
            *pos += 1;
            return Ok(Json::Array(items));
        }
        loop {
            items.push(parse_value(bytes, pos)?);
            skip_ws(bytes, pos);
            match bytes.get(*pos) {
                Some(b',') => {
                    *pos += 1;
                }
                Some(b']') => {
                    *pos += 1;
                    return Ok(Json::Array(items));
                }
                _ => return Err(format!("expected ',' or ']' at {pos}")),
            }
        }
    }

    fn parse_string(bytes: &[u8], pos: &mut usize) -> Result<String, String> {
        if bytes.get(*pos) != Some(&b'"') {
            return Err(format!("expected string at {pos}"));
        }
        *pos += 1;
        let mut out = String::new();
        loop {
            let byte = *bytes.get(*pos).ok_or("unterminated string")?;
            *pos += 1;
            match byte {
                b'"' => return Ok(out),
                b'\\' => {
                    let escape = *bytes.get(*pos).ok_or("unterminated escape")?;
                    *pos += 1;
                    match escape {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hex = bytes
                                .get(*pos..*pos + 4)
                                .ok_or("truncated \\u escape")?;
                            let text = std::str::from_utf8(hex).map_err(|e| e.to_string())?;
                            let code = u32::from_str_radix(text, 16).map_err(|e| e.to_string())?;
                            *pos += 4;
                            out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                        }
                        other => return Err(format!("unknown escape \\{}", other as char)),
                    }
                }
                other => out.push(other as char),
            }
        }
    }

    fn parse_number(bytes: &[u8], pos: &mut usize) -> Result<Json, String> {
        let start = *pos;
        while *pos < bytes.len()
            && matches!(bytes[*pos], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
        {
            *pos += 1;
        }
        let text = std::str::from_utf8(&bytes[start..*pos]).map_err(|e| e.to_string())?;
        text.parse::<f64>()
            .map(Json::Number)
            .map_err(|e| format!("bad number {text}: {e}"))
    }
}

/// Optional local generated surface overlays produced from the user's own
/// Vanilla 1.21.1 JAR + Mojang mappings (`tools/gen_shim_surface.py`).
/// Missing optional overlays are silently skipped (no-data CI has no vanilla
/// JAR); malformed existing overlays are logged.
fn optional_overlay_search_paths() -> Vec<std::path::PathBuf> {
    let mut paths = Vec::new();
    if let Ok(explicit) = std::env::var("MEGU_SHIM_SURFACE_OVERLAY") {
        for part in explicit.split(':').filter(|s| !s.is_empty()) {
            paths.push(std::path::PathBuf::from(part));
        }
        return paths;
    }
    if let Ok(dir) = std::env::var("MEGU_SHIM_SURFACE_DIR") {
        let dir = std::path::PathBuf::from(dir);
        paths.push(
            dir.join("neoforge-events")
                .join(".build")
                .join("generated")
                .join("shim-surface.json"),
        );
        paths.push(
            dir.join("fabric-probe")
                .join(".build")
                .join("generated")
                .join("shim-surface.json"),
        );
        return paths;
    }
    let mut roots: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(manifest) = std::env::var("CARGO_MANIFEST_DIR") {
        roots.push(std::path::PathBuf::from(manifest).join(".."));
    }
    roots.push(std::path::PathBuf::from("."));
    for root in roots {
        let compat = root.join("compat");
        paths.push(
            compat
                .join("neoforge-events")
                .join(".build")
                .join("generated")
                .join("shim-surface.json"),
        );
        paths.push(
            compat
                .join("fabric-probe")
                .join(".build")
                .join("generated")
                .join("shim-surface.json"),
        );
    }
    paths
}

/// Parse one surface document into `surface`.
fn absorb_surface_json(surface: &mut ShimSurface, text: &str) -> Result<(), String> {
    let root = shim_json::parse(text)?;
    let Some(root) = root.as_object() else {
        return Err("surface root is not an object".to_string());
    };
    // `classes` is the NeoForge shape; the Fabric probe additionally splits
    // the same facts into `runtime.named` / `runtime.intermediary`.
    let mut pools: Vec<&shim_json::Json> = Vec::new();
    if let Some(classes) = root.get("classes") {
        pools.push(classes);
    }
    if let Some(runtime) = root.get("runtime") {
        if let Some(runtime) = runtime.as_object() {
            for pool in runtime.values() {
                pools.push(pool);
            }
        }
    }
    for pool in pools {
        let Some(pool) = pool.as_object() else {
            return Err("surface class map is not an object".to_string());
        };
        for (class, spec) in pool {
            let Some(spec) = spec.as_object() else {
                return Err(format!("class {class} is not an object"));
            };
            let backing = match spec.get("backing") {
                Some(val) => {
                    let Some(raw) = val.as_str() else {
                        return Err(format!("class {class} backing is not a string"));
                    };
                    ShimBacking::parse(raw)?
                }
                None => ShimBacking::BackedCore,
            };
            let super_class = match spec.get("super") {
                Some(shim_json::Json::Null) | None => None,
                Some(val) => {
                    let Some(raw) = val.as_str() else {
                        return Err(format!("class {class} super is not a string"));
                    };
                    if raw.is_empty() {
                        None
                    } else {
                        Some(raw.to_string())
                    }
                }
            };
            let mut interfaces = Vec::new();
            if let Some(items) = spec.get("interfaces") {
                let Some(items) = items.as_array() else {
                    return Err(format!("class {class} interfaces is not an array"));
                };
                for item in items {
                    let Some(text) = item.as_str() else {
                        return Err(format!("class {class} interfaces entry is not a string"));
                    };
                    interfaces.push(text.to_string());
                }
            }
            let row = surface
                .classes
                .entry(class.clone())
                .or_insert_with(|| ShimClassSurface {
                    methods: Vec::new(),
                    fields: Vec::new(),
                    super_class: None,
                    interfaces: Vec::new(),
                    backing,
                });
            if backing.precedence() > row.backing.precedence() {
                row.backing = backing;
            }
            if row.super_class.is_none() && super_class.is_some() {
                row.super_class = super_class;
            }
            for iface in interfaces {
                if !row.interfaces.iter().any(|existing| existing == &iface) {
                    row.interfaces.push(iface);
                }
            }
            // Fail-closed: `SignatureOnlyUnbacked` rows enrich hierarchy only;
            // they never inject unbacked methods or fields into backed lists.
            if !backing.is_backed() {
                continue;
            }
            for key in ["methods", "fields"] {
                let Some(items) = spec.get(key) else {
                    continue;
                };
                let Some(items) = items.as_array() else {
                    return Err(format!("class {class} {key} is not an array"));
                };
                for item in items {
                    let Some(text) = item.as_str() else {
                        return Err(format!("class {class} {key} entry is not a string"));
                    };
                    let target = if key == "methods" {
                        &mut row.methods
                    } else {
                        &mut row.fields
                    };
                    if !target.iter().any(|existing| existing == text) {
                        target.push(text.to_string());
                    }
                }
            }
        }
    }
    Ok(())
}

fn load_shim_surface() -> (ShimSurface, ShimSurfaceProvenance) {
    let mut surface = ShimSurface::default();
    let mut paths = Vec::new();
    let mut errors = Vec::new();
    for path in loader_surface_search_paths() {
        let display = path.display().to_string();
        if paths.iter().any(|existing| existing == &display) {
            continue;
        }
        match std::fs::read_to_string(&path) {
            Ok(text) => match absorb_surface_json(&mut surface, &text) {
                Ok(()) => paths.push(display),
                Err(error) => errors.push(format!("{}: {error}", path.display())),
            },
            Err(error) => errors.push(format!("{}: {error}", path.display())),
        }
    }
    for overlay in optional_overlay_search_paths() {
        if !overlay.is_file() {
            continue;
        }
        let display = overlay.display().to_string();
        if paths.iter().any(|existing| existing == &display) {
            continue;
        }
        match std::fs::read_to_string(&overlay) {
            Ok(text) => match absorb_surface_json(&mut surface, &text) {
                Ok(()) => paths.push(display),
                Err(error) => errors.push(format!("{}: {error}", overlay.display())),
            },
            Err(error) => errors.push(format!("{}: {error}", overlay.display())),
        }
    }
    if paths.is_empty() {
        // Degraded but explicit: the compile-time copies are the same bytes the
        // checked-in files carry, and this is logged, never silent.
        for (name, text) in [
            (
                "compat/neoforge-events/shim-surface.json",
                EMBEDDED_NEOFORGE_SHIM_SURFACE,
            ),
            (
                "compat/fabric-probe/shim-surface.json",
                EMBEDDED_FABRIC_SHIM_SURFACE,
            ),
        ] {
            if let Err(error) = absorb_surface_json(&mut surface, text) {
                errors.push(format!("embedded {name}: {error}"));
            }
        }
        eprintln!(
            "[megu-vm] shim surface files unreadable; using embedded copies: {}",
            errors.join("; ")
        );
        return (surface, ShimSurfaceProvenance::EmbeddedFallback { errors });
    }
    for error in &errors {
        eprintln!("[megu-vm] shim surface ignored {error}");
    }
    (
        surface,
        ShimSurfaceProvenance::Files {
            paths: paths.iter().map(|path| path.to_string()).collect(),
        },
    )
}

fn shim_surface_cell() -> &'static (ShimSurface, ShimSurfaceProvenance) {
    static CELL: OnceLock<(ShimSurface, ShimSurfaceProvenance)> = OnceLock::new();
    CELL.get_or_init(load_shim_surface)
}

/// The merged loader shim surfaces, loaded from
/// `compat/{neoforge-events,fabric-probe}/shim-surface.json` on first use.
pub fn shim_surface() -> &'static ShimSurface {
    &shim_surface_cell().0
}

/// Where [`shim_surface`] came from (files, or the logged embedded fallback).
pub fn shim_surface_provenance() -> &'static ShimSurfaceProvenance {
    &shim_surface_cell().1
}

/// `true` when the loaded surface proves `class` implements NeoForge's
/// `ICancellableEvent`. Rows from [`SURFACE_GAP_EVENT_ROWS`] are honoured too,
/// because they carry the same javap evidence for classes the probe does not
/// extract yet.
pub fn event_is_cancellable(class: &str) -> bool {
    if shim_surface().is_cancellable_event(class) {
        return true;
    }
    SURFACE_GAP_EVENT_ROWS.iter().any(|(gap_class, name, _, _)| {
        *gap_class == class && *name == "setCanceled"
    })
}

/// Pure JDK supertype hierarchy for bounded hook-local collections,
/// `StringBuilder`, `Optional`, `Enum`, and standard `Throwable` subclasses.
fn standard_jdk_supertypes(actual: &str) -> Option<&'static [&'static str]> {
    match actual {
        "java/util/ArrayList" => Some(&[
            "java/util/AbstractList",
            "java/util/AbstractCollection",
            "java/util/List",
            "java/util/Collection",
            "java/lang/Iterable",
            "java/util/RandomAccess",
            "java/lang/Cloneable",
            "java/io/Serializable",
        ]),
        "java/util/LinkedList" => Some(&[
            "java/util/AbstractSequentialList",
            "java/util/AbstractList",
            "java/util/AbstractCollection",
            "java/util/List",
            "java/util/Deque",
            "java/util/Queue",
            "java/util/Collection",
            "java/lang/Iterable",
            "java/lang/Cloneable",
            "java/io/Serializable",
        ]),
        "java/util/List" => Some(&["java/util/Collection", "java/lang/Iterable"]),
        "java/util/HashSet" => Some(&[
            "java/util/AbstractSet",
            "java/util/AbstractCollection",
            "java/util/Set",
            "java/util/Collection",
            "java/lang/Iterable",
            "java/lang/Cloneable",
            "java/io/Serializable",
        ]),
        "java/util/LinkedHashSet" => Some(&[
            "java/util/HashSet",
            "java/util/AbstractSet",
            "java/util/AbstractCollection",
            "java/util/Set",
            "java/util/Collection",
            "java/lang/Iterable",
            "java/lang/Cloneable",
            "java/io/Serializable",
        ]),
        "java/util/Set" => Some(&["java/util/Collection", "java/lang/Iterable"]),
        "java/util/Collection" => Some(&["java/lang/Iterable"]),
        "java/util/HashMap" => Some(&[
            "java/util/AbstractMap",
            "java/util/Map",
            "java/lang/Cloneable",
            "java/io/Serializable",
        ]),
        "java/util/LinkedHashMap" => Some(&[
            "java/util/HashMap",
            "java/util/AbstractMap",
            "java/util/Map",
            "java/lang/Cloneable",
            "java/io/Serializable",
        ]),
        "java/lang/StringBuilder" => Some(&[
            "java/lang/CharSequence",
            "java/lang/Appendable",
            "java/lang/Comparable",
            "java/io/Serializable",
        ]),
        "java/lang/Enum" => Some(&["java/lang/Comparable", "java/io/Serializable"]),
        "java/lang/Throwable" => Some(&["java/io/Serializable"]),
        "java/lang/Exception" => Some(&["java/lang/Throwable", "java/io/Serializable"]),
        "java/lang/RuntimeException" => Some(&[
            "java/lang/Exception",
            "java/lang/Throwable",
            "java/io/Serializable",
        ]),
        "java/lang/IllegalArgumentException"
        | "java/lang/IllegalStateException"
        | "java/lang/NullPointerException"
        | "java/lang/UnsupportedOperationException"
        | "java/lang/IndexOutOfBoundsException"
        | "java/lang/ArithmeticException"
        | "java/lang/ClassCastException"
        | "java/lang/MatchException"
        | "java/util/NoSuchElementException" => Some(&[
            "java/lang/RuntimeException",
            "java/lang/Exception",
            "java/lang/Throwable",
            "java/io/Serializable",
        ]),
        "java/lang/NumberFormatException" => Some(&[
            "java/lang/IllegalArgumentException",
            "java/lang/RuntimeException",
            "java/lang/Exception",
            "java/lang/Throwable",
            "java/io/Serializable",
        ]),
        "java/lang/Error" => Some(&["java/lang/Throwable", "java/io/Serializable"]),
        "java/lang/AssertionError" => Some(&[
            "java/lang/Error",
            "java/lang/Throwable",
            "java/io/Serializable",
        ]),
        "java/util/EnumSet" => Some(&[
            "java/util/AbstractSet",
            "java/util/AbstractCollection",
            "java/util/Set",
            "java/util/Collection",
            "java/lang/Iterable",
            "java/lang/Cloneable",
            "java/io/Serializable",
        ]),
        "java/util/stream/Stream" | "java/util/stream/IntStream" => {
            Some(&["java/util/stream/BaseStream", "java/lang/AutoCloseable"])
        }
        "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable" => Some(&[
            "org/spongepowered/asm/mixin/injection/callback/CallbackInfo",
            "org/spongepowered/asm/mixin/injection/callback/Cancellable",
        ]),
        "org/spongepowered/asm/mixin/injection/callback/CallbackInfo" => {
            Some(&["org/spongepowered/asm/mixin/injection/callback/Cancellable"])
        }
        "com/mojang/serialization/codecs/PrimitiveCodec" => Some(&[
            "com/mojang/serialization/Codec",
            "com/mojang/serialization/Encoder",
            "com/mojang/serialization/Decoder",
        ]),
        "com/mojang/serialization/Codec" => Some(&[
            "com/mojang/serialization/Encoder",
            "com/mojang/serialization/Decoder",
        ]),
        "com/mojang/serialization/MapCodec" => Some(&[
            "com/mojang/serialization/MapEncoder",
            "com/mojang/serialization/MapDecoder",
            "com/mojang/serialization/Keyable",
        ]),
        "com/mojang/serialization/codecs/RecordCodecBuilder" => {
            Some(&["com/mojang/datafixers/kinds/App"])
        }
        "com/mojang/serialization/codecs/RecordCodecBuilder$Instance" => {
            Some(&["com/mojang/datafixers/kinds/Applicative"])
        }
        _ => None,
    }
}

/// Pure, bounded JDK classes constructible inside a hook-local [`HookArena`].
/// Every instance is strictly local to the hook, bounded by [`MAX_ARENA_OBJECTS`]
/// / [`MAX_ARENA_ARRAY_LEN`] / [`MAX_STRING_LEN`], and never escapes into host state.
pub fn builtin_arena_constructible(class: &str, descriptor: Option<&str>) -> bool {
    let ctors: &[&str] = match class {
        "java/util/ArrayList" => &["()V", "(I)V", "(Ljava/util/Collection;)V"],
        "java/util/LinkedList" => &["()V", "(Ljava/util/Collection;)V"],
        "java/util/HashMap" | "java/util/LinkedHashMap" => {
            &["()V", "(I)V", "(IF)V", "(Ljava/util/Map;)V"]
        }
        "java/util/HashSet" | "java/util/LinkedHashSet" => {
            &["()V", "(I)V", "(IF)V", "(Ljava/util/Collection;)V"]
        }
        "java/lang/StringBuilder" => &[
            "()V",
            "(I)V",
            "(Ljava/lang/String;)V",
            "(Ljava/lang/CharSequence;)V",
        ],
        "java/lang/Throwable"
        | "java/lang/Exception"
        | "java/lang/RuntimeException"
        | "java/lang/IllegalArgumentException"
        | "java/lang/IllegalStateException"
        | "java/lang/NullPointerException"
        | "java/lang/UnsupportedOperationException"
        | "java/lang/IndexOutOfBoundsException"
        | "java/lang/ArithmeticException"
        | "java/lang/ClassCastException"
        | "java/lang/NumberFormatException"
        | "java/lang/MatchException"
        | "java/util/NoSuchElementException" => &[
            "()V",
            "(Ljava/lang/String;)V",
            "(Ljava/lang/Throwable;)V",
            "(Ljava/lang/String;Ljava/lang/Throwable;)V",
        ],
        "java/lang/AssertionError" => &[
            "()V",
            "(Ljava/lang/Object;)V",
            "(Ljava/lang/String;)V",
            "(Z)V",
            "(C)V",
            "(I)V",
            "(J)V",
            "(F)V",
            "(D)V",
            "(Ljava/lang/String;Ljava/lang/Throwable;)V",
        ],
        "org/spongepowered/asm/mixin/injection/callback/CallbackInfo" => {
            &["(Ljava/lang/String;Z)V"]
        }
        "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable" => &[
            "(Ljava/lang/String;Z)V",
            "(Ljava/lang/String;ZLjava/lang/Object;)V",
        ],
        _ => return false,
    };
    match descriptor {
        Some(desc) => ctors.contains(&desc),
        None => true,
    }
}

/// `true` when `class` may be allocated into a hook-local arena value object,
/// i.e. the loaded surface (or a bounded pure JDK collection/exception class)
/// carries an `<init>` for it. This is the data half of the `new` gate; the
/// class must additionally not be a forbidden family.
pub fn arena_constructible(class: &str, descriptor: Option<&str>) -> bool {
    builtin_arena_constructible(class, descriptor)
        || shim_surface().arena_constructible(class, descriptor)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SurfaceResolution {
    Kind(HostCallKind),
    SignatureMismatch,
    Unknown,
}

/// Resolve one event accessor against the loaded surface plus the declared
/// gap rows.
fn resolve_surface_event_accessor(class: &str, name: &str, descriptor: &str) -> SurfaceResolution {
    let mut name_matched = false;
    for (gap_class, gap_name, gap_descriptor, kind) in SURFACE_GAP_EVENT_ROWS {
        if *gap_class != class || *gap_name != name {
            continue;
        }
        name_matched = true;
        if *gap_descriptor == descriptor {
            return SurfaceResolution::Kind(*kind);
        }
    }
    let surface = shim_surface();
    if let Some(row) = surface.class(class) {
        if !is_loader_event_class(class) {
            return if name_matched {
                SurfaceResolution::SignatureMismatch
            } else {
                SurfaceResolution::Unknown
            };
        }
        for entry in &row.methods {
            let Some((entry_name, entry_descriptor)) = split_method_entry(entry) else {
                continue;
            };
            if entry_name != name {
                continue;
            }
            name_matched = true;
            if entry_descriptor != descriptor {
                continue;
            }
            if let Some(kind) = event_accessor_kind(name, descriptor) {
                return SurfaceResolution::Kind(kind);
            }
        }
    }
    if name_matched {
        SurfaceResolution::SignatureMismatch
    } else {
        SurfaceResolution::Unknown
    }
}

/// One allowlist row: any `class` in `classes` × any `name` in `names`
/// × any `descriptor` in `descriptors` resolves to `kind`. Descriptors
/// are enforced so e.g. `Math.max(II)I` (int overload) cannot smuggle a
/// float host call past the signature contract.
struct HostAllow {
    kind: HostCallKind,
    classes: &'static [&'static str],
    names: &'static [&'static str],
    descriptors: &'static [&'static str],
}

/// Mojang-mapped player classes plus the clean symbolic surface.
const PLAYER_CLASSES: &[&str] = &[
    "net/minecraft/world/entity/player/Player",
    "net/minecraft/world/entity/player/ServerPlayer",
    "net/minecraft/world/entity/LivingEntity",
    "net/minecraft/world/entity/Entity",
    "megu/api/Player",
    "megu/Player",
];

const LEVEL_CLASSES: &[&str] = &[
    "net/minecraft/world/level/Level",
    "net/minecraft/world/level/LevelAccessor",
    "net/minecraft/server/level/ServerLevel",
    "megu/api/Level",
    "megu/Level",
];

/// Forge/NeoForge damage events plus the clean symbolic event surface.
const EVENT_CLASSES: &[&str] = &[
    "net/minecraftforge/event/entity/living/LivingDamageEvent",
    "net/minecraftforge/event/entity/living/LivingHurtEvent",
    "net/neoforged/neoforge/event/entity/living/LivingDamageEvent",
    "megu/api/Event",
    "megu/api/DamageEvent",
    "megu/Event",
];

// ---------------------------------------------------------------------------
// Real NeoForge 1.21.1 `net.neoforged.neoforge.event.*` event accessors are
// *not* listed here: the class/method/cancellability facts come from
// `compat/neoforge-events/shim-surface.json` through [`shim_surface`], and the
// rows the probe does not extract yet live in [`SURFACE_GAP_EVENT_ROWS`].
// ---------------------------------------------------------------------------

const MATH_CLASSES: &[&str] = &[
    "java/lang/Math",
    "net/minecraft/util/Mth",
    "megu/api/Math",
];

const CLAMP_CLASSES: &[&str] = &["net/minecraft/util/Mth", "megu/api/Math"];

const HOST_ALLOWLIST: &[HostAllow] = &[
    HostAllow {
        kind: HostCallKind::PlayerGetHealth,
        classes: PLAYER_CLASSES,
        names: &["getHealth"],
        descriptors: &["()F"],
    },
    HostAllow {
        kind: HostCallKind::PlayerSetHealth,
        classes: PLAYER_CLASSES,
        names: &["setHealth"],
        descriptors: &["(F)V"],
    },
    HostAllow {
        kind: HostCallKind::PlayerSendMessage,
        classes: PLAYER_CLASSES,
        names: &[
            "sendMessage",
            "sendSystemMessage",
            "displayClientMessage",
            "sendLiteralMessage",
        ],
        descriptors: &[
            "(Ljava/lang/String;)V",
            "(Lnet/minecraft/network/chat/Component;)V",
        ],
    },
    HostAllow {
        kind: HostCallKind::PlayerGiveItem,
        classes: PLAYER_CLASSES,
        names: &["giveItem", "give", "addItem"],
        descriptors: &["(Ljava/lang/String;I)V"],
    },
    HostAllow {
        kind: HostCallKind::LevelGetBlock,
        classes: LEVEL_CLASSES,
        names: &["getBlock", "getBlockId", "getBlockName"],
        descriptors: &[
            "(III)Ljava/lang/String;",
            "(III)Lnet/minecraft/world/level/block/state/BlockState;",
        ],
    },
    HostAllow {
        kind: HostCallKind::LevelSetBlock,
        classes: LEVEL_CLASSES,
        names: &["setBlock", "setBlockId"],
        descriptors: &["(IIILjava/lang/String;)V"],
    },
    HostAllow {
        kind: HostCallKind::EventGetDamage,
        classes: EVENT_CLASSES,
        names: &["getDamage", "getAmount", "getOriginalDamage"],
        descriptors: &["()F"],
    },
    HostAllow {
        kind: HostCallKind::EventSetDamage,
        classes: EVENT_CLASSES,
        names: &["setDamage", "setAmount"],
        descriptors: &["(F)V"],
    },
    HostAllow {
        kind: HostCallKind::EventCancel,
        classes: EVENT_CLASSES,
        names: &["cancel", "setCancelled"],
        descriptors: &["()V"],
    },
    // NeoForge 1.21.1 event accessors are resolved by
    // `resolve_surface_event_accessor` from the loaded shim surface, so the
    // per-accessor class scoping is data instead of rows here.
    HostAllow {
        kind: HostCallKind::MathMaxFloat,
        classes: MATH_CLASSES,
        names: &["max"],
        descriptors: &["(FF)F"],
    },
    HostAllow {
        kind: HostCallKind::MathMinFloat,
        classes: MATH_CLASSES,
        names: &["min"],
        descriptors: &["(FF)F"],
    },
    HostAllow {
        kind: HostCallKind::MathClampFloat,
        classes: CLAMP_CLASSES,
        names: &["clamp", "clampFloat"],
        descriptors: &["(FFF)F"],
    },
];

/// Classify one `(class, name, descriptor)` invocation target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HostResolution {
    /// Fully allowlisted.
    Kind(HostCallKind),
    /// Class + name matched but no descriptor did.
    SignatureMismatch,
    /// Class is on the explicit forbidden list.
    Forbidden,
    /// Nothing matched — rejected all the same.
    Unknown,
}

fn resolve_host_call(class: &str, name: &str, descriptor: &str) -> HostResolution {
    if is_forbidden_class(class) {
        return HostResolution::Forbidden;
    }
    let mut name_matched = false;
    for entry in HOST_ALLOWLIST {
        if !entry.classes.contains(&class) || !entry.names.contains(&name) {
            continue;
        }
        name_matched = true;
        if entry.descriptors.contains(&descriptor) {
            return HostResolution::Kind(entry.kind);
        }
    }
    // Event accessors come from the extracted shim surfaces: a call resolves
    // only for the classes that actually declare the method there (so
    // `getPos` on a tick event stays `UnknownHostCall`), and
    // `setCanceled`/`isCanceled` only for the classes the surface proves
    // implement `ICancellableEvent`.
    match resolve_surface_event_accessor(class, name, descriptor) {
        SurfaceResolution::Kind(kind) => return HostResolution::Kind(kind),
        SurfaceResolution::SignatureMismatch => name_matched = true,
        SurfaceResolution::Unknown => {}
    }
    if name_matched {
        HostResolution::SignatureMismatch
    } else {
        HostResolution::Unknown
    }
}

/// The host bridge — the only side channel out of the VM. `args` holds
/// the receiver (instance calls) at index `0` followed by the declared
/// parameters in push order; the VM has already type-checked them
/// against [`HostCallKind::signature`]. Returning `Ok(Some(v))` for a
/// call whose signature declares a result, `Ok(None)` otherwise; a
/// result of the wrong type is re-checked by the VM and becomes
/// [`VmError::HostError`].
pub trait SubsetVmHost {
    fn call(&mut self, kind: HostCallKind, args: &[VmValue]) -> Result<Option<VmValue>, VmError>;

    /// Read one mod-owned field (a field declared by the class under
    /// verification). Defaults to a hard error, so a host that keeps no
    /// mod state still compiles and still fails closed — implement it, or
    /// wrap the host in [`ModFieldHost`] which supplies an in-memory
    /// [`FieldStore`].
    fn get_mod_field(&mut self, field: &ModFieldRef) -> Result<VmValue, VmError> {
        Err(VmError::HostError(format!(
            "host keeps no mod-owned field state (read {} {})",
            field.display_name(),
            field.descriptor
        )))
    }

    /// Write one mod-owned field. See [`Self::get_mod_field`].
    fn set_mod_field(&mut self, field: &ModFieldRef, _value: VmValue) -> Result<(), VmError> {
        Err(VmError::HostError(format!(
            "host keeps no mod-owned field state (write {} {})",
            field.display_name(),
            field.descriptor
        )))
    }
}

// ---------------------------------------------------------------------------
// Widened multi-subsystem host calls
// ---------------------------------------------------------------------------

/// Signature of one [`ModHostCall`] in [`WideType`] terms — the
/// category-1/2 counterpart of [`HostSig`].
pub struct WideSig {
    /// `Some(WideType::Ref)` for instance (virtual/interface) calls.
    pub receiver: Option<WideType>,
    /// Declared parameters, left-to-right push order.
    pub params: &'static [WideType],
    /// `Some` when the call pushes a result.
    pub result: Option<WideType>,
}

impl WideSig {
    /// Operand-stack slots popped (receiver + parameters).
    pub fn slot_pops(&self) -> usize {
        self.params
            .iter()
            .map(|t| t.slot_width())
            .sum::<usize>()
            + self.receiver.map_or(0, |t| t.slot_width())
    }

    /// Stack elements popped (receiver + parameters).
    pub fn elem_pops(&self) -> usize {
        self.params.len() + usize::from(self.receiver.is_some())
    }

    /// Operand-stack slots pushed by the result.
    pub fn slot_result(&self) -> usize {
        self.result.map_or(0, |t| t.slot_width())
    }

    /// Every type this call consumes, receiver first.
    pub fn popped_types(&self) -> Vec<WideType> {
        let mut types = Vec::with_capacity(self.elem_pops());
        if let Some(receiver) = self.receiver {
            types.push(receiver);
        }
        types.extend_from_slice(self.params);
        types
    }
}

/// Multi-subsystem host calls the widened subset can make. Every variant
/// keeps Megu on the *declarative* side of a mod's logic: it observes or
/// mutates a bounded scalar projection of vanilla state, never an object
/// graph, an iterator, or a stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModHostCall {
    /// `entity.getX()D`.
    EntityGetPosX,
    /// `entity.getY()D`.
    EntityGetPosY,
    /// `entity.getZ()D`.
    EntityGetPosZ,
    /// `entity.getDeltaMovementY()D` — the vertical component of the
    /// motion vector as a scalar.
    EntityGetDeltaMovementY,
    /// `entity.setDeltaMovement(DDD)V` — scalar motion assignment.
    EntitySetDeltaMovement,
    /// `entity.isOnGround()Z`.
    EntityIsOnGround,
    /// `entity.isInWater()Z`.
    EntityIsInWater,
    /// `entity.hurt(F)Z` — damage applied without a `DamageSource`
    /// object; the host supplies the generic source.
    EntityHurt,
    /// `entity.heal(F)V`.
    EntityHeal,
    /// `entity.hasEffect(Ljava/lang/String;)Z` — effect id lookup.
    EntityHasEffect,
    /// `entity.addEffect(Ljava/lang/String;II)V` — id, duration, amplifier.
    EntityAddEffect,
    /// `entity.getTypeId()Ljava/lang/String;` — registry id of the type.
    EntityGetTypeId,
    /// `stack.getItemId()Ljava/lang/String;`.
    ItemStackGetId,
    /// `stack.getCount()I`.
    ItemStackGetCount,
    /// `stack.shrink(I)V`.
    ItemStackShrink,
    /// `stack.grow(I)V`.
    ItemStackGrow,
    /// `stack.isEmpty()Z`.
    ItemStackIsEmpty,
    /// `stack.getDamageValue()I`.
    ItemStackGetDamage,
    /// `stack.setDamageValue(I)V`.
    ItemStackSetDamage,
    /// `stack.is(Ljava/lang/String;)Z` — tag or id membership.
    ItemStackIsTag,
    /// `pos.getX()I`.
    BlockPosGetX,
    /// `pos.getY()I`.
    BlockPosGetY,
    /// `pos.getZ()I`.
    BlockPosGetZ,
    /// `pos.above()Lnet/minecraft/core/BlockPos;`.
    BlockPosAbove,
    /// `pos.below()Lnet/minecraft/core/BlockPos;`.
    BlockPosBelow,
    /// `state.getBlockId()Ljava/lang/String;`.
    BlockStateGetBlockId,
    /// `state.is(Ljava/lang/String;)Z`.
    BlockStateIsTag,
    /// `state.getIntValue(Ljava/lang/String;)I`.
    BlockStateGetIntProperty,
    /// `level.getGameTime()J`.
    LevelGetGameTime,
    /// `level.isClientSide()Z`.
    LevelIsClientSide,
    /// `level.isRaining()Z`.
    LevelIsRaining,
    /// `level.getDimensionId()Ljava/lang/String;`.
    LevelGetDimensionId,
    /// `level.playSound(Ljava/lang/String;DDDFF)V`.
    LevelPlaySound,
    /// `level.getRandom()Lnet/minecraft/util/RandomSource;`.
    LevelGetRandom,
    /// `random.nextInt(I)I`.
    RandomNextInt,
    /// `random.nextFloat()F`.
    RandomNextFloat,
    /// `random.nextDouble()D`.
    RandomNextDouble,
    /// `container.getContainerSize()I`.
    ContainerGetSlotCount,
    /// `container.getItem(I)I` — slot index to item count.
    ContainerGetItemCount,
    /// `energy.getEnergyStored()J`.
    EnergyGetStored,
    /// `energy.extractEnergy(JI)J` — amount, simulated.
    EnergyExtract,
    /// `energy.receiveEnergy(JI)J` — amount, simulated.
    EnergyInsert,
    /// `fluid.getAmount()J`.
    FluidGetAmount,
    /// `Math.abs(F)F` — NaN-preserving.
    MathAbsFloat,
    /// `Math.abs(I)I`.
    MathAbsInt,
    /// `Mth.floor(D)D`.
    MathFloorDouble,
    /// `Mth.ceil(D)D`.
    MathCeilDouble,
    /// `Math.sqrt(D)D`.
    MathSqrtDouble,
    /// `Math.sin(D)D`.
    MathSinDouble,
    /// `Math.cos(D)D`.
    MathCosDouble,
    /// `Mth.clamp(III)I`.
    MathClampInt,
    /// `Mth.clamp(DDD)D`.
    MathClampDouble,
}

use WideType::{Double as DT, Int as IT2, Long as LT, Ref as RT2, Str as ST2};

impl ModHostCall {
    /// The VM-level signature used for stack-effect verification and for
    /// run-time argument/result kind checking.
    pub fn signature(self) -> WideSig {
        match self {
            Self::EntityGetPosX | Self::EntityGetPosY | Self::EntityGetPosZ => WideSig {
                receiver: Some(RT2),
                params: &[],
                result: Some(DT),
            },
            Self::EntityGetDeltaMovementY => WideSig {
                receiver: Some(RT2),
                params: &[],
                result: Some(DT),
            },
            Self::EntitySetDeltaMovement => WideSig {
                receiver: Some(RT2),
                params: &[DT, DT, DT],
                result: None,
            },
            Self::EntityIsOnGround | Self::EntityIsInWater => WideSig {
                receiver: Some(RT2),
                params: &[],
                result: Some(IT2),
            },
            Self::EntityHurt => WideSig {
                receiver: Some(RT2),
                params: &[WideType::Float],
                result: Some(IT2),
            },
            Self::EntityHeal => WideSig {
                receiver: Some(RT2),
                params: &[WideType::Float],
                result: None,
            },
            Self::EntityHasEffect => WideSig {
                receiver: Some(RT2),
                params: &[ST2],
                result: Some(IT2),
            },
            Self::EntityAddEffect => WideSig {
                receiver: Some(RT2),
                params: &[ST2, IT2, IT2],
                result: None,
            },
            Self::EntityGetTypeId => WideSig {
                receiver: Some(RT2),
                params: &[],
                result: Some(ST2),
            },
            Self::ItemStackGetId | Self::BlockStateGetBlockId | Self::LevelGetDimensionId => {
                WideSig {
                    receiver: Some(RT2),
                    params: &[],
                    result: Some(ST2),
                }
            }
            Self::ItemStackGetCount
            | Self::ItemStackGetDamage
            | Self::BlockPosGetX
            | Self::BlockPosGetY
            | Self::BlockPosGetZ
            | Self::ContainerGetSlotCount => WideSig {
                receiver: Some(RT2),
                params: &[],
                result: Some(IT2),
            },
            Self::BlockStateGetIntProperty => WideSig {
                receiver: Some(RT2),
                params: &[ST2],
                result: Some(IT2),
            },
            Self::ItemStackShrink | Self::ItemStackGrow | Self::ItemStackSetDamage => WideSig {
                receiver: Some(RT2),
                params: &[IT2],
                result: None,
            },
            Self::ItemStackIsEmpty | Self::LevelIsClientSide | Self::LevelIsRaining => WideSig {
                receiver: Some(RT2),
                params: &[],
                result: Some(IT2),
            },
            Self::ItemStackIsTag | Self::BlockStateIsTag => WideSig {
                receiver: Some(RT2),
                params: &[ST2],
                result: Some(IT2),
            },
            Self::BlockPosAbove | Self::BlockPosBelow => WideSig {
                receiver: Some(RT2),
                params: &[],
                result: Some(RT2),
            },
            Self::LevelGetRandom => WideSig {
                receiver: Some(RT2),
                params: &[],
                result: Some(RT2),
            },
            Self::LevelGetGameTime
            | Self::EnergyGetStored
            | Self::FluidGetAmount => WideSig {
                receiver: Some(RT2),
                params: &[],
                result: Some(LT),
            },
            Self::EnergyExtract | Self::EnergyInsert => WideSig {
                receiver: Some(RT2),
                params: &[LT, IT2],
                result: Some(LT),
            },
            Self::LevelPlaySound => WideSig {
                receiver: Some(RT2),
                params: &[ST2, DT, DT, DT, WideType::Float, WideType::Float],
                result: None,
            },
            Self::ContainerGetItemCount => WideSig {
                receiver: Some(RT2),
                params: &[IT2],
                result: Some(IT2),
            },
            Self::RandomNextInt => WideSig {
                receiver: Some(RT2),
                params: &[IT2],
                result: Some(IT2),
            },
            Self::MathClampInt => WideSig {
                receiver: None,
                params: &[IT2, IT2, IT2],
                result: Some(IT2),
            },
            Self::RandomNextFloat => WideSig {
                receiver: Some(RT2),
                params: &[],
                result: Some(WideType::Float),
            },
            Self::RandomNextDouble => WideSig {
                receiver: Some(RT2),
                params: &[],
                result: Some(DT),
            },
            Self::MathAbsFloat => WideSig {
                receiver: None,
                params: &[WideType::Float],
                result: Some(WideType::Float),
            },
            Self::MathAbsInt => WideSig {
                receiver: None,
                params: &[IT2],
                result: Some(IT2),
            },
            Self::MathFloorDouble
            | Self::MathCeilDouble
            | Self::MathSqrtDouble
            | Self::MathSinDouble
            | Self::MathCosDouble => WideSig {
                receiver: None,
                params: &[DT],
                result: Some(DT),
            },
            Self::MathClampDouble => WideSig {
                receiver: None,
                params: &[DT, DT, DT],
                result: Some(DT),
            },
        }
    }
}

// ---------------------------------------------------------------------------
// JVM descriptor parsing (JVMS §4.3)
// ---------------------------------------------------------------------------

/// One parsed JVM method descriptor. `result` is `None` for `V`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedDescriptor {
    /// Declared parameters, left-to-right.
    pub params: Vec<WideType>,
    /// Single result type, `None` for `void` (MVP has one result at most).
    pub result: Option<WideType>,
}

/// Parse one field type at `*pos`, advancing past it.
fn parse_field_type(descriptor: &str, pos: &mut usize) -> Option<WideType> {
    let bytes = descriptor.as_bytes();
    let at = *pos;
    let first = *bytes.get(at)?;
    *pos += 1;
    match first {
        b'B' | b'Z' | b'S' | b'C' | b'I' => Some(WideType::Int),
        b'J' => Some(WideType::Long),
        b'F' => Some(WideType::Float),
        b'D' => Some(WideType::Double),
        b'L' => {
            let rest = descriptor.get(at + 1..)?;
            let end = rest.find(';')?;
            let internal = &rest[..end];
            *pos = at + 1 + end + 1;
            if internal == "java/lang/String" {
                Some(WideType::Str)
            } else {
                Some(WideType::Ref)
            }
        }
        b'[' => {
            // Array references collapse to the same opaque handle kind.
            let mut depth = 1usize;
            while *bytes.get(*pos)? == b'[' {
                depth += 1;
                *pos += 1;
                if depth > 255 {
                    return None;
                }
            }
            parse_field_type(descriptor, pos)?;
            Some(WideType::Ref)
        }
        _ => None,
    }
}

/// Parse a JVM method descriptor (`(II)V`, `(D)Ljava/lang/String;`, ...).
/// Anything malformed — a missing `)`/`(`/`;`, trailing bytes, a `void`
/// parameter — returns `None` rather than a partial parse.
pub fn parse_method_descriptor(descriptor: &str) -> Option<ParsedDescriptor> {
    let bytes = descriptor.as_bytes();
    if bytes.first() != Some(&b'(') {
        return None;
    }
    let mut pos = 1usize;
    let mut params = Vec::new();
    loop {
        match *bytes.get(pos)? {
            b')' => {
                pos += 1;
                break;
            }
            _ => params.push(parse_field_type(descriptor, &mut pos)?),
        }
        if params.len() > 255 {
            return None;
        }
    }
    let result = match *bytes.get(pos)? {
        b'V' => {
            pos += 1;
            None
        }
        _ => Some(parse_field_type(descriptor, &mut pos)?),
    };
    if pos != bytes.len() {
        return None;
    }
    Some(ParsedDescriptor { params, result })
}

impl WideSig {
    /// `true` when `descriptor` declares exactly this parameter list and
    /// result. The receiver is not part of a JVM descriptor, so callers
    /// separately enforce the `invokestatic`-vs-instance distinction.
    pub fn matches_descriptor(&self, descriptor: &str) -> bool {
        match parse_method_descriptor(descriptor) {
            Some(parsed) => parsed.params.as_slice() == self.params && parsed.result == self.result,
            None => false,
        }
    }
}

// ---------------------------------------------------------------------------
// Multi-subsystem host-call allowlist (data-driven)
// ---------------------------------------------------------------------------

/// Class families the multi-subsystem calls resolve against. Factual
/// Mojang 1.21.1 internal names plus the clean symbolic `megu/api`
/// surface — never a mod-specific name.
const MOD_ENTITY_CLASSES: &[&str] = &[
    "net/minecraft/world/entity/Entity",
    "net/minecraft/world/entity/LivingEntity",
    "net/minecraft/world/entity/player/Player",
    "net/minecraft/server/level/ServerPlayer",
    "megu/api/Entity",
];

const MOD_ITEM_STACK_CLASSES: &[&str] = &[
    "net/minecraft/world/item/ItemStack",
    "megu/api/ItemStack",
];

const MOD_BLOCK_POS_CLASSES: &[&str] = &["net/minecraft/core/BlockPos", "megu/api/BlockPos"];

const MOD_BLOCK_STATE_CLASSES: &[&str] = &[
    "net/minecraft/world/level/block/state/BlockState",
    "megu/api/BlockState",
];

const MOD_LEVEL_CLASSES: &[&str] = &[
    "net/minecraft/world/level/Level",
    "net/minecraft/world/level/LevelAccessor",
    "net/minecraft/server/level/ServerLevel",
    "megu/api/Level",
];

const MOD_RANDOM_CLASSES: &[&str] = &[
    "net/minecraft/util/RandomSource",
    "java/util/Random",
    "megu/api/Random",
];

const MOD_CONTAINER_CLASSES: &[&str] = &[
    "net/minecraft/world/Container",
    "net/minecraft/world/SimpleContainer",
    "megu/api/Inventory",
];

const MOD_ENERGY_CLASSES: &[&str] = &[
    "net/neoforged/neoforge/energy/IEnergyStorage",
    "megu/api/EnergyStorage",
];

const MOD_FLUID_CLASSES: &[&str] = &[
    "net/neoforged/neoforge/fluids/FluidStack",
    "megu/api/FluidTank",
];

/// One allowlist row: any `class` in `classes` × any `name` in `names` ×
/// any `descriptor` in `descriptors` resolves to `kind`.
struct ModHostRule {
    kind: ModHostCall,
    classes: &'static [&'static str],
    names: &'static [&'static str],
    descriptors: &'static [&'static str],
}

/// The multi-subsystem allowlist. Every descriptor is verified against
/// the row's [`ModHostCall::signature`] by `tests::mod_host_rules_match_signatures`.
const MOD_HOST_ALLOWLIST: &[ModHostRule] = &[
    ModHostRule {
        kind: ModHostCall::EntityGetPosX,
        classes: MOD_ENTITY_CLASSES,
        names: &["getX"],
        descriptors: &["()D"],
    },
    ModHostRule {
        kind: ModHostCall::EntityGetPosY,
        classes: MOD_ENTITY_CLASSES,
        names: &["getY"],
        descriptors: &["()D"],
    },
    ModHostRule {
        kind: ModHostCall::EntityGetPosZ,
        classes: MOD_ENTITY_CLASSES,
        names: &["getZ"],
        descriptors: &["()D"],
    },
    ModHostRule {
        kind: ModHostCall::EntityGetDeltaMovementY,
        classes: MOD_ENTITY_CLASSES,
        names: &["getDeltaMovementY"],
        descriptors: &["()D"],
    },
    ModHostRule {
        kind: ModHostCall::EntitySetDeltaMovement,
        classes: MOD_ENTITY_CLASSES,
        names: &["setDeltaMovement"],
        descriptors: &["(DDD)V"],
    },
    ModHostRule {
        kind: ModHostCall::EntityIsOnGround,
        classes: MOD_ENTITY_CLASSES,
        names: &["isOnGround"],
        descriptors: &["()Z"],
    },
    ModHostRule {
        kind: ModHostCall::EntityIsInWater,
        classes: MOD_ENTITY_CLASSES,
        names: &["isInWater"],
        descriptors: &["()Z"],
    },
    ModHostRule {
        kind: ModHostCall::EntityHurt,
        classes: MOD_ENTITY_CLASSES,
        names: &["hurt", "damage"],
        descriptors: &["(F)Z"],
    },
    ModHostRule {
        kind: ModHostCall::EntityHeal,
        classes: MOD_ENTITY_CLASSES,
        names: &["heal"],
        descriptors: &["(F)V"],
    },
    ModHostRule {
        kind: ModHostCall::EntityHasEffect,
        classes: MOD_ENTITY_CLASSES,
        names: &["hasEffect"],
        descriptors: &["(Ljava/lang/String;)Z"],
    },
    ModHostRule {
        kind: ModHostCall::EntityAddEffect,
        classes: MOD_ENTITY_CLASSES,
        names: &["addEffect"],
        descriptors: &["(Ljava/lang/String;II)V"],
    },
    ModHostRule {
        kind: ModHostCall::EntityGetTypeId,
        classes: MOD_ENTITY_CLASSES,
        names: &["getTypeId"],
        descriptors: &["()Ljava/lang/String;"],
    },
    ModHostRule {
        kind: ModHostCall::ItemStackGetId,
        classes: MOD_ITEM_STACK_CLASSES,
        names: &["getItemId"],
        descriptors: &["()Ljava/lang/String;"],
    },
    ModHostRule {
        kind: ModHostCall::ItemStackGetCount,
        classes: MOD_ITEM_STACK_CLASSES,
        names: &["getCount"],
        descriptors: &["()I"],
    },
    ModHostRule {
        kind: ModHostCall::ItemStackShrink,
        classes: MOD_ITEM_STACK_CLASSES,
        names: &["shrink"],
        descriptors: &["(I)V"],
    },
    ModHostRule {
        kind: ModHostCall::ItemStackGrow,
        classes: MOD_ITEM_STACK_CLASSES,
        names: &["grow"],
        descriptors: &["(I)V"],
    },
    ModHostRule {
        kind: ModHostCall::ItemStackIsEmpty,
        classes: MOD_ITEM_STACK_CLASSES,
        names: &["isEmpty"],
        descriptors: &["()Z"],
    },
    ModHostRule {
        kind: ModHostCall::ItemStackGetDamage,
        classes: MOD_ITEM_STACK_CLASSES,
        names: &["getDamageValue"],
        descriptors: &["()I"],
    },
    ModHostRule {
        kind: ModHostCall::ItemStackSetDamage,
        classes: MOD_ITEM_STACK_CLASSES,
        names: &["setDamageValue"],
        descriptors: &["(I)V"],
    },
    ModHostRule {
        kind: ModHostCall::ItemStackIsTag,
        classes: MOD_ITEM_STACK_CLASSES,
        names: &["is"],
        descriptors: &["(Ljava/lang/String;)Z"],
    },
    ModHostRule {
        kind: ModHostCall::BlockPosGetX,
        classes: MOD_BLOCK_POS_CLASSES,
        names: &["getX"],
        descriptors: &["()I"],
    },
    ModHostRule {
        kind: ModHostCall::BlockPosGetY,
        classes: MOD_BLOCK_POS_CLASSES,
        names: &["getY"],
        descriptors: &["()I"],
    },
    ModHostRule {
        kind: ModHostCall::BlockPosGetZ,
        classes: MOD_BLOCK_POS_CLASSES,
        names: &["getZ"],
        descriptors: &["()I"],
    },
    ModHostRule {
        kind: ModHostCall::BlockPosAbove,
        classes: MOD_BLOCK_POS_CLASSES,
        names: &["above"],
        descriptors: &["()Lnet/minecraft/core/BlockPos;"],
    },
    ModHostRule {
        kind: ModHostCall::BlockPosBelow,
        classes: MOD_BLOCK_POS_CLASSES,
        names: &["below"],
        descriptors: &["()Lnet/minecraft/core/BlockPos;"],
    },
    ModHostRule {
        kind: ModHostCall::BlockStateGetBlockId,
        classes: MOD_BLOCK_STATE_CLASSES,
        names: &["getBlockId"],
        descriptors: &["()Ljava/lang/String;"],
    },
    ModHostRule {
        kind: ModHostCall::BlockStateIsTag,
        classes: MOD_BLOCK_STATE_CLASSES,
        names: &["is"],
        descriptors: &["(Ljava/lang/String;)Z"],
    },
    ModHostRule {
        kind: ModHostCall::BlockStateGetIntProperty,
        classes: MOD_BLOCK_STATE_CLASSES,
        names: &["getIntValue", "getIntProperty"],
        descriptors: &["(Ljava/lang/String;)I"],
    },
    ModHostRule {
        kind: ModHostCall::LevelGetGameTime,
        classes: MOD_LEVEL_CLASSES,
        names: &["getGameTime"],
        descriptors: &["()J"],
    },
    ModHostRule {
        kind: ModHostCall::LevelIsClientSide,
        classes: MOD_LEVEL_CLASSES,
        names: &["isClientSide"],
        descriptors: &["()Z"],
    },
    ModHostRule {
        kind: ModHostCall::LevelIsRaining,
        classes: MOD_LEVEL_CLASSES,
        names: &["isRaining"],
        descriptors: &["()Z"],
    },
    ModHostRule {
        kind: ModHostCall::LevelGetDimensionId,
        classes: MOD_LEVEL_CLASSES,
        names: &["getDimensionId"],
        descriptors: &["()Ljava/lang/String;"],
    },
    ModHostRule {
        kind: ModHostCall::LevelPlaySound,
        classes: MOD_LEVEL_CLASSES,
        names: &["playSound"],
        descriptors: &["(Ljava/lang/String;DDDFF)V"],
    },
    ModHostRule {
        kind: ModHostCall::LevelGetRandom,
        classes: MOD_LEVEL_CLASSES,
        names: &["getRandom"],
        descriptors: &["()Lnet/minecraft/util/RandomSource;"],
    },
    ModHostRule {
        kind: ModHostCall::RandomNextInt,
        classes: MOD_RANDOM_CLASSES,
        names: &["nextInt"],
        descriptors: &["(I)I"],
    },
    ModHostRule {
        kind: ModHostCall::RandomNextFloat,
        classes: MOD_RANDOM_CLASSES,
        names: &["nextFloat"],
        descriptors: &["()F"],
    },
    ModHostRule {
        kind: ModHostCall::RandomNextDouble,
        classes: MOD_RANDOM_CLASSES,
        names: &["nextDouble"],
        descriptors: &["()D"],
    },
    ModHostRule {
        kind: ModHostCall::ContainerGetSlotCount,
        classes: MOD_CONTAINER_CLASSES,
        names: &["getContainerSize", "getSlotCount"],
        descriptors: &["()I"],
    },
    ModHostRule {
        kind: ModHostCall::ContainerGetItemCount,
        classes: MOD_CONTAINER_CLASSES,
        names: &["getItemCount", "countItem"],
        descriptors: &["(I)I"],
    },
    ModHostRule {
        kind: ModHostCall::EnergyGetStored,
        classes: MOD_ENERGY_CLASSES,
        names: &["getEnergyStored"],
        descriptors: &["()J"],
    },
    ModHostRule {
        kind: ModHostCall::EnergyExtract,
        classes: MOD_ENERGY_CLASSES,
        names: &["extractEnergy"],
        descriptors: &["(JI)J"],
    },
    ModHostRule {
        kind: ModHostCall::EnergyInsert,
        classes: MOD_ENERGY_CLASSES,
        names: &["receiveEnergy", "insertEnergy"],
        descriptors: &["(JI)J"],
    },
    ModHostRule {
        kind: ModHostCall::FluidGetAmount,
        classes: MOD_FLUID_CLASSES,
        names: &["getAmount"],
        descriptors: &["()J"],
    },
    ModHostRule {
        kind: ModHostCall::MathAbsFloat,
        classes: MATH_CLASSES,
        names: &["abs"],
        descriptors: &["(F)F"],
    },
    ModHostRule {
        kind: ModHostCall::MathAbsInt,
        classes: MATH_CLASSES,
        names: &["abs"],
        descriptors: &["(I)I"],
    },
    ModHostRule {
        kind: ModHostCall::MathFloorDouble,
        classes: MATH_CLASSES,
        names: &["floor"],
        descriptors: &["(D)D"],
    },
    ModHostRule {
        kind: ModHostCall::MathCeilDouble,
        classes: MATH_CLASSES,
        names: &["ceil"],
        descriptors: &["(D)D"],
    },
    ModHostRule {
        kind: ModHostCall::MathSqrtDouble,
        classes: MATH_CLASSES,
        names: &["sqrt"],
        descriptors: &["(D)D"],
    },
    ModHostRule {
        kind: ModHostCall::MathSinDouble,
        classes: MATH_CLASSES,
        names: &["sin"],
        descriptors: &["(D)D"],
    },
    ModHostRule {
        kind: ModHostCall::MathCosDouble,
        classes: MATH_CLASSES,
        names: &["cos"],
        descriptors: &["(D)D"],
    },
    ModHostRule {
        kind: ModHostCall::MathClampInt,
        classes: CLAMP_CLASSES,
        names: &["clamp"],
        descriptors: &["(III)I"],
    },
    ModHostRule {
        kind: ModHostCall::MathClampDouble,
        classes: CLAMP_CLASSES,
        names: &["clamp"],
        descriptors: &["(DDD)D"],
    },
];

/// Classify one multi-subsystem `(class, name, descriptor)` target.
enum ModHostResolution {
    Kind(ModHostCall),
    SignatureMismatch,
    Forbidden,
    Unknown,
}

fn resolve_mod_host_call(class: &str, name: &str, descriptor: &str) -> ModHostResolution {
    if is_forbidden_class(class) {
        return ModHostResolution::Forbidden;
    }
    let mut name_matched = false;
    for row in MOD_HOST_ALLOWLIST {
        if !row.classes.contains(&class) || !row.names.contains(&name) {
            continue;
        }
        name_matched = true;
        if row.descriptors.contains(&descriptor) {
            return ModHostResolution::Kind(row.kind);
        }
    }
    if name_matched {
        ModHostResolution::SignatureMismatch
    } else {
        ModHostResolution::Unknown
    }
}

// ---------------------------------------------------------------------------
// Mod-owned field state
// ---------------------------------------------------------------------------

/// In-memory [`SubsetVmHost`] field backing for mod-owned scalar state:
/// the interpreter needs *some* store for a mod's own counters, and this
/// one is bounded, typed, and readable, instead of an opaque fallback.
/// Unset fields read as the JVMS zero value of their declared type.
#[derive(Clone, Debug, Default)]
pub struct FieldStore {
    fields: HashMap<(String, String), WideValue>,
}

impl FieldStore {
    /// A new, empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Current value of `field`, if it was written.
    pub fn get(&self, field: &ModFieldRef) -> Option<&WideValue> {
        self.fields
            .get(&(field.class.clone(), field.name.clone()))
    }

    /// Value of `field`, or the JVMS zero value of its declared type.
    pub fn get_or_zero(&self, field: &ModFieldRef) -> WideValue {
        match self.get(field) {
            Some(value) => value.clone(),
            None => WideValue::zero_of(field.value_type),
        }
    }

    /// Write one field. A value of the wrong declared kind is rejected.
    pub fn set(&mut self, field: &ModFieldRef, value: WideValue) -> Result<(), VmError> {
        if value.ty() != field.value_type {
            return Err(VmError::TypeMismatch("mod field write kind"));
        }
        self.fields
            .insert((field.class.clone(), field.name.clone()), value);
        Ok(())
    }

    /// Number of stored fields (bounded by the mod's own declared set).
    pub fn len(&self) -> usize {
        self.fields.len()
    }

    /// `true` when nothing was written yet.
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }
}

/// A [`SubsetVmHost`] decorator that answers mod-owned field reads and
/// writes from an in-memory [`FieldStore`] while delegating every other
/// host call to the wrapped host.
pub struct ModFieldHost<H: SubsetVmHost> {
    inner: H,
    fields: FieldStore,
}

impl<H: SubsetVmHost> ModFieldHost<H> {
    /// Wrap `inner`, starting with empty mod-owned field state.
    pub fn new(inner: H) -> Self {
        Self {
            inner,
            fields: FieldStore::new(),
        }
    }

    /// The wrapped host.
    pub fn inner(&self) -> &H {
        &self.inner
    }

    /// The wrapped host, mutably.
    pub fn inner_mut(&mut self) -> &mut H {
        &mut self.inner
    }

    /// The mod-owned field store.
    pub fn fields(&self) -> &FieldStore {
        &self.fields
    }

    /// Unwrap, discarding the field store.
    pub fn into_inner(self) -> H {
        self.inner
    }
}

impl<H: SubsetVmHost> SubsetVmHost for ModFieldHost<H> {
    fn call(&mut self, kind: HostCallKind, args: &[VmValue]) -> Result<Option<VmValue>, VmError> {
        self.inner.call(kind, args)
    }

    fn get_mod_field(&mut self, field: &ModFieldRef) -> Result<VmValue, VmError> {
        self.fields.get_or_zero(field).to_narrow()
    }

    fn set_mod_field(&mut self, field: &ModFieldRef, value: VmValue) -> Result<(), VmError> {
        self.fields.set(field, value.to_wide())
    }
}

/// The widened host bridge: every [`SubsetVmHost`] capability plus the
/// multi-subsystem calls and category-1/2 mod-owned field access.
///
/// It extends [`SubsetVmHost`] rather than replacing it, so an existing
/// narrow host keeps working unchanged and only gains the widened surface
/// when it opts in.
pub trait WideSubsetVmHost: SubsetVmHost {
    /// Answer one multi-subsystem call. `args` holds the receiver (for
    /// instance calls) at index 0 followed by the parameters in push
    /// order; kinds were already checked against
    /// [`ModHostCall::signature`].
    fn call_wide(
        &mut self,
        kind: ModHostCall,
        args: &[WideValue],
    ) -> Result<Option<WideValue>, VmError>;

    /// `true` when this host resolves hook-local arena handles — arrays and
    /// `new` value-object records — itself (for example by projecting a
    /// constructor record onto [`crate::tier2_arena_cache::ArenaValue`]).
    ///
    /// The default is `false`, and while it is `false` the VM refuses to hand
    /// an arena handle to a host call at all
    /// ([`VmError::ArenaHandleEscaped`]). That is what keeps an arena
    /// allocation from ever being mistaken for a live engine object.
    fn accepts_arena_handles(&self) -> bool {
        false
    }

    /// Runtime JVM internal class name of a non-zero host handle (e.g.
    /// `net/minecraft/server/level/ServerPlayer`), used by `checkcast` and
    /// `instanceof`.
    ///
    /// Defaults to `None` (fail-closed for non-`Object` type checks so an
    /// untyped host handle is never guessed).
    fn ref_class(&self, _handle: u32) -> Option<&str> {
        None
    }

    /// Read one mod-owned field in the widened value universe. Defaults
    /// to the narrow bridge, which is exact for every category-1 type.
    fn get_mod_field_wide(&mut self, field: &ModFieldRef) -> Result<WideValue, VmError> {
        Ok(self.get_mod_field(field)?.to_wide())
    }

    /// Write one mod-owned field in the widened value universe.
    fn set_mod_field_wide(
        &mut self,
        field: &ModFieldRef,
        value: WideValue,
    ) -> Result<(), VmError> {
        if value.ty() != field.value_type {
            return Err(VmError::TypeMismatch("mod field write kind"));
        }
        match value.to_narrow() {
            Ok(narrow) => self.set_mod_field(field, narrow),
            Err(_) => Err(VmError::HostError(format!(
                "narrow host cannot store the category-2 value of {}",
                field.display_name()
            ))),
        }
    }
}

impl<H: SubsetVmHost> WideSubsetVmHost for ModFieldHost<H> {
    fn call_wide(
        &mut self,
        _kind: ModHostCall,
        _args: &[WideValue],
    ) -> Result<Option<WideValue>, VmError> {
        Err(VmError::HostError(
            "ModFieldHost answers mod-owned field state only".into(),
        ))
    }

    fn get_mod_field_wide(&mut self, field: &ModFieldRef) -> Result<WideValue, VmError> {
        Ok(self.fields.get_or_zero(field))
    }

    fn set_mod_field_wide(
        &mut self,
        field: &ModFieldRef,
        value: WideValue,
    ) -> Result<(), VmError> {
        self.fields.set(field, value)
    }
}

// ---------------------------------------------------------------------------
// JVMS §4 parsing
// ---------------------------------------------------------------------------

/// Big-endian bounds-checked cursor over one byte slice.
struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn take(&mut self, n: usize, what: &'static str) -> Result<&'a [u8], VmError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or(VmError::Malformed("length overflow"))?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or(VmError::Truncated(what))?;
        self.pos = end;
        Ok(slice)
    }

    fn skip(&mut self, n: usize, what: &'static str) -> Result<(), VmError> {
        self.take(n, what).map(|_| ())
    }

    fn u1(&mut self, what: &'static str) -> Result<u8, VmError> {
        Ok(self.take(1, what)?[0])
    }

    fn u2(&mut self, what: &'static str) -> Result<u16, VmError> {
        let b = self.take(2, what)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn u4(&mut self, what: &'static str) -> Result<u32, VmError> {
        let b = self.take(4, what)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
}

/// Constant-pool entries the VM resolves. Dual-slot `Long`/`Double`
/// members occupy two indices exactly as the JVMS requires.
#[derive(Clone, Debug)]
enum CpEntry {
    /// Index 0 and the second slot of `Long`/`Double`.
    Vacant,
    Utf8(String),
    Integer(i32),
    Float(f32),
    /// `CONSTANT_Long` — dual-slot; the value backs `ldc2_w` and mod-owned
    /// `long` field defaults in the widened subset.
    Long(i64),
    /// `CONSTANT_Double` — dual-slot; the value backs `ldc2_w` and mod-owned
    /// `double` field defaults in the widened subset.
    Double(f64),
    Class {
        name_index: u16,
    },
    String {
        utf8_index: u16,
    },
    Methodref {
        class_index: u16,
        nat_index: u16,
    },
    InterfaceMethodref {
        class_index: u16,
        nat_index: u16,
    },
    /// `CONSTANT_Fieldref`: field access resolves through this only for
    /// mod-owned fields of the class under verification (JVMS §4.4.2).
    Fieldref {
        class_index: u16,
        nat_index: u16,
    },
    NameAndType {
        name_index: u16,
        descriptor_index: u16,
    },
    /// `CONSTANT_MethodHandle`: the reference kind plus the indexed
    /// `Methodref`/`InterfaceMethodref` it points to. The subset VM never
    /// executes through it, but class-level lambda bootstrap metadata uses
    /// it to identify the synthetic implementation method.
    MethodHandle {
        reference_kind: u8,
        reference_index: u16,
    },
    /// `CONSTANT_InvokeDynamic`: bootstrap table index plus call-site
    /// name-and-type.
    InvokeDynamic {
        bootstrap_method_attr_index: u16,
        nat_index: u16,
    },
    /// `CONSTANT_MethodType` (tag 16): descriptor UTF-8 index used by
    /// `LambdaMetafactory` bootstrap static arguments.
    MethodType {
        descriptor_index: u16,
    },
    /// Dynamic/Module/Package.
    Other,
}

#[derive(Clone, Debug)]
struct ConstantPool(Vec<CpEntry>);

impl ConstantPool {
    fn entry(&self, index: u16, ctx: &'static str) -> Result<&CpEntry, VmError> {
        self.0
            .get(usize::from(index))
            .ok_or(VmError::BadConstantPoolIndex(ctx))
    }

    fn utf8(&self, index: u16, ctx: &'static str) -> Result<&str, VmError> {
        match self.entry(index, ctx)? {
            CpEntry::Utf8(s) => Ok(s),
            _ => Err(VmError::BadConstantPoolTag(ctx)),
        }
    }

    fn class_name(&self, index: u16, ctx: &'static str) -> Result<&str, VmError> {
        match self.entry(index, ctx)? {
            CpEntry::Class { name_index } => self.utf8(*name_index, ctx),
            _ => Err(VmError::BadConstantPoolTag(ctx)),
        }
    }

    /// `(class_name, method_name, descriptor)` for a `Methodref` or
    /// `InterfaceMethodref` constant-pool slot.
    fn method_ref(&self, index: u16) -> Result<(&str, &str, &str), VmError> {
        let (class_index, nat_index) = match self.entry(index, "invoke target")? {
            CpEntry::Methodref {
                class_index,
                nat_index,
            }
            | CpEntry::InterfaceMethodref {
                class_index,
                nat_index,
            } => (*class_index, *nat_index),
            _ => {
                return Err(VmError::BadConstantPoolTag(
                    "invoke target is not a method reference",
                ))
            }
        };
        let class = self.class_name(class_index, "invoke owner class")?;
        let (name_index, descriptor_index) = match self.entry(nat_index, "invoke name_and_type")? {
            CpEntry::NameAndType {
                name_index,
                descriptor_index,
            } => (*name_index, *descriptor_index),
            _ => return Err(VmError::BadConstantPoolTag("invoke target name_and_type")),
        };
        let name = self.utf8(name_index, "invoke method name")?;
        let descriptor = self.utf8(descriptor_index, "invoke method descriptor")?;
        Ok((class, name, descriptor))
    }

    /// `(class_name, field_name, descriptor)` for a `Fieldref`
    /// constant-pool slot (JVMS §4.4.2). Used only by the mod-owned field
    /// gate, which additionally proves the owner is the class under
    /// verification.
    fn field_ref(&self, index: u16) -> Result<(&str, &str, &str), VmError> {
        let (class_index, nat_index) = match self.entry(index, "field target")? {
            CpEntry::Fieldref {
                class_index,
                nat_index,
            } => (*class_index, *nat_index),
            _ => {
                return Err(VmError::BadConstantPoolTag(
                    "field target is not a field reference",
                ))
            }
        };
        let class = self.class_name(class_index, "field owner class")?;
        let (name_index, descriptor_index) = match self.entry(nat_index, "field name_and_type")?
        {
            CpEntry::NameAndType {
                name_index,
                descriptor_index,
            } => (*name_index, *descriptor_index),
            _ => return Err(VmError::BadConstantPoolTag("field target name_and_type")),
        };
        let name = self.utf8(name_index, "field name")?;
        let descriptor = self.utf8(descriptor_index, "field descriptor")?;
        Ok((class, name, descriptor))
    }

    fn string_const(&self, index: u16, ctx: &'static str) -> Result<&str, VmError> {
        match self.entry(index, ctx)? {
            CpEntry::String { utf8_index } => self.utf8(*utf8_index, ctx),
            _ => Err(VmError::BadConstantPoolTag(ctx)),
        }
    }

    fn method_type(&self, index: u16, ctx: &'static str) -> Result<&str, VmError> {
        match self.entry(index, ctx)? {
            CpEntry::MethodType { descriptor_index } => self.utf8(*descriptor_index, ctx),
            _ => Err(VmError::BadConstantPoolTag(ctx)),
        }
    }

    fn method_handle(&self, index: u16, ctx: &'static str) -> Result<(u8, u16), VmError> {
        match self.entry(index, ctx)? {
            CpEntry::MethodHandle {
                reference_kind,
                reference_index,
            } => Ok((*reference_kind, *reference_index)),
            _ => Err(VmError::BadConstantPoolTag(ctx)),
        }
    }

    fn invoke_dynamic(&self, index: u16) -> Result<(u16, &str, &str), VmError> {
        let (bootstrap_index, nat_index) = match self.entry(index, "invokedynamic constant")? {
            CpEntry::InvokeDynamic {
                bootstrap_method_attr_index,
                nat_index,
            } => (*bootstrap_method_attr_index, *nat_index),
            _ => {
                return Err(VmError::BadConstantPoolTag(
                    "invokedynamic constant is not InvokeDynamic",
                ))
            }
        };
        let (name_index, descriptor_index) = match self.entry(nat_index, "indy name_and_type")? {
            CpEntry::NameAndType {
                name_index,
                descriptor_index,
            } => (*name_index, *descriptor_index),
            _ => return Err(VmError::BadConstantPoolTag("indy target name_and_type")),
        };
        let name = self.utf8(name_index, "indy call-site name")?;
        let descriptor = self.utf8(descriptor_index, "indy call-site descriptor")?;
        Ok((bootstrap_index, name, descriptor))
    }

    fn bootstrap_static_arg(&self, index: u16, at: usize) -> Result<String, VmError> {
        match self.entry(index, "StringConcatFactory static arg")? {
            CpEntry::String { utf8_index } => {
                Ok(self.utf8(*utf8_index, "concat static string")?.to_string())
            }
            CpEntry::Integer(v) => Ok(v.to_string()),
            CpEntry::Long(v) => Ok(v.to_string()),
            CpEntry::Float(v) => Ok(format_java_float(*v)),
            CpEntry::Double(v) => Ok(format_java_double(*v)),
            CpEntry::Class { name_index } => {
                let internal = self.utf8(*name_index, "concat static class")?;
                Ok(format!("class {}", internal.replace('/', ".")))
            }
            _ => Err(VmError::BadConstantKind {
                offset: at,
                ctx: "StringConcatFactory static constant",
            }),
        }
    }
}

/// Decode one `CONSTANT_Utf8` payload — modified UTF-8: `0xC0 0x80` is
/// NUL, supplementary characters arrive as paired UTF-16 surrogates,
/// and a bare `0x00` or broken continuation is a hard error.
fn mutf8_decode(bytes: &[u8]) -> Result<String, VmError> {
    let mut units = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == 0 {
            return Err(VmError::InvalidUtf8);
        } else if b < 0x80 {
            units.push(u16::from(b));
            i += 1;
        } else if b >> 5 == 0b110 {
            let Some(&b2) = bytes.get(i + 1) else {
                return Err(VmError::InvalidUtf8);
            };
            if b2 & 0xC0 != 0x80 {
                return Err(VmError::InvalidUtf8);
            }
            units.push((u16::from(b & 0x1F) << 6) | u16::from(b2 & 0x3F));
            i += 2;
        } else if b >> 4 == 0b1110 {
            let (Some(&b2), Some(&b3)) = (bytes.get(i + 1), bytes.get(i + 2)) else {
                return Err(VmError::InvalidUtf8);
            };
            if b2 & 0xC0 != 0x80 || b3 & 0xC0 != 0x80 {
                return Err(VmError::InvalidUtf8);
            }
            units.push(
                (u16::from(b & 0x0F) << 12) | (u16::from(b2 & 0x3F) << 6) | u16::from(b3 & 0x3F),
            );
            i += 3;
        } else {
            return Err(VmError::InvalidUtf8);
        }
    }
    String::from_utf16(&units).map_err(|_| VmError::InvalidUtf8)
}

fn read_constant_pool(r: &mut Cursor<'_>, count: u16) -> Result<ConstantPool, VmError> {
    let mut entries = Vec::with_capacity(usize::from(count).min(MAX_CONSTANT_POOL));
    entries.push(CpEntry::Vacant);
    let mut index = 1u32;
    while index < u32::from(count) {
        let tag = r.u1("constant pool tag")?;
        let entry = match tag {
            1 => {
                let len = usize::from(r.u2("CONSTANT_Utf8 length")?);
                CpEntry::Utf8(mutf8_decode(r.take(len, "CONSTANT_Utf8 bytes")?)?)
            }
            3 => CpEntry::Integer(r.u4("CONSTANT_Integer")? as i32),
            4 => CpEntry::Float(f32::from_bits(r.u4("CONSTANT_Float")?)),
            5 => CpEntry::Long(i64::from_be_bytes(
                r.take(8, "CONSTANT_Long")?
                    .try_into()
                    .map_err(|_| VmError::Truncated("CONSTANT_Long"))?,
            )),
            6 => CpEntry::Double(f64::from_bits(u64::from_be_bytes(
                r.take(8, "CONSTANT_Double")?
                    .try_into()
                    .map_err(|_| VmError::Truncated("CONSTANT_Double"))?,
            ))),
            7 => CpEntry::Class {
                name_index: r.u2("CONSTANT_Class name_index")?,
            },
            8 => CpEntry::String {
                utf8_index: r.u2("CONSTANT_String string_index")?,
            },
            9 => CpEntry::Fieldref {
                class_index: r.u2("CONSTANT_Fieldref class_index")?,
                nat_index: r.u2("CONSTANT_Fieldref name_and_type_index")?,
            },
            10 => CpEntry::Methodref {
                class_index: r.u2("CONSTANT_Methodref class_index")?,
                nat_index: r.u2("CONSTANT_Methodref name_and_type_index")?,
            },
            11 => CpEntry::InterfaceMethodref {
                class_index: r.u2("CONSTANT_InterfaceMethodref class_index")?,
                nat_index: r.u2("CONSTANT_InterfaceMethodref name_and_type_index")?,
            },
            12 => CpEntry::NameAndType {
                name_index: r.u2("CONSTANT_NameAndType name_index")?,
                descriptor_index: r.u2("CONSTANT_NameAndType descriptor_index")?,
            },
            15 => {
                let reference_kind = r.u1("CONSTANT_MethodHandle reference_kind")?;
                let reference_index = r.u2("CONSTANT_MethodHandle reference_index")?;
                CpEntry::MethodHandle {
                    reference_kind,
                    reference_index,
                }
            }
            16 => CpEntry::MethodType {
                descriptor_index: r.u2("CONSTANT_MethodType descriptor_index")?,
            },
            19 | 20 => {
                r.skip(2, "CONSTANT_Module/Package")?;
                CpEntry::Other
            }
            17 => {
                r.skip(4, "CONSTANT_Dynamic")?;
                CpEntry::Other
            }
            18 => {
                let bootstrap_method_attr_index =
                    r.u2("CONSTANT_InvokeDynamic bootstrap_method_attr_index")?;
                let nat_index = r.u2("CONSTANT_InvokeDynamic name_and_type_index")?;
                CpEntry::InvokeDynamic {
                    bootstrap_method_attr_index,
                    nat_index,
                }
            }
            other => return Err(VmError::UnsupportedConstantPoolTag(other)),
        };
        entries.push(entry);
        index += 1;
        if matches!(
            entries.last(),
            Some(CpEntry::Long(_) | CpEntry::Double(_))
        ) {
            // Long and Double occupy two constant-pool slots each.
            entries.push(CpEntry::Vacant);
            index += 1;
        }
    }
    Ok(ConstantPool(entries))
}

/// One `Code.exception_table` entry (JVMS §4.7.3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedExceptionHandler {
    /// Inclusive start bytecode offset.
    pub start_pc: u16,
    /// Exclusive end bytecode offset.
    pub end_pc: u16,
    /// Handler entry bytecode offset.
    pub handler_pc: u16,
    /// Caught exception internal class name, or `None` for catch-all (`finally`).
    pub catch_type: Option<String>,
}

/// One parsed method's `Code` attribute payload.
#[derive(Clone, Debug, PartialEq)]
pub struct ParsedMethod {
    /// Method name (`CONSTANT_Utf8` at `name_index`).
    pub name: String,
    /// Method descriptor, e.g. `(Lmegu/api/Event;)V`.
    pub descriptor: String,
    /// `access_flags` — `ACC_STATIC` etc. Informational: the subset
    /// executes instance and static methods identically, seeding locals
    /// from `args` either way.
    pub access_flags: u16,
    /// Declared `max_stack` from the `Code` attribute.
    pub max_stack: u16,
    /// Declared `max_locals` from the `Code` attribute.
    pub max_locals: u16,
    /// Raw `code` bytes.
    pub code: Vec<u8>,
    /// Parsed `Code.exception_table` handlers in declaration order.
    pub exception_table: Vec<ParsedExceptionHandler>,
}

/// One `BootstrapMethods` table entry: the bootstrap method handle plus
/// its static constant-pool arguments. Java lambda bootstraps place the
/// implementation `MethodHandle` in argument slot 1.
#[derive(Clone, Debug)]
struct BootstrapMethod {
    bootstrap_method_ref: u16,
    arguments: Vec<u16>,
}

/// The implementation method a lambda `invokedynamic` bootstraps to,
/// when that target is present in the same parsed class.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LambdaImplementation {
    /// Synthetic implementation method name (commonly `lambda$...`).
    pub name: String,
    /// Synthetic implementation method descriptor.
    pub descriptor: String,
}

/// Constant-pool data resolved for one `invokedynamic` call site.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvokeDynamicReference {
    /// Call-site name from the `NameAndType`.
    pub name: String,
    /// Call-site descriptor from the `NameAndType`.
    pub descriptor: String,
    /// Same-class lambda implementation method, when the bootstrap table
    /// exposes one through the standard Java lambda metafactory shape.
    pub lambda_implementation: Option<LambdaImplementation>,
}

/// The methods of one parsed `.class`, plus everything the verifier
/// needs to resolve their constant-pool references.
#[derive(Clone, Debug)]
pub struct ParsedClassMethods {
    /// Internal name of this class (`this_class`).
    pub class_name: String,
    /// Internal name of the direct superclass (`super_class`). Empty for
    /// `java/lang/Object`, whose `super_class` index is 0 (JVMS §4.1).
    pub super_class: String,
    /// Every `method_info` that carried a `Code` attribute. A method
    /// listed here always has code; abstract/native methods are omitted
    /// (verification reports [`VmError::MethodNotFound`] for them).
    pub methods: Vec<ParsedMethod>,
    cp: ConstantPool,
    bootstrap_methods: Vec<BootstrapMethod>,
}

impl ParsedClassMethods {
    /// Resolve a `CONSTANT_Class` index to its internal class name.
    pub fn resolve_class_name(&self, index: u16) -> Result<String, VmError> {
        Ok(self.cp.class_name(index, "class reference")?.to_string())
    }

    /// Resolve the constant loaded by `ldc`/`ldc_w` for int, float, and
    /// string constants. Other loadable kinds fail closed, matching the
    /// subset VM's reflective-literal rejection boundary.
    pub fn resolve_ldc_constant(&self, index: u16) -> Result<LdcConst, VmError> {
        match self.cp.entry(index, "ldc constant")? {
            CpEntry::Integer(v) => Ok(LdcConst::Int(*v)),
            CpEntry::Float(v) => Ok(LdcConst::Float(*v)),
            CpEntry::String { utf8_index } => Ok(LdcConst::Str(
                self.cp.utf8(*utf8_index, "ldc string")?.to_string(),
            )),
            _ => Err(VmError::BadConstantPoolTag(
                "ldc constant is not int/float/string",
            )),
        }
    }

    /// Resolve a `Methodref`/`InterfaceMethodref` constant-pool index to
    /// `(owner_class, method_name, method_descriptor)`.
    pub fn resolve_method_reference(
        &self,
        index: u16,
    ) -> Result<(String, String, String), VmError> {
        let (class, name, descriptor) = self.cp.method_ref(index)?;
        Ok((class.to_string(), name.to_string(), descriptor.to_string()))
    }

    /// Resolve the constant loaded by `ldc2_w` (`CONSTANT_Long` or
    /// `CONSTANT_Double`, the only two loadable dual-slot kinds).
    pub fn resolve_ldc2_constant(&self, index: u16) -> Result<Ldc2Const, VmError> {
        match self.cp.entry(index, "ldc2_w constant")? {
            CpEntry::Long(v) => Ok(Ldc2Const::Long(*v)),
            CpEntry::Double(v) => Ok(Ldc2Const::Double(*v)),
            _ => Err(VmError::BadConstantPoolTag(
                "ldc2_w constant is not long/double",
            )),
        }
    }

    /// Resolve a `Fieldref` constant-pool index to
    /// `(owner_class, field_name, field_descriptor)`.
    pub fn resolve_field_reference(
        &self,
        index: u16,
    ) -> Result<(String, String, String), VmError> {
        let (class, name, descriptor) = self.cp.field_ref(index)?;
        Ok((class.to_string(), name.to_string(), descriptor.to_string()))
    }

    /// The parsed `Code` of `(name, descriptor)` when the class declares
    /// it with code.
    pub fn method(&self, name: &str, descriptor: &str) -> Option<&ParsedMethod> {
        self.methods
            .iter()
            .find(|m| m.name == name && m.descriptor == descriptor)
    }

    /// The first parsed method with `name` (any descriptor) — used by
    /// static extractors that only know the vanilla method name.
    pub fn method_named(&self, name: &str) -> Option<&ParsedMethod> {
        self.methods.iter().find(|m| m.name == name)
    }

    /// Resolve one `CONSTANT_InvokeDynamic` call site. When the class has
    /// a `BootstrapMethods` attribute in the shape emitted by `javac` for
    /// a lambda, this also resolves the synthetic implementation method
    /// through bootstrap argument slot 1's `MethodHandle`.
    pub fn resolve_invoke_dynamic(&self, index: u16) -> Result<InvokeDynamicReference, VmError> {
        let (bootstrap_index, nat_index) = match self.cp.entry(index, "invokedynamic constant")? {
            CpEntry::InvokeDynamic {
                bootstrap_method_attr_index,
                nat_index,
            } => (*bootstrap_method_attr_index, *nat_index),
            _ => {
                return Err(VmError::BadConstantPoolTag(
                    "invokedynamic constant is not InvokeDynamic",
                ))
            }
        };
        let (name_index, descriptor_index) = match self.cp.entry(nat_index, "indy name_and_type")? {
            CpEntry::NameAndType {
                name_index,
                descriptor_index,
            } => (*name_index, *descriptor_index),
            _ => return Err(VmError::BadConstantPoolTag("indy target name_and_type")),
        };
        let name = self.cp.utf8(name_index, "indy call-site name")?.to_string();
        let descriptor = self
            .cp
            .utf8(descriptor_index, "indy call-site descriptor")?
            .to_string();

        let mut lambda_implementation = None;
        if let Some(bootstrap) = self.bootstrap_methods.get(usize::from(bootstrap_index)) {
            match self
                .cp
                .entry(bootstrap.bootstrap_method_ref, "bootstrap method handle")?
            {
                CpEntry::MethodHandle { .. } => {}
                _ => {
                    return Err(VmError::BadConstantPoolTag(
                        "bootstrap method is not a MethodHandle",
                    ))
                }
            }
            let mut handles = bootstrap.arguments.iter().skip(1);
            if let Some(handle_index) = handles.next() {
                if let CpEntry::MethodHandle {
                    reference_kind,
                    reference_index,
                } = self
                    .cp
                    .entry(*handle_index, "lambda implementation handle")?
                {
                    if (5..=9).contains(reference_kind) {
                        if let Ok((owner, method_name, method_descriptor)) =
                            self.cp.method_ref(*reference_index)
                        {
                            if owner == self.class_name
                                && self.methods.iter().any(|method| {
                                    method.name == method_name
                                        && method.descriptor == method_descriptor
                                })
                            {
                                lambda_implementation = Some(LambdaImplementation {
                                    name: method_name.to_string(),
                                    descriptor: method_descriptor.to_string(),
                                });
                            }
                        }
                    }
                }
            }
        }

        Ok(InvokeDynamicReference {
            name,
            descriptor,
            lambda_implementation,
        })
    }
}

/// Skip an `attribute_info` table (fields, `Exceptions`, etc.) by
/// declared lengths — bounded by [`MAX_ATTRIBUTES`] per table.
fn skip_attributes(r: &mut Cursor<'_>, what: &'static str) -> Result<(), VmError> {
    let count = usize::from(r.u2("attributes_count")?);
    if count > MAX_ATTRIBUTES {
        return Err(VmError::LimitExceeded(what));
    }
    for _ in 0..count {
        r.skip(2, "attribute_name_index")?;
        let len = r.u4("attribute_length")? as usize;
        r.skip(len, "attribute payload")?;
    }
    Ok(())
}

/// Parse one JVM `.class` file (JVMS §4) into [`ParsedClassMethods`].
///
/// Full structural parse — constant pool (all standard tags, dual-slot
/// `Long`/`Double`), `this_class`, fields, and every `method_info`'s
/// `Code` attribute (`max_stack`, `max_locals`, raw `code` bytes). Any
/// other attribute is skipped by declared length. Fail closed on bad
/// magic, truncation, oversized counts, and malformed UTF-8.
pub fn parse_class_methods(bytes: &[u8]) -> Result<ParsedClassMethods, VmError> {
    let mut r = Cursor::new(bytes);
    if r.u4("magic")? != 0xCAFE_BABE {
        return Err(VmError::BadMagic);
    }
    let _minor = r.u2("minor_version")?;
    let _major = r.u2("major_version")?;
    let cp_count = r.u2("constant_pool_count")?;
    if cp_count == 0 {
        return Err(VmError::Malformed("empty constant pool"));
    }
    if usize::from(cp_count) > MAX_CONSTANT_POOL {
        return Err(VmError::LimitExceeded("constant_pool_count"));
    }
    let cp = read_constant_pool(&mut r, cp_count)?;

    let _access_flags = r.u2("access_flags")?;
    let class_name = cp
        .class_name(r.u2("this_class")?, "this_class")?
        .to_string();
    let super_index = r.u2("super_class")?;
    let super_class = if super_index == 0 {
        // Only `java/lang/Object` has a zero `super_class` index.
        String::new()
    } else {
        cp.class_name(super_index, "super_class")?.to_string()
    };
    let interfaces = usize::from(r.u2("interfaces_count")?);
    if interfaces > MAX_INTERFACES {
        return Err(VmError::LimitExceeded("interfaces_count"));
    }
    r.skip(
        interfaces
            .checked_mul(2)
            .ok_or(VmError::Malformed("interfaces overflow"))?,
        "interfaces",
    )?;

    let fields = usize::from(r.u2("fields_count")?);
    if fields > MAX_FIELDS {
        return Err(VmError::LimitExceeded("fields_count"));
    }
    for _ in 0..fields {
        r.skip(6, "field_info")?;
        skip_attributes(&mut r, "field attributes_count")?;
    }

    let methods_count = usize::from(r.u2("methods_count")?);
    if methods_count > MAX_METHODS {
        return Err(VmError::LimitExceeded("methods_count"));
    }
    let mut methods = Vec::with_capacity(methods_count.min(64));
    for _ in 0..methods_count {
        let access_flags = r.u2("method access_flags")?;
        let name = cp
            .utf8(r.u2("method name_index")?, "method name")?
            .to_string();
        let descriptor = cp
            .utf8(r.u2("method descriptor_index")?, "method descriptor")?
            .to_string();
        let attr_count = usize::from(r.u2("method attributes_count")?);
        if attr_count > MAX_ATTRIBUTES {
            return Err(VmError::LimitExceeded("method attributes_count"));
        }
        let mut code: Option<(u16, u16, Vec<u8>, Vec<ParsedExceptionHandler>)> = None;
        for _ in 0..attr_count {
            let attr_name = cp.utf8(r.u2("attribute_name_index")?, "attribute name")?;
            let len = r.u4("attribute_length")? as usize;
            let payload = r.take(len, "method attribute payload")?;
            if attr_name != "Code" {
                continue;
            }
            if code.is_some() {
                return Err(VmError::Malformed("duplicate Code attribute"));
            }
            let mut c = Cursor::new(payload);
            let max_stack = c.u2("Code.max_stack")?;
            let max_locals = c.u2("Code.max_locals")?;
            let code_length = c.u4("Code.code_length")? as usize;
            if code_length == 0 {
                return Err(VmError::Malformed("empty Code.code"));
            }
            let code_bytes = c.take(code_length, "Code.code")?.to_vec();
            let exn_count = usize::from(c.u2("Code.exception_table_length")?);
            if exn_count > MAX_ATTRIBUTES {
                return Err(VmError::LimitExceeded("Code exception_table_length"));
            }
            let mut exception_table = Vec::with_capacity(exn_count.min(16));
            for _ in 0..exn_count {
                let start_pc = c.u2("Code.exception_table.start_pc")?;
                let end_pc = c.u2("Code.exception_table.end_pc")?;
                let handler_pc = c.u2("Code.exception_table.handler_pc")?;
                let catch_type_idx = c.u2("Code.exception_table.catch_type")?;
                let catch_type = if catch_type_idx == 0 {
                    None
                } else {
                    Some(
                        cp.class_name(catch_type_idx, "exception_table catch_type")?
                            .to_string(),
                    )
                };
                exception_table.push(ParsedExceptionHandler {
                    start_pc,
                    end_pc,
                    handler_pc,
                    catch_type,
                });
            }
            let nested = usize::from(c.u2("Code.attributes_count")?);
            if nested > MAX_ATTRIBUTES {
                return Err(VmError::LimitExceeded("Code attributes_count"));
            }
            for _ in 0..nested {
                c.skip(2, "Code attribute name_index")?;
                let alen = c.u4("Code attribute_length")? as usize;
                c.skip(alen, "Code attribute payload")?;
            }
            if c.pos != payload.len() {
                return Err(VmError::Malformed("trailing bytes in Code attribute"));
            }
            code = Some((max_stack, max_locals, code_bytes, exception_table));
        }
        if let Some((max_stack, max_locals, code_bytes, exception_table)) = code {
            methods.push(ParsedMethod {
                name,
                descriptor,
                access_flags,
                max_stack,
                max_locals,
                code: code_bytes,
                exception_table,
            });
        }
    }

    let class_attr_count = usize::from(r.u2("class attributes_count")?);
    if class_attr_count > MAX_ATTRIBUTES {
        return Err(VmError::LimitExceeded("class attributes_count"));
    }
    let mut bootstrap_methods = Vec::new();
    for _ in 0..class_attr_count {
        let attr_name = cp.utf8(r.u2("attribute_name_index")?, "attribute name")?;
        let len = r.u4("attribute_length")? as usize;
        let payload = r.take(len, "class attribute payload")?;
        if attr_name != "BootstrapMethods" {
            continue;
        }
        if !bootstrap_methods.is_empty() {
            return Err(VmError::Malformed("duplicate BootstrapMethods attribute"));
        }
        let mut b = Cursor::new(payload);
        let count = usize::from(b.u2("BootstrapMethods num_bootstrap_methods")?);
        if count > MAX_ATTRIBUTES {
            return Err(VmError::LimitExceeded("BootstrapMethods count"));
        }
        for _ in 0..count {
            let bootstrap_method_ref = b.u2("bootstrap_method_ref")?;
            let argument_count = usize::from(b.u2("num_bootstrap_arguments")?);
            if argument_count > MAX_ATTRIBUTES {
                return Err(VmError::LimitExceeded("bootstrap argument count"));
            }
            let mut arguments = Vec::with_capacity(argument_count.min(16));
            for _ in 0..argument_count {
                arguments.push(b.u2("bootstrap argument")?);
            }
            bootstrap_methods.push(BootstrapMethod {
                bootstrap_method_ref,
                arguments,
            });
        }
        if b.pos != payload.len() {
            return Err(VmError::Malformed(
                "trailing bytes in BootstrapMethods attribute",
            ));
        }
    }
    if r.pos != bytes.len() {
        return Err(VmError::Malformed("trailing bytes after class file"));
    }
    Ok(ParsedClassMethods {
        class_name,
        super_class,
        methods,
        cp,
        bootstrap_methods,
    })
}

// ---------------------------------------------------------------------------
// Instruction decode & static verifier
// ---------------------------------------------------------------------------

/// A `ldc`-loadable constant (subset: `CONSTANT_Integer`/`Float`/`String`
/// only — `ldc` of a `Class` literal is reflection and stays out).
#[derive(Clone, Debug, PartialEq)]
pub enum LdcConst {
    Int(i32),
    Float(f32),
    Str(String),
}

/// A `ldc2_w`-loadable constant (subset: `CONSTANT_Long`/`Double`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ldc2Const {
    Long(i64),
    Double(f64),
}

impl Ldc2Const {
    /// The value shape this constant pushes.
    pub fn value_type(self) -> WideType {
        match self {
            Self::Long(_) => WideType::Long,
            Self::Double(_) => WideType::Double,
        }
    }
}

/// Comparison operators for the `if*` family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Ge,
    Gt,
    Le,
}

/// One field reference the widened verifier accepted: always a field
/// declared by the class under verification (mod-owned state such as a
/// cooldown counter, machine progress, or boss phase) with a supported
/// scalar descriptor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModFieldRef {
    /// Internal name of the declaring (mod-owned) class.
    pub class: String,
    /// Field name.
    pub name: String,
    /// Field descriptor (`I`, `J`, `D`, ...).
    pub descriptor: String,
    /// Value shape implied by [`Self::descriptor`].
    pub value_type: WideType,
}

impl ModFieldRef {
    /// Stable `class#name` display used by operator diagnostics.
    pub fn display_name(&self) -> String {
        format!("{}#{}", self.class, self.name)
    }
}

/// One verified instruction. Branch targets are stored as indexes into
/// [`VerifiedMethod::insns`]; the verifier has already proven each one
/// lands on an instruction boundary inside the code array.
///
/// The `L*`/`D*`/switch/field variants are reachable only through
/// [`verify_wide_method`]; [`verify_subset_method`] keeps rejecting the
/// corresponding opcodes, so the historical narrow verifier contract is
/// unchanged.
/// One dynamic argument kind to `java/lang/invoke/StringConcatFactory`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StringConcatArg {
    Boolean,
    Byte,
    Char,
    Short,
    Int,
    Long,
    Float,
    Double,
    String,
    Ref,
}

impl StringConcatArg {
    fn wide_type(self) -> WideType {
        match self {
            Self::Boolean | Self::Byte | Self::Char | Self::Short | Self::Int => WideType::Int,
            Self::Long => WideType::Long,
            Self::Float => WideType::Float,
            Self::Double => WideType::Double,
            Self::String => WideType::Str,
            Self::Ref => WideType::Ref,
        }
    }

    fn slot_width(self) -> usize {
        self.wide_type().slot_width()
    }
}

/// Which `java/lang/runtime/ObjectMethods.bootstrap` method a Java `record`
/// synthesized.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RecordMethodOp {
    ToString,
    HashCode,
    Equals,
}

fn format_java_float(value: f32) -> String {
    if value.is_nan() {
        "NaN".to_string()
    } else if value == f32::INFINITY {
        "Infinity".to_string()
    } else if value == f32::NEG_INFINITY {
        "-Infinity".to_string()
    } else if value.fract() == 0.0 && value.abs() < 1e7 {
        format!("{value:.1}")
    } else {
        format!("{value}")
    }
}

fn format_java_double(value: f64) -> String {
    if value.is_nan() {
        "NaN".to_string()
    } else if value == f64::INFINITY {
        "Infinity".to_string()
    } else if value == f64::NEG_INFINITY {
        "-Infinity".to_string()
    } else if value.fract() == 0.0 && value.abs() < 1e7 {
        format!("{value:.1}")
    } else {
        format!("{value}")
    }
}

fn strip_array_base_class(descriptor_or_internal: &str) -> Option<&str> {
    let stripped = descriptor_or_internal.trim_start_matches('[');
    if stripped.len() == descriptor_or_internal.len() {
        return Some(descriptor_or_internal);
    }
    stripped.strip_prefix('L').and_then(|s| s.strip_suffix(';'))
}

fn parse_concat_params(descriptor: &str) -> Option<Vec<StringConcatArg>> {
    let bytes = descriptor.as_bytes();
    if bytes.first() != Some(&b'(') {
        return None;
    }
    let mut pos = 1usize;
    let mut params = Vec::new();
    while pos < bytes.len() {
        match bytes[pos] {
            b')' => {
                pos += 1;
                break;
            }
            b'Z' => {
                pos += 1;
                params.push(StringConcatArg::Boolean);
            }
            b'B' => {
                pos += 1;
                params.push(StringConcatArg::Byte);
            }
            b'C' => {
                pos += 1;
                params.push(StringConcatArg::Char);
            }
            b'S' => {
                pos += 1;
                params.push(StringConcatArg::Short);
            }
            b'I' => {
                pos += 1;
                params.push(StringConcatArg::Int);
            }
            b'J' => {
                pos += 1;
                params.push(StringConcatArg::Long);
            }
            b'F' => {
                pos += 1;
                params.push(StringConcatArg::Float);
            }
            b'D' => {
                pos += 1;
                params.push(StringConcatArg::Double);
            }
            b'L' => {
                let start = pos + 1;
                let end = descriptor[start..].find(';')? + start;
                let cls = &descriptor[start..end];
                pos = end + 1;
                if cls == "java/lang/String" {
                    params.push(StringConcatArg::String);
                } else {
                    params.push(StringConcatArg::Ref);
                }
            }
            b'[' => {
                while pos < bytes.len() && bytes[pos] == b'[' {
                    pos += 1;
                }
                match *bytes.get(pos)? {
                    b'Z' | b'B' | b'C' | b'S' | b'I' | b'J' | b'F' | b'D' => pos += 1,
                    b'L' => {
                        let end = descriptor[pos + 1..].find(';')? + pos + 1;
                        pos = end + 1;
                    }
                    _ => return None,
                }
                params.push(StringConcatArg::Ref);
            }
            _ => return None,
        }
        if params.len() > 255 {
            return None;
        }
    }
    if &descriptor[pos..] != "Ljava/lang/String;" {
        return None;
    }
    Some(params)
}

fn parse_return_class(descriptor: &str) -> Option<&str> {
    let close = descriptor.find(')')?;
    let ret = &descriptor[close + 1..];
    ret.strip_prefix('L').and_then(|s| s.strip_suffix(';'))
}

/// Pure JDK functional-interface SAM signatures dispatchable on a hook-local
/// `ArenaPayload::Lambda` handle.
fn is_allowlisted_sam_method(class: &str, name: &str, descriptor: &str) -> bool {
    matches!(
        (class, name, descriptor),
        ("java/lang/Runnable", "run", "()V")
            | ("java/util/function/Supplier", "get", "()Ljava/lang/Object;")
            | ("java/util/function/IntSupplier", "getAsInt", "()I")
            | ("java/util/function/LongSupplier", "getAsLong", "()J")
            | ("java/util/function/DoubleSupplier", "getAsDouble", "()D")
            | ("java/util/function/BooleanSupplier", "getAsBoolean", "()Z")
            | ("java/util/function/Consumer", "accept", "(Ljava/lang/Object;)V")
            | ("java/util/function/IntConsumer", "accept", "(I)V")
            | ("java/util/function/LongConsumer", "accept", "(J)V")
            | ("java/util/function/DoubleConsumer", "accept", "(D)V")
            | ("java/util/function/Predicate", "test", "(Ljava/lang/Object;)Z")
            | ("java/util/function/IntPredicate", "test", "(I)Z")
            | ("java/util/function/LongPredicate", "test", "(J)Z")
            | ("java/util/function/DoublePredicate", "test", "(D)Z")
            | ("java/util/function/Function", "apply", "(Ljava/lang/Object;)Ljava/lang/Object;")
            | ("java/util/function/UnaryOperator", "apply", "(Ljava/lang/Object;)Ljava/lang/Object;")
            | ("java/util/function/IntUnaryOperator", "applyAsInt", "(I)I")
            | ("java/util/function/LongUnaryOperator", "applyAsLong", "(J)J")
            | ("java/util/function/DoubleUnaryOperator", "applyAsDouble", "(D)D")
            | ("java/util/function/IntBinaryOperator", "applyAsInt", "(II)I")
            | ("java/util/function/IntFunction", "apply", "(I)Ljava/lang/Object;")
            | ("java/util/function/ToIntFunction", "applyAsInt", "(Ljava/lang/Object;)I")
            | ("java/util/function/ToLongFunction", "applyAsLong", "(Ljava/lang/Object;)J")
            | ("java/util/function/ToDoubleFunction", "applyAsDouble", "(Ljava/lang/Object;)D")
            | ("java/util/function/BiConsumer", "accept", "(Ljava/lang/Object;Ljava/lang/Object;)V")
            | ("java/util/function/BiPredicate", "test", "(Ljava/lang/Object;Ljava/lang/Object;)Z")
            | ("java/util/function/BiFunction", "apply", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;")
            | ("java/util/function/BinaryOperator", "apply", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;")
            | ("java/util/Comparator", "compare", "(Ljava/lang/Object;Ljava/lang/Object;)I")
    )
}

/// Method-level pure, side-effect-free JDK/Kotlin intrinsics executed wholly
/// inside the hook-local arena (no blanket class allowlist — e.g.
/// `Integer.getInteger(String)` system-property lookups remain rejected).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PureJdkOp {
    ObjectsRequireNonNull,
    ObjectsRequireNonNullMsg,
    ObjectsEquals,
    ObjectsIsNull,
    ObjectsNonNull,
    ObjectsHashCode,
    ObjectsToString,
    ObjectsToStringDefault,
    ObjectEquals,
    ObjectHashCode,
    ObjectToString,
    KotlinCheckNotNull,
    KotlinCheckNotNull1,
    BoxBoolean,
    UnboxBoolean,
    BooleanParseBoolean,
    BoxByte,
    UnboxByte,
    BoxShort,
    UnboxShort,
    BoxChar,
    UnboxChar,
    BoxInt,
    UnboxInt,
    IntCompare,
    IntParseInt,
    IntToString,
    BoxLong,
    UnboxLong,
    LongCompare,
    LongParseLong,
    LongToString,
    BoxFloat,
    UnboxFloat,
    FloatIsNaN,
    FloatIsFinite,
    FloatCompare,
    FloatParseFloat,
    BoxDouble,
    UnboxDouble,
    DoubleIsNaN,
    DoubleIsFinite,
    DoubleCompare,
    DoubleParseDouble,
    StringLength,
    StringIsEmpty,
    StringEquals,
    StringEqualsIgnoreCase,
    StringStartsWith,
    StringEndsWith,
    StringContains,
    StringConcat,
    StringValueOf(StringConcatArg),
    StringToLowerCase,
    StringToUpperCase,
    StringTrim,
    StringStrip,
    StringSubstring1,
    StringSubstring2,
    StringCharAt,
    StringIndexOfChar,
    StringIndexOfStr,
    StringLastIndexOfChar,
    StringLastIndexOfStr,
    StringReplaceChar,
    StringReplaceSeq,
    StringCompareTo,
    StringHashCode,
    StringToString,
    // Hook-local bounded Collections / List / Set / Map / Iterator / Entry
    CollectionAdd,
    ListAddAt,
    CollectionAddAll,
    ListGet,
    ListSet,
    ListRemoveIndex,
    CollectionRemoveObj,
    CollectionSize,
    CollectionIsEmpty,
    CollectionContains,
    ListIndexOf,
    ListLastIndexOf,
    CollectionClear,
    IterableIterator,
    CollectionToArray,
    CollectionToArrayTyped,
    ListSubList,
    ListOf(u8),
    ListOfArray,
    ListCopyOf,
    IteratorHasNext,
    IteratorNext,
    IteratorRemove,
    MapPut,
    MapPutIfAbsent,
    MapPutAll,
    MapGet,
    MapGetOrDefault,
    MapRemove,
    MapContainsKey,
    MapContainsValue,
    MapKeySet,
    MapValues,
    MapEntrySet,
    MapOfPairs(u8),
    MapCopyOf,
    MapEntryGetKey,
    MapEntryGetValue,
    SetOf(u8),
    SetOfArray,
    SetCopyOf,
    CollectionsEmptyList,
    CollectionsEmptySet,
    CollectionsEmptyMap,
    CollectionsSingletonList,
    CollectionsSingleton,
    CollectionsSingletonMap,
    CollectionsUnmodifiableCopy,
    CollectionsReverse,
    ArraysAsList,
    ArraysCopyOfRef,
    ArraysCopyOfInt,
    ArraysEqualsInt,
    ArraysEqualsObj,
    ArraysFillInt,
    ArraysFillObj,
    // Hook-local bounded StringBuilder
    StringBuilderAppend(StringConcatArg),
    StringBuilderToString,
    StringBuilderLength,
    StringBuilderIsEmpty,
    StringBuilderSetLength,
    // Hook-local Optional
    OptionalEmpty,
    OptionalOf,
    OptionalOfNullable,
    OptionalIsPresent,
    OptionalIsEmpty,
    OptionalGet,
    OptionalOrElse,
    // Hook-local Enum
    EnumName,
    EnumOrdinal,
    EnumCompareTo,
    // Hook-local Throwable / Exception accessors
    ThrowableGetMessage,
    ThrowableGetCause,
    // Non-reflective ClassToken / Enum.valueOf / EnumSet / String.format
    ObjectGetClass,
    ClassGetName,
    ClassGetSimpleName,
    ClassIsInstance,
    ClassCast,
    ClassIsAssignableFrom,
    ClassIsEnum,
    ClassIsPrimitive,
    ClassGetEnumConstants,
    EnumValueOf,
    EnumSetNoneOf,
    EnumSetAllOf,
    EnumSetOf(u8),
    EnumSetOfVarargs,
    EnumSetCopyOf,
    EnumSetComplementOf,
    StringFormat2,
    StringFormatLocale,
    StringFormatted,
    StringToLowerCaseLocale,
    StringToUpperCaseLocale,
    // Hook-local bounded Stream / IntStream / Collectors / Comparator / Lambda collection & Optional ops
    CollectionStream,
    StreamEmpty,
    StreamOf1,
    StreamOfArray,
    StreamOfNullable,
    StreamConcat,
    ArraysStreamObj,
    ArraysStreamInt,
    IntStreamEmpty,
    IntStreamOfArray,
    IntStreamRange,
    IntStreamRangeClosed,
    StreamMap,
    StreamFilter,
    StreamFlatMap,
    StreamPeek,
    StreamDistinct,
    StreamLimit,
    StreamSkip,
    StreamSorted0,
    StreamSorted1,
    StreamMapToInt,
    StreamToList,
    StreamCollect,
    StreamForEach,
    StreamFindFirst,
    StreamAnyMatch,
    StreamAllMatch,
    StreamNoneMatch,
    StreamCount,
    StreamToArray0,
    StreamToArrayTyped,
    StreamReduce1,
    StreamReduce2,
    StreamMinMax(bool),
    IntStreamMap,
    IntStreamFilter,
    IntStreamBoxed,
    IntStreamMapToObj,
    IntStreamSum,
    IntStreamCount,
    IntStreamToArray,
    IntStreamAnyMatch,
    IntStreamAllMatch,
    IntStreamNoneMatch,
    IntStreamForEach,
    CollectorsToList,
    CollectorsToUnmodifiableList,
    CollectorsToSet,
    CollectorsToUnmodifiableSet,
    CollectorsJoining0,
    CollectorsJoining1,
    CollectorsJoining3,
    CollectorsToMap2,
    CollectorsToMap3,
    CollectorsCounting,
    ComparatorNaturalOrder,
    ComparatorReverseOrder,
    ComparatorComparing,
    ComparatorComparingInt,
    ComparatorReversed,
    OptionalMap,
    OptionalFilter,
    OptionalFlatMap,
    OptionalIfPresent,
    OptionalIfPresentOrElse,
    OptionalOrElseGet,
    OptionalOrElseThrow0,
    OptionalOrElseThrow1,
    OptionalStream,
    IterableForEach,
    CollectionRemoveIf,
    ListSort,
    MapForEach,
    MapComputeIfAbsent,
    MapMerge,
    // Hook-local pure Logger sink (SLF4J / Log4j / Mojang LogUtils)
    Slf4jGetLogger,
    Log4jGetLogger0,
    Log4jGetLogger1,
    LogUtilsGetLogger,
    LoggerLog1,
    LoggerLog2,
    LoggerLog3,
    LoggerIsEnabled(bool),
    // Hook-local Mixin CallbackInfo / CallbackInfoReturnable
    CallbackInfoCancel,
    CallbackInfoIsCancelled,
    CallbackInfoIsCancellable,
    CallbackInfoGetId,
    CallbackInfoSetReturnValue,
    CallbackInfoGetReturnValue,
    CallbackInfoGetReturnValueBool,
    CallbackInfoGetReturnValueInt,
    CallbackInfoGetReturnValueLong,
    CallbackInfoGetReturnValueFloat,
    CallbackInfoGetReturnValueDouble,
    // Hook-local pure declarative DFU DataResult / Codec / MapCodec / RecordCodecBuilder
    DataResultSuccess,
    DataResultError,
    DataResultIsSuccess,
    DataResultIsError,
    DataResultResult,
    DataResultErrorOpt,
    DataResultGetOrThrow0,
    DataResultGetOrThrow1,
    DataResultMap,
    DataResultFlatMap,
    DataResultPromotePartial,
    CodecFieldOf,
    CodecOptionalFieldOf1,
    CodecOptionalFieldOf2,
    CodecForGetter,
    CodecListOf,
    CodecXmap,
    CodecUnit,
    CodecCodec,
    RecordCodecBuilderCreate,
    RecordCodecBuilderMapCodec,
    CodecInstanceGroup(u8),
    CodecProductsApply,
    // Guava pure hook-local collection factories (aliases onto HookArena ArrayList/HashSet/HashMap)
    GuavaNewList0(&'static str),
    GuavaNewListCapacity,
    GuavaNewListArray,
    GuavaNewListIterable,
    GuavaNewSet0(&'static str),
    GuavaNewSetArray,
    GuavaNewSetIterable,
    GuavaNewMap0(&'static str),
    GuavaNewMapCapacity,
    KotlinLambdaSuperInit,
}

/// Pure immutable JDK / Kotlin / DFU / logging constant static fields loadable via `getstatic`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PureConstKind {
    BooleanTrue,
    BooleanFalse,
    LocaleRoot,
    KotlinUnit,
    EmptyList,
    EmptySet,
    EmptyMap,
    CodecPrimitive(&'static str),
    Log4jLevel(&'static str),
}

impl PureJdkOp {
    fn resolve(opcode: u8, class: &str, name: &str, descriptor: &str) -> Option<Self> {
        let is_static = opcode == 0xB8;
        let is_collection_owner = matches!(
            class,
            "java/util/List"
                | "java/util/ArrayList"
                | "java/util/LinkedList"
                | "java/util/Set"
                | "java/util/HashSet"
                | "java/util/LinkedHashSet"
                | "java/util/EnumSet"
                | "java/util/Collection"
        );
        let is_list_owner = matches!(
            class,
            "java/util/List" | "java/util/ArrayList" | "java/util/LinkedList"
        );
        let is_map_owner = matches!(
            class,
            "java/util/Map" | "java/util/HashMap" | "java/util/LinkedHashMap"
        );
        let is_throwable_owner = matches!(
            class,
            "java/lang/Throwable"
                | "java/lang/Exception"
                | "java/lang/RuntimeException"
                | "java/lang/IllegalArgumentException"
                | "java/lang/IllegalStateException"
                | "java/lang/NullPointerException"
                | "java/lang/UnsupportedOperationException"
                | "java/lang/IndexOutOfBoundsException"
                | "java/lang/ArithmeticException"
                | "java/lang/ClassCastException"
                | "java/lang/NumberFormatException"
                | "java/lang/MatchException"
                | "java/util/NoSuchElementException"
                | "java/lang/Error"
                | "java/lang/AssertionError"
        );
        if !is_static && is_collection_owner {
            match (name, descriptor) {
                ("add", "(Ljava/lang/Object;)Z") => return Some(Self::CollectionAdd),
                ("addAll", "(Ljava/util/Collection;)Z") => return Some(Self::CollectionAddAll),
                ("remove", "(Ljava/lang/Object;)Z") => return Some(Self::CollectionRemoveObj),
                ("size", "()I") => return Some(Self::CollectionSize),
                ("isEmpty", "()Z") => return Some(Self::CollectionIsEmpty),
                ("contains", "(Ljava/lang/Object;)Z") => return Some(Self::CollectionContains),
                ("clear", "()V") => return Some(Self::CollectionClear),
                ("iterator", "()Ljava/util/Iterator;") => return Some(Self::IterableIterator),
                ("stream", "()Ljava/util/stream/Stream;")
                | ("parallelStream", "()Ljava/util/stream/Stream;") => {
                    return Some(Self::CollectionStream)
                }
                ("forEach", "(Ljava/util/function/Consumer;)V") => {
                    return Some(Self::IterableForEach)
                }
                ("removeIf", "(Ljava/util/function/Predicate;)Z") => {
                    return Some(Self::CollectionRemoveIf)
                }
                ("toArray", "()[Ljava/lang/Object;") => return Some(Self::CollectionToArray),
                ("toArray", "([Ljava/lang/Object;)[Ljava/lang/Object;") => {
                    return Some(Self::CollectionToArrayTyped)
                }
                ("equals", "(Ljava/lang/Object;)Z") => return Some(Self::ObjectEquals),
                ("hashCode", "()I") => return Some(Self::ObjectHashCode),
                ("toString", "()Ljava/lang/String;") => return Some(Self::ObjectToString),
                _ => {}
            }
        }
        if !is_static && is_list_owner {
            match (name, descriptor) {
                ("add", "(ILjava/lang/Object;)V") => return Some(Self::ListAddAt),
                ("get", "(I)Ljava/lang/Object;") => return Some(Self::ListGet),
                ("set", "(ILjava/lang/Object;)Ljava/lang/Object;") => return Some(Self::ListSet),
                ("remove", "(I)Ljava/lang/Object;") => return Some(Self::ListRemoveIndex),
                ("indexOf", "(Ljava/lang/Object;)I") => return Some(Self::ListIndexOf),
                ("lastIndexOf", "(Ljava/lang/Object;)I") => return Some(Self::ListLastIndexOf),
                ("subList", "(II)Ljava/util/List;") => return Some(Self::ListSubList),
                ("sort", "(Ljava/util/Comparator;)V") => return Some(Self::ListSort),
                _ => {}
            }
        }
        if !is_static && is_map_owner {
            match (name, descriptor) {
                ("put", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;") => {
                    return Some(Self::MapPut)
                }
                ("putIfAbsent", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;") => {
                    return Some(Self::MapPutIfAbsent)
                }
                ("putAll", "(Ljava/util/Map;)V") => return Some(Self::MapPutAll),
                ("get", "(Ljava/lang/Object;)Ljava/lang/Object;") => return Some(Self::MapGet),
                ("getOrDefault", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;") => {
                    return Some(Self::MapGetOrDefault)
                }
                ("remove", "(Ljava/lang/Object;)Ljava/lang/Object;") => return Some(Self::MapRemove),
                ("containsKey", "(Ljava/lang/Object;)Z") => return Some(Self::MapContainsKey),
                ("containsValue", "(Ljava/lang/Object;)Z") => return Some(Self::MapContainsValue),
                ("size", "()I") => return Some(Self::CollectionSize),
                ("isEmpty", "()Z") => return Some(Self::CollectionIsEmpty),
                ("clear", "()V") => return Some(Self::CollectionClear),
                ("keySet", "()Ljava/util/Set;") => return Some(Self::MapKeySet),
                ("values", "()Ljava/util/Collection;") => return Some(Self::MapValues),
                ("entrySet", "()Ljava/util/Set;") => return Some(Self::MapEntrySet),
                ("forEach", "(Ljava/util/function/BiConsumer;)V") => return Some(Self::MapForEach),
                (
                    "computeIfAbsent",
                    "(Ljava/lang/Object;Ljava/util/function/Function;)Ljava/lang/Object;",
                ) => return Some(Self::MapComputeIfAbsent),
                (
                    "merge",
                    "(Ljava/lang/Object;Ljava/lang/Object;Ljava/util/function/BiFunction;)Ljava/lang/Object;",
                ) => return Some(Self::MapMerge),
                ("equals", "(Ljava/lang/Object;)Z") => return Some(Self::ObjectEquals),
                ("hashCode", "()I") => return Some(Self::ObjectHashCode),
                ("toString", "()Ljava/lang/String;") => return Some(Self::ObjectToString),
                _ => {}
            }
        }
        if !is_static && is_throwable_owner {
            match (name, descriptor) {
                ("getMessage", "()Ljava/lang/String;") => return Some(Self::ThrowableGetMessage),
                ("getCause", "()Ljava/lang/Throwable;") => return Some(Self::ThrowableGetCause),
                ("toString", "()Ljava/lang/String;") => return Some(Self::ObjectToString),
                _ => {}
            }
        }
        if is_static && class == "java/util/List" && name == "of" {
            if descriptor == "([Ljava/lang/Object;)Ljava/util/List;" {
                return Some(Self::ListOfArray);
            }
            if let Some(n) = count_object_params(descriptor, "Ljava/util/List;") {
                if n <= 10 {
                    return Some(Self::ListOf(n));
                }
            }
        }
        if is_static && class == "java/util/Set" && name == "of" {
            if descriptor == "([Ljava/lang/Object;)Ljava/util/Set;" {
                return Some(Self::SetOfArray);
            }
            if let Some(n) = count_object_params(descriptor, "Ljava/util/Set;") {
                if n <= 10 {
                    return Some(Self::SetOf(n));
                }
            }
        }
        if is_static && class == "java/util/Map" && name == "of" {
            if let Some(n) = count_object_params(descriptor, "Ljava/util/Map;") {
                if n % 2 == 0 && n <= 20 {
                    return Some(Self::MapOfPairs(n / 2));
                }
            }
        }
        match (is_static, class, name, descriptor) {
            (true, "java/util/Objects", "requireNonNull", "(Ljava/lang/Object;)Ljava/lang/Object;") => {
                Some(Self::ObjectsRequireNonNull)
            }
            (
                true,
                "java/util/Objects",
                "requireNonNull",
                "(Ljava/lang/Object;Ljava/lang/String;)Ljava/lang/Object;",
            ) => Some(Self::ObjectsRequireNonNullMsg),
            (true, "java/util/Objects", "equals", "(Ljava/lang/Object;Ljava/lang/Object;)Z") => {
                Some(Self::ObjectsEquals)
            }
            (true, "java/util/Objects", "isNull", "(Ljava/lang/Object;)Z") => {
                Some(Self::ObjectsIsNull)
            }
            (true, "java/util/Objects", "nonNull", "(Ljava/lang/Object;)Z") => {
                Some(Self::ObjectsNonNull)
            }
            (true, "java/util/Objects", "hashCode", "(Ljava/lang/Object;)I") => {
                Some(Self::ObjectsHashCode)
            }
            (true, "java/util/Objects", "toString", "(Ljava/lang/Object;)Ljava/lang/String;") => {
                Some(Self::ObjectsToString)
            }
            (
                true,
                "java/util/Objects",
                "toString",
                "(Ljava/lang/Object;Ljava/lang/String;)Ljava/lang/String;",
            ) => Some(Self::ObjectsToStringDefault),
            (false, "java/lang/Object", "equals", "(Ljava/lang/Object;)Z") => {
                Some(Self::ObjectEquals)
            }
            (false, "java/lang/Object", "hashCode", "()I") => Some(Self::ObjectHashCode),
            (false, "java/lang/Object", "toString", "()Ljava/lang/String;") => {
                Some(Self::ObjectToString)
            }
            (
                true,
                "kotlin/jvm/internal/Intrinsics",
                "checkNotNullParameter" | "checkNotNullExpressionValue" | "checkNotNull",
                "(Ljava/lang/Object;Ljava/lang/String;)V",
            ) => Some(Self::KotlinCheckNotNull),
            (
                true,
                "kotlin/jvm/internal/Intrinsics",
                "checkNotNull",
                "(Ljava/lang/Object;)V",
            ) => Some(Self::KotlinCheckNotNull1),
            (
                true,
                "kotlin/jvm/internal/Intrinsics",
                "areEqual",
                "(Ljava/lang/Object;Ljava/lang/Object;)Z",
            ) => Some(Self::ObjectsEquals),
            (true, "java/lang/Boolean", "valueOf", "(Z)Ljava/lang/Boolean;") => {
                Some(Self::BoxBoolean)
            }
            (false, "java/lang/Boolean", "booleanValue", "()Z") => Some(Self::UnboxBoolean),
            (true, "java/lang/Boolean", "parseBoolean", "(Ljava/lang/String;)Z") => {
                Some(Self::BooleanParseBoolean)
            }
            (true, "java/lang/Byte", "valueOf", "(B)Ljava/lang/Byte;") => Some(Self::BoxByte),
            (false, "java/lang/Byte", "byteValue", "()B") => Some(Self::UnboxByte),
            (true, "java/lang/Short", "valueOf", "(S)Ljava/lang/Short;") => Some(Self::BoxShort),
            (false, "java/lang/Short", "shortValue", "()S") => Some(Self::UnboxShort),
            (true, "java/lang/Character", "valueOf", "(C)Ljava/lang/Character;") => {
                Some(Self::BoxChar)
            }
            (false, "java/lang/Character", "charValue", "()C") => Some(Self::UnboxChar),
            (true, "java/lang/Integer", "valueOf", "(I)Ljava/lang/Integer;") => Some(Self::BoxInt),
            (false, "java/lang/Integer", "intValue", "()I") => Some(Self::UnboxInt),
            (true, "java/lang/Integer", "compare", "(II)I") => Some(Self::IntCompare),
            (true, "java/lang/Integer", "parseInt", "(Ljava/lang/String;)I") => {
                Some(Self::IntParseInt)
            }
            (true, "java/lang/Integer", "toString", "(I)Ljava/lang/String;") => {
                Some(Self::IntToString)
            }
            (true, "java/lang/Long", "valueOf", "(J)Ljava/lang/Long;") => Some(Self::BoxLong),
            (false, "java/lang/Long", "longValue", "()J") => Some(Self::UnboxLong),
            (true, "java/lang/Long", "compare", "(JJ)I") => Some(Self::LongCompare),
            (true, "java/lang/Long", "parseLong", "(Ljava/lang/String;)J") => {
                Some(Self::LongParseLong)
            }
            (true, "java/lang/Long", "toString", "(J)Ljava/lang/String;") => {
                Some(Self::LongToString)
            }
            (true, "java/lang/Float", "valueOf", "(F)Ljava/lang/Float;") => Some(Self::BoxFloat),
            (false, "java/lang/Float", "floatValue", "()F") => Some(Self::UnboxFloat),
            (true, "java/lang/Float", "isNaN", "(F)Z") => Some(Self::FloatIsNaN),
            (true, "java/lang/Float", "isFinite", "(F)Z") => Some(Self::FloatIsFinite),
            (true, "java/lang/Float", "compare", "(FF)I") => Some(Self::FloatCompare),
            (true, "java/lang/Float", "parseFloat", "(Ljava/lang/String;)F") => {
                Some(Self::FloatParseFloat)
            }
            (true, "java/lang/Double", "valueOf", "(D)Ljava/lang/Double;") => {
                Some(Self::BoxDouble)
            }
            (false, "java/lang/Double", "doubleValue", "()D") => Some(Self::UnboxDouble),
            (true, "java/lang/Double", "isNaN", "(D)Z") => Some(Self::DoubleIsNaN),
            (true, "java/lang/Double", "isFinite", "(D)Z") => Some(Self::DoubleIsFinite),
            (true, "java/lang/Double", "compare", "(DD)I") => Some(Self::DoubleCompare),
            (true, "java/lang/Double", "parseDouble", "(Ljava/lang/String;)D") => {
                Some(Self::DoubleParseDouble)
            }
            (false, "java/lang/String" | "java/lang/CharSequence", "length", "()I") => {
                Some(Self::StringLength)
            }
            (false, "java/lang/String" | "java/lang/CharSequence", "isEmpty", "()Z") => {
                Some(Self::StringIsEmpty)
            }
            (false, "java/lang/String", "equals", "(Ljava/lang/Object;)Z") => {
                Some(Self::StringEquals)
            }
            (false, "java/lang/String", "equalsIgnoreCase", "(Ljava/lang/String;)Z") => {
                Some(Self::StringEqualsIgnoreCase)
            }
            (false, "java/lang/String", "startsWith", "(Ljava/lang/String;)Z") => {
                Some(Self::StringStartsWith)
            }
            (false, "java/lang/String", "endsWith", "(Ljava/lang/String;)Z") => {
                Some(Self::StringEndsWith)
            }
            (false, "java/lang/String", "contains", "(Ljava/lang/CharSequence;)Z") => {
                Some(Self::StringContains)
            }
            (false, "java/lang/String", "concat", "(Ljava/lang/String;)Ljava/lang/String;") => {
                Some(Self::StringConcat)
            }
            (false, "java/lang/String", "toLowerCase", "()Ljava/lang/String;") => {
                Some(Self::StringToLowerCase)
            }
            (false, "java/lang/String", "toUpperCase", "()Ljava/lang/String;") => {
                Some(Self::StringToUpperCase)
            }
            (false, "java/lang/String", "trim", "()Ljava/lang/String;") => Some(Self::StringTrim),
            (false, "java/lang/String", "strip", "()Ljava/lang/String;") => Some(Self::StringStrip),
            (false, "java/lang/String", "substring", "(I)Ljava/lang/String;") => {
                Some(Self::StringSubstring1)
            }
            (false, "java/lang/String", "substring", "(II)Ljava/lang/String;") => {
                Some(Self::StringSubstring2)
            }
            (false, "java/lang/String" | "java/lang/CharSequence", "charAt", "(I)C") => {
                Some(Self::StringCharAt)
            }
            (false, "java/lang/String", "indexOf", "(I)I") => Some(Self::StringIndexOfChar),
            (false, "java/lang/String", "indexOf", "(Ljava/lang/String;)I") => {
                Some(Self::StringIndexOfStr)
            }
            (false, "java/lang/String", "lastIndexOf", "(I)I") => Some(Self::StringLastIndexOfChar),
            (false, "java/lang/String", "lastIndexOf", "(Ljava/lang/String;)I") => {
                Some(Self::StringLastIndexOfStr)
            }
            (false, "java/lang/String", "replace", "(CC)Ljava/lang/String;") => {
                Some(Self::StringReplaceChar)
            }
            (
                false,
                "java/lang/String",
                "replace",
                "(Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Ljava/lang/String;",
            ) => Some(Self::StringReplaceSeq),
            (false, "java/lang/String", "compareTo", "(Ljava/lang/String;)I") => {
                Some(Self::StringCompareTo)
            }
            (false, "java/lang/String", "hashCode", "()I") => Some(Self::StringHashCode),
            (false, "java/lang/String" | "java/lang/CharSequence", "toString", "()Ljava/lang/String;") => {
                Some(Self::StringToString)
            }
            (true, "java/lang/String", "valueOf", "(Z)Ljava/lang/String;") => {
                Some(Self::StringValueOf(StringConcatArg::Boolean))
            }
            (true, "java/lang/String", "valueOf", "(C)Ljava/lang/String;") => {
                Some(Self::StringValueOf(StringConcatArg::Char))
            }
            (true, "java/lang/String", "valueOf", "(I)Ljava/lang/String;") => {
                Some(Self::StringValueOf(StringConcatArg::Int))
            }
            (true, "java/lang/String", "valueOf", "(J)Ljava/lang/String;") => {
                Some(Self::StringValueOf(StringConcatArg::Long))
            }
            (true, "java/lang/String", "valueOf", "(F)Ljava/lang/String;") => {
                Some(Self::StringValueOf(StringConcatArg::Float))
            }
            (true, "java/lang/String", "valueOf", "(D)Ljava/lang/String;") => {
                Some(Self::StringValueOf(StringConcatArg::Double))
            }
            (true, "java/lang/String", "valueOf", "(Ljava/lang/Object;)Ljava/lang/String;") => {
                Some(Self::StringValueOf(StringConcatArg::Ref))
            }
            (false, "java/lang/Iterable", "iterator", "()Ljava/util/Iterator;") => {
                Some(Self::IterableIterator)
            }
            (false, "java/util/Iterator", "hasNext", "()Z") => Some(Self::IteratorHasNext),
            (false, "java/util/Iterator", "next", "()Ljava/lang/Object;") => {
                Some(Self::IteratorNext)
            }
            (false, "java/util/Iterator", "remove", "()V") => Some(Self::IteratorRemove),
            (false, "java/util/Map$Entry", "getKey", "()Ljava/lang/Object;") => {
                Some(Self::MapEntryGetKey)
            }
            (false, "java/util/Map$Entry", "getValue", "()Ljava/lang/Object;") => {
                Some(Self::MapEntryGetValue)
            }
            (true, "java/util/List", "copyOf", "(Ljava/util/Collection;)Ljava/util/List;") => {
                Some(Self::ListCopyOf)
            }
            (true, "java/util/Set", "copyOf", "(Ljava/util/Collection;)Ljava/util/Set;") => {
                Some(Self::SetCopyOf)
            }
            (true, "java/util/Map", "copyOf", "(Ljava/util/Map;)Ljava/util/Map;") => {
                Some(Self::MapCopyOf)
            }
            (true, "java/util/Collections", "emptyList", "()Ljava/util/List;") => {
                Some(Self::CollectionsEmptyList)
            }
            (true, "java/util/Collections", "emptySet", "()Ljava/util/Set;") => {
                Some(Self::CollectionsEmptySet)
            }
            (true, "java/util/Collections", "emptyMap", "()Ljava/util/Map;") => {
                Some(Self::CollectionsEmptyMap)
            }
            (
                true,
                "java/util/Collections",
                "singletonList",
                "(Ljava/lang/Object;)Ljava/util/List;",
            ) => Some(Self::CollectionsSingletonList),
            (true, "java/util/Collections", "singleton", "(Ljava/lang/Object;)Ljava/util/Set;") => {
                Some(Self::CollectionsSingleton)
            }
            (
                true,
                "java/util/Collections",
                "singletonMap",
                "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/util/Map;",
            ) => Some(Self::CollectionsSingletonMap),
            (
                true,
                "java/util/Collections",
                "unmodifiableList",
                "(Ljava/util/List;)Ljava/util/List;",
            )
            | (
                true,
                "java/util/Collections",
                "unmodifiableSet",
                "(Ljava/util/Set;)Ljava/util/Set;",
            )
            | (
                true,
                "java/util/Collections",
                "unmodifiableMap",
                "(Ljava/util/Map;)Ljava/util/Map;",
            )
            | (
                true,
                "java/util/Collections",
                "unmodifiableCollection",
                "(Ljava/util/Collection;)Ljava/util/Collection;",
            ) => Some(Self::CollectionsUnmodifiableCopy),
            (true, "java/util/Collections", "reverse", "(Ljava/util/List;)V") => {
                Some(Self::CollectionsReverse)
            }
            (true, "java/util/Arrays", "asList", "([Ljava/lang/Object;)Ljava/util/List;") => {
                Some(Self::ArraysAsList)
            }
            (true, "java/util/Arrays", "copyOf", "([Ljava/lang/Object;I)[Ljava/lang/Object;") => {
                Some(Self::ArraysCopyOfRef)
            }
            (true, "java/util/Arrays", "copyOf", "([II)[I") => Some(Self::ArraysCopyOfInt),
            (true, "java/util/Arrays", "equals", "([I[I)Z") => Some(Self::ArraysEqualsInt),
            (
                true,
                "java/util/Arrays",
                "equals",
                "([Ljava/lang/Object;[Ljava/lang/Object;)Z",
            ) => Some(Self::ArraysEqualsObj),
            (true, "java/util/Arrays", "fill", "([II)V") => Some(Self::ArraysFillInt),
            (true, "java/util/Arrays", "fill", "([Ljava/lang/Object;Ljava/lang/Object;)V") => {
                Some(Self::ArraysFillObj)
            }
            (
                false,
                "java/lang/StringBuilder",
                "append",
                "(Ljava/lang/String;)Ljava/lang/StringBuilder;",
            ) => Some(Self::StringBuilderAppend(StringConcatArg::String)),
            (
                false,
                "java/lang/StringBuilder",
                "append",
                "(Ljava/lang/Object;)Ljava/lang/StringBuilder;",
            )
            | (
                false,
                "java/lang/StringBuilder",
                "append",
                "(Ljava/lang/CharSequence;)Ljava/lang/StringBuilder;",
            ) => Some(Self::StringBuilderAppend(StringConcatArg::Ref)),
            (false, "java/lang/StringBuilder", "append", "(Z)Ljava/lang/StringBuilder;") => {
                Some(Self::StringBuilderAppend(StringConcatArg::Boolean))
            }
            (false, "java/lang/StringBuilder", "append", "(C)Ljava/lang/StringBuilder;") => {
                Some(Self::StringBuilderAppend(StringConcatArg::Char))
            }
            (false, "java/lang/StringBuilder", "append", "(I)Ljava/lang/StringBuilder;") => {
                Some(Self::StringBuilderAppend(StringConcatArg::Int))
            }
            (false, "java/lang/StringBuilder", "append", "(J)Ljava/lang/StringBuilder;") => {
                Some(Self::StringBuilderAppend(StringConcatArg::Long))
            }
            (false, "java/lang/StringBuilder", "append", "(F)Ljava/lang/StringBuilder;") => {
                Some(Self::StringBuilderAppend(StringConcatArg::Float))
            }
            (false, "java/lang/StringBuilder", "append", "(D)Ljava/lang/StringBuilder;") => {
                Some(Self::StringBuilderAppend(StringConcatArg::Double))
            }
            (false, "java/lang/StringBuilder", "toString", "()Ljava/lang/String;") => {
                Some(Self::StringBuilderToString)
            }
            (false, "java/lang/StringBuilder", "length", "()I") => Some(Self::StringBuilderLength),
            (false, "java/lang/StringBuilder", "isEmpty", "()Z") => {
                Some(Self::StringBuilderIsEmpty)
            }
            (false, "java/lang/StringBuilder", "setLength", "(I)V") => {
                Some(Self::StringBuilderSetLength)
            }
            (true, "java/util/Optional", "empty", "()Ljava/util/Optional;") => {
                Some(Self::OptionalEmpty)
            }
            (true, "java/util/Optional", "of", "(Ljava/lang/Object;)Ljava/util/Optional;") => {
                Some(Self::OptionalOf)
            }
            (
                true,
                "java/util/Optional",
                "ofNullable",
                "(Ljava/lang/Object;)Ljava/util/Optional;",
            ) => Some(Self::OptionalOfNullable),
            (false, "java/util/Optional", "isPresent", "()Z") => Some(Self::OptionalIsPresent),
            (false, "java/util/Optional", "isEmpty", "()Z") => Some(Self::OptionalIsEmpty),
            (false, "java/util/Optional", "get", "()Ljava/lang/Object;") => Some(Self::OptionalGet),
            (false, "java/util/Optional", "orElse", "(Ljava/lang/Object;)Ljava/lang/Object;") => {
                Some(Self::OptionalOrElse)
            }
            (false, "java/util/Optional", "equals", "(Ljava/lang/Object;)Z") => {
                Some(Self::ObjectEquals)
            }
            (false, "java/lang/Enum", "name", "()Ljava/lang/String;") => Some(Self::EnumName),
            (false, "java/lang/Enum", "ordinal", "()I") => Some(Self::EnumOrdinal),
            (false, "java/lang/Enum", "toString", "()Ljava/lang/String;") => Some(Self::EnumName),
            (false, "java/lang/Enum", "equals", "(Ljava/lang/Object;)Z") => Some(Self::ObjectEquals),
            (false, "java/lang/Enum", "compareTo", "(Ljava/lang/Enum;)I") => {
                Some(Self::EnumCompareTo)
            }
            // --- Non-reflective ClassToken / Enum.valueOf / EnumSet / String.format ---
            (false, "java/lang/Object", "getClass", "()Ljava/lang/Class;") => {
                Some(Self::ObjectGetClass)
            }
            (false, "java/lang/Class", "getName", "()Ljava/lang/String;") => {
                Some(Self::ClassGetName)
            }
            (false, "java/lang/Class", "getSimpleName", "()Ljava/lang/String;") => {
                Some(Self::ClassGetSimpleName)
            }
            (false, "java/lang/Class", "isInstance", "(Ljava/lang/Object;)Z") => {
                Some(Self::ClassIsInstance)
            }
            (false, "java/lang/Class", "cast", "(Ljava/lang/Object;)Ljava/lang/Object;") => {
                Some(Self::ClassCast)
            }
            (false, "java/lang/Class", "isAssignableFrom", "(Ljava/lang/Class;)Z") => {
                Some(Self::ClassIsAssignableFrom)
            }
            (false, "java/lang/Class", "isEnum", "()Z") => Some(Self::ClassIsEnum),
            (false, "java/lang/Class", "isPrimitive", "()Z") => Some(Self::ClassIsPrimitive),
            (false, "java/lang/Class", "getEnumConstants", "()[Ljava/lang/Object;") => {
                Some(Self::ClassGetEnumConstants)
            }
            (
                true,
                "java/lang/Enum",
                "valueOf",
                "(Ljava/lang/Class;Ljava/lang/String;)Ljava/lang/Enum;",
            ) => Some(Self::EnumValueOf),
            (true, "java/util/EnumSet", "noneOf", "(Ljava/lang/Class;)Ljava/util/EnumSet;") => {
                Some(Self::EnumSetNoneOf)
            }
            (true, "java/util/EnumSet", "allOf", "(Ljava/lang/Class;)Ljava/util/EnumSet;") => {
                Some(Self::EnumSetAllOf)
            }
            (true, "java/util/EnumSet", "of", "(Ljava/lang/Enum;)Ljava/util/EnumSet;") => {
                Some(Self::EnumSetOf(1))
            }
            (
                true,
                "java/util/EnumSet",
                "of",
                "(Ljava/lang/Enum;Ljava/lang/Enum;)Ljava/util/EnumSet;",
            ) => Some(Self::EnumSetOf(2)),
            (
                true,
                "java/util/EnumSet",
                "of",
                "(Ljava/lang/Enum;Ljava/lang/Enum;Ljava/lang/Enum;)Ljava/util/EnumSet;",
            ) => Some(Self::EnumSetOf(3)),
            (
                true,
                "java/util/EnumSet",
                "of",
                "(Ljava/lang/Enum;Ljava/lang/Enum;Ljava/lang/Enum;Ljava/lang/Enum;)Ljava/util/EnumSet;",
            ) => Some(Self::EnumSetOf(4)),
            (
                true,
                "java/util/EnumSet",
                "of",
                "(Ljava/lang/Enum;Ljava/lang/Enum;Ljava/lang/Enum;Ljava/lang/Enum;Ljava/lang/Enum;)Ljava/util/EnumSet;",
            ) => Some(Self::EnumSetOf(5)),
            (
                true,
                "java/util/EnumSet",
                "of",
                "(Ljava/lang/Enum;[Ljava/lang/Enum;)Ljava/util/EnumSet;",
            ) => Some(Self::EnumSetOfVarargs),
            (
                true,
                "java/util/EnumSet",
                "copyOf",
                "(Ljava/util/Collection;)Ljava/util/EnumSet;"
                    | "(Ljava/util/EnumSet;)Ljava/util/EnumSet;",
            ) => Some(Self::EnumSetCopyOf),
            (
                true,
                "java/util/EnumSet",
                "complementOf",
                "(Ljava/util/EnumSet;)Ljava/util/EnumSet;",
            ) => Some(Self::EnumSetComplementOf),
            (
                true,
                "java/lang/String",
                "format",
                "(Ljava/lang/String;[Ljava/lang/Object;)Ljava/lang/String;",
            ) => Some(Self::StringFormat2),
            (
                true,
                "java/lang/String",
                "format",
                "(Ljava/util/Locale;Ljava/lang/String;[Ljava/lang/Object;)Ljava/lang/String;",
            ) => Some(Self::StringFormatLocale),
            (
                false,
                "java/lang/String",
                "formatted",
                "([Ljava/lang/Object;)Ljava/lang/String;",
            ) => Some(Self::StringFormatted),
            (
                false,
                "java/lang/String",
                "toLowerCase",
                "(Ljava/util/Locale;)Ljava/lang/String;",
            ) => Some(Self::StringToLowerCaseLocale),
            (
                false,
                "java/lang/String",
                "toUpperCase",
                "(Ljava/util/Locale;)Ljava/lang/String;",
            ) => Some(Self::StringToUpperCaseLocale),
            // --- Bounded hook-local Stream / IntStream / Collectors / Comparator / Optional / Iterable ---
            (false, "java/lang/Iterable", "forEach", "(Ljava/util/function/Consumer;)V") => {
                Some(Self::IterableForEach)
            }
            (true, "java/util/stream/Stream", "empty", "()Ljava/util/stream/Stream;") => {
                Some(Self::StreamEmpty)
            }
            (
                true,
                "java/util/stream/Stream",
                "of",
                "(Ljava/lang/Object;)Ljava/util/stream/Stream;",
            ) => Some(Self::StreamOf1),
            (
                true,
                "java/util/stream/Stream",
                "of",
                "([Ljava/lang/Object;)Ljava/util/stream/Stream;",
            ) => Some(Self::StreamOfArray),
            (
                true,
                "java/util/stream/Stream",
                "ofNullable",
                "(Ljava/lang/Object;)Ljava/util/stream/Stream;",
            ) => Some(Self::StreamOfNullable),
            (
                true,
                "java/util/stream/Stream",
                "concat",
                "(Ljava/util/stream/Stream;Ljava/util/stream/Stream;)Ljava/util/stream/Stream;",
            ) => Some(Self::StreamConcat),
            (
                true,
                "java/util/Arrays",
                "stream",
                "([Ljava/lang/Object;)Ljava/util/stream/Stream;",
            ) => Some(Self::ArraysStreamObj),
            (true, "java/util/Arrays", "stream", "([I)Ljava/util/stream/IntStream;") => {
                Some(Self::ArraysStreamInt)
            }
            (true, "java/util/stream/IntStream", "empty", "()Ljava/util/stream/IntStream;") => {
                Some(Self::IntStreamEmpty)
            }
            (true, "java/util/stream/IntStream", "of", "([I)Ljava/util/stream/IntStream;") => {
                Some(Self::IntStreamOfArray)
            }
            (true, "java/util/stream/IntStream", "range", "(II)Ljava/util/stream/IntStream;") => {
                Some(Self::IntStreamRange)
            }
            (
                true,
                "java/util/stream/IntStream",
                "rangeClosed",
                "(II)Ljava/util/stream/IntStream;",
            ) => Some(Self::IntStreamRangeClosed),
            (
                false,
                "java/util/stream/Stream",
                "map",
                "(Ljava/util/function/Function;)Ljava/util/stream/Stream;",
            ) => Some(Self::StreamMap),
            (
                false,
                "java/util/stream/Stream",
                "filter",
                "(Ljava/util/function/Predicate;)Ljava/util/stream/Stream;",
            ) => Some(Self::StreamFilter),
            (
                false,
                "java/util/stream/Stream",
                "flatMap",
                "(Ljava/util/function/Function;)Ljava/util/stream/Stream;",
            ) => Some(Self::StreamFlatMap),
            (
                false,
                "java/util/stream/Stream",
                "peek",
                "(Ljava/util/function/Consumer;)Ljava/util/stream/Stream;",
            ) => Some(Self::StreamPeek),
            (false, "java/util/stream/Stream", "distinct", "()Ljava/util/stream/Stream;") => {
                Some(Self::StreamDistinct)
            }
            (false, "java/util/stream/Stream", "limit", "(J)Ljava/util/stream/Stream;") => {
                Some(Self::StreamLimit)
            }
            (false, "java/util/stream/Stream", "skip", "(J)Ljava/util/stream/Stream;") => {
                Some(Self::StreamSkip)
            }
            (false, "java/util/stream/Stream", "sorted", "()Ljava/util/stream/Stream;") => {
                Some(Self::StreamSorted0)
            }
            (
                false,
                "java/util/stream/Stream",
                "sorted",
                "(Ljava/util/Comparator;)Ljava/util/stream/Stream;",
            ) => Some(Self::StreamSorted1),
            (
                false,
                "java/util/stream/Stream",
                "mapToInt",
                "(Ljava/util/function/ToIntFunction;)Ljava/util/stream/IntStream;",
            ) => Some(Self::StreamMapToInt),
            (false, "java/util/stream/Stream", "toList", "()Ljava/util/List;") => {
                Some(Self::StreamToList)
            }
            (
                false,
                "java/util/stream/Stream",
                "collect",
                "(Ljava/util/stream/Collector;)Ljava/lang/Object;",
            ) => Some(Self::StreamCollect),
            (
                false,
                "java/util/stream/Stream",
                "forEach" | "forEachOrdered",
                "(Ljava/util/function/Consumer;)V",
            ) => Some(Self::StreamForEach),
            (
                false,
                "java/util/stream/Stream",
                "findFirst" | "findAny",
                "()Ljava/util/Optional;",
            ) => Some(Self::StreamFindFirst),
            (
                false,
                "java/util/stream/Stream",
                "anyMatch",
                "(Ljava/util/function/Predicate;)Z",
            ) => Some(Self::StreamAnyMatch),
            (
                false,
                "java/util/stream/Stream",
                "allMatch",
                "(Ljava/util/function/Predicate;)Z",
            ) => Some(Self::StreamAllMatch),
            (
                false,
                "java/util/stream/Stream",
                "noneMatch",
                "(Ljava/util/function/Predicate;)Z",
            ) => Some(Self::StreamNoneMatch),
            (false, "java/util/stream/Stream", "count", "()J") => Some(Self::StreamCount),
            (false, "java/util/stream/Stream", "toArray", "()[Ljava/lang/Object;") => {
                Some(Self::StreamToArray0)
            }
            (
                false,
                "java/util/stream/Stream",
                "toArray",
                "(Ljava/util/function/IntFunction;)[Ljava/lang/Object;",
            ) => Some(Self::StreamToArrayTyped),
            (
                false,
                "java/util/stream/Stream",
                "reduce",
                "(Ljava/util/function/BinaryOperator;)Ljava/util/Optional;",
            ) => Some(Self::StreamReduce1),
            (
                false,
                "java/util/stream/Stream",
                "reduce",
                "(Ljava/lang/Object;Ljava/util/function/BinaryOperator;)Ljava/lang/Object;",
            ) => Some(Self::StreamReduce2),
            (
                false,
                "java/util/stream/Stream",
                "min",
                "(Ljava/util/Comparator;)Ljava/util/Optional;",
            ) => Some(Self::StreamMinMax(false)),
            (
                false,
                "java/util/stream/Stream",
                "max",
                "(Ljava/util/Comparator;)Ljava/util/Optional;",
            ) => Some(Self::StreamMinMax(true)),
            (
                false,
                "java/util/stream/IntStream",
                "map",
                "(Ljava/util/function/IntUnaryOperator;)Ljava/util/stream/IntStream;",
            ) => Some(Self::IntStreamMap),
            (
                false,
                "java/util/stream/IntStream",
                "filter",
                "(Ljava/util/function/IntPredicate;)Ljava/util/stream/IntStream;",
            ) => Some(Self::IntStreamFilter),
            (false, "java/util/stream/IntStream", "boxed", "()Ljava/util/stream/Stream;") => {
                Some(Self::IntStreamBoxed)
            }
            (
                false,
                "java/util/stream/IntStream",
                "mapToObj",
                "(Ljava/util/function/IntFunction;)Ljava/util/stream/Stream;",
            ) => Some(Self::IntStreamMapToObj),
            (false, "java/util/stream/IntStream", "sum", "()I") => Some(Self::IntStreamSum),
            (false, "java/util/stream/IntStream", "count", "()J") => Some(Self::IntStreamCount),
            (false, "java/util/stream/IntStream", "toArray", "()[I") => {
                Some(Self::IntStreamToArray)
            }
            (
                false,
                "java/util/stream/IntStream",
                "anyMatch",
                "(Ljava/util/function/IntPredicate;)Z",
            ) => Some(Self::IntStreamAnyMatch),
            (
                false,
                "java/util/stream/IntStream",
                "allMatch",
                "(Ljava/util/function/IntPredicate;)Z",
            ) => Some(Self::IntStreamAllMatch),
            (
                false,
                "java/util/stream/IntStream",
                "noneMatch",
                "(Ljava/util/function/IntPredicate;)Z",
            ) => Some(Self::IntStreamNoneMatch),
            (
                false,
                "java/util/stream/IntStream",
                "forEach" | "forEachOrdered",
                "(Ljava/util/function/IntConsumer;)V",
            ) => Some(Self::IntStreamForEach),
            (true, "java/util/stream/Collectors", "toList", "()Ljava/util/stream/Collector;") => {
                Some(Self::CollectorsToList)
            }
            (
                true,
                "java/util/stream/Collectors",
                "toUnmodifiableList",
                "()Ljava/util/stream/Collector;",
            ) => Some(Self::CollectorsToUnmodifiableList),
            (true, "java/util/stream/Collectors", "toSet", "()Ljava/util/stream/Collector;") => {
                Some(Self::CollectorsToSet)
            }
            (
                true,
                "java/util/stream/Collectors",
                "toUnmodifiableSet",
                "()Ljava/util/stream/Collector;",
            ) => Some(Self::CollectorsToUnmodifiableSet),
            (
                true,
                "java/util/stream/Collectors",
                "joining",
                "()Ljava/util/stream/Collector;",
            ) => Some(Self::CollectorsJoining0),
            (
                true,
                "java/util/stream/Collectors",
                "joining",
                "(Ljava/lang/CharSequence;)Ljava/util/stream/Collector;",
            ) => Some(Self::CollectorsJoining1),
            (
                true,
                "java/util/stream/Collectors",
                "joining",
                "(Ljava/lang/CharSequence;Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Ljava/util/stream/Collector;",
            ) => Some(Self::CollectorsJoining3),
            (
                true,
                "java/util/stream/Collectors",
                "toMap",
                "(Ljava/util/function/Function;Ljava/util/function/Function;)Ljava/util/stream/Collector;",
            ) => Some(Self::CollectorsToMap2),
            (
                true,
                "java/util/stream/Collectors",
                "toMap",
                "(Ljava/util/function/Function;Ljava/util/function/Function;Ljava/util/function/BinaryOperator;)Ljava/util/stream/Collector;",
            ) => Some(Self::CollectorsToMap3),
            (
                true,
                "java/util/stream/Collectors",
                "counting",
                "()Ljava/util/stream/Collector;",
            ) => Some(Self::CollectorsCounting),
            (true, "java/util/Comparator", "naturalOrder", "()Ljava/util/Comparator;") => {
                Some(Self::ComparatorNaturalOrder)
            }
            (true, "java/util/Comparator", "reverseOrder", "()Ljava/util/Comparator;") => {
                Some(Self::ComparatorReverseOrder)
            }
            (
                true,
                "java/util/Comparator",
                "comparing",
                "(Ljava/util/function/Function;)Ljava/util/Comparator;",
            ) => Some(Self::ComparatorComparing),
            (
                true,
                "java/util/Comparator",
                "comparingInt",
                "(Ljava/util/function/ToIntFunction;)Ljava/util/Comparator;",
            ) => Some(Self::ComparatorComparingInt),
            (false, "java/util/Comparator", "reversed", "()Ljava/util/Comparator;") => {
                Some(Self::ComparatorReversed)
            }
            (
                false,
                "java/util/Optional",
                "map",
                "(Ljava/util/function/Function;)Ljava/util/Optional;",
            ) => Some(Self::OptionalMap),
            (
                false,
                "java/util/Optional",
                "filter",
                "(Ljava/util/function/Predicate;)Ljava/util/Optional;",
            ) => Some(Self::OptionalFilter),
            (
                false,
                "java/util/Optional",
                "flatMap",
                "(Ljava/util/function/Function;)Ljava/util/Optional;",
            ) => Some(Self::OptionalFlatMap),
            (false, "java/util/Optional", "ifPresent", "(Ljava/util/function/Consumer;)V") => {
                Some(Self::OptionalIfPresent)
            }
            (
                false,
                "java/util/Optional",
                "ifPresentOrElse",
                "(Ljava/util/function/Consumer;Ljava/lang/Runnable;)V",
            ) => Some(Self::OptionalIfPresentOrElse),
            (
                false,
                "java/util/Optional",
                "orElseGet",
                "(Ljava/util/function/Supplier;)Ljava/lang/Object;",
            ) => Some(Self::OptionalOrElseGet),
            (false, "java/util/Optional", "orElseThrow", "()Ljava/lang/Object;") => {
                Some(Self::OptionalOrElseThrow0)
            }
            (
                false,
                "java/util/Optional",
                "orElseThrow",
                "(Ljava/util/function/Supplier;)Ljava/lang/Object;",
            ) => Some(Self::OptionalOrElseThrow1),
            (false, "java/util/Optional", "stream", "()Ljava/util/stream/Stream;") => {
                Some(Self::OptionalStream)
            }
            // --- Bounded hook-local pure Logger sink (SLF4J / Log4j / LogUtils) ---
            (
                true,
                "org/slf4j/LoggerFactory",
                "getLogger",
                "(Ljava/lang/String;)Lorg/slf4j/Logger;" | "(Ljava/lang/Class;)Lorg/slf4j/Logger;",
            ) => Some(Self::Slf4jGetLogger),
            (
                true,
                "org/apache/logging/log4j/LogManager",
                "getLogger",
                "()Lorg/apache/logging/log4j/Logger;",
            ) => Some(Self::Log4jGetLogger0),
            (
                true,
                "org/apache/logging/log4j/LogManager",
                "getLogger",
                "(Ljava/lang/String;)Lorg/apache/logging/log4j/Logger;"
                    | "(Ljava/lang/Class;)Lorg/apache/logging/log4j/Logger;"
                    | "(Ljava/lang/Object;)Lorg/apache/logging/log4j/Logger;",
            ) => Some(Self::Log4jGetLogger1),
            (true, "com/mojang/logging/LogUtils", "getLogger", "()Lorg/slf4j/Logger;") => {
                Some(Self::LogUtilsGetLogger)
            }
            (
                false,
                "org/slf4j/Logger" | "org/apache/logging/log4j/Logger",
                "info" | "warn" | "error" | "debug" | "trace" | "fatal",
                "(Ljava/lang/String;)V" | "(Ljava/lang/Object;)V",
            ) => Some(Self::LoggerLog1),
            (
                false,
                "org/slf4j/Logger" | "org/apache/logging/log4j/Logger",
                "info" | "warn" | "error" | "debug" | "trace" | "fatal",
                "(Ljava/lang/String;Ljava/lang/Object;)V"
                    | "(Ljava/lang/String;[Ljava/lang/Object;)V"
                    | "(Ljava/lang/String;Ljava/lang/Throwable;)V"
                    | "(Ljava/lang/Object;Ljava/lang/Throwable;)V",
            ) => Some(Self::LoggerLog2),
            (
                false,
                "org/slf4j/Logger" | "org/apache/logging/log4j/Logger",
                "info" | "warn" | "error" | "debug" | "trace" | "fatal",
                "(Ljava/lang/String;Ljava/lang/Object;Ljava/lang/Object;)V",
            ) => Some(Self::LoggerLog3),
            (
                false,
                "org/apache/logging/log4j/Logger",
                "log",
                "(Lorg/apache/logging/log4j/Level;Ljava/lang/String;)V"
                    | "(Lorg/apache/logging/log4j/Level;Ljava/lang/Object;)V",
            ) => Some(Self::LoggerLog2),
            (
                false,
                "org/apache/logging/log4j/Logger",
                "log",
                "(Lorg/apache/logging/log4j/Level;Ljava/lang/String;Ljava/lang/Object;)V"
                    | "(Lorg/apache/logging/log4j/Level;Ljava/lang/String;[Ljava/lang/Object;)V"
                    | "(Lorg/apache/logging/log4j/Level;Ljava/lang/String;Ljava/lang/Throwable;)V",
            ) => Some(Self::LoggerLog3),
            (
                false,
                "org/slf4j/Logger" | "org/apache/logging/log4j/Logger",
                "isDebugEnabled" | "isTraceEnabled",
                "()Z",
            ) => Some(Self::LoggerIsEnabled(false)),
            (
                false,
                "org/slf4j/Logger" | "org/apache/logging/log4j/Logger",
                "isInfoEnabled" | "isWarnEnabled" | "isErrorEnabled" | "isFatalEnabled",
                "()Z",
            ) => Some(Self::LoggerIsEnabled(true)),
            // --- Bounded hook-local Mixin CallbackInfo / CallbackInfoReturnable ---
            (
                false,
                "org/spongepowered/asm/mixin/injection/callback/CallbackInfo"
                    | "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
                "cancel",
                "()V",
            ) => Some(Self::CallbackInfoCancel),
            (
                false,
                "org/spongepowered/asm/mixin/injection/callback/CallbackInfo"
                    | "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
                "isCancelled",
                "()Z",
            ) => Some(Self::CallbackInfoIsCancelled),
            (
                false,
                "org/spongepowered/asm/mixin/injection/callback/CallbackInfo"
                    | "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
                "isCancellable",
                "()Z",
            ) => Some(Self::CallbackInfoIsCancellable),
            (
                false,
                "org/spongepowered/asm/mixin/injection/callback/CallbackInfo"
                    | "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
                "getId",
                "()Ljava/lang/String;",
            ) => Some(Self::CallbackInfoGetId),
            (
                false,
                "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
                "setReturnValue",
                "(Ljava/lang/Object;)V",
            ) => Some(Self::CallbackInfoSetReturnValue),
            (
                false,
                "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
                "getReturnValue",
                "()Ljava/lang/Object;",
            ) => Some(Self::CallbackInfoGetReturnValue),
            (
                false,
                "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
                "getReturnValueZ",
                "()Z",
            ) => Some(Self::CallbackInfoGetReturnValueBool),
            (
                false,
                "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
                "getReturnValueI" | "getReturnValueB" | "getReturnValueC" | "getReturnValueS",
                "()I" | "()B" | "()C" | "()S",
            ) => Some(Self::CallbackInfoGetReturnValueInt),
            (
                false,
                "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
                "getReturnValueJ",
                "()J",
            ) => Some(Self::CallbackInfoGetReturnValueLong),
            (
                false,
                "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
                "getReturnValueF",
                "()F",
            ) => Some(Self::CallbackInfoGetReturnValueFloat),
            (
                false,
                "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
                "getReturnValueD",
                "()D",
            ) => Some(Self::CallbackInfoGetReturnValueDouble),
            // --- Pure declarative DFU DataResult / Codec / MapCodec / RecordCodecBuilder ---
            (
                true,
                "com/mojang/serialization/DataResult",
                "success",
                "(Ljava/lang/Object;)Lcom/mojang/serialization/DataResult;",
            ) => Some(Self::DataResultSuccess),
            (
                true,
                "com/mojang/serialization/DataResult",
                "error",
                "(Ljava/util/function/Supplier;)Lcom/mojang/serialization/DataResult;",
            ) => Some(Self::DataResultError),
            (false, "com/mojang/serialization/DataResult", "isSuccess", "()Z") => {
                Some(Self::DataResultIsSuccess)
            }
            (false, "com/mojang/serialization/DataResult", "isError", "()Z") => {
                Some(Self::DataResultIsError)
            }
            (
                false,
                "com/mojang/serialization/DataResult",
                "result",
                "()Ljava/util/Optional;",
            ) => Some(Self::DataResultResult),
            (
                false,
                "com/mojang/serialization/DataResult",
                "error",
                "()Ljava/util/Optional;",
            ) => Some(Self::DataResultErrorOpt),
            (
                false,
                "com/mojang/serialization/DataResult",
                "getOrThrow" | "orThrow",
                "()Ljava/lang/Object;",
            ) => Some(Self::DataResultGetOrThrow0),
            (
                false,
                "com/mojang/serialization/DataResult",
                "getOrThrow",
                "(Ljava/util/function/Function;)Ljava/lang/Object;",
            ) => Some(Self::DataResultGetOrThrow1),
            (
                false,
                "com/mojang/serialization/DataResult",
                "map",
                "(Ljava/util/function/Function;)Lcom/mojang/serialization/DataResult;",
            ) => Some(Self::DataResultMap),
            (
                false,
                "com/mojang/serialization/DataResult",
                "flatMap",
                "(Ljava/util/function/Function;)Lcom/mojang/serialization/DataResult;",
            ) => Some(Self::DataResultFlatMap),
            (
                false,
                "com/mojang/serialization/DataResult",
                "promotePartial",
                "(Ljava/util/function/Consumer;)Lcom/mojang/serialization/DataResult;",
            ) => Some(Self::DataResultPromotePartial),
            (
                false,
                "com/mojang/serialization/Codec"
                    | "com/mojang/serialization/codecs/PrimitiveCodec"
                    | "com/mojang/serialization/Codec$ResultFunction",
                "fieldOf",
                "(Ljava/lang/String;)Lcom/mojang/serialization/MapCodec;",
            ) => Some(Self::CodecFieldOf),
            (
                false,
                "com/mojang/serialization/Codec"
                    | "com/mojang/serialization/codecs/PrimitiveCodec",
                "optionalFieldOf",
                "(Ljava/lang/String;)Lcom/mojang/serialization/MapCodec;",
            ) => Some(Self::CodecOptionalFieldOf1),
            (
                false,
                "com/mojang/serialization/Codec"
                    | "com/mojang/serialization/codecs/PrimitiveCodec",
                "optionalFieldOf",
                "(Ljava/lang/String;Ljava/lang/Object;)Lcom/mojang/serialization/MapCodec;",
            ) => Some(Self::CodecOptionalFieldOf2),
            (
                false,
                "com/mojang/serialization/MapCodec",
                "forGetter",
                "(Ljava/util/function/Function;)Lcom/mojang/serialization/codecs/RecordCodecBuilder;",
            ) => Some(Self::CodecForGetter),
            (
                false,
                "com/mojang/serialization/Codec"
                    | "com/mojang/serialization/codecs/PrimitiveCodec",
                "listOf",
                "()Lcom/mojang/serialization/Codec;",
            ) => Some(Self::CodecListOf),
            (
                false,
                "com/mojang/serialization/Codec"
                    | "com/mojang/serialization/codecs/PrimitiveCodec"
                    | "com/mojang/serialization/MapCodec",
                "xmap" | "comapFlatMap" | "flatXmap" | "flatComapMap",
                "(Ljava/util/function/Function;Ljava/util/function/Function;)Lcom/mojang/serialization/Codec;"
                    | "(Ljava/util/function/Function;Ljava/util/function/Function;)Lcom/mojang/serialization/MapCodec;",
            ) => Some(Self::CodecXmap),
            (
                true,
                "com/mojang/serialization/Codec" | "com/mojang/serialization/MapCodec",
                "unit",
                "(Ljava/lang/Object;)Lcom/mojang/serialization/Codec;"
                    | "(Ljava/util/function/Supplier;)Lcom/mojang/serialization/Codec;"
                    | "(Ljava/lang/Object;)Lcom/mojang/serialization/MapCodec;"
                    | "(Ljava/util/function/Supplier;)Lcom/mojang/serialization/MapCodec;",
            ) => Some(Self::CodecUnit),
            (
                false,
                "com/mojang/serialization/MapCodec",
                "codec",
                "()Lcom/mojang/serialization/Codec;",
            ) => Some(Self::CodecCodec),
            (
                true,
                "com/mojang/serialization/codecs/RecordCodecBuilder",
                "create",
                "(Ljava/util/function/Function;)Lcom/mojang/serialization/Codec;",
            ) => Some(Self::RecordCodecBuilderCreate),
            (
                true,
                "com/mojang/serialization/codecs/RecordCodecBuilder",
                "mapCodec",
                "(Ljava/util/function/Function;)Lcom/mojang/serialization/MapCodec;",
            ) => Some(Self::RecordCodecBuilderMapCodec),
            _ => {
                if !is_static
                    && class == "com/mojang/serialization/codecs/RecordCodecBuilder$Instance"
                    && name == "group"
                {
                    if let Some(n) = count_dfu_app_params(descriptor) {
                        return Some(Self::CodecInstanceGroup(n));
                    }
                }
                if !is_static && name == "apply" && is_products_apply(class, descriptor) {
                    return Some(Self::CodecProductsApply);
                }
                if is_static {
                    match (class, name, descriptor) {
                        ("com/google/common/collect/Lists", "newArrayList", "()Ljava/util/ArrayList;") => {
                            return Some(Self::GuavaNewList0("java/util/ArrayList"));
                        }
                        ("com/google/common/collect/Lists", "newLinkedList", "()Ljava/util/LinkedList;") => {
                            return Some(Self::GuavaNewList0("java/util/LinkedList"));
                        }
                        (
                            "com/google/common/collect/Lists",
                            "newArrayListWithExpectedSize" | "newArrayListWithCapacity",
                            "(I)Ljava/util/ArrayList;",
                        ) => return Some(Self::GuavaNewListCapacity),
                        (
                            "com/google/common/collect/Lists",
                            "newArrayList",
                            "([Ljava/lang/Object;)Ljava/util/ArrayList;",
                        ) => return Some(Self::GuavaNewListArray),
                        (
                            "com/google/common/collect/Lists",
                            "newArrayList",
                            "(Ljava/lang/Iterable;)Ljava/util/ArrayList;",
                        ) => return Some(Self::GuavaNewListIterable),
                        ("com/google/common/collect/Sets", "newHashSet", "()Ljava/util/HashSet;") => {
                            return Some(Self::GuavaNewSet0("java/util/HashSet"));
                        }
                        (
                            "com/google/common/collect/Sets",
                            "newLinkedHashSet",
                            "()Ljava/util/LinkedHashSet;",
                        ) => return Some(Self::GuavaNewSet0("java/util/LinkedHashSet")),
                        (
                            "com/google/common/collect/Sets",
                            "newHashSet",
                            "([Ljava/lang/Object;)Ljava/util/HashSet;",
                        ) => return Some(Self::GuavaNewSetArray),
                        (
                            "com/google/common/collect/Sets",
                            "newHashSet",
                            "(Ljava/lang/Iterable;)Ljava/util/HashSet;",
                        ) => return Some(Self::GuavaNewSetIterable),
                        ("com/google/common/collect/Maps", "newHashMap", "()Ljava/util/HashMap;") => {
                            return Some(Self::GuavaNewMap0("java/util/HashMap"));
                        }
                        (
                            "com/google/common/collect/Maps",
                            "newLinkedHashMap",
                            "()Ljava/util/LinkedHashMap;",
                        ) => return Some(Self::GuavaNewMap0("java/util/LinkedHashMap")),
                        (
                            "com/google/common/collect/Maps",
                            "newHashMapWithExpectedSize",
                            "(I)Ljava/util/HashMap;",
                        ) => return Some(Self::GuavaNewMapCapacity),
                        _ => {}
                    }
                }
                None
            }
        }
    }

    fn stack_effect(self) -> (usize, i32) {
        match self {
            // 0 args -> 1 slot
            Self::CollectionsEmptyList
            | Self::CollectionsEmptySet
            | Self::CollectionsEmptyMap
            | Self::OptionalEmpty
            | Self::StreamEmpty
            | Self::IntStreamEmpty
            | Self::CollectorsToList
            | Self::CollectorsToUnmodifiableList
            | Self::CollectorsToSet
            | Self::CollectorsToUnmodifiableSet
            | Self::CollectorsJoining0
            | Self::CollectorsCounting
            | Self::ComparatorNaturalOrder
            | Self::ComparatorReverseOrder
            | Self::Log4jGetLogger0
            | Self::LogUtilsGetLogger
            | Self::GuavaNewList0(_)
            | Self::GuavaNewSet0(_)
            | Self::GuavaNewMap0(_) => (0, 1),
            Self::ListOf(n) | Self::SetOf(n) | Self::EnumSetOf(n) => {
                (usize::from(n), 1 - i32::from(n))
            }
            Self::MapOfPairs(p) => {
                let n = usize::from(p) * 2;
                (n, 1 - n as i32)
            }
            Self::CodecInstanceGroup(n) => (usize::from(n) + 1, -(i32::from(n))),
            // 1 slot -> 0 slots
            Self::CollectionClear
            | Self::IteratorRemove
            | Self::CollectionsReverse
            | Self::KotlinCheckNotNull1
            | Self::CallbackInfoCancel => (1, -1),
            // 2 slots -> 0 slots
            Self::KotlinCheckNotNull
            | Self::MapPutAll
            | Self::StringBuilderSetLength
            | Self::ArraysFillInt
            | Self::ArraysFillObj
            | Self::IterableForEach
            | Self::StreamForEach
            | Self::IntStreamForEach
            | Self::OptionalIfPresent
            | Self::ListSort
            | Self::MapForEach
            | Self::LoggerLog1
            | Self::CallbackInfoSetReturnValue
            | Self::KotlinLambdaSuperInit => (2, -2),
            // 3 slots -> 0 slots
            Self::ListAddAt | Self::OptionalIfPresentOrElse | Self::LoggerLog2 => (3, -3),
            // 4 slots -> 0 slots
            Self::LoggerLog3 => (4, -4),
            // 1 slot -> 1 slot
            Self::ObjectsRequireNonNull
            | Self::ObjectsIsNull
            | Self::ObjectsNonNull
            | Self::ObjectsHashCode
            | Self::ObjectsToString
            | Self::ObjectHashCode
            | Self::ObjectToString
            | Self::ObjectGetClass
            | Self::ClassGetName
            | Self::ClassGetSimpleName
            | Self::ClassIsEnum
            | Self::ClassIsPrimitive
            | Self::ClassGetEnumConstants
            | Self::EnumSetNoneOf
            | Self::EnumSetAllOf
            | Self::EnumSetCopyOf
            | Self::EnumSetComplementOf
            | Self::CollectionStream
            | Self::StreamOf1
            | Self::StreamOfArray
            | Self::StreamOfNullable
            | Self::ArraysStreamObj
            | Self::ArraysStreamInt
            | Self::IntStreamOfArray
            | Self::StreamDistinct
            | Self::StreamSorted0
            | Self::StreamToList
            | Self::StreamFindFirst
            | Self::StreamToArray0
            | Self::IntStreamBoxed
            | Self::IntStreamSum
            | Self::IntStreamToArray
            | Self::CollectorsJoining1
            | Self::ComparatorComparing
            | Self::ComparatorComparingInt
            | Self::ComparatorReversed
            | Self::OptionalOrElseThrow0
            | Self::OptionalStream
            | Self::Slf4jGetLogger
            | Self::Log4jGetLogger1
            | Self::LoggerIsEnabled(_)
            | Self::CallbackInfoIsCancelled
            | Self::CallbackInfoIsCancellable
            | Self::CallbackInfoGetId
            | Self::CallbackInfoGetReturnValue
            | Self::CallbackInfoGetReturnValueBool
            | Self::CallbackInfoGetReturnValueInt
            | Self::CallbackInfoGetReturnValueFloat
            | Self::DataResultSuccess
            | Self::DataResultError
            | Self::DataResultIsSuccess
            | Self::DataResultIsError
            | Self::DataResultResult
            | Self::DataResultErrorOpt
            | Self::DataResultGetOrThrow0
            | Self::CodecListOf
            | Self::CodecUnit
            | Self::CodecCodec
            | Self::RecordCodecBuilderCreate
            | Self::RecordCodecBuilderMapCodec
            | Self::BoxBoolean
            | Self::UnboxBoolean
            | Self::BooleanParseBoolean
            | Self::BoxByte
            | Self::UnboxByte
            | Self::BoxShort
            | Self::UnboxShort
            | Self::BoxChar
            | Self::UnboxChar
            | Self::BoxInt
            | Self::UnboxInt
            | Self::IntParseInt
            | Self::IntToString
            | Self::BoxFloat
            | Self::UnboxFloat
            | Self::FloatIsNaN
            | Self::FloatIsFinite
            | Self::FloatParseFloat
            | Self::StringLength
            | Self::StringIsEmpty
            | Self::StringToLowerCase
            | Self::StringToUpperCase
            | Self::StringTrim
            | Self::StringStrip
            | Self::StringHashCode
            | Self::StringToString
            | Self::CollectionSize
            | Self::CollectionIsEmpty
            | Self::IterableIterator
            | Self::CollectionToArray
            | Self::ListOfArray
            | Self::ListCopyOf
            | Self::IteratorHasNext
            | Self::IteratorNext
            | Self::MapKeySet
            | Self::MapValues
            | Self::MapEntrySet
            | Self::MapCopyOf
            | Self::MapEntryGetKey
            | Self::MapEntryGetValue
            | Self::SetOfArray
            | Self::SetCopyOf
            | Self::CollectionsSingletonList
            | Self::CollectionsSingleton
            | Self::CollectionsUnmodifiableCopy
            | Self::ArraysAsList
            | Self::StringBuilderToString
            | Self::StringBuilderLength
            | Self::StringBuilderIsEmpty
            | Self::OptionalOf
            | Self::OptionalOfNullable
            | Self::OptionalIsPresent
            | Self::OptionalIsEmpty
            | Self::OptionalGet
            | Self::EnumName
            | Self::EnumOrdinal
            | Self::ThrowableGetMessage
            | Self::ThrowableGetCause
            | Self::GuavaNewListCapacity
            | Self::GuavaNewListArray
            | Self::GuavaNewListIterable
            | Self::GuavaNewSetArray
            | Self::GuavaNewSetIterable
            | Self::GuavaNewMapCapacity
            | Self::StringValueOf(
                StringConcatArg::Boolean
                | StringConcatArg::Char
                | StringConcatArg::Int
                | StringConcatArg::Float
                | StringConcatArg::Ref
                | StringConcatArg::Byte
                | StringConcatArg::Short
                | StringConcatArg::String,
            ) => (1, 0),
            // 1 slot -> 2 slots
            Self::UnboxLong
            | Self::UnboxDouble
            | Self::LongParseLong
            | Self::DoubleParseDouble
            | Self::StreamCount
            | Self::IntStreamCount
            | Self::CallbackInfoGetReturnValueLong
            | Self::CallbackInfoGetReturnValueDouble => (1, 1),
            // 2 slots -> 1 slot
            Self::ObjectsRequireNonNullMsg
            | Self::ObjectsEquals
            | Self::ObjectsToStringDefault
            | Self::ObjectEquals
            | Self::IntCompare
            | Self::FloatCompare
            | Self::StringEquals
            | Self::StringEqualsIgnoreCase
            | Self::StringStartsWith
            | Self::StringEndsWith
            | Self::StringContains
            | Self::StringConcat
            | Self::StringSubstring1
            | Self::StringCharAt
            | Self::StringIndexOfChar
            | Self::StringIndexOfStr
            | Self::StringLastIndexOfChar
            | Self::StringLastIndexOfStr
            | Self::StringCompareTo
            | Self::StringFormat2
            | Self::StringFormatted
            | Self::StringToLowerCaseLocale
            | Self::StringToUpperCaseLocale
            | Self::ClassIsInstance
            | Self::ClassCast
            | Self::ClassIsAssignableFrom
            | Self::EnumValueOf
            | Self::EnumSetOfVarargs
            | Self::StreamConcat
            | Self::IntStreamRange
            | Self::IntStreamRangeClosed
            | Self::StreamMap
            | Self::StreamFilter
            | Self::StreamFlatMap
            | Self::StreamPeek
            | Self::StreamSorted1
            | Self::StreamMapToInt
            | Self::StreamCollect
            | Self::StreamAnyMatch
            | Self::StreamAllMatch
            | Self::StreamNoneMatch
            | Self::StreamToArrayTyped
            | Self::StreamReduce1
            | Self::StreamMinMax(_)
            | Self::IntStreamMap
            | Self::IntStreamFilter
            | Self::IntStreamMapToObj
            | Self::IntStreamAnyMatch
            | Self::IntStreamAllMatch
            | Self::IntStreamNoneMatch
            | Self::CollectorsToMap2
            | Self::OptionalMap
            | Self::OptionalFilter
            | Self::OptionalFlatMap
            | Self::OptionalOrElseGet
            | Self::OptionalOrElseThrow1
            | Self::CollectionRemoveIf
            | Self::DataResultGetOrThrow1
            | Self::DataResultMap
            | Self::DataResultFlatMap
            | Self::DataResultPromotePartial
            | Self::CodecFieldOf
            | Self::CodecOptionalFieldOf1
            | Self::CodecForGetter
            | Self::CollectionAdd
            | Self::CollectionAddAll
            | Self::ListGet
            | Self::ListRemoveIndex
            | Self::CollectionRemoveObj
            | Self::CollectionContains
            | Self::ListIndexOf
            | Self::ListLastIndexOf
            | Self::CollectionToArrayTyped
            | Self::MapGet
            | Self::MapRemove
            | Self::MapContainsKey
            | Self::MapContainsValue
            | Self::CollectionsSingletonMap
            | Self::ArraysCopyOfRef
            | Self::ArraysCopyOfInt
            | Self::ArraysEqualsInt
            | Self::ArraysEqualsObj
            | Self::OptionalOrElse
            | Self::EnumCompareTo
            | Self::BoxLong
            | Self::BoxDouble
            | Self::LongToString
            | Self::DoubleIsNaN
            | Self::DoubleIsFinite
            | Self::StringValueOf(StringConcatArg::Long | StringConcatArg::Double)
            | Self::StringBuilderAppend(
                StringConcatArg::Boolean
                | StringConcatArg::Char
                | StringConcatArg::Int
                | StringConcatArg::Float
                | StringConcatArg::Ref
                | StringConcatArg::Byte
                | StringConcatArg::Short
                | StringConcatArg::String,
            ) => (2, -1),
            // 3 slots -> 1 slot
            Self::StringSubstring2
            | Self::StringReplaceChar
            | Self::StringReplaceSeq
            | Self::StringFormatLocale
            | Self::ListSet
            | Self::ListSubList
            | Self::MapPut
            | Self::MapPutIfAbsent
            | Self::MapGetOrDefault
            | Self::MapComputeIfAbsent
            | Self::StreamLimit
            | Self::StreamSkip
            | Self::StreamReduce2
            | Self::CollectorsJoining3
            | Self::CollectorsToMap3
            | Self::CodecOptionalFieldOf2
            | Self::CodecXmap
            | Self::CodecProductsApply
            | Self::StringBuilderAppend(StringConcatArg::Long | StringConcatArg::Double) => (3, -2),
            // 4 slots -> 1 slot
            Self::LongCompare | Self::DoubleCompare | Self::MapMerge => (4, -3),
        }
    }

    fn elem_effect(self) -> (usize, i32) {
        match self {
            Self::CollectionsEmptyList
            | Self::CollectionsEmptySet
            | Self::CollectionsEmptyMap
            | Self::OptionalEmpty
            | Self::StreamEmpty
            | Self::IntStreamEmpty
            | Self::CollectorsToList
            | Self::CollectorsToUnmodifiableList
            | Self::CollectorsToSet
            | Self::CollectorsToUnmodifiableSet
            | Self::CollectorsJoining0
            | Self::CollectorsCounting
            | Self::ComparatorNaturalOrder
            | Self::ComparatorReverseOrder
            | Self::Log4jGetLogger0
            | Self::LogUtilsGetLogger
            | Self::GuavaNewList0(_)
            | Self::GuavaNewSet0(_)
            | Self::GuavaNewMap0(_) => (0, 1),
            Self::ListOf(n) | Self::SetOf(n) | Self::EnumSetOf(n) => {
                (usize::from(n), 1 - i32::from(n))
            }
            Self::MapOfPairs(p) => {
                let n = usize::from(p) * 2;
                (n, 1 - n as i32)
            }
            Self::CodecInstanceGroup(n) => (usize::from(n) + 1, -(i32::from(n))),
            Self::CollectionClear
            | Self::IteratorRemove
            | Self::CollectionsReverse
            | Self::KotlinCheckNotNull1
            | Self::CallbackInfoCancel => (1, -1),
            Self::KotlinCheckNotNull
            | Self::MapPutAll
            | Self::StringBuilderSetLength
            | Self::ArraysFillInt
            | Self::ArraysFillObj
            | Self::IterableForEach
            | Self::StreamForEach
            | Self::IntStreamForEach
            | Self::OptionalIfPresent
            | Self::ListSort
            | Self::MapForEach
            | Self::LoggerLog1
            | Self::CallbackInfoSetReturnValue
            | Self::KotlinLambdaSuperInit => (2, -2),
            Self::ListAddAt | Self::OptionalIfPresentOrElse | Self::LoggerLog2 => (3, -3),
            Self::LoggerLog3 => (4, -4),
            Self::MapMerge => (4, -3),
            Self::StringSubstring2
            | Self::StringReplaceChar
            | Self::StringReplaceSeq
            | Self::StringFormatLocale
            | Self::ListSet
            | Self::ListSubList
            | Self::MapPut
            | Self::MapPutIfAbsent
            | Self::MapGetOrDefault
            | Self::MapComputeIfAbsent
            | Self::StreamReduce2
            | Self::CollectorsJoining3
            | Self::CollectorsToMap3
            | Self::CodecOptionalFieldOf2
            | Self::CodecXmap
            | Self::CodecProductsApply => (3, -2),
            Self::ObjectsRequireNonNullMsg
            | Self::ObjectsEquals
            | Self::ObjectsToStringDefault
            | Self::ObjectEquals
            | Self::IntCompare
            | Self::LongCompare
            | Self::FloatCompare
            | Self::DoubleCompare
            | Self::StringEquals
            | Self::StringEqualsIgnoreCase
            | Self::StringStartsWith
            | Self::StringEndsWith
            | Self::StringContains
            | Self::StringConcat
            | Self::StringSubstring1
            | Self::StringCharAt
            | Self::StringIndexOfChar
            | Self::StringIndexOfStr
            | Self::StringLastIndexOfChar
            | Self::StringLastIndexOfStr
            | Self::StringCompareTo
            | Self::StringFormat2
            | Self::StringFormatted
            | Self::StringToLowerCaseLocale
            | Self::StringToUpperCaseLocale
            | Self::ClassIsInstance
            | Self::ClassCast
            | Self::ClassIsAssignableFrom
            | Self::EnumValueOf
            | Self::EnumSetOfVarargs
            | Self::StreamConcat
            | Self::IntStreamRange
            | Self::IntStreamRangeClosed
            | Self::StreamMap
            | Self::StreamFilter
            | Self::StreamFlatMap
            | Self::StreamPeek
            | Self::StreamLimit
            | Self::StreamSkip
            | Self::StreamSorted1
            | Self::StreamMapToInt
            | Self::StreamCollect
            | Self::StreamAnyMatch
            | Self::StreamAllMatch
            | Self::StreamNoneMatch
            | Self::StreamToArrayTyped
            | Self::StreamReduce1
            | Self::StreamMinMax(_)
            | Self::IntStreamMap
            | Self::IntStreamFilter
            | Self::IntStreamMapToObj
            | Self::IntStreamAnyMatch
            | Self::IntStreamAllMatch
            | Self::IntStreamNoneMatch
            | Self::CollectorsToMap2
            | Self::OptionalMap
            | Self::OptionalFilter
            | Self::OptionalFlatMap
            | Self::OptionalOrElseGet
            | Self::OptionalOrElseThrow1
            | Self::CollectionRemoveIf
            | Self::DataResultGetOrThrow1
            | Self::DataResultMap
            | Self::DataResultFlatMap
            | Self::DataResultPromotePartial
            | Self::CodecFieldOf
            | Self::CodecOptionalFieldOf1
            | Self::CodecForGetter
            | Self::CollectionAdd
            | Self::CollectionAddAll
            | Self::ListGet
            | Self::ListRemoveIndex
            | Self::CollectionRemoveObj
            | Self::CollectionContains
            | Self::ListIndexOf
            | Self::ListLastIndexOf
            | Self::CollectionToArrayTyped
            | Self::MapGet
            | Self::MapRemove
            | Self::MapContainsKey
            | Self::MapContainsValue
            | Self::CollectionsSingletonMap
            | Self::ArraysCopyOfRef
            | Self::ArraysCopyOfInt
            | Self::ArraysEqualsInt
            | Self::ArraysEqualsObj
            | Self::StringBuilderAppend(_)
            | Self::OptionalOrElse
            | Self::EnumCompareTo => (2, -1),
            _ => (1, 0),
        }
    }
}

/// Count `Lcom/mojang/datafixers/kinds/App;` parameters (1..=16) for `RecordCodecBuilder$Instance.group`.
fn count_dfu_app_params(descriptor: &str) -> Option<u8> {
    let close = descriptor.find(')')?;
    let body = descriptor.strip_prefix('(')?[..close - 1].as_bytes();
    let ret = &descriptor[close + 1..];
    let unit = b"Lcom/mojang/datafixers/kinds/App;";
    if body.is_empty() || !body.len().is_multiple_of(unit.len()) {
        return None;
    }
    let count = body.len() / unit.len();
    if !(1..=16).contains(&count) {
        return None;
    }
    for chunk in body.chunks_exact(unit.len()) {
        if chunk != unit {
            return None;
        }
    }
    let expected_ret = format!("Lcom/mojang/datafixers/Products$P{count};");
    if ret == expected_ret {
        Some(count as u8)
    } else {
        None
    }
}

/// `true` when `(class, descriptor)` is `com/mojang/datafixers/Products$P{1..=16}.apply(Applicative, Function*)App`.
fn is_products_apply(class: &str, descriptor: &str) -> bool {
    let Some(suffix) = class.strip_prefix("com/mojang/datafixers/Products$P") else {
        return false;
    };
    let Ok(n) = suffix.parse::<u8>() else {
        return false;
    };
    if !(1..=16).contains(&n) {
        return false;
    }
    let expected_fn = match n {
        1 => "Ljava/util/function/Function;".to_string(),
        2 => "Ljava/util/function/BiFunction;".to_string(),
        k => format!("Lcom/mojang/datafixers/util/Function{k};"),
    };
    let expected = format!(
        "(Lcom/mojang/datafixers/kinds/Applicative;{expected_fn})Lcom/mojang/datafixers/kinds/App;"
    );
    descriptor == expected
}

/// Count `Ljava/lang/Object;` parameters in `(... )<ret>` for `List.of` / `Set.of` / `Map.of`.
fn count_object_params(descriptor: &str, ret: &str) -> Option<u8> {
    let rest = descriptor.strip_prefix('(')?.strip_suffix(ret)?;
    let body = rest.strip_suffix(')')?;
    let unit = "Ljava/lang/Object;";
    if !body.len().is_multiple_of(unit.len()) {
        return None;
    }
    let count = body.len() / unit.len();
    for chunk in body.as_bytes().chunks_exact(unit.len()) {
        if chunk != unit.as_bytes() {
            return None;
        }
    }
    u8::try_from(count).ok()
}

/// `invokespecial <init>` on an arena value object: records the exact
/// `(class, descriptor, arguments)` into the arena slot `new` reserved.
#[derive(Clone, Debug)]
enum Insn {
    Nop,
    IConst(i32),
    Ldc(LdcConst),
    Ldc2(Ldc2Const),
    FConst(f32),
    AConstNull,
    ILoad(usize),
    FLoad(usize),
    ALoad(usize),
    LLoad(usize),
    DLoad(usize),
    IStore(usize),
    FStore(usize),
    AStore(usize),
    LStore(usize),
    DStore(usize),
    Pop,
    Pop2,
    Dup,
    Dup2,
    Swap,
    IAdd,
    ISub,
    IMul,
    IDiv,
    IRem,
    INeg,
    IInc { slot: usize, delta: i32 },
    FAdd,
    FSub,
    FMul,
    FDiv,
    FNeg,
    LAdd,
    LSub,
    LMul,
    LDiv,
    LRem,
    LNeg,
    LShl,
    LShr,
    LUShr,
    LAnd,
    LOr,
    LXor,
    IShl,
    IShr,
    IUShr,
    IAnd,
    IOr,
    IXor,
    FRem,
    I2B,
    I2C,
    I2S,
    DupX1,
    DupX2,
    Dup2X1,
    Dup2X2,
    /// `new` — allocate one hook-local arena value object. The class must be
    /// constructible on the loaded shim surface; `invokespecial <init>` then
    /// fills in the constructor record.
    NewObject {
        /// Internal name of the allocated class.
        class: String,
    },
    /// `invokespecial <init>` on an arena value object: records the exact
    /// `(class, descriptor, arguments)` into the arena slot `new` reserved.
    InvokeInit {
        /// Internal name of the constructed class.
        class: String,
        /// The `<init>` descriptor, already parsed for argument kinds.
        descriptor: String,
        /// Declared parameter kinds, in push order.
        params: Vec<WideType>,
    },
    /// `invokespecial java/lang/Object.<init>()V` or `java/lang/Record.<init>()V`:
    /// verified root super-constructor no-op on a non-null receiver (`this` or
    /// arena object).
    InvokeSuperInit,
    /// `newarray`/`anewarray` — allocate one arena array (retaining the exact
    /// element internal class for `anewarray`).
    NewArray {
        kind: ArrayKind,
        element_class: Option<String>,
    },
    /// `checkcast` — fail-closed runtime assignability check against the loaded
    /// shim surface inheritance graph.
    CheckCast {
        target: String,
    },
    /// `instanceof` — JVMS §6.5 runtime assignability predicate (`null` → `0`).
    InstanceOf {
        target: String,
    },
    /// `invokespecial java/lang/Enum.<init>(Ljava/lang/String;I)V`.
    InvokeEnumInit,
    /// `0xBF athrow`: pop throwable reference, dispatch to local exception handler,
    /// or fail closed with `VmError::UncaughtException`.
    AThrow,
    /// `invokedynamic` → `java/lang/invoke/StringConcatFactory`.
    StringConcat {
        recipe: String,
        static_constants: Vec<String>,
        params: Vec<StringConcatArg>,
    },
    /// `invokedynamic` → `java/lang/runtime/ObjectMethods.bootstrap` (Java 21 records).
    RecordObjectMethod {
        op: RecordMethodOp,
        record_class: String,
        fields: Vec<(String, String, WideType)>,
    },
    /// `invokedynamic` → `java/lang/invoke/LambdaMetafactory` (bounded closure).
    MakeLambda {
        sam_interface: String,
        sam_method: String,
        impl_owner: String,
        impl_name: String,
        impl_descriptor: String,
        impl_is_static: bool,
        capture_types: Vec<WideType>,
    },
    /// `invokeinterface`/`invokevirtual` against an allowlisted pure JDK
    /// functional-interface SAM method backed by an arena `Lambda`.
    InvokeSam {
        interface: String,
        method: String,
        params: Vec<WideType>,
        result: Option<WideType>,
    },
    /// Method-level pure JDK/Kotlin intrinsic (boxing, `Objects`, `String`).
    PureJdkCall(PureJdkOp),
    /// Widened `ldc`/`ldc_w` of a non-forbidden `CONSTANT_Class` literal -> interned `ClassToken`.
    LdcClass(String),
    /// Read-only pure immutable JDK/Kotlin/DFU/Log4j static constant field (`getstatic`).
    PureConst(PureConstKind),
    /// Read `Vec3.x` / `.y` / `.z` (`axis` = `0`/`1`/`2`) from an arena `Vec3`.
    ReadVec3Coord(u8),
    /// Read `AABB.minX..maxZ` (`axis` = `0..=5`) from an arena `AABB`.
    ReadAabbCoord(u8),
    /// `arraylength`.
    ArrayLength,
    /// `*aload`.
    ArrayLoad(ArrayKind),
    /// `*astore`.
    ArrayStore(ArrayKind),
    DAdd,
    DSub,
    DMul,
    DDiv,
    DRem,
    DNeg,
    I2L,
    I2F,
    I2D,
    L2I,
    L2F,
    L2D,
    F2I,
    F2L,
    F2D,
    D2I,
    D2L,
    D2F,
    FCmpL,
    FCmpG,
    LCmp,
    DCmpL,
    DCmpG,
    If { op: CmpOp, target: usize },
    IfICmp { op: CmpOp, target: usize },
    IfACmp {
        op: CmpOp,
        target: usize,
    },
    IfNull {
        target: usize,
        /// `true` for `ifnonnull`, `false` for `ifnull`.
        non_null: bool,
    },
    Goto {
        target: usize,
    },
    TableSwitch {
        min: i32,
        targets: Vec<usize>,
        default: usize,
    },
    LookupSwitch {
        keys: Vec<i32>,
        targets: Vec<usize>,
        default: usize,
    },
    GetField(ModFieldRef),
    PutField(ModFieldRef),
    GetStatic(ModFieldRef),
    PutStatic(ModFieldRef),
    Invoke(HostCallKind),
    InvokeMod(ModHostCall),
    Return,
    IReturn,
    FReturn,
    LReturn,
    DReturn,
    AReturn,
}

impl Insn {
    /// Successor instruction indexes for control flow. Fall-through is
    /// represented as `Some(pc + 1)` by the caller — an instruction whose
    /// `falls_through` is `true` has `pc + 1` as a successor when `pc`
    /// is not the last index.
    fn falls_through(&self) -> bool {
        !matches!(
            self,
            Self::Goto { .. }
                | Self::Return
                | Self::IReturn
                | Self::FReturn
                | Self::LReturn
                | Self::DReturn
                | Self::AReturn
                | Self::AThrow
                | Self::TableSwitch { .. }
                | Self::LookupSwitch { .. }
        )
    }

    /// Every `Insn` variant that is specific to the widened subset.
    /// The narrow executor uses this to fail closed instead of guessing
    /// a category-1 interpretation for category-2 state.
    fn is_wide_only(&self) -> bool {
        matches!(
            self,
            Self::Ldc2(_)
                | Self::AConstNull
                | Self::LLoad(_)
                | Self::DLoad(_)
                | Self::LStore(_)
                | Self::DStore(_)
                | Self::Pop2
                | Self::Dup2
                | Self::LAdd
                | Self::LSub
                | Self::LMul
                | Self::LDiv
                | Self::LRem
                | Self::LNeg
                | Self::LShl
                | Self::LShr
                | Self::LUShr
                | Self::LAnd
                | Self::LOr
                | Self::LXor
                | Self::DAdd
                | Self::DSub
                | Self::DMul
                | Self::DDiv
                | Self::DRem
                | Self::DNeg
                | Self::I2L
                | Self::I2D
                | Self::L2I
                | Self::L2F
                | Self::L2D
                | Self::F2L
                | Self::F2D
                | Self::D2I
                | Self::D2L
                | Self::D2F
                | Self::LCmp
                | Self::DCmpL
                | Self::DCmpG
                | Self::IfACmp { .. }
                | Self::IfNull { .. }
                | Self::TableSwitch { .. }
                | Self::LookupSwitch { .. }
                | Self::GetField(_)
                | Self::PutField(_)
                | Self::GetStatic(_)
                | Self::PutStatic(_)
                | Self::InvokeMod(_)
                | Self::LReturn
                | Self::DReturn
                | Self::AReturn
                // Bitwise/shift/narrowing and the arena forms all need the
                // widened value universe or the hook-local arena, so the
                // narrow profile keeps rejecting them exactly as before.
                | Self::IShl
                | Self::IShr
                | Self::IUShr
                | Self::IAnd
                | Self::IOr
                | Self::IXor
                | Self::FRem
                | Self::I2B
                | Self::I2C
                | Self::I2S
                | Self::DupX1
                | Self::DupX2
                | Self::Dup2X1
                | Self::Dup2X2
                | Self::NewObject { .. }
                | Self::InvokeInit { .. }
                | Self::InvokeSuperInit
                | Self::InvokeEnumInit
                | Self::AThrow
                | Self::NewArray { .. }
                | Self::CheckCast { .. }
                | Self::InstanceOf { .. }
                | Self::StringConcat { .. }
                | Self::RecordObjectMethod { .. }
                | Self::MakeLambda { .. }
                | Self::InvokeSam { .. }
                | Self::PureJdkCall(_)
                | Self::LdcClass(_)
                | Self::PureConst(_)
                | Self::ReadVec3Coord(_)
                | Self::ReadAabbCoord(_)
                | Self::ArrayLength
                | Self::ArrayLoad(_)
                | Self::ArrayStore(_)
        )
    }

    /// `(min_slots_on_stack, slot_delta)` for the operand stack, in JVMS
    /// §2.6.1 *slot* units (a `long`/`double` is two slots).
    fn stack_effect(&self) -> (usize, i32) {
        match self {
            Self::Nop | Self::IInc { .. } => (0, 0),
            Self::IConst(_) | Self::Ldc(_) | Self::FConst(_) | Self::AConstNull => (0, 1),
            Self::Ldc2(c) => (0, c.value_type().slot_width() as i32),
            Self::ILoad(_) | Self::FLoad(_) | Self::ALoad(_) => (0, 1),
            Self::LLoad(_) | Self::DLoad(_) => (0, 2),
            Self::IStore(_) | Self::FStore(_) | Self::AStore(_) => (1, -1),
            Self::LStore(_) | Self::DStore(_) => (2, -2),
            Self::Pop => (1, -1),
            Self::Pop2 => (2, -2),
            Self::Dup => (1, 1),
            Self::Dup2 => (2, 2),
            // `dup_x1` is defined only for two category-1 values.
            Self::DupX1 => (2, 1),
            // `dup_x2`/`dup2_x1`/`dup2_x2` each have a category-1 and a
            // category-2 form. The depth-only verifier cannot tell them apart,
            // so the minimum is the *smaller* form's requirement and the delta
            // is identical for both forms; the interpreter re-checks at run
            // time and a lowering fails closed (see `element_effect`).
            Self::DupX2 => (3, 1),
            Self::Dup2X1 => (3, 2),
            Self::Dup2X2 => (4, 2),
            Self::Swap => (2, 0),
            Self::IAdd
            | Self::ISub
            | Self::IMul
            | Self::IDiv
            | Self::IRem
            | Self::IShl
            | Self::IShr
            | Self::IUShr
            | Self::IAnd
            | Self::IOr
            | Self::IXor
            | Self::FAdd
            | Self::FSub
            | Self::FMul
            | Self::FDiv
            | Self::FRem
            | Self::FCmpL
            | Self::FCmpG => (2, -1),
            Self::LAdd
            | Self::LSub
            | Self::LMul
            | Self::LDiv
            | Self::LRem
            | Self::LAnd
            | Self::LOr
            | Self::LXor
            | Self::DAdd
            | Self::DSub
            | Self::DMul
            | Self::DDiv
            | Self::DRem => (4, -2),
            // `lcmp`/`dcmpl`/`dcmpg` pop two category-2 values (four slots)
            // and push one `int`, so the slot delta is three.
            Self::LCmp | Self::DCmpL | Self::DCmpG => (4, -3),
            Self::LShl | Self::LShr | Self::LUShr => (3, -1),
            Self::INeg | Self::FNeg | Self::I2F | Self::F2I => (1, 0),
            // Narrowing conversions keep the slot count: `int` → `byte`/
            // `char`/`short` is still one `int` slot (JVMS §6.5 i2b/i2c/i2s).
            Self::I2B | Self::I2C | Self::I2S => (1, 0),
            Self::NewObject { .. } => (0, 1),
            Self::NewArray { .. } => (1, 0),
            Self::CheckCast { .. } | Self::InstanceOf { .. } => (1, 0),
            Self::InvokeSuperInit => (1, -1),
            Self::InvokeEnumInit => (3, -3),
            Self::AThrow => (1, -1),
            Self::StringConcat { params, .. } => {
                let pops: usize = params.iter().map(|p| p.slot_width()).sum();
                (pops, 1 - pops as i32)
            }
            Self::RecordObjectMethod { op, .. } => match op {
                RecordMethodOp::ToString | RecordMethodOp::HashCode => (1, 0),
                RecordMethodOp::Equals => (2, -1),
            },
            Self::MakeLambda { capture_types, .. } => {
                let pops: usize = capture_types.iter().map(|t| t.slot_width()).sum();
                (pops, 1 - pops as i32)
            }
            Self::InvokeSam { params, result, .. } => {
                let pops = 1 + params.iter().map(|t| t.slot_width()).sum::<usize>();
                let push = result.map_or(0, WideType::slot_width) as i32;
                (pops, push - pops as i32)
            }
            Self::PureJdkCall(op) => op.stack_effect(),
            Self::LdcClass(_) | Self::PureConst(_) => (0, 1),
            Self::ReadVec3Coord(_) | Self::ReadAabbCoord(_) => (1, 1),
            Self::ArrayLength => (1, 0),
            Self::ArrayLoad(kind) => (2, kind.value_width() as i32 - 2),
            Self::ArrayStore(kind) => {
                let width = kind.value_width() as i32;
                ((2 + width) as usize, -(2 + width))
            }
            Self::InvokeInit { params, .. } => {
                let pops = 1 + params.iter().map(|param| param.slot_width()).sum::<usize>();
                (pops, -(pops as i32))
            }
            Self::LNeg | Self::DNeg => (2, 0),
            Self::I2L | Self::I2D => (1, 1),
            Self::L2I | Self::L2F | Self::D2I | Self::D2F => (2, -1),
            Self::L2D | Self::D2L => (2, 0),
            Self::F2L | Self::F2D => (1, 1),
            Self::If { .. } | Self::IfNull { .. } => (1, -1),
            Self::IfICmp { .. } | Self::IfACmp { .. } => (2, -2),
            Self::TableSwitch { .. } | Self::LookupSwitch { .. } => (1, -1),
            Self::Goto { .. } => (0, 0),
            Self::GetField(field) | Self::GetStatic(field) => {
                let width = field.value_type.slot_width() as i32;
                if matches!(self, Self::GetField(_)) {
                    (1, width - 1)
                } else {
                    (0, width)
                }
            }
            Self::PutField(field) => {
                let width = field.value_type.slot_width() as i32;
                ((1 + width) as usize, -(1 + width))
            }
            Self::PutStatic(field) => {
                let width = field.value_type.slot_width() as i32;
                (width as usize, -width)
            }
            Self::Invoke(kind) => {
                let sig = kind.signature();
                let pops = sig.params.len() + usize::from(sig.receiver.is_some());
                (pops, -(pops as i32) + i32::from(sig.result.is_some()))
            }
            Self::InvokeMod(kind) => {
                let sig = kind.signature();
                let pops = sig.slot_pops();
                (pops, -(pops as i32) + sig.slot_result() as i32)
            }
            Self::Return => (0, 0),
            Self::IReturn | Self::FReturn | Self::AReturn => (1, -1),
            Self::LReturn | Self::DReturn => (2, -2),
        }
    }

    /// `(min_elements_on_stack, element_delta)` — the same effect counted
    /// in *stack elements* rather than slots, which is what a memory-based
    /// WebAssembly operand stack addresses. `None` means the element
    /// effect is form-dependent (`pop2`/`dup2` either consume one
    /// category-2 value or two category-1 values, and only a full type
    /// inference could say which), so a lowering must fail closed.
    fn element_effect(&self) -> Option<(usize, i32)> {
        Some(match self {
            // JVMS §6.5 `pop2`/`dup2` have two forms each; the depth-only
            // verifier cannot distinguish them. `dup_x2`/`dup2_x1`/`dup2_x2`
            // are the same defect in the shuffles: their category-1 and
            // category-2 forms move a different number of elements.
            Self::Pop2 | Self::Dup2 | Self::DupX2 | Self::Dup2X1 | Self::Dup2X2 => return None,
            Self::LAdd
            | Self::LSub
            | Self::LMul
            | Self::LDiv
            | Self::LRem
            | Self::LAnd
            | Self::LOr
            | Self::LXor
            | Self::DAdd
            | Self::DSub
            | Self::DMul
            | Self::DDiv
            | Self::DRem
            | Self::LCmp
            | Self::DCmpL
            | Self::DCmpG => (2, -1),
            Self::LShl | Self::LShr | Self::LUShr => (2, -1),
            Self::I2L | Self::I2D | Self::F2L | Self::F2D => (1, 0),
            Self::L2I | Self::L2F | Self::L2D | Self::D2I | Self::D2L | Self::D2F => (1, 0),
            Self::LStore(_) | Self::DStore(_) => (1, -1),
            Self::LLoad(_) | Self::DLoad(_) => (0, 1),
            Self::Ldc2(_) => (0, 1),
            Self::LNeg | Self::DNeg => (1, 0),
            Self::GetField(field) => (1, field.value_type.slot_width() as i32 - 1),
            Self::GetStatic(field) => (0, field.value_type.slot_width() as i32),
            Self::PutField(_) => (2, -2),
            Self::PutStatic(_) => (1, -1),
            Self::InvokeMod(kind) => {
                let sig = kind.signature();
                let pops = sig.elem_pops();
                (pops, -(pops as i32) + i32::from(sig.result.is_some()))
            }
            Self::StringConcat { params, .. } => {
                let pops = params.len();
                (pops, 1 - pops as i32)
            }
            Self::MakeLambda { capture_types, .. } => {
                let pops = capture_types.len();
                (pops, 1 - pops as i32)
            }
            Self::InvokeSam { params, result, .. } => {
                let pops = 1 + params.len();
                (pops, i32::from(result.is_some()) - pops as i32)
            }
            Self::PureJdkCall(op) => op.elem_effect(),
            Self::LdcClass(_) | Self::PureConst(_) => (0, 1),
            Self::ReadVec3Coord(_) | Self::ReadAabbCoord(_) => (1, 0),
            Self::LReturn | Self::DReturn => (1, -1),
            other => other.stack_effect(),
        })
    }
}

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
enum DecodeError {
    Vm(VmError),
}

type DResult<T> = Result<T, DecodeError>;

fn verr(e: VmError) -> DecodeError {
    DecodeError::Vm(e)
}

/// Decoded result of one instruction: the [`Insn`] plus its byte width.
struct Decoded {
    insn: Insn,
    width: usize,
}

fn operand_u1_at(code: &[u8], at: usize, i: usize) -> DResult<u8> {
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
struct VerifiedExceptionHandler {
    start_idx: usize,
    end_idx: usize,
    handler_idx: usize,
    catch_type: Option<String>,
}

/// A method that survived the full static verifier: every opcode is
/// allowlisted, every operand and branch target is in bounds and on an
/// instruction boundary, every `invoke*` resolves to a [`HostCallKind`],
/// and a dataflow pass proves operand-stack depth never exceeds
/// `max_stack` and agrees at every merge. `insns` is in decode order;
/// `offsets[i]` is the JVMS byte offset of `insns[i]`.
#[derive(Clone, Debug)]
pub struct VerifiedMethod {
    /// Internal name of the class declaring this method.
    pub class_name: String,
    /// Direct superclass internal name, if any.
    pub super_class: Option<String>,
    /// Method name.
    pub name: String,
    /// Method descriptor.
    pub descriptor: String,
    /// Declared `max_locals`; locals are zero-initialized to `None`.
    pub max_locals: usize,
    /// Declared `max_stack` (already proven `<= MAX_OPERAND_STACK`).
    pub max_stack: usize,
    /// Original `code_length`.
    pub code_length: usize,
    insns: Vec<Insn>,
    offsets: Vec<usize>,
    /// Verified local exception handlers in JVMS declaration order.
    exception_handlers: Vec<VerifiedExceptionHandler>,
    /// Pre-verified same-class synthetic lambda implementation targets
    /// referenced by `Insn::MakeLambda` inside this method.
    lambda_targets: BTreeMap<(String, String), VerifiedMethod>,
}

impl VerifiedMethod {
    /// Number of decoded instructions.
    pub fn instruction_count(&self) -> usize {
        self.insns.len()
    }

    /// JVMS byte offsets of each decoded instruction, in order.
    pub fn instruction_offsets(&self) -> &[usize] {
        &self.offsets
    }

    /// `true` when the method contains at least one instruction that only
    /// the widened subset can execute (`long`/`double` values, switches,
    /// mod-owned fields, or multi-subsystem host calls). Callers use this
    /// to choose [`execute_verified_wide_method`] over
    /// [`execute_verified_method`], which rejects those instructions
    /// instead of guessing a category-1 meaning.
    pub fn needs_widened_executor(&self) -> bool {
        !self.exception_handlers.is_empty() || self.insns.iter().any(|insn| insn.is_wide_only())
    }
}

/// Which opcode/gate set a verification pass enforces.
///
/// [`WidenProfile::Narrow`] is the historical category-1 subset
/// (`verify_subset_method`); [`WidenProfile::Wide`] adds the category-2
/// and structural widening (`verify_wide_method`). The two profiles share
/// one decoder so a widening can never silently change what an existing
/// narrow method means — every added opcode is rejected by the narrow
/// profile before it decodes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WidenProfile {
    /// The original subset: category-1 values, no field access, no
    /// switch, no `ifnull`/`if_acmp*`, no `areturn`/`lreturn`/`dreturn`.
    Narrow,
    /// The widened subset: `long`/`double`, `tableswitch`/
    /// `lookupswitch`, `ifnull`/`ifnonnull`/`if_acmp*`, mod-owned field
    /// access, all return forms, and multi-subsystem host calls.
    Wide,
}

/// Which operand of a branch-bearing instruction a recorded edge fills.
#[derive(Clone, Copy, Debug)]
enum BranchSlot {
    /// The single target of `if*`/`goto`.
    Only,
    /// `tableswitch` jump-table entry.
    TableIndex(usize),
    /// `tableswitch` default target.
    TableDefault,
    /// `lookupswitch` keyed entry.
    LookupIndex(usize),
    /// `lookupswitch` default target.
    LookupDefault,
}

/// One control-flow edge recorded during pass 1 and resolved to an
/// instruction index in pass 2.
#[derive(Clone, Copy, Debug)]
struct BranchRef {
    /// Byte offset of the branch instruction.
    at: usize,
    /// Raw byte target, checked against the instruction boundary map.
    target: usize,
    slot: BranchSlot,
}

/// Everything one decode pass needs. Keeping it in one struct avoids a
/// seven-parameter decoder and keeps the profile gate in one place.
struct DecodeCtx<'a> {
    code: &'a [u8],
    cp: &'a ConstantPool,
    own_class: &'a str,
    bootstrap_methods: &'a [BootstrapMethod],
    class_methods: &'a [ParsedMethod],
    profile: WidenProfile,
    branches: Vec<BranchRef>,
}

/// Opcodes only the widened profile accepts. The narrow profile rejects
/// every one of them with [`VmError::DisallowedOpcode`] before decoding a
/// single operand, so its contract is byte-for-byte what it always was.
fn is_wide_opcode(opcode: u8) -> bool {
    matches!(
        opcode,
        0x01
            | 0x09
            | 0x0A
            | 0x0E
            | 0x0F
            | 0x13
            | 0x14
            | 0x16
            | 0x18
            | 0x1E..=0x21
            | 0x26..=0x29
            // primitive/reference array loads and stores
            | 0x2E..=0x35
            | 0x37
            | 0x39
            | 0x3F..=0x42
            | 0x47..=0x4A
            | 0x4F..=0x56
            | 0x58
            | 0x5A
            | 0x5B
            | 0x5C
            | 0x5D
            | 0x5E
            | 0x61
            | 0x63
            | 0x65
            | 0x67
            | 0x69
            | 0x6B
            | 0x6D
            | 0x6F
            | 0x71
            | 0x72
            | 0x73
            | 0x75
            | 0x77
            | 0x78
            | 0x79
            | 0x7A
            | 0x7B
            | 0x7C
            | 0x7D
            | 0x7E
            | 0x7F
            | 0x80
            | 0x81
            | 0x82
            | 0x83
            | 0x87..=0x90
            | 0x91..=0x93
            | 0x96..=0x98
            | 0xA5
            | 0xA6
            | 0xAA
            | 0xAB
            | 0xAD
            | 0xAF
            | 0xB0
            | 0xB2..=0xB5
            | 0xB7
            | 0xBA
            | 0xBB
            | 0xBC
            | 0xBD
            | 0xBE
            | 0xBF
            | 0xC0
            | 0xC1
            | 0xC6
            | 0xC7
            | 0xC8
    )
}

/// Assign one resolved branch target to the instruction's branch slot.
/// `false` means the decoded instruction does not carry that slot, which
/// would be an internal inconsistency, never hostile input.
fn assign_branch(insn: &mut Insn, slot: BranchSlot, target: usize) -> bool {
    match (insn, slot) {
        (Insn::If { target: t, .. }, BranchSlot::Only)
        | (Insn::IfICmp { target: t, .. }, BranchSlot::Only)
        | (Insn::IfACmp { target: t, .. }, BranchSlot::Only)
        | (Insn::IfNull { target: t, .. }, BranchSlot::Only)
        | (Insn::Goto { target: t }, BranchSlot::Only) => {
            *t = target;
            true
        }
        (Insn::TableSwitch { targets, .. }, BranchSlot::TableIndex(index)) => {
            match targets.get_mut(index) {
                Some(t) => {
                    *t = target;
                    true
                }
                None => false,
            }
        }
        (Insn::TableSwitch { default, .. }, BranchSlot::TableDefault) => {
            *default = target;
            true
        }
        (Insn::LookupSwitch { targets, .. }, BranchSlot::LookupIndex(index)) => {
            match targets.get_mut(index) {
                Some(t) => {
                    *t = target;
                    true
                }
                None => false,
            }
        }
        (Insn::LookupSwitch { default, .. }, BranchSlot::LookupDefault) => {
            *default = target;
            true
        }
        _ => false,
    }
}

/// Statically verify `class`'s `(name, descriptor)` method for subset
/// execution. Fails closed on: method missing or codeless; `code_length`
/// `>` [`MAX_CODE_LENGTH`]; `max_stack` `>` [`MAX_OPERAND_STACK`];
/// `max_locals` `>` [`MAX_LOCAL_SLOTS`]; any opcode outside the subset
/// table ([`VmError::DisallowedOpcode`] — this is where `new`,
/// `anewarray`, `athrow`, `monitorenter`, `invokedynamic`, field access,
/// `invokespecial`, `tableswitch`, `areturn`, ... all die); any operand
/// running past `code_length`; any constant-pool index out of range or
/// of the wrong tag; any `ldc` of a non-`Integer`/`Float`/`String`
/// constant; any `invoke*` target that is forbidden ([`VmError::ForbiddenHostClass`]
/// — `java/lang/Runtime`, `java/lang/ProcessBuilder`, `javax/naming/*`,
/// `java/lang/reflect/*`, `java/io/*`, `java/net/*`, `sun/*`, ...) or
/// simply not allowlisted ([`VmError::UnknownHostCall`] /
/// [`VmError::HostSignatureMismatch`]); any branch target outside the
/// code array or landing inside a multi-byte instruction
/// ([`VmError::BadBranchTarget`]); fall-through off the end of the code;
/// and any provable operand-stack underflow, depth beyond `max_stack`,
/// or merge with inconsistent depth.
///
/// Verification runs entirely before execution — a method that returns
/// `Err` here never runs a single instruction.
pub fn verify_subset_method(
    class: &ParsedClassMethods,
    name: &str,
    descriptor: &str,
) -> Result<VerifiedMethod, VmError> {
    verify_with_profile(class, name, descriptor, WidenProfile::Narrow)
}

/// Statically verify a method against the **widened** subset.
///
/// Everything [`verify_subset_method`] proves still holds, and in
/// addition the method may use JVMS §2.11.1 category-2 `long`/`double`
/// values (with dual-slot local accounting), `aconst_null`, `ldc2_w`,
/// `tableswitch`/`lookupswitch`, `if_acmp*`/`ifnull`/`ifnonnull`,
/// `areturn`/`lreturn`/`dreturn`, `pop2`/`dup2`, the widened
/// `getfield`/`putfield`/`getstatic`/`putstatic` form (mod-owned scalar
/// fields only), and the multi-subsystem [`ModHostCall`] allowlist.
///
/// The security boundary is unchanged: reflection, process/OS/IO/network
/// classes, `new`/`anewarray`/`athrow`/`monitorenter`/`invokedynamic`,
/// and every unknown class, method, or field still fail closed before a
/// single instruction executes. Field access to any class other than the
/// one being verified — `net/minecraft/*`, `java/*`, loader API classes,
/// or another mod's class — is [`VmError::ForbiddenFieldAccess`].
pub fn verify_wide_method(
    class: &ParsedClassMethods,
    name: &str,
    descriptor: &str,
) -> Result<VerifiedMethod, VmError> {
    verify_with_profile(class, name, descriptor, WidenProfile::Wide)
}

fn verify_with_profile(
    class: &ParsedClassMethods,
    name: &str,
    descriptor: &str,
    profile: WidenProfile,
) -> Result<VerifiedMethod, VmError> {
    let mut visiting = BTreeSet::new();
    verify_with_profile_inner(class, name, descriptor, profile, &mut visiting)
}

fn verify_with_profile_inner(
    class: &ParsedClassMethods,
    name: &str,
    descriptor: &str,
    profile: WidenProfile,
    visiting: &mut BTreeSet<(String, String)>,
) -> Result<VerifiedMethod, VmError> {
    let sig = format!("{name}{descriptor}");
    let method = class
        .methods
        .iter()
        .find(|m| m.name == name && m.descriptor == descriptor)
        .ok_or(VmError::MethodNotFound(sig.clone()))?;
    if method.code.is_empty() {
        return Err(VmError::MethodHasNoCode(sig));
    }
    if method.code.len() > MAX_CODE_LENGTH {
        return Err(VmError::CodeTooLong {
            length: method.code.len(),
            max: MAX_CODE_LENGTH,
        });
    }
    if usize::from(method.max_stack) > MAX_OPERAND_STACK {
        return Err(VmError::StackTooDeep {
            max_stack: usize::from(method.max_stack),
            max: MAX_OPERAND_STACK,
        });
    }
    if usize::from(method.max_locals) > MAX_LOCAL_SLOTS {
        return Err(VmError::TooManyLocals {
            max_locals: usize::from(method.max_locals),
            max: MAX_LOCAL_SLOTS,
        });
    }

    // Pass 1: linear decode. Build the instruction list and the
    // byte-offset → instruction-index boundary map in the same sweep so
    // the branch pass can prove every target lands on an instruction.
    let code: &[u8] = &method.code;
    let mut insns: Vec<Insn> = Vec::new();
    let mut offsets: Vec<usize> = Vec::new();
    let mut offset_to_index: HashMap<usize, usize> = HashMap::new();
    let mut ctx = DecodeCtx {
        code,
        cp: &class.cp,
        own_class: &class.class_name,
        bootstrap_methods: &class.bootstrap_methods,
        class_methods: &class.methods,
        profile,
        branches: Vec::new(),
    };
    let mut pos = 0usize;
    while pos < code.len() {
        offset_to_index.insert(pos, insns.len());
        // Forward branch targets are not yet decodable as instruction
        // indexes, so decode records raw byte targets; pass 2 resolves
        // them against the completed boundary map.
        let decoded = decode_insn(&mut ctx, pos).map_err(VmError::from)?;
        offsets.push(pos);
        insns.push(decoded.insn);
        pos += decoded.width;
    }
    if insns.is_empty() {
        return Err(VmError::Malformed("empty method code"));
    }

    // Pass 2: resolve recorded branch targets to instruction indexes.
    // A target outside the code array or not on an instruction boundary
    // (inside a multi-byte instruction) is a hard failure.
    for branch in &ctx.branches {
        let Some(&ti) = offset_to_index.get(&branch.target) else {
            return Err(VmError::BadBranchTarget {
                offset: branch.at,
                target: branch.target as i64,
            });
        };
        let Some(&ai) = offset_to_index.get(&branch.at) else {
            return Err(VmError::Malformed("branch offset not decoded"));
        };
        if !assign_branch(&mut insns[ai], branch.slot, ti) {
            return Err(VmError::Malformed("branch slot mismatch"));
        }
    }

    // Pass 2b: validate and resolve `Code.exception_table` handlers.
    // Narrow profile rejects exception handlers so its historical contract is
    // unchanged; wide profile verifies every handler range, target boundary,
    // and catch_type class (rejecting forbidden classes at verify time).
    let mut exception_handlers: Vec<VerifiedExceptionHandler> =
        Vec::with_capacity(method.exception_table.len());
    if !method.exception_table.is_empty() {
        if profile == WidenProfile::Narrow {
            return Err(VmError::DisallowedOpcode {
                offset: 0,
                opcode: 0xBF,
            });
        }
        if method.max_stack < 1 {
            return Err(VmError::VerifyStackOverflow { offset: 0 });
        }
        for h in &method.exception_table {
            let start_pc = usize::from(h.start_pc);
            let end_pc = usize::from(h.end_pc);
            let handler_pc = usize::from(h.handler_pc);
            if start_pc >= end_pc || end_pc > code.len() {
                return Err(VmError::Malformed("exception_table range out of bounds"));
            }
            let Some(&start_idx) = offset_to_index.get(&start_pc) else {
                return Err(VmError::BadBranchTarget {
                    offset: start_pc,
                    target: start_pc as i64,
                });
            };
            let end_idx = if end_pc == code.len() {
                insns.len()
            } else {
                let Some(&idx) = offset_to_index.get(&end_pc) else {
                    return Err(VmError::BadBranchTarget {
                        offset: start_pc,
                        target: end_pc as i64,
                    });
                };
                idx
            };
            let Some(&handler_idx) = offset_to_index.get(&handler_pc) else {
                return Err(VmError::BadBranchTarget {
                    offset: start_pc,
                    target: handler_pc as i64,
                });
            };
            if let Some(catch_cls) = h.catch_type.as_deref() {
                if is_forbidden_class(catch_cls) {
                    return Err(VmError::ForbiddenHostClass {
                        offset: handler_pc,
                        class: catch_cls.to_string(),
                    });
                }
            }
            exception_handlers.push(VerifiedExceptionHandler {
                start_idx,
                end_idx,
                handler_idx,
                catch_type: h.catch_type.clone(),
            });
        }
    }

    // Pass 3: dataflow stack-depth proof, in JVMS stack *slots*. Each
    // instruction gets a proven entry depth; merges must agree exactly,
    // depth must never exceed max_stack, and no path may fall off the
    // end of the code. Exception handlers enter with the caught Throwable
    // reference as the sole element on the stack (entry depth = 1).
    let mut depth: Vec<Option<usize>> = vec![None; insns.len()];
    let mut worklist: Vec<usize> = vec![0];
    depth[0] = Some(0);
    for h in &exception_handlers {
        match depth[h.handler_idx] {
            Some(prev) if prev != 1 => {
                return Err(VmError::VerifyStackMerge {
                    offset: offsets[h.handler_idx],
                    depth_a: prev,
                    depth_b: 1,
                });
            }
            Some(_) => {}
            None => {
                depth[h.handler_idx] = Some(1);
                worklist.push(h.handler_idx);
            }
        }
    }
    while let Some(pc) = worklist.pop() {
        let entry = depth[pc].ok_or(VmError::Malformed(
            "stack depth proof reached an unassigned offset",
        ))?;
        let (need, delta) = insns[pc].stack_effect();
        if entry < need {
            return Err(VmError::VerifyStackUnderflow {
                offset: offsets[pc],
            });
        }
        let exit = (entry as i32 + delta) as usize;
        if exit > usize::from(method.max_stack) {
            return Err(VmError::VerifyStackOverflow {
                offset: offsets[pc],
            });
        }
        let mut successors: Vec<usize> = Vec::with_capacity(4);
        match &insns[pc] {
            Insn::If { target, .. }
            | Insn::IfICmp { target, .. }
            | Insn::IfACmp { target, .. }
            | Insn::IfNull { target, .. } => {
                successors.push(*target);
                successors.push(pc + 1);
            }
            Insn::Goto { target } => successors.push(*target),
            Insn::TableSwitch {
                targets, default, ..
            }
            | Insn::LookupSwitch {
                targets, default, ..
            } => {
                successors.extend(targets.iter().copied());
                successors.push(*default);
            }
            _ if insns[pc].falls_through() => successors.push(pc + 1),
            _ => {}
        }
        for succ in successors {
            if succ >= insns.len() {
                return Err(VmError::VerifyFallThrough {
                    offset: offsets[pc],
                });
            }
            match depth[succ] {
                Some(prev) if prev != exit => {
                    return Err(VmError::VerifyStackMerge {
                        offset: offsets[succ],
                        depth_a: prev,
                        depth_b: exit,
                    });
                }
                Some(_) => {}
                None => {
                    depth[succ] = Some(exit);
                    worklist.push(succ);
                }
            }
        }
    }

    // Pass 4: local-slot bounds — every load/store/iinc slot (and the
    // second slot a category-2 `long`/`double` occupies) must be inside
    // the declared `max_locals`.
    for insn in &insns {
        let slot = match insn {
            Insn::ILoad(s)
            | Insn::FLoad(s)
            | Insn::ALoad(s)
            | Insn::IStore(s)
            | Insn::FStore(s)
            | Insn::AStore(s)
            | Insn::IInc { slot: s, .. } => Some((*s, 1usize)),
            Insn::LLoad(s) | Insn::DLoad(s) | Insn::LStore(s) | Insn::DStore(s) => {
                Some((*s, 2usize))
            }
            _ => None,
        };
        if let Some((s, width)) = slot {
            if s.saturating_add(width) > usize::from(method.max_locals) {
                return Err(VmError::LocalIndexOutOfBounds { index: s });
            }
        }
    }

    // Pass 5: statically verify every same-class synthetic lambda body
    // referenced by `MakeLambda` before a single instruction runs.
    let mut lambda_targets: BTreeMap<(String, String), VerifiedMethod> = BTreeMap::new();
    if profile == WidenProfile::Wide {
        let key = (method.name.clone(), method.descriptor.clone());
        visiting.insert(key.clone());
        for insn in &insns {
            if let Insn::MakeLambda {
                impl_owner,
                impl_name,
                impl_descriptor,
                ..
            } = insn
            {
                if impl_owner == &class.class_name {
                    let target_key = (impl_name.clone(), impl_descriptor.clone());
                    if !lambda_targets.contains_key(&target_key) && !visiting.contains(&target_key)
                    {
                        let verified_target = verify_with_profile_inner(
                            class,
                            impl_name,
                            impl_descriptor,
                            profile,
                            visiting,
                        )?;
                        lambda_targets.insert(target_key, verified_target);
                    }
                }
            }
        }
        visiting.remove(&key);
    }

    Ok(VerifiedMethod {
        class_name: class.class_name.clone(),
        super_class: (!class.super_class.is_empty()).then(|| class.super_class.clone()),
        name: method.name.clone(),
        descriptor: method.descriptor.clone(),
        max_locals: usize::from(method.max_locals),
        max_stack: usize::from(method.max_stack),
        code_length: code.len(),
        insns,
        offsets,
        exception_handlers,
        lambda_targets,
    })
}

/// Read one big-endian `s4` operand, failing closed past `code_length`.
fn read_s4(code: &[u8], at: usize, pos: usize) -> DResult<i32> {
    let slice = code
        .get(pos..pos + 4)
        .ok_or_else(|| verr(VmError::TruncatedInstruction { offset: at }))?;
    Ok(i32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Skip the `tableswitch`/`lookupswitch` alignment padding: the default
/// operand starts at the next 4-byte boundary measured from the start of
/// the code array. JVMS §6.5 requires the padding bytes to be zero; a
/// non-zero byte is a malformed switch, not padding.
fn skip_switch_padding(code: &[u8], at: usize) -> DResult<usize> {
    let mut pos = at + 1;
    while !pos.is_multiple_of(4) {
        let byte = *code
            .get(pos)
            .ok_or_else(|| verr(VmError::TruncatedInstruction { offset: at }))?;
        if byte != 0 {
            return Err(verr(VmError::MalformedSwitch { offset: at }));
        }
        pos += 1;
    }
    Ok(pos)
}

/// Element kind of one `*aload` (JVMS §6.5 opcode numbers: `iaload` … `saload`).
fn array_kind_of_load(opcode: u8) -> ArrayKind {
    match opcode {
        0x2E => ArrayKind::Int,
        0x2F => ArrayKind::Long,
        0x30 => ArrayKind::Float,
        0x31 => ArrayKind::Double,
        0x32 => ArrayKind::Ref,
        0x33 => ArrayKind::Byte,
        0x34 => ArrayKind::Char,
        _ => ArrayKind::Short,
    }
}

/// Element kind of one `*astore` (JVMS §6.5 opcode numbers).
fn array_kind_of_store(opcode: u8) -> ArrayKind {
    match opcode {
        0x4F => ArrayKind::Int,
        0x50 => ArrayKind::Long,
        0x51 => ArrayKind::Float,
        0x52 => ArrayKind::Double,
        0x53 => ArrayKind::Ref,
        0x54 => ArrayKind::Byte,
        0x55 => ArrayKind::Char,
        _ => ArrayKind::Short,
    }
}

/// Decode `new`: the class must be a hook-local arena value object, which the
/// loaded shim surface proves by carrying an `<init>` for it.
///
/// This is the whole allocation boundary. `java/lang/Object`,
/// `java/lang/StringBuilder`, reflection targets, IO/network/process classes,
/// and any class the extracted surface does not describe are rejected here —
/// before execution — so the "no arbitrary allocation" property of the VM is
/// unchanged, and only value objects the shim itself constructs become
/// expressible.
fn decode_new(ctx: &DecodeCtx<'_>, at: usize, index: u16) -> DResult<Decoded> {
    let class = ctx.cp.class_name(index, "new class")?;
    if is_forbidden_class(class) {
        return Err(verr(VmError::ForbiddenHostClass {
            offset: at,
            class: class.to_string(),
        }));
    }
    if !arena_constructible(class, None) {
        return Err(verr(VmError::UnsupportedAllocation {
            offset: at,
            class: class.to_string(),
        }));
    }
    Ok(Decoded {
        insn: Insn::NewObject {
            class: class.to_string(),
        },
        width: 3,
    })
}

/// Decode `invokespecial`. Accepts:
/// 1. `java/lang/Object.<init>()V` and `java/lang/Record.<init>()V` (the
///    provably pure root super-constructor calls present at the head of nearly
///    every Java class/record constructor), and
/// 2. `<init>` on an arena value object whose exact constructor the loaded
///    shim surface declares.
/// Private methods, arbitrary `super` calls with unknown side effects, and
/// interface `invokespecial` calls remain rejected.
fn decode_invoke_special(ctx: &DecodeCtx<'_>, at: usize, index: u16) -> DResult<Decoded> {
    let (class, name, descriptor) = ctx.cp.method_ref(index)?;
    if name != "<init>" {
        return Err(verr(VmError::UnknownHostCall {
            offset: at,
            class: class.to_string(),
            method: name.to_string(),
            descriptor: descriptor.to_string(),
        }));
    }
    if is_forbidden_class(class) {
        return Err(verr(VmError::ForbiddenHostClass {
            offset: at,
            class: class.to_string(),
        }));
    }
    if matches!(class, "java/lang/Object" | "java/lang/Record") && descriptor == "()V" {
        return Ok(Decoded {
            insn: Insn::InvokeSuperInit,
            width: 3,
        });
    }
    if class == "java/lang/Enum" && descriptor == "(Ljava/lang/String;I)V" {
        return Ok(Decoded {
            insn: Insn::InvokeEnumInit,
            width: 3,
        });
    }
    if class == "kotlin/jvm/internal/Lambda" && descriptor == "(I)V" {
        return Ok(Decoded {
            insn: Insn::PureJdkCall(PureJdkOp::KotlinLambdaSuperInit),
            width: 3,
        });
    }
    if !arena_constructible(class, Some(descriptor)) {
        return Err(verr(VmError::UnsupportedAllocation {
            offset: at,
            class: class.to_string(),
        }));
    }
    let parsed = parse_method_descriptor(descriptor).ok_or_else(|| {
        verr(VmError::BadConstantKind {
            offset: at,
            ctx: "constructor descriptor",
        })
    })?;
    Ok(Decoded {
        insn: Insn::InvokeInit {
            class: class.to_string(),
            descriptor: descriptor.to_string(),
            params: parsed.params,
        },
        width: 3,
    })
}

/// Decode `checkcast` (`0xC0`) or `instanceof` (`0xC1`).
fn decode_type_check(
    ctx: &DecodeCtx<'_>,
    at: usize,
    index: u16,
    is_instanceof: bool,
) -> DResult<Decoded> {
    let target = ctx.cp.class_name(index, "checkcast/instanceof class")?;
    if let Some(base) = strip_array_base_class(target) {
        if is_forbidden_class(base) {
            return Err(verr(VmError::ForbiddenHostClass {
                offset: at,
                class: target.to_string(),
            }));
        }
    }
    Ok(Decoded {
        insn: if is_instanceof {
            Insn::InstanceOf {
                target: target.to_string(),
            }
        } else {
            Insn::CheckCast {
                target: target.to_string(),
            }
        },
        width: 3,
    })
}

/// Decode `invokedynamic` (`0xBA`) for the bounded safe bootstrap allowlist:
/// 1. `java/lang/invoke/StringConcatFactory.makeConcatWithConstants` / `makeConcat`
/// 2. `java/lang/runtime/ObjectMethods.bootstrap` (Java 21 `record` synthesis)
/// 3. `java/lang/invoke/LambdaMetafactory.metafactory` / non-serializable `altMetafactory`
///    targeting either a same-class method or an allowlisted host method.
/// Every other bootstrap fails closed at verification time.
fn decode_invoke_dynamic(
    ctx: &DecodeCtx<'_>,
    at: usize,
    index: u16,
    zero_a: u8,
    zero_b: u8,
) -> DResult<Decoded> {
    if zero_a != 0 || zero_b != 0 {
        return Err(verr(VmError::Malformed(
            "invokedynamic trailing zero bytes must be 0",
        )));
    }
    let (bsm_index, cs_name, cs_desc) = ctx.cp.invoke_dynamic(index)?;
    let Some(bsm) = ctx.bootstrap_methods.get(usize::from(bsm_index)) else {
        return Err(verr(VmError::Malformed(
            "invokedynamic bootstrap_method_attr_index out of range",
        )));
    };
    let (bsm_ref_kind, bsm_ref_idx) = ctx
        .cp
        .method_handle(bsm.bootstrap_method_ref, "bootstrap method handle")?;
    if bsm_ref_kind != 6 {
        return Err(verr(VmError::UnsupportedInvokeDynamic {
            offset: at,
            bootstrap: format!("ref_kind:{bsm_ref_kind}"),
        }));
    }
    let (bsm_owner, bsm_name, _bsm_desc) = ctx.cp.method_ref(bsm_ref_idx)?;
    match (bsm_owner, bsm_name) {
        ("java/lang/invoke/StringConcatFactory", "makeConcatWithConstants") => {
            let params = parse_concat_params(cs_desc).ok_or_else(|| {
                verr(VmError::BadConstantKind {
                    offset: at,
                    ctx: "StringConcatFactory call-site descriptor",
                })
            })?;
            let Some(&recipe_idx) = bsm.arguments.first() else {
                return Err(verr(VmError::Malformed(
                    "StringConcatFactory missing recipe argument",
                )));
            };
            let recipe = ctx
                .cp
                .string_const(recipe_idx, "StringConcatFactory recipe")?
                .to_string();
            let mut static_constants = Vec::with_capacity(bsm.arguments.len().saturating_sub(1));
            for &arg_idx in bsm.arguments.iter().skip(1) {
                static_constants.push(ctx.cp.bootstrap_static_arg(arg_idx, at)?);
            }
            let dyn_slots = recipe.chars().filter(|&c| c == '\u{0001}').count();
            let static_slots = recipe.chars().filter(|&c| c == '\u{0002}').count();
            if dyn_slots != params.len() || static_slots != static_constants.len() {
                return Err(verr(VmError::Malformed(
                    "StringConcatFactory recipe placeholder count mismatch",
                )));
            }
            Ok(Decoded {
                insn: Insn::StringConcat {
                    recipe,
                    static_constants,
                    params,
                },
                width: 5,
            })
        }
        ("java/lang/invoke/StringConcatFactory", "makeConcat") => {
            let params = parse_concat_params(cs_desc).ok_or_else(|| {
                verr(VmError::BadConstantKind {
                    offset: at,
                    ctx: "StringConcatFactory.makeConcat descriptor",
                })
            })?;
            let recipe = "\u{0001}".repeat(params.len());
            Ok(Decoded {
                insn: Insn::StringConcat {
                    recipe,
                    static_constants: Vec::new(),
                    params,
                },
                width: 5,
            })
        }
        ("java/lang/runtime/ObjectMethods", "bootstrap") => {
            let op = match cs_name {
                "toString" => RecordMethodOp::ToString,
                "hashCode" => RecordMethodOp::HashCode,
                "equals" => RecordMethodOp::Equals,
                other => {
                    return Err(verr(VmError::UnsupportedInvokeDynamic {
                        offset: at,
                        bootstrap: format!("ObjectMethods.{other}"),
                    }))
                }
            };
            if bsm.arguments.len() < 2 {
                return Err(verr(VmError::Malformed(
                    "ObjectMethods.bootstrap missing record class/names",
                )));
            }
            let record_class = ctx
                .cp
                .class_name(bsm.arguments[0], "ObjectMethods record class")?;
            if record_class != ctx.own_class {
                return Err(verr(VmError::UnsupportedInvokeDynamic {
                    offset: at,
                    bootstrap: format!("ObjectMethods.bootstrap({record_class})"),
                }));
            }
            let expected_desc = match op {
                RecordMethodOp::ToString => format!("(L{record_class};)Ljava/lang/String;"),
                RecordMethodOp::HashCode => format!("(L{record_class};)I"),
                RecordMethodOp::Equals => format!("(L{record_class};Ljava/lang/Object;)Z"),
            };
            if cs_desc != expected_desc {
                return Err(verr(VmError::BadConstantKind {
                    offset: at,
                    ctx: "ObjectMethods call-site descriptor",
                }));
            }
            let names_raw = ctx
                .cp
                .string_const(bsm.arguments[1], "ObjectMethods field names")?;
            let field_names: Vec<&str> = if names_raw.is_empty() {
                Vec::new()
            } else {
                names_raw.split(';').collect()
            };
            let handle_args = &bsm.arguments[2..];
            if field_names.len() != handle_args.len() {
                return Err(verr(VmError::Malformed(
                    "ObjectMethods field name / getter count mismatch",
                )));
            }
            let mut fields = Vec::with_capacity(handle_args.len());
            for (&fname, &mh_idx) in field_names.iter().zip(handle_args.iter()) {
                let (kind, ref_idx) = ctx
                    .cp
                    .method_handle(mh_idx, "ObjectMethods getter handle")?;
                if kind != 1 {
                    return Err(verr(VmError::UnsupportedInvokeDynamic {
                        offset: at,
                        bootstrap: format!("ObjectMethods non-getField handle kind {kind}"),
                    }));
                }
                let (f_owner, f_name, f_desc) = ctx.cp.field_ref(ref_idx)?;
                if f_owner != ctx.own_class || f_name != fname {
                    return Err(verr(VmError::UnsupportedInvokeDynamic {
                        offset: at,
                        bootstrap: format!("ObjectMethods foreign field {f_owner}.{f_name}"),
                    }));
                }
                let mut pos = 0usize;
                let value_type = parse_field_type(f_desc, &mut pos).ok_or_else(|| {
                    verr(VmError::BadConstantKind {
                        offset: at,
                        ctx: "ObjectMethods field descriptor",
                    })
                })?;
                fields.push((f_name.to_string(), f_desc.to_string(), value_type));
            }
            Ok(Decoded {
                insn: Insn::RecordObjectMethod {
                    op,
                    record_class: record_class.to_string(),
                    fields,
                },
                width: 5,
            })
        }
        ("java/lang/invoke/LambdaMetafactory", "metafactory" | "altMetafactory") => {
            if bsm.arguments.len() < 3 {
                return Err(verr(VmError::Malformed(
                    "LambdaMetafactory requires at least 3 static arguments",
                )));
            }
            if bsm_name == "altMetafactory" {
                if let Some(&flags_idx) = bsm.arguments.get(3) {
                    if let CpEntry::Integer(flags) =
                        ctx.cp.entry(flags_idx, "altMetafactory flags")?
                    {
                        // Reject FLAG_SERIALIZABLE (1) to block serialization gadgets.
                        if flags & 1 != 0 {
                            return Err(verr(VmError::UnsupportedInvokeDynamic {
                                offset: at,
                                bootstrap: "LambdaMetafactory.altMetafactory(SERIALIZABLE)"
                                    .to_string(),
                            }));
                        }
                    }
                }
            }
            let _sam_method_type = ctx
                .cp
                .method_type(bsm.arguments[0], "LambdaMetafactory samMethodType")?;
            let (impl_kind, impl_ref_idx) = ctx
                .cp
                .method_handle(bsm.arguments[1], "LambdaMetafactory implMethod")?;
            let _instantiated_type = ctx
                .cp
                .method_type(bsm.arguments[2], "LambdaMetafactory instantiatedMethodType")?;
            if !(5..=9).contains(&impl_kind) {
                return Err(verr(VmError::UnsupportedInvokeDynamic {
                    offset: at,
                    bootstrap: format!("LambdaMetafactory impl ref_kind {impl_kind}"),
                }));
            }
            let (impl_owner, impl_name, impl_desc) = ctx.cp.method_ref(impl_ref_idx)?;
            if is_forbidden_class(impl_owner) {
                return Err(verr(VmError::ForbiddenHostClass {
                    offset: at,
                    class: impl_owner.to_string(),
                }));
            }
            let same_class = impl_owner == ctx.own_class
                && ctx
                    .class_methods
                    .iter()
                    .any(|m| m.name == impl_name && m.descriptor == impl_desc);
            let impl_opcode = if impl_kind == 6 { 0xB8 } else { 0xB6 };
            let pure_jdk_ref =
                PureJdkOp::resolve(impl_opcode, impl_owner, impl_name, impl_desc).is_some();
            let ctor_ref = impl_kind == 8
                && impl_name == "<init>"
                && (arena_constructible(impl_owner, Some(impl_desc))
                    || impl_owner == ctx.own_class);
            let allowlisted_host = matches!(
                resolve_host_call(impl_owner, impl_name, impl_desc),
                HostResolution::Kind(_)
            ) || matches!(
                resolve_mod_host_call(impl_owner, impl_name, impl_desc),
                ModHostResolution::Kind(_)
            ) || pure_jdk_ref
                || ctor_ref;
            if !same_class && !allowlisted_host {
                return Err(verr(VmError::UnsupportedInvokeDynamic {
                    offset: at,
                    bootstrap: format!(
                        "LambdaMetafactory target {impl_owner}.{impl_name}{impl_desc}"
                    ),
                }));
            }
            let sam_interface = parse_return_class(cs_desc).ok_or_else(|| {
                verr(VmError::BadConstantKind {
                    offset: at,
                    ctx: "LambdaMetafactory return interface",
                })
            })?;
            if is_forbidden_class(sam_interface) {
                return Err(verr(VmError::ForbiddenHostClass {
                    offset: at,
                    class: sam_interface.to_string(),
                }));
            }
            let parsed_cs = parse_method_descriptor(cs_desc).ok_or_else(|| {
                verr(VmError::BadConstantKind {
                    offset: at,
                    ctx: "LambdaMetafactory call-site descriptor",
                })
            })?;
            Ok(Decoded {
                insn: Insn::MakeLambda {
                    sam_interface: sam_interface.to_string(),
                    sam_method: cs_name.to_string(),
                    impl_owner: impl_owner.to_string(),
                    impl_name: impl_name.to_string(),
                    impl_descriptor: impl_desc.to_string(),
                    impl_is_static: impl_kind == 6,
                    capture_types: parsed_cs.params,
                },
                width: 5,
            })
        }
        _ => Err(verr(VmError::UnsupportedInvokeDynamic {
            offset: at,
            bootstrap: format!("{bsm_owner}.{bsm_name}"),
        })),
    }
}

/// Resolve one `invoke*` instruction: the historical allowlist first,
/// then (widened profile only) the multi-subsystem allowlist.
fn decode_invoke(ctx: &DecodeCtx<'_>, at: usize, opcode: u8, index: u16) -> DResult<Decoded> {
    let code = ctx.code;
    let cp = ctx.cp;
    let wide = ctx.profile == WidenProfile::Wide;
    let (class, name, descriptor) = cp.method_ref(index)?;
    let mut expected_count = None;
    let insn = match resolve_host_call(class, name, descriptor) {
        HostResolution::Kind(kind) => {
            let sig = kind.signature();
            expected_count = Some(sig.params.len() + usize::from(sig.receiver.is_some()));
            Insn::Invoke(kind)
        }
        HostResolution::Forbidden => {
            // Only the 8 pure non-reflective ClassToken metadata/identity ops
            // on `java/lang/Class` are permitted in widened mode; every
            // reflective method (`forName`, `getMethod`, `getDeclaredField`,
            // `getClassLoader`, `newInstance`, etc.) remains strictly forbidden.
            if wide && class == "java/lang/Class" {
                if let Some(pure_op) = PureJdkOp::resolve(opcode, class, name, descriptor) {
                    expected_count = Some(pure_op.stack_effect().0);
                    Insn::PureJdkCall(pure_op)
                } else {
                    return Err(verr(VmError::ForbiddenHostClass {
                        offset: at,
                        class: class.to_string(),
                    }));
                }
            } else {
                return Err(verr(VmError::ForbiddenHostClass {
                    offset: at,
                    class: class.to_string(),
                }));
            }
        }
        other => {
            // A widened method may also call the multi-subsystem surface.
            let widened = if wide {
                match resolve_mod_host_call(class, name, descriptor) {
                    ModHostResolution::Kind(kind) => {
                        let sig = kind.signature();
                        if sig.receiver.is_some() == (opcode == 0xB8) {
                            // `invokestatic` has no receiver and an
                            // instance opcode must have one.
                            return Err(verr(VmError::HostSignatureMismatch {
                                offset: at,
                                class: class.to_string(),
                                method: name.to_string(),
                                descriptor: descriptor.to_string(),
                            }));
                        }
                        expected_count = Some(sig.elem_pops());
                        Some(Insn::InvokeMod(kind))
                    }
                    ModHostResolution::Forbidden => {
                        return Err(verr(VmError::ForbiddenHostClass {
                            offset: at,
                            class: class.to_string(),
                        }))
                    }
                    ModHostResolution::SignatureMismatch | ModHostResolution::Unknown => {
                        if let Some(pure_op) = PureJdkOp::resolve(opcode, class, name, descriptor) {
                            expected_count = Some(pure_op.stack_effect().0);
                            Some(Insn::PureJdkCall(pure_op))
                        } else if opcode != 0xB8 && is_allowlisted_sam_method(class, name, descriptor) {
                            let parsed = parse_method_descriptor(descriptor).ok_or_else(|| {
                                verr(VmError::BadConstantKind {
                                    offset: at,
                                    ctx: "SAM method descriptor",
                                })
                            })?;
                            expected_count = Some(
                                1 + parsed
                                    .params
                                    .iter()
                                    .map(|p| p.slot_width())
                                    .sum::<usize>(),
                            );
                            Some(Insn::InvokeSam {
                                interface: class.to_string(),
                                method: name.to_string(),
                                params: parsed.params,
                                result: parsed.result,
                            })
                        } else {
                            None
                        }
                    }
                }
            } else {
                None
            };
            match widened {
                Some(insn) => insn,
                None => match other {
                    HostResolution::SignatureMismatch => {
                        return Err(verr(VmError::HostSignatureMismatch {
                            offset: at,
                            class: class.to_string(),
                            method: name.to_string(),
                            descriptor: descriptor.to_string(),
                        }))
                    }
                    _ => {
                        return Err(verr(VmError::UnknownHostCall {
                            offset: at,
                            class: class.to_string(),
                            method: name.to_string(),
                            descriptor: descriptor.to_string(),
                        }))
                    }
                },
            }
        }
    };
    let width = if opcode == 0xB9 {
        // invokeinterface operands: indexbyte1 indexbyte2 count 0 —
        // indexes 0,1 are the u2 index above.
        let count = operand_u1_at(code, at, 2)?;
        let zero = operand_u1_at(code, at, 3)?;
        let expected = expected_count.unwrap_or(0);
        if usize::from(count) != expected || zero != 0 {
            return Err(verr(VmError::BadInterfaceCount {
                offset: at,
                count,
                expected,
            }));
        }
        5
    } else {
        3
    };
    Ok(Decoded { insn, width })
}

/// Resolve one `getfield`/`putfield`/`getstatic`/`putstatic` operand.
///
/// The only field a verified method may touch is one declared by the
/// class being verified, with a scalar descriptor. That is the whole
/// security gate: `net/minecraft/*`, `java/*`, loader API classes, and
/// other mods' classes can never be named, because their owner is not
/// this class.
fn decode_field(ctx: &DecodeCtx<'_>, at: usize, opcode: u8, index: u16) -> DResult<Decoded> {
    let (class, name, descriptor) = ctx.cp.field_ref(index)?;
    // Read-only backed host value fields (e.g. `Level.isClientSide:Z` and
    // `Vec3.x/y/z:D`) lower onto their exact host/arena accessors while keeping
    // writes (`putfield`/`putstatic`) to foreign classes strictly forbidden.
    if opcode == 0xB4 {
        if matches!(
            class,
            "net/minecraft/world/level/Level"
                | "net/minecraft/server/level/ServerLevel"
                | "net/minecraft/world/level/LevelAccessor"
        ) && name == "isClientSide"
            && descriptor == "Z"
        {
            return Ok(Decoded {
                insn: Insn::InvokeMod(ModHostCall::LevelIsClientSide),
                width: 3,
            });
        }
        if matches!(
            class,
            "net/minecraft/world/level/Level"
                | "net/minecraft/server/level/ServerLevel"
                | "net/minecraft/world/level/LevelAccessor"
        ) && name == "random"
            && descriptor == "Lnet/minecraft/util/RandomSource;"
        {
            return Ok(Decoded {
                insn: Insn::InvokeMod(ModHostCall::LevelGetRandom),
                width: 3,
            });
        }
        if class == "net/minecraft/world/phys/Vec3" && descriptor == "D" {
            let axis = match name {
                "x" => Some(0),
                "y" => Some(1),
                "z" => Some(2),
                _ => None,
            };
            if let Some(axis) = axis {
                return Ok(Decoded {
                    insn: Insn::ReadVec3Coord(axis),
                    width: 3,
                });
            }
        }
        if class == "net/minecraft/world/phys/AABB" && descriptor == "D" {
            let axis = match name {
                "minX" => Some(0),
                "minY" => Some(1),
                "minZ" => Some(2),
                "maxX" => Some(3),
                "maxY" => Some(4),
                "maxZ" => Some(5),
                _ => None,
            };
            if let Some(axis) = axis {
                return Ok(Decoded {
                    insn: Insn::ReadAabbCoord(axis),
                    width: 3,
                });
            }
        }
    }
    // Read-only pure immutable JDK / Kotlin / DFU / Log4j static constant fields.
    // Writes (`putstatic` 0xB3) to any foreign class remain strictly forbidden.
    if opcode == 0xB2 {
        let pure_const = match (class, name, descriptor) {
            ("java/lang/Boolean", "TRUE", "Ljava/lang/Boolean;") => Some(PureConstKind::BooleanTrue),
            ("java/lang/Boolean", "FALSE", "Ljava/lang/Boolean;") => Some(PureConstKind::BooleanFalse),
            ("java/util/Locale", "ROOT", "Ljava/util/Locale;") => Some(PureConstKind::LocaleRoot),
            ("kotlin/Unit", "INSTANCE", "Lkotlin/Unit;") => Some(PureConstKind::KotlinUnit),
            ("java/util/Collections", "EMPTY_LIST", "Ljava/util/List;") => {
                Some(PureConstKind::EmptyList)
            }
            ("java/util/Collections", "EMPTY_SET", "Ljava/util/Set;") => {
                Some(PureConstKind::EmptySet)
            }
            ("java/util/Collections", "EMPTY_MAP", "Ljava/util/Map;") => {
                Some(PureConstKind::EmptyMap)
            }
            (
                "com/mojang/serialization/Codec",
                "BOOL",
                "Lcom/mojang/serialization/codecs/PrimitiveCodec;"
                    | "Lcom/mojang/serialization/Codec;",
            ) => Some(PureConstKind::CodecPrimitive("BOOL")),
            (
                "com/mojang/serialization/Codec",
                "BYTE",
                "Lcom/mojang/serialization/codecs/PrimitiveCodec;"
                    | "Lcom/mojang/serialization/Codec;",
            ) => Some(PureConstKind::CodecPrimitive("BYTE")),
            (
                "com/mojang/serialization/Codec",
                "SHORT",
                "Lcom/mojang/serialization/codecs/PrimitiveCodec;"
                    | "Lcom/mojang/serialization/Codec;",
            ) => Some(PureConstKind::CodecPrimitive("SHORT")),
            (
                "com/mojang/serialization/Codec",
                "INT",
                "Lcom/mojang/serialization/codecs/PrimitiveCodec;"
                    | "Lcom/mojang/serialization/Codec;",
            ) => Some(PureConstKind::CodecPrimitive("INT")),
            (
                "com/mojang/serialization/Codec",
                "LONG",
                "Lcom/mojang/serialization/codecs/PrimitiveCodec;"
                    | "Lcom/mojang/serialization/Codec;",
            ) => Some(PureConstKind::CodecPrimitive("LONG")),
            (
                "com/mojang/serialization/Codec",
                "FLOAT",
                "Lcom/mojang/serialization/codecs/PrimitiveCodec;"
                    | "Lcom/mojang/serialization/Codec;",
            ) => Some(PureConstKind::CodecPrimitive("FLOAT")),
            (
                "com/mojang/serialization/Codec",
                "DOUBLE",
                "Lcom/mojang/serialization/codecs/PrimitiveCodec;"
                    | "Lcom/mojang/serialization/Codec;",
            ) => Some(PureConstKind::CodecPrimitive("DOUBLE")),
            (
                "com/mojang/serialization/Codec",
                "STRING",
                "Lcom/mojang/serialization/codecs/PrimitiveCodec;"
                    | "Lcom/mojang/serialization/Codec;",
            ) => Some(PureConstKind::CodecPrimitive("STRING")),
            (
                "com/mojang/serialization/Codec",
                "BYTE_BUFFER",
                "Lcom/mojang/serialization/codecs/PrimitiveCodec;"
                    | "Lcom/mojang/serialization/Codec;",
            ) => Some(PureConstKind::CodecPrimitive("BYTE_BUFFER")),
            (
                "com/mojang/serialization/Codec",
                "INT_STREAM",
                "Lcom/mojang/serialization/codecs/PrimitiveCodec;"
                    | "Lcom/mojang/serialization/Codec;",
            ) => Some(PureConstKind::CodecPrimitive("INT_STREAM")),
            (
                "com/mojang/serialization/Codec",
                "LONG_STREAM",
                "Lcom/mojang/serialization/codecs/PrimitiveCodec;"
                    | "Lcom/mojang/serialization/Codec;",
            ) => Some(PureConstKind::CodecPrimitive("LONG_STREAM")),
            ("org/apache/logging/log4j/Level", "OFF", "Lorg/apache/logging/log4j/Level;") => {
                Some(PureConstKind::Log4jLevel("OFF"))
            }
            ("org/apache/logging/log4j/Level", "FATAL", "Lorg/apache/logging/log4j/Level;") => {
                Some(PureConstKind::Log4jLevel("FATAL"))
            }
            ("org/apache/logging/log4j/Level", "ERROR", "Lorg/apache/logging/log4j/Level;") => {
                Some(PureConstKind::Log4jLevel("ERROR"))
            }
            ("org/apache/logging/log4j/Level", "WARN", "Lorg/apache/logging/log4j/Level;") => {
                Some(PureConstKind::Log4jLevel("WARN"))
            }
            ("org/apache/logging/log4j/Level", "INFO", "Lorg/apache/logging/log4j/Level;") => {
                Some(PureConstKind::Log4jLevel("INFO"))
            }
            ("org/apache/logging/log4j/Level", "DEBUG", "Lorg/apache/logging/log4j/Level;") => {
                Some(PureConstKind::Log4jLevel("DEBUG"))
            }
            ("org/apache/logging/log4j/Level", "TRACE", "Lorg/apache/logging/log4j/Level;") => {
                Some(PureConstKind::Log4jLevel("TRACE"))
            }
            ("org/apache/logging/log4j/Level", "ALL", "Lorg/apache/logging/log4j/Level;") => {
                Some(PureConstKind::Log4jLevel("ALL"))
            }
            _ => None,
        };
        if let Some(kind) = pure_const {
            return Ok(Decoded {
                insn: Insn::PureConst(kind),
                width: 3,
            });
        }
    }
    let value_type = if class == ctx.own_class {
        WideType::from_scalar_field_descriptor(descriptor)
    } else {
        None
    };
    let Some(value_type) = value_type else {
        return Err(verr(VmError::ForbiddenFieldAccess {
            offset: at,
            class: class.to_string(),
            field: name.to_string(),
        }));
    };
    let field = ModFieldRef {
        class: class.to_string(),
        name: name.to_string(),
        descriptor: descriptor.to_string(),
        value_type,
    };
    let insn = match opcode {
        0xB2 => Insn::GetStatic(field),
        0xB3 => Insn::PutStatic(field),
        0xB4 => Insn::GetField(field),
        _ => Insn::PutField(field),
    };
    Ok(Decoded { insn, width: 3 })
}

/// Two-pass decode: pass 1 knows only byte offsets (the instruction
/// boundary map is still being built), so branch operands are recorded
/// as raw byte targets in `ctx.branches` and resolved in pass 2. Operand
/// *bounds* (`in-range` + on a code offset) are checked in pass 2.
///
/// # Historical opcode debt (narrow profile only)
///
/// The original narrow table decoded `0x85` as `i2f`, `0x86` as `f2i`,
/// `0x94` as `fcmpl`, and `0x95` as `fcmpg`. JVMS §6.5 numbers those
/// `i2l`, `i2f`, `lcmp`, and `fcmpl` respectively. The narrow profile
/// keeps the historical reading byte-for-byte (existing callers and
/// pinned tests depend on it); the widened profile decodes the JVMS
/// meaning. `verify_subset_method` therefore cannot be silently widened —
/// a caller that wants correct conversions asks for `verify_wide_method`.
fn decode_insn(ctx: &mut DecodeCtx<'_>, offset: usize) -> DResult<Decoded> {
    let code = ctx.code;
    let cp = ctx.cp;
    let profile = ctx.profile;
    let wide = profile == WidenProfile::Wide;
    let opcode = code[offset];
    let at = offset;
    // The Tier-2 contract gate: an opcode outside
    // [`TIER2_SUPPORTED_OPCODES`] never decodes, so the table below and the
    // `match opcode` arms cannot drift apart in the accepting direction.
    if !tier2_supported_opcode(opcode) {
        return Err(verr(VmError::DisallowedOpcode { offset: at, opcode }));
    }
    if !wide && is_wide_opcode(opcode) {
        return Err(verr(VmError::DisallowedOpcode { offset: at, opcode }));
    }
    let operand_u1 = |i: usize| -> DResult<u8> { operand_u1_at(code, at, i) };
    let operand_u2 = || -> DResult<u16> {
        let hi = operand_u1(0)?;
        let lo = operand_u1(1)?;
        Ok(u16::from_be_bytes([hi, lo]))
    };
    let operand_s2 = || -> DResult<i16> { Ok(operand_u2()? as i16) };

    Ok(match opcode {
        0x00 => Decoded {
            insn: Insn::Nop,
            width: 1,
        },
        0x01 => Decoded {
            insn: Insn::AConstNull,
            width: 1,
        },
        0x02..=0x08 => Decoded {
            insn: Insn::IConst(i32::from(opcode) - 3),
            width: 1,
        },
        0x09 => Decoded {
            insn: Insn::Ldc2(Ldc2Const::Long(0)),
            width: 1,
        },
        0x0A => Decoded {
            insn: Insn::Ldc2(Ldc2Const::Long(1)),
            width: 1,
        },
        0x0B..=0x0D => Decoded {
            insn: Insn::FConst(f32::from(opcode - 0x0B)),
            width: 1,
        },
        0x0E => Decoded {
            insn: Insn::Ldc2(Ldc2Const::Double(0.0)),
            width: 1,
        },
        0x0F => Decoded {
            insn: Insn::Ldc2(Ldc2Const::Double(1.0)),
            width: 1,
        },
        0x10 => Decoded {
            insn: Insn::IConst(i32::from(operand_u1(0)? as i8)),
            width: 2,
        },
        0x11 => Decoded {
            insn: Insn::IConst(i32::from(operand_s2()?)),
            width: 3,
        },
        0x12 => {
            let index = u16::from(operand_u1(0)?);
            Decoded {
                insn: decode_ldc(cp, wide, at, index)?,
                width: 2,
            }
        }
        0x13 => {
            let index = operand_u2()?;
            Decoded {
                insn: decode_ldc(cp, wide, at, index)?,
                width: 3,
            }
        }
        0x14 => {
            let index = operand_u2()?;
            Decoded {
                insn: Insn::Ldc2(cp_ldc2(cp, at, index)?),
                width: 3,
            }
        }
        0x15 => Decoded {
            insn: Insn::ILoad(usize::from(operand_u1(0)?)),
            width: 2,
        },
        0x16 => Decoded {
            insn: Insn::LLoad(usize::from(operand_u1(0)?)),
            width: 2,
        },
        0x17 => Decoded {
            insn: Insn::FLoad(usize::from(operand_u1(0)?)),
            width: 2,
        },
        0x18 => Decoded {
            insn: Insn::DLoad(usize::from(operand_u1(0)?)),
            width: 2,
        },
        0x19 => Decoded {
            insn: Insn::ALoad(usize::from(operand_u1(0)?)),
            width: 2,
        },
        0x1A..=0x1D => Decoded {
            insn: Insn::ILoad(usize::from(opcode) - 0x1A),
            width: 1,
        },
        0x1E..=0x21 => Decoded {
            insn: Insn::LLoad(usize::from(opcode) - 0x1E),
            width: 1,
        },
        0x22..=0x25 => Decoded {
            insn: Insn::FLoad(usize::from(opcode) - 0x22),
            width: 1,
        },
        0x26..=0x29 => Decoded {
            insn: Insn::DLoad(usize::from(opcode) - 0x26),
            width: 1,
        },
        0x2A..=0x2D => Decoded {
            insn: Insn::ALoad(usize::from(opcode) - 0x2A),
            width: 1,
        },
        0x2E..=0x35 => Decoded {
            // iaload/laload/faload/daload/aaload/baload/caload/saload — the
            // element kind comes from the opcode itself (JVMS §6.5).
            insn: Insn::ArrayLoad(array_kind_of_load(opcode)),
            width: 1,
        },
        0x36 => Decoded {
            insn: Insn::IStore(usize::from(operand_u1(0)?)),
            width: 2,
        },
        0x37 => Decoded {
            insn: Insn::LStore(usize::from(operand_u1(0)?)),
            width: 2,
        },
        0x38 => Decoded {
            insn: Insn::FStore(usize::from(operand_u1(0)?)),
            width: 2,
        },
        0x39 => Decoded {
            insn: Insn::DStore(usize::from(operand_u1(0)?)),
            width: 2,
        },
        0x3A => Decoded {
            insn: Insn::AStore(usize::from(operand_u1(0)?)),
            width: 2,
        },
        0x3B..=0x3E => Decoded {
            insn: Insn::IStore(usize::from(opcode) - 0x3B),
            width: 1,
        },
        0x3F..=0x42 => Decoded {
            insn: Insn::LStore(usize::from(opcode) - 0x3F),
            width: 1,
        },
        0x43..=0x46 => Decoded {
            insn: Insn::FStore(usize::from(opcode) - 0x43),
            width: 1,
        },
        0x47..=0x4A => Decoded {
            insn: Insn::DStore(usize::from(opcode) - 0x47),
            width: 1,
        },
        0x4B..=0x4E => Decoded {
            insn: Insn::AStore(usize::from(opcode) - 0x4B),
            width: 1,
        },
        0x4F..=0x56 => Decoded {
            // iastore/lastore/fastore/dastore/aastore/bastore/castore/
            // sastore.
            insn: Insn::ArrayStore(array_kind_of_store(opcode)),
            width: 1,
        },
        0x57 => Decoded {
            insn: Insn::Pop,
            width: 1,
        },
        0x58 => Decoded {
            insn: Insn::Pop2,
            width: 1,
        },
        0x59 => Decoded {
            insn: Insn::Dup,
            width: 1,
        },
        0x5A => Decoded {
            insn: Insn::DupX1,
            width: 1,
        },
        0x5B => Decoded {
            insn: Insn::DupX2,
            width: 1,
        },
        0x5C => Decoded {
            insn: Insn::Dup2,
            width: 1,
        },
        0x5D => Decoded {
            insn: Insn::Dup2X1,
            width: 1,
        },
        0x5E => Decoded {
            insn: Insn::Dup2X2,
            width: 1,
        },
        0x5F => Decoded {
            insn: Insn::Swap,
            width: 1,
        },
        0x60 => Decoded {
            insn: Insn::IAdd,
            width: 1,
        },
        0x61 => Decoded {
            insn: Insn::LAdd,
            width: 1,
        },
        0x62 => Decoded {
            insn: Insn::FAdd,
            width: 1,
        },
        0x63 => Decoded {
            insn: Insn::DAdd,
            width: 1,
        },
        0x64 => Decoded {
            insn: Insn::ISub,
            width: 1,
        },
        0x65 => Decoded {
            insn: Insn::LSub,
            width: 1,
        },
        0x66 => Decoded {
            insn: Insn::FSub,
            width: 1,
        },
        0x67 => Decoded {
            insn: Insn::DSub,
            width: 1,
        },
        0x68 => Decoded {
            insn: Insn::IMul,
            width: 1,
        },
        0x69 => Decoded {
            insn: Insn::LMul,
            width: 1,
        },
        0x6A => Decoded {
            insn: Insn::FMul,
            width: 1,
        },
        0x6B => Decoded {
            insn: Insn::DMul,
            width: 1,
        },
        0x6C => Decoded {
            insn: Insn::IDiv,
            width: 1,
        },
        0x6D => Decoded {
            insn: Insn::LDiv,
            width: 1,
        },
        0x6E => Decoded {
            insn: Insn::FDiv,
            width: 1,
        },
        0x6F => Decoded {
            insn: Insn::DDiv,
            width: 1,
        },
        0x70 => Decoded {
            insn: Insn::IRem,
            width: 1,
        },
        0x71 => Decoded {
            insn: Insn::LRem,
            width: 1,
        },
        0x72 => Decoded {
            insn: Insn::FRem,
            width: 1,
        },
        0x73 => Decoded {
            insn: Insn::DRem,
            width: 1,
        },
        0x74 => Decoded {
            insn: Insn::INeg,
            width: 1,
        },
        0x75 => Decoded {
            insn: Insn::LNeg,
            width: 1,
        },
        0x76 => Decoded {
            insn: Insn::FNeg,
            width: 1,
        },
        0x77 => Decoded {
            insn: Insn::DNeg,
            width: 1,
        },
        0x78 => Decoded {
            insn: Insn::IShl,
            width: 1,
        },
        0x7A => Decoded {
            insn: Insn::IShr,
            width: 1,
        },
        0x7C => Decoded {
            insn: Insn::IUShr,
            width: 1,
        },
        0x7E => Decoded {
            insn: Insn::IAnd,
            width: 1,
        },
        0x80 => Decoded {
            insn: Insn::IOr,
            width: 1,
        },
        0x82 => Decoded {
            insn: Insn::IXor,
            width: 1,
        },
        0x79 => Decoded {
            insn: Insn::LShl,
            width: 1,
        },
        0x7B => Decoded {
            insn: Insn::LShr,
            width: 1,
        },
        0x7D => Decoded {
            insn: Insn::LUShr,
            width: 1,
        },
        0x7F => Decoded {
            insn: Insn::LAnd,
            width: 1,
        },
        0x81 => Decoded {
            insn: Insn::LOr,
            width: 1,
        },
        0x83 => Decoded {
            insn: Insn::LXor,
            width: 1,
        },
        0x84 => {
            let slot = usize::from(operand_u1(0)?);
            let delta = i32::from(operand_u1(1)? as i8);
            Decoded {
                insn: Insn::IInc { slot, delta },
                width: 3,
            }
        }
        // 0x85/0x86: historical narrow reading is `i2f`/`f2i`; the JVMS
        // reading is `i2l`/`i2f`. See the decoder doc comment.
        0x85 => Decoded {
            insn: if wide { Insn::I2L } else { Insn::I2F },
            width: 1,
        },
        0x86 => Decoded {
            insn: if wide { Insn::I2F } else { Insn::F2I },
            width: 1,
        },
        0x87 => Decoded {
            insn: Insn::I2D,
            width: 1,
        },
        0x88 => Decoded {
            insn: Insn::L2I,
            width: 1,
        },
        0x89 => Decoded {
            insn: Insn::L2F,
            width: 1,
        },
        0x8A => Decoded {
            insn: Insn::L2D,
            width: 1,
        },
        0x8B => Decoded {
            insn: Insn::F2I,
            width: 1,
        },
        0x8C => Decoded {
            insn: Insn::F2L,
            width: 1,
        },
        0x8D => Decoded {
            insn: Insn::F2D,
            width: 1,
        },
        0x8E => Decoded {
            insn: Insn::D2I,
            width: 1,
        },
        0x8F => Decoded {
            insn: Insn::D2L,
            width: 1,
        },
        0x90 => Decoded {
            insn: Insn::D2F,
            width: 1,
        },
        0x91 => Decoded {
            insn: Insn::I2B,
            width: 1,
        },
        0x92 => Decoded {
            insn: Insn::I2C,
            width: 1,
        },
        0x93 => Decoded {
            insn: Insn::I2S,
            width: 1,
        },
        // 0x94/0x95: historical narrow reading is `fcmpl`/`fcmpg`; the
        // JVMS reading is `lcmp`/`fcmpl`. See the decoder doc comment.
        0x94 => Decoded {
            insn: if wide { Insn::LCmp } else { Insn::FCmpL },
            width: 1,
        },
        0x95 => Decoded {
            insn: if wide { Insn::FCmpL } else { Insn::FCmpG },
            width: 1,
        },
        0x96 => Decoded {
            insn: Insn::FCmpG,
            width: 1,
        },
        0x97 => Decoded {
            insn: Insn::DCmpL,
            width: 1,
        },
        0x98 => Decoded {
            insn: Insn::DCmpG,
            width: 1,
        },
        0x99..=0xA7 => {
            let delta = operand_s2()?;
            let target = at as i64 + i64::from(delta);
            if !(0..code.len() as i64).contains(&target) {
                return Err(verr(VmError::BadBranchTarget { offset: at, target }));
            }
            ctx.branches.push(BranchRef {
                at,
                target: target as usize,
                slot: BranchSlot::Only,
            });
            let op = match opcode {
                0x99 | 0x9F | 0xA5 => CmpOp::Eq,
                0x9A | 0xA0 | 0xA6 => CmpOp::Ne,
                0x9B | 0xA1 => CmpOp::Lt,
                0x9C | 0xA2 => CmpOp::Ge,
                0x9D | 0xA3 => CmpOp::Gt,
                _ => CmpOp::Le,
            };
            let insn = match opcode {
                0x99..=0x9E => Insn::If {
                    op,
                    target: usize::MAX,
                },
                0x9F..=0xA4 => Insn::IfICmp {
                    op,
                    target: usize::MAX,
                },
                0xA5 | 0xA6 => Insn::IfACmp {
                    op,
                    target: usize::MAX,
                },
                _ => Insn::Goto { target: usize::MAX },
            };
            Decoded { insn, width: 3 }
        }
        0xC6 | 0xC7 => {
            let delta = operand_s2()?;
            let target = at as i64 + i64::from(delta);
            if !(0..code.len() as i64).contains(&target) {
                return Err(verr(VmError::BadBranchTarget { offset: at, target }));
            }
            ctx.branches.push(BranchRef {
                at,
                target: target as usize,
                slot: BranchSlot::Only,
            });
            Decoded {
                insn: Insn::IfNull {
                    target: usize::MAX,
                    non_null: opcode == 0xC7,
                },
                width: 3,
            }
        }
        0xC8 => {
            // `goto_w`: a four-byte relative target, same semantics as `goto`.
            let delta = read_s4(code, at, at + 1)?;
            let target = at as i64 + i64::from(delta);
            if !(0..code.len() as i64).contains(&target) {
                return Err(verr(VmError::BadBranchTarget { offset: at, target }));
            }
            ctx.branches.push(BranchRef {
                at,
                target: target as usize,
                slot: BranchSlot::Only,
            });
            Decoded {
                insn: Insn::Goto { target: usize::MAX },
                width: 5,
            }
        }
        0xAA => {
            let mut pos = skip_switch_padding(code, at)?;
            let default = read_s4(code, at, pos)?;
            pos += 4;
            let low = read_s4(code, at, pos)?;
            pos += 4;
            let high = read_s4(code, at, pos)?;
            pos += 4;
            if high < low {
                return Err(verr(VmError::MalformedSwitch { offset: at }));
            }
            let count = i64::from(high) - i64::from(low) + 1;
            if count <= 0 || count > MAX_CODE_LENGTH as i64 {
                return Err(verr(VmError::MalformedSwitch { offset: at }));
            }
            let count = count as usize;
            let mut targets = Vec::with_capacity(count);
            for index in 0..count {
                let rel = read_s4(code, at, pos)?;
                pos += 4;
                let target = at as i64 + i64::from(rel);
                if !(0..code.len() as i64).contains(&target) {
                    return Err(verr(VmError::BadBranchTarget { offset: at, target }));
                }
                ctx.branches.push(BranchRef {
                    at,
                    target: target as usize,
                    slot: BranchSlot::TableIndex(index),
                });
                targets.push(usize::MAX);
            }
            let target = at as i64 + i64::from(default);
            if !(0..code.len() as i64).contains(&target) {
                return Err(verr(VmError::BadBranchTarget { offset: at, target }));
            }
            ctx.branches.push(BranchRef {
                at,
                target: target as usize,
                slot: BranchSlot::TableDefault,
            });
            Decoded {
                insn: Insn::TableSwitch {
                    min: low,
                    targets,
                    default: usize::MAX,
                },
                width: pos - at,
            }
        }
        0xAB => {
            let mut pos = skip_switch_padding(code, at)?;
            let default = read_s4(code, at, pos)?;
            pos += 4;
            let pairs = read_s4(code, at, pos)?;
            pos += 4;
            if pairs < 0 || i64::from(pairs) > MAX_CODE_LENGTH as i64 {
                return Err(verr(VmError::MalformedSwitch { offset: at }));
            }
            let pairs = pairs as usize;
            let mut keys: Vec<i32> = Vec::with_capacity(pairs);
            let mut targets = Vec::with_capacity(pairs);
            for index in 0..pairs {
                let key = read_s4(code, at, pos)?;
                pos += 4;
                let rel = read_s4(code, at, pos)?;
                pos += 4;
                // JVMS §6.5: `match` keys are sorted ascending and unique.
                if let Some(previous) = keys.last() {
                    if *previous >= key {
                        return Err(verr(VmError::MalformedSwitch { offset: at }));
                    }
                }
                let target = at as i64 + i64::from(rel);
                if !(0..code.len() as i64).contains(&target) {
                    return Err(verr(VmError::BadBranchTarget { offset: at, target }));
                }
                keys.push(key);
                ctx.branches.push(BranchRef {
                    at,
                    target: target as usize,
                    slot: BranchSlot::LookupIndex(index),
                });
                targets.push(usize::MAX);
            }
            let target = at as i64 + i64::from(default);
            if !(0..code.len() as i64).contains(&target) {
                return Err(verr(VmError::BadBranchTarget { offset: at, target }));
            }
            ctx.branches.push(BranchRef {
                at,
                target: target as usize,
                slot: BranchSlot::LookupDefault,
            });
            Decoded {
                insn: Insn::LookupSwitch {
                    keys,
                    targets,
                    default: usize::MAX,
                },
                width: pos - at,
            }
        }
        0xAC => Decoded {
            insn: Insn::IReturn,
            width: 1,
        },
        0xAD => Decoded {
            insn: Insn::LReturn,
            width: 1,
        },
        0xAE => Decoded {
            insn: Insn::FReturn,
            width: 1,
        },
        0xAF => Decoded {
            insn: Insn::DReturn,
            width: 1,
        },
        0xB0 => Decoded {
            insn: Insn::AReturn,
            width: 1,
        },
        0xB1 => Decoded {
            insn: Insn::Return,
            width: 1,
        },
        0xB2..=0xB5 => {
            let index = operand_u2()?;
            decode_field(ctx, at, opcode, index)?
        }
        0xB6 | 0xB8 | 0xB9 => {
            let index = operand_u2()?;
            decode_invoke(ctx, at, opcode, index)?
        }
        0xB7 => {
            let index = operand_u2()?;
            decode_invoke_special(ctx, at, index)?
        },
        0xBA => {
            let index = operand_u2()?;
            let zero_a = operand_u1(2)?;
            let zero_b = operand_u1(3)?;
            decode_invoke_dynamic(ctx, at, index, zero_a, zero_b)?
        },
        0xBB => {
            let index = operand_u2()?;
            decode_new(ctx, at, index)?
        },
        0xBC => {
            let atype = operand_u1(0)?;
            let Some(kind) = ArrayKind::from_atype(atype) else {
                return Err(verr(VmError::Malformed("newarray atype")));
            };
            Decoded {
                insn: Insn::NewArray {
                    kind,
                    element_class: None,
                },
                width: 2,
            }
        },
        0xBD => {
            // `anewarray` names its element class; retain it in the arena so
            // `checkcast`/`instanceof` on reference arrays resolve accurately.
            let index = operand_u2()?;
            let element_class = cp.class_name(index, "anewarray class")?.to_string();
            if let Some(base) = strip_array_base_class(&element_class) {
                if is_forbidden_class(base) {
                    return Err(verr(VmError::ForbiddenHostClass {
                        offset: at,
                        class: element_class,
                    }));
                }
            }
            Decoded {
                insn: Insn::NewArray {
                    kind: ArrayKind::Ref,
                    element_class: Some(element_class),
                },
                width: 3,
            }
        },
        0xBE => Decoded {
            insn: Insn::ArrayLength,
            width: 1,
        },
        0xBF => Decoded {
            insn: Insn::AThrow,
            width: 1,
        },
        0xC0 => {
            let index = operand_u2()?;
            decode_type_check(ctx, at, index, false)?
        },
        0xC1 => {
            let index = operand_u2()?;
            decode_type_check(ctx, at, index, true)?
        },
        other => {
            return Err(verr(VmError::DisallowedOpcode {
                offset: at,
                opcode: other,
            }))
        }
    })
}

/// Decode one `ldc`/`ldc_w` constant. Widened mode additionally allows
/// non-forbidden `CONSTANT_Class` literals as non-reflective `ClassToken`s.
fn decode_ldc(cp: &ConstantPool, wide: bool, at: usize, index: u16) -> DResult<Insn> {
    Ok(match cp.entry(index, "ldc constant")? {
        CpEntry::Integer(v) => Insn::Ldc(LdcConst::Int(*v)),
        CpEntry::Float(v) => Insn::Ldc(LdcConst::Float(*v)),
        CpEntry::String { utf8_index } => {
            Insn::Ldc(LdcConst::Str(cp.utf8(*utf8_index, "ldc string")?.to_string()))
        }
        CpEntry::Class { name_index } if wide => {
            let internal = cp.utf8(*name_index, "ldc class")?;
            let mut base = internal.trim_start_matches('[');
            if let Some(inner) = base.strip_prefix('L').and_then(|s| s.strip_suffix(';')) {
                base = inner;
            }
            if is_forbidden_class(base) {
                return Err(verr(VmError::ForbiddenHostClass {
                    offset: at,
                    class: internal.to_string(),
                }));
            }
            Insn::LdcClass(internal.to_string())
        }
        _ => {
            return Err(verr(VmError::BadConstantKind {
                offset: at,
                ctx: "ldc (only int/float/string constants load)",
            }))
        }
    })
}

/// Decode one `ldc2_w` constant (`CONSTANT_Long`/`CONSTANT_Double`).
fn cp_ldc2(cp: &ConstantPool, at: usize, index: u16) -> DResult<Ldc2Const> {
    match cp.entry(index, "ldc2_w constant")? {
        CpEntry::Long(v) => Ok(Ldc2Const::Long(*v)),
        CpEntry::Double(v) => Ok(Ldc2Const::Double(*v)),
        _ => Err(verr(VmError::BadConstantKind {
            offset: at,
            ctx: "ldc2_w (only long/double constants load)",
        })),
    }
}

// ---------------------------------------------------------------------------
// Execution
// ---------------------------------------------------------------------------

/// The result of one bounded method execution.
#[derive(Clone, Debug, PartialEq)]
pub struct VmResult {
    /// `Some` for `ireturn`/`freturn`, `None` for `return`.
    pub return_value: Option<VmValue>,
    /// Instructions executed before the method returned (or the fuel
    /// counter reached when [`VmError::OutOfFuel`] was raised).
    pub instructions_executed: u32,
}

/// Run a [`VerifiedMethod`] on the bounded stack VM.
///
/// `args` seed local slots `0..args.len()` — for an event hook, pass
/// `[VmValue::Ref(event_handle)]` so `aload_0` picks the event up.
/// `fuel` is a strict instruction budget ([`DEFAULT_FUEL`] is the normal
/// value): every executed instruction costs one, and the `fuel`th-plus-
/// one instruction fails with [`VmError::OutOfFuel`], so `goto 0` burns
/// exactly `fuel` steps and stops. Integer arithmetic wraps exactly like
/// the JVM (`wrapping_*`); `idiv`/`irem` by zero are
/// [`VmError::ArithmeticDivByZero`], never a panic; `f2i` saturates like
/// Java; `fcmpl`/`fcmpg` implement the JVMS NaN polarity (`fcmpl` pushes
/// `-1`, `fcmpg` pushes `1`). Host calls go through `host` and only
/// through `host`, with argument and result kinds checked against the
/// resolved [`HostCallKind`] signature.
pub fn execute_verified_method(
    method: &VerifiedMethod,
    args: &[VmValue],
    host: &mut dyn SubsetVmHost,
    fuel: u32,
) -> Result<VmResult, VmError> {
    let mut locals: Vec<Option<VmValue>> = vec![None; method.max_locals];
    for (i, arg) in args.iter().enumerate() {
        let slot = locals
            .get_mut(i)
            .ok_or(VmError::LocalIndexOutOfBounds { index: i })?;
        *slot = Some(arg.clone());
    }
    let mut stack: Vec<VmValue> = Vec::with_capacity(method.max_stack.min(16));
    let mut pc = 0usize;
    let mut executed = 0u32;

    macro_rules! pop {
        () => {
            stack.pop().ok_or(VmError::StackUnderflow)?
        };
    }
    macro_rules! pop_int {
        () => {
            match pop!() {
                VmValue::Int(v) => v,
                _ => return Err(VmError::TypeMismatch("expected Int operand")),
            }
        };
    }
    macro_rules! pop_float {
        () => {
            match pop!() {
                VmValue::Float(v) => v,
                _ => return Err(VmError::TypeMismatch("expected Float operand")),
            }
        };
    }
    macro_rules! push {
        ($v:expr) => {{
            stack.push($v);
            if stack.len() > method.max_stack {
                return Err(VmError::VerifyStackOverflow { offset: 0 });
            }
        }};
    }
    macro_rules! load {
        ($slot:expr) => {
            match locals.get($slot) {
                Some(Some(v)) => v.clone(),
                Some(None) => return Err(VmError::TypeMismatch("uninitialized local")),
                None => return Err(VmError::LocalIndexOutOfBounds { index: $slot }),
            }
        };
    }
    macro_rules! store {
        ($slot:expr, $v:expr) => {
            match locals.get_mut($slot) {
                Some(cell) => *cell = Some($v),
                None => return Err(VmError::LocalIndexOutOfBounds { index: $slot }),
            }
        };
    }

    loop {
        if executed >= fuel {
            return Err(VmError::OutOfFuel);
        }
        let insn = method
            .insns
            .get(pc)
            .ok_or(VmError::Malformed("pc out of bounds"))?;
        executed += 1;
        let mut next = pc + 1;
        match insn {
            Insn::Nop => {}
            Insn::IConst(v) => push!(VmValue::Int(*v)),
            Insn::FConst(v) => push!(VmValue::Float(*v)),
            Insn::Ldc(c) => push!(match c {
                LdcConst::Int(v) => VmValue::Int(*v),
                LdcConst::Float(v) => VmValue::Float(*v),
                LdcConst::Str(s) => VmValue::Str(s.clone()),
            }),
            Insn::ILoad(slot) => {
                let v = load!(*slot);
                if v.ty() != VmType::Int {
                    return Err(VmError::TypeMismatch("iload on non-Int local"));
                }
                push!(v);
            }
            Insn::FLoad(slot) => {
                let v = load!(*slot);
                if v.ty() != VmType::Float {
                    return Err(VmError::TypeMismatch("fload on non-Float local"));
                }
                push!(v);
            }
            Insn::ALoad(slot) => {
                let v = load!(*slot);
                if !v.is_ref_kind() {
                    return Err(VmError::TypeMismatch("aload on non-reference local"));
                }
                push!(v);
            }
            Insn::IStore(slot) => {
                let v = pop!();
                if v.ty() != VmType::Int {
                    return Err(VmError::TypeMismatch("istore of non-Int value"));
                }
                store!(*slot, v);
            }
            Insn::FStore(slot) => {
                let v = pop!();
                if v.ty() != VmType::Float {
                    return Err(VmError::TypeMismatch("fstore of non-Float value"));
                }
                store!(*slot, v);
            }
            Insn::AStore(slot) => {
                let v = pop!();
                if !v.is_ref_kind() {
                    return Err(VmError::TypeMismatch("astore of non-reference value"));
                }
                store!(*slot, v);
            }
            Insn::Pop => {
                pop!();
            }
            Insn::Dup => {
                let v = stack.last().ok_or(VmError::StackUnderflow)?.clone();
                push!(v);
            }
            Insn::Swap => {
                if stack.len() < 2 {
                    return Err(VmError::StackUnderflow);
                }
                let n = stack.len();
                stack.swap(n - 1, n - 2);
            }
            Insn::IAdd => {
                let b = pop_int!();
                let a = pop_int!();
                push!(VmValue::Int(a.wrapping_add(b)));
            }
            Insn::ISub => {
                let b = pop_int!();
                let a = pop_int!();
                push!(VmValue::Int(a.wrapping_sub(b)));
            }
            Insn::IMul => {
                let b = pop_int!();
                let a = pop_int!();
                push!(VmValue::Int(a.wrapping_mul(b)));
            }
            Insn::IDiv => {
                let b = pop_int!();
                let a = pop_int!();
                if b == 0 {
                    return Err(VmError::ArithmeticDivByZero);
                }
                push!(VmValue::Int(a.wrapping_div(b)));
            }
            Insn::IRem => {
                let b = pop_int!();
                let a = pop_int!();
                if b == 0 {
                    return Err(VmError::ArithmeticDivByZero);
                }
                push!(VmValue::Int(a.wrapping_rem(b)));
            }
            Insn::INeg => {
                let a = pop_int!();
                push!(VmValue::Int(a.wrapping_neg()));
            }
            Insn::IInc { slot, delta } => {
                let cell = locals
                    .get_mut(*slot)
                    .ok_or(VmError::LocalIndexOutOfBounds { index: *slot })?;
                match cell {
                    Some(VmValue::Int(v)) => *v = v.wrapping_add(*delta),
                    _ => return Err(VmError::TypeMismatch("iinc on non-Int local")),
                }
            }
            Insn::FAdd => {
                let b = pop_float!();
                let a = pop_float!();
                push!(VmValue::Float(a + b));
            }
            Insn::FSub => {
                let b = pop_float!();
                let a = pop_float!();
                push!(VmValue::Float(a - b));
            }
            Insn::FMul => {
                let b = pop_float!();
                let a = pop_float!();
                push!(VmValue::Float(a * b));
            }
            Insn::FDiv => {
                let b = pop_float!();
                let a = pop_float!();
                push!(VmValue::Float(a / b));
            }
            Insn::FNeg => {
                let a = pop_float!();
                push!(VmValue::Float(-a));
            }
            Insn::I2F => {
                let a = pop_int!();
                push!(VmValue::Float(a as f32));
            }
            Insn::F2I => {
                let a = pop_float!();
                // JVMS f2i: NaN → 0, saturates to i32 range — the same
                // semantics as Rust's `as` float→int conversion.
                push!(VmValue::Int(a as i32));
            }
            Insn::FCmpL | Insn::FCmpG => {
                let b = pop_float!();
                let a = pop_float!();
                let v = if a.is_nan() || b.is_nan() {
                    if matches!(insn, Insn::FCmpL) {
                        -1
                    } else {
                        1
                    }
                } else if a < b {
                    -1
                } else if a > b {
                    1
                } else {
                    0
                };
                push!(VmValue::Int(v));
            }
            Insn::If { op, target } => {
                let a = pop_int!();
                let taken = match op {
                    CmpOp::Eq => a == 0,
                    CmpOp::Ne => a != 0,
                    CmpOp::Lt => a < 0,
                    CmpOp::Ge => a >= 0,
                    CmpOp::Gt => a > 0,
                    CmpOp::Le => a <= 0,
                };
                if taken {
                    next = *target;
                }
            }
            Insn::IfICmp { op, target } => {
                let b = pop_int!();
                let a = pop_int!();
                let taken = match op {
                    CmpOp::Eq => a == b,
                    CmpOp::Ne => a != b,
                    CmpOp::Lt => a < b,
                    CmpOp::Ge => a >= b,
                    CmpOp::Gt => a > b,
                    CmpOp::Le => a <= b,
                };
                if taken {
                    next = *target;
                }
            }
            Insn::Goto { target } => next = *target,
            Insn::Invoke(kind) => {
                let sig = kind.signature();
                let nargs = sig.params.len() + usize::from(sig.receiver.is_some());
                if stack.len() < nargs {
                    return Err(VmError::StackUnderflow);
                }
                let call_args: Vec<VmValue> = stack.split_off(stack.len() - nargs);
                for (i, expected) in sig.params.iter().enumerate().rev() {
                    let arg = &call_args[i + usize::from(sig.receiver.is_some())];
                    if arg.ty() != *expected {
                        return Err(VmError::TypeMismatch("host call argument kind"));
                    }
                }
                if let Some(expected) = sig.receiver {
                    if call_args[0].ty() != expected {
                        return Err(VmError::TypeMismatch("host call receiver kind"));
                    }
                }
                let result = host.call(*kind, &call_args)?;
                match (sig.result, result) {
                    (Some(expected), Some(v)) if v.ty() == expected => push!(v),
                    (Some(_), Some(_)) => {
                        return Err(VmError::HostError(
                            "host returned a value of the wrong kind".into(),
                        ))
                    }
                    (Some(_), None) => {
                        return Err(VmError::HostError(
                            "host returned no value for a call that needs one".into(),
                        ))
                    }
                    (None, Some(_)) => {
                        return Err(VmError::HostError(
                            "host returned a value for a void call".into(),
                        ))
                    }
                    (None, None) => {}
                }
            }
            Insn::Return => {
                return Ok(VmResult {
                    return_value: None,
                    instructions_executed: executed,
                });
            }
            Insn::IReturn => {
                let v = pop!();
                if v.ty() != VmType::Int {
                    return Err(VmError::TypeMismatch("ireturn of non-Int value"));
                }
                return Ok(VmResult {
                    return_value: Some(v),
                    instructions_executed: executed,
                });
            }
            Insn::FReturn => {
                let v = pop!();
                if v.ty() != VmType::Float {
                    return Err(VmError::TypeMismatch("freturn of non-Float value"));
                }
                return Ok(VmResult {
                    return_value: Some(v),
                    instructions_executed: executed,
                });
            }
            // Every instruction the widened profile adds is rejected here
            // rather than reinterpreted: a `VerifiedMethod` produced by
            // `verify_wide_method` must be run on the widened executor, and
            // guessing a category-1 meaning would be a silent miscompile.
            Insn::Ldc2(_)
            | Insn::AConstNull
            | Insn::LLoad(_)
            | Insn::DLoad(_)
            | Insn::LStore(_)
            | Insn::DStore(_)
            | Insn::Pop2
            | Insn::Dup2
            | Insn::LAdd
            | Insn::LSub
            | Insn::LMul
            | Insn::LDiv
            | Insn::LRem
            | Insn::LNeg
            | Insn::LShl
            | Insn::LShr
            | Insn::LUShr
            | Insn::LAnd
            | Insn::LOr
            | Insn::LXor
            | Insn::DAdd
            | Insn::DSub
            | Insn::DMul
            | Insn::DDiv
            | Insn::DRem
            | Insn::DNeg
            | Insn::I2L
            | Insn::I2D
            | Insn::L2I
            | Insn::L2F
            | Insn::L2D
            | Insn::F2L
            | Insn::F2D
            | Insn::D2I
            | Insn::D2L
            | Insn::D2F
            | Insn::LCmp
            | Insn::DCmpL
            | Insn::DCmpG
            | Insn::IfACmp { .. }
            | Insn::IfNull { .. }
            | Insn::TableSwitch { .. }
            | Insn::LookupSwitch { .. }
            | Insn::GetField(_)
            | Insn::PutField(_)
            | Insn::GetStatic(_)
            | Insn::PutStatic(_)
            | Insn::InvokeMod(_)
            | Insn::LReturn
            | Insn::DReturn
            | Insn::AReturn
            // Bitwise/shift/narrowing, `frem`, the `dup*_x*` shuffles, and
            // every arena form (allocation, constructor records, arrays).
            | Insn::IShl
            | Insn::IShr
            | Insn::IUShr
            | Insn::IAnd
            | Insn::IOr
            | Insn::IXor
            | Insn::FRem
            | Insn::I2B
            | Insn::I2C
            | Insn::I2S
            | Insn::DupX1
            | Insn::DupX2
            | Insn::Dup2X1
            | Insn::Dup2X2
            | Insn::NewObject { .. }
            | Insn::InvokeInit { .. }
            | Insn::InvokeSuperInit
            | Insn::InvokeEnumInit
            | Insn::AThrow
            | Insn::NewArray { .. }
            | Insn::CheckCast { .. }
            | Insn::InstanceOf { .. }
            | Insn::StringConcat { .. }
            | Insn::RecordObjectMethod { .. }
            | Insn::MakeLambda { .. }
            | Insn::InvokeSam { .. }
            | Insn::PureJdkCall(_)
            | Insn::LdcClass(_)
            | Insn::PureConst(_)
            | Insn::ReadVec3Coord(_)
            | Insn::ReadAabbCoord(_)
            | Insn::ArrayLength
            | Insn::ArrayLoad(_)
            | Insn::ArrayStore(_) => {
                return Err(VmError::TypeMismatch(
                    "widened-only instruction requires execute_verified_wide_method",
                ))
            }
        }
        pc = next;
    }
}

// ---------------------------------------------------------------------------
// Widened execution
// ---------------------------------------------------------------------------

/// The result of one widened bounded method execution.
#[derive(Clone, Debug, PartialEq)]
pub struct WideVmResult {
    /// `Some` for the value-returning `*return` forms, `None` for `return`.
    pub return_value: Option<WideValue>,
    /// Instructions executed before the method returned (or the fuel
    /// counter reached when [`VmError::OutOfFuel`] was raised).
    pub instructions_executed: u32,
    /// The hook-local arena this execution allocated from.
    ///
    /// Every `new`/`newarray`/`anewarray` this execution performed is here as
    /// an authoritative record — the class plus the exact `<init>` arguments
    /// for an object, the element kind and contents for an array. Handles stay
    /// valid for the lifetime of this result and nowhere else, so a host can
    /// project a value object onto its own representation without the VM ever
    /// guessing a vanilla field layout.
    pub arena: HookArena,
}

/// Run a [`VerifiedMethod`] produced by [`verify_wide_method`] on the
/// category-1/2 interpreter.
///
/// Semantics are the JVMS §6.5 ones, exactly: `long`/`double` locals and
/// operands occupy two JVMS slots (`lload`/`dload` read slots `i` and
/// `i+1`, and the high half stays unreadable — reading it is an
/// uninitialized-local error, never a fabricated value), integer
/// arithmetic wraps (`ladd`/`lsub`/`lmul`/`lneg`, and `i64::MIN / -1`
/// wraps back to `i64::MIN`), divide/remainder by zero is
/// [`VmError::ArithmeticDivByZero`], `lshl`/`lshr` mask the shift
/// distance to six bits, `l2i` truncates to the low 32 bits, `f2l`/`d2i`/
/// `d2l`/`f2i` saturate and map NaN to zero, `lcmp` pushes
/// `-1`/`0`/`1`, and `dcmpl`/`dcmpg` implement the JVMS NaN polarity.
///
/// `args` seed consecutive JVMS local slots (`WideValue::Long`/
/// `WideValue::Double` occupy two, JVMS §2.6.1), so a `(JI)J` method takes
/// `[WideValue::Long(..), WideValue::Int(..)]` and reads the int from slot
/// 2. `tableswitch`/`lookupswitch` dispatch on the popped key with the
/// verified default target; `getfield`/`putfield`/`getstatic`/
/// `putstatic` reach only mod-owned fields through
/// [`WideSubsetVmHost::get_mod_field_wide`]/[`WideSubsetVmHost::set_mod_field_wide`];
/// allowlisted host calls reach the outside world only through the host
/// bridge, with argument and result kinds re-checked here.
pub fn execute_verified_wide_method(
    method: &VerifiedMethod,
    args: &[WideValue],
    host: &mut dyn WideSubsetVmHost,
    fuel: u32,
) -> Result<WideVmResult, VmError> {
    let mut executed = 0u32;
    let mut arena = HookArena::new();
    let return_value = execute_verified_wide_inner(
        method,
        args,
        host,
        fuel,
        &mut executed,
        &mut arena,
        0,
    )?;
    Ok(WideVmResult {
        return_value,
        instructions_executed: executed,
        arena,
    })
}

fn resolve_runtime_class<'a>(
    value: &WideValue,
    arena: &'a HookArena,
    host: &'a dyn WideSubsetVmHost,
) -> Option<Cow<'a, str>> {
    match value {
        WideValue::Str(_) => Some(Cow::Borrowed("java/lang/String")),
        WideValue::Ref(0) => None,
        WideValue::Ref(handle) if is_arena_handle(*handle) => {
            arena.get(*handle).map(ArenaPayload::runtime_class)
        }
        WideValue::Ref(handle) => host.ref_class(*handle).map(Cow::Borrowed),
        _ => None,
    }
}

fn format_concat_value(
    kind: StringConcatArg,
    value: &WideValue,
    arena: &HookArena,
    host: &dyn WideSubsetVmHost,
) -> Result<String, VmError> {
    match (kind, value) {
        (StringConcatArg::Boolean, WideValue::Int(v)) => {
            Ok(if *v != 0 { "true" } else { "false" }.to_string())
        }
        (StringConcatArg::Byte, WideValue::Int(v)) => Ok((*v as i8).to_string()),
        (StringConcatArg::Short, WideValue::Int(v)) => Ok((*v as i16).to_string()),
        (StringConcatArg::Char, WideValue::Int(v)) => {
            let ch = char::from_u32((*v as u16) as u32).unwrap_or('\u{FFFD}');
            Ok(ch.to_string())
        }
        (StringConcatArg::Int, WideValue::Int(v)) => Ok(v.to_string()),
        (StringConcatArg::Long, WideValue::Long(v)) => Ok(v.to_string()),
        (StringConcatArg::Float, WideValue::Float(v)) => Ok(format_java_float(*v)),
        (StringConcatArg::Double, WideValue::Double(v)) => Ok(format_java_double(*v)),
        (StringConcatArg::String | StringConcatArg::Ref, WideValue::Str(s)) => Ok(s.clone()),
        (StringConcatArg::String | StringConcatArg::Ref, WideValue::Ref(0)) => {
            Ok("null".to_string())
        }
        (StringConcatArg::String | StringConcatArg::Ref, WideValue::Ref(handle)) => {
            if is_arena_handle(*handle) {
                match arena.get(*handle) {
                    Some(ArenaPayload::StringBuilder { buf }) => return Ok(buf.clone()),
                    Some(ArenaPayload::EnumInstance { name, .. }) => return Ok(name.clone()),
                    Some(ArenaPayload::Boxed { class, value }) => {
                        let k = match *class {
                            "java/lang/Boolean" => StringConcatArg::Boolean,
                            "java/lang/Character" => StringConcatArg::Char,
                            "java/lang/Byte" => StringConcatArg::Byte,
                            "java/lang/Short" => StringConcatArg::Short,
                            "java/lang/Integer" => StringConcatArg::Int,
                            "java/lang/Long" => StringConcatArg::Long,
                            "java/lang/Float" => StringConcatArg::Float,
                            "java/lang/Double" => StringConcatArg::Double,
                            _ => StringConcatArg::Ref,
                        };
                        return format_concat_value(k, value, arena, host);
                    }
                    Some(ArenaPayload::Optional { value: None }) => {
                        return Ok("Optional.empty".to_string());
                    }
                    Some(ArenaPayload::Optional { value: Some(inner) }) => {
                        let inner_s = format_concat_value(StringConcatArg::Ref, inner, arena, host)?;
                        return Ok(format!("Optional[{inner_s}]"));
                    }
                    Some(ArenaPayload::Object { class, args, .. })
                        if standard_jdk_supertypes(class)
                            .is_some_and(|s| s.contains(&"java/lang/Throwable"))
                            || class == "java/lang/Throwable" =>
                    {
                        let dotted = class.replace('/', ".");
                        if let Some(WideValue::Str(msg)) = args.first() {
                            return Ok(format!("{dotted}: {msg}"));
                        }
                        return Ok(dotted);
                    }
                    _ => {}
                }
            }
            if let Some(cls) = resolve_runtime_class(value, arena, host) {
                Ok(format!("{}@{:x}", cls.replace('/', "."), handle))
            } else {
                Ok(format!("ref@{handle:x}"))
            }
        }
        _ => Err(VmError::TypeMismatch("StringConcatFactory argument kind")),
    }
}

fn wide_values_equal(a: &WideValue, b: &WideValue, arena: &HookArena) -> bool {
    wide_values_equal_depth(a, b, arena, 0)
}

fn wide_values_equal_depth(a: &WideValue, b: &WideValue, arena: &HookArena, depth: usize) -> bool {
    if depth > 8 {
        return false;
    }
    match (a, b) {
        (WideValue::Int(x), WideValue::Int(y)) => x == y,
        (WideValue::Long(x), WideValue::Long(y)) => x == y,
        (WideValue::Float(x), WideValue::Float(y)) => x.to_bits() == y.to_bits(),
        (WideValue::Double(x), WideValue::Double(y)) => x.to_bits() == y.to_bits(),
        (WideValue::Str(x), WideValue::Str(y)) => x == y,
        (WideValue::Ref(0), WideValue::Ref(0)) => true,
        (WideValue::Ref(x), WideValue::Ref(y)) if x == y => true,
        (WideValue::Ref(x), WideValue::Ref(y)) if is_arena_handle(*x) && is_arena_handle(*y) => {
            match (arena.get(*x), arena.get(*y)) {
                (
                    Some(ArenaPayload::Boxed { class: c1, value: v1 }),
                    Some(ArenaPayload::Boxed { class: c2, value: v2 }),
                ) => c1 == c2 && v1 == v2,
                (
                    Some(ArenaPayload::Optional { value: v1 }),
                    Some(ArenaPayload::Optional { value: v2 }),
                ) => match (v1, v2) {
                    (None, None) => true,
                    (Some(a1), Some(a2)) => wide_values_equal_depth(a1, a2, arena, depth + 1),
                    _ => false,
                },
                (
                    Some(ArenaPayload::List { items: l1, .. }),
                    Some(ArenaPayload::List { items: l2, .. }),
                ) => {
                    l1.len() == l2.len()
                        && l1
                            .iter()
                            .zip(l2.iter())
                            .all(|(i1, i2)| wide_values_equal_depth(i1, i2, arena, depth + 1))
                }
                (
                    Some(ArenaPayload::Set { items: s1, .. }),
                    Some(ArenaPayload::Set { items: s2, .. }),
                ) => {
                    s1.len() == s2.len()
                        && s1.iter().all(|i1| {
                            s2.iter()
                                .any(|i2| wide_values_equal_depth(i1, i2, arena, depth + 1))
                        })
                }
                (
                    Some(ArenaPayload::EnumInstance {
                        class: c1,
                        ordinal: o1,
                        ..
                    }),
                    Some(ArenaPayload::EnumInstance {
                        class: c2,
                        ordinal: o2,
                        ..
                    }),
                ) => c1 == c2 && o1 == o2,
                (
                    Some(ArenaPayload::ClassToken { class: c1 }),
                    Some(ArenaPayload::ClassToken { class: c2 }),
                ) => c1 == c2,
                (
                    Some(ArenaPayload::ConstToken { class: c1, tag: t1 }),
                    Some(ArenaPayload::ConstToken { class: c2, tag: t2 }),
                ) => c1 == c2 && t1 == t2,
                _ => false,
            }
        }
        _ => false,
    }
}

fn java_string_hash(s: &str) -> i32 {
    let mut h: i32 = 0;
    for unit in s.encode_utf16() {
        h = h.wrapping_mul(31).wrapping_add(i32::from(unit));
    }
    h
}

fn wide_value_hash(v: &WideValue, arena: &HookArena) -> i32 {
    match v {
        WideValue::Int(x) => *x,
        WideValue::Long(x) => (*x ^ ((*x as u64) >> 32) as i64) as i32,
        WideValue::Float(x) => x.to_bits() as i32,
        WideValue::Double(x) => {
            let b = x.to_bits();
            (b ^ (b >> 32)) as i32
        }
        WideValue::Str(s) => java_string_hash(s),
        WideValue::Ref(0) => 0,
        WideValue::Ref(h) if is_arena_handle(*h) => match arena.get(*h) {
            Some(ArenaPayload::Boxed { value, .. }) => wide_value_hash(value, arena),
            Some(ArenaPayload::EnumInstance { ordinal, .. }) => *ordinal,
            Some(ArenaPayload::ClassToken { class }) => java_string_hash(class),
            Some(ArenaPayload::ConstToken { tag, .. }) => java_string_hash(tag),
            Some(ArenaPayload::Optional { value: Some(inner) }) => wide_value_hash(inner, arena),
            Some(ArenaPayload::Optional { value: None }) => 0,
            _ => *h as i32,
        },
        WideValue::Ref(h) => *h as i32,
    }
}

fn extract_char_sequence(v: &WideValue, arena: &HookArena) -> Result<String, VmError> {
    match v {
        WideValue::Str(s) => Ok(s.clone()),
        WideValue::Ref(h) if is_arena_handle(*h) => match arena.get(*h) {
            Some(ArenaPayload::StringBuilder { buf }) => Ok(buf.clone()),
            _ => Err(VmError::TypeMismatch("expected CharSequence")),
        },
        _ => Err(VmError::TypeMismatch("expected CharSequence")),
    }
}

fn extract_collection_items(v: &WideValue, arena: &HookArena) -> Result<Vec<WideValue>, VmError> {
    let WideValue::Ref(h) = v else {
        return Err(VmError::TypeMismatch("expected Collection reference"));
    };
    match arena.get(*h) {
        Some(ArenaPayload::List { items, .. } | ArenaPayload::Set { items, .. }) => {
            Ok(items.clone())
        }
        _ => Err(VmError::TypeMismatch("expected hook-local Collection")),
    }
}

fn extract_map_entries(
    v: &WideValue,
    arena: &HookArena,
) -> Result<Vec<(WideValue, WideValue)>, VmError> {
    let WideValue::Ref(h) = v else {
        return Err(VmError::TypeMismatch("expected Map reference"));
    };
    match arena.get(*h) {
        Some(ArenaPayload::Map { entries, .. }) => Ok(entries.clone()),
        _ => Err(VmError::TypeMismatch("expected hook-local Map")),
    }
}

fn extract_throwable_message(v: &WideValue, arena: &HookArena) -> Option<String> {
    let WideValue::Ref(h) = v else {
        return None;
    };
    if !is_arena_handle(*h) {
        return None;
    }
    match arena.get(*h) {
        Some(ArenaPayload::Object { args, .. }) => match args.first() {
            Some(WideValue::Str(s)) => Some(s.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn wide_value_to_display(v: &WideValue, arena: &HookArena) -> String {
    match v {
        WideValue::Int(x) => x.to_string(),
        WideValue::Long(x) => x.to_string(),
        WideValue::Float(x) => format_java_float(*x),
        WideValue::Double(x) => format_java_double(*x),
        WideValue::Str(s) => s.clone(),
        WideValue::Ref(0) => "null".to_string(),
        WideValue::Ref(h) if is_arena_handle(*h) => match arena.get(*h) {
            Some(ArenaPayload::Boxed {
                class: "java/lang/Boolean",
                value: WideValue::Int(v),
            }) => if *v != 0 { "true" } else { "false" }.to_string(),
            Some(ArenaPayload::Boxed {
                class: "java/lang/Character",
                value: WideValue::Int(v),
            }) => char::from_u32(*v as u32)
                .map(|c| c.to_string())
                .unwrap_or_default(),
            Some(ArenaPayload::Boxed { value, .. }) => wide_value_to_display(value, arena),
            Some(ArenaPayload::StringBuilder { buf }) => buf.clone(),
            Some(ArenaPayload::EnumInstance { name, .. }) => name.clone(),
            Some(ArenaPayload::ClassToken { class }) => {
                format!("class {}", class.replace('/', "."))
            }
            Some(ArenaPayload::ConstToken { tag, .. }) => (*tag).to_string(),
            Some(ArenaPayload::List { items, .. } | ArenaPayload::Set { items, .. }) => {
                let mut out = String::from("[");
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    out.push_str(&wide_value_to_display(item, arena));
                    if out.len() > MAX_STRING_LEN {
                        break;
                    }
                }
                out.push(']');
                out
            }
            Some(ArenaPayload::Optional { value: Some(inner) }) => {
                format!("Optional[{}]", wide_value_to_display(inner, arena))
            }
            Some(ArenaPayload::Optional { value: None }) => "Optional.empty".to_string(),
            Some(other) => format!("{}@arena:{h:x}", other.runtime_class()),
            None => format!("ref@{h:x}"),
        },
        WideValue::Ref(h) => format!("host@{h:x}"),
    }
}

fn wide_value_as_i64(v: &WideValue, arena: &HookArena) -> Option<i64> {
    match v {
        WideValue::Int(x) => Some(i64::from(*x)),
        WideValue::Long(x) => Some(*x),
        WideValue::Ref(h) if is_arena_handle(*h) => match arena.get(*h) {
            Some(ArenaPayload::Boxed {
                value: WideValue::Int(x),
                ..
            }) => Some(i64::from(*x)),
            Some(ArenaPayload::Boxed {
                value: WideValue::Long(x),
                ..
            }) => Some(*x),
            _ => None,
        },
        _ => None,
    }
}

fn wide_value_as_f64(v: &WideValue, arena: &HookArena) -> Option<f64> {
    match v {
        WideValue::Float(x) => Some(f64::from(*x)),
        WideValue::Double(x) => Some(*x),
        WideValue::Int(x) => Some(f64::from(*x)),
        WideValue::Long(x) => Some(*x as f64),
        WideValue::Ref(h) if is_arena_handle(*h) => match arena.get(*h) {
            Some(ArenaPayload::Boxed { value, .. }) => wide_value_as_f64(value, arena),
            _ => None,
        },
        _ => None,
    }
}

fn wide_value_as_bool(v: &WideValue, arena: &HookArena) -> bool {
    match v {
        WideValue::Int(x) => *x != 0,
        WideValue::Ref(0) => false,
        WideValue::Ref(h) if is_arena_handle(*h) => match arena.get(*h) {
            Some(ArenaPayload::Boxed {
                class: "java/lang/Boolean",
                value: WideValue::Int(x),
            }) => *x != 0,
            _ => true,
        },
        _ => true,
    }
}

/// Pure bounded `String.format` / `String.formatted` formatter (capped at `MAX_STRING_LEN`).
fn format_java_printf(
    fmt: &str,
    args: &[WideValue],
    arena: &HookArena,
) -> Result<String, VmError> {
    let bytes = fmt.as_bytes();
    let mut out = String::new();
    let mut i = 0usize;
    let mut arg_idx = 0usize;
    while i < bytes.len() {
        if out.len() > MAX_STRING_LEN {
            return Err(VmError::StringTooLong {
                len: out.len(),
                max: MAX_STRING_LEN,
            });
        }
        if bytes[i] != b'%' {
            let ch = fmt[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        i += 1;
        if i >= bytes.len() {
            return Err(VmError::TypeMismatch("String.format trailing '%'"));
        }
        if bytes[i] == b'%' {
            out.push('%');
            i += 1;
            continue;
        }
        if bytes[i] == b'n' {
            out.push('\n');
            i += 1;
            continue;
        }
        // Optional argument index (`1$`), flags (`-+# 0,(`), width, `.precision`.
        let mut explicit_idx: Option<usize> = None;
        let scan_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'$' && i > scan_start {
            if let Ok(n) = fmt[scan_start..i].parse::<usize>() {
                if n > 0 {
                    explicit_idx = Some(n - 1);
                }
            }
            i += 1;
        } else {
            i = scan_start;
        }
        let mut zero_pad = false;
        while i < bytes.len() && matches!(bytes[i], b'-' | b'+' | b'#' | b' ' | b'0' | b',' | b'(') {
            if bytes[i] == b'0' {
                zero_pad = true;
            }
            i += 1;
        }
        let w_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        let width: usize = fmt[w_start..i].parse().unwrap_or(0).min(64);
        let mut precision: Option<usize> = None;
        if i < bytes.len() && bytes[i] == b'.' {
            i += 1;
            let p_start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            precision = Some(fmt[p_start..i].parse().unwrap_or(0).min(32));
        }
        if i >= bytes.len() {
            return Err(VmError::TypeMismatch("String.format truncated specifier"));
        }
        let spec = bytes[i] as char;
        i += 1;
        let idx = match explicit_idx {
            Some(k) => k,
            None => {
                let k = arg_idx;
                arg_idx += 1;
                k
            }
        };
        let Some(val) = args.get(idx) else {
            return Err(VmError::TypeMismatch("String.format missing format argument"));
        };
        let mut piece = match spec {
            's' => wide_value_to_display(val, arena),
            'S' => wide_value_to_display(val, arena).to_ascii_uppercase(),
            'b' => if wide_value_as_bool(val, arena) { "true" } else { "false" }.to_string(),
            'B' => if wide_value_as_bool(val, arena) { "TRUE" } else { "FALSE" }.to_string(),
            'd' => wide_value_as_i64(val, arena)
                .ok_or(VmError::TypeMismatch("String.format %d non-integer"))?
                .to_string(),
            'x' => format!(
                "{:x}",
                wide_value_as_i64(val, arena)
                    .ok_or(VmError::TypeMismatch("String.format %x non-integer"))?
            ),
            'X' => format!(
                "{:X}",
                wide_value_as_i64(val, arena)
                    .ok_or(VmError::TypeMismatch("String.format %X non-integer"))?
            ),
            'o' => format!(
                "{:o}",
                wide_value_as_i64(val, arena)
                    .ok_or(VmError::TypeMismatch("String.format %o non-integer"))?
            ),
            'c' | 'C' => {
                let code = wide_value_as_i64(val, arena)
                    .ok_or(VmError::TypeMismatch("String.format %c non-char"))? as u32;
                let ch = char::from_u32(code).unwrap_or('\u{FFFD}');
                if spec == 'C' {
                    ch.to_uppercase().to_string()
                } else {
                    ch.to_string()
                }
            }
            'f' | 'e' | 'E' | 'g' | 'G' => {
                let f = wide_value_as_f64(val, arena)
                    .ok_or(VmError::TypeMismatch("String.format %f non-float"))?;
                let prec = precision.unwrap_or(6);
                format!("{f:.prec$}")
            }
            _ => return Err(VmError::TypeMismatch("String.format unsupported specifier")),
        };
        if width > piece.len() {
            let pad = if zero_pad { '0' } else { ' ' };
            let prefix: String = std::iter::repeat_n(pad, width - piece.len()).collect();
            piece = format!("{prefix}{piece}");
        }
        out.push_str(&piece);
    }
    if out.len() > MAX_STRING_LEN {
        return Err(VmError::StringTooLong {
            len: out.len(),
            max: MAX_STRING_LEN,
        });
    }
    Ok(out)
}

fn format_slf4j_message(template: &str, args: &[WideValue], arena: &HookArena) -> String {
    let mut out = String::new();
    let mut arg_idx = 0usize;
    let mut rest = template;
    while let Some(pos) = rest.find("{}") {
        out.push_str(&rest[..pos]);
        if let Some(arg) = args.get(arg_idx) {
            out.push_str(&wide_value_to_display(arg, arena));
            arg_idx += 1;
        } else {
            out.push_str("{}");
        }
        rest = &rest[pos + 2..];
        if out.len() >= MAX_STRING_LEN {
            return out;
        }
    }
    out.push_str(rest);
    out
}

/// Reusable bounded invocation of an `ArenaPayload::Lambda` (same-class method,
/// pure JDK method reference, host method reference, or constructor reference)
/// sharing caller `fuel`, `executed`, `arena`, and `depth + 1`.
#[allow(clippy::too_many_arguments)]
fn invoke_arena_lambda(
    lambda_val: &WideValue,
    expected_sam: Option<(&str, &str)>,
    call_args: &[WideValue],
    caller: &VerifiedMethod,
    host: &mut dyn WideSubsetVmHost,
    fuel: u32,
    executed: &mut u32,
    arena: &mut HookArena,
    depth: usize,
) -> Result<Option<WideValue>, VmError> {
    if depth + 1 > MAX_LAMBDA_CALL_DEPTH {
        return Err(VmError::CallDepthExceeded {
            depth: depth + 1,
            max: MAX_LAMBDA_CALL_DEPTH,
        });
    }
    let WideValue::Ref(handle) = lambda_val else {
        return Err(VmError::TypeMismatch("lambda invocation on non-reference"));
    };
    let (lam_iface, lam_method, impl_owner, impl_name, impl_descriptor, impl_is_static, captures) =
        match arena.get(*handle) {
            Some(ArenaPayload::Lambda {
                sam_interface,
                sam_method,
                impl_owner,
                impl_name,
                impl_descriptor,
                impl_is_static,
                captures,
            }) => (
                sam_interface.clone(),
                sam_method.clone(),
                impl_owner.clone(),
                impl_name.clone(),
                impl_descriptor.clone(),
                *impl_is_static,
                captures.clone(),
            ),
            _ => {
                return Err(VmError::TypeMismatch(
                    "lambda invocation receiver is not an arena lambda",
                ))
            }
        };
    if let Some((want_iface, want_method)) = expected_sam {
        if lam_iface != want_iface || lam_method != want_method {
            return Err(VmError::ClassCastFailed {
                actual: lam_iface,
                expected: want_iface.to_string(),
            });
        }
    }
    let mut full_args = captures;
    full_args.extend_from_slice(call_args);
    if let Some(target_verified) = caller
        .lambda_targets
        .get(&(impl_name.clone(), impl_descriptor.clone()))
    {
        return execute_verified_wide_inner(
            target_verified,
            &full_args,
            host,
            fuel,
            executed,
            arena,
            depth + 1,
        );
    }
    if impl_name == "<init>" && (arena_constructible(&impl_owner, Some(&impl_descriptor)) || impl_owner == caller.class_name) {
        let h = arena.alloc_object(&impl_owner)?;
        let init_payload = match impl_owner.as_str() {
            "java/util/ArrayList" => Some(ArenaPayload::List {
                class: "java/util/ArrayList",
                items: if impl_descriptor == "(Ljava/util/Collection;)V" {
                    extract_collection_items(&full_args[0], arena)?
                } else {
                    Vec::new()
                },
            }),
            "java/util/LinkedList" => Some(ArenaPayload::List {
                class: "java/util/LinkedList",
                items: if impl_descriptor == "(Ljava/util/Collection;)V" {
                    extract_collection_items(&full_args[0], arena)?
                } else {
                    Vec::new()
                },
            }),
            "java/util/HashMap" => Some(ArenaPayload::Map {
                class: "java/util/HashMap",
                entries: if impl_descriptor == "(Ljava/util/Map;)V" {
                    extract_map_entries(&full_args[0], arena)?
                } else {
                    Vec::new()
                },
            }),
            "java/util/LinkedHashMap" => Some(ArenaPayload::Map {
                class: "java/util/LinkedHashMap",
                entries: if impl_descriptor == "(Ljava/util/Map;)V" {
                    extract_map_entries(&full_args[0], arena)?
                } else {
                    Vec::new()
                },
            }),
            "java/util/HashSet" => Some(ArenaPayload::Set {
                class: "java/util/HashSet",
                items: Vec::new(),
            }),
            "java/util/LinkedHashSet" => Some(ArenaPayload::Set {
                class: "java/util/LinkedHashSet",
                items: Vec::new(),
            }),
            "java/lang/StringBuilder" => Some(ArenaPayload::StringBuilder {
                buf: if impl_descriptor == "(Ljava/lang/String;)V"
                    || impl_descriptor == "(Ljava/lang/CharSequence;)V"
                {
                    extract_char_sequence(&full_args[0], arena)?
                } else {
                    String::new()
                },
            }),
            _ => None,
        };
        if let Some(slot) = arena.get_mut(h) {
            if let Some(payload) = init_payload {
                *slot = payload;
            } else if let ArenaPayload::Object {
                descriptor, args, ..
            } = slot
            {
                *descriptor = Some(impl_descriptor);
                *args = full_args;
            }
        }
        return Ok(Some(WideValue::Ref(h)));
    }
    let impl_opcode = if impl_is_static { 0xB8 } else { 0xB6 };
    if let Some(pure_op) =
        PureJdkOp::resolve(impl_opcode, &impl_owner, &impl_name, &impl_descriptor)
    {
        let mut mini_stack = full_args;
        let mut mini_slots: usize = mini_stack.iter().map(|v| v.ty().slot_width()).sum();
        let max_s = mini_slots.max(4) + 4;
        execute_pure_jdk_op(
            pure_op,
            &mut mini_stack,
            &mut mini_slots,
            max_s,
            caller,
            host,
            fuel,
            executed,
            arena,
            depth + 1,
        )?;
        return Ok(mini_stack.pop());
    }
    if let HostResolution::Kind(kind) =
        resolve_host_call(&impl_owner, &impl_name, &impl_descriptor)
    {
        let mut narrow_args = Vec::with_capacity(full_args.len());
        for v in &full_args {
            narrow_args.push(v.to_narrow()?);
        }
        reject_arena_escape(
            host.accepts_arena_handles(),
            &full_args,
            &format!("{kind:?}"),
        )?;
        return Ok(host.call(kind, &narrow_args)?.map(|v| v.to_wide()));
    }
    if let ModHostResolution::Kind(kind) =
        resolve_mod_host_call(&impl_owner, &impl_name, &impl_descriptor)
    {
        reject_arena_escape(
            host.accepts_arena_handles(),
            &full_args,
            &format!("{kind:?}"),
        )?;
        return host.call_wide(kind, &full_args);
    }
    Err(VmError::UnknownHostCall {
        offset: 0,
        class: impl_owner,
        method: impl_name,
        descriptor: impl_descriptor,
    })
}

fn natural_compare_wide(a: &WideValue, b: &WideValue, arena: &HookArena) -> Result<std::cmp::Ordering, VmError> {
    match (a, b) {
        (WideValue::Str(x), WideValue::Str(y)) => Ok(x.cmp(y)),
        (WideValue::Int(x), WideValue::Int(y)) => Ok(x.cmp(y)),
        (WideValue::Long(x), WideValue::Long(y)) => Ok(x.cmp(y)),
        (WideValue::Float(x), WideValue::Float(y)) => Ok(x.total_cmp(y)),
        (WideValue::Double(x), WideValue::Double(y)) => Ok(x.total_cmp(y)),
        (WideValue::Ref(h1), WideValue::Ref(h2)) if is_arena_handle(*h1) && is_arena_handle(*h2) => {
            match (arena.get(*h1), arena.get(*h2)) {
                (
                    Some(ArenaPayload::Boxed { value: v1, .. }),
                    Some(ArenaPayload::Boxed { value: v2, .. }),
                ) => natural_compare_wide(v1, v2, arena),
                (
                    Some(ArenaPayload::EnumInstance { ordinal: o1, .. }),
                    Some(ArenaPayload::EnumInstance { ordinal: o2, .. }),
                ) => Ok(o1.cmp(o2)),
                _ => Err(VmError::TypeMismatch("values are not naturally comparable")),
            }
        }
        _ => Err(VmError::TypeMismatch("values are not naturally comparable")),
    }
}

#[allow(clippy::too_many_arguments)]
fn compare_wide_values(
    a: &WideValue,
    b: &WideValue,
    cmp: Option<&WideValue>,
    caller: &VerifiedMethod,
    host: &mut dyn WideSubsetVmHost,
    fuel: u32,
    executed: &mut u32,
    arena: &mut HookArena,
    depth: usize,
) -> Result<std::cmp::Ordering, VmError> {
    let Some(cmp_val) = cmp else {
        return natural_compare_wide(a, b, arena);
    };
    let WideValue::Ref(h) = cmp_val else {
        return Err(VmError::TypeMismatch("Comparator must be a reference"));
    };
    if let Some(ArenaPayload::Comparator { kind }) = arena.get(*h).cloned() {
        return match kind {
            ArenaComparatorKind::Natural => natural_compare_wide(a, b, arena),
            ArenaComparatorKind::Reverse => Ok(natural_compare_wide(a, b, arena)?.reverse()),
            ArenaComparatorKind::KeyExtractor { key_fn, reversed } => {
                let ka = invoke_arena_lambda(&key_fn, None, std::slice::from_ref(a), caller, host, fuel, executed, arena, depth)?
                    .ok_or(VmError::TypeMismatch("Comparator key extractor returned void"))?;
                let kb = invoke_arena_lambda(&key_fn, None, std::slice::from_ref(b), caller, host, fuel, executed, arena, depth)?
                    .ok_or(VmError::TypeMismatch("Comparator key extractor returned void"))?;
                let ord = natural_compare_wide(&ka, &kb, arena)?;
                Ok(if reversed { ord.reverse() } else { ord })
            }
            ArenaComparatorKind::IntKeyExtractor { key_fn, reversed } => {
                let ka = match invoke_arena_lambda(&key_fn, None, std::slice::from_ref(a), caller, host, fuel, executed, arena, depth)? {
                    Some(WideValue::Int(v)) => v,
                    _ => return Err(VmError::TypeMismatch("Comparator.comparingInt returned non-int")),
                };
                let kb = match invoke_arena_lambda(&key_fn, None, std::slice::from_ref(b), caller, host, fuel, executed, arena, depth)? {
                    Some(WideValue::Int(v)) => v,
                    _ => return Err(VmError::TypeMismatch("Comparator.comparingInt returned non-int")),
                };
                let ord = ka.cmp(&kb);
                Ok(if reversed { ord.reverse() } else { ord })
            }
        };
    }
    match invoke_arena_lambda(cmp_val, None, &[a.clone(), b.clone()], caller, host, fuel, executed, arena, depth)? {
        Some(WideValue::Int(c)) => Ok(c.cmp(&0)),
        _ => Err(VmError::TypeMismatch("Comparator.compare must return int")),
    }
}

fn take_stream_items(handle: u32, arena: &mut HookArena) -> Result<Vec<WideValue>, VmError> {
    match arena.get_mut(handle) {
        Some(ArenaPayload::Stream { items, consumed }) => {
            if *consumed {
                return Err(VmError::TypeMismatch(
                    "Stream has already been operated upon or closed",
                ));
            }
            *consumed = true;
            Ok(std::mem::take(items))
        }
        _ => Err(VmError::TypeMismatch("expected hook-local Stream")),
    }
}

fn take_int_stream_items(handle: u32, arena: &mut HookArena) -> Result<Vec<i32>, VmError> {
    match arena.get_mut(handle) {
        Some(ArenaPayload::IntStream { items, consumed }) => {
            if *consumed {
                return Err(VmError::TypeMismatch(
                    "IntStream has already been operated upon or closed",
                ));
            }
            *consumed = true;
            Ok(std::mem::take(items))
        }
        _ => Err(VmError::TypeMismatch("expected hook-local IntStream")),
    }
}

fn extract_codec_desc(v: &WideValue, arena: &HookArena) -> Result<CodecDescriptor, VmError> {
    let WideValue::Ref(h) = v else {
        return Err(VmError::TypeMismatch("expected Codec reference"));
    };
    match arena.get(*h) {
        Some(ArenaPayload::Codec { desc, .. }) => Ok(desc.clone()),
        _ => Err(VmError::TypeMismatch("expected hook-local Codec descriptor")),
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_pure_jdk_op(
    op: PureJdkOp,
    stack: &mut Vec<WideValue>,
    slots: &mut usize,
    max_stack: usize,
    caller: &VerifiedMethod,
    host: &mut dyn WideSubsetVmHost,
    fuel: u32,
    executed: &mut u32,
    arena: &mut HookArena,
    depth: usize,
) -> Result<(), VmError> {
    macro_rules! pop {
        () => {
            match stack.pop() {
                Some(value) => {
                    *slots = slots.saturating_sub(value.ty().slot_width());
                    value
                }
                None => return Err(VmError::StackUnderflow),
            }
        };
    }
    macro_rules! pop_int {
        () => {
            match pop!() {
                WideValue::Int(v) => v,
                _ => return Err(VmError::TypeMismatch("expected Int operand")),
            }
        };
    }
    macro_rules! pop_long {
        () => {
            match pop!() {
                WideValue::Long(v) => v,
                _ => return Err(VmError::TypeMismatch("expected Long operand")),
            }
        };
    }
    macro_rules! pop_float {
        () => {
            match pop!() {
                WideValue::Float(v) => v,
                _ => return Err(VmError::TypeMismatch("expected Float operand")),
            }
        };
    }
    macro_rules! pop_double {
        () => {
            match pop!() {
                WideValue::Double(v) => v,
                _ => return Err(VmError::TypeMismatch("expected Double operand")),
            }
        };
    }
    macro_rules! pop_ref_handle {
        ($msg:expr) => {
            match pop!() {
                WideValue::Ref(h) if h != 0 => h,
                _ => return Err(VmError::TypeMismatch($msg)),
            }
        };
    }
    macro_rules! push {
        ($v:expr) => {{
            let val: WideValue = $v;
            let width = val.ty().slot_width();
            if *slots + width > max_stack {
                return Err(VmError::VerifyStackOverflow { offset: 0 });
            }
            *slots += width;
            stack.push(val);
        }};
    }
    macro_rules! push_str_bounded {
        ($s:expr) => {{
            let s: String = $s;
            if s.len() > MAX_STRING_LEN {
                return Err(VmError::StringTooLong {
                    len: s.len(),
                    max: MAX_STRING_LEN,
                });
            }
            push!(WideValue::Str(s));
        }};
    }

    match op {
        PureJdkOp::ObjectsRequireNonNull => {
            let obj = pop!();
            if matches!(obj, WideValue::Ref(0)) || !obj.is_ref_kind() {
                return Err(VmError::TypeMismatch("Objects.requireNonNull got null"));
            }
            push!(obj);
        }
        PureJdkOp::ObjectsRequireNonNullMsg => {
            let _msg = pop!();
            let obj = pop!();
            if matches!(obj, WideValue::Ref(0)) || !obj.is_ref_kind() {
                return Err(VmError::TypeMismatch("Objects.requireNonNull got null"));
            }
            push!(obj);
        }
        PureJdkOp::KotlinCheckNotNull => {
            let _name = pop!();
            let obj = pop!();
            if matches!(obj, WideValue::Ref(0)) || !obj.is_ref_kind() {
                return Err(VmError::TypeMismatch("Kotlin Intrinsics null check failed"));
            }
        }
        PureJdkOp::KotlinCheckNotNull1 => {
            let obj = pop!();
            if matches!(obj, WideValue::Ref(0)) || !obj.is_ref_kind() {
                return Err(VmError::TypeMismatch("Kotlin Intrinsics null check failed"));
            }
        }
        PureJdkOp::ObjectsEquals => {
            let b = pop!();
            let a = pop!();
            push!(WideValue::Int(i32::from(wide_values_equal(&a, &b, arena))));
        }
        PureJdkOp::ObjectsIsNull => {
            let obj = pop!();
            push!(WideValue::Int(i32::from(matches!(obj, WideValue::Ref(0)))));
        }
        PureJdkOp::ObjectsNonNull => {
            let obj = pop!();
            push!(WideValue::Int(i32::from(!matches!(obj, WideValue::Ref(0)))));
        }
        PureJdkOp::ObjectsHashCode => {
            let obj = pop!();
            push!(WideValue::Int(wide_value_hash(&obj, arena)));
        }
        PureJdkOp::ObjectsToString => {
            let obj = pop!();
            let s = format_concat_value(StringConcatArg::Ref, &obj, arena, host)?;
            push_str_bounded!(s);
        }
        PureJdkOp::ObjectsToStringDefault => {
            let default_val = pop!();
            let obj = pop!();
            if matches!(obj, WideValue::Ref(0)) {
                push!(default_val);
            } else {
                let s = format_concat_value(StringConcatArg::Ref, &obj, arena, host)?;
                push_str_bounded!(s);
            }
        }
        PureJdkOp::ObjectEquals => {
            let other = pop!();
            let recv = pop!();
            if matches!(recv, WideValue::Ref(0)) {
                return Err(VmError::TypeMismatch("Object.equals on null receiver"));
            }
            push!(WideValue::Int(i32::from(wide_values_equal(
                &recv, &other, arena
            ))));
        }
        PureJdkOp::ObjectHashCode => {
            let recv = pop!();
            if matches!(recv, WideValue::Ref(0)) {
                return Err(VmError::TypeMismatch("Object.hashCode on null receiver"));
            }
            push!(WideValue::Int(wide_value_hash(&recv, arena)));
        }
        PureJdkOp::ObjectToString => {
            let recv = pop!();
            if matches!(recv, WideValue::Ref(0)) {
                return Err(VmError::TypeMismatch("Object.toString on null receiver"));
            }
            let s = format_concat_value(StringConcatArg::Ref, &recv, arena, host)?;
            push_str_bounded!(s);
        }
        PureJdkOp::BoxBoolean => {
            let v = i32::from(pop_int!() != 0);
            let h = arena.alloc_boxed("java/lang/Boolean", WideValue::Int(v))?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::UnboxBoolean => {
            let h = pop_ref_handle!("Boolean.booleanValue on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::Boxed {
                    class: "java/lang/Boolean",
                    value: WideValue::Int(v),
                }) => push!(WideValue::Int(i32::from(*v != 0))),
                _ => return Err(VmError::TypeMismatch("Boolean.booleanValue wrong type")),
            }
        }
        PureJdkOp::BooleanParseBoolean => {
            let s = match pop!() {
                WideValue::Str(s) => s.eq_ignore_ascii_case("true"),
                WideValue::Ref(0) => false,
                _ => return Err(VmError::TypeMismatch("Boolean.parseBoolean non-string")),
            };
            push!(WideValue::Int(i32::from(s)));
        }
        PureJdkOp::BoxByte => {
            let v = i32::from(pop_int!() as i8);
            let h = arena.alloc_boxed("java/lang/Byte", WideValue::Int(v))?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::UnboxByte => {
            let h = pop_ref_handle!("Byte.byteValue on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::Boxed {
                    class: "java/lang/Byte",
                    value: WideValue::Int(v),
                }) => push!(WideValue::Int(*v)),
                _ => return Err(VmError::TypeMismatch("Byte.byteValue wrong type")),
            }
        }
        PureJdkOp::BoxShort => {
            let v = i32::from(pop_int!() as i16);
            let h = arena.alloc_boxed("java/lang/Short", WideValue::Int(v))?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::UnboxShort => {
            let h = pop_ref_handle!("Short.shortValue on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::Boxed {
                    class: "java/lang/Short",
                    value: WideValue::Int(v),
                }) => push!(WideValue::Int(*v)),
                _ => return Err(VmError::TypeMismatch("Short.shortValue wrong type")),
            }
        }
        PureJdkOp::BoxChar => {
            let v = i32::from(pop_int!() as u16);
            let h = arena.alloc_boxed("java/lang/Character", WideValue::Int(v))?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::UnboxChar => {
            let h = pop_ref_handle!("Character.charValue on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::Boxed {
                    class: "java/lang/Character",
                    value: WideValue::Int(v),
                }) => push!(WideValue::Int(*v)),
                _ => return Err(VmError::TypeMismatch("Character.charValue wrong type")),
            }
        }
        PureJdkOp::BoxInt => {
            let v = pop_int!();
            let h = arena.alloc_boxed("java/lang/Integer", WideValue::Int(v))?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::UnboxInt => {
            let h = pop_ref_handle!("Integer.intValue on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::Boxed {
                    class: "java/lang/Integer",
                    value: WideValue::Int(v),
                }) => push!(WideValue::Int(*v)),
                _ => return Err(VmError::TypeMismatch("Integer.intValue wrong type")),
            }
        }
        PureJdkOp::BoxLong => {
            let v = pop_long!();
            let h = arena.alloc_boxed("java/lang/Long", WideValue::Long(v))?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::UnboxLong => {
            let h = pop_ref_handle!("Long.longValue on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::Boxed {
                    class: "java/lang/Long",
                    value: WideValue::Long(v),
                }) => push!(WideValue::Long(*v)),
                _ => return Err(VmError::TypeMismatch("Long.longValue wrong type")),
            }
        }
        PureJdkOp::BoxFloat => {
            let v = pop_float!();
            let h = arena.alloc_boxed("java/lang/Float", WideValue::Float(v))?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::UnboxFloat => {
            let h = pop_ref_handle!("Float.floatValue on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::Boxed {
                    class: "java/lang/Float",
                    value: WideValue::Float(v),
                }) => push!(WideValue::Float(*v)),
                _ => return Err(VmError::TypeMismatch("Float.floatValue wrong type")),
            }
        }
        PureJdkOp::BoxDouble => {
            let v = pop_double!();
            let h = arena.alloc_boxed("java/lang/Double", WideValue::Double(v))?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::UnboxDouble => {
            let h = pop_ref_handle!("Double.doubleValue on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::Boxed {
                    class: "java/lang/Double",
                    value: WideValue::Double(v),
                }) => push!(WideValue::Double(*v)),
                _ => return Err(VmError::TypeMismatch("Double.doubleValue wrong type")),
            }
        }
        PureJdkOp::IntCompare => {
            let b = pop_int!();
            let a = pop_int!();
            push!(WideValue::Int(match a.cmp(&b) {
                Ordering::Less => -1,
                Ordering::Equal => 0,
                Ordering::Greater => 1,
            }));
        }
        PureJdkOp::LongCompare => {
            let b = pop_long!();
            let a = pop_long!();
            push!(WideValue::Int(match a.cmp(&b) {
                Ordering::Less => -1,
                Ordering::Equal => 0,
                Ordering::Greater => 1,
            }));
        }
        PureJdkOp::FloatCompare => {
            let b = pop_float!();
            let a = pop_float!();
            push!(WideValue::Int(match a.total_cmp(&b) {
                Ordering::Less => -1,
                Ordering::Equal => 0,
                Ordering::Greater => 1,
            }));
        }
        PureJdkOp::DoubleCompare => {
            let b = pop_double!();
            let a = pop_double!();
            push!(WideValue::Int(match a.total_cmp(&b) {
                Ordering::Less => -1,
                Ordering::Equal => 0,
                Ordering::Greater => 1,
            }));
        }
        PureJdkOp::IntParseInt => {
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("Integer.parseInt requires String"));
            };
            let parsed = s
                .parse::<i32>()
                .map_err(|_| VmError::TypeMismatch("Integer.parseInt bad format"))?;
            push!(WideValue::Int(parsed));
        }
        PureJdkOp::IntToString => {
            let v = pop_int!();
            push!(WideValue::Str(v.to_string()));
        }
        PureJdkOp::LongParseLong => {
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("Long.parseLong requires String"));
            };
            let parsed = s
                .parse::<i64>()
                .map_err(|_| VmError::TypeMismatch("Long.parseLong bad format"))?;
            push!(WideValue::Long(parsed));
        }
        PureJdkOp::LongToString => {
            let v = pop_long!();
            push!(WideValue::Str(v.to_string()));
        }
        PureJdkOp::FloatParseFloat => {
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("Float.parseFloat requires String"));
            };
            let parsed = s
                .trim()
                .parse::<f32>()
                .map_err(|_| VmError::TypeMismatch("Float.parseFloat bad format"))?;
            push!(WideValue::Float(parsed));
        }
        PureJdkOp::DoubleParseDouble => {
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("Double.parseDouble requires String"));
            };
            let parsed = s
                .trim()
                .parse::<f64>()
                .map_err(|_| VmError::TypeMismatch("Double.parseDouble bad format"))?;
            push!(WideValue::Double(parsed));
        }
        PureJdkOp::FloatIsNaN => {
            let v = pop_float!();
            push!(WideValue::Int(i32::from(v.is_nan())));
        }
        PureJdkOp::FloatIsFinite => {
            let v = pop_float!();
            push!(WideValue::Int(i32::from(v.is_finite())));
        }
        PureJdkOp::DoubleIsNaN => {
            let v = pop_double!();
            push!(WideValue::Int(i32::from(v.is_nan())));
        }
        PureJdkOp::DoubleIsFinite => {
            let v = pop_double!();
            push!(WideValue::Int(i32::from(v.is_finite())));
        }
        PureJdkOp::StringLength => {
            let recv = pop!();
            let s = extract_char_sequence(&recv, arena)?;
            push!(WideValue::Int(s.encode_utf16().count() as i32));
        }
        PureJdkOp::StringIsEmpty => {
            let recv = pop!();
            let s = extract_char_sequence(&recv, arena)?;
            push!(WideValue::Int(i32::from(s.is_empty())));
        }
        PureJdkOp::StringEquals => {
            let other = pop!();
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.equals on non-string"));
            };
            let eq = matches!(other, WideValue::Str(ref o) if o == &s);
            push!(WideValue::Int(i32::from(eq)));
        }
        PureJdkOp::StringEqualsIgnoreCase => {
            let other = pop!();
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.equalsIgnoreCase on non-string"));
            };
            let eq = matches!(other, WideValue::Str(ref o) if s.eq_ignore_ascii_case(o));
            push!(WideValue::Int(i32::from(eq)));
        }
        PureJdkOp::StringStartsWith => {
            let WideValue::Str(prefix) = pop!() else {
                return Err(VmError::TypeMismatch("String.startsWith non-string arg"));
            };
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.startsWith on non-string"));
            };
            push!(WideValue::Int(i32::from(s.starts_with(&prefix))));
        }
        PureJdkOp::StringEndsWith => {
            let WideValue::Str(suffix) = pop!() else {
                return Err(VmError::TypeMismatch("String.endsWith non-string arg"));
            };
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.endsWith on non-string"));
            };
            push!(WideValue::Int(i32::from(s.ends_with(&suffix))));
        }
        PureJdkOp::StringContains => {
            let needle_val = pop!();
            let needle = extract_char_sequence(&needle_val, arena)?;
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.contains on non-string"));
            };
            push!(WideValue::Int(i32::from(s.contains(&needle))));
        }
        PureJdkOp::StringConcat => {
            let WideValue::Str(rhs) = pop!() else {
                return Err(VmError::TypeMismatch("String.concat non-string arg"));
            };
            let WideValue::Str(mut lhs) = pop!() else {
                return Err(VmError::TypeMismatch("String.concat on non-string"));
            };
            if lhs.len().saturating_add(rhs.len()) > MAX_STRING_LEN {
                return Err(VmError::StringTooLong {
                    len: lhs.len().saturating_add(rhs.len()),
                    max: MAX_STRING_LEN,
                });
            }
            lhs.push_str(&rhs);
            push!(WideValue::Str(lhs));
        }
        PureJdkOp::StringValueOf(kind) => {
            let val = pop!();
            let s = format_concat_value(kind, &val, arena, host)?;
            push_str_bounded!(s);
        }
        PureJdkOp::StringToLowerCase => {
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.toLowerCase on non-string"));
            };
            push_str_bounded!(s.to_lowercase());
        }
        PureJdkOp::StringToUpperCase => {
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.toUpperCase on non-string"));
            };
            push_str_bounded!(s.to_uppercase());
        }
        PureJdkOp::StringTrim => {
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.trim on non-string"));
            };
            let trimmed = s.trim_matches(|c: char| (c as u32) <= 0x20).to_string();
            push!(WideValue::Str(trimmed));
        }
        PureJdkOp::StringStrip => {
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.strip on non-string"));
            };
            push!(WideValue::Str(s.trim().to_string()));
        }
        PureJdkOp::StringSubstring1 => {
            let begin = pop_int!();
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.substring on non-string"));
            };
            let units: Vec<u16> = s.encode_utf16().collect();
            if begin < 0 || (begin as usize) > units.len() {
                return Err(VmError::TypeMismatch("String.substring index out of bounds"));
            }
            let out = String::from_utf16_lossy(&units[begin as usize..]);
            push!(WideValue::Str(out));
        }
        PureJdkOp::StringSubstring2 => {
            let end = pop_int!();
            let begin = pop_int!();
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.substring on non-string"));
            };
            let units: Vec<u16> = s.encode_utf16().collect();
            if begin < 0 || end < begin || (end as usize) > units.len() {
                return Err(VmError::TypeMismatch("String.substring index out of bounds"));
            }
            let out = String::from_utf16_lossy(&units[begin as usize..end as usize]);
            push!(WideValue::Str(out));
        }
        PureJdkOp::StringCharAt => {
            let idx = pop_int!();
            let recv = pop!();
            let s = extract_char_sequence(&recv, arena)?;
            let units: Vec<u16> = s.encode_utf16().collect();
            if idx < 0 || (idx as usize) >= units.len() {
                return Err(VmError::TypeMismatch("String.charAt index out of bounds"));
            }
            push!(WideValue::Int(i32::from(units[idx as usize])));
        }
        PureJdkOp::StringIndexOfChar => {
            let ch = pop_int!();
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.indexOf on non-string"));
            };
            let pos = if (0..=0xFFFF).contains(&ch) {
                s.encode_utf16()
                    .position(|u| u == ch as u16)
                    .map_or(-1, |i| i as i32)
            } else {
                -1
            };
            push!(WideValue::Int(pos));
        }
        PureJdkOp::StringIndexOfStr => {
            let WideValue::Str(needle) = pop!() else {
                return Err(VmError::TypeMismatch("String.indexOf non-string arg"));
            };
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.indexOf on non-string"));
            };
            let pos = s
                .find(&needle)
                .map_or(-1, |byte_idx| s[..byte_idx].encode_utf16().count() as i32);
            push!(WideValue::Int(pos));
        }
        PureJdkOp::StringLastIndexOfChar => {
            let ch = pop_int!();
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.lastIndexOf on non-string"));
            };
            let units: Vec<u16> = s.encode_utf16().collect();
            let pos = if (0..=0xFFFF).contains(&ch) {
                units
                    .iter()
                    .rposition(|&u| u == ch as u16)
                    .map_or(-1, |i| i as i32)
            } else {
                -1
            };
            push!(WideValue::Int(pos));
        }
        PureJdkOp::StringLastIndexOfStr => {
            let WideValue::Str(needle) = pop!() else {
                return Err(VmError::TypeMismatch("String.lastIndexOf non-string arg"));
            };
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.lastIndexOf on non-string"));
            };
            let pos = s
                .rfind(&needle)
                .map_or(-1, |byte_idx| s[..byte_idx].encode_utf16().count() as i32);
            push!(WideValue::Int(pos));
        }
        PureJdkOp::StringReplaceChar => {
            let new_c = char::from_u32((pop_int!() as u16) as u32).unwrap_or('\u{FFFD}');
            let old_c = char::from_u32((pop_int!() as u16) as u32).unwrap_or('\u{FFFD}');
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.replace on non-string"));
            };
            let out: String = s.chars().map(|c| if c == old_c { new_c } else { c }).collect();
            push_str_bounded!(out);
        }
        PureJdkOp::StringReplaceSeq => {
            let repl_v = pop!();
            let target_v = pop!();
            let repl = extract_char_sequence(&repl_v, arena)?;
            let target = extract_char_sequence(&target_v, arena)?;
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.replace on non-string"));
            };
            let out = s.replace(&target, &repl);
            push_str_bounded!(out);
        }
        PureJdkOp::StringCompareTo => {
            let WideValue::Str(other) = pop!() else {
                return Err(VmError::TypeMismatch("String.compareTo non-string arg"));
            };
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.compareTo on non-string"));
            };
            let mut a = s.encode_utf16();
            let mut b = other.encode_utf16();
            let mut res = 0i32;
            loop {
                match (a.next(), b.next()) {
                    (Some(x), Some(y)) if x != y => {
                        res = i32::from(x) - i32::from(y);
                        break;
                    }
                    (Some(_), Some(_)) => {}
                    (Some(_), None) => {
                        res = 1;
                        break;
                    }
                    (None, Some(_)) => {
                        res = -1;
                        break;
                    }
                    (None, None) => break,
                }
            }
            push!(WideValue::Int(res));
        }
        PureJdkOp::StringHashCode => {
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.hashCode on non-string"));
            };
            push!(WideValue::Int(java_string_hash(&s)));
        }
        PureJdkOp::StringToString => {
            let recv = pop!();
            let s = extract_char_sequence(&recv, arena)?;
            push_str_bounded!(s);
        }
        // --- Bounded hook-local Collections / List / Set / Map / Iterator ---
        PureJdkOp::CollectionAdd => {
            let elem = pop!();
            let h = pop_ref_handle!("Collection.add on null/non-ref");
            let is_set_dup = matches!(
                arena.get(h),
                Some(ArenaPayload::Set { items, .. })
                    if items.iter().any(|x| wide_values_equal(x, &elem, arena))
            );
            match arena.get_mut(h) {
                Some(ArenaPayload::List { items, .. }) => {
                    if items.len() >= MAX_ARENA_ARRAY_LEN {
                        return Err(VmError::ArenaExhausted("arena list element cap"));
                    }
                    items.push(elem);
                    push!(WideValue::Int(1));
                }
                Some(ArenaPayload::Set { items, .. }) => {
                    if is_set_dup {
                        push!(WideValue::Int(0));
                    } else {
                        if items.len() >= MAX_ARENA_ARRAY_LEN {
                            return Err(VmError::ArenaExhausted("arena set element cap"));
                        }
                        items.push(elem);
                        push!(WideValue::Int(1));
                    }
                }
                _ => return Err(VmError::TypeMismatch("Collection.add on non-collection")),
            }
        }
        PureJdkOp::ListAddAt => {
            let elem = pop!();
            let idx = pop_int!();
            let h = pop_ref_handle!("List.add(int,Object) on null/non-ref");
            match arena.get_mut(h) {
                Some(ArenaPayload::List { items, .. }) => {
                    if idx < 0 || (idx as usize) > items.len() {
                        return Err(VmError::TypeMismatch("List.add index out of bounds"));
                    }
                    if items.len() >= MAX_ARENA_ARRAY_LEN {
                        return Err(VmError::ArenaExhausted("arena list element cap"));
                    }
                    items.insert(idx as usize, elem);
                }
                _ => return Err(VmError::TypeMismatch("List.add(int,Object) on non-list")),
            }
        }
        PureJdkOp::CollectionAddAll => {
            let src = pop!();
            let h = pop_ref_handle!("Collection.addAll on null/non-ref");
            let to_add = extract_collection_items(&src, arena)?;
            if to_add.is_empty() {
                push!(WideValue::Int(0));
            } else if matches!(arena.get(h), Some(ArenaPayload::List { .. })) {
                if let Some(ArenaPayload::List { items, .. }) = arena.get_mut(h) {
                    if items.len().saturating_add(to_add.len()) > MAX_ARENA_ARRAY_LEN {
                        return Err(VmError::ArenaExhausted("arena list element cap"));
                    }
                    items.extend(to_add);
                }
                push!(WideValue::Int(1));
            } else if matches!(arena.get(h), Some(ArenaPayload::Set { .. })) {
                let mut cur = match arena.get(h) {
                    Some(ArenaPayload::Set { items, .. }) => items.clone(),
                    _ => Vec::new(),
                };
                let mut changed = false;
                for elem in to_add {
                    if !cur.iter().any(|x| wide_values_equal(x, &elem, arena)) {
                        if cur.len() >= MAX_ARENA_ARRAY_LEN {
                            return Err(VmError::ArenaExhausted("arena set element cap"));
                        }
                        cur.push(elem);
                        changed = true;
                    }
                }
                if let Some(ArenaPayload::Set { items, .. }) = arena.get_mut(h) {
                    *items = cur;
                }
                push!(WideValue::Int(i32::from(changed)));
            } else {
                return Err(VmError::TypeMismatch("Collection.addAll on non-collection"));
            }
        }
        PureJdkOp::ListGet => {
            let idx = pop_int!();
            let h = pop_ref_handle!("List.get on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::List { items, .. }) => {
                    if idx < 0 || (idx as usize) >= items.len() {
                        return Err(VmError::TypeMismatch("List.get index out of bounds"));
                    }
                    push!(items[idx as usize].clone());
                }
                _ => return Err(VmError::TypeMismatch("List.get on non-list")),
            }
        }
        PureJdkOp::ListSet => {
            let elem = pop!();
            let idx = pop_int!();
            let h = pop_ref_handle!("List.set on null/non-ref");
            match arena.get_mut(h) {
                Some(ArenaPayload::List { items, .. }) => {
                    if idx < 0 || (idx as usize) >= items.len() {
                        return Err(VmError::TypeMismatch("List.set index out of bounds"));
                    }
                    let old = std::mem::replace(&mut items[idx as usize], elem);
                    push!(old);
                }
                _ => return Err(VmError::TypeMismatch("List.set on non-list")),
            }
        }
        PureJdkOp::ListRemoveIndex => {
            let idx = pop_int!();
            let h = pop_ref_handle!("List.remove(int) on null/non-ref");
            match arena.get_mut(h) {
                Some(ArenaPayload::List { items, .. }) => {
                    if idx < 0 || (idx as usize) >= items.len() {
                        return Err(VmError::TypeMismatch("List.remove index out of bounds"));
                    }
                    let old = items.remove(idx as usize);
                    push!(old);
                }
                _ => return Err(VmError::TypeMismatch("List.remove(int) on non-list")),
            }
        }
        PureJdkOp::CollectionRemoveObj => {
            let target = pop!();
            let h = pop_ref_handle!("Collection.remove(Object) on null/non-ref");
            let found_idx = match arena.get(h) {
                Some(ArenaPayload::List { items, .. } | ArenaPayload::Set { items, .. }) => {
                    items.iter().position(|x| wide_values_equal(x, &target, arena))
                }
                _ => {
                    return Err(VmError::TypeMismatch(
                        "Collection.remove(Object) on non-collection",
                    ))
                }
            };
            if let Some(i) = found_idx {
                if let Some(ArenaPayload::List { items, .. } | ArenaPayload::Set { items, .. }) =
                    arena.get_mut(h)
                {
                    items.remove(i);
                }
                push!(WideValue::Int(1));
            } else {
                push!(WideValue::Int(0));
            }
        }
        PureJdkOp::CollectionSize => {
            let h = pop_ref_handle!("Collection/Map.size on null/non-ref");
            let len = match arena.get(h) {
                Some(ArenaPayload::List { items, .. } | ArenaPayload::Set { items, .. }) => {
                    items.len()
                }
                Some(ArenaPayload::Map { entries, .. }) => entries.len(),
                _ => return Err(VmError::TypeMismatch("size() on non-collection/map")),
            };
            push!(WideValue::Int(len as i32));
        }
        PureJdkOp::CollectionIsEmpty => {
            let h = pop_ref_handle!("Collection/Map.isEmpty on null/non-ref");
            let empty = match arena.get(h) {
                Some(ArenaPayload::List { items, .. } | ArenaPayload::Set { items, .. }) => {
                    items.is_empty()
                }
                Some(ArenaPayload::Map { entries, .. }) => entries.is_empty(),
                _ => return Err(VmError::TypeMismatch("isEmpty() on non-collection/map")),
            };
            push!(WideValue::Int(i32::from(empty)));
        }
        PureJdkOp::CollectionContains => {
            let target = pop!();
            let h = pop_ref_handle!("Collection.contains on null/non-ref");
            let found = match arena.get(h) {
                Some(ArenaPayload::List { items, .. } | ArenaPayload::Set { items, .. }) => {
                    items.iter().any(|x| wide_values_equal(x, &target, arena))
                }
                _ => return Err(VmError::TypeMismatch("Collection.contains on non-collection")),
            };
            push!(WideValue::Int(i32::from(found)));
        }
        PureJdkOp::ListIndexOf => {
            let target = pop!();
            let h = pop_ref_handle!("List.indexOf on null/non-ref");
            let pos = match arena.get(h) {
                Some(ArenaPayload::List { items, .. }) => items
                    .iter()
                    .position(|x| wide_values_equal(x, &target, arena))
                    .map_or(-1, |i| i as i32),
                _ => return Err(VmError::TypeMismatch("List.indexOf on non-list")),
            };
            push!(WideValue::Int(pos));
        }
        PureJdkOp::ListLastIndexOf => {
            let target = pop!();
            let h = pop_ref_handle!("List.lastIndexOf on null/non-ref");
            let pos = match arena.get(h) {
                Some(ArenaPayload::List { items, .. }) => items
                    .iter()
                    .rposition(|x| wide_values_equal(x, &target, arena))
                    .map_or(-1, |i| i as i32),
                _ => return Err(VmError::TypeMismatch("List.lastIndexOf on non-list")),
            };
            push!(WideValue::Int(pos));
        }
        PureJdkOp::CollectionClear => {
            let h = pop_ref_handle!("Collection/Map.clear on null/non-ref");
            match arena.get_mut(h) {
                Some(ArenaPayload::List { items, .. } | ArenaPayload::Set { items, .. }) => {
                    items.clear();
                }
                Some(ArenaPayload::Map { entries, .. }) => entries.clear(),
                _ => return Err(VmError::TypeMismatch("clear() on non-collection/map")),
            }
        }
        PureJdkOp::IterableIterator => {
            let h = pop_ref_handle!("Iterable.iterator on null/non-ref");
            let items = match arena.get(h) {
                Some(ArenaPayload::List { items, .. } | ArenaPayload::Set { items, .. }) => {
                    items.clone()
                }
                _ => return Err(VmError::TypeMismatch("Iterable.iterator on non-iterable")),
            };
            let iter_h = arena.alloc_iterator(items, Some(h))?;
            push!(WideValue::Ref(iter_h));
        }
        PureJdkOp::CollectionToArray => {
            let h = pop_ref_handle!("Collection.toArray on null/non-ref");
            let items = match arena.get(h) {
                Some(ArenaPayload::List { items, .. } | ArenaPayload::Set { items, .. }) => {
                    items.clone()
                }
                _ => return Err(VmError::TypeMismatch("Collection.toArray on non-collection")),
            };
            let arr_h = arena.alloc(ArenaPayload::Array {
                kind: ArrayKind::Ref,
                element_class: Some("java/lang/Object".to_string()),
                elements: items,
            })?;
            push!(WideValue::Ref(arr_h));
        }
        PureJdkOp::CollectionToArrayTyped => {
            let dest_h = pop_ref_handle!("Collection.toArray(T[]) dest array null");
            let h = pop_ref_handle!("Collection.toArray(T[]) receiver null");
            let items = match arena.get(h) {
                Some(ArenaPayload::List { items, .. } | ArenaPayload::Set { items, .. }) => {
                    items.clone()
                }
                _ => return Err(VmError::TypeMismatch("Collection.toArray on non-collection")),
            };
            let (dest_len, elem_cls) = match arena.get(dest_h) {
                Some(ArenaPayload::Array {
                    kind: ArrayKind::Ref,
                    element_class,
                    elements,
                }) => (elements.len(), element_class.clone()),
                _ => return Err(VmError::TypeMismatch("Collection.toArray(T[]) non-ref array")),
            };
            if dest_len >= items.len() {
                if let Some(ArenaPayload::Array { elements, .. }) = arena.get_mut(dest_h) {
                    for (i, item) in items.iter().enumerate() {
                        elements[i] = item.clone();
                    }
                    if dest_len > items.len() {
                        elements[items.len()] = WideValue::Ref(0);
                    }
                }
                push!(WideValue::Ref(dest_h));
            } else {
                let arr_h = arena.alloc(ArenaPayload::Array {
                    kind: ArrayKind::Ref,
                    element_class: elem_cls,
                    elements: items,
                })?;
                push!(WideValue::Ref(arr_h));
            }
        }
        PureJdkOp::ListSubList => {
            let to = pop_int!();
            let from = pop_int!();
            let h = pop_ref_handle!("List.subList on null/non-ref");
            let slice = match arena.get(h) {
                Some(ArenaPayload::List { items, .. }) => {
                    if from < 0 || to < from || (to as usize) > items.len() {
                        return Err(VmError::TypeMismatch("List.subList index out of bounds"));
                    }
                    items[from as usize..to as usize].to_vec()
                }
                _ => return Err(VmError::TypeMismatch("List.subList on non-list")),
            };
            let list_h = arena.alloc_list("java/util/ArrayList", slice)?;
            push!(WideValue::Ref(list_h));
        }
        PureJdkOp::ListOf(n) => {
            let mut items = Vec::with_capacity(usize::from(n));
            for _ in 0..n {
                let v = pop!();
                if matches!(v, WideValue::Ref(0)) {
                    return Err(VmError::TypeMismatch("List.of rejects null elements"));
                }
                items.push(v);
            }
            items.reverse();
            let list_h = arena.alloc_list("java/util/ArrayList", items)?;
            push!(WideValue::Ref(list_h));
        }
        PureJdkOp::ListOfArray => {
            let arr_h = pop_ref_handle!("List.of(Object[]) null array");
            let items = match arena.get(arr_h) {
                Some(ArenaPayload::Array {
                    kind: ArrayKind::Ref,
                    elements,
                    ..
                }) => {
                    if elements.iter().any(|v| matches!(v, WideValue::Ref(0))) {
                        return Err(VmError::TypeMismatch("List.of rejects null elements"));
                    }
                    elements.clone()
                }
                _ => return Err(VmError::TypeMismatch("List.of(Object[]) expects ref array")),
            };
            let list_h = arena.alloc_list("java/util/ArrayList", items)?;
            push!(WideValue::Ref(list_h));
        }
        PureJdkOp::ListCopyOf => {
            let src = pop!();
            let items = extract_collection_items(&src, arena)?;
            if items.iter().any(|v| matches!(v, WideValue::Ref(0))) {
                return Err(VmError::TypeMismatch("List.copyOf rejects null elements"));
            }
            let list_h = arena.alloc_list("java/util/ArrayList", items)?;
            push!(WideValue::Ref(list_h));
        }
        PureJdkOp::IteratorHasNext => {
            let h = pop_ref_handle!("Iterator.hasNext on null/non-ref");
            let has_next = match arena.get(h) {
                Some(ArenaPayload::Iterator { items, index, .. }) => *index < items.len(),
                _ => return Err(VmError::TypeMismatch("Iterator.hasNext on non-iterator")),
            };
            push!(WideValue::Int(i32::from(has_next)));
        }
        PureJdkOp::IteratorNext => {
            let h = pop_ref_handle!("Iterator.next on null/non-ref");
            let next_val = match arena.get_mut(h) {
                Some(ArenaPayload::Iterator {
                    items,
                    index,
                    last_removed,
                    ..
                }) => {
                    if *index >= items.len() {
                        return Err(VmError::TypeMismatch("Iterator.next exhausted"));
                    }
                    let val = items[*index].clone();
                    *index += 1;
                    *last_removed = false;
                    val
                }
                _ => return Err(VmError::TypeMismatch("Iterator.next on non-iterator")),
            };
            push!(next_val);
        }
        PureJdkOp::IteratorRemove => {
            let h = pop_ref_handle!("Iterator.remove on null/non-ref");
            let removed_info = match arena.get_mut(h) {
                Some(ArenaPayload::Iterator {
                    items,
                    index,
                    source,
                    last_removed,
                }) => {
                    if *last_removed || *index == 0 {
                        return Err(VmError::TypeMismatch("Iterator.remove illegal state"));
                    }
                    *last_removed = true;
                    (*source, items[*index - 1].clone())
                }
                _ => return Err(VmError::TypeMismatch("Iterator.remove on non-iterator")),
            };
            if let (Some(src_h), elem) = removed_info {
                let pos = match arena.get(src_h) {
                    Some(ArenaPayload::List { items, .. } | ArenaPayload::Set { items, .. }) => {
                        items.iter().position(|x| wide_values_equal(x, &elem, arena))
                    }
                    _ => None,
                };
                if let Some(i) = pos {
                    if let Some(ArenaPayload::List { items, .. } | ArenaPayload::Set { items, .. }) =
                        arena.get_mut(src_h)
                    {
                        items.remove(i);
                    }
                }
            }
        }
        PureJdkOp::MapPut => {
            let val = pop!();
            let key = pop!();
            let h = pop_ref_handle!("Map.put on null/non-ref");
            let existing = match arena.get(h) {
                Some(ArenaPayload::Map { entries, .. }) => entries
                    .iter()
                    .position(|(k, _)| wide_values_equal(k, &key, arena)),
                _ => return Err(VmError::TypeMismatch("Map.put on non-map")),
            };
            match arena.get_mut(h) {
                Some(ArenaPayload::Map { entries, .. }) => {
                    if let Some(i) = existing {
                        let old = std::mem::replace(&mut entries[i].1, val);
                        push!(old);
                    } else {
                        if entries.len() >= MAX_ARENA_ARRAY_LEN {
                            return Err(VmError::ArenaExhausted("arena map entry cap"));
                        }
                        entries.push((key, val));
                        push!(WideValue::Ref(0));
                    }
                }
                _ => return Err(VmError::TypeMismatch("Map.put on non-map")),
            }
        }
        PureJdkOp::MapPutIfAbsent => {
            let val = pop!();
            let key = pop!();
            let h = pop_ref_handle!("Map.putIfAbsent on null/non-ref");
            let existing = match arena.get(h) {
                Some(ArenaPayload::Map { entries, .. }) => entries
                    .iter()
                    .position(|(k, _)| wide_values_equal(k, &key, arena)),
                _ => return Err(VmError::TypeMismatch("Map.putIfAbsent on non-map")),
            };
            match arena.get_mut(h) {
                Some(ArenaPayload::Map { entries, .. }) => {
                    if let Some(i) = existing {
                        if matches!(entries[i].1, WideValue::Ref(0)) {
                            entries[i].1 = val;
                            push!(WideValue::Ref(0));
                        } else {
                            push!(entries[i].1.clone());
                        }
                    } else {
                        if entries.len() >= MAX_ARENA_ARRAY_LEN {
                            return Err(VmError::ArenaExhausted("arena map entry cap"));
                        }
                        entries.push((key, val));
                        push!(WideValue::Ref(0));
                    }
                }
                _ => return Err(VmError::TypeMismatch("Map.putIfAbsent on non-map")),
            }
        }
        PureJdkOp::MapPutAll => {
            let src = pop!();
            let h = pop_ref_handle!("Map.putAll on null/non-ref");
            let incoming = extract_map_entries(&src, arena)?;
            let mut cur = match arena.get(h) {
                Some(ArenaPayload::Map { entries, .. }) => entries.clone(),
                _ => return Err(VmError::TypeMismatch("Map.putAll on non-map")),
            };
            for (k, v) in incoming {
                if let Some(i) = cur.iter().position(|(ek, _)| wide_values_equal(ek, &k, arena)) {
                    cur[i].1 = v;
                } else {
                    if cur.len() >= MAX_ARENA_ARRAY_LEN {
                        return Err(VmError::ArenaExhausted("arena map entry cap"));
                    }
                    cur.push((k, v));
                }
            }
            if let Some(ArenaPayload::Map { entries, .. }) = arena.get_mut(h) {
                *entries = cur;
            }
        }
        PureJdkOp::MapGet => {
            let key = pop!();
            let h = pop_ref_handle!("Map.get on null/non-ref");
            let found = match arena.get(h) {
                Some(ArenaPayload::Map { entries, .. }) => entries
                    .iter()
                    .find(|(k, _)| wide_values_equal(k, &key, arena))
                    .map(|(_, v)| v.clone()),
                _ => return Err(VmError::TypeMismatch("Map.get on non-map")),
            };
            push!(found.unwrap_or(WideValue::Ref(0)));
        }
        PureJdkOp::MapGetOrDefault => {
            let default_v = pop!();
            let key = pop!();
            let h = pop_ref_handle!("Map.getOrDefault on null/non-ref");
            let found = match arena.get(h) {
                Some(ArenaPayload::Map { entries, .. }) => entries
                    .iter()
                    .find(|(k, _)| wide_values_equal(k, &key, arena))
                    .map(|(_, v)| v.clone()),
                _ => return Err(VmError::TypeMismatch("Map.getOrDefault on non-map")),
            };
            push!(found.unwrap_or(default_v));
        }
        PureJdkOp::MapRemove => {
            let key = pop!();
            let h = pop_ref_handle!("Map.remove on null/non-ref");
            let existing = match arena.get(h) {
                Some(ArenaPayload::Map { entries, .. }) => entries
                    .iter()
                    .position(|(k, _)| wide_values_equal(k, &key, arena)),
                _ => return Err(VmError::TypeMismatch("Map.remove on non-map")),
            };
            if let Some(i) = existing {
                if let Some(ArenaPayload::Map { entries, .. }) = arena.get_mut(h) {
                    let (_, old) = entries.remove(i);
                    push!(old);
                }
            } else {
                push!(WideValue::Ref(0));
            }
        }
        PureJdkOp::MapContainsKey => {
            let key = pop!();
            let h = pop_ref_handle!("Map.containsKey on null/non-ref");
            let found = match arena.get(h) {
                Some(ArenaPayload::Map { entries, .. }) => {
                    entries.iter().any(|(k, _)| wide_values_equal(k, &key, arena))
                }
                _ => return Err(VmError::TypeMismatch("Map.containsKey on non-map")),
            };
            push!(WideValue::Int(i32::from(found)));
        }
        PureJdkOp::MapContainsValue => {
            let val = pop!();
            let h = pop_ref_handle!("Map.containsValue on null/non-ref");
            let found = match arena.get(h) {
                Some(ArenaPayload::Map { entries, .. }) => {
                    entries.iter().any(|(_, v)| wide_values_equal(v, &val, arena))
                }
                _ => return Err(VmError::TypeMismatch("Map.containsValue on non-map")),
            };
            push!(WideValue::Int(i32::from(found)));
        }
        PureJdkOp::MapKeySet => {
            let h = pop_ref_handle!("Map.keySet on null/non-ref");
            let keys: Vec<WideValue> = match arena.get(h) {
                Some(ArenaPayload::Map { entries, .. }) => {
                    entries.iter().map(|(k, _)| k.clone()).collect()
                }
                _ => return Err(VmError::TypeMismatch("Map.keySet on non-map")),
            };
            let set_h = arena.alloc_set("java/util/LinkedHashSet", keys)?;
            push!(WideValue::Ref(set_h));
        }
        PureJdkOp::MapValues => {
            let h = pop_ref_handle!("Map.values on null/non-ref");
            let vals: Vec<WideValue> = match arena.get(h) {
                Some(ArenaPayload::Map { entries, .. }) => {
                    entries.iter().map(|(_, v)| v.clone()).collect()
                }
                _ => return Err(VmError::TypeMismatch("Map.values on non-map")),
            };
            let list_h = arena.alloc_list("java/util/ArrayList", vals)?;
            push!(WideValue::Ref(list_h));
        }
        PureJdkOp::MapEntrySet => {
            let h = pop_ref_handle!("Map.entrySet on null/non-ref");
            let pairs = match arena.get(h) {
                Some(ArenaPayload::Map { entries, .. }) => entries.clone(),
                _ => return Err(VmError::TypeMismatch("Map.entrySet on non-map")),
            };
            let mut entry_handles = Vec::with_capacity(pairs.len());
            for (k, v) in pairs {
                let eh = arena.alloc_map_entry(k, v)?;
                entry_handles.push(WideValue::Ref(eh));
            }
            let set_h = arena.alloc_set("java/util/LinkedHashSet", entry_handles)?;
            push!(WideValue::Ref(set_h));
        }
        PureJdkOp::MapOfPairs(p) => {
            let mut raw = Vec::with_capacity(usize::from(p));
            for _ in 0..p {
                let v = pop!();
                let k = pop!();
                if matches!(k, WideValue::Ref(0)) || matches!(v, WideValue::Ref(0)) {
                    return Err(VmError::TypeMismatch("Map.of rejects null key/value"));
                }
                raw.push((k, v));
            }
            raw.reverse();
            let mut entries: Vec<(WideValue, WideValue)> = Vec::with_capacity(raw.len());
            for (k, v) in raw {
                if entries.iter().any(|(ek, _)| wide_values_equal(ek, &k, arena)) {
                    return Err(VmError::TypeMismatch("Map.of rejects duplicate keys"));
                }
                entries.push((k, v));
            }
            let map_h = arena.alloc_map("java/util/LinkedHashMap", entries)?;
            push!(WideValue::Ref(map_h));
        }
        PureJdkOp::MapCopyOf => {
            let src = pop!();
            let entries = extract_map_entries(&src, arena)?;
            if entries
                .iter()
                .any(|(k, v)| matches!(k, WideValue::Ref(0)) || matches!(v, WideValue::Ref(0)))
            {
                return Err(VmError::TypeMismatch("Map.copyOf rejects null key/value"));
            }
            let map_h = arena.alloc_map("java/util/LinkedHashMap", entries)?;
            push!(WideValue::Ref(map_h));
        }
        PureJdkOp::MapEntryGetKey => {
            let h = pop_ref_handle!("Map$Entry.getKey on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::MapEntry { key, .. }) => push!(key.clone()),
                _ => return Err(VmError::TypeMismatch("Map$Entry.getKey on non-entry")),
            }
        }
        PureJdkOp::MapEntryGetValue => {
            let h = pop_ref_handle!("Map$Entry.getValue on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::MapEntry { value, .. }) => push!(value.clone()),
                _ => return Err(VmError::TypeMismatch("Map$Entry.getValue on non-entry")),
            }
        }
        PureJdkOp::SetOf(n) => {
            let mut raw = Vec::with_capacity(usize::from(n));
            for _ in 0..n {
                let v = pop!();
                if matches!(v, WideValue::Ref(0)) {
                    return Err(VmError::TypeMismatch("Set.of rejects null elements"));
                }
                raw.push(v);
            }
            raw.reverse();
            let mut items: Vec<WideValue> = Vec::with_capacity(raw.len());
            for elem in raw {
                if items.iter().any(|x| wide_values_equal(x, &elem, arena)) {
                    return Err(VmError::TypeMismatch("Set.of rejects duplicate elements"));
                }
                items.push(elem);
            }
            let set_h = arena.alloc_set("java/util/LinkedHashSet", items)?;
            push!(WideValue::Ref(set_h));
        }
        PureJdkOp::SetOfArray => {
            let arr_h = pop_ref_handle!("Set.of(Object[]) null array");
            let elems = match arena.get(arr_h) {
                Some(ArenaPayload::Array {
                    kind: ArrayKind::Ref,
                    elements,
                    ..
                }) => elements.clone(),
                _ => return Err(VmError::TypeMismatch("Set.of(Object[]) expects ref array")),
            };
            let mut items: Vec<WideValue> = Vec::with_capacity(elems.len());
            for elem in elems {
                if matches!(elem, WideValue::Ref(0)) {
                    return Err(VmError::TypeMismatch("Set.of rejects null elements"));
                }
                if items.iter().any(|x| wide_values_equal(x, &elem, arena)) {
                    return Err(VmError::TypeMismatch("Set.of rejects duplicate elements"));
                }
                items.push(elem);
            }
            let set_h = arena.alloc_set("java/util/LinkedHashSet", items)?;
            push!(WideValue::Ref(set_h));
        }
        PureJdkOp::SetCopyOf => {
            let src = pop!();
            let elems = extract_collection_items(&src, arena)?;
            let mut items: Vec<WideValue> = Vec::with_capacity(elems.len());
            for elem in elems {
                if matches!(elem, WideValue::Ref(0)) {
                    return Err(VmError::TypeMismatch("Set.copyOf rejects null elements"));
                }
                if !items.iter().any(|x| wide_values_equal(x, &elem, arena)) {
                    items.push(elem);
                }
            }
            let set_h = arena.alloc_set("java/util/LinkedHashSet", items)?;
            push!(WideValue::Ref(set_h));
        }
        PureJdkOp::CollectionsEmptyList => {
            let h = arena.alloc_list("java/util/ArrayList", Vec::new())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectionsEmptySet => {
            let h = arena.alloc_set("java/util/HashSet", Vec::new())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectionsEmptyMap => {
            let h = arena.alloc_map("java/util/HashMap", Vec::new())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectionsSingletonList => {
            let elem = pop!();
            let h = arena.alloc_list("java/util/ArrayList", vec![elem])?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectionsSingleton => {
            let elem = pop!();
            let h = arena.alloc_set("java/util/HashSet", vec![elem])?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectionsSingletonMap => {
            let val = pop!();
            let key = pop!();
            let h = arena.alloc_map("java/util/HashMap", vec![(key, val)])?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectionsUnmodifiableCopy => {
            let h = pop_ref_handle!("Collections.unmodifiable* null");
            let cloned = match arena.get(h) {
                Some(ArenaPayload::List { items, .. }) => {
                    arena.alloc_list("java/util/ArrayList", items.clone())?
                }
                Some(ArenaPayload::Set { items, .. }) => {
                    arena.alloc_set("java/util/LinkedHashSet", items.clone())?
                }
                Some(ArenaPayload::Map { entries, .. }) => {
                    arena.alloc_map("java/util/LinkedHashMap", entries.clone())?
                }
                _ => {
                    return Err(VmError::TypeMismatch(
                        "Collections.unmodifiable* expects collection/map",
                    ))
                }
            };
            push!(WideValue::Ref(cloned));
        }
        PureJdkOp::CollectionsReverse => {
            let h = pop_ref_handle!("Collections.reverse null");
            match arena.get_mut(h) {
                Some(ArenaPayload::List { items, .. }) => items.reverse(),
                _ => return Err(VmError::TypeMismatch("Collections.reverse expects List")),
            }
        }
        PureJdkOp::ArraysAsList => {
            let arr_h = pop_ref_handle!("Arrays.asList null");
            let items = match arena.get(arr_h) {
                Some(ArenaPayload::Array {
                    kind: ArrayKind::Ref,
                    elements,
                    ..
                }) => elements.clone(),
                _ => return Err(VmError::TypeMismatch("Arrays.asList expects ref array")),
            };
            let list_h = arena.alloc_list("java/util/ArrayList", items)?;
            push!(WideValue::Ref(list_h));
        }
        PureJdkOp::ArraysCopyOfRef => {
            let new_len = pop_int!();
            if new_len < 0 {
                return Err(VmError::TypeMismatch("Arrays.copyOf negative length"));
            }
            let new_len = new_len as usize;
            if new_len > MAX_ARENA_ARRAY_LEN {
                return Err(VmError::ArenaExhausted("array element cap"));
            }
            let arr_h = pop_ref_handle!("Arrays.copyOf null");
            let (elem_cls, mut elems) = match arena.get(arr_h) {
                Some(ArenaPayload::Array {
                    kind: ArrayKind::Ref,
                    element_class,
                    elements,
                }) => (element_class.clone(), elements.clone()),
                _ => return Err(VmError::TypeMismatch("Arrays.copyOf expects ref array")),
            };
            elems.resize(new_len, WideValue::Ref(0));
            let out_h = arena.alloc(ArenaPayload::Array {
                kind: ArrayKind::Ref,
                element_class: elem_cls,
                elements: elems,
            })?;
            push!(WideValue::Ref(out_h));
        }
        PureJdkOp::ArraysCopyOfInt => {
            let new_len = pop_int!();
            if new_len < 0 {
                return Err(VmError::TypeMismatch("Arrays.copyOf negative length"));
            }
            let new_len = new_len as usize;
            if new_len > MAX_ARENA_ARRAY_LEN {
                return Err(VmError::ArenaExhausted("array element cap"));
            }
            let arr_h = pop_ref_handle!("Arrays.copyOf null");
            let mut elems = match arena.get(arr_h) {
                Some(ArenaPayload::Array {
                    kind: ArrayKind::Int,
                    elements,
                    ..
                }) => elements.clone(),
                _ => return Err(VmError::TypeMismatch("Arrays.copyOf expects int array")),
            };
            elems.resize(new_len, WideValue::Int(0));
            let out_h = arena.alloc(ArenaPayload::Array {
                kind: ArrayKind::Int,
                element_class: None,
                elements: elems,
            })?;
            push!(WideValue::Ref(out_h));
        }
        PureJdkOp::ArraysEqualsInt | PureJdkOp::ArraysEqualsObj => {
            let b = pop!();
            let a = pop!();
            let eq = match (&a, &b) {
                (WideValue::Ref(0), WideValue::Ref(0)) => true,
                (WideValue::Ref(ha), WideValue::Ref(hb)) if ha == hb => true,
                (WideValue::Ref(ha), WideValue::Ref(hb)) if *ha != 0 && *hb != 0 => {
                    match (arena.get(*ha), arena.get(*hb)) {
                        (
                            Some(ArenaPayload::Array { elements: ea, .. }),
                            Some(ArenaPayload::Array { elements: eb, .. }),
                        ) => {
                            ea.len() == eb.len()
                                && ea
                                    .iter()
                                    .zip(eb.iter())
                                    .all(|(x, y)| wide_values_equal(x, y, arena))
                        }
                        _ => false,
                    }
                }
                _ => false,
            };
            push!(WideValue::Int(i32::from(eq)));
        }
        PureJdkOp::ArraysFillInt => {
            let val = pop_int!();
            let arr_h = pop_ref_handle!("Arrays.fill null");
            match arena.get_mut(arr_h) {
                Some(ArenaPayload::Array {
                    kind: ArrayKind::Int,
                    elements,
                    ..
                }) => elements.fill(WideValue::Int(val)),
                _ => return Err(VmError::TypeMismatch("Arrays.fill expects int array")),
            }
        }
        PureJdkOp::ArraysFillObj => {
            let val = pop!();
            let arr_h = pop_ref_handle!("Arrays.fill null");
            match arena.get_mut(arr_h) {
                Some(ArenaPayload::Array {
                    kind: ArrayKind::Ref,
                    elements,
                    ..
                }) => elements.fill(val),
                _ => return Err(VmError::TypeMismatch("Arrays.fill expects ref array")),
            }
        }
        // --- Bounded hook-local StringBuilder ---
        PureJdkOp::StringBuilderAppend(kind) => {
            let arg = pop!();
            let h = pop_ref_handle!("StringBuilder.append on null/non-ref");
            let piece = format_concat_value(kind, &arg, arena, host)?;
            match arena.get_mut(h) {
                Some(ArenaPayload::StringBuilder { buf }) => {
                    if buf.len().saturating_add(piece.len()) > MAX_STRING_LEN {
                        return Err(VmError::StringTooLong {
                            len: buf.len().saturating_add(piece.len()),
                            max: MAX_STRING_LEN,
                        });
                    }
                    buf.push_str(&piece);
                }
                _ => return Err(VmError::TypeMismatch("StringBuilder.append on non-builder")),
            }
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StringBuilderToString => {
            let h = pop_ref_handle!("StringBuilder.toString on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::StringBuilder { buf }) => push!(WideValue::Str(buf.clone())),
                _ => return Err(VmError::TypeMismatch("StringBuilder.toString on non-builder")),
            }
        }
        PureJdkOp::StringBuilderLength => {
            let h = pop_ref_handle!("StringBuilder.length on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::StringBuilder { buf }) => {
                    push!(WideValue::Int(buf.encode_utf16().count() as i32));
                }
                _ => return Err(VmError::TypeMismatch("StringBuilder.length on non-builder")),
            }
        }
        PureJdkOp::StringBuilderIsEmpty => {
            let h = pop_ref_handle!("StringBuilder.isEmpty on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::StringBuilder { buf }) => {
                    push!(WideValue::Int(i32::from(buf.is_empty())));
                }
                _ => return Err(VmError::TypeMismatch("StringBuilder.isEmpty on non-builder")),
            }
        }
        PureJdkOp::StringBuilderSetLength => {
            let new_len = pop_int!();
            let h = pop_ref_handle!("StringBuilder.setLength on null/non-ref");
            if new_len < 0 || (new_len as usize) > MAX_STRING_LEN {
                return Err(VmError::StringTooLong {
                    len: new_len.max(0) as usize,
                    max: MAX_STRING_LEN,
                });
            }
            match arena.get_mut(h) {
                Some(ArenaPayload::StringBuilder { buf }) => {
                    let mut units: Vec<u16> = buf.encode_utf16().collect();
                    units.resize(new_len as usize, 0);
                    *buf = String::from_utf16_lossy(&units);
                }
                _ => return Err(VmError::TypeMismatch("StringBuilder.setLength on non-builder")),
            }
        }
        // --- Bounded hook-local Optional ---
        PureJdkOp::OptionalEmpty => {
            let h = arena.alloc_optional(None)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::OptionalOf => {
            let val = pop!();
            if matches!(val, WideValue::Ref(0)) || !val.is_ref_kind() {
                return Err(VmError::TypeMismatch("Optional.of rejects null"));
            }
            let h = arena.alloc_optional(Some(val))?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::OptionalOfNullable => {
            let val = pop!();
            let inner = if matches!(val, WideValue::Ref(0)) {
                None
            } else {
                Some(val)
            };
            let h = arena.alloc_optional(inner)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::OptionalIsPresent => {
            let h = pop_ref_handle!("Optional.isPresent on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::Optional { value }) => {
                    push!(WideValue::Int(i32::from(value.is_some())));
                }
                _ => return Err(VmError::TypeMismatch("Optional.isPresent on non-optional")),
            }
        }
        PureJdkOp::OptionalIsEmpty => {
            let h = pop_ref_handle!("Optional.isEmpty on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::Optional { value }) => {
                    push!(WideValue::Int(i32::from(value.is_none())));
                }
                _ => return Err(VmError::TypeMismatch("Optional.isEmpty on non-optional")),
            }
        }
        PureJdkOp::OptionalGet => {
            let h = pop_ref_handle!("Optional.get on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::Optional { value: Some(v) }) => push!(v.clone()),
                Some(ArenaPayload::Optional { value: None }) => {
                    return Err(VmError::TypeMismatch("Optional.get on empty Optional"))
                }
                _ => return Err(VmError::TypeMismatch("Optional.get on non-optional")),
            }
        }
        PureJdkOp::OptionalOrElse => {
            let fallback = pop!();
            let h = pop_ref_handle!("Optional.orElse on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::Optional { value: Some(v) }) => push!(v.clone()),
                Some(ArenaPayload::Optional { value: None }) => push!(fallback),
                _ => return Err(VmError::TypeMismatch("Optional.orElse on non-optional")),
            }
        }
        // --- Bounded hook-local Enum ---
        PureJdkOp::EnumName => {
            let h = pop_ref_handle!("Enum.name on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::EnumInstance { name, .. }) => push!(WideValue::Str(name.clone())),
                _ => return Err(VmError::TypeMismatch("Enum.name on non-enum")),
            }
        }
        PureJdkOp::EnumOrdinal => {
            let h = pop_ref_handle!("Enum.ordinal on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::EnumInstance { ordinal, .. }) => push!(WideValue::Int(*ordinal)),
                _ => return Err(VmError::TypeMismatch("Enum.ordinal on non-enum")),
            }
        }
        PureJdkOp::EnumCompareTo => {
            let other_h = pop_ref_handle!("Enum.compareTo null arg");
            let self_h = pop_ref_handle!("Enum.compareTo null receiver");
            match (arena.get(self_h), arena.get(other_h)) {
                (
                    Some(ArenaPayload::EnumInstance {
                        class: c1,
                        ordinal: o1,
                        ..
                    }),
                    Some(ArenaPayload::EnumInstance {
                        class: c2,
                        ordinal: o2,
                        ..
                    }),
                ) if c1 == c2 => push!(WideValue::Int(o1.wrapping_sub(*o2))),
                _ => return Err(VmError::TypeMismatch("Enum.compareTo incompatible enums")),
            }
        }
        // --- Bounded hook-local Throwable accessors ---
        PureJdkOp::ThrowableGetMessage => {
            let recv = pop!();
            if matches!(recv, WideValue::Ref(0)) {
                return Err(VmError::TypeMismatch("Throwable.getMessage on null"));
            }
            match extract_throwable_message(&recv, arena) {
                Some(msg) => push!(WideValue::Str(msg)),
                None => push!(WideValue::Ref(0)),
            }
        }
        PureJdkOp::ThrowableGetCause => {
            let h = pop_ref_handle!("Throwable.getCause on null");
            let cause = match arena.get(h) {
                Some(ArenaPayload::Object { args, .. }) => args
                    .iter()
                    .find(|v| matches!(v, WideValue::Ref(r) if *r != 0))
                    .cloned()
                    .unwrap_or(WideValue::Ref(0)),
                _ => WideValue::Ref(0),
            };
            push!(cause);
        }
        // --- Non-reflective ClassToken / Enum.valueOf / EnumSet / String.format ---
        PureJdkOp::ObjectGetClass => {
            let recv = pop!();
            if matches!(recv, WideValue::Ref(0)) || !recv.is_ref_kind() {
                return Err(VmError::TypeMismatch("Object.getClass on null"));
            }
            let cls = resolve_runtime_class(&recv, arena, host)
                .map(Cow::into_owned)
                .ok_or(VmError::TypeMismatch("Object.getClass unknown runtime type"))?;
            let h = arena.intern_class_token(&cls)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::ClassGetName => {
            let h = pop_ref_handle!("Class.getName on null");
            let name = match arena.get(h) {
                Some(ArenaPayload::ClassToken { class }) => class.replace('/', "."),
                _ => return Err(VmError::TypeMismatch("Class.getName requires ClassToken")),
            };
            push_str_bounded!(name);
        }
        PureJdkOp::ClassGetSimpleName => {
            let h = pop_ref_handle!("Class.getSimpleName on null");
            let simple = match arena.get(h) {
                Some(ArenaPayload::ClassToken { class }) => class
                    .rsplit(['/', '$'])
                    .next()
                    .unwrap_or(class.as_str())
                    .to_string(),
                _ => return Err(VmError::TypeMismatch("Class.getSimpleName requires ClassToken")),
            };
            push_str_bounded!(simple);
        }
        PureJdkOp::ClassIsInstance => {
            let obj = pop!();
            let h = pop_ref_handle!("Class.isInstance on null");
            let target = match arena.get(h) {
                Some(ArenaPayload::ClassToken { class }) => class.clone(),
                _ => return Err(VmError::TypeMismatch("Class.isInstance requires ClassToken")),
            };
            let matches = if matches!(obj, WideValue::Ref(0)) {
                false
            } else if let Some(actual) = resolve_runtime_class(&obj, arena, host) {
                shim_surface().is_assignable(actual.as_ref(), &target)
            } else {
                false
            };
            push!(WideValue::Int(i32::from(matches)));
        }
        PureJdkOp::ClassCast => {
            let obj = pop!();
            let h = pop_ref_handle!("Class.cast on null");
            let target = match arena.get(h) {
                Some(ArenaPayload::ClassToken { class }) => class.clone(),
                _ => return Err(VmError::TypeMismatch("Class.cast requires ClassToken")),
            };
            if !matches!(obj, WideValue::Ref(0)) {
                let actual = resolve_runtime_class(&obj, arena, host)
                    .map(Cow::into_owned)
                    .ok_or(VmError::TypeMismatch("Class.cast unknown object type"))?;
                if !shim_surface().is_assignable(&actual, &target) {
                    return Err(VmError::ClassCastFailed {
                        actual,
                        expected: target,
                    });
                }
            }
            push!(obj);
        }
        PureJdkOp::ClassIsAssignableFrom => {
            let other_h = pop_ref_handle!("Class.isAssignableFrom arg null");
            let self_h = pop_ref_handle!("Class.isAssignableFrom recv null");
            let (self_cls, other_cls) = match (arena.get(self_h), arena.get(other_h)) {
                (
                    Some(ArenaPayload::ClassToken { class: s }),
                    Some(ArenaPayload::ClassToken { class: o }),
                ) => (s.clone(), o.clone()),
                _ => {
                    return Err(VmError::TypeMismatch(
                        "Class.isAssignableFrom requires ClassToken operands",
                    ))
                }
            };
            push!(WideValue::Int(i32::from(
                shim_surface().is_assignable(&other_cls, &self_cls)
            )));
        }
        PureJdkOp::ClassIsEnum => {
            let h = pop_ref_handle!("Class.isEnum on null");
            let is_enum = match arena.get(h) {
                Some(ArenaPayload::ClassToken { class }) => {
                    shim_surface().is_assignable(class, "java/lang/Enum")
                        && class != "java/lang/Enum"
                }
                _ => return Err(VmError::TypeMismatch("Class.isEnum requires ClassToken")),
            };
            push!(WideValue::Int(i32::from(is_enum)));
        }
        PureJdkOp::ClassIsPrimitive => {
            let h = pop_ref_handle!("Class.isPrimitive on null");
            let is_prim = match arena.get(h) {
                Some(ArenaPayload::ClassToken { class }) => matches!(
                    class.as_str(),
                    "Z" | "B" | "C" | "S" | "I" | "J" | "F" | "D" | "V"
                        | "boolean" | "byte" | "char" | "short" | "int" | "long" | "float" | "double" | "void"
                ),
                _ => return Err(VmError::TypeMismatch("Class.isPrimitive requires ClassToken")),
            };
            push!(WideValue::Int(i32::from(is_prim)));
        }
        PureJdkOp::ClassGetEnumConstants => {
            let h = pop_ref_handle!("Class.getEnumConstants on null");
            let cls = match arena.get(h) {
                Some(ArenaPayload::ClassToken { class }) => class.clone(),
                _ => {
                    return Err(VmError::TypeMismatch(
                        "Class.getEnumConstants requires ClassToken",
                    ))
                }
            };
            let is_enum = shim_surface().is_assignable(&cls, "java/lang/Enum")
                && cls != "java/lang/Enum";
            if !is_enum {
                push!(WideValue::Ref(0));
            } else {
                let names: Vec<String> = shim_surface()
                    .class(&cls)
                    .map(|row| {
                        let expected_desc = format!(":L{cls};");
                        row.fields
                            .iter()
                            .filter_map(|f| f.strip_suffix(&expected_desc))
                            .filter(|n| !n.starts_with('$'))
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let mut handles = Vec::with_capacity(names.len().min(MAX_ARENA_ARRAY_LEN));
                for (ord, name) in names.into_iter().take(MAX_ARENA_ARRAY_LEN).enumerate() {
                    let eh = arena.alloc(ArenaPayload::EnumInstance {
                        class: cls.clone(),
                        name,
                        ordinal: ord as i32,
                    })?;
                    handles.push(WideValue::Ref(eh));
                }
                let arr_h = arena.alloc(ArenaPayload::Array {
                    kind: ArrayKind::Ref,
                    element_class: Some(cls),
                    elements: handles,
                })?;
                push!(WideValue::Ref(arr_h));
            }
        }
        PureJdkOp::EnumValueOf => {
            let WideValue::Str(name) = pop!() else {
                return Err(VmError::TypeMismatch("Enum.valueOf name must be non-null String"));
            };
            let cls_h = pop_ref_handle!("Enum.valueOf class is null");
            let cls = match arena.get(cls_h) {
                Some(ArenaPayload::ClassToken { class }) => class.clone(),
                _ => return Err(VmError::TypeMismatch("Enum.valueOf requires ClassToken")),
            };
            if name.is_empty() || is_forbidden_class(&cls) {
                return Err(VmError::TypeMismatch("Enum.valueOf invalid enum class or name"));
            }
            let ordinal = if let Some(row) = shim_surface().class(&cls) {
                let expected_desc = format!(":L{cls};");
                let constants: Vec<&str> = row
                    .fields
                    .iter()
                    .filter_map(|f| f.strip_suffix(&expected_desc))
                    .filter(|n| !n.starts_with('$'))
                    .collect();
                if !constants.is_empty() {
                    match constants.iter().position(|c| *c == name) {
                        Some(pos) => pos as i32,
                        None => {
                            return Err(VmError::TypeMismatch(
                                "Enum.valueOf unknown enum constant",
                            ))
                        }
                    }
                } else {
                    0
                }
            } else {
                0
            };
            let eh = arena.alloc(ArenaPayload::EnumInstance {
                class: cls,
                name,
                ordinal,
            })?;
            push!(WideValue::Ref(eh));
        }
        PureJdkOp::EnumSetNoneOf => {
            let cls_h = pop_ref_handle!("EnumSet.noneOf class is null");
            if !matches!(arena.get(cls_h), Some(ArenaPayload::ClassToken { .. })) {
                return Err(VmError::TypeMismatch("EnumSet.noneOf requires ClassToken"));
            }
            let h = arena.alloc_set("java/util/EnumSet", Vec::new())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::EnumSetAllOf => {
            let cls_h = pop_ref_handle!("EnumSet.allOf class is null");
            let cls = match arena.get(cls_h) {
                Some(ArenaPayload::ClassToken { class }) => class.clone(),
                _ => return Err(VmError::TypeMismatch("EnumSet.allOf requires ClassToken")),
            };
            let mut items = Vec::new();
            if let Some(row) = shim_surface().class(&cls) {
                let expected_desc = format!(":L{cls};");
                for (ord, cname) in row
                    .fields
                    .iter()
                    .filter_map(|f| f.strip_suffix(&expected_desc))
                    .filter(|n| !n.starts_with('$'))
                    .take(MAX_ARENA_ARRAY_LEN)
                    .enumerate()
                {
                    let eh = arena.alloc(ArenaPayload::EnumInstance {
                        class: cls.clone(),
                        name: cname.to_string(),
                        ordinal: ord as i32,
                    })?;
                    items.push(WideValue::Ref(eh));
                }
            }
            let h = arena.alloc_set("java/util/EnumSet", items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::EnumSetOf(n) => {
            let mut raw = Vec::with_capacity(usize::from(n));
            for _ in 0..n {
                let item = pop!();
                if matches!(item, WideValue::Ref(0)) {
                    return Err(VmError::TypeMismatch("EnumSet.of rejects null element"));
                }
                raw.push(item);
            }
            raw.reverse();
            let mut items = Vec::new();
            for item in raw {
                if !items.iter().any(|x| wide_values_equal(x, &item, arena)) {
                    items.push(item);
                }
            }
            let h = arena.alloc_set("java/util/EnumSet", items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::EnumSetOfVarargs => {
            let rest_arr = pop!();
            let first = pop!();
            if matches!(first, WideValue::Ref(0)) {
                return Err(VmError::TypeMismatch("EnumSet.of rejects null first element"));
            }
            let mut items = vec![first];
            if let WideValue::Ref(arr_h) = rest_arr {
                if arr_h != 0 {
                    let elems = match arena.get(arr_h) {
                        Some(ArenaPayload::Array { elements, .. }) => elements.clone(),
                        _ => return Err(VmError::TypeMismatch("EnumSet.of varargs expects array")),
                    };
                    for item in elems {
                        if matches!(item, WideValue::Ref(0)) {
                            return Err(VmError::TypeMismatch("EnumSet.of rejects null vararg"));
                        }
                        if !items.iter().any(|x| wide_values_equal(x, &item, arena)) {
                            items.push(item);
                        }
                    }
                }
            }
            let h = arena.alloc_set("java/util/EnumSet", items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::EnumSetCopyOf => {
            let col = pop!();
            let raw = extract_collection_items(&col, arena)?;
            let mut items = Vec::new();
            for item in raw {
                if !items.iter().any(|x| wide_values_equal(x, &item, arena)) {
                    items.push(item);
                }
            }
            let h = arena.alloc_set("java/util/EnumSet", items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::EnumSetComplementOf => {
            let src = pop!();
            let present = extract_collection_items(&src, arena)?;
            let cls_opt = present.iter().find_map(|v| match v {
                WideValue::Ref(eh) => match arena.get(*eh) {
                    Some(ArenaPayload::EnumInstance { class, .. }) => Some(class.clone()),
                    _ => None,
                },
                _ => None,
            });
            let mut items = Vec::new();
            if let Some(cls) = cls_opt {
                if let Some(row) = shim_surface().class(&cls) {
                    let expected_desc = format!(":L{cls};");
                    for (ord, cname) in row
                        .fields
                        .iter()
                        .filter_map(|f| f.strip_suffix(&expected_desc))
                        .filter(|n| !n.starts_with('$'))
                        .take(MAX_ARENA_ARRAY_LEN)
                        .enumerate()
                    {
                        let already = present.iter().any(|v| match v {
                            WideValue::Ref(eh) => matches!(
                                arena.get(*eh),
                                Some(ArenaPayload::EnumInstance { name, .. }) if name == cname
                            ),
                            _ => false,
                        });
                        if !already {
                            let eh = arena.alloc(ArenaPayload::EnumInstance {
                                class: cls.clone(),
                                name: cname.to_string(),
                                ordinal: ord as i32,
                            })?;
                            items.push(WideValue::Ref(eh));
                        }
                    }
                }
            }
            let h = arena.alloc_set("java/util/EnumSet", items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StringFormat2 | PureJdkOp::StringFormatted => {
            let args_val = pop!();
            let WideValue::Str(fmt) = pop!() else {
                return Err(VmError::TypeMismatch("String.format expects String format"));
            };
            let args = match args_val {
                WideValue::Ref(0) => Vec::new(),
                WideValue::Ref(h) => match arena.get(h) {
                    Some(ArenaPayload::Array { elements, .. }) => elements.clone(),
                    _ => return Err(VmError::TypeMismatch("String.format expects Object[]")),
                },
                _ => return Err(VmError::TypeMismatch("String.format expects Object[]")),
            };
            let formatted = format_java_printf(&fmt, &args, arena)?;
            push_str_bounded!(formatted);
        }
        PureJdkOp::StringFormatLocale => {
            let args_val = pop!();
            let WideValue::Str(fmt) = pop!() else {
                return Err(VmError::TypeMismatch("String.format expects String format"));
            };
            let _locale = pop!();
            let args = match args_val {
                WideValue::Ref(0) => Vec::new(),
                WideValue::Ref(h) => match arena.get(h) {
                    Some(ArenaPayload::Array { elements, .. }) => elements.clone(),
                    _ => return Err(VmError::TypeMismatch("String.format expects Object[]")),
                },
                _ => return Err(VmError::TypeMismatch("String.format expects Object[]")),
            };
            let formatted = format_java_printf(&fmt, &args, arena)?;
            push_str_bounded!(formatted);
        }
        PureJdkOp::StringToLowerCaseLocale => {
            let _locale = pop!();
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.toLowerCase(Locale) expects String"));
            };
            push_str_bounded!(s.to_lowercase());
        }
        PureJdkOp::StringToUpperCaseLocale => {
            let _locale = pop!();
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.toUpperCase(Locale) expects String"));
            };
            push_str_bounded!(s.to_uppercase());
        }
        // --- Bounded hook-local Stream / IntStream / Collectors / Comparator / Lambda ops ---
        PureJdkOp::CollectionStream => {
            let col = pop!();
            let items = extract_collection_items(&col, arena)?;
            let h = arena.alloc_stream(items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamEmpty => {
            let h = arena.alloc_stream(Vec::new())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamOf1 => {
            let v = pop!();
            let h = arena.alloc_stream(vec![v])?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamOfNullable => {
            let v = pop!();
            let items = if matches!(v, WideValue::Ref(0)) {
                Vec::new()
            } else {
                vec![v]
            };
            let h = arena.alloc_stream(items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamOfArray | PureJdkOp::ArraysStreamObj => {
            let arr_h = pop_ref_handle!("Stream.of/Arrays.stream on null array");
            let items = match arena.get(arr_h) {
                Some(ArenaPayload::Array { elements, .. }) => elements.clone(),
                _ => return Err(VmError::TypeMismatch("Stream.of/Arrays.stream requires array")),
            };
            let h = arena.alloc_stream(items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamConcat => {
            let b_h = pop_ref_handle!("Stream.concat second stream null");
            let a_h = pop_ref_handle!("Stream.concat first stream null");
            let mut items = take_stream_items(a_h, arena)?;
            let b_items = take_stream_items(b_h, arena)?;
            if items.len() + b_items.len() > MAX_ARENA_ARRAY_LEN {
                return Err(VmError::ArenaExhausted("arena stream element cap"));
            }
            items.extend(b_items);
            let h = arena.alloc_stream(items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::IntStreamEmpty => {
            let h = arena.alloc_int_stream(Vec::new())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::ArraysStreamInt | PureJdkOp::IntStreamOfArray => {
            let arr_h = pop_ref_handle!("IntStream.of/Arrays.stream on null int[]");
            let elems = match arena.get(arr_h) {
                Some(ArenaPayload::Array {
                    kind: ArrayKind::Int,
                    elements,
                    ..
                }) => elements
                    .iter()
                    .map(|v| match v {
                        WideValue::Int(x) => Ok(*x),
                        _ => Err(VmError::TypeMismatch("int[] element not Int")),
                    })
                    .collect::<Result<Vec<i32>, _>>()?,
                _ => return Err(VmError::TypeMismatch("IntStream requires int[]")),
            };
            let h = arena.alloc_int_stream(elems)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::IntStreamRange | PureJdkOp::IntStreamRangeClosed => {
            let end = pop_int!();
            let start = pop_int!();
            let inclusive = matches!(op, PureJdkOp::IntStreamRangeClosed);
            let mut items = Vec::new();
            let mut cur = start;
            while (inclusive && cur <= end) || (!inclusive && cur < end) {
                if items.len() >= MAX_ARENA_ARRAY_LEN {
                    return Err(VmError::ArenaExhausted("arena int-stream element cap"));
                }
                items.push(cur);
                if cur == i32::MAX {
                    break;
                }
                cur += 1;
            }
            let h = arena.alloc_int_stream(items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamMap => {
            let func = pop!();
            let sh = pop_ref_handle!("Stream.map on null");
            let items = take_stream_items(sh, arena)?;
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let mapped = invoke_arena_lambda(
                    &func,
                    None,
                    &[item],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )?
                .ok_or(VmError::TypeMismatch("Stream.map lambda returned void"))?;
                out.push(mapped);
            }
            let h = arena.alloc_stream(out)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamFilter => {
            let pred = pop!();
            let sh = pop_ref_handle!("Stream.filter on null");
            let items = take_stream_items(sh, arena)?;
            let mut out = Vec::new();
            for item in items {
                let keep = match invoke_arena_lambda(
                    &pred,
                    None,
                    std::slice::from_ref(&item),
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )? {
                    Some(WideValue::Int(b)) => b != 0,
                    _ => return Err(VmError::TypeMismatch("Stream.filter predicate non-boolean")),
                };
                if keep {
                    out.push(item);
                }
            }
            let h = arena.alloc_stream(out)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamFlatMap => {
            let func = pop!();
            let sh = pop_ref_handle!("Stream.flatMap on null");
            let items = take_stream_items(sh, arena)?;
            let mut out = Vec::new();
            for item in items {
                let sub = invoke_arena_lambda(
                    &func,
                    None,
                    &[item],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )?
                .ok_or(VmError::TypeMismatch("Stream.flatMap lambda returned void"))?;
                if let WideValue::Ref(sub_h) = sub {
                    if sub_h != 0 {
                        let sub_items = take_stream_items(sub_h, arena)?;
                        if out.len() + sub_items.len() > MAX_ARENA_ARRAY_LEN {
                            return Err(VmError::ArenaExhausted("arena stream element cap"));
                        }
                        out.extend(sub_items);
                    }
                }
            }
            let h = arena.alloc_stream(out)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamPeek => {
            let consumer = pop!();
            let sh = pop_ref_handle!("Stream.peek on null");
            let items = take_stream_items(sh, arena)?;
            for item in &items {
                invoke_arena_lambda(
                    &consumer,
                    None,
                    std::slice::from_ref(item),
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )?;
            }
            let h = arena.alloc_stream(items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamDistinct => {
            let sh = pop_ref_handle!("Stream.distinct on null");
            let items = take_stream_items(sh, arena)?;
            let mut out = Vec::new();
            for item in items {
                if !out.iter().any(|x| wide_values_equal(x, &item, arena)) {
                    out.push(item);
                }
            }
            let h = arena.alloc_stream(out)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamLimit => {
            let max_n = pop_long!();
            let sh = pop_ref_handle!("Stream.limit on null");
            if max_n < 0 {
                return Err(VmError::TypeMismatch("Stream.limit negative size"));
            }
            let mut items = take_stream_items(sh, arena)?;
            items.truncate((max_n as usize).min(MAX_ARENA_ARRAY_LEN));
            let h = arena.alloc_stream(items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamSkip => {
            let skip_n = pop_long!();
            let sh = pop_ref_handle!("Stream.skip on null");
            if skip_n < 0 {
                return Err(VmError::TypeMismatch("Stream.skip negative size"));
            }
            let items = take_stream_items(sh, arena)?;
            let skip = (skip_n as usize).min(items.len());
            let h = arena.alloc_stream(items.into_iter().skip(skip).collect())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamSorted0 | PureJdkOp::StreamSorted1 => {
            let cmp = if matches!(op, PureJdkOp::StreamSorted1) {
                Some(pop!())
            } else {
                None
            };
            let sh = pop_ref_handle!("Stream.sorted on null");
            let mut items = take_stream_items(sh, arena)?;
            // Insertion sort preserves stability and cleanly propagates comparator VmErrors.
            for i in 1..items.len() {
                let mut j = i;
                while j > 0 {
                    let ord = compare_wide_values(
                        &items[j - 1],
                        &items[j],
                        cmp.as_ref(),
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )?;
                    if ord == std::cmp::Ordering::Greater {
                        items.swap(j - 1, j);
                        j -= 1;
                    } else {
                        break;
                    }
                }
            }
            let h = arena.alloc_stream(items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamMapToInt => {
            let func = pop!();
            let sh = pop_ref_handle!("Stream.mapToInt on null");
            let items = take_stream_items(sh, arena)?;
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match invoke_arena_lambda(
                    &func,
                    None,
                    &[item],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )? {
                    Some(WideValue::Int(v)) => out.push(v),
                    _ => return Err(VmError::TypeMismatch("Stream.mapToInt returned non-int")),
                }
            }
            let h = arena.alloc_int_stream(out)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamToList => {
            let sh = pop_ref_handle!("Stream.toList on null");
            let items = take_stream_items(sh, arena)?;
            let h = arena.alloc_list("java/util/List", items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamCollect => {
            let col_h = pop_ref_handle!("Stream.collect null collector");
            let sh = pop_ref_handle!("Stream.collect on null stream");
            let kind = match arena.get(col_h) {
                Some(ArenaPayload::Collector { kind }) => kind.clone(),
                _ => return Err(VmError::TypeMismatch("Stream.collect requires hook-local Collector")),
            };
            let items = take_stream_items(sh, arena)?;
            match kind {
                StreamCollectorKind::ToList => {
                    let h = arena.alloc_list("java/util/ArrayList", items)?;
                    push!(WideValue::Ref(h));
                }
                StreamCollectorKind::ToUnmodifiableList => {
                    let h = arena.alloc_list("java/util/List", items)?;
                    push!(WideValue::Ref(h));
                }
                StreamCollectorKind::ToSet | StreamCollectorKind::ToUnmodifiableSet => {
                    let mut uniq = Vec::new();
                    for item in items {
                        if !uniq.iter().any(|x| wide_values_equal(x, &item, arena)) {
                            uniq.push(item);
                        }
                    }
                    let cls = if matches!(kind, StreamCollectorKind::ToSet) {
                        "java/util/HashSet"
                    } else {
                        "java/util/Set"
                    };
                    let h = arena.alloc_set(cls, uniq)?;
                    push!(WideValue::Ref(h));
                }
                StreamCollectorKind::Joining {
                    delimiter,
                    prefix,
                    suffix,
                } => {
                    let mut out = prefix;
                    for (idx, item) in items.iter().enumerate() {
                        if idx > 0 {
                            out.push_str(&delimiter);
                        }
                        out.push_str(&extract_char_sequence(item, arena)?);
                        if out.len() > MAX_STRING_LEN {
                            return Err(VmError::StringTooLong {
                                len: out.len(),
                                max: MAX_STRING_LEN,
                            });
                        }
                    }
                    out.push_str(&suffix);
                    push_str_bounded!(out);
                }
                StreamCollectorKind::ToMap {
                    key_fn,
                    val_fn,
                    merge_fn,
                } => {
                    let mut entries: Vec<(WideValue, WideValue)> = Vec::new();
                    for item in items {
                        let k = invoke_arena_lambda(
                            &key_fn,
                            None,
                            std::slice::from_ref(&item),
                            caller,
                            host,
                            fuel,
                            executed,
                            arena,
                            depth,
                        )?
                        .ok_or(VmError::TypeMismatch("Collectors.toMap keyFn returned void"))?;
                        let v = invoke_arena_lambda(
                            &val_fn,
                            None,
                            &[item],
                            caller,
                            host,
                            fuel,
                            executed,
                            arena,
                            depth,
                        )?
                        .ok_or(VmError::TypeMismatch("Collectors.toMap valFn returned void"))?;
                        if let Some(pos) =
                            entries.iter().position(|(ek, _)| wide_values_equal(ek, &k, arena))
                        {
                            let Some(ref mfn) = merge_fn else {
                                return Err(VmError::TypeMismatch(
                                    "Collectors.toMap duplicate key without merge function",
                                ));
                            };
                            let old_v = entries[pos].1.clone();
                            let merged = invoke_arena_lambda(
                                mfn,
                                None,
                                &[old_v, v],
                                caller,
                                host,
                                fuel,
                                executed,
                                arena,
                                depth,
                            )?
                            .ok_or(VmError::TypeMismatch("Collectors.toMap mergeFn returned void"))?;
                            entries[pos].1 = merged;
                        } else {
                            if entries.len() >= MAX_ARENA_ARRAY_LEN {
                                return Err(VmError::ArenaExhausted("arena map entry cap"));
                            }
                            entries.push((k, v));
                        }
                    }
                    let h = arena.alloc_map("java/util/HashMap", entries)?;
                    push!(WideValue::Ref(h));
                }
                StreamCollectorKind::Counting => {
                    let h = arena.alloc_boxed("java/lang/Long", WideValue::Long(items.len() as i64))?;
                    push!(WideValue::Ref(h));
                }
            }
        }
        PureJdkOp::StreamForEach => {
            let consumer = pop!();
            let sh = pop_ref_handle!("Stream.forEach on null");
            let items = take_stream_items(sh, arena)?;
            for item in items {
                invoke_arena_lambda(
                    &consumer,
                    None,
                    &[item],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )?;
            }
        }
        PureJdkOp::StreamFindFirst => {
            let sh = pop_ref_handle!("Stream.findFirst on null");
            let items = take_stream_items(sh, arena)?;
            let first = items.into_iter().next().filter(|v| !matches!(v, WideValue::Ref(0)));
            let h = arena.alloc_optional(first)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamAnyMatch | PureJdkOp::StreamAllMatch | PureJdkOp::StreamNoneMatch => {
            let pred = pop!();
            let sh = pop_ref_handle!("Stream.*Match on null");
            let items = take_stream_items(sh, arena)?;
            let result = match op {
                PureJdkOp::StreamAnyMatch => {
                    let mut matched = false;
                    for item in items {
                        match invoke_arena_lambda(
                            &pred,
                            None,
                            &[item],
                            caller,
                            host,
                            fuel,
                            executed,
                            arena,
                            depth,
                        )? {
                            Some(WideValue::Int(b)) if b != 0 => {
                                matched = true;
                                break;
                            }
                            Some(WideValue::Int(_)) => {}
                            _ => return Err(VmError::TypeMismatch("Stream.anyMatch predicate non-boolean")),
                        }
                    }
                    matched
                }
                PureJdkOp::StreamAllMatch => {
                    let mut all = true;
                    for item in items {
                        match invoke_arena_lambda(
                            &pred,
                            None,
                            &[item],
                            caller,
                            host,
                            fuel,
                            executed,
                            arena,
                            depth,
                        )? {
                            Some(WideValue::Int(0)) => {
                                all = false;
                                break;
                            }
                            Some(WideValue::Int(_)) => {}
                            _ => return Err(VmError::TypeMismatch("Stream.allMatch predicate non-boolean")),
                        }
                    }
                    all
                }
                _ => {
                    let mut none = true;
                    for item in items {
                        match invoke_arena_lambda(
                            &pred,
                            None,
                            &[item],
                            caller,
                            host,
                            fuel,
                            executed,
                            arena,
                            depth,
                        )? {
                            Some(WideValue::Int(b)) if b != 0 => {
                                none = false;
                                break;
                            }
                            Some(WideValue::Int(_)) => {}
                            _ => return Err(VmError::TypeMismatch("Stream.noneMatch predicate non-boolean")),
                        }
                    }
                    none
                }
            };
            push!(WideValue::Int(i32::from(result)));
        }
        PureJdkOp::StreamCount => {
            let sh = pop_ref_handle!("Stream.count on null");
            let items = take_stream_items(sh, arena)?;
            push!(WideValue::Long(items.len() as i64));
        }
        PureJdkOp::StreamToArray0 => {
            let sh = pop_ref_handle!("Stream.toArray on null");
            let items = take_stream_items(sh, arena)?;
            let h = arena.alloc(ArenaPayload::Array {
                kind: ArrayKind::Ref,
                element_class: Some("java/lang/Object".to_string()),
                elements: items,
            })?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamToArrayTyped => {
            let gen_fn = pop!();
            let sh = pop_ref_handle!("Stream.toArray(IntFunction) on null");
            let items = take_stream_items(sh, arena)?;
            let len = items.len() as i32;
            let arr_val = invoke_arena_lambda(
                &gen_fn,
                None,
                &[WideValue::Int(len)],
                caller,
                host,
                fuel,
                executed,
                arena,
                depth,
            )?
            .ok_or(VmError::TypeMismatch("Stream.toArray generator returned void"))?;
            let WideValue::Ref(arr_h) = arr_val else {
                return Err(VmError::TypeMismatch("Stream.toArray generator returned non-array"));
            };
            match arena.get_mut(arr_h) {
                Some(ArenaPayload::Array {
                    kind: ArrayKind::Ref,
                    elements,
                    ..
                }) => {
                    *elements = items;
                }
                _ => return Err(VmError::TypeMismatch("Stream.toArray generator returned non-Object[]")),
            }
            push!(WideValue::Ref(arr_h));
        }
        PureJdkOp::StreamReduce1 => {
            let op_fn = pop!();
            let sh = pop_ref_handle!("Stream.reduce on null");
            let mut it = take_stream_items(sh, arena)?.into_iter();
            let acc = match it.next() {
                None => None,
                Some(mut cur) => {
                    for next in it {
                        cur = invoke_arena_lambda(
                            &op_fn,
                            None,
                            &[cur, next],
                            caller,
                            host,
                            fuel,
                            executed,
                            arena,
                            depth,
                        )?
                        .ok_or(VmError::TypeMismatch("Stream.reduce returned void"))?;
                    }
                    if matches!(cur, WideValue::Ref(0)) {
                        None
                    } else {
                        Some(cur)
                    }
                }
            };
            let h = arena.alloc_optional(acc)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamReduce2 => {
            let op_fn = pop!();
            let mut acc = pop!();
            let sh = pop_ref_handle!("Stream.reduce(id, op) on null");
            let items = take_stream_items(sh, arena)?;
            for item in items {
                acc = invoke_arena_lambda(
                    &op_fn,
                    None,
                    &[acc, item],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )?
                .ok_or(VmError::TypeMismatch("Stream.reduce returned void"))?;
            }
            push!(acc);
        }
        PureJdkOp::StreamMinMax(is_max) => {
            let cmp = pop!();
            let sh = pop_ref_handle!("Stream.min/max on null");
            let mut it = take_stream_items(sh, arena)?.into_iter();
            let best = match it.next() {
                None => None,
                Some(mut cur) => {
                    for item in it {
                        let ord = compare_wide_values(
                            &item,
                            &cur,
                            Some(&cmp),
                            caller,
                            host,
                            fuel,
                            executed,
                            arena,
                            depth,
                        )?;
                        let better = if is_max {
                            ord == std::cmp::Ordering::Greater
                        } else {
                            ord == std::cmp::Ordering::Less
                        };
                        if better {
                            cur = item;
                        }
                    }
                    Some(cur)
                }
            };
            let h = arena.alloc_optional(best)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::IntStreamMap => {
            let func = pop!();
            let sh = pop_ref_handle!("IntStream.map on null");
            let items = take_int_stream_items(sh, arena)?;
            let mut out = Vec::with_capacity(items.len());
            for x in items {
                match invoke_arena_lambda(
                    &func,
                    None,
                    &[WideValue::Int(x)],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )? {
                    Some(WideValue::Int(v)) => out.push(v),
                    _ => return Err(VmError::TypeMismatch("IntStream.map returned non-int")),
                }
            }
            let h = arena.alloc_int_stream(out)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::IntStreamFilter => {
            let pred = pop!();
            let sh = pop_ref_handle!("IntStream.filter on null");
            let items = take_int_stream_items(sh, arena)?;
            let mut out = Vec::new();
            for x in items {
                match invoke_arena_lambda(
                    &pred,
                    None,
                    &[WideValue::Int(x)],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )? {
                    Some(WideValue::Int(b)) if b != 0 => out.push(x),
                    Some(WideValue::Int(_)) => {}
                    _ => return Err(VmError::TypeMismatch("IntStream.filter returned non-boolean")),
                }
            }
            let h = arena.alloc_int_stream(out)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::IntStreamBoxed => {
            let sh = pop_ref_handle!("IntStream.boxed on null");
            let items = take_int_stream_items(sh, arena)?;
            let mut boxed = Vec::with_capacity(items.len());
            for x in items {
                let bh = arena.alloc_boxed("java/lang/Integer", WideValue::Int(x))?;
                boxed.push(WideValue::Ref(bh));
            }
            let h = arena.alloc_stream(boxed)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::IntStreamMapToObj => {
            let func = pop!();
            let sh = pop_ref_handle!("IntStream.mapToObj on null");
            let items = take_int_stream_items(sh, arena)?;
            let mut out = Vec::with_capacity(items.len());
            for x in items {
                let v = invoke_arena_lambda(
                    &func,
                    None,
                    &[WideValue::Int(x)],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )?
                .ok_or(VmError::TypeMismatch("IntStream.mapToObj returned void"))?;
                out.push(v);
            }
            let h = arena.alloc_stream(out)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::IntStreamSum => {
            let sh = pop_ref_handle!("IntStream.sum on null");
            let items = take_int_stream_items(sh, arena)?;
            let sum = items.into_iter().fold(0i32, i32::wrapping_add);
            push!(WideValue::Int(sum));
        }
        PureJdkOp::IntStreamCount => {
            let sh = pop_ref_handle!("IntStream.count on null");
            let items = take_int_stream_items(sh, arena)?;
            push!(WideValue::Long(items.len() as i64));
        }
        PureJdkOp::IntStreamToArray => {
            let sh = pop_ref_handle!("IntStream.toArray on null");
            let items = take_int_stream_items(sh, arena)?;
            let h = arena.alloc(ArenaPayload::Array {
                kind: ArrayKind::Int,
                element_class: None,
                elements: items.into_iter().map(WideValue::Int).collect(),
            })?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::IntStreamAnyMatch
        | PureJdkOp::IntStreamAllMatch
        | PureJdkOp::IntStreamNoneMatch => {
            let pred = pop!();
            let sh = pop_ref_handle!("IntStream.*Match on null");
            let items = take_int_stream_items(sh, arena)?;
            let mut res = !matches!(op, PureJdkOp::IntStreamAnyMatch);
            for x in items {
                let b = match invoke_arena_lambda(
                    &pred,
                    None,
                    &[WideValue::Int(x)],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )? {
                    Some(WideValue::Int(v)) => v != 0,
                    _ => return Err(VmError::TypeMismatch("IntStream.*Match non-boolean")),
                };
                match op {
                    PureJdkOp::IntStreamAnyMatch if b => {
                        res = true;
                        break;
                    }
                    PureJdkOp::IntStreamAllMatch if !b => {
                        res = false;
                        break;
                    }
                    PureJdkOp::IntStreamNoneMatch if b => {
                        res = false;
                        break;
                    }
                    _ => {}
                }
            }
            push!(WideValue::Int(i32::from(res)));
        }
        PureJdkOp::IntStreamForEach => {
            let consumer = pop!();
            let sh = pop_ref_handle!("IntStream.forEach on null");
            let items = take_int_stream_items(sh, arena)?;
            for x in items {
                invoke_arena_lambda(
                    &consumer,
                    None,
                    &[WideValue::Int(x)],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )?;
            }
        }
        PureJdkOp::CollectorsToList => {
            let h = arena.alloc_collector(StreamCollectorKind::ToList)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectorsToUnmodifiableList => {
            let h = arena.alloc_collector(StreamCollectorKind::ToUnmodifiableList)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectorsToSet => {
            let h = arena.alloc_collector(StreamCollectorKind::ToSet)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectorsToUnmodifiableSet => {
            let h = arena.alloc_collector(StreamCollectorKind::ToUnmodifiableSet)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectorsJoining0 => {
            let h = arena.alloc_collector(StreamCollectorKind::Joining {
                delimiter: String::new(),
                prefix: String::new(),
                suffix: String::new(),
            })?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectorsJoining1 => {
            let delim = extract_char_sequence(&pop!(), arena)?;
            let h = arena.alloc_collector(StreamCollectorKind::Joining {
                delimiter: delim,
                prefix: String::new(),
                suffix: String::new(),
            })?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectorsJoining3 => {
            let suffix = extract_char_sequence(&pop!(), arena)?;
            let prefix = extract_char_sequence(&pop!(), arena)?;
            let delimiter = extract_char_sequence(&pop!(), arena)?;
            let h = arena.alloc_collector(StreamCollectorKind::Joining {
                delimiter,
                prefix,
                suffix,
            })?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectorsToMap2 => {
            let val_fn = pop!();
            let key_fn = pop!();
            let h = arena.alloc_collector(StreamCollectorKind::ToMap {
                key_fn,
                val_fn,
                merge_fn: None,
            })?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectorsToMap3 => {
            let merge_fn = pop!();
            let val_fn = pop!();
            let key_fn = pop!();
            let h = arena.alloc_collector(StreamCollectorKind::ToMap {
                key_fn,
                val_fn,
                merge_fn: Some(merge_fn),
            })?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectorsCounting => {
            let h = arena.alloc_collector(StreamCollectorKind::Counting)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::ComparatorNaturalOrder => {
            let h = arena.alloc_comparator(ArenaComparatorKind::Natural)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::ComparatorReverseOrder => {
            let h = arena.alloc_comparator(ArenaComparatorKind::Reverse)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::ComparatorComparing => {
            let key_fn = pop!();
            let h = arena.alloc_comparator(ArenaComparatorKind::KeyExtractor {
                key_fn,
                reversed: false,
            })?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::ComparatorComparingInt => {
            let key_fn = pop!();
            let h = arena.alloc_comparator(ArenaComparatorKind::IntKeyExtractor {
                key_fn,
                reversed: false,
            })?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::ComparatorReversed => {
            let ch = pop_ref_handle!("Comparator.reversed on null");
            let new_kind = match arena.get(ch) {
                Some(ArenaPayload::Comparator { kind }) => match kind.clone() {
                    ArenaComparatorKind::Natural => ArenaComparatorKind::Reverse,
                    ArenaComparatorKind::Reverse => ArenaComparatorKind::Natural,
                    ArenaComparatorKind::KeyExtractor { key_fn, reversed } => {
                        ArenaComparatorKind::KeyExtractor {
                            key_fn,
                            reversed: !reversed,
                        }
                    }
                    ArenaComparatorKind::IntKeyExtractor { key_fn, reversed } => {
                        ArenaComparatorKind::IntKeyExtractor {
                            key_fn,
                            reversed: !reversed,
                        }
                    }
                },
                _ => return Err(VmError::TypeMismatch("Comparator.reversed requires arena Comparator")),
            };
            let h = arena.alloc_comparator(new_kind)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::OptionalMap => {
            let func = pop!();
            let oh = pop_ref_handle!("Optional.map on null");
            let inner = match arena.get(oh) {
                Some(ArenaPayload::Optional { value }) => value.clone(),
                _ => return Err(VmError::TypeMismatch("Optional.map requires Optional")),
            };
            let out = match inner {
                None => None,
                Some(v) => {
                    let mapped = invoke_arena_lambda(
                        &func,
                        None,
                        &[v],
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )?
                    .ok_or(VmError::TypeMismatch("Optional.map returned void"))?;
                    if matches!(mapped, WideValue::Ref(0)) {
                        None
                    } else {
                        Some(mapped)
                    }
                }
            };
            let h = arena.alloc_optional(out)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::OptionalFilter => {
            let pred = pop!();
            let oh = pop_ref_handle!("Optional.filter on null");
            let inner = match arena.get(oh) {
                Some(ArenaPayload::Optional { value }) => value.clone(),
                _ => return Err(VmError::TypeMismatch("Optional.filter requires Optional")),
            };
            let out = match inner {
                None => None,
                Some(v) => match invoke_arena_lambda(
                    &pred,
                    None,
                    std::slice::from_ref(&v),
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )? {
                    Some(WideValue::Int(b)) if b != 0 => Some(v),
                    Some(WideValue::Int(_)) => None,
                    _ => return Err(VmError::TypeMismatch("Optional.filter non-boolean")),
                },
            };
            let h = arena.alloc_optional(out)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::OptionalFlatMap => {
            let func = pop!();
            let oh = pop_ref_handle!("Optional.flatMap on null");
            let inner = match arena.get(oh) {
                Some(ArenaPayload::Optional { value }) => value.clone(),
                _ => return Err(VmError::TypeMismatch("Optional.flatMap requires Optional")),
            };
            match inner {
                None => {
                    let h = arena.alloc_optional(None)?;
                    push!(WideValue::Ref(h));
                }
                Some(v) => {
                    let res = invoke_arena_lambda(
                        &func,
                        None,
                        &[v],
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )?
                    .ok_or(VmError::TypeMismatch("Optional.flatMap returned void"))?;
                    push!(res);
                }
            }
        }
        PureJdkOp::OptionalIfPresent => {
            let consumer = pop!();
            let oh = pop_ref_handle!("Optional.ifPresent on null");
            let inner = match arena.get(oh) {
                Some(ArenaPayload::Optional { value }) => value.clone(),
                _ => return Err(VmError::TypeMismatch("Optional.ifPresent requires Optional")),
            };
            if let Some(v) = inner {
                invoke_arena_lambda(&consumer, None, &[v], caller, host, fuel, executed, arena, depth)?;
            }
        }
        PureJdkOp::OptionalIfPresentOrElse => {
            let runnable = pop!();
            let consumer = pop!();
            let oh = pop_ref_handle!("Optional.ifPresentOrElse on null");
            let inner = match arena.get(oh) {
                Some(ArenaPayload::Optional { value }) => value.clone(),
                _ => return Err(VmError::TypeMismatch("Optional.ifPresentOrElse requires Optional")),
            };
            if let Some(v) = inner {
                invoke_arena_lambda(&consumer, None, &[v], caller, host, fuel, executed, arena, depth)?;
            } else {
                invoke_arena_lambda(&runnable, None, &[], caller, host, fuel, executed, arena, depth)?;
            }
        }
        PureJdkOp::OptionalOrElseGet => {
            let supplier = pop!();
            let oh = pop_ref_handle!("Optional.orElseGet on null");
            let inner = match arena.get(oh) {
                Some(ArenaPayload::Optional { value }) => value.clone(),
                _ => return Err(VmError::TypeMismatch("Optional.orElseGet requires Optional")),
            };
            let res = match inner {
                Some(v) => v,
                None => invoke_arena_lambda(&supplier, None, &[], caller, host, fuel, executed, arena, depth)?
                    .ok_or(VmError::TypeMismatch("Optional.orElseGet supplier returned void"))?,
            };
            push!(res);
        }
        PureJdkOp::OptionalOrElseThrow0 => {
            let oh = pop_ref_handle!("Optional.orElseThrow on null");
            let inner = match arena.get(oh) {
                Some(ArenaPayload::Optional { value }) => value.clone(),
                _ => return Err(VmError::TypeMismatch("Optional.orElseThrow requires Optional")),
            };
            match inner {
                Some(v) => push!(v),
                None => {
                    return Err(VmError::UncaughtException {
                        class: "java/util/NoSuchElementException".to_string(),
                        message: Some("No value present".to_string()),
                    })
                }
            }
        }
        PureJdkOp::OptionalOrElseThrow1 => {
            let supplier = pop!();
            let oh = pop_ref_handle!("Optional.orElseThrow(Supplier) on null");
            let inner = match arena.get(oh) {
                Some(ArenaPayload::Optional { value }) => value.clone(),
                _ => return Err(VmError::TypeMismatch("Optional.orElseThrow requires Optional")),
            };
            match inner {
                Some(v) => push!(v),
                None => {
                    let ex = invoke_arena_lambda(&supplier, None, &[], caller, host, fuel, executed, arena, depth)?
                        .ok_or(VmError::TypeMismatch("Optional.orElseThrow supplier returned void"))?;
                    let cls = resolve_runtime_class(&ex, arena, host)
                        .map(Cow::into_owned)
                        .unwrap_or_else(|| "java/lang/RuntimeException".to_string());
                    return Err(VmError::UncaughtException {
                        class: cls,
                        message: extract_throwable_message(&ex, arena),
                    });
                }
            }
        }
        PureJdkOp::OptionalStream => {
            let oh = pop_ref_handle!("Optional.stream on null");
            let inner = match arena.get(oh) {
                Some(ArenaPayload::Optional { value }) => value.clone(),
                _ => return Err(VmError::TypeMismatch("Optional.stream requires Optional")),
            };
            let h = arena.alloc_stream(inner.into_iter().collect())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::IterableForEach => {
            let consumer = pop!();
            let col = pop!();
            let items = extract_collection_items(&col, arena)?;
            for item in items {
                invoke_arena_lambda(&consumer, None, &[item], caller, host, fuel, executed, arena, depth)?;
            }
        }
        PureJdkOp::CollectionRemoveIf => {
            let pred = pop!();
            let ch = pop_ref_handle!("Collection.removeIf on null");
            let items = extract_collection_items(&WideValue::Ref(ch), arena)?;
            let mut kept = Vec::with_capacity(items.len());
            let mut removed = false;
            for item in items {
                match invoke_arena_lambda(
                    &pred,
                    None,
                    std::slice::from_ref(&item),
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )? {
                    Some(WideValue::Int(b)) if b != 0 => removed = true,
                    Some(WideValue::Int(_)) => kept.push(item),
                    _ => return Err(VmError::TypeMismatch("Collection.removeIf non-boolean")),
                }
            }
            match arena.get_mut(ch) {
                Some(ArenaPayload::List { items, .. } | ArenaPayload::Set { items, .. }) => {
                    *items = kept;
                }
                _ => return Err(VmError::TypeMismatch("Collection.removeIf requires Collection")),
            }
            push!(WideValue::Int(i32::from(removed)));
        }
        PureJdkOp::ListSort => {
            let cmp = pop!();
            let lh = pop_ref_handle!("List.sort on null");
            let mut items = match arena.get(lh) {
                Some(ArenaPayload::List { items, .. }) => items.clone(),
                _ => return Err(VmError::TypeMismatch("List.sort requires hook-local List")),
            };
            let cmp_opt = if matches!(cmp, WideValue::Ref(0)) {
                None
            } else {
                Some(&cmp)
            };
            for i in 1..items.len() {
                let mut j = i;
                while j > 0 {
                    let ord = compare_wide_values(
                        &items[j - 1],
                        &items[j],
                        cmp_opt,
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )?;
                    if ord == std::cmp::Ordering::Greater {
                        items.swap(j - 1, j);
                        j -= 1;
                    } else {
                        break;
                    }
                }
            }
            if let Some(ArenaPayload::List { items: dst, .. }) = arena.get_mut(lh) {
                *dst = items;
            }
        }
        PureJdkOp::MapForEach => {
            let consumer = pop!();
            let m = pop!();
            let entries = extract_map_entries(&m, arena)?;
            for (k, v) in entries {
                invoke_arena_lambda(&consumer, None, &[k, v], caller, host, fuel, executed, arena, depth)?;
            }
        }
        PureJdkOp::MapComputeIfAbsent => {
            let func = pop!();
            let key = pop!();
            let mh = pop_ref_handle!("Map.computeIfAbsent on null");
            let existing = match arena.get(mh) {
                Some(ArenaPayload::Map { entries, .. }) => entries
                    .iter()
                    .find(|(k, _)| wide_values_equal(k, &key, arena))
                    .map(|(_, v)| v.clone())
                    .filter(|v| !matches!(v, WideValue::Ref(0))),
                _ => return Err(VmError::TypeMismatch("Map.computeIfAbsent requires Map")),
            };
            let result = if let Some(val) = existing {
                val
            } else {
                let computed = invoke_arena_lambda(
                    &func,
                    None,
                    std::slice::from_ref(&key),
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )?
                .ok_or(VmError::TypeMismatch("Map.computeIfAbsent returned void"))?;
                if !matches!(computed, WideValue::Ref(0)) {
                    let entries_snapshot = extract_map_entries(&WideValue::Ref(mh), arena)?;
                    let pos = entries_snapshot
                        .iter()
                        .position(|(k, _)| wide_values_equal(k, &key, arena));
                    match arena.get_mut(mh) {
                        Some(ArenaPayload::Map { entries, .. }) => {
                            if let Some(idx) = pos {
                                entries[idx].1 = computed.clone();
                            } else {
                                if entries.len() >= MAX_ARENA_ARRAY_LEN {
                                    return Err(VmError::ArenaExhausted("arena map entry cap"));
                                }
                                entries.push((key, computed.clone()));
                            }
                        }
                        _ => return Err(VmError::TypeMismatch("Map.computeIfAbsent requires Map")),
                    }
                }
                computed
            };
            push!(result);
        }
        PureJdkOp::MapMerge => {
            let remapping = pop!();
            let new_val = pop!();
            let key = pop!();
            let mh = pop_ref_handle!("Map.merge on null");
            let entries_snapshot = extract_map_entries(&WideValue::Ref(mh), arena)?;
            let found = entries_snapshot
                .iter()
                .enumerate()
                .find(|(_, (k, _))| wide_values_equal(k, &key, arena))
                .map(|(i, (_, v))| (i, v.clone()));
            let final_val = match found {
                Some((idx, old_v)) if !matches!(old_v, WideValue::Ref(0)) => {
                    let merged = invoke_arena_lambda(
                        &remapping,
                        None,
                        &[old_v, new_val],
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )?
                    .ok_or(VmError::TypeMismatch("Map.merge returned void"))?;
                    if let Some(ArenaPayload::Map { entries, .. }) = arena.get_mut(mh) {
                        if matches!(merged, WideValue::Ref(0)) {
                            entries.remove(idx);
                        } else {
                            entries[idx].1 = merged.clone();
                        }
                    }
                    merged
                }
                Some((idx, _)) => {
                    if let Some(ArenaPayload::Map { entries, .. }) = arena.get_mut(mh) {
                        entries[idx].1 = new_val.clone();
                    }
                    new_val
                }
                None => {
                    if let Some(ArenaPayload::Map { entries, .. }) = arena.get_mut(mh) {
                        if entries.len() >= MAX_ARENA_ARRAY_LEN {
                            return Err(VmError::ArenaExhausted("arena map entry cap"));
                        }
                        entries.push((key, new_val.clone()));
                    }
                    new_val
                }
            };
            push!(final_val);
        }
        // --- Bounded hook-local pure Logger sink ---
        PureJdkOp::Slf4jGetLogger => {
            let name = wide_value_to_display(&pop!(), arena);
            let h = arena.alloc_logger("org/slf4j/Logger", name)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::Log4jGetLogger0 => {
            let h = arena.alloc_logger("org/apache/logging/log4j/Logger", caller.class_name.clone())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::Log4jGetLogger1 => {
            let name = wide_value_to_display(&pop!(), arena);
            let h = arena.alloc_logger("org/apache/logging/log4j/Logger", name)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::LogUtilsGetLogger => {
            let h = arena.alloc_logger("org/slf4j/Logger", caller.class_name.clone())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::LoggerLog1 => {
            let msg = pop!();
            let _logger = pop!();
            let text = wide_value_to_display(&msg, arena);
            arena.record_log(text);
        }
        PureJdkOp::LoggerLog2 => {
            let arg1 = pop!();
            let msg = pop!();
            let _logger = pop!();
            let template = wide_value_to_display(&msg, arena);
            let rendered = match &arg1 {
                WideValue::Ref(h) if is_arena_handle(*h) => match arena.get(*h) {
                    Some(ArenaPayload::Array { elements, .. }) => {
                        format_slf4j_message(&template, elements, arena)
                    }
                    _ => format_slf4j_message(&template, &[arg1], arena),
                },
                _ => format_slf4j_message(&template, &[arg1], arena),
            };
            arena.record_log(rendered);
        }
        PureJdkOp::LoggerLog3 => {
            let arg2 = pop!();
            let arg1 = pop!();
            let msg = pop!();
            let _logger = pop!();
            let template = wide_value_to_display(&msg, arena);
            let rendered = format_slf4j_message(&template, &[arg1, arg2], arena);
            arena.record_log(rendered);
        }
        PureJdkOp::LoggerIsEnabled(enabled) => {
            let _logger = pop!();
            push!(WideValue::Int(i32::from(enabled)));
        }
        // --- Bounded hook-local Mixin CallbackInfo / CallbackInfoReturnable ---
        PureJdkOp::CallbackInfoCancel => {
            let ch = pop_ref_handle!("CallbackInfo.cancel on null");
            match arena.get_mut(ch) {
                Some(ArenaPayload::CallbackInfo {
                    cancellable,
                    cancelled,
                    ..
                }) => {
                    if !*cancellable {
                        return Err(VmError::TypeMismatch(
                            "CallbackInfo.cancel on non-cancellable callback",
                        ));
                    }
                    *cancelled = true;
                }
                _ => return Err(VmError::TypeMismatch("CallbackInfo.cancel requires CallbackInfo")),
            }
        }
        PureJdkOp::CallbackInfoIsCancelled => {
            let ch = pop_ref_handle!("CallbackInfo.isCancelled on null");
            let flag = match arena.get(ch) {
                Some(ArenaPayload::CallbackInfo { cancelled, .. }) => *cancelled,
                _ => return Err(VmError::TypeMismatch("CallbackInfo.isCancelled requires CallbackInfo")),
            };
            push!(WideValue::Int(i32::from(flag)));
        }
        PureJdkOp::CallbackInfoIsCancellable => {
            let ch = pop_ref_handle!("CallbackInfo.isCancellable on null");
            let flag = match arena.get(ch) {
                Some(ArenaPayload::CallbackInfo { cancellable, .. }) => *cancellable,
                _ => {
                    return Err(VmError::TypeMismatch(
                        "CallbackInfo.isCancellable requires CallbackInfo",
                    ))
                }
            };
            push!(WideValue::Int(i32::from(flag)));
        }
        PureJdkOp::CallbackInfoGetId => {
            let ch = pop_ref_handle!("CallbackInfo.getId on null");
            let id = match arena.get(ch) {
                Some(ArenaPayload::CallbackInfo { id, .. }) => id.clone(),
                _ => return Err(VmError::TypeMismatch("CallbackInfo.getId requires CallbackInfo")),
            };
            push_str_bounded!(id);
        }
        PureJdkOp::CallbackInfoSetReturnValue => {
            let ret = pop!();
            let ch = pop_ref_handle!("CallbackInfoReturnable.setReturnValue on null");
            match arena.get_mut(ch) {
                Some(ArenaPayload::CallbackInfo {
                    class,
                    cancellable,
                    cancelled,
                    has_return_value,
                    return_value,
                    ..
                }) if *class
                    == "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable" =>
                {
                    if !*cancellable {
                        return Err(VmError::TypeMismatch(
                            "CallbackInfoReturnable.setReturnValue on non-cancellable callback",
                        ));
                    }
                    *cancelled = true;
                    *has_return_value = true;
                    *return_value = Some(ret);
                }
                _ => {
                    return Err(VmError::TypeMismatch(
                        "setReturnValue requires CallbackInfoReturnable",
                    ))
                }
            }
        }
        PureJdkOp::CallbackInfoGetReturnValue => {
            let ch = pop_ref_handle!("CallbackInfoReturnable.getReturnValue on null");
            let ret = match arena.get(ch) {
                Some(ArenaPayload::CallbackInfo { return_value, .. }) => {
                    return_value.clone().unwrap_or(WideValue::Ref(0))
                }
                _ => return Err(VmError::TypeMismatch("getReturnValue requires CallbackInfoReturnable")),
            };
            push!(ret);
        }
        PureJdkOp::CallbackInfoGetReturnValueBool => {
            let ch = pop_ref_handle!("getReturnValueZ on null");
            let b = match arena.get(ch) {
                Some(ArenaPayload::CallbackInfo {
                    return_value: Some(v),
                    ..
                }) => wide_value_as_bool(v, arena),
                Some(ArenaPayload::CallbackInfo { return_value: None, .. }) => false,
                _ => return Err(VmError::TypeMismatch("getReturnValueZ requires CallbackInfoReturnable")),
            };
            push!(WideValue::Int(i32::from(b)));
        }
        PureJdkOp::CallbackInfoGetReturnValueInt => {
            let ch = pop_ref_handle!("getReturnValueI on null");
            let i = match arena.get(ch) {
                Some(ArenaPayload::CallbackInfo {
                    return_value: Some(v),
                    ..
                }) => wide_value_as_i64(v, arena).unwrap_or(0) as i32,
                Some(ArenaPayload::CallbackInfo { return_value: None, .. }) => 0,
                _ => return Err(VmError::TypeMismatch("getReturnValueI requires CallbackInfoReturnable")),
            };
            push!(WideValue::Int(i));
        }
        PureJdkOp::CallbackInfoGetReturnValueLong => {
            let ch = pop_ref_handle!("getReturnValueJ on null");
            let l = match arena.get(ch) {
                Some(ArenaPayload::CallbackInfo {
                    return_value: Some(v),
                    ..
                }) => wide_value_as_i64(v, arena).unwrap_or(0),
                Some(ArenaPayload::CallbackInfo { return_value: None, .. }) => 0,
                _ => return Err(VmError::TypeMismatch("getReturnValueJ requires CallbackInfoReturnable")),
            };
            push!(WideValue::Long(l));
        }
        PureJdkOp::CallbackInfoGetReturnValueFloat => {
            let ch = pop_ref_handle!("getReturnValueF on null");
            let f = match arena.get(ch) {
                Some(ArenaPayload::CallbackInfo {
                    return_value: Some(v),
                    ..
                }) => wide_value_as_f64(v, arena).unwrap_or(0.0) as f32,
                Some(ArenaPayload::CallbackInfo { return_value: None, .. }) => 0.0,
                _ => return Err(VmError::TypeMismatch("getReturnValueF requires CallbackInfoReturnable")),
            };
            push!(WideValue::Float(f));
        }
        PureJdkOp::CallbackInfoGetReturnValueDouble => {
            let ch = pop_ref_handle!("getReturnValueD on null");
            let d = match arena.get(ch) {
                Some(ArenaPayload::CallbackInfo {
                    return_value: Some(v),
                    ..
                }) => wide_value_as_f64(v, arena).unwrap_or(0.0),
                Some(ArenaPayload::CallbackInfo { return_value: None, .. }) => 0.0,
                _ => return Err(VmError::TypeMismatch("getReturnValueD requires CallbackInfoReturnable")),
            };
            push!(WideValue::Double(d));
        }
        // --- Pure declarative DFU DataResult / Codec / MapCodec / RecordCodecBuilder ---
        PureJdkOp::DataResultSuccess => {
            let v = pop!();
            let h = arena.alloc_data_result(Some(v), None)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::DataResultError => {
            let supplier = pop!();
            let msg_val =
                invoke_arena_lambda(&supplier, None, &[], caller, host, fuel, executed, arena, depth)?
                    .ok_or(VmError::TypeMismatch("DataResult.error supplier returned void"))?;
            let msg = wide_value_to_display(&msg_val, arena);
            let h = arena.alloc_data_result(None, Some(msg))?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::DataResultIsSuccess => {
            let dh = pop_ref_handle!("DataResult.isSuccess on null");
            let ok = match arena.get(dh) {
                Some(ArenaPayload::DataResult { ok, .. }) => ok.is_some(),
                _ => return Err(VmError::TypeMismatch("DataResult.isSuccess requires DataResult")),
            };
            push!(WideValue::Int(i32::from(ok)));
        }
        PureJdkOp::DataResultIsError => {
            let dh = pop_ref_handle!("DataResult.isError on null");
            let err = match arena.get(dh) {
                Some(ArenaPayload::DataResult { err, .. }) => err.is_some(),
                _ => return Err(VmError::TypeMismatch("DataResult.isError requires DataResult")),
            };
            push!(WideValue::Int(i32::from(err)));
        }
        PureJdkOp::DataResultResult => {
            let dh = pop_ref_handle!("DataResult.result on null");
            let ok = match arena.get(dh) {
                Some(ArenaPayload::DataResult { ok, .. }) => ok.clone(),
                _ => return Err(VmError::TypeMismatch("DataResult.result requires DataResult")),
            };
            let h = arena.alloc_optional(ok)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::DataResultErrorOpt => {
            let dh = pop_ref_handle!("DataResult.error on null");
            let err = match arena.get(dh) {
                Some(ArenaPayload::DataResult { err, .. }) => err.clone().map(WideValue::Str),
                _ => return Err(VmError::TypeMismatch("DataResult.error requires DataResult")),
            };
            let h = arena.alloc_optional(err)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::DataResultGetOrThrow0 => {
            let dh = pop_ref_handle!("DataResult.getOrThrow on null");
            match arena.get(dh).cloned() {
                Some(ArenaPayload::DataResult { ok: Some(v), .. }) => push!(v),
                Some(ArenaPayload::DataResult { err, .. }) => {
                    return Err(VmError::UncaughtException {
                        class: "java/lang/IllegalStateException".to_string(),
                        message: err,
                    })
                }
                _ => return Err(VmError::TypeMismatch("DataResult.getOrThrow requires DataResult")),
            }
        }
        PureJdkOp::DataResultGetOrThrow1 => {
            let ex_fn = pop!();
            let dh = pop_ref_handle!("DataResult.getOrThrow(Function) on null");
            match arena.get(dh).cloned() {
                Some(ArenaPayload::DataResult { ok: Some(v), .. }) => push!(v),
                Some(ArenaPayload::DataResult { err, .. }) => {
                    let msg = err.unwrap_or_default();
                    let ex = invoke_arena_lambda(
                        &ex_fn,
                        None,
                        &[WideValue::Str(msg.clone())],
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )?;
                    let cls = ex
                        .as_ref()
                        .and_then(|v| resolve_runtime_class(v, arena, host).map(Cow::into_owned))
                        .unwrap_or_else(|| "java/lang/IllegalStateException".to_string());
                    return Err(VmError::UncaughtException {
                        class: cls,
                        message: Some(msg),
                    });
                }
                _ => return Err(VmError::TypeMismatch("DataResult.getOrThrow requires DataResult")),
            }
        }
        PureJdkOp::DataResultMap => {
            let func = pop!();
            let dh = pop_ref_handle!("DataResult.map on null");
            match arena.get(dh).cloned() {
                Some(ArenaPayload::DataResult { ok: Some(v), err }) => {
                    let mapped = invoke_arena_lambda(
                        &func,
                        None,
                        &[v],
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )?
                    .ok_or(VmError::TypeMismatch("DataResult.map returned void"))?;
                    let h = arena.alloc_data_result(Some(mapped), err)?;
                    push!(WideValue::Ref(h));
                }
                Some(ArenaPayload::DataResult { ok: None, .. }) => push!(WideValue::Ref(dh)),
                _ => return Err(VmError::TypeMismatch("DataResult.map requires DataResult")),
            }
        }
        PureJdkOp::DataResultFlatMap => {
            let func = pop!();
            let dh = pop_ref_handle!("DataResult.flatMap on null");
            match arena.get(dh).cloned() {
                Some(ArenaPayload::DataResult { ok: Some(v), .. }) => {
                    let res = invoke_arena_lambda(
                        &func,
                        None,
                        &[v],
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )?
                    .ok_or(VmError::TypeMismatch("DataResult.flatMap returned void"))?;
                    push!(res);
                }
                Some(ArenaPayload::DataResult { ok: None, .. }) => push!(WideValue::Ref(dh)),
                _ => return Err(VmError::TypeMismatch("DataResult.flatMap requires DataResult")),
            }
        }
        PureJdkOp::DataResultPromotePartial => {
            let consumer = pop!();
            let dh = pop_ref_handle!("DataResult.promotePartial on null");
            if let Some(ArenaPayload::DataResult {
                err: Some(msg), ..
            }) = arena.get(dh).cloned()
            {
                invoke_arena_lambda(
                    &consumer,
                    None,
                    &[WideValue::Str(msg)],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )?;
            }
            push!(WideValue::Ref(dh));
        }
        PureJdkOp::CodecFieldOf => {
            let WideValue::Str(name) = pop!() else {
                return Err(VmError::TypeMismatch("Codec.fieldOf expects String field name"));
            };
            let inner = extract_codec_desc(&pop!(), arena)?;
            let h = arena.alloc_codec(
                "com/mojang/serialization/MapCodec",
                CodecDescriptor::Field {
                    name,
                    inner: Box::new(inner),
                    optional: false,
                    default_val: None,
                },
            )?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CodecOptionalFieldOf1 => {
            let WideValue::Str(name) = pop!() else {
                return Err(VmError::TypeMismatch("Codec.optionalFieldOf expects String name"));
            };
            let inner = extract_codec_desc(&pop!(), arena)?;
            let h = arena.alloc_codec(
                "com/mojang/serialization/MapCodec",
                CodecDescriptor::Field {
                    name,
                    inner: Box::new(inner),
                    optional: true,
                    default_val: None,
                },
            )?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CodecOptionalFieldOf2 => {
            let default_val = pop!();
            let WideValue::Str(name) = pop!() else {
                return Err(VmError::TypeMismatch("Codec.optionalFieldOf expects String name"));
            };
            let inner = extract_codec_desc(&pop!(), arena)?;
            let h = arena.alloc_codec(
                "com/mojang/serialization/MapCodec",
                CodecDescriptor::Field {
                    name,
                    inner: Box::new(inner),
                    optional: true,
                    default_val: Some(default_val),
                },
            )?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CodecForGetter => {
            let getter = pop!();
            let codec = extract_codec_desc(&pop!(), arena)?;
            let h = arena.alloc_codec(
                "com/mojang/serialization/codecs/RecordCodecBuilder",
                CodecDescriptor::ForGetter {
                    codec: Box::new(codec),
                    getter,
                },
            )?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CodecListOf => {
            let inner = extract_codec_desc(&pop!(), arena)?;
            let h = arena.alloc_codec(
                "com/mojang/serialization/Codec",
                CodecDescriptor::ListOf(Box::new(inner)),
            )?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CodecXmap => {
            let from_fn = pop!();
            let to_fn = pop!();
            let recv = pop!();
            let cls = match recv {
                WideValue::Ref(h) => match arena.get(h) {
                    Some(ArenaPayload::Codec { class, .. }) => *class,
                    _ => "com/mojang/serialization/Codec",
                },
                _ => "com/mojang/serialization/Codec",
            };
            let inner = extract_codec_desc(&recv, arena)?;
            let h = arena.alloc_codec(
                cls,
                CodecDescriptor::Xmap {
                    inner: Box::new(inner),
                    to_fn,
                    from_fn,
                },
            )?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CodecUnit => {
            let val = pop!();
            let h = arena.alloc_codec("com/mojang/serialization/Codec", CodecDescriptor::Unit(val))?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CodecCodec => {
            let inner = extract_codec_desc(&pop!(), arena)?;
            let h = arena.alloc_codec(
                "com/mojang/serialization/Codec",
                CodecDescriptor::CodecView(Box::new(inner)),
            )?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::RecordCodecBuilderCreate | PureJdkOp::RecordCodecBuilderMapCodec => {
            let builder_fn = pop!();
            let inst_h = arena.alloc_codec(
                "com/mojang/serialization/codecs/RecordCodecBuilder$Instance",
                CodecDescriptor::RecordBuilderInstance,
            )?;
            let app = invoke_arena_lambda(
                &builder_fn,
                None,
                &[WideValue::Ref(inst_h)],
                caller,
                host,
                fuel,
                executed,
                arena,
                depth,
            )?
            .ok_or(VmError::TypeMismatch("RecordCodecBuilder lambda returned void"))?;
            let desc = extract_codec_desc(&app, arena)?;
            let cls = if matches!(op, PureJdkOp::RecordCodecBuilderMapCodec) {
                "com/mojang/serialization/MapCodec"
            } else {
                "com/mojang/serialization/Codec"
            };
            let h = arena.alloc_codec(cls, desc)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CodecInstanceGroup(n) => {
            let mut fields = Vec::with_capacity(usize::from(n));
            for _ in 0..n {
                fields.push(extract_codec_desc(&pop!(), arena)?);
            }
            fields.reverse();
            let _instance = pop!();
            let cls = match n {
                1 => "com/mojang/datafixers/Products$P1",
                2 => "com/mojang/datafixers/Products$P2",
                3 => "com/mojang/datafixers/Products$P3",
                4 => "com/mojang/datafixers/Products$P4",
                5 => "com/mojang/datafixers/Products$P5",
                6 => "com/mojang/datafixers/Products$P6",
                7 => "com/mojang/datafixers/Products$P7",
                8 => "com/mojang/datafixers/Products$P8",
                9 => "com/mojang/datafixers/Products$P9",
                10 => "com/mojang/datafixers/Products$P10",
                11 => "com/mojang/datafixers/Products$P11",
                12 => "com/mojang/datafixers/Products$P12",
                13 => "com/mojang/datafixers/Products$P13",
                14 => "com/mojang/datafixers/Products$P14",
                15 => "com/mojang/datafixers/Products$P15",
                _ => "com/mojang/datafixers/Products$P16",
            };
            let h = arena.alloc_codec(cls, CodecDescriptor::RecordGroup(fields))?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CodecProductsApply => {
            let ctor = pop!();
            let _applicative = pop!();
            let prod = extract_codec_desc(&pop!(), arena)?;
            let fields = match prod {
                CodecDescriptor::RecordGroup(fs) => fs,
                other => vec![other],
            };
            let h = arena.alloc_codec(
                "com/mojang/datafixers/kinds/App",
                CodecDescriptor::RecordApplied { fields, ctor },
            )?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::GuavaNewList0(cls) => {
            let h = arena.alloc_list(cls, Vec::new())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::GuavaNewListCapacity => {
            let cap = pop_int!();
            if cap < 0 {
                return Err(VmError::TypeMismatch("negative initial capacity"));
            }
            let h = arena.alloc_list("java/util/ArrayList", Vec::new())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::GuavaNewListArray => {
            let arr_h = pop_ref_handle!("Lists.newArrayList on null array");
            let items = match arena.get(arr_h) {
                Some(ArenaPayload::Array { elements, .. }) => elements.clone(),
                _ => return Err(VmError::TypeMismatch("Lists.newArrayList requires Object[]")),
            };
            let h = arena.alloc_list("java/util/ArrayList", items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::GuavaNewListIterable => {
            let src = pop!();
            let items = extract_collection_items(&src, arena)?;
            let h = arena.alloc_list("java/util/ArrayList", items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::GuavaNewSet0(cls) => {
            let h = arena.alloc_set(cls, Vec::new())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::GuavaNewSetArray => {
            let arr_h = pop_ref_handle!("Sets.newHashSet on null array");
            let raw = match arena.get(arr_h) {
                Some(ArenaPayload::Array { elements, .. }) => elements.clone(),
                _ => return Err(VmError::TypeMismatch("Sets.newHashSet requires Object[]")),
            };
            let mut items = Vec::new();
            for item in raw {
                if !items.iter().any(|x| wide_values_equal(x, &item, arena)) {
                    items.push(item);
                }
            }
            let h = arena.alloc_set("java/util/HashSet", items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::GuavaNewSetIterable => {
            let src = pop!();
            let raw = extract_collection_items(&src, arena)?;
            let mut items = Vec::new();
            for item in raw {
                if !items.iter().any(|x| wide_values_equal(x, &item, arena)) {
                    items.push(item);
                }
            }
            let h = arena.alloc_set("java/util/HashSet", items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::GuavaNewMap0(cls) => {
            let h = arena.alloc_map(cls, Vec::new())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::GuavaNewMapCapacity => {
            let cap = pop_int!();
            if cap < 0 {
                return Err(VmError::TypeMismatch("negative initial capacity"));
            }
            let h = arena.alloc_map("java/util/HashMap", Vec::new())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::KotlinLambdaSuperInit => {
            let _arity = pop_int!();
            let recv = pop!();
            if matches!(recv, WideValue::Ref(0)) || !recv.is_ref_kind() {
                return Err(VmError::TypeMismatch("kotlin.jvm.internal.Lambda.<init> on null"));
            }
        }
    }
    Ok(())
}

fn execute_verified_wide_inner(
    method: &VerifiedMethod,
    args: &[WideValue],
    host: &mut dyn WideSubsetVmHost,
    fuel: u32,
    executed: &mut u32,
    arena: &mut HookArena,
    depth: usize,
) -> Result<Option<WideValue>, VmError> {
    let mut locals: Vec<Option<WideValue>> = vec![None; method.max_locals];
    // Arguments seed consecutive JVMS slots: a `long`/`double` parameter
    // occupies two (JVMS §2.6.1), so the next parameter starts two slots
    // later and the high half stays unreadable.
    let mut slot = 0usize;
    for arg in args {
        let cell = locals
            .get_mut(slot)
            .ok_or(VmError::LocalIndexOutOfBounds { index: slot })?;
        *cell = Some(arg.clone());
        slot += arg.ty().slot_width();
    }
    let mut stack: Vec<WideValue> = Vec::with_capacity(method.max_stack.min(16));
    let mut slots = 0usize;
    let mut pc = 0usize;

    macro_rules! pop {
        () => {
            match stack.pop() {
                Some(value) => {
                    slots = slots.saturating_sub(value.ty().slot_width());
                    value
                }
                None => return Err(VmError::StackUnderflow),
            }
        };
    }
    macro_rules! pop_int {
        () => {
            match pop!() {
                WideValue::Int(v) => v,
                _ => return Err(VmError::TypeMismatch("expected Int operand")),
            }
        };
    }
    macro_rules! pop_long {
        () => {
            match pop!() {
                WideValue::Long(v) => v,
                _ => return Err(VmError::TypeMismatch("expected Long operand")),
            }
        };
    }
    macro_rules! pop_float {
        () => {
            match pop!() {
                WideValue::Float(v) => v,
                _ => return Err(VmError::TypeMismatch("expected Float operand")),
            }
        };
    }
    macro_rules! pop_double {
        () => {
            match pop!() {
                WideValue::Double(v) => v,
                _ => return Err(VmError::TypeMismatch("expected Double operand")),
            }
        };
    }
    macro_rules! pop_array_handle {
        () => {
            match pop!() {
                WideValue::Ref(handle) if is_arena_handle(handle) => handle,
                WideValue::Ref(0) => return Err(VmError::TypeMismatch("null array reference")),
                _ => {
                    return Err(VmError::TypeMismatch(
                        "array operand is not a hook-local arena handle",
                    ))
                }
            }
        };
    }
    macro_rules! push {
        ($v:expr) => {{
            let value = $v;
            slots += value.ty().slot_width();
            if slots > method.max_stack {
                return Err(VmError::VerifyStackOverflow { offset: 0 });
            }
            stack.push(value);
        }};
    }
    macro_rules! load {
        ($slot:expr) => {
            match locals.get($slot) {
                Some(Some(v)) => v.clone(),
                Some(None) => return Err(VmError::TypeMismatch("uninitialized local")),
                None => return Err(VmError::LocalIndexOutOfBounds { index: $slot }),
            }
        };
    }
    macro_rules! store {
        ($slot:expr, $v:expr) => {
            match locals.get_mut($slot) {
                Some(cell) => *cell = Some($v),
                None => return Err(VmError::LocalIndexOutOfBounds { index: $slot }),
            }
        };
    }

    loop {
        if *executed >= fuel {
            return Err(VmError::OutOfFuel);
        }
        let insn = method
            .insns
            .get(pc)
            .ok_or(VmError::Malformed("pc out of bounds"))?;
        *executed += 1;
        let mut next = pc + 1;
        match insn {
            Insn::Nop => {}
            Insn::IConst(v) => push!(WideValue::Int(*v)),
            Insn::FConst(v) => push!(WideValue::Float(*v)),
            Insn::AConstNull => push!(WideValue::Ref(0)),
            Insn::Ldc(c) => push!(match c {
                LdcConst::Int(v) => WideValue::Int(*v),
                LdcConst::Float(v) => WideValue::Float(*v),
                LdcConst::Str(s) => WideValue::Str(s.clone()),
            }),
            Insn::Ldc2(c) => push!(match c {
                Ldc2Const::Long(v) => WideValue::Long(*v),
                Ldc2Const::Double(v) => WideValue::Double(*v),
            }),
            Insn::ILoad(slot) => {
                let v = load!(*slot);
                if v.ty() != WideType::Int {
                    return Err(VmError::TypeMismatch("iload on non-Int local"));
                }
                push!(v);
            }
            Insn::FLoad(slot) => {
                let v = load!(*slot);
                if v.ty() != WideType::Float {
                    return Err(VmError::TypeMismatch("fload on non-Float local"));
                }
                push!(v);
            }
            Insn::ALoad(slot) => {
                let v = load!(*slot);
                if !v.is_ref_kind() {
                    return Err(VmError::TypeMismatch("aload on non-reference local"));
                }
                push!(v);
            }
            Insn::LLoad(slot) => {
                let v = load!(*slot);
                if v.ty() != WideType::Long {
                    return Err(VmError::TypeMismatch("lload on non-Long local"));
                }
                push!(v);
            }
            Insn::DLoad(slot) => {
                let v = load!(*slot);
                if v.ty() != WideType::Double {
                    return Err(VmError::TypeMismatch("dload on non-Double local"));
                }
                push!(v);
            }
            Insn::IStore(slot) => {
                let v = pop!();
                if v.ty() != WideType::Int {
                    return Err(VmError::TypeMismatch("istore of non-Int value"));
                }
                store!(*slot, v);
            }
            Insn::FStore(slot) => {
                let v = pop!();
                if v.ty() != WideType::Float {
                    return Err(VmError::TypeMismatch("fstore of non-Float value"));
                }
                store!(*slot, v);
            }
            Insn::AStore(slot) => {
                let v = pop!();
                if !v.is_ref_kind() {
                    return Err(VmError::TypeMismatch("astore of non-reference value"));
                }
                store!(*slot, v);
            }
            Insn::LStore(slot) => {
                let v = pop!();
                if v.ty() != WideType::Long {
                    return Err(VmError::TypeMismatch("lstore of non-Long value"));
                }
                store!(*slot, v);
            }
            Insn::DStore(slot) => {
                let v = pop!();
                if v.ty() != WideType::Double {
                    return Err(VmError::TypeMismatch("dstore of non-Double value"));
                }
                store!(*slot, v);
            }
            Insn::Pop => {
                pop!();
            }
            Insn::Pop2 => {
                let top = pop!();
                if top.ty().slot_width() == 1 {
                    let below = pop!();
                    if below.ty().slot_width() != 1 {
                        return Err(VmError::TypeMismatch("pop2 form 1 needs two category-1 values"));
                    }
                }
            }
            Insn::Dup => {
                let v = match stack.last() {
                    Some(v) => v.clone(),
                    None => return Err(VmError::StackUnderflow),
                };
                push!(v);
            }
            Insn::Dup2 => {
                let top = match stack.last() {
                    Some(v) => v.clone(),
                    None => return Err(VmError::StackUnderflow),
                };
                if top.ty().slot_width() == 2 {
                    push!(top);
                } else {
                    if stack.len() < 2 {
                        return Err(VmError::StackUnderflow);
                    }
                    let second = match stack.get(stack.len() - 2) {
                        Some(v) => v.clone(),
                        None => return Err(VmError::StackUnderflow),
                    };
                    if second.ty().slot_width() != 1 {
                        return Err(VmError::TypeMismatch(
                            "dup2 form 1 needs two category-1 values",
                        ));
                    }
                    push!(second);
                    push!(top);
                }
            }
            Insn::Swap => {
                if stack.len() < 2 {
                    return Err(VmError::StackUnderflow);
                }
                let n = stack.len();
                stack.swap(n - 1, n - 2);
            }
            Insn::IAdd => {
                let b = pop_int!();
                let a = pop_int!();
                push!(WideValue::Int(a.wrapping_add(b)));
            }
            Insn::ISub => {
                let b = pop_int!();
                let a = pop_int!();
                push!(WideValue::Int(a.wrapping_sub(b)));
            }
            Insn::IMul => {
                let b = pop_int!();
                let a = pop_int!();
                push!(WideValue::Int(a.wrapping_mul(b)));
            }
            Insn::IDiv => {
                let b = pop_int!();
                let a = pop_int!();
                if b == 0 {
                    return Err(VmError::ArithmeticDivByZero);
                }
                push!(WideValue::Int(a.wrapping_div(b)));
            }
            Insn::IRem => {
                let b = pop_int!();
                let a = pop_int!();
                if b == 0 {
                    return Err(VmError::ArithmeticDivByZero);
                }
                push!(WideValue::Int(a.wrapping_rem(b)));
            }
            Insn::INeg => {
                let a = pop_int!();
                push!(WideValue::Int(a.wrapping_neg()));
            }
            Insn::LAdd => {
                let b = pop_long!();
                let a = pop_long!();
                push!(WideValue::Long(a.wrapping_add(b)));
            }
            Insn::LSub => {
                let b = pop_long!();
                let a = pop_long!();
                push!(WideValue::Long(a.wrapping_sub(b)));
            }
            Insn::LMul => {
                let b = pop_long!();
                let a = pop_long!();
                push!(WideValue::Long(a.wrapping_mul(b)));
            }
            Insn::LDiv => {
                let b = pop_long!();
                let a = pop_long!();
                if b == 0 {
                    return Err(VmError::ArithmeticDivByZero);
                }
                push!(WideValue::Long(a.wrapping_div(b)));
            }
            Insn::LRem => {
                let b = pop_long!();
                let a = pop_long!();
                if b == 0 {
                    return Err(VmError::ArithmeticDivByZero);
                }
                push!(WideValue::Long(a.wrapping_rem(b)));
            }
            Insn::LNeg => {
                let a = pop_long!();
                push!(WideValue::Long(a.wrapping_neg()));
            }
            Insn::LShl => {
                let b = pop_int!();
                let a = pop_long!();
                push!(WideValue::Long(a.wrapping_shl(b as u32)));
            }
            Insn::LShr => {
                let b = pop_int!();
                let a = pop_long!();
                push!(WideValue::Long(a.wrapping_shr(b as u32)));
            }
            Insn::LUShr => {
                let b = pop_int!();
                let a = pop_long!();
                let shifted = (a as u64).wrapping_shr(b as u32);
                push!(WideValue::Long(shifted as i64));
            }
            Insn::LAnd => {
                let b = pop_long!();
                let a = pop_long!();
                push!(WideValue::Long(a & b));
            }
            Insn::LOr => {
                let b = pop_long!();
                let a = pop_long!();
                push!(WideValue::Long(a | b));
            }
            Insn::LXor => {
                let b = pop_long!();
                let a = pop_long!();
                push!(WideValue::Long(a ^ b));
            }
            Insn::IInc { slot, delta } => {
                let cell = locals
                    .get_mut(*slot)
                    .ok_or(VmError::LocalIndexOutOfBounds { index: *slot })?;
                match cell {
                    Some(WideValue::Int(v)) => *v = v.wrapping_add(*delta),
                    _ => return Err(VmError::TypeMismatch("iinc on non-Int local")),
                }
            }
            Insn::FAdd => {
                let b = pop_float!();
                let a = pop_float!();
                push!(WideValue::Float(a + b));
            }
            Insn::FSub => {
                let b = pop_float!();
                let a = pop_float!();
                push!(WideValue::Float(a - b));
            }
            Insn::FMul => {
                let b = pop_float!();
                let a = pop_float!();
                push!(WideValue::Float(a * b));
            }
            Insn::FDiv => {
                let b = pop_float!();
                let a = pop_float!();
                push!(WideValue::Float(a / b));
            }
            Insn::FNeg => {
                let a = pop_float!();
                push!(WideValue::Float(-a));
            }
            Insn::DAdd => {
                let b = pop_double!();
                let a = pop_double!();
                push!(WideValue::Double(a + b));
            }
            Insn::DSub => {
                let b = pop_double!();
                let a = pop_double!();
                push!(WideValue::Double(a - b));
            }
            Insn::DMul => {
                let b = pop_double!();
                let a = pop_double!();
                push!(WideValue::Double(a * b));
            }
            Insn::DDiv => {
                let b = pop_double!();
                let a = pop_double!();
                push!(WideValue::Double(a / b));
            }
            Insn::DRem => {
                let b = pop_double!();
                let a = pop_double!();
                // JVMS `drem` is the IEEE 754 remainder operation, which is
                // exactly Rust's `%` for floats (fmod): NaN for a zero
                // divisor and for any NaN operand.
                push!(WideValue::Double(a % b));
            }
            Insn::DNeg => {
                let a = pop_double!();
                push!(WideValue::Double(-a));
            }
            Insn::I2L => {
                let a = pop_int!();
                push!(WideValue::Long(i64::from(a)));
            }
            Insn::I2F => {
                let a = pop_int!();
                push!(WideValue::Float(a as f32));
            }
            Insn::I2D => {
                let a = pop_int!();
                push!(WideValue::Double(f64::from(a)));
            }
            Insn::L2I => {
                let a = pop_long!();
                push!(WideValue::Int(a as i32));
            }
            Insn::L2F => {
                let a = pop_long!();
                push!(WideValue::Float(a as f32));
            }
            Insn::L2D => {
                let a = pop_long!();
                push!(WideValue::Double(a as f64));
            }
            Insn::F2I => {
                let a = pop_float!();
                // JVMS f2i: NaN → 0, out-of-range saturates — `as` matches.
                push!(WideValue::Int(a as i32));
            }
            Insn::F2L => {
                let a = pop_float!();
                push!(WideValue::Long(a as i64));
            }
            Insn::F2D => {
                let a = pop_float!();
                push!(WideValue::Double(f64::from(a)));
            }
            Insn::D2I => {
                let a = pop_double!();
                push!(WideValue::Int(a as i32));
            }
            Insn::D2L => {
                let a = pop_double!();
                push!(WideValue::Long(a as i64));
            }
            Insn::D2F => {
                let a = pop_double!();
                push!(WideValue::Float(a as f32));
            }
            Insn::FCmpL | Insn::FCmpG => {
                let b = pop_float!();
                let a = pop_float!();
                let v = if a.is_nan() || b.is_nan() {
                    if matches!(insn, Insn::FCmpL) {
                        -1
                    } else {
                        1
                    }
                } else if a < b {
                    -1
                } else if a > b {
                    1
                } else {
                    0
                };
                push!(WideValue::Int(v));
            }
            Insn::DCmpL | Insn::DCmpG => {
                let b = pop_double!();
                let a = pop_double!();
                let v = if a.is_nan() || b.is_nan() {
                    if matches!(insn, Insn::DCmpL) {
                        -1
                    } else {
                        1
                    }
                } else if a < b {
                    -1
                } else if a > b {
                    1
                } else {
                    0
                };
                push!(WideValue::Int(v));
            }
            Insn::LCmp => {
                let b = pop_long!();
                let a = pop_long!();
                let v = if a < b {
                    -1
                } else if a > b {
                    1
                } else {
                    0
                };
                push!(WideValue::Int(v));
            }
            Insn::If { op, target } => {
                let a = pop_int!();
                let taken = match op {
                    CmpOp::Eq => a == 0,
                    CmpOp::Ne => a != 0,
                    CmpOp::Lt => a < 0,
                    CmpOp::Ge => a >= 0,
                    CmpOp::Gt => a > 0,
                    CmpOp::Le => a <= 0,
                };
                if taken {
                    next = *target;
                }
            }
            Insn::IfICmp { op, target } => {
                let b = pop_int!();
                let a = pop_int!();
                let taken = match op {
                    CmpOp::Eq => a == b,
                    CmpOp::Ne => a != b,
                    CmpOp::Lt => a < b,
                    CmpOp::Ge => a >= b,
                    CmpOp::Gt => a > b,
                    CmpOp::Le => a <= b,
                };
                if taken {
                    next = *target;
                }
            }
            Insn::IfACmp { op, target } => {
                let b = pop!();
                let a = pop!();
                if !a.is_ref_kind() || !b.is_ref_kind() {
                    return Err(VmError::TypeMismatch("if_acmp on non-reference operand"));
                }
                let (a_handle, b_handle) = (handle_of(&a), handle_of(&b));
                let (a_null, b_null) = (a_handle == 0, b_handle == 0);
                let equal = if a_null || b_null {
                    a_null && b_null
                } else {
                    match (&a, &b) {
                        (WideValue::Ref(x), WideValue::Ref(y)) => x == y,
                        (WideValue::Str(x), WideValue::Str(y)) => x == y,
                        // Mixed formats are distinct references unless both
                        // are the null handle.
                        _ => false,
                    }
                };
                let taken = match op {
                    CmpOp::Eq => equal,
                    _ => !equal,
                };
                if taken {
                    next = *target;
                }
            }
            Insn::IfNull { target, non_null } => {
                let a = pop!();
                if !a.is_ref_kind() {
                    return Err(VmError::TypeMismatch("ifnull on non-reference operand"));
                }
                let is_null = handle_of(&a) == 0 && !matches!(a, WideValue::Str(_));
                if is_null != *non_null {
                    next = *target;
                }
            }
            Insn::TableSwitch {
                min,
                targets,
                default,
            } => {
                let key = pop_int!();
                let index = i64::from(key) - i64::from(*min);
                next = if index >= 0 && (index as usize) < targets.len() {
                    targets[index as usize]
                } else {
                    *default
                };
            }
            Insn::LookupSwitch {
                keys,
                targets,
                default,
            } => {
                let key = pop_int!();
                next = match keys.binary_search(&key) {
                    Ok(position) => targets[position],
                    Err(_) => *default,
                };
            }
            Insn::GetField(field) => {
                let receiver = pop!();
                if !receiver.is_ref_kind() {
                    return Err(VmError::TypeMismatch("getfield on non-reference receiver"));
                }
                let value = host.get_mod_field_wide(field)?;
                if value.ty() != field.value_type {
                    return Err(VmError::HostError(
                        "mod field read returned a value of the wrong kind".into(),
                    ));
                }
                push!(value);
            }
            Insn::PutField(field) => {
                let value = pop!();
                if value.ty() != field.value_type {
                    return Err(VmError::TypeMismatch("putfield value kind"));
                }
                let receiver = pop!();
                if !receiver.is_ref_kind() {
                    return Err(VmError::TypeMismatch("putfield on non-reference receiver"));
                }
                host.set_mod_field_wide(field, value)?;
            }
            Insn::GetStatic(field) => {
                let value = host.get_mod_field_wide(field)?;
                if value.ty() != field.value_type {
                    return Err(VmError::HostError(
                        "mod field read returned a value of the wrong kind".into(),
                    ));
                }
                push!(value);
            }
            Insn::PutStatic(field) => {
                let value = pop!();
                if value.ty() != field.value_type {
                    return Err(VmError::TypeMismatch("putstatic value kind"));
                }
                host.set_mod_field_wide(field, value)?;
            }
            Insn::Invoke(kind) => {
                let sig = kind.signature();
                let nargs = sig.params.len() + usize::from(sig.receiver.is_some());
                if stack.len() < nargs {
                    return Err(VmError::StackUnderflow);
                }
                let popped = stack.split_off(stack.len() - nargs);
                let mut narrow_args = Vec::with_capacity(nargs);
                for value in &popped {
                    slots = slots.saturating_sub(value.ty().slot_width());
                    narrow_args.push(value.to_narrow()?);
                }
                reject_arena_escape(
                    host.accepts_arena_handles(),
                    &popped,
                    &format!("{kind:?}"),
                )?;
                let result = host.call(*kind, &narrow_args)?;
                if let Some(WideValue::Ref(handle)) = result.as_ref().map(VmValue::to_wide) {
                    if is_arena_handle(handle) {
                        return Err(VmError::HostError(
                            "host returned a forged arena handle".into(),
                        ));
                    }
                }
                match (sig.result, result) {
                    (Some(expected), Some(v)) if v.ty() == expected => push!(v.to_wide()),
                    (Some(_), Some(_)) => {
                        return Err(VmError::HostError(
                            "host returned a value of the wrong kind".into(),
                        ))
                    }
                    (Some(_), None) => {
                        return Err(VmError::HostError(
                            "host returned no value for a call that needs one".into(),
                        ))
                    }
                    (None, Some(_)) => {
                        return Err(VmError::HostError(
                            "host returned a value for a void call".into(),
                        ))
                    }
                    (None, None) => {}
                }
            }
            Insn::InvokeMod(kind) => {
                let sig = kind.signature();
                let nargs = sig.elem_pops();
                if stack.len() < nargs {
                    return Err(VmError::StackUnderflow);
                }
                let call_args = stack.split_off(stack.len() - nargs);
                let expected = sig.popped_types();
                for (value, want) in call_args.iter().zip(expected.iter()) {
                    slots = slots.saturating_sub(value.ty().slot_width());
                    if value.ty() != *want {
                        return Err(VmError::TypeMismatch("host call argument kind"));
                    }
                }
                reject_arena_escape(
                    host.accepts_arena_handles(),
                    &call_args,
                    &format!("{kind:?}"),
                )?;
                let result = host.call_wide(*kind, &call_args)?;
                if let Some(WideValue::Ref(handle)) = result.as_ref() {
                    if is_arena_handle(*handle) {
                        return Err(VmError::HostError(
                            "host returned a forged arena handle".into(),
                        ));
                    }
                }
                match (sig.result, result) {
                    (Some(expected), Some(v)) if v.ty() == expected => push!(v),
                    (Some(_), Some(_)) => {
                        return Err(VmError::HostError(
                            "host returned a value of the wrong kind".into(),
                        ))
                    }
                    (Some(_), None) => {
                        return Err(VmError::HostError(
                            "host returned no value for a call that needs one".into(),
                        ))
                    }
                    (None, Some(_)) => {
                        return Err(VmError::HostError(
                            "host returned a value for a void call".into(),
                        ))
                    }
                    (None, None) => {}
                }
            }
            Insn::IShl => {
                let distance = pop_int!();
                let value = pop_int!();
                push!(WideValue::Int(value.wrapping_shl((distance & 0x1F) as u32)));
            }
            Insn::IShr => {
                let distance = pop_int!();
                let value = pop_int!();
                push!(WideValue::Int(
                    value.wrapping_shr((distance & 0x1F) as u32)
                ));
            }
            Insn::IUShr => {
                let distance = pop_int!();
                let value = pop_int!();
                push!(WideValue::Int(
                    ((value as u32) >> ((distance & 0x1F) as u32)) as i32
                ));
            }
            Insn::IAnd => {
                let right = pop_int!();
                let left = pop_int!();
                push!(WideValue::Int(left & right));
            }
            Insn::IOr => {
                let right = pop_int!();
                let left = pop_int!();
                push!(WideValue::Int(left | right));
            }
            Insn::IXor => {
                let right = pop_int!();
                let left = pop_int!();
                push!(WideValue::Int(left ^ right));
            }
            Insn::FRem => {
                let divisor = pop_float!();
                let value = pop_float!();
                // JVMS `frem` is the IEEE remainder (`fmod`), which is what
                // Rust's `%` on `f32` computes.
                push!(WideValue::Float(value % divisor));
            }
            Insn::I2B => {
                let value = pop_int!();
                push!(WideValue::Int(i32::from(value as i8)));
            }
            Insn::I2C => {
                let value = pop_int!();
                push!(WideValue::Int(i32::from(value as u16)));
            }
            Insn::I2S => {
                let value = pop_int!();
                push!(WideValue::Int(i32::from(value as i16)));
            }
            Insn::DupX1 => {
                dup_x(&mut stack, DupX::X1)?;
                slots = wide_value_slots(&stack);
            }
            Insn::DupX2 => {
                dup_x(&mut stack, DupX::X2)?;
                slots = wide_value_slots(&stack);
            }
            Insn::Dup2X1 => {
                dup_x(&mut stack, DupX::Dup2X1)?;
                slots = wide_value_slots(&stack);
            }
            Insn::Dup2X2 => {
                dup_x(&mut stack, DupX::Dup2X2)?;
                slots = wide_value_slots(&stack);
            }
            Insn::NewObject { class } => {
                let handle = arena.alloc_object(class)?;
                push!(WideValue::Ref(handle));
            }
            Insn::InvokeInit {
                class,
                descriptor,
                params,
            } => {
                let mut call_args: Vec<WideValue> = Vec::with_capacity(params.len());
                for want in params.iter().rev() {
                    let value = pop!();
                    if value.ty() != *want {
                        return Err(VmError::TypeMismatch("constructor argument kind"));
                    }
                    call_args.push(value);
                }
                call_args.reverse();
                let receiver = pop!();
                let WideValue::Ref(handle) = receiver else {
                    return Err(VmError::TypeMismatch(
                        "invokespecial <init> receiver is not an arena object",
                    ));
                };
                let init_payload: Option<ArenaPayload> = match class.as_str() {
                    "java/util/ArrayList" | "java/util/LinkedList" => {
                        let static_cls = if class == "java/util/ArrayList" {
                            "java/util/ArrayList"
                        } else {
                            "java/util/LinkedList"
                        };
                        let items = if descriptor == "(Ljava/util/Collection;)V" {
                            extract_collection_items(&call_args[0], arena)?
                        } else {
                            Vec::new()
                        };
                        if items.len() > MAX_ARENA_ARRAY_LEN {
                            return Err(VmError::ArenaExhausted("arena list element cap"));
                        }
                        Some(ArenaPayload::List {
                            class: static_cls,
                            items,
                        })
                    }
                    "java/util/HashMap" | "java/util/LinkedHashMap" => {
                        let static_cls = if class == "java/util/HashMap" {
                            "java/util/HashMap"
                        } else {
                            "java/util/LinkedHashMap"
                        };
                        let entries = if descriptor == "(Ljava/util/Map;)V" {
                            extract_map_entries(&call_args[0], arena)?
                        } else {
                            Vec::new()
                        };
                        if entries.len() > MAX_ARENA_ARRAY_LEN {
                            return Err(VmError::ArenaExhausted("arena map entry cap"));
                        }
                        Some(ArenaPayload::Map {
                            class: static_cls,
                            entries,
                        })
                    }
                    "java/util/HashSet" | "java/util/LinkedHashSet" => {
                        let static_cls = if class == "java/util/HashSet" {
                            "java/util/HashSet"
                        } else {
                            "java/util/LinkedHashSet"
                        };
                        let mut items = Vec::new();
                        if descriptor == "(Ljava/util/Collection;)V" {
                            for elem in extract_collection_items(&call_args[0], arena)? {
                                if !items.iter().any(|x| wide_values_equal(x, &elem, arena)) {
                                    if items.len() >= MAX_ARENA_ARRAY_LEN {
                                        return Err(VmError::ArenaExhausted(
                                            "arena set element cap",
                                        ));
                                    }
                                    items.push(elem);
                                }
                            }
                        }
                        Some(ArenaPayload::Set {
                            class: static_cls,
                            items,
                        })
                    }
                    "java/lang/StringBuilder" => {
                        let buf = if descriptor == "(Ljava/lang/String;)V"
                            || descriptor == "(Ljava/lang/CharSequence;)V"
                        {
                            extract_char_sequence(&call_args[0], arena)?
                        } else {
                            String::new()
                        };
                        if buf.len() > MAX_STRING_LEN {
                            return Err(VmError::StringTooLong {
                                len: buf.len(),
                                max: MAX_STRING_LEN,
                            });
                        }
                        Some(ArenaPayload::StringBuilder { buf })
                    }
                    "org/spongepowered/asm/mixin/injection/callback/CallbackInfo" => {
                        let id = match call_args.first() {
                            Some(WideValue::Str(s)) => s.clone(),
                            _ => String::new(),
                        };
                        let cancellable = matches!(call_args.get(1), Some(WideValue::Int(v)) if *v != 0);
                        Some(ArenaPayload::CallbackInfo {
                            class: "org/spongepowered/asm/mixin/injection/callback/CallbackInfo",
                            id,
                            cancellable,
                            cancelled: false,
                            has_return_value: false,
                            return_value: None,
                        })
                    }
                    "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable" => {
                        let id = match call_args.first() {
                            Some(WideValue::Str(s)) => s.clone(),
                            _ => String::new(),
                        };
                        let cancellable = matches!(call_args.get(1), Some(WideValue::Int(v)) if *v != 0);
                        let (has_return_value, return_value) = match call_args.get(2) {
                            Some(v) => (true, Some(v.clone())),
                            None => (false, None),
                        };
                        Some(ArenaPayload::CallbackInfo {
                            class: "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
                            id,
                            cancellable,
                            cancelled: false,
                            has_return_value,
                            return_value,
                        })
                    }
                    _ => None,
                };
                match arena.get_mut(handle) {
                    Some(slot) => {
                        let matches_cls = matches!(
                            slot,
                            ArenaPayload::Object { class: allocated, .. }
                                if allocated.as_str() == class.as_str()
                        );
                        if !matches_cls {
                            return Err(VmError::TypeMismatch(
                                "constructor class does not match the allocation",
                            ));
                        }
                        if let Some(payload) = init_payload {
                            *slot = payload;
                        } else if let ArenaPayload::Object {
                            descriptor: slot_descriptor,
                            args,
                            ..
                        } = slot
                        {
                            *slot_descriptor = Some(descriptor.clone());
                            *args = call_args;
                        }
                    }
                    None => {
                        return Err(VmError::TypeMismatch(
                            "invokespecial <init> receiver is not an arena object",
                        ))
                    }
                }
            }
            Insn::InvokeSuperInit => {
                let receiver = pop!();
                match receiver {
                    WideValue::Ref(handle) if handle != 0 => {}
                    _ => {
                        return Err(VmError::TypeMismatch(
                            "invokespecial Object/Record.<init> requires non-null receiver",
                        ))
                    }
                }
            }
            Insn::InvokeEnumInit => {
                let ordinal = pop_int!();
                let WideValue::Str(name) = pop!() else {
                    return Err(VmError::TypeMismatch("Enum.<init> name must be String"));
                };
                let receiver = pop!();
                let WideValue::Ref(handle) = receiver else {
                    return Err(VmError::TypeMismatch(
                        "invokespecial Enum.<init> requires non-null receiver",
                    ));
                };
                if handle == 0 {
                    return Err(VmError::TypeMismatch(
                        "invokespecial Enum.<init> requires non-null receiver",
                    ));
                }
                if is_arena_handle(handle) {
                    if let Some(slot) = arena.get_mut(handle) {
                        let enum_cls = slot
                            .class()
                            .unwrap_or(method.class_name.as_str())
                            .to_string();
                        *slot = ArenaPayload::EnumInstance {
                            class: enum_cls,
                            name,
                            ordinal,
                        };
                    }
                }
            }
            Insn::AThrow => {
                let exn = stack.pop().ok_or(VmError::StackUnderflow)?;
                if !exn.is_ref_kind() || matches!(exn, WideValue::Ref(0)) {
                    return Err(VmError::TypeMismatch("athrow requires non-null Throwable"));
                }
                let extra = (method.class_name.as_str(), method.super_class.as_deref());
                let exn_cls = resolve_runtime_class(&exn, arena, host)
                    .map(Cow::into_owned)
                    .unwrap_or_else(|| "<unknown-throwable>".to_string());
                let mut matched_handler: Option<usize> = None;
                for h in &method.exception_handlers {
                    if pc >= h.start_idx && pc < h.end_idx {
                        let catches = match h.catch_type.as_deref() {
                            None => true,
                            Some(catch_cls) => shim_surface().is_assignable_with_extra(
                                &exn_cls,
                                catch_cls,
                                Some(extra),
                            ),
                        };
                        if catches {
                            matched_handler = Some(h.handler_idx);
                            break;
                        }
                    }
                }
                if let Some(handler_pc) = matched_handler {
                    stack.clear();
                    slots = 0;
                    push!(exn);
                    pc = handler_pc;
                    continue;
                }
                let message = extract_throwable_message(&exn, arena);
                return Err(VmError::UncaughtException {
                    class: exn_cls,
                    message,
                });
            }
            Insn::NewArray {
                kind,
                element_class,
            } => {
                let count = pop_int!();
                if count < 0 {
                    return Err(VmError::TypeMismatch("negative array length"));
                }
                let handle = arena.alloc_array(*kind, element_class.clone(), count as usize)?;
                push!(WideValue::Ref(handle));
            }
            Insn::CheckCast { target } => {
                let value = pop!();
                if !value.is_ref_kind() {
                    return Err(VmError::TypeMismatch("checkcast on non-reference value"));
                }
                if matches!(value, WideValue::Ref(0)) {
                    push!(value);
                } else if target == "java/lang/Object" {
                    push!(value);
                } else {
                    let extra = (method.class_name.as_str(), method.super_class.as_deref());
                    let actual = resolve_runtime_class(&value, arena, host);
                    match actual {
                        Some(actual_cls)
                            if shim_surface().is_assignable_with_extra(
                                actual_cls.as_ref(),
                                target,
                                Some(extra),
                            ) =>
                        {
                            push!(value);
                        }
                        Some(actual_cls) => {
                            return Err(VmError::ClassCastFailed {
                                actual: actual_cls.into_owned(),
                                expected: target.clone(),
                            })
                        }
                        None => {
                            return Err(VmError::ClassCastFailed {
                                actual: "<unknown-host-ref>".to_string(),
                                expected: target.clone(),
                            })
                        }
                    }
                }
            }
            Insn::InstanceOf { target } => {
                let value = pop!();
                if !value.is_ref_kind() {
                    return Err(VmError::TypeMismatch("instanceof on non-reference value"));
                }
                let matches_target = if matches!(value, WideValue::Ref(0)) {
                    false
                } else if target == "java/lang/Object" {
                    true
                } else {
                    let extra = (method.class_name.as_str(), method.super_class.as_deref());
                    match resolve_runtime_class(&value, arena, host) {
                        Some(actual_cls) => shim_surface().is_assignable_with_extra(
                            actual_cls.as_ref(),
                            target,
                            Some(extra),
                        ),
                        None => false,
                    }
                };
                push!(WideValue::Int(i32::from(matches_target)));
            }
            Insn::StringConcat {
                recipe,
                static_constants,
                params,
            } => {
                let mut dyn_args: Vec<WideValue> = Vec::with_capacity(params.len());
                for _ in params.iter().rev() {
                    dyn_args.push(pop!());
                }
                dyn_args.reverse();
                let mut formatted = Vec::with_capacity(params.len());
                for (&kind, val) in params.iter().zip(dyn_args.iter()) {
                    formatted.push(format_concat_value(kind, val, arena, host)?);
                }
                let mut out = String::new();
                let mut dyn_i = 0usize;
                let mut stat_i = 0usize;
                for ch in recipe.chars() {
                    match ch {
                        '\u{0001}' => {
                            let piece = formatted
                                .get(dyn_i)
                                .ok_or(VmError::Malformed("concat dynamic arg index"))?;
                            dyn_i += 1;
                            if out.len().saturating_add(piece.len()) > MAX_STRING_LEN {
                                return Err(VmError::StringTooLong {
                                    len: out.len().saturating_add(piece.len()),
                                    max: MAX_STRING_LEN,
                                });
                            }
                            out.push_str(piece);
                        }
                        '\u{0002}' => {
                            let piece = static_constants
                                .get(stat_i)
                                .ok_or(VmError::Malformed("concat static arg index"))?;
                            stat_i += 1;
                            if out.len().saturating_add(piece.len()) > MAX_STRING_LEN {
                                return Err(VmError::StringTooLong {
                                    len: out.len().saturating_add(piece.len()),
                                    max: MAX_STRING_LEN,
                                });
                            }
                            out.push_str(piece);
                        }
                        other => {
                            if out.len().saturating_add(other.len_utf8()) > MAX_STRING_LEN {
                                return Err(VmError::StringTooLong {
                                    len: out.len().saturating_add(other.len_utf8()),
                                    max: MAX_STRING_LEN,
                                });
                            }
                            out.push(other);
                        }
                    }
                }
                push!(WideValue::Str(out));
            }
            Insn::RecordObjectMethod {
                op,
                record_class,
                fields,
            } => match op {
                RecordMethodOp::ToString => {
                    let receiver = pop!();
                    if !receiver.is_ref_kind() {
                        return Err(VmError::TypeMismatch(
                            "record toString on non-reference receiver",
                        ));
                    }
                    let simple = record_class
                        .rsplit('/')
                        .next()
                        .unwrap_or(record_class.as_str());
                    let mut out = format!("{simple}[");
                    for (idx, (fname, fdesc, ftype)) in fields.iter().enumerate() {
                        if idx > 0 {
                            out.push_str(", ");
                        }
                        let field_ref = ModFieldRef {
                            class: record_class.clone(),
                            name: fname.clone(),
                            descriptor: fdesc.clone(),
                            value_type: *ftype,
                        };
                        let val = host.get_mod_field_wide(&field_ref)?;
                        let part = match &val {
                            WideValue::Int(v) => v.to_string(),
                            WideValue::Long(v) => v.to_string(),
                            WideValue::Float(v) => format_java_float(*v),
                            WideValue::Double(v) => format_java_double(*v),
                            WideValue::Str(s) => s.clone(),
                            WideValue::Ref(0) => "null".to_string(),
                            WideValue::Ref(h) => format!("ref@{h:x}"),
                        };
                        let addition = format!("{fname}={part}");
                        if out.len().saturating_add(addition.len()) + 1 > MAX_STRING_LEN {
                            return Err(VmError::StringTooLong {
                                len: out.len().saturating_add(addition.len()) + 1,
                                max: MAX_STRING_LEN,
                            });
                        }
                        out.push_str(&addition);
                    }
                    out.push(']');
                    push!(WideValue::Str(out));
                }
                RecordMethodOp::HashCode => {
                    let receiver = pop!();
                    if !receiver.is_ref_kind() {
                        return Err(VmError::TypeMismatch(
                            "record hashCode on non-reference receiver",
                        ));
                    }
                    let mut acc: i32 = 0;
                    for (fname, fdesc, ftype) in fields {
                        let field_ref = ModFieldRef {
                            class: record_class.clone(),
                            name: fname.clone(),
                            descriptor: fdesc.clone(),
                            value_type: *ftype,
                        };
                        let val = host.get_mod_field_wide(&field_ref)?;
                        let h: i32 = match val {
                            WideValue::Int(v) => v,
                            WideValue::Long(v) => (v ^ (v >> 32)) as i32,
                            WideValue::Float(v) => v.to_bits() as i32,
                            WideValue::Double(v) => {
                                let b = v.to_bits();
                                (b ^ (b >> 32)) as i32
                            }
                            WideValue::Str(s) => s
                                .encode_utf16()
                                .fold(0i32, |a, u| a.wrapping_mul(31).wrapping_add(i32::from(u))),
                            WideValue::Ref(r) => r as i32,
                        };
                        acc = acc.wrapping_mul(31).wrapping_add(h);
                    }
                    push!(WideValue::Int(acc));
                }
                RecordMethodOp::Equals => {
                    let other = pop!();
                    let receiver = pop!();
                    if !receiver.is_ref_kind() || !other.is_ref_kind() {
                        return Err(VmError::TypeMismatch(
                            "record equals on non-reference operand",
                        ));
                    }
                    let eq = handle_of(&receiver) == handle_of(&other);
                    push!(WideValue::Int(i32::from(eq)));
                }
            },
            Insn::MakeLambda {
                sam_interface,
                sam_method,
                impl_owner,
                impl_name,
                impl_descriptor,
                impl_is_static,
                capture_types,
            } => {
                let mut captures: Vec<WideValue> = Vec::with_capacity(capture_types.len());
                for want in capture_types.iter().rev() {
                    let val = pop!();
                    if val.ty() != *want && !(val.is_ref_kind() && *want == WideType::Ref) {
                        return Err(VmError::TypeMismatch("lambda capture argument kind"));
                    }
                    captures.push(val);
                }
                captures.reverse();
                let handle = arena.alloc_lambda(
                    sam_interface.clone(),
                    sam_method.clone(),
                    impl_owner.clone(),
                    impl_name.clone(),
                    impl_descriptor.clone(),
                    *impl_is_static,
                    captures,
                )?;
                push!(WideValue::Ref(handle));
            }
            Insn::InvokeSam {
                interface,
                method: sam_method_name,
                params,
                result,
            } => {
                let mut call_args: Vec<WideValue> = Vec::with_capacity(params.len());
                for want in params.iter().rev() {
                    let val = pop!();
                    if val.ty() != *want && !(val.is_ref_kind() && *want == WideType::Ref) {
                        return Err(VmError::TypeMismatch("SAM call argument kind"));
                    }
                    call_args.push(val);
                }
                call_args.reverse();
                let receiver = pop!();
                let out_val = invoke_arena_lambda(
                    &receiver,
                    Some((interface.as_str(), sam_method_name.as_str())),
                    &call_args,
                    method,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )?;
                match (result, out_val) {
                    (Some(expected), Some(v))
                        if v.ty() == *expected
                            || (v.is_ref_kind() && *expected == WideType::Ref) =>
                    {
                        push!(v)
                    }
                    (Some(_), Some(_)) => {
                        return Err(VmError::TypeMismatch("lambda return value kind"))
                    }
                    (Some(_), None) => {
                        return Err(VmError::TypeMismatch("lambda returned void for value SAM"))
                    }
                    (None, _) => {}
                }
            }
            Insn::PureJdkCall(op) => {
                execute_pure_jdk_op(
                    *op,
                    &mut stack,
                    &mut slots,
                    method.max_stack,
                    method,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )?;
            }
            Insn::LdcClass(cls) => {
                let h = arena.intern_class_token(cls)?;
                push!(WideValue::Ref(h));
            }
            Insn::PureConst(kind) => {
                let h = match kind {
                    PureConstKind::BooleanTrue => {
                        arena.alloc_boxed("java/lang/Boolean", WideValue::Int(1))?
                    }
                    PureConstKind::BooleanFalse => {
                        arena.alloc_boxed("java/lang/Boolean", WideValue::Int(0))?
                    }
                    PureConstKind::LocaleRoot => arena.alloc_const_token("java/util/Locale", "ROOT")?,
                    PureConstKind::KotlinUnit => arena.alloc_const_token("kotlin/Unit", "INSTANCE")?,
                    PureConstKind::EmptyList => arena.alloc_list("java/util/List", Vec::new())?,
                    PureConstKind::EmptySet => arena.alloc_set("java/util/Set", Vec::new())?,
                    PureConstKind::EmptyMap => arena.alloc_map("java/util/Map", Vec::new())?,
                    PureConstKind::CodecPrimitive(prim) => arena.alloc_codec(
                        "com/mojang/serialization/codecs/PrimitiveCodec",
                        CodecDescriptor::Primitive(prim),
                    )?,
                    PureConstKind::Log4jLevel(lvl) => {
                        arena.alloc_const_token("org/apache/logging/log4j/Level", lvl)?
                    }
                };
                push!(WideValue::Ref(h));
            }
            Insn::ReadVec3Coord(axis) => {
                let WideValue::Ref(h) = pop!() else {
                    return Err(VmError::TypeMismatch("Vec3 coord read on non-reference"));
                };
                match arena.get(h) {
                    Some(ArenaPayload::Object { class, args, .. })
                        if class == "net/minecraft/world/phys/Vec3" =>
                    {
                        match args.get(usize::from(*axis)) {
                            Some(WideValue::Double(d)) => push!(WideValue::Double(*d)),
                            _ => {
                                return Err(VmError::TypeMismatch(
                                    "Vec3 arena object missing double coordinate",
                                ))
                            }
                        }
                    }
                    _ => {
                        return Err(VmError::TypeMismatch(
                            "Vec3 coord read requires an initialized arena Vec3",
                        ))
                    }
                }
            }
            Insn::ReadAabbCoord(axis) => {
                let WideValue::Ref(h) = pop!() else {
                    return Err(VmError::TypeMismatch("AABB coord read on non-reference"));
                };
                match arena.get(h) {
                    Some(ArenaPayload::Object { class, args, .. })
                        if class == "net/minecraft/world/phys/AABB" =>
                    {
                        match args.get(usize::from(*axis)) {
                            Some(WideValue::Double(d)) => push!(WideValue::Double(*d)),
                            _ => {
                                return Err(VmError::TypeMismatch(
                                    "AABB arena object missing double coordinate",
                                ))
                            }
                        }
                    }
                    _ => {
                        return Err(VmError::TypeMismatch(
                            "AABB coord read requires an initialized arena AABB",
                        ))
                    }
                }
            }
            Insn::ArrayLength => {
                let handle = pop_array_handle!();
                match arena.get(handle) {
                    Some(ArenaPayload::Array { elements, .. }) => {
                        push!(WideValue::Int(elements.len() as i32))
                    }
                    _ => return Err(VmError::TypeMismatch("arraylength on a non-array")),
                }
            }
            Insn::ArrayLoad(kind) => {
                let index = pop_int!();
                let handle = pop_array_handle!();
                let elements = match arena.get(handle) {
                    Some(ArenaPayload::Array {
                        kind: allocated,
                        elements,
                        ..
                    }) if allocated == kind
                        || (*allocated == ArrayKind::Boolean && *kind == ArrayKind::Byte) =>
                    {
                        elements
                    }
                    Some(ArenaPayload::Array { .. }) => {
                        return Err(VmError::TypeMismatch("array element kind"))
                    }
                    _ => return Err(VmError::TypeMismatch("*aload on a non-array")),
                };
                let element = array_element(elements, index)?;
                push!(element);
            }
            Insn::ArrayStore(kind) => {
                let value = pop!();
                let index = pop_int!();
                let handle = pop_array_handle!();
                let (allocated_kind, elements) = match arena.get_mut(handle) {
                    Some(ArenaPayload::Array {
                        kind: allocated,
                        elements,
                        ..
                    }) if *allocated == *kind
                        || (*allocated == ArrayKind::Boolean && *kind == ArrayKind::Byte) =>
                    {
                        (*allocated, elements)
                    }
                    Some(ArenaPayload::Array { .. }) => {
                        return Err(VmError::TypeMismatch("array element kind"))
                    }
                    _ => return Err(VmError::TypeMismatch("*astore on a non-array")),
                };
                let coerced = allocated_kind.coerce(&value)?;
                let slot = array_index(elements.len(), index)?;
                elements[slot] = coerced;
            }
            Insn::Return => {
                return Ok(None);
            }
            Insn::IReturn => {
                let v = stack.pop().ok_or(VmError::StackUnderflow)?;
                if v.ty() != WideType::Int {
                    return Err(VmError::TypeMismatch("ireturn of non-Int value"));
                }
                return Ok(Some(v));
            }
            Insn::FReturn => {
                let v = stack.pop().ok_or(VmError::StackUnderflow)?;
                if v.ty() != WideType::Float {
                    return Err(VmError::TypeMismatch("freturn of non-Float value"));
                }
                return Ok(Some(v));
            }
            Insn::LReturn => {
                let v = stack.pop().ok_or(VmError::StackUnderflow)?;
                if v.ty() != WideType::Long {
                    return Err(VmError::TypeMismatch("lreturn of non-Long value"));
                }
                return Ok(Some(v));
            }
            Insn::DReturn => {
                let v = stack.pop().ok_or(VmError::StackUnderflow)?;
                if v.ty() != WideType::Double {
                    return Err(VmError::TypeMismatch("dreturn of non-Double value"));
                }
                return Ok(Some(v));
            }
            Insn::AReturn => {
                let v = stack.pop().ok_or(VmError::StackUnderflow)?;
                if !v.is_ref_kind() {
                    return Err(VmError::TypeMismatch("areturn of non-reference value"));
                }
                return Ok(Some(v));
            }
            Insn::Goto { target } => {
                next = *target;
            }
        }
        pc = next;
    }
}

/// Total JVMS slot width of one operand-stack slice.
fn wide_value_slots(values: &[WideValue]) -> usize {
    values.iter().map(|value| value.ty().slot_width()).sum()
}

/// Start index of the topmost `slots` slots, or `None` when the stack does not
/// hold exactly that many slots at the top (which is what makes a
/// `dup*_x*` form selection sound without a full type inference).
fn slot_group_start(stack: &[WideValue], slots: usize) -> Option<usize> {
    let mut total = 0usize;
    for (index, value) in stack.iter().enumerate().rev() {
        total += value.ty().slot_width();
        if total == slots {
            return Some(index);
        }
        if total > slots {
            return None;
        }
    }
    None
}

/// One `dup*_x*` shuffle (JVMS §6.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DupX {
    /// `dup_x1`: 1 duplicated slot, 1 slot beneath.
    X1,
    /// `dup_x2`: 1 duplicated slot, 1 category-2 or 2 category-1 beneath.
    X2,
    /// `dup2_x1`: 2 duplicated slots, 1 category-1 slot beneath.
    Dup2X1,
    /// `dup2_x2`: 2 duplicated slots, 1 category-2 or 2 category-1 beneath.
    Dup2X2,
}

/// Apply one shuffle to `stack`, selecting the JVMS form from slot widths.
///
/// `dup*_x*` are defined as "insert a copy of the top block B below the block
/// C directly beneath it", so the result is always `B, C, B`. Selecting B by
/// slot count (1 or 2) and C by kind (exactly one category-1 slot for the
/// `*_x1` forms, one category-2 *or* two category-1 slots for the `*_x2`
/// forms) reproduces all eleven JVMS forms without a type inference.
fn dup_x(stack: &mut Vec<WideValue>, op: DupX) -> Result<(), VmError> {
    let dup_slots = match op {
        DupX::X1 | DupX::X2 => 1,
        DupX::Dup2X1 | DupX::Dup2X2 => 2,
    };
    let group = slot_group_start(stack, dup_slots).ok_or(VmError::StackUnderflow)?;
    if group == 0 {
        return Err(VmError::StackUnderflow);
    }
    let top: Vec<WideValue> = stack.split_off(group);
    let below = match op {
        DupX::X1 | DupX::Dup2X1 => {
            let last = stack.last().ok_or(VmError::StackUnderflow)?;
            if last.ty().slot_width() != 1 {
                return Err(VmError::TypeMismatch(
                    "dup_x1 below-value must be category 1",
                ));
            }
            let value = stack.pop().ok_or(VmError::StackUnderflow)?;
            vec![value]
        }
        DupX::X2 | DupX::Dup2X2 => {
            let last = stack.last().ok_or(VmError::StackUnderflow)?;
            if last.ty().slot_width() == 2 {
                let value = stack.pop().ok_or(VmError::StackUnderflow)?;
                vec![value]
            } else {
                if stack.len() < 2 {
                    return Err(VmError::StackUnderflow);
                }
                if stack[stack.len() - 2].ty().slot_width() != 1 {
                    return Err(VmError::TypeMismatch(
                        "dup_x2 below-values must be one category-2 or two category-1 values",
                    ));
                }
                let lower = stack.remove(stack.len() - 2);
                let upper = stack.pop().ok_or(VmError::StackUnderflow)?;
                vec![lower, upper]
            }
        }
    };
    stack.extend(top.iter().cloned());
    stack.extend(below);
    stack.extend(top);
    Ok(())
}

/// Refuse to hand a hook-local arena handle to a host call.
fn reject_arena_escape(accepts: bool, args: &[WideValue], call: &str) -> Result<(), VmError> {
    if accepts {
        return Ok(());
    }
    if args
        .iter()
        .any(|value| matches!(value, WideValue::Ref(handle) if is_arena_handle(*handle)))
    {
        return Err(VmError::ArenaHandleEscaped(call.to_string()));
    }
    Ok(())
}

/// Read one array element, bounds-checked exactly as the JVMS requires
/// (`ArrayIndexOutOfBoundsException` becomes a hard VM error here).
fn array_element(elements: &[WideValue], index: i32) -> Result<WideValue, VmError> {
    let slot = array_index(elements.len(), index)?;
    Ok(elements[slot].clone())
}

/// Bounds-check one array index against `length`.
fn array_index(length: usize, index: i32) -> Result<usize, VmError> {
    if index < 0 || index as usize >= length {
        return Err(VmError::TypeMismatch("array index out of bounds"));
    }
    Ok(index as usize)
}

/// The opaque handle of a reference-shaped value: `0` is `null`.
fn handle_of(value: &WideValue) -> u32 {
    match value {
        WideValue::Ref(handle) => *handle,
        // A string constant is a live reference; its handle is not
        // observable, so any non-zero marker will do for null tests.
        WideValue::Str(_) => 1,
        _ => 0,
    }
}

// ---------------------------------------------------------------------------
// Clean-room `.class` → WebAssembly MVP lowering
// ---------------------------------------------------------------------------

/// Options for [`emit_wasm_from_verified`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WasmEmitOptions {
    /// Export name of the lowered method (`megu_on_tick`,
    /// `megu_block_interact`, a hook entry point, ...). When
    /// [`Self::event_entry_trampoline`] is set, this names the trampoline and
    /// the lowered method itself stays private to the module.
    pub export_name: String,
    /// Emit `megu_abi_version() -> i32 { 1 }` and export it, which is what
    /// `megu-wasm-mod-runtime` requires before it will load a module.
    pub emit_abi_version_export: bool,
    /// Import module name for host calls (`megu_v1` by default — the
    /// runtime binds `env` and `megu_v1`).
    pub import_module: String,
    /// Host-import contract the emitted calls bind to
    /// ([`WasmImportAbi::Vm`] by default, which keeps historical output
    /// byte-identical).
    pub import_abi: WasmImportAbi,
    /// `true` when the lowered method is a JVM *instance* method, so local
    /// slot 0 is `this` and the descriptor's parameters start at slot 1.
    ///
    /// The emitted function still takes exactly the descriptor's parameters
    /// (the JVM receiver is not a value the subset can materialize); this
    /// flag only aligns the JVM-slot → WASM-local map, without which
    /// `aload_1` in a `(L<event>;)V` handler would read an uninitialized
    /// local instead of the event argument.
    pub instance_method: bool,
    /// Emit the rev-3 `megu_on_event(hook_id: i32, ctx: i32) -> i32` entry
    /// trampoline around the lowered method and export it under
    /// [`Self::export_name`].
    ///
    /// Requires [`WasmImportAbi::Rev3`] and a `(L<event>;)V`-shaped method:
    /// the trampoline passes the ABI's `ctx` handle as the handler's single
    /// event parameter and returns the host's cancellation flag as the
    /// entry status (`EVENT_RESULT_CANCEL` = `1`) when the body changed it,
    /// `0` otherwise.
    pub event_entry_trampoline: bool,
}

impl Default for WasmEmitOptions {
    fn default() -> Self {
        Self {
            export_name: "megu_on_tick".to_string(),
            emit_abi_version_export: true,
            import_module: "megu_v1".to_string(),
            import_abi: WasmImportAbi::Vm,
            instance_method: false,
            event_entry_trampoline: false,
        }
    }
}

/// One emitted WebAssembly MVP module plus the facts a loader needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmittedWasmModule {
    /// The complete module bytes, starting with `\0asm\x01\x00\x00\x00`.
    pub wasm_bytes: Vec<u8>,
    /// Import names (`host_*`) the module requires, in index order.
    pub required_imports: Vec<String>,
    /// Export names in declaration order (`export_name` first).
    pub exported_functions: Vec<String>,
    /// The source method's `max_locals`.
    pub max_locals: u16,
}

/// WebAssembly MVP value types (0x7C..0x7F).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WasmKind {
    I32,
    I64,
    F32,
    F64,
}

impl WasmKind {
    fn byte(self) -> u8 {
        match self {
            Self::I32 => 0x7F,
            Self::I64 => 0x7E,
            Self::F32 => 0x7D,
            Self::F64 => 0x7C,
        }
    }

    /// The WASM shape of one JVM value kind: references and string
    /// handles travel as opaque `i32` handles.
    fn of(ty: WideType) -> Self {
        match ty {
            WideType::Int | WideType::Ref | WideType::Str => Self::I32,
            WideType::Long => Self::I64,
            WideType::Float => Self::F32,
            WideType::Double => Self::F64,
        }
    }
}

/// Unsigned LEB128.
fn push_u32_leb(out: &mut Vec<u8>, mut value: u32) {
    loop {
        let byte = (value & 0x7F) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
}

/// Signed LEB128 (used for `i32`/`i64` constants and all immediates that
/// the MVP encodes as `s32`/`s64`).
fn push_i64_leb(out: &mut Vec<u8>, mut value: i64) {
    loop {
        let byte = (value as u8) & 0x7F;
        value >>= 7;
        let sign = byte & 0x40 != 0;
        if (value == 0 && !sign) || (value == -1 && sign) {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
}

fn push_i32_leb(out: &mut Vec<u8>, value: i32) {
    push_i64_leb(out, i64::from(value));
}

/// One whole section: id, payload length, payload.
fn push_section(out: &mut Vec<u8>, id: u8, payload: &[u8]) {
    out.push(id);
    push_u32_leb(out, payload.len() as u32);
    out.extend_from_slice(payload);
}

/// A WASM `name` (length-prefixed UTF-8).
fn push_name(out: &mut Vec<u8>, name: &str) {
    push_u32_leb(out, name.len() as u32);
    out.extend_from_slice(name.as_bytes());
}

/// `CamelCase` → `snake_case`, used to derive an import name from a host
/// call's own variant name (`EntityGetPosX` → `entity_get_pos_x`).
fn snake_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    let mut previous_lower = false;
    for ch in name.chars() {
        if ch.is_ascii_uppercase() {
            if previous_lower {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
            previous_lower = false;
        } else {
            out.push(ch);
            previous_lower = ch.is_ascii_lowercase() || ch.is_ascii_digit();
        }
    }
    out
}

impl HostCallKind {
    /// Stable operator-facing name (the variant name).
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::PlayerGetHealth => "PlayerGetHealth",
            Self::PlayerSetHealth => "PlayerSetHealth",
            Self::PlayerSendMessage => "PlayerSendMessage",
            Self::PlayerGiveItem => "PlayerGiveItem",
            Self::LevelGetBlock => "LevelGetBlock",
            Self::LevelSetBlock => "LevelSetBlock",
            Self::EventGetDamage => "EventGetDamage",
            Self::EventSetDamage => "EventSetDamage",
            Self::EventCancel => "EventCancel",
            Self::EventGetPlayer => "EventGetPlayer",
            Self::EventGetEntity => "EventGetEntity",
            Self::EventGetLevel => "EventGetLevel",
            Self::EventGetPos => "EventGetPos",
            Self::EventGetBlockState => "EventGetBlockState",
            Self::EventGetServer => "EventGetServer",
            Self::EventGetDispatcher => "EventGetDispatcher",
            Self::EventIsCanceled => "EventIsCanceled",
            Self::EventSetCanceled => "EventSetCanceled",
            Self::MathMaxFloat => "MathMaxFloat",
            Self::MathMinFloat => "MathMinFloat",
            Self::MathClampFloat => "MathClampFloat",
        }
    }

    /// The WebAssembly host-import name of this call.
    pub fn import_name(&self) -> String {
        format!("host_{}", snake_case(self.as_str()))
    }
}

impl ModHostCall {
    /// Stable operator-facing name (the variant name).
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::EntityGetPosX => "EntityGetPosX",
            Self::EntityGetPosY => "EntityGetPosY",
            Self::EntityGetPosZ => "EntityGetPosZ",
            Self::EntityGetDeltaMovementY => "EntityGetDeltaMovementY",
            Self::EntitySetDeltaMovement => "EntitySetDeltaMovement",
            Self::EntityIsOnGround => "EntityIsOnGround",
            Self::EntityIsInWater => "EntityIsInWater",
            Self::EntityHurt => "EntityHurt",
            Self::EntityHeal => "EntityHeal",
            Self::EntityHasEffect => "EntityHasEffect",
            Self::EntityAddEffect => "EntityAddEffect",
            Self::EntityGetTypeId => "EntityGetTypeId",
            Self::ItemStackGetId => "ItemStackGetId",
            Self::ItemStackGetCount => "ItemStackGetCount",
            Self::ItemStackShrink => "ItemStackShrink",
            Self::ItemStackGrow => "ItemStackGrow",
            Self::ItemStackIsEmpty => "ItemStackIsEmpty",
            Self::ItemStackGetDamage => "ItemStackGetDamage",
            Self::ItemStackSetDamage => "ItemStackSetDamage",
            Self::ItemStackIsTag => "ItemStackIsTag",
            Self::BlockPosGetX => "BlockPosGetX",
            Self::BlockPosGetY => "BlockPosGetY",
            Self::BlockPosGetZ => "BlockPosGetZ",
            Self::BlockPosAbove => "BlockPosAbove",
            Self::BlockPosBelow => "BlockPosBelow",
            Self::BlockStateGetBlockId => "BlockStateGetBlockId",
            Self::BlockStateIsTag => "BlockStateIsTag",
            Self::BlockStateGetIntProperty => "BlockStateGetIntProperty",
            Self::LevelGetGameTime => "LevelGetGameTime",
            Self::LevelIsClientSide => "LevelIsClientSide",
            Self::LevelIsRaining => "LevelIsRaining",
            Self::LevelGetDimensionId => "LevelGetDimensionId",
            Self::LevelPlaySound => "LevelPlaySound",
            Self::LevelGetRandom => "LevelGetRandom",
            Self::RandomNextInt => "RandomNextInt",
            Self::RandomNextFloat => "RandomNextFloat",
            Self::RandomNextDouble => "RandomNextDouble",
            Self::ContainerGetSlotCount => "ContainerGetSlotCount",
            Self::ContainerGetItemCount => "ContainerGetItemCount",
            Self::EnergyGetStored => "EnergyGetStored",
            Self::EnergyExtract => "EnergyExtract",
            Self::EnergyInsert => "EnergyInsert",
            Self::FluidGetAmount => "FluidGetAmount",
            Self::MathAbsFloat => "MathAbsFloat",
            Self::MathAbsInt => "MathAbsInt",
            Self::MathFloorDouble => "MathFloorDouble",
            Self::MathCeilDouble => "MathCeilDouble",
            Self::MathSqrtDouble => "MathSqrtDouble",
            Self::MathSinDouble => "MathSinDouble",
            Self::MathCosDouble => "MathCosDouble",
            Self::MathClampInt => "MathClampInt",
            Self::MathClampDouble => "MathClampDouble",
        }
    }

    /// The WebAssembly host-import name of this call.
    pub fn import_name(&self) -> String {
        format!("host_{}", snake_case(self.as_str()))
    }
}

/// A lowered host call: either an allowlisted narrow call or one of the
/// multi-subsystem calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LoweredCall {
    Narrow(HostCallKind),
    Mod(ModHostCall),
}

impl LoweredCall {
    /// Parameter types in push order, receiver first.
    fn params(self) -> Vec<WideType> {
        match self {
            Self::Narrow(kind) => {
                let sig = kind.signature();
                let mut types = Vec::with_capacity(sig.params.len() + 1);
                if let Some(receiver) = sig.receiver {
                    types.push(WideType::from(receiver));
                }
                types.extend(sig.params.iter().copied().map(WideType::from));
                types
            }
            Self::Mod(kind) => kind.signature().popped_types(),
        }
    }

    fn result(self) -> Option<WideType> {
        match self {
            Self::Narrow(kind) => kind.signature().result.map(WideType::from),
            Self::Mod(kind) => kind.signature().result,
        }
    }

    fn import_name(self) -> String {
        match self {
            Self::Narrow(kind) => kind.import_name(),
            Self::Mod(kind) => kind.import_name(),
        }
    }
}

// ---------------------------------------------------------------------------
// Host-import contracts
// ---------------------------------------------------------------------------

/// Which host-import contract an emitted module binds its calls to.
///
/// * [`Self::Vm`] — the subset VM's own import vocabulary
///   ([`HostCallKind::import_name`] plus each call's narrow signature). This
///   is the historical emitter output and stays the default, so existing
///   modules remain byte-identical.
/// * [`Self::Rev3`] — `megu-wasm-mod-runtime` contract revision 3: the eight
///   `host_event_*`/`host_entity_*` bindings exactly as
///   `wasm-mod-runtime/src/abi.rs` declares them and `HostBinding::resolve`
///   enforces at instantiation. A call the contract does not bind is a hard
///   lowering failure, never an unbound import in a module the runtime would
///   reject on load.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WasmImportAbi {
    /// The subset VM's own host-call vocabulary.
    #[default]
    Vm,
    /// `megu_v1` contract revision 3 (`host_event_*` / `host_entity_*`).
    Rev3,
}

/// `megu_v1` rev-3 event-context field ids the lowering passes to
/// `host_event_get_i32`/`host_event_set_i32`/`host_event_get_f32`/
/// `host_event_set_f32`.
///
/// Owner: `wasm-mod-runtime/src/abi.rs` (`EVENT_FIELD_DAMAGE = 1`,
/// `EVENT_FIELD_ENTITY_HANDLE = 5`, `EVENT_FIELD_PLAYER_HANDLE = 6`,
/// `EVENT_FIELD_CANCELLED = 7`). `mod-adapter-core` cannot import those
/// constants (the runtime is a dev-dependency of this crate), so they are
/// mirrored once here and `tests/tier2_zero_jvm_e2e_tests.rs` pins them
/// against the real constants and against a host that only answers them.
pub const REV3_EVENT_FIELD_DAMAGE: i32 = 1;
/// `EVENT_FIELD_ENTITY_HANDLE` — the event's subject entity handle.
pub const REV3_EVENT_FIELD_ENTITY_HANDLE: i32 = 5;
/// `EVENT_FIELD_PLAYER_HANDLE` — the acting player handle.
pub const REV3_EVENT_FIELD_PLAYER_HANDLE: i32 = 6;
/// `EVENT_FIELD_CANCELLED` — the event's cancellation flag.
pub const REV3_EVENT_FIELD_CANCELLED: i32 = 7;

/// How a JVM host call maps onto one host import's parameters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ImportLayout {
    /// The import's parameters are the JVM receiver and declared arguments,
    /// in order.
    Stack,
    /// `(receiver, field_id, args...)`: the contract takes an `i32` field
    /// selector between the context handle and the JVM argument.
    EventField(i32),
}

/// How the import's result maps onto the JVM call's result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ImportResultBridge {
    /// Store the import result as the JVM call's result.
    Same,
    /// The JVM call is `void`; the contract's `i32` status is dropped.
    DropStatus,
    /// The JVM call is `boolean`; the contract's `0 == success` status
    /// becomes the boolean (`i32.eqz`).
    StatusAsBool,
}

/// One resolved host import: the contract name, the WASM signature the
/// contract declares, and the stack mapping for the call site using it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct WasmImportBinding {
    /// Import name inside the `megu_v1` module.
    import: String,
    /// Parameter kinds, left to right, as the contract declares them.
    params: Vec<WideType>,
    /// Result kind as the contract declares it.
    result: Option<WideType>,
    /// Where the field id goes (rev-3 field accessors).
    layout: ImportLayout,
    /// How the contract result reaches the JVM operand stack.
    bridge: ImportResultBridge,
}

impl HostCallKind {
    /// The rev-3 `megu_v1` binding of this call.
    ///
    /// Every name, signature and field id is a `wasm-mod-runtime/src/abi.rs`
    /// fact; this is the one mirror of the narrow host calls that contract
    /// revision 3 can express, kept next to the lowering that emits it. A
    /// call with no binding is [`VmError::UnsupportedWasmLowering`]: emitting
    /// its VM-only import name would produce a module the runtime rejects.
    fn rev3_binding(self) -> Result<WasmImportBinding, &'static str> {
        let (import, params, result, layout, bridge): (
            &'static str,
            Vec<WideType>,
            Option<WideType>,
            ImportLayout,
            ImportResultBridge,
        ) = match self {
            // `player.getHealth()F` / `player.setHealth(F)V` — rev 3 addresses
            // a player through the same entity handle it passes hooks.
            Self::PlayerGetHealth => (
                "host_entity_get_health",
                vec![WideType::Ref],
                Some(WideType::Float),
                ImportLayout::Stack,
                ImportResultBridge::Same,
            ),
            Self::PlayerSetHealth => (
                "host_entity_set_health",
                vec![WideType::Ref, WideType::Float],
                Some(WideType::Int),
                ImportLayout::Stack,
                ImportResultBridge::DropStatus,
            ),
            // `event.getDamage()F` / `event.setDamage(F)V`.
            Self::EventGetDamage => (
                "host_event_get_f32",
                vec![WideType::Ref, WideType::Int],
                Some(WideType::Float),
                ImportLayout::EventField(REV3_EVENT_FIELD_DAMAGE),
                ImportResultBridge::Same,
            ),
            Self::EventSetDamage => (
                "host_event_set_f32",
                vec![WideType::Ref, WideType::Int, WideType::Float],
                Some(WideType::Int),
                ImportLayout::EventField(REV3_EVENT_FIELD_DAMAGE),
                ImportResultBridge::DropStatus,
            ),
            // `event.cancel()V`.
            Self::EventCancel => (
                "host_event_cancel",
                vec![WideType::Ref],
                Some(WideType::Int),
                ImportLayout::Stack,
                ImportResultBridge::DropStatus,
            ),
            // `event.getEntity()L.../Entity;` and
            // `event.getPlayer()L.../Player;` travel as opaque handles.
            Self::EventGetEntity => (
                "host_event_get_i32",
                vec![WideType::Ref, WideType::Int],
                Some(WideType::Int),
                ImportLayout::EventField(REV3_EVENT_FIELD_ENTITY_HANDLE),
                ImportResultBridge::Same,
            ),
            Self::EventGetPlayer => (
                "host_event_get_i32",
                vec![WideType::Ref, WideType::Int],
                Some(WideType::Int),
                ImportLayout::EventField(REV3_EVENT_FIELD_PLAYER_HANDLE),
                ImportResultBridge::Same,
            ),
            // `event.isCanceled()Z` / `event.setCanceled(Z)V`.
            Self::EventIsCanceled => (
                "host_event_get_i32",
                vec![WideType::Ref, WideType::Int],
                Some(WideType::Int),
                ImportLayout::EventField(REV3_EVENT_FIELD_CANCELLED),
                ImportResultBridge::Same,
            ),
            Self::EventSetCanceled => (
                "host_event_set_i32",
                vec![WideType::Ref, WideType::Int, WideType::Int],
                Some(WideType::Int),
                ImportLayout::EventField(REV3_EVENT_FIELD_CANCELLED),
                ImportResultBridge::DropStatus,
            ),
            Self::EventGetPos
            | Self::EventGetLevel
            | Self::EventGetBlockState
            | Self::EventGetServer
            | Self::EventGetDispatcher => {
                return Err("rev-3 event context carries no object handle for this accessor")
            }
            Self::PlayerSendMessage
            | Self::PlayerGiveItem
            | Self::LevelGetBlock
            | Self::LevelSetBlock => return Err("rev-3 host imports carry no string payload"),
            Self::MathMaxFloat | Self::MathMinFloat | Self::MathClampFloat => {
                return Err("rev-3 has no pure-math host import")
            }
        };
        Ok(WasmImportBinding {
            import: import.to_string(),
            params,
            result,
            layout,
            bridge,
        })
    }
}

impl ModHostCall {
    /// The rev-3 `megu_v1` binding of this call; the contract binds exactly
    /// one multi-subsystem call, `entity.hurt(F)Z`.
    fn rev3_binding(self) -> Result<WasmImportBinding, &'static str> {
        match self {
            Self::EntityHurt => Ok(WasmImportBinding {
                import: "host_entity_hurt".to_string(),
                params: vec![WideType::Ref, WideType::Float],
                result: Some(WideType::Int),
                layout: ImportLayout::Stack,
                // The import reports a host status (`0` = applied), while the
                // JVM method returns `Z` = "damage was applied"; the status
                // is inverted into the boolean instead of being passed
                // through (`0` would read as `false`).
                bridge: ImportResultBridge::StatusAsBool,
            }),
            _ => Err("rev-3 binds no entity/item/position/level accessor for this call"),
        }
    }
}

impl LoweredCall {
    /// The host import this call resolves to under `abi`.
    fn binding(self, abi: WasmImportAbi) -> Result<WasmImportBinding, VmError> {
        match abi {
            WasmImportAbi::Vm => Ok(WasmImportBinding {
                import: self.import_name(),
                params: self.params(),
                result: self.result(),
                layout: ImportLayout::Stack,
                bridge: ImportResultBridge::Same,
            }),
            WasmImportAbi::Rev3 => match self {
                Self::Narrow(kind) => kind.rev3_binding(),
                Self::Mod(kind) => kind.rev3_binding(),
            }
            .map_err(VmError::UnsupportedWasmLowering),
        }
    }

    /// `true` when the call can change the dispatched event's cancellation
    /// state — the fact the `megu_on_event` entry status must carry back.
    fn mutates_event_cancellation(self) -> bool {
        matches!(
            self,
            Self::Narrow(HostCallKind::EventCancel | HostCallKind::EventSetCanceled)
        )
    }
}

/// Control-flow successors of one verified instruction.
fn insn_successors(insns: &[Insn], pc: usize) -> Vec<usize> {
    let mut successors: Vec<usize> = Vec::with_capacity(4);
    match &insns[pc] {
        Insn::If { target, .. }
        | Insn::IfICmp { target, .. }
        | Insn::IfACmp { target, .. }
        | Insn::IfNull { target, .. } => {
            successors.push(*target);
            if pc + 1 < insns.len() {
                successors.push(pc + 1);
            }
        }
        Insn::Goto { target } => successors.push(*target),
        Insn::TableSwitch {
            targets, default, ..
        }
        | Insn::LookupSwitch {
            targets, default, ..
        } => {
            successors.extend(targets.iter().copied());
            successors.push(*default);
        }
        _ if insns[pc].falls_through() && pc + 1 < insns.len() => {
            successors.push(pc + 1);
        }
        _ => {}
    }
    successors
}

/// Emitter state: one module under construction.
struct WasmEmitter {
    /// Code bytes of the exported function body.
    code: Vec<u8>,
    /// Host imports, in index order.
    imports: Vec<WasmImport>,
    /// Host-import contract every entry in `imports` uses.
    abi: WasmImportAbi,
    /// `(JVM slot, WASM local index)`; parameters come first.
    locals: Vec<(usize, u32)>,
    /// Declared local kinds, in local-index order (parameters excluded).
    local_kinds: Vec<WasmKind>,
    /// Local index of the dispatch program counter.
    pc_local: u32,
    scratch_i32: [u32; 2],
    scratch_i64: [u32; 2],
    scratch_f32: u32,
    scratch_f64: u32,
    /// Number of dispatch blocks (one per instruction).
    blocks: usize,
}

impl WasmEmitter {
    fn local_of(&self, slot: usize) -> Option<u32> {
        self.locals
            .iter()
            .find(|(s, _)| *s == slot)
            .map(|(_, index)| *index)
    }

    fn emit_u32(&mut self, value: u32) {
        push_u32_leb(&mut self.code, value);
    }

    fn emit_i32(&mut self, value: i32) {
        push_i32_leb(&mut self.code, value);
    }

    fn emit_i64(&mut self, value: i64) {
        push_i64_leb(&mut self.code, value);
    }

    fn emit_f32_const(&mut self, value: f32) {
        self.code.push(0x43);
        self.code.extend_from_slice(&value.to_bits().to_le_bytes());
    }

    fn emit_f64_const(&mut self, value: f64) {
        self.code.push(0x44);
        self.code.extend_from_slice(&value.to_bits().to_le_bytes());
    }

    fn emit_memarg(&mut self, offset: usize) {
        // align = 0 (2^0 bytes) is always a legal, weaker alignment.
        self.emit_u32(0);
        self.emit_u32(offset as u32);
    }

    /// Open the store for stack element `index`: pushes the address, so
    /// the caller emits the value bytes next and then [`Self::end_result`].
    fn begin_result(&mut self, _index: usize) {
        self.code.push(0x41); // i32.const
        self.emit_i32(0);
    }

    /// Close the store opened by [`Self::begin_result`]: the value on the
    /// WASM stack is converted to its 64-bit bit pattern and stored.
    fn end_result(&mut self, index: usize, kind: WasmKind) {
        match kind {
            WasmKind::I32 => self.code.push(0xAD), // i64.extend_i32_u
            WasmKind::I64 => {}
            WasmKind::F32 => {
                self.code.push(0xBB); // f64.promote_f32
                self.code.push(0xBD); // i64.reinterpret_f64
            }
            WasmKind::F64 => self.code.push(0xBD), // i64.reinterpret_f64
        }
        self.code.push(0x37); // i64.store
        self.emit_memarg(index * 8);
    }

    /// Load the raw 64-bit bit pattern of stack element `index`.
    fn load_bits(&mut self, index: usize) {
        self.code.push(0x41); // i32.const
        self.emit_i32(0);
        self.code.push(0x29); // i64.load
        self.emit_memarg(index * 8);
    }

    /// Load stack element `index` as `kind`.
    fn load(&mut self, index: usize, kind: WasmKind) {
        self.load_bits(index);
        match kind {
            WasmKind::I32 => self.code.push(0xA7), // i32.wrap_i64
            WasmKind::I64 => {}
            WasmKind::F32 => {
                self.code.push(0xBF); // f64.reinterpret_i64
                self.code.push(0xB6); // f32.demote_f64
            }
            WasmKind::F64 => self.code.push(0xBF), // f64.reinterpret_i64
        }
    }

    fn push_const_i32(&mut self, index: usize, value: i32) {
        self.begin_result(index);
        self.code.push(0x41);
        self.emit_i32(value);
        self.end_result(index, WasmKind::I32);
    }

    fn push_const_i64(&mut self, index: usize, value: i64) {
        self.begin_result(index);
        self.code.push(0x42);
        self.emit_i64(value);
        self.end_result(index, WasmKind::I64);
    }

    fn push_const_f32(&mut self, index: usize, value: f32) {
        self.begin_result(index);
        self.emit_f32_const(value);
        self.end_result(index, WasmKind::F32);
    }

    fn push_const_f64(&mut self, index: usize, value: f64) {
        self.begin_result(index);
        self.emit_f64_const(value);
        self.end_result(index, WasmKind::F64);
    }

    /// Set the dispatch pc and jump back to the dispatcher of case `pc`.
    fn jump_to(&mut self, target: usize, pc: usize) {
        self.code.push(0x41); // i32.const
        self.emit_i32(target as i32);
        self.code.push(0x21); // local.set
        self.emit_u32(self.pc_local);
        self.code.push(0x0C); // br
        self.emit_u32((self.blocks - pc) as u32);
    }

    /// One host import index, interning the import on first use.
    fn import_index(&mut self, call: LoweredCall, binding: WasmImportBinding) -> usize {
        match self
            .imports
            .iter()
            .position(|existing| existing.call == call)
        {
            Some(index) => index,
            None => {
                self.imports.push(WasmImport { call, binding });
                self.imports.len() - 1
            }
        }
    }

    /// Park the single WASM value on top of the stack in a scratch local,
    /// then store it into the lowering's operand-stack cell `index`.
    fn store_stack_value(&mut self, index: usize, kind: WasmKind) {
        let scratch = self.scratch_for(kind);
        self.code.push(0x21); // local.set
        self.emit_u32(scratch);
        self.begin_result(index);
        self.code.push(0x20); // local.get
        self.emit_u32(scratch);
        self.end_result(index, kind);
    }
}

/// One interned host import: the call site identity plus the contract
/// binding (name, signature, argument layout) it resolves to.
#[derive(Clone, Debug)]
struct WasmImport {
    call: LoweredCall,
    binding: WasmImportBinding,
}

/// Parse the local-slot kind map for `method`: parameters from the
/// descriptor, then every load/store/iinc use. A slot used with two
/// different kinds (including the high half of a `long`/`double`) makes
/// the method inexpressible with typed WASM locals, so it fails closed.
fn wasm_local_kinds(
    method: &VerifiedMethod,
    descriptor: &ParsedDescriptor,
    param_base: usize,
) -> Result<Vec<(usize, WideType)>, VmError> {
    let conflict = || {
        Err(VmError::UnsupportedWasmLowering(
            "local slot is reused with a different type",
        ))
    };
    // `None` marks the high half of a category-2 slot (JVMS §2.6.1), which
    // no instruction may address on its own. `param_base` is 1 for an
    // instance method (slot 0 is `this`) and 0 for a static one.
    let mut kinds: Vec<(usize, Option<WideType>)> = Vec::new();
    let mut slot = param_base;
    for param in &descriptor.params {
        kinds.push((slot, Some(*param)));
        if param.slot_width() == 2 {
            kinds.push((slot + 1, None));
        }
        slot += param.slot_width();
    }
    for insn in &method.insns {
        let use_kind = match insn {
            Insn::ILoad(s) | Insn::IStore(s) | Insn::IInc { slot: s, .. } => {
                Some((*s, WideType::Int))
            }
            Insn::FLoad(s) | Insn::FStore(s) => Some((*s, WideType::Float)),
            Insn::ALoad(s) | Insn::AStore(s) => Some((*s, WideType::Ref)),
            Insn::LLoad(s) | Insn::LStore(s) => Some((*s, WideType::Long)),
            Insn::DLoad(s) | Insn::DStore(s) => Some((*s, WideType::Double)),
            _ => None,
        };
        let Some((slot, ty)) = use_kind else { continue };
        if slot >= method.max_locals {
            return Err(VmError::LocalIndexOutOfBounds { index: slot });
        }
        if ty.slot_width() == 2 && slot + 1 >= method.max_locals {
            return Err(VmError::LocalIndexOutOfBounds { index: slot });
        }
        match kinds.iter_mut().find(|(existing, _)| *existing == slot) {
            Some((_, existing)) => match existing {
                Some(previous) if *previous != ty => return conflict(),
                Some(_) => {}
                None => {
                    if ty.slot_width() != 1 {
                        // `slot` is a wide value's high half; a category-2
                        // value cannot start there either.
                        return conflict();
                    }
                    *existing = Some(ty);
                }
            },
            None => kinds.push((slot, Some(ty))),
        }
        if ty.slot_width() == 2 {
            match kinds.iter_mut().find(|(existing, _)| *existing == slot + 1) {
                Some((_, Some(_))) => return conflict(),
                Some((_, existing)) => *existing = None,
                None => kinds.push((slot + 1, None)),
            }
        }
    }
    let mut typed: Vec<(usize, WideType)> = kinds
        .into_iter()
        .filter_map(|(slot, kind)| kind.map(|kind| (slot, kind)))
        .collect();
    typed.sort_by_key(|(slot, _)| *slot);
    Ok(typed)
}

/// Compile one verified method into a WebAssembly MVP module.
///
/// The lowering is a *state-machine dispatch loop*: every verified
/// instruction becomes one dispatch block, `local $pc` selects it with a
/// single `br_table`, and every branch writes the next pc and jumps back
/// to the dispatcher. That structure is exactly equivalent to the JVM
/// control flow the verifier already proved (every target is an
/// instruction boundary) with no relooper, no reordering, and no CFG
/// reconstruction that could change stack depth.
///
/// The JVM operand stack lives in linear memory as 8-byte bit patterns
/// (one element per 8 bytes, addressed statically from the verifier's
/// proven depth), so `pop`/`dup`/`swap` are type-agnostic 64-bit moves and
/// pushes/pops convert to and from the WASM type of the opcode. JVM
/// locals become typed WASM locals derived from the descriptor and from
/// every load/store of the method.
///
/// ## Exactness
///
/// * Integer arithmetic wraps; `idiv`/`ldiv` keep the JVMS `MIN / -1`
///   wrap (a range guard, not `div_s` overflow), and a zero divisor traps
///   — the one place a JVM exception has no WASM equivalent.
/// * `f2i`/`f2l`/`d2i`/`d2l` saturate and map NaN to zero instead of
///   trapping on out-of-range input.
/// * `fcmpl`/`fcmpg`/`dcmpl`/`dcmpg`/`lcmp` are lowered with the JVMS NaN
///   polarity.
/// * `tableswitch`/`lookupswitch` become an equality chain that assigns
///   the pc, matching the interpreter's default-target behaviour.
/// * References travel as opaque `i32` handles; `if_acmp*`/`ifnull`
///   compare those handles.
///
/// ## Fail-closed
///
/// A method that cannot be represented exactly emits nothing and returns
/// [`VmError::UnsupportedWasmLowering`]: string constants and
/// `java/lang/String`-typed host calls (no data segments are emitted),
/// mod-owned field access (no wasm memory layout for it yet), and
/// `pop2`/`dup2` (their stack layout is only known from a full type
/// inference the depth-only verifier does not perform).
///
/// ## One assumption the depth-only verifier cannot prove
///
/// The verifier proves operand-stack *depth*, not the *type* of each stack
/// element, so the lowering trusts the JVMS type discipline the bytecode
/// was compiled with (which the JVM verifier would enforce). A method that
/// leaves an `int` on a slot on one path and a `float` on the same slot on
/// another is rejected by `javac`/HotSpot but accepted here; the
/// interpreter would report [`VmError::TypeMismatch`] for it, while the
/// lowered module would read the cell with the consuming opcode's type.
/// That case cannot come from a compiled mod, and it cannot reach host
/// state: every outside effect still goes through a typed host import.
pub fn emit_wasm_from_verified(
    method: &VerifiedMethod,
    opts: &WasmEmitOptions,
) -> Result<EmittedWasmModule, VmError> {
    let descriptor = parse_method_descriptor(&method.descriptor).ok_or(
        VmError::UnsupportedWasmLowering("method descriptor cannot be parsed"),
    )?;
    if opts.export_name.is_empty() {
        return Err(VmError::Malformed("empty wasm export name"));
    }
    if !method.exception_handlers.is_empty() {
        return Err(VmError::UnsupportedWasmLowering(
            "local exception handlers run on the bounded Tier-2 bytecode VM interpreter",
        ));
    }
    let blocks = method.insns.len();
    if blocks == 0 {
        return Err(VmError::Malformed("empty method code"));
    }

    // Element depth per instruction: the operand-stack addressing the
    // memory stack uses. Merges must agree, exactly as for slots.
    let mut elem: Vec<Option<usize>> = vec![None; blocks];
    let mut worklist: Vec<usize> = vec![0];
    elem[0] = Some(0);
    while let Some(pc) = worklist.pop() {
        let entry = elem[pc].ok_or(VmError::Malformed("missing element depth"))?;
        let (need, delta) = method.insns[pc].element_effect().ok_or(
            VmError::UnsupportedWasmLowering(
                "pop2/dup2 stack form is not statically known to the depth-only verifier",
            ),
        )?;
        if entry < need {
            return Err(VmError::VerifyStackUnderflow {
                offset: method.offsets[pc],
            });
        }
        let exit = (entry as i32 + delta) as usize;
        for succ in insn_successors(&method.insns, pc) {
            if succ >= blocks {
                return Err(VmError::VerifyFallThrough {
                    offset: method.offsets[pc],
                });
            }
            match elem[succ] {
                Some(previous) if previous != exit => {
                    return Err(VmError::UnsupportedWasmLowering(
                        "stack element depth disagrees at a merge",
                    ));
                }
                Some(_) => {}
                None => {
                    elem[succ] = Some(exit);
                    worklist.push(succ);
                }
            }
        }
    }
    // Instructions the verifier proved unreachable have no entry depth;
    // their dispatch case is an `unreachable` trap, never lowered code.
    let elem_depth: Vec<Option<usize>> = elem;

    // Locals: parameters occupy the leading WASM local slots. JVM local
    // slot 0 is `this` for an instance method, which no emitted function
    // parameter carries, so the descriptor's parameters start at slot 1
    // there and at slot 0 for a static method.
    let param_base = usize::from(opts.instance_method);
    let mut locals: Vec<(usize, u32)> = Vec::new();
    let mut local_kinds: Vec<WasmKind> = Vec::new();
    let mut next_local = 0u32;
    let mut slot = param_base;
    for param in &descriptor.params {
        locals.push((slot, next_local));
        local_kinds.push(WasmKind::of(*param));
        next_local += 1;
        slot += param.slot_width();
    }
    let pc_local = next_local;
    local_kinds.push(WasmKind::I32);
    next_local += 1;
    let scratch_i32 = [next_local, next_local + 1];
    local_kinds.push(WasmKind::I32);
    local_kinds.push(WasmKind::I32);
    next_local += 2;
    let scratch_i64 = [next_local, next_local + 1];
    local_kinds.push(WasmKind::I64);
    local_kinds.push(WasmKind::I64);
    next_local += 2;
    let scratch_f32 = next_local;
    local_kinds.push(WasmKind::F32);
    next_local += 1;
    let scratch_f64 = next_local;
    local_kinds.push(WasmKind::F64);
    next_local += 1;
    for (jvm_slot, kind) in wasm_local_kinds(method, &descriptor, param_base)? {
        if locals.iter().any(|(existing, _)| *existing == jvm_slot) {
            continue;
        }
        locals.push((jvm_slot, next_local));
        local_kinds.push(WasmKind::of(kind));
        next_local += 1;
    }
    // An instance method's slot 0 is the JVM receiver, which the emitted
    // function has no parameter for. A body that reads it would silently see
    // a zero (null) handle, so that case fails closed instead: the hook
    // escalates rather than running with an invented receiver.
    if opts.instance_method && locals.iter().any(|(jvm_slot, _)| *jvm_slot == 0) {
        return Err(VmError::UnsupportedWasmLowering(
            "a lifted instance handler that reads `this` (JVM local 0) cannot be represented",
        ));
    }

    let mut emitter = WasmEmitter {
        code: Vec::new(),
        imports: Vec::new(),
        abi: opts.import_abi,
        locals,
        local_kinds,
        pc_local,
        scratch_i32,
        scratch_i64,
        scratch_f32,
        scratch_f64,
        blocks,
    };

    // Dispatch skeleton: one `block` per instruction, `br_table` selects.
    emitter.code.push(0x02); // block $exit
    emitter.code.push(0x40);
    emitter.code.push(0x03); // loop $dispatch
    emitter.code.push(0x40);
    emitter.code.push(0x02); // block $default
    emitter.code.push(0x40);
    for _ in 0..blocks {
        emitter.code.push(0x02); // block $case_i
        emitter.code.push(0x40);
    }
    emitter.code.push(0x20); // local.get $pc
    emitter.emit_u32(emitter.pc_local);
    emitter.code.push(0x0E); // br_table
    emitter.emit_u32(blocks as u32);
    for index in 0..blocks {
        emitter.emit_u32(index as u32);
    }
    emitter.emit_u32(blocks as u32);

    for (pc, depth) in elem_depth.iter().enumerate().take(blocks) {
        emitter.code.push(0x0B); // end $case_pc
        match depth {
            Some(elem) => {
                if !lower_wasm_insn(&mut emitter, method, pc, *elem)? {
                    emitter.jump_to(pc + 1, pc);
                }
            }
            None => emitter.code.push(0x00), // unreachable: trap, never dispatch
        }
    }
    emitter.code.push(0x0B); // end $default
    emitter.code.push(0x0C); // br $exit
    emitter.emit_u32(1);
    emitter.code.push(0x0B); // end $dispatch
    emitter.code.push(0x0B); // end $exit
    emitter.code.push(0x00); // unreachable (function exits via explicit `return` or traps)
    emitter.code.push(0x0B); // end function

    // Entry trampoline: the rev-3 `megu_on_event(hook_id: i32, ctx: i32) -> i32`
    // shape around the lowered method. This is the one seam that makes a
    // lifted `(L<event>;)V` NeoForge handler callable by
    // `PluginSupervisor::dispatch_event`, whose ABI shape the descriptor
    // itself can never spell.
    let trampoline = if opts.event_entry_trampoline {
        if opts.import_abi != WasmImportAbi::Rev3 {
            return Err(VmError::UnsupportedWasmLowering(
                "the megu_on_event entry trampoline requires the rev-3 import contract",
            ));
        }
        // `ctx` is bound to the handler's single event parameter; only the
        // shape the static bus lifter proves is bridgeable. The JVM receiver
        // is not passed: no emitted function parameter carries it, and a
        // handler that reads `this` fails closed at verification.
        if descriptor.params.len() != 1
            || !matches!(descriptor.params[0], WideType::Ref)
            || descriptor.result.is_some()
        {
            return Err(VmError::UnsupportedWasmLowering(
                "the megu_on_event entry trampoline needs a (L<event>;)V handler",
            ));
        }
        // The cancellation read is interned *before* the call operand is
        // emitted, because a new import shifts the lowered method's function
        // index (imports precede defined functions in the index space).
        let reports_cancellation = emitter
            .imports
            .iter()
            .any(|import| import.call.mutates_event_cancellation());
        let cancellation_index = if reports_cancellation {
            // Return the host's cancellation flag: the JVM body wrote it
            // through `host_event_cancel`/`host_event_set_i32`, and rev 3
            // reports cancellation to the supervisor as the entry status
            // (1), not merely as the host-side flag.
            let binding = HostCallKind::EventIsCanceled
                .rev3_binding()
                .map_err(VmError::UnsupportedWasmLowering)?;
            Some(emitter.import_index(
                LoweredCall::Narrow(HostCallKind::EventIsCanceled),
                binding,
            ))
        } else {
            None
        };
        let method_function_index = emitter.imports.len() as u32;
        let mut code: Vec<u8> = Vec::new();
        code.push(0x20); // local.get $ctx (the trampoline's second parameter)
        push_u32_leb(&mut code, 1);
        code.push(0x10); // call $method
        push_u32_leb(&mut code, method_function_index);
        match cancellation_index {
            Some(index) => {
                code.push(0x20); // local.get $ctx
                push_u32_leb(&mut code, 1);
                code.push(0x41); // i32.const EVENT_FIELD_CANCELLED
                push_i32_leb(&mut code, REV3_EVENT_FIELD_CANCELLED);
                code.push(0x10); // call $host_event_get_i32
                push_u32_leb(&mut code, index as u32);
            }
            None => {
                code.push(0x41); // i32.const EVENT_RESULT_ALLOW (0)
                push_i32_leb(&mut code, 0);
            }
        }
        Some(code)
    } else {
        None
    };

    // Sections.
    let mut module: Vec<u8> = Vec::new();
    module.extend_from_slice(b"\0asm");
    module.extend_from_slice(&1u32.to_le_bytes());

    let abi_version = opts.emit_abi_version_export;
    let return_kind = descriptor.result.map(WasmKind::of);
    let import_count = emitter.imports.len();
    let trampoline_present = trampoline.is_some();
    // Type 0 is the lowered method; a present trampoline takes type 1 and
    // shifts every import type index up by one.
    let import_type_base = 1 + usize::from(trampoline_present);
    let abi_type_index = import_type_base + import_count;
    // Imported functions occupy `0..import_count`; the lowered method is the
    // first defined function and the trampoline the second (when present).
    let method_function_index = import_count as u32;
    let trampoline_function_index = method_function_index + 1;
    let abi_function_index = method_function_index + 1 + u32::from(trampoline_present);

    let mut types: Vec<u8> = Vec::new();
    let type_count = 1 + usize::from(trampoline_present) + import_count + usize::from(abi_version);
    push_u32_leb(&mut types, type_count as u32);
    // Type 0: the lowered method itself.
    types.push(0x60);
    push_u32_leb(&mut types, descriptor.params.len() as u32);
    for param in &descriptor.params {
        types.push(WasmKind::of(*param).byte());
    }
    match return_kind {
        Some(kind) => {
            push_u32_leb(&mut types, 1);
            types.push(kind.byte());
        }
        None => push_u32_leb(&mut types, 0),
    }
    if trampoline_present {
        // Type 1: `megu_on_event(hook_id, ctx) -> i32`.
        types.push(0x60);
        push_u32_leb(&mut types, 2);
        types.push(WasmKind::I32.byte());
        types.push(WasmKind::I32.byte());
        push_u32_leb(&mut types, 1);
        types.push(WasmKind::I32.byte());
    }
    // Then one type per import, exactly as the bound contract declares it.
    for import in &emitter.imports {
        types.push(0x60);
        push_u32_leb(&mut types, import.binding.params.len() as u32);
        for param in &import.binding.params {
            types.push(WasmKind::of(*param).byte());
        }
        match import.binding.result {
            Some(result) => {
                push_u32_leb(&mut types, 1);
                types.push(WasmKind::of(result).byte());
            }
            None => push_u32_leb(&mut types, 0),
        }
    }
    if abi_version {
        // Type for `megu_abi_version() -> i32`.
        types.push(0x60);
        push_u32_leb(&mut types, 0);
        push_u32_leb(&mut types, 1);
        types.push(WasmKind::I32.byte());
    }
    push_section(&mut module, 1, &types);

    if import_count > 0 {
        let mut imports: Vec<u8> = Vec::new();
        push_u32_leb(&mut imports, import_count as u32);
        for (index, import) in emitter.imports.iter().enumerate() {
            push_name(&mut imports, &opts.import_module);
            push_name(&mut imports, &import.binding.import);
            imports.push(0x00); // func
            push_u32_leb(&mut imports, import_type_base as u32 + index as u32);
        }
        push_section(&mut module, 2, &imports);
    }

    let mut funcs: Vec<u8> = Vec::new();
    let function_count = 1 + usize::from(trampoline_present) + usize::from(abi_version);
    push_u32_leb(&mut funcs, function_count as u32);
    push_u32_leb(&mut funcs, 0); // the lowered method
    if trampoline_present {
        push_u32_leb(&mut funcs, 1); // the entry trampoline
    }
    if abi_version {
        push_u32_leb(&mut funcs, abi_type_index as u32);
    }
    push_section(&mut module, 3, &funcs);

    // One page of linear memory holds the operand stack (MAX_OPERAND_STACK
    // * 8 bytes at most); `memory.grow` is not needed and not offered.
    let memory: [u8; 4] = [0x01, 0x01, 0x01, 0x01];
    push_section(&mut module, 5, &memory);

    let mut exports: Vec<u8> = Vec::new();
    let mut exported_functions = Vec::new();
    push_u32_leb(&mut exports, (1 + usize::from(abi_version)) as u32);
    push_name(&mut exports, &opts.export_name);
    exports.push(0x00);
    push_u32_leb(
        &mut exports,
        if trampoline_present {
            trampoline_function_index
        } else {
            method_function_index
        },
    );
    exported_functions.push(opts.export_name.clone());
    if abi_version {
        push_name(&mut exports, "megu_abi_version");
        exports.push(0x00);
        push_u32_leb(&mut exports, abi_function_index);
        exported_functions.push("megu_abi_version".to_string());
    }
    push_section(&mut module, 7, &exports);

    // Code section: the lowered method, then the trampoline, then abi_version.
    let mut bodies: Vec<Vec<u8>> = Vec::new();
    let mut body: Vec<u8> = Vec::new();
    // Parameters are locals 0..P-1 implicitly; the declaration vector
    // lists only the locals after them.
    let mut runs: Vec<(u32, WasmKind)> = Vec::new();
    for kind in &emitter.local_kinds[descriptor.params.len()..] {
        match runs.last_mut() {
            Some((count, existing)) if *existing == *kind => *count += 1,
            _ => runs.push((1, *kind)),
        }
    }
    push_u32_leb(&mut body, runs.len() as u32);
    for (count, kind) in &runs {
        push_u32_leb(&mut body, *count);
        body.push(kind.byte());
    }
    body.extend_from_slice(&emitter.code);
    bodies.push(body);
    if let Some(code) = &trampoline {
        let mut trampoline_body: Vec<u8> = Vec::new();
        push_u32_leb(&mut trampoline_body, 0); // no declared locals
        trampoline_body.extend_from_slice(code);
        trampoline_body.push(0x0B); // end
        bodies.push(trampoline_body);
    }
    if abi_version {
        let mut version_body: Vec<u8> = Vec::new();
        push_u32_leb(&mut version_body, 0); // no locals
        version_body.push(0x41); // i32.const
        push_i32_leb(&mut version_body, 1);
        version_body.push(0x0B); // end
        bodies.push(version_body);
    }
    let mut code: Vec<u8> = Vec::new();
    push_u32_leb(&mut code, bodies.len() as u32);
    for body in &bodies {
        push_u32_leb(&mut code, body.len() as u32);
        code.extend_from_slice(body);
    }
    push_section(&mut module, 10, &code);

    let mut required_imports: Vec<String> = Vec::with_capacity(import_count);
    for import in &emitter.imports {
        if !required_imports.contains(&import.binding.import) {
            required_imports.push(import.binding.import.clone());
        }
    }
    Ok(EmittedWasmModule {
        wasm_bytes: module,
        required_imports,
        exported_functions,
        max_locals: method.max_locals as u16,
    })
}

/// Lower exactly one verified instruction into `emitter.code`.
///
/// Returns `true` when the emitted code already leaves the dispatch block
/// (a branch to another block, or a function `return`), so the caller must
/// not append the fall-through dispatch jump.
fn lower_wasm_insn(
    emitter: &mut WasmEmitter,
    method: &VerifiedMethod,
    pc: usize,
    elem: usize,
) -> Result<bool, VmError> {
    let insn = &method.insns[pc];
    let blocks = emitter.blocks;
    let unsupported = |what: &'static str| -> Result<bool, VmError> {
        Err(VmError::UnsupportedWasmLowering(what))
    };
    match insn {
        Insn::Nop => {}
        Insn::IConst(value) => emitter.push_const_i32(elem, *value),
        Insn::FConst(value) => emitter.push_const_f32(elem, *value),
        Insn::Ldc(LdcConst::Int(value)) => emitter.push_const_i32(elem, *value),
        Insn::Ldc(LdcConst::Float(value)) => emitter.push_const_f32(elem, *value),
        Insn::Ldc(LdcConst::Str(_)) => {
            return unsupported("string constants need a data segment and are not lowered")
        }
        Insn::Ldc2(Ldc2Const::Long(value)) => emitter.push_const_i64(elem, *value),
        Insn::Ldc2(Ldc2Const::Double(value)) => emitter.push_const_f64(elem, *value),
        Insn::AConstNull => emitter.push_const_i32(elem, 0),
        Insn::ILoad(slot) | Insn::FLoad(slot) | Insn::ALoad(slot) | Insn::LLoad(slot)
        | Insn::DLoad(slot) => {
            let kind = match insn {
                Insn::ILoad(_) => WasmKind::I32,
                Insn::FLoad(_) => WasmKind::F32,
                Insn::ALoad(_) => WasmKind::I32,
                Insn::LLoad(_) => WasmKind::I64,
                _ => WasmKind::F64,
            };
            let local = emitter
                .local_of(*slot)
                .ok_or(VmError::UnsupportedWasmLowering(
                    "local slot has no WASM local",
                ))?;
            emitter.begin_result(elem);
            emitter.code.push(0x20); // local.get
            emitter.emit_u32(local);
            emitter.end_result(elem, kind);
        }
        Insn::IStore(slot) | Insn::FStore(slot) | Insn::AStore(slot) | Insn::LStore(slot)
        | Insn::DStore(slot) => {
            let kind = match insn {
                Insn::IStore(_) => WasmKind::I32,
                Insn::FStore(_) => WasmKind::F32,
                Insn::AStore(_) => WasmKind::I32,
                Insn::LStore(_) => WasmKind::I64,
                _ => WasmKind::F64,
            };
            let local = emitter
                .local_of(*slot)
                .ok_or(VmError::UnsupportedWasmLowering(
                    "local slot has no WASM local",
                ))?;
            if elem == 0 {
                return Err(VmError::VerifyStackUnderflow {
                    offset: method.offsets[pc],
                });
            }
            emitter.load(elem - 1, kind);
            emitter.code.push(0x21); // local.set
            emitter.emit_u32(local);
        }
        Insn::Pop => {}
        Insn::Dup => {
            emitter.begin_result(elem);
            emitter.load_bits(elem - 1);
            emitter.end_result(elem, WasmKind::I64);
        }
        Insn::Swap => {
            if elem < 2 {
                return Err(VmError::VerifyStackUnderflow {
                    offset: method.offsets[pc],
                });
            }
            emitter.load_bits(elem - 1);
            emitter.code.push(0x21); // local.set scratch
            emitter.emit_u32(emitter.scratch_i64[0]);
            emitter.begin_result(elem - 1);
            emitter.load_bits(elem - 2);
            emitter.end_result(elem - 1, WasmKind::I64);
            emitter.begin_result(elem - 2);
            emitter.code.push(0x20);
            emitter.emit_u32(emitter.scratch_i64[0]);
            emitter.end_result(elem - 2, WasmKind::I64);
        }
        Insn::Pop2 | Insn::Dup2 => {
            return unsupported("pop2/dup2 stack form is not statically known")
        }
        Insn::IInc { slot, delta } => {
            let local = emitter
                .local_of(*slot)
                .ok_or(VmError::UnsupportedWasmLowering(
                    "local slot has no WASM local",
                ))?;
            emitter.code.push(0x20); // local.get
            emitter.emit_u32(local);
            emitter.code.push(0x41); // i32.const
            emitter.emit_i32(*delta);
            emitter.code.push(0x6A); // i32.add
            emitter.code.push(0x21); // local.set
            emitter.emit_u32(local);
        }
        Insn::IAdd | Insn::ISub | Insn::IMul | Insn::IRem => {
            let opcode = match insn {
                Insn::IAdd => 0x6A,
                Insn::ISub => 0x6B,
                Insn::IMul => 0x6C,
                _ => 0x6F,
            };
            emitter.begin_result(elem - 2);
            emitter.load(elem - 2, WasmKind::I32);
            emitter.load(elem - 1, WasmKind::I32);
            emitter.code.push(opcode);
            emitter.end_result(elem - 2, WasmKind::I32);
        }
        Insn::IDiv => {
            emitter.load(elem - 2, WasmKind::I32);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.scratch_i32[0]);
            emitter.load(elem - 1, WasmKind::I32);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.scratch_i32[1]);
            emitter.begin_result(elem - 2);
            emitter.code.push(0x20);
            emitter.emit_u32(emitter.scratch_i32[1]);
            emitter.code.push(0x41);
            emitter.emit_i32(-1);
            emitter.code.push(0x46); // i32.eq
            emitter.code.push(0x20);
            emitter.emit_u32(emitter.scratch_i32[0]);
            emitter.code.push(0x41);
            emitter.emit_i32(i32::MIN);
            emitter.code.push(0x46); // i32.eq
            emitter.code.push(0x71); // i32.and
            emitter.code.push(0x04); // if (result i32)
            emitter.code.push(0x7F);
            emitter.code.push(0x41);
            emitter.emit_i32(i32::MIN);
            emitter.code.push(0x05); // else
            emitter.code.push(0x20);
            emitter.emit_u32(emitter.scratch_i32[0]);
            emitter.code.push(0x20);
            emitter.emit_u32(emitter.scratch_i32[1]);
            emitter.code.push(0x6D); // i32.div_s
            emitter.code.push(0x0B); // end
            emitter.end_result(elem - 2, WasmKind::I32);
        }
        Insn::INeg => {
            // The MVP has no integer negation; `0 - x` is the exact
            // two's-complement result the JVM specifies.
            emitter.begin_result(elem - 1);
            emitter.code.push(0x41);
            emitter.emit_i32(0);
            emitter.load(elem - 1, WasmKind::I32);
            emitter.code.push(0x6B); // i32.sub
            emitter.end_result(elem - 1, WasmKind::I32);
        }
        Insn::I2F | Insn::I2D => {
            let (opcode, kind) = if matches!(insn, Insn::I2F) {
                (0xB2, WasmKind::F32) // f32.convert_i32_s
            } else {
                (0xB7, WasmKind::F64) // f64.convert_i32_s
            };
            emitter.begin_result(elem - 1);
            emitter.load(elem - 1, WasmKind::I32);
            emitter.code.push(opcode);
            emitter.end_result(elem - 1, kind);
        }
        Insn::FAdd | Insn::FSub | Insn::FMul | Insn::FDiv | Insn::FNeg => {
            if matches!(insn, Insn::FNeg) {
                emitter.begin_result(elem - 1);
                emitter.load(elem - 1, WasmKind::F32);
                emitter.code.push(0x8C); // f32.neg
                emitter.end_result(elem - 1, WasmKind::F32);
            } else {
                let opcode = match insn {
                    Insn::FAdd => 0x92,
                    Insn::FSub => 0x93,
                    Insn::FMul => 0x94,
                    _ => 0x95,
                };
                emitter.begin_result(elem - 2);
                emitter.load(elem - 2, WasmKind::F32);
                emitter.load(elem - 1, WasmKind::F32);
                emitter.code.push(opcode);
                emitter.end_result(elem - 2, WasmKind::F32);
            }
        }
        Insn::DAdd | Insn::DSub | Insn::DMul | Insn::DDiv | Insn::DRem | Insn::DNeg => {
            if matches!(insn, Insn::DNeg) {
                emitter.begin_result(elem - 1);
                emitter.load(elem - 1, WasmKind::F64);
                emitter.code.push(0x9A); // f64.neg
                emitter.end_result(elem - 1, WasmKind::F64);
            } else {
                let opcode = match insn {
                    Insn::DAdd => 0xA0,
                    Insn::DSub => 0xA1,
                    Insn::DMul => 0xA2,
                    Insn::DDiv => 0xA3,
                    // JVMS `drem` is fmod, which the MVP has no direct
                    // opcode for; a call-based remainder is not emitted.
                    _ => {
                        return unsupported(
                            "drem has no WebAssembly MVP opcode (only div/rem of integers exist)",
                        )
                    }
                };
                emitter.begin_result(elem - 2);
                emitter.load(elem - 2, WasmKind::F64);
                emitter.load(elem - 1, WasmKind::F64);
                emitter.code.push(opcode);
                emitter.end_result(elem - 2, WasmKind::F64);
            }
        }
        Insn::LAdd | Insn::LSub | Insn::LMul | Insn::LAnd | Insn::LOr | Insn::LXor
        | Insn::LRem => {
            let opcode = match insn {
                Insn::LAdd => 0x7C,
                Insn::LSub => 0x7D,
                Insn::LMul => 0x7E,
                Insn::LRem => 0x81, // i64.rem_s (MIN % -1 is 0, no trap)
                Insn::LAnd => 0x83,
                Insn::LOr => 0x84,
                _ => 0x85,
            };
            emitter.begin_result(elem - 2);
            emitter.load(elem - 2, WasmKind::I64);
            emitter.load(elem - 1, WasmKind::I64);
            emitter.code.push(opcode);
            emitter.end_result(elem - 2, WasmKind::I64);
        }
        Insn::LDiv => {
            emitter.load(elem - 2, WasmKind::I64);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.scratch_i64[0]);
            emitter.load(elem - 1, WasmKind::I64);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.scratch_i64[1]);
            emitter.begin_result(elem - 2);
            emitter.code.push(0x20);
            emitter.emit_u32(emitter.scratch_i64[1]);
            emitter.code.push(0x42);
            emitter.emit_i64(-1);
            emitter.code.push(0x51); // i64.eq
            emitter.code.push(0x20);
            emitter.emit_u32(emitter.scratch_i64[0]);
            emitter.code.push(0x42);
            emitter.emit_i64(i64::MIN);
            emitter.code.push(0x51); // i64.eq
            emitter.code.push(0x71); // i32.and
            emitter.code.push(0x04); // if (result i64)
            emitter.code.push(0x7E);
            emitter.code.push(0x42);
            emitter.emit_i64(i64::MIN);
            emitter.code.push(0x05);
            emitter.code.push(0x20);
            emitter.emit_u32(emitter.scratch_i64[0]);
            emitter.code.push(0x20);
            emitter.emit_u32(emitter.scratch_i64[1]);
            emitter.code.push(0x7F); // i64.div_s
            emitter.code.push(0x0B);
            emitter.end_result(elem - 2, WasmKind::I64);
        }
        Insn::LShl | Insn::LShr | Insn::LUShr => {
            let opcode = match insn {
                Insn::LShl => 0x86,
                Insn::LShr => 0x87,
                _ => 0x88,
            };
            emitter.begin_result(elem - 2);
            emitter.load(elem - 2, WasmKind::I64);
            // JVMS shift distance is an `int`, masked to six bits by the
            // i64 shift opcodes themselves.
            emitter.load(elem - 1, WasmKind::I32);
            emitter.code.push(0xAC); // i64.extend_i32_s
            emitter.code.push(opcode);
            emitter.end_result(elem - 2, WasmKind::I64);
        }
        Insn::LNeg => {
            emitter.begin_result(elem - 1);
            emitter.load(elem - 1, WasmKind::I64);
            emitter.code.push(0x42);
            emitter.emit_i64(0);
            emitter.code.push(0x7D); // i64.sub
            emitter.end_result(elem - 1, WasmKind::I64);
        }
        Insn::I2L | Insn::L2I | Insn::L2F | Insn::L2D | Insn::F2D | Insn::D2F => {
            let (kind, opcode) = match insn {
                Insn::I2L => (WasmKind::I64, 0xAC),   // i64.extend_i32_s
                Insn::L2I => (WasmKind::I32, 0xA7),   // i32.wrap_i64
                Insn::L2F => (WasmKind::F32, 0xB4),   // f32.convert_i64_s
                Insn::L2D => (WasmKind::F64, 0xB9),   // f64.convert_i64_s
                Insn::F2D => (WasmKind::F64, 0xBB),   // f64.promote_f32
                _ => (WasmKind::F32, 0xB6),           // f32.demote_f64
            };
            let source = match insn {
                Insn::I2L => WasmKind::I32,
                Insn::L2I | Insn::L2F | Insn::L2D => WasmKind::I64,
                Insn::F2D => WasmKind::F32,
                _ => WasmKind::F64,
            };
            emitter.begin_result(elem - 1);
            emitter.load(elem - 1, source);
            emitter.code.push(opcode);
            emitter.end_result(elem - 1, kind);
        }
        Insn::F2I | Insn::F2L | Insn::D2I | Insn::D2L => {
            // JVMS §6.5 `f2i`/`f2l`/`d2i`/`d2l`: NaN → 0, and a value out
            // of range saturates to the target's MAX/MIN. The MVP
            // `trunc_*_s` opcodes trap on exactly those inputs, so the
            // range is guarded before the truncation is reached.
            let from_f32 = matches!(insn, Insn::F2I | Insn::F2L);
            let to_i64 = matches!(insn, Insn::F2L | Insn::D2L);
            let source = if from_f32 {
                WasmKind::F32
            } else {
                WasmKind::F64
            };
            let scratch = if from_f32 {
                emitter.scratch_f32
            } else {
                emitter.scratch_f64
            };
            let result_kind = if to_i64 {
                WasmKind::I64
            } else {
                WasmKind::I32
            };
            let block_type = if to_i64 { 0x7E } else { 0x7F };
            let trunc = match (from_f32, to_i64) {
                (true, false) => 0xA8,  // i32.trunc_f32_s
                (true, true) => 0xAE,   // i64.trunc_f32_s
                (false, false) => 0xAA, // i32.trunc_f64_s
                (false, true) => 0xB0,  // i64.trunc_f64_s
            };
            let (nan_test, ge, le) = if from_f32 {
                (0x5C, 0x60, 0x5F) // f32.ne / f32.ge / f32.le
            } else {
                (0x62, 0x66, 0x65) // f64.ne / f64.ge / f64.le
            };
            let (upper, lower) = if to_i64 {
                (9223372036854775808.0, -9223372036854775808.0)
            } else {
                (2147483648.0, -2147483648.0)
            };
            emitter.load(elem - 1, source);
            emitter.code.push(0x21); // local.set scratch
            emitter.emit_u32(scratch);
            emitter.begin_result(elem - 1);
            emitter.code.push(0x20);
            emitter.emit_u32(scratch);
            emitter.code.push(0x20);
            emitter.emit_u32(scratch);
            emitter.code.push(nan_test);
            emitter.code.push(0x04); // if (result int)
            emitter.code.push(block_type);
            if to_i64 {
                emitter.code.push(0x42);
                emitter.emit_i64(0);
            } else {
                emitter.code.push(0x41);
                emitter.emit_i32(0);
            }
            emitter.code.push(0x05); // else
            emitter.code.push(0x20);
            emitter.emit_u32(scratch);
            if from_f32 {
                emitter.emit_f32_const(upper as f32);
            } else {
                emitter.emit_f64_const(upper);
            }
            emitter.code.push(ge);
            emitter.code.push(0x04); // if (result int)
            emitter.code.push(block_type);
            if to_i64 {
                emitter.code.push(0x42);
                emitter.emit_i64(i64::MAX);
            } else {
                emitter.code.push(0x41);
                emitter.emit_i32(i32::MAX);
            }
            emitter.code.push(0x05); // else
            emitter.code.push(0x20);
            emitter.emit_u32(scratch);
            if from_f32 {
                emitter.emit_f32_const(lower as f32);
            } else {
                emitter.emit_f64_const(lower);
            }
            emitter.code.push(le);
            emitter.code.push(0x04); // if (result int)
            emitter.code.push(block_type);
            if to_i64 {
                emitter.code.push(0x42);
                emitter.emit_i64(i64::MIN);
            } else {
                emitter.code.push(0x41);
                emitter.emit_i32(i32::MIN);
            }
            emitter.code.push(0x05); // else
            emitter.code.push(0x20);
            emitter.emit_u32(scratch);
            emitter.code.push(trunc);
            emitter.code.push(0x0B); // end innermost
            emitter.code.push(0x0B); // end upper-range
            emitter.code.push(0x0B); // end NaN test
            emitter.end_result(elem - 1, result_kind);
        }
        Insn::FCmpL | Insn::FCmpG | Insn::DCmpL | Insn::DCmpG => {
            let double = matches!(insn, Insn::DCmpL | Insn::DCmpG);
            let nan = if matches!(insn, Insn::FCmpL | Insn::DCmpL) {
                -1
            } else {
                1
            };
            let kind = if double { WasmKind::F64 } else { WasmKind::F32 };
            let (eq, lt, gt) = if double {
                (0x61u8, 0x63u8, 0x64u8)
            } else {
                (0x5B, 0x5D, 0x5E)
            };
            emitter.begin_result(elem - 2);
            emitter.load(elem - 2, kind);
            emitter.load(elem - 1, kind);
            emitter.code.push(lt);
            emitter.code.push(0x04); // if (result i32)
            emitter.code.push(0x7F);
            emitter.code.push(0x41);
            emitter.emit_i32(-1);
            emitter.code.push(0x05); // else
            emitter.load(elem - 2, kind);
            emitter.load(elem - 1, kind);
            emitter.code.push(gt);
            emitter.code.push(0x04); // if (result i32)
            emitter.code.push(0x7F);
            emitter.code.push(0x41);
            emitter.emit_i32(1);
            emitter.code.push(0x05);
            emitter.load(elem - 2, kind);
            emitter.load(elem - 1, kind);
            emitter.code.push(eq);
            emitter.code.push(0x04); // if (result i32)
            emitter.code.push(0x7F);
            emitter.code.push(0x41);
            emitter.emit_i32(0);
            emitter.code.push(0x05);
            emitter.code.push(0x41);
            emitter.emit_i32(nan);
            emitter.code.push(0x0B);
            emitter.code.push(0x0B);
            emitter.code.push(0x0B);
            emitter.end_result(elem - 2, WasmKind::I32);
        }
        Insn::LCmp => {
            emitter.begin_result(elem - 2);
            emitter.load(elem - 2, WasmKind::I64);
            emitter.load(elem - 1, WasmKind::I64);
            emitter.code.push(0x53); // i64.lt_s
            emitter.code.push(0x04);
            emitter.code.push(0x7F);
            emitter.code.push(0x41);
            emitter.emit_i32(-1);
            emitter.code.push(0x05);
            emitter.load(elem - 2, WasmKind::I64);
            emitter.load(elem - 1, WasmKind::I64);
            emitter.code.push(0x55); // i64.gt_s
            emitter.code.push(0x04);
            emitter.code.push(0x7F);
            emitter.code.push(0x41);
            emitter.emit_i32(1);
            emitter.code.push(0x05);
            emitter.code.push(0x41);
            emitter.emit_i32(0);
            emitter.code.push(0x0B);
            emitter.code.push(0x0B);
            emitter.end_result(elem - 2, WasmKind::I32);
        }
        Insn::If { op, target } => {
            emitter.load(elem - 1, WasmKind::I32);
            match op {
                CmpOp::Eq => emitter.code.push(0x45), // i32.eqz
                CmpOp::Ne => {
                    emitter.code.push(0x45); // i32.eqz
                    emitter.code.push(0x45); // i32.eqz — double negation
                }
                CmpOp::Lt | CmpOp::Ge | CmpOp::Gt | CmpOp::Le => {
                    emitter.code.push(0x41); // i32.const 0
                    emitter.emit_i32(0);
                    emitter.code.push(match op {
                        CmpOp::Lt => 0x48, // i32.lt_s
                        CmpOp::Ge => 0x4E, // i32.ge_s
                        CmpOp::Gt => 0x4A, // i32.gt_s
                        _ => 0x4C,         // i32.le_s
                    });
                }
            }
            emitter.code.push(0x04); // if
            emitter.code.push(0x40);
            emitter.code.push(0x41);
            emitter.emit_i32(*target as i32);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.pc_local);
            emitter.code.push(0x05); // else
            emitter.code.push(0x41);
            emitter.emit_i32(pc as i32 + 1);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.pc_local);
            emitter.code.push(0x0B); // end
            emitter.code.push(0x0C); // br $dispatch
            emitter.emit_u32(blocks as u32 - pc as u32);
            return Ok(true);
        }
        Insn::IfICmp { op, target } => {
            emitter.load(elem - 2, WasmKind::I32);
            emitter.load(elem - 1, WasmKind::I32);
            emitter.code.push(match op {
                CmpOp::Eq => 0x46,
                CmpOp::Ne => 0x47,
                CmpOp::Lt => 0x48,
                CmpOp::Ge => 0x4E,
                CmpOp::Gt => 0x4A,
                CmpOp::Le => 0x4C,
            });
            emitter.code.push(0x04);
            emitter.code.push(0x40);
            emitter.code.push(0x41);
            emitter.emit_i32(*target as i32);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.pc_local);
            emitter.code.push(0x05);
            emitter.code.push(0x41);
            emitter.emit_i32(pc as i32 + 1);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.pc_local);
            emitter.code.push(0x0B);
            emitter.code.push(0x0C);
            emitter.emit_u32(blocks as u32 - pc as u32);
            return Ok(true);
        }
        Insn::IfACmp { op, target } => {
            emitter.load(elem - 2, WasmKind::I32);
            emitter.load(elem - 1, WasmKind::I32);
            emitter.code.push(match op {
                CmpOp::Eq => 0x46,
                _ => 0x47,
            });
            emitter.code.push(0x04);
            emitter.code.push(0x40);
            emitter.code.push(0x41);
            emitter.emit_i32(*target as i32);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.pc_local);
            emitter.code.push(0x05);
            emitter.code.push(0x41);
            emitter.emit_i32(pc as i32 + 1);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.pc_local);
            emitter.code.push(0x0B);
            emitter.code.push(0x0C);
            emitter.emit_u32(blocks as u32 - pc as u32);
            return Ok(true);
        }
        Insn::IfNull { target, non_null } => {
            emitter.load(elem - 1, WasmKind::I32);
            emitter.code.push(0x45); // i32.eqz → 1 when null
            if *non_null {
                emitter.code.push(0x45); // take when non-null
            }
            emitter.code.push(0x04);
            emitter.code.push(0x40);
            emitter.code.push(0x41);
            emitter.emit_i32(*target as i32);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.pc_local);
            emitter.code.push(0x05);
            emitter.code.push(0x41);
            emitter.emit_i32(pc as i32 + 1);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.pc_local);
            emitter.code.push(0x0B);
            emitter.code.push(0x0C);
            emitter.emit_u32(blocks as u32 - pc as u32);
            return Ok(true);
        }
        Insn::Goto { target } => {
            emitter.jump_to(*target, pc);
            return Ok(true);
        }
        Insn::TableSwitch {
            min,
            targets,
            default,
        } => {
            emitter.load(elem - 1, WasmKind::I32);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.scratch_i32[0]);
            emitter.code.push(0x41);
            emitter.emit_i32(*default as i32);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.pc_local);
            for (index, target) in targets.iter().enumerate() {
                emitter.code.push(0x20);
                emitter.emit_u32(emitter.scratch_i32[0]);
                emitter.code.push(0x41);
                emitter.emit_i32(min.wrapping_add(index as i32));
                emitter.code.push(0x46); // i32.eq
                emitter.code.push(0x04);
                emitter.code.push(0x40);
                emitter.code.push(0x41);
                emitter.emit_i32(*target as i32);
                emitter.code.push(0x21);
                emitter.emit_u32(emitter.pc_local);
                emitter.code.push(0x0B);
            }
            emitter.code.push(0x0C);
            emitter.emit_u32(blocks as u32 - pc as u32);
            return Ok(true);
        }
        Insn::LookupSwitch {
            keys,
            targets,
            default,
        } => {
            emitter.load(elem - 1, WasmKind::I32);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.scratch_i32[0]);
            emitter.code.push(0x41);
            emitter.emit_i32(*default as i32);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.pc_local);
            for (key, target) in keys.iter().zip(targets.iter()) {
                emitter.code.push(0x20);
                emitter.emit_u32(emitter.scratch_i32[0]);
                emitter.code.push(0x41);
                emitter.emit_i32(*key);
                emitter.code.push(0x46);
                emitter.code.push(0x04);
                emitter.code.push(0x40);
                emitter.code.push(0x41);
                emitter.emit_i32(*target as i32);
                emitter.code.push(0x21);
                emitter.emit_u32(emitter.pc_local);
                emitter.code.push(0x0B);
            }
            emitter.code.push(0x0C);
            emitter.emit_u32(blocks as u32 - pc as u32);
            return Ok(true);
        }
        Insn::IShl | Insn::IShr | Insn::IUShr | Insn::IAnd | Insn::IOr | Insn::IXor => {
            let opcode = match insn {
                Insn::IShl => 0x74,  // i32.shl
                Insn::IShr => 0x75,  // i32.shr_s
                Insn::IUShr => 0x76, // i32.shr_u
                Insn::IAnd => 0x71,
                Insn::IOr => 0x72,
                _ => 0x73, // i32.xor
            };
            emitter.begin_result(elem - 2);
            emitter.load(elem - 2, WasmKind::I32);
            emitter.load(elem - 1, WasmKind::I32);
            emitter.code.push(opcode);
            emitter.end_result(elem - 2, WasmKind::I32);
        }
        Insn::I2B | Insn::I2C | Insn::I2S => {
            // The MVP has no sign-extension instruction, so each narrowing is
            // the JVMS arithmetic shift/mask sequence.
            emitter.begin_result(elem - 1);
            emitter.load(elem - 1, WasmKind::I32);
            match insn {
                Insn::I2B | Insn::I2S => {
                    let shift = if matches!(insn, Insn::I2B) { 24 } else { 16 };
                    emitter.code.push(0x41); // i32.const
                    emitter.emit_i32(shift);
                    emitter.code.push(0x74); // i32.shl
                    emitter.code.push(0x41);
                    emitter.emit_i32(shift);
                    emitter.code.push(0x75); // i32.shr_s
                }
                _ => {
                    emitter.code.push(0x41);
                    emitter.emit_i32(0xFFFF);
                    emitter.code.push(0x71); // i32.and
                }
            }
            emitter.end_result(elem - 1, WasmKind::I32);
        }
        Insn::FRem => {
            return unsupported(
                "frem has no WebAssembly MVP opcode (only integer div/rem exist)",
            )
        }
        Insn::DupX1 => {
            // `..., a, b` → `..., b, a, b`: three 64-bit cell moves.
            if elem < 2 {
                return Err(VmError::VerifyStackUnderflow {
                    offset: method.offsets[pc],
                });
            }
            emitter.load_bits(elem - 2);
            emitter.code.push(0x21); // local.set
            emitter.emit_u32(emitter.scratch_i64[0]);
            emitter.load_bits(elem - 1);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.scratch_i64[1]);
            emitter.begin_result(elem - 2);
            emitter.code.push(0x20);
            emitter.emit_u32(emitter.scratch_i64[1]);
            emitter.end_result(elem - 2, WasmKind::I64);
            emitter.begin_result(elem - 1);
            emitter.code.push(0x20);
            emitter.emit_u32(emitter.scratch_i64[0]);
            emitter.end_result(elem - 1, WasmKind::I64);
            emitter.begin_result(elem);
            emitter.code.push(0x20);
            emitter.emit_u32(emitter.scratch_i64[1]);
            emitter.end_result(elem, WasmKind::I64);
        }
        Insn::DupX2 | Insn::Dup2X1 | Insn::Dup2X2 => {
            return unsupported("dup_x2/dup2_x1/dup2_x2 stack form is not statically known")
        }
        Insn::NewObject { .. }
        | Insn::InvokeInit { .. }
        | Insn::InvokeSuperInit
        | Insn::InvokeEnumInit
        | Insn::AThrow => {
            return unsupported(
                "`new`/`invokespecial <init>`/`athrow` runs on the bounded Tier-2 bytecode VM \
                 interpreter instead of WASM MVP lowering",
            )
        }
        Insn::NewArray { .. } | Insn::ArrayLength | Insn::ArrayLoad(_) | Insn::ArrayStore(_) => {
            return unsupported(
                "arena arrays run on the bounded Tier-2 bytecode VM interpreter",
            )
        }
        Insn::CheckCast { .. }
        | Insn::InstanceOf { .. }
        | Insn::StringConcat { .. }
        | Insn::RecordObjectMethod { .. }
        | Insn::MakeLambda { .. }
        | Insn::InvokeSam { .. }
        | Insn::PureJdkCall(_)
        | Insn::LdcClass(_)
        | Insn::PureConst(_)
        | Insn::ReadVec3Coord(_)
        | Insn::ReadAabbCoord(_) => {
            return unsupported(
                "runtime type checks / allowlisted invokedynamic run on the bounded \
                 Tier-2 bytecode VM interpreter",
            )
        }
        Insn::GetField(_) | Insn::PutField(_) | Insn::GetStatic(_) | Insn::PutStatic(_) => {
            return unsupported("mod-owned field access has no WebAssembly lowering yet")
        }
        Insn::Invoke(kind) => {
            lower_wasm_call(emitter, LoweredCall::Narrow(*kind), elem)?;
        }
        Insn::InvokeMod(kind) => {
            lower_wasm_call(emitter, LoweredCall::Mod(*kind), elem)?;
        }
        Insn::Return => {
            emitter.code.push(0x0F); // return
            return Ok(true);
        }
        Insn::IReturn => {
            emitter.load(elem - 1, WasmKind::I32);
            emitter.code.push(0x0F);
            return Ok(true);
        }
        Insn::FReturn => {
            emitter.load(elem - 1, WasmKind::F32);
            emitter.code.push(0x0F);
            return Ok(true);
        }
        Insn::LReturn => {
            emitter.load(elem - 1, WasmKind::I64);
            emitter.code.push(0x0F);
            return Ok(true);
        }
        Insn::DReturn => {
            emitter.load(elem - 1, WasmKind::F64);
            emitter.code.push(0x0F);
            return Ok(true);
        }
        Insn::AReturn => {
            emitter.load(elem - 1, WasmKind::I32);
            emitter.code.push(0x0F);
            return Ok(true);
        }
    }
    Ok(false)
}

/// Lower one host call according to the emitter's import contract: load the
/// arguments in the layout the contract declares, call the import, and map its
/// result back onto the JVM operand stack (store it, invert a status into a
/// JVM `boolean`, or drop a status the JVM method never sees).
fn lower_wasm_call(
    emitter: &mut WasmEmitter,
    call: LoweredCall,
    elem: usize,
) -> Result<(), VmError> {
    let binding = call.binding(emitter.abi)?;
    // The JVM receiver/arguments (receiver first). These — not the contract
    // signature — decide which operand-stack cells the call consumes.
    let jvm_params = call.params();
    if jvm_params
        .iter()
        .chain(binding.result.iter())
        .any(|ty| *ty == WideType::Str)
    {
        return Err(VmError::UnsupportedWasmLowering(
            "string-typed host call needs a data segment and is not lowered",
        ));
    }
    if elem < jvm_params.len() {
        return Err(VmError::StackUnderflow);
    }
    if matches!(binding.layout, ImportLayout::EventField(_))
        && !matches!(jvm_params.first(), Some(WideType::Ref))
    {
        return Err(VmError::UnsupportedWasmLowering(
            "a rev-3 event field accessor needs a reference context handle",
        ));
    }
    // Interning must happen before argument loads so the import index is
    // stable in the type/import sections.
    let index = emitter.import_index(call, binding.clone());
    let base = elem - jvm_params.len();
    let mut first_argument = 0usize;
    if let ImportLayout::EventField(field_id) = binding.layout {
        // Context handle first, then the contract's field selector, then the
        // JVM argument.
        emitter.load(base, WasmKind::of(jvm_params[0]));
        emitter.code.push(0x41); // i32.const
        emitter.emit_i32(field_id);
        first_argument = 1;
    }
    for (offset, ty) in jvm_params.iter().enumerate().skip(first_argument) {
        emitter.load(base + offset, WasmKind::of(*ty));
    }
    emitter.code.push(0x10); // call
    emitter.emit_u32(index as u32);
    match (binding.result, binding.bridge) {
        (None, _) => {}
        (Some(_), ImportResultBridge::DropStatus) => {
            // The contract's status has no JVM counterpart (the method is
            // `void`); the host still observed the mutation.
            emitter.code.push(0x1A); // drop
        }
        (Some(result_ty), ImportResultBridge::Same) => {
            emitter.store_stack_value(base, WasmKind::of(result_ty));
        }
        (Some(_), ImportResultBridge::StatusAsBool) => {
            emitter.code.push(0x45); // i32.eqz — `0 == success` → `true`
            emitter.store_stack_value(base, WasmKind::I32);
        }
    }
    Ok(())
}

impl WasmEmitter {
    /// A scratch local able to hold one value of `kind`.
    fn scratch_for(&self, kind: WasmKind) -> u32 {
        match kind {
            WasmKind::I32 => self.scratch_i32[0],
            WasmKind::I64 => self.scratch_i64[0],
            WasmKind::F32 => self.scratch_f32,
            WasmKind::F64 => self.scratch_f64,
        }
    }
}

// ---------------------------------------------------------------------------
// Test-support `.class` assembler
// ---------------------------------------------------------------------------

/// Minimal JVMS §4 `.class` assembler used to construct real
/// `0xCAFEBABE` class binaries in tests — deterministic, offline, and
/// toolchain-independent (no `javac` required). It emits a valid
/// `public` class extending `java/lang/Object` whose methods each carry
/// a single well-formed `Code` attribute.
///
/// This is a test-support utility: it validates nothing beyond the
/// constant-pool index space, so tests can deliberately build hostile or
/// malformed classes (bad branch targets, disallowed opcodes, Runtime/
/// JNDI method refs) to exercise the verifier's fail-closed paths.
pub mod testkit {
    use std::collections::HashMap;

    /// One constant-pool item.
    #[derive(Clone, Debug)]
    enum CpItem {
        Utf8(Vec<u8>),
        Integer(i32),
        Float(f32),
        Long(i64),
        Double(f64),
        /// The second slot a `CONSTANT_Long`/`Double` occupies (JVMS §4.4.5).
        Empty,
        Class(u16),
        FieldRef {
            class_index: u16,
            nat_index: u16,
        },
        String(u16),
        Methodref {
            class_index: u16,
            nat_index: u16,
        },
        InterfaceMethodref {
            class_index: u16,
            nat_index: u16,
        },
        NameAndType {
            name_index: u16,
            descriptor_index: u16,
        },
    }

    /// Constant-pool assembler with index lookup for the builder.
    #[derive(Default)]
    #[derive(Clone)]
    pub struct Cp {
        items: Vec<CpItem>,
        utf8: HashMap<Vec<u8>, u16>,
    }

    impl Cp {
        pub fn new() -> Self {
            Self::default()
        }

        fn push(&mut self, item: CpItem) -> u16 {
            let index = (self.items.len() + 1) as u16;
            self.items.push(item);
            index
        }

        /// `CONSTANT_Utf8`.
        pub fn utf8(&mut self, s: &str) -> u16 {
            if let Some(&i) = self.utf8.get(s.as_bytes()) {
                return i;
            }
            let index = self.push(CpItem::Utf8(s.as_bytes().to_vec()));
            self.utf8.insert(s.as_bytes().to_vec(), index);
            index
        }

        /// `CONSTANT_Integer`.
        pub fn int(&mut self, v: i32) -> u16 {
            self.push(CpItem::Integer(v))
        }

        /// `CONSTANT_Float`.
        pub fn float(&mut self, v: f32) -> u16 {
            self.push(CpItem::Float(v))
        }

        /// `CONSTANT_Long` (dual-slot: reserves the next pool index).
        pub fn long(&mut self, v: i64) -> u16 {
            let index = self.push(CpItem::Long(v));
            self.push(CpItem::Empty);
            index
        }

        /// `CONSTANT_Double` (dual-slot: reserves the next pool index).
        pub fn double(&mut self, v: f64) -> u16 {
            let index = self.push(CpItem::Double(v));
            self.push(CpItem::Empty);
            index
        }

        /// `CONSTANT_Fieldref` → index for `getfield`/`putfield`/`getstatic`/
        /// `putstatic`.
        pub fn field_ref(&mut self, class: &str, name: &str, descriptor: &str) -> u16 {
            let class_index = self.class(class);
            let nat_index = self.name_and_type(name, descriptor);
            self.push(CpItem::FieldRef {
                class_index,
                nat_index,
            })
        }

        /// `CONSTANT_Class` for an internal name.
        pub fn class(&mut self, internal: &str) -> u16 {
            let name_index = self.utf8(internal);
            self.push(CpItem::Class(name_index))
        }

        /// `CONSTANT_String` for `ldc`.
        pub fn string(&mut self, s: &str) -> u16 {
            let utf8_index = self.utf8(s);
            self.push(CpItem::String(utf8_index))
        }

        /// `CONSTANT_NameAndType`.
        pub fn name_and_type(&mut self, name: &str, descriptor: &str) -> u16 {
            let name_index = self.utf8(name);
            let descriptor_index = self.utf8(descriptor);
            self.push(CpItem::NameAndType {
                name_index,
                descriptor_index,
            })
        }

        /// `CONSTANT_Methodref` → index for `invokevirtual`/`invokestatic`.
        pub fn method_ref(&mut self, class: &str, name: &str, descriptor: &str) -> u16 {
            let class_index = self.class(class);
            let nat_index = self.name_and_type(name, descriptor);
            self.push(CpItem::Methodref {
                class_index,
                nat_index,
            })
        }

        /// `CONSTANT_InterfaceMethodref` → index for `invokeinterface`.
        pub fn interface_method_ref(&mut self, class: &str, name: &str, descriptor: &str) -> u16 {
            let class_index = self.class(class);
            let nat_index = self.name_and_type(name, descriptor);
            self.push(CpItem::InterfaceMethodref {
                class_index,
                nat_index,
            })
        }

        /// `constant_pool_count` value for the header.
        pub fn count(&self) -> u16 {
            (self.items.len() + 1) as u16
        }

        fn encode(&self) -> Vec<u8> {
            let mut out = Vec::new();
            for item in &self.items {
                match item {
                    CpItem::Utf8(bytes) => {
                        out.push(1);
                        out.extend((bytes.len() as u16).to_be_bytes());
                        out.extend(bytes);
                    }
                    CpItem::Integer(v) => {
                        out.push(3);
                        out.extend(v.to_be_bytes());
                    }
                    CpItem::Float(v) => {
                        out.push(4);
                        out.extend(v.to_bits().to_be_bytes());
                    }
                    CpItem::Long(v) => {
                        out.push(5);
                        out.extend(v.to_be_bytes());
                    }
                    CpItem::Double(v) => {
                        out.push(6);
                        out.extend(v.to_bits().to_be_bytes());
                    }
                    CpItem::Empty => {}
                    CpItem::FieldRef {
                        class_index,
                        nat_index,
                    } => {
                        out.push(9);
                        out.extend(class_index.to_be_bytes());
                        out.extend(nat_index.to_be_bytes());
                    }
                    CpItem::Class(name_index) => {
                        out.push(7);
                        out.extend(name_index.to_be_bytes());
                    }
                    CpItem::String(utf8_index) => {
                        out.push(8);
                        out.extend(utf8_index.to_be_bytes());
                    }
                    CpItem::Methodref {
                        class_index,
                        nat_index,
                    }
                    | CpItem::InterfaceMethodref {
                        class_index,
                        nat_index,
                    } => {
                        out.push(if matches!(item, CpItem::Methodref { .. }) {
                            10
                        } else {
                            11
                        });
                        out.extend(class_index.to_be_bytes());
                        out.extend(nat_index.to_be_bytes());
                    }
                    CpItem::NameAndType {
                        name_index,
                        descriptor_index,
                    } => {
                        out.push(12);
                        out.extend(name_index.to_be_bytes());
                        out.extend(descriptor_index.to_be_bytes());
                    }
                }
            }
            out
        }
    }

    /// One method to emit: a `Code` attribute wrapping raw bytecode.
    #[derive(Clone, Debug)]
    pub struct MethodSpec {
        pub name: String,
        pub descriptor: String,
        pub access_flags: u16,
        pub max_stack: u16,
        pub max_locals: u16,
        pub code: Vec<u8>,
        pub exception_table: Vec<(u16, u16, u16, u16)>,
    }

    impl MethodSpec {
        /// `public` (non-static) method with `code` — the common case for
        /// event-hook fixtures.
        pub fn new(
            name: &str,
            descriptor: &str,
            max_stack: u16,
            max_locals: u16,
            code: Vec<u8>,
        ) -> Self {
            Self {
                name: name.to_string(),
                descriptor: descriptor.to_string(),
                access_flags: 0x0001,
                max_stack,
                max_locals,
                code,
                exception_table: Vec::new(),
            }
        }

        pub fn with_exception_table(
            mut self,
            exception_table: Vec<(u16, u16, u16, u16)>,
        ) -> Self {
            self.exception_table = exception_table;
            self
        }

        /// `public static` variant.
        pub fn static_method(
            name: &str,
            descriptor: &str,
            max_stack: u16,
            max_locals: u16,
            code: Vec<u8>,
        ) -> Self {
            let mut m = Self::new(name, descriptor, max_stack, max_locals, code);
            m.access_flags = 0x0009;
            m
        }
    }

    /// Emit a complete JVMS §4 `.class` binary: `public` class
    /// `internal_name` extending `java/lang/Object`, no fields, the given
    /// methods each carrying exactly one `Code` attribute (no exception
    /// table, no nested attributes), no class attributes.
    pub fn assemble_class(internal_name: &str, cp: &Cp, methods: &[MethodSpec]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(0xCAFE_BABEu32.to_be_bytes());
        out.extend(0u16.to_be_bytes()); // minor
        out.extend(61u16.to_be_bytes()); // major (Java 17)
        out.extend(cp.count().to_be_bytes());
        out.extend(cp.encode());
        out.extend(0x0021u16.to_be_bytes()); // ACC_PUBLIC | ACC_SUPER
        out.extend(find_class_index(cp, internal_name).to_be_bytes());
        out.extend(find_class_index(cp, "java/lang/Object").to_be_bytes());
        out.extend(0u16.to_be_bytes()); // interfaces_count
        out.extend(0u16.to_be_bytes()); // fields_count
        out.extend((methods.len() as u16).to_be_bytes());
        for m in methods {
            out.extend(m.access_flags.to_be_bytes());
            out.extend(find_utf8_index(cp, &m.name).to_be_bytes());
            out.extend(find_utf8_index(cp, &m.descriptor).to_be_bytes());
            out.extend(1u16.to_be_bytes()); // attributes_count: just Code
            out.extend(find_utf8_index(cp, "Code").to_be_bytes());
            let mut code_attr = Vec::new();
            code_attr.extend(m.max_stack.to_be_bytes());
            code_attr.extend(m.max_locals.to_be_bytes());
            code_attr.extend((m.code.len() as u32).to_be_bytes());
            code_attr.extend(&m.code);
            code_attr.extend((m.exception_table.len() as u16).to_be_bytes());
            for &(start_pc, end_pc, handler_pc, catch_type) in &m.exception_table {
                code_attr.extend(start_pc.to_be_bytes());
                code_attr.extend(end_pc.to_be_bytes());
                code_attr.extend(handler_pc.to_be_bytes());
                code_attr.extend(catch_type.to_be_bytes());
            }
            code_attr.extend(0u16.to_be_bytes()); // attributes_count
            out.extend((code_attr.len() as u32).to_be_bytes());
            out.extend(code_attr);
        }
        out.extend(0u16.to_be_bytes()); // class attributes_count
        out
    }

    fn find_utf8_index(cp: &Cp, s: &str) -> u16 {
        for (index, item) in (1u16..).zip(&cp.items) {
            if let CpItem::Utf8(bytes) = item {
                if bytes == s.as_bytes() {
                    return index;
                }
            }
        }
        panic!("testkit: utf8 {s:?} was not interned in the pool");
    }

    fn find_class_index(cp: &Cp, internal: &str) -> u16 {
        let name_index = find_utf8_index(cp, internal);
        for (index, item) in (1u16..).zip(&cp.items) {
            if let CpItem::Class(n) = item {
                if *n == name_index {
                    return index;
                }
            }
        }
        panic!("testkit: class {internal:?} was not interned in the pool");
    }

    /// Convenience wrapper: builds the pool for a class whose members
    /// are fully described by `methods` plus any extra interning the
    /// caller performs on the returned `Cp` first.
    ///
    /// Usage:
    /// ```text
    /// let mut a = ClassAssembler::new("com/acme/Hook");
    /// let mr = a.cp.method_ref("megu/api/Event", "getDamage", "()F");
    /// let bytes = a.finish(&[MethodSpec::new("onDamage", "(Lmegu/api/Event;)V", 4, 2, code)]);
    /// ```
    #[derive(Clone)]
    pub struct ClassAssembler {
        /// The constant pool under construction — intern strings,
        /// classes, and method refs here, then call [`Self::finish`].
        pub cp: Cp,
        internal_name: String,
    }

    impl ClassAssembler {
        pub fn new(internal_name: &str) -> Self {
            let mut cp = Cp::new();
            cp.class(internal_name);
            cp.class("java/lang/Object");
            cp.utf8("Code");
            Self {
                cp,
                internal_name: internal_name.to_string(),
            }
        }

        /// Serialize to real `.class` bytes. Method names, descriptors,
        /// and the `Code` attribute name are interned automatically.
        pub fn finish(mut self, methods: &[MethodSpec]) -> Vec<u8> {
            for m in methods {
                self.cp.utf8(&m.name);
                self.cp.utf8(&m.descriptor);
            }
            assemble_class(&self.internal_name, &self.cp, methods)
        }
    }
}

// ---------------------------------------------------------------------------
// Unit tests: widened verifier/executor, mod-owned fields, host calls, WASM
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::testkit::{ClassAssembler, MethodSpec};
    use super::*;

    // JVMS §6 opcodes used by the fixtures.
    const NOP: u8 = 0x00;
    const ICONST_0: u8 = 0x03;
    const ICONST_1: u8 = 0x04;
    const LCONST_1: u8 = 0x0A;
    const DCONST_1: u8 = 0x0F;
    const BIPUSH: u8 = 0x10;
    const LDC2_W: u8 = 0x14;
    const ILOAD_0: u8 = 0x1A;
    const ILOAD_1: u8 = 0x1B;
    const ILOAD_2: u8 = 0x1C;
    const ILOAD_3: u8 = 0x1D;
    const LLOAD_0: u8 = 0x1E;
    const LLOAD_2: u8 = 0x20;
    const ALOAD_0: u8 = 0x2A;
    const ALOAD_1: u8 = 0x2B;
    const ISTORE_2: u8 = 0x3D;
    const ISTORE_3: u8 = 0x3E;
    const LSTORE_2: u8 = 0x41;
    const IADD: u8 = 0x60;
    const LADD: u8 = 0x61;
    const DADD: u8 = 0x63;
    const LSHL: u8 = 0x79;
    const LUSHR: u8 = 0x7D;
    const IINC: u8 = 0x84;
    const I2L: u8 = 0x85;
    const I2F: u8 = 0x86;
    const L2I: u8 = 0x88;
    const F2I: u8 = 0x8B;
    const D2I: u8 = 0x8E;
    const LCMP: u8 = 0x94;
    const FCMPG: u8 = 0x96;
    const DCMPL: u8 = 0x97;
    const DCMPG: u8 = 0x98;
    const IFGE: u8 = 0x9C;
    const IFLE: u8 = 0x9E;
    const GOTO: u8 = 0xA7;
    const IRETURN: u8 = 0xAC;
    const LRETURN: u8 = 0xAD;
    const DRETURN: u8 = 0xAF;
    const RETURN: u8 = 0xB1;
    const GETSTATIC: u8 = 0xB2;
    const PUTSTATIC: u8 = 0xB3;
    const GETFIELD: u8 = 0xB4;
    const PUTFIELD: u8 = 0xB5;
    const INVOKEVIRTUAL: u8 = 0xB6;
    const INVOKESTATIC: u8 = 0xB8;
    const INVOKEINTERFACE: u8 = 0xB9;
    const TABLESWITCH: u8 = 0xAA;
    const LOOKUPSWITCH: u8 = 0xAB;

    fn bc(single: u8) -> [u8; 1] {
        [single]
    }

    fn code(parts: &[&[u8]]) -> Vec<u8> {
        parts.concat()
    }

    fn invoke(opcode: u8, index: u16) -> [u8; 3] {
        let [hi, lo] = index.to_be_bytes();
        [opcode, hi, lo]
    }

    fn invokeinterface(index: u16, count: u8) -> [u8; 5] {
        let [hi, lo] = index.to_be_bytes();
        [INVOKEINTERFACE, hi, lo, count, 0]
    }

    fn field(opcode: u8, index: u16) -> [u8; 3] {
        let [hi, lo] = index.to_be_bytes();
        [opcode, hi, lo]
    }

    fn ldc2(index: u16) -> [u8; 3] {
        let [hi, lo] = index.to_be_bytes();
        [LDC2_W, hi, lo]
    }

    fn branch(opcode: u8, delta: i16) -> [u8; 3] {
        let [hi, lo] = delta.to_be_bytes();
        [opcode, hi, lo]
    }

    fn s4(value: i32) -> [u8; 4] {
        value.to_be_bytes()
    }

    fn parse(bytes: &[u8]) -> ParsedClassMethods {
        parse_class_methods(bytes).expect("fixture class must parse")
    }

    /// A widened host that answers each exercised multi-subsystem call.
    #[derive(Default)]
    struct WideHost {
        calls: Vec<ModHostCall>,
        entity_x: f64,
        game_time: i64,
        rng: i32,
        stack_count: i32,
        client_side: i32,
    }

    impl SubsetVmHost for WideHost {
        fn call(&mut self, kind: HostCallKind, _args: &[VmValue]) -> Result<Option<VmValue>, VmError> {
            Err(VmError::HostError(format!(
                "narrow call {kind:?} is not part of the wide fixture"
            )))
        }
    }

    impl WideSubsetVmHost for WideHost {
        fn call_wide(
            &mut self,
            kind: ModHostCall,
            args: &[WideValue],
        ) -> Result<Option<WideValue>, VmError> {
            self.calls.push(kind);
            Ok(match kind {
                ModHostCall::EntityGetPosX => Some(WideValue::Double(self.entity_x)),
                ModHostCall::LevelGetGameTime => Some(WideValue::Long(self.game_time)),
                ModHostCall::LevelIsClientSide => Some(WideValue::Int(self.client_side)),
                ModHostCall::RandomNextInt => Some(WideValue::Int(self.rng)),
                ModHostCall::ItemStackGetCount => Some(WideValue::Int(self.stack_count)),
                ModHostCall::MathClampInt => {
                    let (WideValue::Int(value), WideValue::Int(low), WideValue::Int(high)) =
                        (&args[0], &args[1], &args[2])
                    else {
                        return Err(VmError::HostError("clamp args".into()));
                    };
                    Some(WideValue::Int((*value).clamp(*low, *high)))
                }
                other => {
                    return Err(VmError::HostError(format!(
                        "unexpected wide call {other:?}"
                    )))
                }
            })
        }
    }

    fn wide_run(
        bytes: &[u8],
        name: &str,
        descriptor: &str,
        args: &[WideValue],
        host: &mut WideHost,
    ) -> WideVmResult {
        let class = parse(bytes);
        let method = verify_wide_method(&class, name, descriptor).expect("method must verify");
        execute_verified_wide_method(&method, args, host, DEFAULT_FUEL).expect("method must run")
    }

    // -------------------------------------------------------------------
    // Allowlist self-consistency
    // -------------------------------------------------------------------

    /// Every multi-subsystem allowlist row's descriptor must parse to the
    /// row's own declared signature — a mismatched row would let a caller
    /// reach a host method the VM then type-checks against the wrong shape.
    #[test]
    fn mod_host_rules_match_their_signatures() {
        assert!(
            MOD_HOST_ALLOWLIST.len() >= 40,
            "the multi-subsystem allowlist must cover the whole surface"
        );
        for row in MOD_HOST_ALLOWLIST {
            let sig = row.kind.signature();
            for descriptor in row.descriptors {
                assert!(
                    sig.matches_descriptor(descriptor),
                    "{:?} declares {descriptor} but its signature is {:?}->{:?}",
                    row.kind,
                    sig.params,
                    sig.result
                );
            }
            assert!(
                !row.classes.is_empty() && !row.names.is_empty(),
                "{:?} has an empty class/name set",
                row.kind
            );
        }
        // Every declared kind must be reachable through at least one row.
        let mut kinds: Vec<ModHostCall> = MOD_HOST_ALLOWLIST.iter().map(|r| r.kind).collect();
        kinds.sort_by_key(|kind| kind.as_str());
        kinds.dedup();
        assert_eq!(kinds.len(), MOD_HOST_ALLOWLIST.len());
    }

    /// Import names are derived, deterministic, and unique.
    #[test]
    fn host_import_names_are_derived_snake_case() {
        assert_eq!(ModHostCall::EntityGetPosX.import_name(), "host_entity_get_pos_x");
        assert_eq!(
            ModHostCall::ItemStackIsTag.import_name(),
            "host_item_stack_is_tag"
        );
        assert_eq!(ModHostCall::MathClampDouble.import_name(), "host_math_clamp_double");
        assert_eq!(HostCallKind::EventGetDamage.import_name(), "host_event_get_damage");
        let mut names: Vec<String> = MOD_HOST_ALLOWLIST
            .iter()
            .map(|row| row.kind.import_name())
            .collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), MOD_HOST_ALLOWLIST.len());
    }

    #[test]
    fn method_descriptors_parse_and_reject_garbage() {
        let parsed = parse_method_descriptor("(IJ)[Ljava/lang/String;").expect("parses");
        assert_eq!(
            parsed.params,
            vec![WideType::Int, WideType::Long]
        );
        assert_eq!(parsed.result, Some(WideType::Ref));
        let parsed = parse_method_descriptor("(Ljava/lang/String;D)V").expect("parses");
        assert_eq!(parsed.params, vec![WideType::Str, WideType::Double]);
        assert_eq!(parsed.result, None);
        for bad in ["", "I", "()", "(V)V", "(I", "(I)VV", "(I)Q"] {
            assert!(parse_method_descriptor(bad).is_none(), "{bad:?}");
        }
    }

    // -------------------------------------------------------------------
    // long / double
    // -------------------------------------------------------------------

    #[test]
    fn long_arithmetic_uses_dual_slot_values() {
        let mut a = ClassAssembler::new("com/example/LongMath");
        let seven = a.cp.long(7);
        // ldc2_w 7L; lconst_1; ladd; lreturn -> 8
        let body = code(&[&ldc2(seven), &bc(LCONST_1), &bc(LADD), &bc(LRETURN)]);
        let bytes = a.finish(&[MethodSpec::static_method("calc", "()J", 4, 0, body)]);
        let mut host = WideHost::default();
        let result = wide_run(&bytes, "calc", "()J", &[], &mut host);
        assert_eq!(result.return_value, Some(WideValue::Long(8)));

        // The same method must NOT run on the narrow executor, which would
        // otherwise invent a category-1 meaning for a category-2 value.
        let class = parse(&bytes);
        let method = verify_wide_method(&class, "calc", "()J").unwrap();
        assert!(method.needs_widened_executor());
        let mut host = WideHost::default();
        let error = execute_verified_method(&method, &[], &mut host, DEFAULT_FUEL)
            .expect_err("wide instructions must not narrow");
        assert!(matches!(error, VmError::TypeMismatch(_)), "{error:?}");
    }

    #[test]
    fn long_divide_wraps_on_min_div_minus_one() {
        let mut a = ClassAssembler::new("com/example/LongDiv");
        let min = a.cp.long(i64::MIN);
        let body = code(&[&ldc2(min), &bc(LCONST_1), &bc(0x75), &bc(0x6D), &bc(LRETURN)]);
        // ldc2_w MIN; lconst_1; lneg; ldiv; lreturn -> MIN / -1 == MIN
        let bytes = a.finish(&[MethodSpec::static_method("calc", "()J", 6, 0, body)]);
        let mut host = WideHost::default();
        let result = wide_run(&bytes, "calc", "()J", &[], &mut host);
        assert_eq!(result.return_value, Some(WideValue::Long(i64::MIN)));

        // Zero divisor is a clean error, never a panic.
        let a = ClassAssembler::new("com/example/LongDivZero");
        let body = code(&[&bc(LCONST_1), &bc(0x09), &bc(0x6D), &bc(LRETURN)]);
        let bytes = a.finish(&[MethodSpec::static_method("calc", "()J", 4, 0, body)]);
        let class = parse(&bytes);
        let method = verify_wide_method(&class, "calc", "()J").unwrap();
        let mut host = WideHost::default();
        assert_eq!(
            execute_verified_wide_method(&method, &[], &mut host, DEFAULT_FUEL)
                .expect_err("long divide by zero"),
            VmError::ArithmeticDivByZero
        );
    }

    #[test]
    fn long_shifts_mask_the_distance_to_six_bits() {
        // (JI)J: lload_0; iload_2; lushr; lreturn
        let body = code(&[&bc(LLOAD_0), &bc(ILOAD_2), &bc(LUSHR), &bc(LRETURN)]);
        let a = ClassAssembler::new("com/example/LongShift");
        let bytes = a.finish(&[MethodSpec::static_method("calc", "(JI)J", 4, 3, body)]);
        let mut host = WideHost::default();
        // -1 >>> 63 == 1, and 64 is masked to 0 like the JVM.
        let result = wide_run(
            &bytes,
            "calc",
            "(JI)J",
            &[WideValue::Long(-1), WideValue::Int(63)],
            &mut host,
        );
        assert_eq!(result.return_value, Some(WideValue::Long(1)));
        let result = wide_run(
            &bytes,
            "calc",
            "(JI)J",
            &[WideValue::Long(-1), WideValue::Int(64)],
            &mut host,
        );
        assert_eq!(result.return_value, Some(WideValue::Long(-1)));

        // lshl keeps sign-preserving wrap.
        let body = code(&[&bc(LLOAD_0), &bc(ILOAD_2), &bc(LSHL), &bc(LRETURN)]);
        let a = ClassAssembler::new("com/example/LongShl");
        let bytes = a.finish(&[MethodSpec::static_method("calc", "(JI)J", 4, 3, body)]);
        let result = wide_run(
            &bytes,
            "calc",
            "(JI)J",
            &[WideValue::Long(1), WideValue::Int(62)],
            &mut host,
        );
        assert_eq!(
            result.return_value,
            Some(WideValue::Long(1i64 << 62))
        );
    }

    #[test]
    fn double_arithmetic_and_nan_comparison_polarity() {
        let mut a = ClassAssembler::new("com/example/DoubleMath");
        let quarter = a.cp.double(0.25);
        let body = code(&[&ldc2(quarter), &bc(DCONST_1), &bc(DADD), &bc(DRETURN)]);
        let bytes = a.finish(&[MethodSpec::static_method("calc", "()D", 4, 0, body)]);
        let mut host = WideHost::default();
        let result = wide_run(&bytes, "calc", "()D", &[], &mut host);
        assert_eq!(result.return_value, Some(WideValue::Double(1.25)));

        // dcmpl(NaN, NaN) == -1; dcmpg(NaN, NaN) == 1 (JVMS NaN polarity).
        let mut a = ClassAssembler::new("com/example/DoubleCmp");
        let nan = a.cp.double(f64::NAN);
        let g = code(&[&ldc2(nan), &ldc2(nan), &bc(DCMPG), &bc(IRETURN)]);
        let l = code(&[&ldc2(nan), &ldc2(nan), &bc(DCMPL), &bc(IRETURN)]);
        let bytes = a.finish(&[
            MethodSpec::static_method("g", "()I", 4, 0, g),
            MethodSpec::static_method("l", "()I", 4, 0, l),
        ]);
        assert_eq!(
            wide_run(&bytes, "g", "()I", &[], &mut host).return_value,
            Some(WideValue::Int(1))
        );
        assert_eq!(
            wide_run(&bytes, "l", "()I", &[], &mut host).return_value,
            Some(WideValue::Int(-1))
        );
        // fcmpg on NaN pushes 1.
        let mut a = ClassAssembler::new("com/example/FloatCmp");
        let fnan = a.cp.float(f32::NAN);
        let g = code(&[&[0x12, fnan as u8], &[0x12, fnan as u8], &bc(FCMPG), &bc(IRETURN)]);
        let bytes = a.finish(&[MethodSpec::static_method("g", "()I", 4, 0, g)]);
        assert_eq!(
            wide_run(&bytes, "g", "()I", &[], &mut host).return_value,
            Some(WideValue::Int(1))
        );
    }

    #[test]
    fn conversions_match_jvms_saturation_and_truncation() {
        let mut a = ClassAssembler::new("com/example/Convert");
        let big = a.cp.float(1e20);
        let neg = a.cp.float(-1e20);
        let nan = a.cp.float(f32::NAN);
        let wide = a.cp.double(1e300);
        // (I)I: iconst_1; i2l; l2i; ireturn -> 1
        let round_trip = code(&[&bc(ICONST_1), &bc(I2L), &bc(L2I), &bc(IRETURN)]);
        // ()I: ldc 1e20f; f2i; ireturn -> i32::MAX
        let saturate = code(&[&[0x12, big as u8], &bc(F2I), &bc(IRETURN)]);
        // ()I: ldc -1e20f; f2i; ireturn -> i32::MIN
        let saturate_neg = code(&[&[0x12, neg as u8], &bc(F2I), &bc(IRETURN)]);
        // ()I: ldc NaNf; f2i; ireturn -> 0
        let nan_to_zero = code(&[&[0x12, nan as u8], &bc(F2I), &bc(IRETURN)]);
        // ()I: ldc2_w 1e300; d2i; ireturn -> i32::MAX
        let double_saturate = code(&[&ldc2(wide), &bc(D2I), &bc(IRETURN)]);
        // ()F: iconst_1; i2f; freturn -> 1.0
        let int_to_float = code(&[&bc(ICONST_1), &bc(I2F), &bc(0xAE)]);
        let bytes = a.finish(&[
            MethodSpec::static_method("round_trip", "(I)I", 4, 1, round_trip),
            MethodSpec::static_method("saturate", "()I", 2, 0, saturate),
            MethodSpec::static_method("saturate_neg", "()I", 2, 0, saturate_neg),
            MethodSpec::static_method("nan_to_zero", "()I", 2, 0, nan_to_zero),
            MethodSpec::static_method("double_saturate", "()I", 4, 0, double_saturate),
            MethodSpec::static_method("int_to_float", "()F", 2, 0, int_to_float),
        ]);
        let mut host = WideHost::default();
        assert_eq!(
            wide_run(&bytes, "round_trip", "(I)I", &[WideValue::Int(1)], &mut host)
                .return_value,
            Some(WideValue::Int(1))
        );
        assert_eq!(
            wide_run(&bytes, "saturate", "()I", &[], &mut host).return_value,
            Some(WideValue::Int(i32::MAX))
        );
        assert_eq!(
            wide_run(&bytes, "saturate_neg", "()I", &[], &mut host).return_value,
            Some(WideValue::Int(i32::MIN))
        );
        assert_eq!(
            wide_run(&bytes, "nan_to_zero", "()I", &[], &mut host).return_value,
            Some(WideValue::Int(0))
        );
        assert_eq!(
            wide_run(&bytes, "double_saturate", "()I", &[], &mut host).return_value,
            Some(WideValue::Int(i32::MAX))
        );
        assert_eq!(
            wide_run(&bytes, "int_to_float", "()F", &[], &mut host).return_value,
            Some(WideValue::Float(1.0))
        );
    }

    #[test]
    fn lcmp_and_long_locals_round_trip_across_two_slots() {
        // (JJ)I: lload_0; lload_2; lcmp; ireturn
        let body = code(&[&bc(LLOAD_0), &bc(LLOAD_2), &bc(LCMP), &bc(IRETURN)]);
        let a = ClassAssembler::new("com/example/LongCmp");
        let bytes = a.finish(&[MethodSpec::static_method("cmp", "(JJ)I", 4, 4, body)]);
        let mut host = WideHost::default();
        for (left, right, want) in [(3i64, 7i64, -1), (7, 7, 0), (9, 7, 1), (i64::MIN, i64::MAX, -1)] {
            let result = wide_run(
                &bytes,
                "cmp",
                "(JJ)I",
                &[WideValue::Long(left), WideValue::Long(right)],
                &mut host,
            );
            assert_eq!(result.return_value, Some(WideValue::Int(want)), "{left} vs {right}");
        }

        // Dual-slot local store: (J)J: lload_0; lconst_1; ladd; lstore_2;
        // lload_2; lreturn
        let body = code(&[
            &bc(LLOAD_0),
            &bc(LCONST_1),
            &bc(LADD),
            &bc(LSTORE_2),
            &bc(LLOAD_2),
            &bc(LRETURN),
        ]);
        let a = ClassAssembler::new("com/example/LongLocal");
        let bytes = a.finish(&[MethodSpec::static_method("calc", "(J)J", 4, 4, body.clone())]);
        let result = wide_run(&bytes, "calc", "(J)J", &[WideValue::Long(41)], &mut host);
        assert_eq!(result.return_value, Some(WideValue::Long(42)));

        // A `long` store whose second slot is outside max_locals fails the
        // verifier instead of writing past the frame.
        let a = ClassAssembler::new("com/example/LongLocal");
        let bytes = a.finish(&[MethodSpec::static_method("calc", "(J)J", 4, 3, body)]);
        let class = parse(&bytes);
        assert_eq!(
            verify_wide_method(&class, "calc", "(J)J").expect_err("wide slot bound"),
            VmError::LocalIndexOutOfBounds { index: 2 }
        );
    }

    // -------------------------------------------------------------------
    // switches
    // -------------------------------------------------------------------

    /// A `tableswitch` body whose prologue leaves an `int` key on the stack.
    /// Default target returns 0; keys 0, 1, 2 return 10, 11, 12.
    fn table_switch_body(prologue: &[u8], extra_nops: usize) -> Vec<u8> {
        let at = prologue.len() + extra_nops;
        let mut switch = vec![TABLESWITCH];
        // The default operand starts on the next 4-byte boundary measured
        // from the start of the code array (JVMS §6.5).
        while !(at + switch.len()).is_multiple_of(4) {
            switch.push(0);
        }
        let base = at + switch.len() + 24; // default + low + high + 3 offsets
        switch.extend(s4((base - at) as i32));
        switch.extend(s4(0)); // low
        switch.extend(s4(2)); // high
        for index in 0..3usize {
            switch.extend(s4((base + 2 + 3 * index - at) as i32));
        }
        let mut body = prologue.to_vec();
        body.extend((0..extra_nops).map(|_| NOP));
        body.extend(switch);
        body.extend([ICONST_0, IRETURN]);
        body.extend([BIPUSH, 10, IRETURN]);
        body.extend([BIPUSH, 11, IRETURN]);
        body.extend([BIPUSH, 12, IRETURN]);
        body
    }

    /// A `lookupswitch` body whose prologue leaves an `int` key on the
    /// stack, matching `keys` in the given order (which must be ascending
    /// for the switch to be well formed).
    fn lookup_switch_body(prologue: &[u8], keys: &[i32]) -> Vec<u8> {
        let at = prologue.len();
        let mut switch = vec![LOOKUPSWITCH];
        while !(at + switch.len()).is_multiple_of(4) {
            switch.push(0);
        }
        let base = at + switch.len() + 8 + keys.len() * 8;
        switch.extend(s4((base - at) as i32));
        switch.extend(s4(keys.len() as i32));
        for (index, key) in keys.iter().enumerate() {
            switch.extend(s4(*key));
            switch.extend(s4((base + 2 + 3 * index - at) as i32));
        }
        let mut body = prologue.to_vec();
        body.extend(switch);
        body.extend([ICONST_0, IRETURN]);
        body.extend([BIPUSH, 10, IRETURN]);
        body.extend([BIPUSH, 11, IRETURN]);
        body.extend([BIPUSH, 12, IRETURN]);
        body
    }

    fn table_switch_class(extra_nops: usize) -> Vec<u8> {
        let body = table_switch_body(&[ILOAD_0], extra_nops);
        let a = ClassAssembler::new("com/example/TableSwitch");
        a.finish(&[MethodSpec::static_method("pick", "(I)I", 2, 1, body)])
    }

    fn lookup_switch_class(keys: &[i32]) -> Vec<u8> {
        let body = lookup_switch_body(&[ILOAD_0], keys);
        let a = ClassAssembler::new("com/example/LookupSwitch");
        a.finish(&[MethodSpec::static_method("pick", "(I)I", 2, 1, body)])
    }

    #[test]
    fn tableswitch_dispatches_with_alignment_padding() {
        for extra_nops in [0usize, 1, 2, 3] {
            let bytes = table_switch_class(extra_nops);
            let mut host = WideHost::default();
            for (key, want) in [(0, 10), (1, 11), (2, 12), (3, 0), (-5, 0)] {
                let result = wide_run(
                    &bytes,
                    "pick",
                    "(I)I",
                    &[WideValue::Int(key)],
                    &mut host,
                );
                assert_eq!(
                    result.return_value,
                    Some(WideValue::Int(want)),
                    "nops {extra_nops}, key {key}"
                );
            }
        }
    }

    #[test]
    fn lookupswitch_dispatches_and_rejects_unsorted_keys() {
        let bytes = lookup_switch_class(&[1, 2, 3]);
        let mut host = WideHost::default();
        for (key, want) in [(1, 10), (2, 11), (3, 12), (4, 0), (0, 0)] {
            let result = wide_run(&bytes, "pick", "(I)I", &[WideValue::Int(key)], &mut host);
            assert_eq!(result.return_value, Some(WideValue::Int(want)), "key {key}");
        }

        // Unsorted `match` keys are malformed bytecode (JVMS §6.5).
        let bytes = lookup_switch_class(&[2, 1, 3]);
        let class = parse(&bytes);
        let error = verify_wide_method(&class, "pick", "(I)I").expect_err("unsorted keys");
        assert!(matches!(error, VmError::MalformedSwitch { .. }), "{error:?}");
    }

    // -------------------------------------------------------------------
    // mod-owned fields
    // -------------------------------------------------------------------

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
            (0xC2u8, "monitorenter"),
            (0xC3, "monitorexit"),
            (0xC5, "multianewarray"),
            (0xA8, "jsr"),
            (0xA9, "ret"),
            (0xC4, "wide"),
            (0xC9, "jsr_w"),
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

    #[test]
    fn ifnull_and_if_acmp_branch_on_reference_handles() {
        // isNull(Ljava/lang/Object;)I: aload_0; ifnonnull L; iconst_1; ireturn;
        // L: iconst_0; ireturn
        let body = code(&[
            &bc(ALOAD_0),
            &branch(0xC7, 5), // ifnonnull -> offset 8
            &bc(ICONST_1),
            &bc(IRETURN),
            &bc(ICONST_0),
            &bc(IRETURN),
        ]);
        let a = ClassAssembler::new("com/example/NullCheck");
        let bytes = a.finish(&[MethodSpec::static_method("isNull", "(Ljava/lang/Object;)I", 2, 1, body)]);
        let mut host = WideHost::default();
        assert_eq!(
            wide_run(&bytes, "isNull", "(Ljava/lang/Object;)I", &[WideValue::Ref(0)], &mut host)
                .return_value,
            Some(WideValue::Int(1))
        );
        assert_eq!(
            wide_run(&bytes, "isNull", "(Ljava/lang/Object;)I", &[WideValue::Ref(9)], &mut host)
                .return_value,
            Some(WideValue::Int(0))
        );

        // acmp(Ljava/lang/Object;Ljava/lang/Object;)I:
        //   aload_0; aload_1; if_acmpne L; iconst_1; ireturn; L: iconst_0; ireturn
        let body = code(&[
            &bc(ALOAD_0),
            &bc(0x2B), // aload_1
            &branch(0xA6, 5),
            &bc(ICONST_1),
            &bc(IRETURN),
            &bc(ICONST_0),
            &bc(IRETURN),
        ]);
        let a = ClassAssembler::new("com/example/RefEq");
        let bytes = a.finish(&[MethodSpec::static_method(
            "same",
            "(Ljava/lang/Object;Ljava/lang/Object;)I",
            2,
            2,
            body,
        )]);
        let args = [WideValue::Ref(4), WideValue::Ref(4)];
        assert_eq!(
            wide_run(&bytes, "same", "(Ljava/lang/Object;Ljava/lang/Object;)I", &args, &mut host)
                .return_value,
            Some(WideValue::Int(1))
        );
        let args = [WideValue::Ref(4), WideValue::Ref(5)];
        assert_eq!(
            wide_run(&bytes, "same", "(Ljava/lang/Object;Ljava/lang/Object;)I", &args, &mut host)
                .return_value,
            Some(WideValue::Int(0))
        );
    }

    #[test]
    fn areturn_returns_reference_handles() {
        let body = code(&[&bc(ALOAD_0), &bc(0xB0)]);
        let a = ClassAssembler::new("com/example/Identity");
        let bytes = a.finish(&[MethodSpec::static_method(
            "same",
            "(Ljava/lang/Object;)Ljava/lang/Object;",
            1,
            1,
            body,
        )]);
        let class = parse(&bytes);
        let method = verify_wide_method(&class, "same", "(Ljava/lang/Object;)Ljava/lang/Object;")
            .unwrap();
        let mut host = WideHost::default();
        let result = execute_verified_wide_method(
            &method,
            &[WideValue::Ref(11)],
            &mut host,
            DEFAULT_FUEL,
        )
        .unwrap();
        assert_eq!(result.return_value, Some(WideValue::Ref(11)));
    }

    // -------------------------------------------------------------------
    // The historical narrow profile is unchanged
    // -------------------------------------------------------------------

    #[test]
    fn narrow_profile_still_rejects_every_widened_opcode() {
        for (opcode, label) in [
            (0x01u8, "aconst_null"),
            (0x09, "lconst_0"),
            (0x0E, "dconst_0"),
            (0x14, "ldc2_w"),
            (0x58, "pop2"),
            (0x5C, "dup2"),
            (0x61, "ladd"),
            (0x63, "dadd"),
            (0xA5, "if_acmpeq"),
            (0xC6, "ifnull"),
            (0xAA, "tableswitch"),
            (0xAB, "lookupswitch"),
            (0xAD, "lreturn"),
            (0xAF, "dreturn"),
            (0xB0, "areturn"),
            (0xB4, "getfield"),
            (0xB2, "getstatic"),
        ] {
            let a = ClassAssembler::new("com/example/Narrow");
            let bytes = a.finish(&[MethodSpec::static_method("run", "()V", 8, 1, vec![opcode])]);
            let class = parse(&bytes);
            let error = verify_subset_method(&class, "run", "()V").expect_err(label);
            assert!(
                matches!(error, VmError::DisallowedOpcode { opcode: op, .. } if op == opcode),
                "{label}: {error:?}"
            );
        }
    }

    // -------------------------------------------------------------------
    // WASM lowering
    // -------------------------------------------------------------------

    /// Section ids and payload lengths of one emitted module.
    fn wasm_sections(bytes: &[u8]) -> Vec<(u8, usize)> {
        assert_eq!(&bytes[0..4], b"\0asm", "wasm magic");
        assert_eq!(&bytes[4..8], &[1, 0, 0, 0], "wasm version");
        let mut pos = 8usize;
        let mut sections = Vec::new();
        while pos < bytes.len() {
            let id = bytes[pos];
            pos += 1;
            let (length, next) = read_u32_leb(bytes, pos);
            pos = next;
            let end = pos + length as usize;
            assert!(end <= bytes.len(), "section {id} runs past the module");
            sections.push((id, length as usize));
            pos = end;
        }
        sections
    }

    fn read_u32_leb(bytes: &[u8], mut pos: usize) -> (u32, usize) {
        let mut result = 0u32;
        let mut shift = 0u32;
        loop {
            let byte = bytes[pos];
            pos += 1;
            result |= u32::from(byte & 0x7F) << shift;
            if byte & 0x80 == 0 {
                break;
            }
            shift += 7;
            assert!(shift <= 28, "LEB128 runs past u32");
        }
        (result, pos)
    }

    fn emit(bytes: &[u8], name: &str, descriptor: &str) -> EmittedWasmModule {
        let class = parse(bytes);
        let method = verify_wide_method(&class, name, descriptor).expect("method verifies");
        emit_wasm_from_verified(
            &method,
            &WasmEmitOptions {
                export_name: "megu_on_tick".to_string(),
                emit_abi_version_export: true,
                import_module: "megu_v1".to_string(),
                ..WasmEmitOptions::default()
            },
        )
        .expect("method lowers")
    }

    fn assert_valid_section_layout(module: &EmittedWasmModule) {
        let sections = wasm_sections(&module.wasm_bytes);
        assert!(!sections.is_empty(), "no sections");
        let ids: Vec<u8> = sections.iter().map(|(id, _)| *id).collect();
        for pair in ids.windows(2) {
            assert!(pair[0] < pair[1], "section ids must ascend: {ids:?}");
        }
        for id in &ids {
            assert!(
                matches!(*id, 1 | 2 | 3 | 5 | 7 | 10),
                "unexpected section id {id}"
            );
        }
        assert_eq!(ids.last(), Some(&10), "code section must be last");
        assert!(ids.contains(&1) && ids.contains(&3) && ids.contains(&7));
    }

    /// A `(J)I` method computing `(tick + 5) as i32`.
    fn tick_plus_five_class() -> Vec<u8> {
        let mut a = ClassAssembler::new("com/example/Tick");
        let five = a.cp.long(5);
        let body = code(&[&bc(LLOAD_0), &ldc2(five), &bc(LADD), &bc(L2I), &bc(IRETURN)]);
        a.finish(&[MethodSpec::static_method("onTick", "(J)I", 4, 2, body)])
    }

    fn stub_host() -> Box<dyn megu_wasm_mod_runtime::MeguHost> {
        struct StubHost;
        impl megu_wasm_mod_runtime::MeguHost for StubHost {
            fn log(&mut self, _msg: &str) {}
            fn get_block(&mut self, _x: i32, _y: i32, _z: i32) -> i32 {
                0
            }
            fn set_block(&mut self, _x: i32, _y: i32, _z: i32, _state: i32) -> i32 {
                0
            }
            fn emit_chat(&mut self, _player: i32, _msg: &str) -> i32 {
                0
            }
        }
        Box::new(StubHost)
    }

    fn load_into_runtime(module: &EmittedWasmModule) -> megu_wasm_mod_runtime::WasmMod {
        megu_wasm_mod_runtime::WasmMod::from_wasm(
            &module.wasm_bytes,
            stub_host(),
            megu_wasm_mod_runtime::CapabilitySet::default(),
            megu_wasm_mod_runtime::ModConfig::default(),
        )
        .expect("emitted module must load in the megu runtime")
    }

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

    /// Records the rev-3 event/entity traffic a guest produces, so a lowering
    /// test can assert the exact contract calls instead of only the result.
    #[derive(Clone, Default)]
    struct Rev3RecordingHost {
        calls: std::rc::Rc<std::cell::RefCell<Vec<String>>>,
        cancelled: std::rc::Rc<std::cell::RefCell<Vec<i32>>>,
        damage: std::rc::Rc<std::cell::RefCell<f32>>,
        health: std::rc::Rc<std::cell::RefCell<f32>>,
    }

    impl megu_wasm_mod_runtime::MeguHost for Rev3RecordingHost {
        fn log(&mut self, _msg: &str) {}
        fn get_block(&mut self, _x: i32, _y: i32, _z: i32) -> i32 {
            0
        }
        fn set_block(&mut self, _x: i32, _y: i32, _z: i32, _state: i32) -> i32 {
            0
        }
        fn emit_chat(&mut self, _player: i32, _msg: &str) -> i32 {
            0
        }
        fn event_get_i32(&mut self, ctx: i32, field_id: i32) -> i32 {
            self.calls
                .borrow_mut()
                .push(format!("event_get_i32({ctx},{field_id})"));
            if field_id == REV3_EVENT_FIELD_CANCELLED
                && self.cancelled.borrow().contains(&ctx)
            {
                1
            } else {
                0
            }
        }
        fn event_set_i32(&mut self, ctx: i32, field_id: i32, value: i32) -> i32 {
            self.calls
                .borrow_mut()
                .push(format!("event_set_i32({ctx},{field_id},{value})"));
            if field_id != REV3_EVENT_FIELD_CANCELLED {
                return -1;
            }
            let mut cancelled = self.cancelled.borrow_mut();
            if value != 0 {
                if !cancelled.contains(&ctx) {
                    cancelled.push(ctx);
                }
            } else {
                cancelled.retain(|existing| *existing != ctx);
            }
            0
        }
        fn event_get_f32(&mut self, ctx: i32, field_id: i32) -> f32 {
            self.calls
                .borrow_mut()
                .push(format!("event_get_f32({ctx},{field_id})"));
            if field_id == REV3_EVENT_FIELD_DAMAGE {
                *self.damage.borrow()
            } else {
                0.0
            }
        }
        fn event_set_f32(&mut self, ctx: i32, field_id: i32, value: f32) -> i32 {
            self.calls
                .borrow_mut()
                .push(format!("event_set_f32({ctx},{field_id},{value})"));
            if field_id != REV3_EVENT_FIELD_DAMAGE {
                return -1;
            }
            *self.damage.borrow_mut() = value;
            0
        }
        fn event_cancel(&mut self, ctx: i32) -> i32 {
            self.calls.borrow_mut().push(format!("event_cancel({ctx})"));
            let mut cancelled = self.cancelled.borrow_mut();
            if !cancelled.contains(&ctx) {
                cancelled.push(ctx);
            }
            0
        }
        fn entity_get_health(&mut self, entity_handle: i32) -> f32 {
            self.calls
                .borrow_mut()
                .push(format!("entity_get_health({entity_handle})"));
            *self.health.borrow()
        }
        fn entity_set_health(&mut self, entity_handle: i32, health: f32) -> i32 {
            self.calls
                .borrow_mut()
                .push(format!("entity_set_health({entity_handle},{health})"));
            *self.health.borrow_mut() = health;
            0
        }
        fn entity_hurt(&mut self, entity_handle: i32, amount: f32) -> i32 {
            self.calls
                .borrow_mut()
                .push(format!("entity_hurt({entity_handle},{amount})"));
            0
        }
    }

    fn rev3_guest(
        module: &EmittedWasmModule,
        host: Rev3RecordingHost,
    ) -> megu_wasm_mod_runtime::WasmMod {
        megu_wasm_mod_runtime::WasmMod::from_wasm(
            &module.wasm_bytes,
            Box::new(host),
            megu_wasm_mod_runtime::CapabilitySet::NONE
                .granted(megu_wasm_mod_runtime::Capability::EntityEvents),
            megu_wasm_mod_runtime::ModConfig::default(),
        )
        .expect("a rev-3 module must load in the megu runtime")
    }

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
        for class in ["java/lang/Object", "java/lang/Thread", "java/lang/Runtime"] {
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

    #[test]
    fn shim_surface_loader_populates_cancellability_and_arena_facts() {
        let surface = shim_surface();
        assert!(
            surface.len() > 50,
            "the loaded surface must carry the probe classes, got {}",
            surface.len()
        );
        // Cancellable: exactly the classes javap shows setCanceled + isCanceled
        // on, plus the declared gap rows.
        for class in [
            "net/neoforged/neoforge/event/level/BlockEvent$BreakEvent",
            "net/neoforged/neoforge/event/level/BlockEvent$EntityPlaceEvent",
            "net/neoforged/neoforge/event/level/BlockEvent$FarmlandTrampleEvent",
            "net/neoforged/neoforge/event/ServerChatEvent",
            "net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickBlock",
            "net/neoforged/neoforge/event/entity/EntityJoinLevelEvent",
            "net/neoforged/neoforge/event/entity/living/LivingDeathEvent",
        ] {
            assert!(event_is_cancellable(class), "{class} must be cancellable");
        }
        // Not cancellable in NeoForge 1.21.1 (audit P0-10).
        for class in [
            "net/neoforged/neoforge/event/tick/ServerTickEvent$Pre",
            "net/neoforged/neoforge/event/tick/ServerTickEvent$Post",
            "net/neoforged/neoforge/event/RegisterCommandsEvent",
            "net/neoforged/neoforge/event/entity/living/LivingDamageEvent",
            "net/neoforged/neoforge/event/entity/living/LivingDamageEvent$Pre",
            "net/neoforged/neoforge/event/entity/living/LivingDamageEvent$Post",
        ] {
            assert!(
                !event_is_cancellable(class),
                "{class} must not be cancellable"
            );
            assert!(matches!(
                resolve_host_call(class, "setCanceled", "(Z)V"),
                HostResolution::Unknown
            ));
            assert!(matches!(
                resolve_host_call(class, "isCanceled", "()Z"),
                HostResolution::Unknown
            ));
        }
        // Arena constructors come from the same data.
        assert!(arena_constructible("net/minecraft/core/BlockPos", Some("(III)V")));
        assert!(!arena_constructible("net/minecraft/core/BlockPos", Some("(DD)V")));
        assert!(!arena_constructible("java/lang/Object", Some("()V")));
        // Provenance is always known: files, or the logged embedded fallback.
        match shim_surface_provenance() {
            ShimSurfaceProvenance::Files { paths } => {
                assert!(!paths.is_empty());
                assert!(paths.iter().any(|path| path.contains("shim-surface.json")));
            }
            ShimSurfaceProvenance::EmbeddedFallback { errors } => {
                assert!(!errors.is_empty());
            }
        }
    }

    /// Every accessor the surface grants must resolve through the VM's host
    /// allowlist — that is what makes the data path load-bearing rather than
    /// decorative (and proves the VM is not keeping a second copy).
    #[test]
    fn every_surface_event_grant_resolves_to_a_host_kind() {
        let grants = shim_surface().event_accessor_grants();
        assert!(!grants.is_empty(), "the surface must grant event accessors");
        for (class, name, descriptor, kind) in grants {
            match resolve_host_call(&class, &name, &descriptor) {
                HostResolution::Kind(resolved) => assert_eq!(
                    resolved, kind,
                    "{class}.{name}{descriptor} resolved to a different kind"
                ),
                other => panic!("{class}.{name}{descriptor} did not resolve: {other:?}"),
            }
        }
        // And the surface scopes accessors per class: `getPos` exists on
        // `BreakEvent`, never on a tick event.
        assert!(matches!(
            resolve_host_call(
                "net/neoforged/neoforge/event/level/BlockEvent$BreakEvent",
                "getPos",
                "()Lnet/minecraft/core/BlockPos;"
            ),
            HostResolution::Kind(HostCallKind::EventGetPos)
        ));
        assert!(matches!(
            resolve_host_call(
                "net/neoforged/neoforge/event/tick/ServerTickEvent$Pre",
                "getPos",
                "()Lnet/minecraft/core/BlockPos;"
            ),
            HostResolution::Unknown
        ));
        // A non-event class that happens to declare `getLevel()` is not an
        // event accessor.
        assert!(matches!(
            resolve_host_call(
                "net/minecraft/world/level/block/entity/BlockEntity",
                "getLevel",
                "()Lnet/minecraft/world/level/Level;"
            ),
            HostResolution::Unknown
        ));
    }

    #[test]
    fn shim_surface_json_parser_reads_the_checked_in_files() {
        let mut parsed = ShimSurface::default();
        for path in [
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../compat/neoforge-events/shim-surface.json"
            ),
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../compat/fabric-probe/shim-surface.json"
            ),
        ] {
            let text = std::fs::read_to_string(path).expect("surface file");
            absorb_surface_json(&mut parsed, &text).expect("surface parses");
        }
        // Every checked-in class must be present in the active surface (which
        // may also carry locally generated backed classes from `.build/generated`).
        let embedded = shim_surface();
        assert!(embedded.len() >= parsed.len());
        for class in parsed.class_names() {
            assert!(embedded.class(class).is_some(), "{class} missing from active surface");
        }
        // A malformed document is an error, never a silent empty surface.
        assert!(absorb_surface_json(&mut ShimSurface::default(), "{").is_err());
        assert!(absorb_surface_shape_error());
    }

    fn absorb_surface_shape_error() -> bool {
        let mut surface = ShimSurface::default();
        absorb_surface_json(&mut surface, "{\"classes\": {\"a/B\": {\"methods\": [1]}}}").is_err()
    }

    /// The declared gap rows are counted, unique, and not a second mapping.
    ///
    /// The rows exist because the NeoForge probe's class set
    /// (`compat/neoforge-events/java/**` + `dependencies.json`) does not cover
    /// these events yet, so the count is pinned: extending the probe is the
    /// fix and an added row is a review event. Every row is a *class* fact —
    /// the accessor kind must be the one [`event_accessor_kind`] already
    /// assigns to that `(name, descriptor)`, and a row can only make its class
    /// cancellable by carrying `setCanceled` itself.
    #[test]
    fn shim_surface_gap_rows_are_declared() {
        assert_eq!(
            SURFACE_GAP_EVENT_ROWS.len(),
            24,
            "the declared gap rows are counted debt; extend the probe instead of the table"
        );
        let mut seen = std::collections::BTreeSet::new();
        for (class, name, descriptor, kind) in SURFACE_GAP_EVENT_ROWS {
            assert!(
                is_loader_event_class(class),
                "{class} is not a loader event class"
            );
            assert!(
                seen.insert((*class, *name, *descriptor)),
                "{class}.{name}{descriptor} is declared twice"
            );
            assert_eq!(
                event_accessor_kind(name, descriptor),
                Some(*kind),
                "{class}.{name}{descriptor} disagrees with the shared accessor mapping"
            );
            if shim_surface().class(class).is_none() {
                let declares_cancel =
                    SURFACE_GAP_EVENT_ROWS.iter().any(|(row_class, row_name, _, _)| {
                        *row_class == *class && *row_name == "setCanceled"
                    });
                assert_eq!(event_is_cancellable(class), declares_cancel, "{class}");
            }
        }
    }

    #[test]
    fn non_cancellable_events_reject_set_canceled_at_verify_time() {
        // `event.setCanceled(true)` on a tick event must be a verification
        // failure naming the call, not a silently dropped call at run time.
        for class in [
            "net/neoforged/neoforge/event/tick/ServerTickEvent$Pre",
            "net/neoforged/neoforge/event/RegisterCommandsEvent",
            "net/neoforged/neoforge/event/entity/living/LivingDamageEvent$Pre",
        ] {
            let mut a = ClassAssembler::new("com/example/BadCancel");
            let cancel = a.cp.method_ref(class, "setCanceled", "(Z)V");
            let descriptor = format!("(L{class};)V");
            let bytes = a.finish(&[MethodSpec::static_method(
                "hook",
                &descriptor,
                3,
                2,
                code(&[&bc(ALOAD_0), &bc(ICONST_1), &invoke(INVOKEVIRTUAL, cancel), &bc(RETURN)]),
            )]);
            let class_file = parse(&bytes);
            let error = verify_wide_method(&class_file, "hook", &descriptor)
                .expect_err("setCanceled on a non-cancellable event must fail");
            assert!(
                matches!(error, VmError::UnknownHostCall { .. }),
                "{class}: got {error:?}"
            );
        }
        // The cancellable row still verifies and runs.
        let class = "net/neoforged/neoforge/event/level/BlockEvent$FarmlandTrampleEvent";
        let mut a = ClassAssembler::new("com/example/GoodCancel");
        let cancel = a.cp.method_ref(class, "setCanceled", "(Z)V");
        let descriptor = format!("(L{class};)V");
        let bytes = a.finish(&[MethodSpec::static_method(
            "hook",
            &descriptor,
            3,
            2,
            code(&[&bc(ALOAD_0), &bc(ICONST_1), &invoke(INVOKEVIRTUAL, cancel), &bc(RETURN)]),
        )]);
        let class_file = parse(&bytes);
        verify_wide_method(&class_file, "hook", &descriptor).expect("trample is cancellable");
    }

    #[test]
    fn scan_method_opcodes_reports_the_same_set_the_table_publishes() {
        let a = ClassAssembler::new("com/example/Scan");
        let bytes = a.finish(&[MethodSpec::static_method(
            "shift",
            "(I)I",
            2,
            1,
            code(&[&bc(ILOAD_0), &bc(BIPUSH), &[3], &bc(0x7C), &bc(IRETURN)]),
        )]);
        let class = parse(&bytes);
        let opcodes = scan_method_opcodes(&class, "shift", "(I)I").expect("scan");
        let decoded: Vec<u8> = opcodes.iter().map(|(_, opcode)| *opcode).collect();
        assert_eq!(decoded, vec![ILOAD_0, BIPUSH, 0x7C, IRETURN]);
        assert_eq!(opcodes[0].0, 0);
        for (_, opcode) in &opcodes {
            assert!(tier2_supported_opcode(*opcode));
        }
        // An opcode outside the table is reported with its offset.
        let a = ClassAssembler::new("com/example/ScanBad");
        let bytes = a.finish(&[MethodSpec::static_method(
            "bad",
            "()V",
            1,
            0,
            code(&[&bc(0xC2), &bc(RETURN)]), // monitorenter
        )]);
        let class = parse(&bytes);
        let error = scan_method_opcodes(&class, "bad", "()V").expect_err("monitorenter is outside");
        assert!(matches!(error, VmError::DisallowedOpcode { opcode: 0xC2, .. }));
    }

    struct TypedHost {
        classes: BTreeMap<u32, String>,
    }

    impl SubsetVmHost for TypedHost {
        fn call(&mut self, _kind: HostCallKind, _args: &[VmValue]) -> Result<Option<VmValue>, VmError> {
            Err(VmError::HostError("unused".into()))
        }
    }

    impl WideSubsetVmHost for TypedHost {
        fn call_wide(
            &mut self,
            _kind: ModHostCall,
            _args: &[WideValue],
        ) -> Result<Option<WideValue>, VmError> {
            Err(VmError::HostError("unused".into()))
        }

        fn ref_class(&self, handle: u32) -> Option<&str> {
            self.classes.get(&handle).map(String::as_str)
        }
    }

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

        // `new java/lang/Object` remains forbidden (only super.<init> on existing ref is allowed).
        let mut bad = ClassAssembler::new("com/example/NewObjectBad");
        let obj_cls = bad.cp.class("java/lang/Object");
        let obj_init = bad.cp.method_ref("java/lang/Object", "<init>", "()V");
        let bad_bytes = bad.finish(&[MethodSpec::static_method(
            "alloc",
            "()V",
            2,
            0,
            code(&[
                &[0xBB],
                &obj_cls.to_be_bytes(),
                &bc(0x59), // dup
                &invoke(0xB7, obj_init),
                &bc(0x57), // pop
                &bc(RETURN),
            ]),
        )]);
        let bad_class = parse(&bad_bytes);
        let err = verify_wide_method(&bad_class, "alloc", "()V")
            .expect_err("new java/lang/Object must stay rejected");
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

    fn build_indy_class(
        this_name: &str,
        bsm_owner: &str,
        bsm_name: &str,
        bsm_desc: &str,
        bsm_args: &[(&str, u8)], // ("str", 8) or ("mtype", 16) or ("mref_static", 6)
        indy_name: &str,
        indy_desc: &str,
        method_desc: &str,
        body: &[u8],
        extra_method: Option<(&str, &str, u16, u16, &[u8])>,
    ) -> Vec<u8> {
        let mut entries: Vec<Vec<u8>> = Vec::new();
        let utf8 = |entries: &mut Vec<Vec<u8>>, s: &str| -> u16 {
            let mut e = vec![1u8];
            e.extend_from_slice(&(s.len() as u16).to_be_bytes());
            e.extend_from_slice(s.as_bytes());
            entries.push(e);
            entries.len() as u16
        };
        let cls = |entries: &mut Vec<Vec<u8>>, s: &str| -> u16 {
            let u = utf8(entries, s);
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
        let mref = |entries: &mut Vec<Vec<u8>>, tag: u8, o: &str, n: &str, d: &str| -> u16 {
            let c = cls(entries, o);
            let nt = nat(entries, n, d);
            let mut e = vec![tag];
            e.extend_from_slice(&c.to_be_bytes());
            e.extend_from_slice(&nt.to_be_bytes());
            entries.push(e);
            entries.len() as u16
        };

        let this_idx = cls(&mut entries, this_name);
        let super_idx = cls(&mut entries, "java/lang/Object");
        let code_idx = utf8(&mut entries, "Code");
        let bsm_attr_idx = utf8(&mut entries, "BootstrapMethods");

        let bsm_mr = mref(&mut entries, 10, bsm_owner, bsm_name, bsm_desc);
        let bsm_mh = {
            let mut e = vec![15u8, 6u8]; // REF_invokeStatic = 6
            e.extend_from_slice(&bsm_mr.to_be_bytes());
            entries.push(e);
            entries.len() as u16
        };

        let mut bsm_arg_idxs = Vec::new();
        for &(val, tag) in bsm_args {
            let idx = match tag {
                8 => {
                    let u = utf8(&mut entries, val);
                    let mut e = vec![8u8];
                    e.extend_from_slice(&u.to_be_bytes());
                    entries.push(e);
                    entries.len() as u16
                }
                16 => {
                    let u = utf8(&mut entries, val);
                    let mut e = vec![16u8];
                    e.extend_from_slice(&u.to_be_bytes());
                    entries.push(e);
                    entries.len() as u16
                }
                6 => {
                    // Format: "owner#name#desc"
                    let parts: Vec<&str> = val.split('#').collect();
                    let mr = mref(&mut entries, 10, parts[0], parts[1], parts[2]);
                    let mut e = vec![15u8, 6u8];
                    e.extend_from_slice(&mr.to_be_bytes());
                    entries.push(e);
                    entries.len() as u16
                }
                _ => unreachable!(),
            };
            bsm_arg_idxs.push(idx);
        }

        let indy_nat = nat(&mut entries, indy_name, indy_desc);
        let indy_cp = {
            let mut e = vec![18u8]; // CONSTANT_InvokeDynamic
            e.extend_from_slice(&0u16.to_be_bytes()); // bsm index 0
            e.extend_from_slice(&indy_nat.to_be_bytes());
            entries.push(e);
            entries.len() as u16
        };
        let sam_ifref = if extra_method.is_some() {
            Some(mref(
                &mut entries,
                11,
                "java/util/function/IntUnaryOperator",
                "applyAsInt",
                "(I)I",
            ))
        } else {
            None
        };

        let run_name = utf8(&mut entries, "run");
        let run_desc = utf8(&mut entries, method_desc);
        let extra_meta = extra_method.map(|(en, ed, ms, ml, ec)| {
            (utf8(&mut entries, en), utf8(&mut entries, ed), ms, ml, ec)
        });

        // Patch placeholder 0xFF, 0xFE for indy_cp and 0xFF, 0xFD for sam_ifref
        let mut patched = body.to_vec();
        let mut i = 0;
        while i + 1 < patched.len() {
            if patched[i] == 0xFF && patched[i + 1] == 0xFE {
                let b = indy_cp.to_be_bytes();
                patched[i] = b[0];
                patched[i + 1] = b[1];
                i += 2;
            } else if patched[i] == 0xFF && patched[i + 1] == 0xFD {
                let b = sam_ifref.expect("sam").to_be_bytes();
                patched[i] = b[0];
                patched[i + 1] = b[1];
                i += 2;
            } else {
                i += 1;
            }
        }

        let encode_code_attr = |max_stack: u16, max_locals: u16, code_bytes: &[u8]| -> Vec<u8> {
            let mut body_out = Vec::new();
            body_out.extend_from_slice(&max_stack.to_be_bytes());
            body_out.extend_from_slice(&max_locals.to_be_bytes());
            body_out.extend_from_slice(&(code_bytes.len() as u32).to_be_bytes());
            body_out.extend_from_slice(code_bytes);
            body_out.extend_from_slice(&0u16.to_be_bytes());
            body_out.extend_from_slice(&0u16.to_be_bytes());
            let mut attr = Vec::new();
            attr.extend_from_slice(&code_idx.to_be_bytes());
            attr.extend_from_slice(&(body_out.len() as u32).to_be_bytes());
            attr.extend_from_slice(&body_out);
            attr
        };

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
        let mcount: u16 = if extra_meta.is_some() { 2 } else { 1 };
        out.extend_from_slice(&mcount.to_be_bytes());
        // Method: run
        out.extend_from_slice(&0x0009u16.to_be_bytes());
        out.extend_from_slice(&run_name.to_be_bytes());
        out.extend_from_slice(&run_desc.to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&encode_code_attr(4, 4, &patched));
        if let Some((en, ed, ms, ml, ec)) = extra_meta {
            out.extend_from_slice(&0x000Au16.to_be_bytes()); // private static
            out.extend_from_slice(&en.to_be_bytes());
            out.extend_from_slice(&ed.to_be_bytes());
            out.extend_from_slice(&1u16.to_be_bytes());
            out.extend_from_slice(&encode_code_attr(ms, ml, ec));
        }
        // Class attribute: BootstrapMethods
        out.extend_from_slice(&1u16.to_be_bytes());
        let mut bsm_body = Vec::new();
        bsm_body.extend_from_slice(&1u16.to_be_bytes()); // num_bootstrap_methods
        bsm_body.extend_from_slice(&bsm_mh.to_be_bytes());
        bsm_body.extend_from_slice(&(bsm_arg_idxs.len() as u16).to_be_bytes());
        for aidx in bsm_arg_idxs {
            bsm_body.extend_from_slice(&aidx.to_be_bytes());
        }
        out.extend_from_slice(&bsm_attr_idx.to_be_bytes());
        out.extend_from_slice(&(bsm_body.len() as u32).to_be_bytes());
        out.extend_from_slice(&bsm_body);
        out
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
}
