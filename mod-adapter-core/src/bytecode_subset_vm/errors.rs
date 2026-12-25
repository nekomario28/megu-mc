// SPDX-License-Identifier: LGPL-3.0-or-later
//! The fail-closed error vocabulary the verifier and the interpreter both raise, with the
//! `Display` rendering the diagnostics surface reads.

use super::*;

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
    /// Unmatched `monitorexit`, null monitor operand, or unbalanced monitor
    /// lock depth on method return (JVMS `IllegalMonitorStateException`).
    IllegalMonitorState(&'static str),
    /// Server-side execution entered a branch referencing a `Dist.CLIENT`-only
    /// class (JVMS §5.4.3 lazy `NoClassDefFoundError` trap on dedicated server).
    ClientOnlyApiOnServer {
        owner: String,
        member: String,
    },
    /// Server-side execution entered a branch referencing an absent optional
    /// third-party mod class or cross-loader Fabric intermediary class not
    /// present on the active dedicated-server classpath (JVMS §5.3.5 / §5.4.3).
    AbsentOptionalDepOnServer {
        owner: String,
        member: String,
    },
    /// Polymorphic hybrid dispatch or CFG-proven cold-branch deoptimization
    /// reached a Tier-3 target outside the verified Tier-2 method table; all
    /// hook-local writes are rolled back so the host can fail closed or route
    /// to Tier-3.
    Tier3DispatchFallback {
        class: String,
        method: String,
        descriptor: String,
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
            Self::IllegalMonitorState(why) => write!(f, "illegal monitor state: {why}"),
            Self::ClientOnlyApiOnServer { owner, member } => {
                write!(f, "client-only API invoked on server: {owner}.{member}")
            }
            Self::AbsentOptionalDepOnServer { owner, member } => {
                write!(
                    f,
                    "absent optional dependency or cross-loader API invoked on server: {owner}.{member}"
                )
            }
            Self::Tier3DispatchFallback {
                class,
                method,
                descriptor,
            } => {
                write!(
                    f,
                    "hybrid dispatch requires Tier-3 fallback for {class}.{method}{descriptor}"
                )
            }
        }
    }
}

impl std::error::Error for VmError {}

// ---------------------------------------------------------------------------
// Values & types
// ---------------------------------------------------------------------------
