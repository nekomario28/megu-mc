// SPDX-License-Identifier: LGPL-3.0-or-later
//! The verified instruction set the decoder emits and the interpreter executes, with the
//! pool-call and per-instruction stack metadata the verifier checks against.

use super::*;

/// `invokespecial <init>` on an arena value object: records the exact
/// `(class, descriptor, arguments)` into the arena slot `new` reserved.
#[derive(Clone, Debug)]
pub(super) enum Insn {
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
    /// Read-only `getfield` on a backed shim-surface class whose field is declared in `shim-surface.json`.
    ReadSurfaceField {
        owner: String,
        name: String,
        value_type: WideType,
    },
    /// Hook-local overlay `putfield` on a backed mutable host/math surface class
    /// whose public/protected field is declared in `shim-surface.json` (`putstatic`
    /// and `at_fields` remain strictly rejected).
    WriteSurfaceField {
        name: String,
        value_type: WideType,
    },
    /// Read-only `getstatic` on a backed shim-surface class whose field is declared in `shim-surface.json`.
    GetSurfaceStatic {
        owner: String,
        name: String,
        descriptor: String,
        value_type: WideType,
    },
    /// `arraylength`.
    ArrayLength,
    /// `*aload`.
    ArrayLoad(ArrayKind),
    /// `*astore`.
    ArrayStore(ArrayKind),
    /// `0xC2 monitorenter` (deterministic single-thread hook-local reentrant monitor).
    MonitorEnter,
    /// `0xC3 monitorexit` (deterministic single-thread hook-local monitor release).
    MonitorExit,
    /// `0xC5 multianewarray` (bounded multi-dimensional arena array allocation).
    MultiANewArray {
        element_class: String,
        dims: u8,
    },
    /// `0xBA invokedynamic` -> `java/lang/runtime/SwitchBootstraps.typeSwitch` / `enumSwitch`.
    SwitchBootstrap {
        is_enum: bool,
        labels: Vec<SwitchBootstrapLabel>,
    },
    /// Universal JVM array clone (`invokevirtual [*.clone()Ljava/lang/Object;`).
    ArrayClone,
    /// JVMS §5.4.3 fail-closed trap for server-unreachable `Dist.CLIENT`-only API references.
    ClientOnlyTrap {
        owner: String,
        member: String,
        pops: usize,
        push_slots: usize,
        elem_pops: usize,
        elem_push: usize,
    },
    /// CFG-proven cold-branch deoptimization trap (Pillar 1): replaces a pool
    /// call or lambda whose target failed Tier-2 verification, ONLY when CFG
    /// reachability proves a clean path from `pc = 0` to normal return exists
    /// avoiding all Tier-3 call sites. Entering it rolls back all hook-local
    /// writes and returns [`VmError::Tier3DispatchFallback`].
    Tier3CallTrap {
        class: String,
        method: String,
        descriptor: String,
        pops: usize,
        push_slots: usize,
        elem_pops: usize,
        elem_push: usize,
    },
    /// Closed-world JVMS §5.3.5 / §5.4.3 fail-closed trap (Pillar 2) for an
    /// absent optional third-party mod class or cross-loader Fabric intermediary
    /// class not present on the dedicated-server classpath. Entering it rolls
    /// back all hook-local writes and returns [`VmError::AbsentOptionalDepOnServer`].
    AbsentOptionalDepTrap {
        owner: String,
        member: String,
        pops: usize,
        push_slots: usize,
        elem_pops: usize,
        elem_push: usize,
    },
    /// Dedicated-server proven-taken branch: pops `pops` category-1 operands
    /// and unconditionally jumps to `target`, eliminating dead client/datagen blocks.
    PopGoto {
        pops: usize,
        target: usize,
    },
    /// Dedicated-server proven-not-taken branch: pops `pops` category-1 operands
    /// and falls through, eliminating dead client/datagen blocks.
    PopN(usize),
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
    NewPoolObject {
        class: String,
    },
    GetPoolField {
        name: String,
        value_type: WideType,
    },
    PutPoolField {
        name: String,
        value_type: WideType,
    },
    GetPoolStatic {
        owner: String,
        name: String,
        value_type: WideType,
    },
    PutPoolStatic {
        owner: String,
        name: String,
        value_type: WideType,
    },
    InvokePoolMethod {
        kind: PoolCallKind,
        owner: String,
        name: String,
        descriptor: String,
        params: Vec<WideType>,
        result: Option<WideType>,
    },
    Invoke(HostCallKind),
    InvokeMod(ModHostCall),
    Return,
    IReturn,
    FReturn,
    LReturn,
    DReturn,
    AReturn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PoolCallKind {
    Static,
    Special,
    Virtual,
    Interface,
}

impl Insn {
    /// Successor instruction indexes for control flow. Fall-through is
    /// represented as `Some(pc + 1)` by the caller — an instruction whose
    /// `falls_through` is `true` has `pc + 1` as a successor when `pc`
    /// is not the last index.
    pub(super) fn falls_through(&self) -> bool {
        !matches!(
            self,
            Self::Goto { .. }
                | Self::PopGoto { .. }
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
    pub(super) fn is_wide_only(&self) -> bool {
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
                | Self::ReadSurfaceField { .. }
                | Self::WriteSurfaceField { .. }
                | Self::GetSurfaceStatic { .. }
                | Self::ArrayLength
                | Self::ArrayLoad(_)
                | Self::ArrayStore(_)
                | Self::MonitorEnter
                | Self::MonitorExit
                | Self::MultiANewArray { .. }
                | Self::SwitchBootstrap { .. }
                | Self::ArrayClone
                | Self::ClientOnlyTrap { .. }
                | Self::Tier3CallTrap { .. }
                | Self::AbsentOptionalDepTrap { .. }
                | Self::PopGoto { .. }
                | Self::PopN(_)
                | Self::NewPoolObject { .. }
                | Self::GetPoolField { .. }
                | Self::PutPoolField { .. }
                | Self::GetPoolStatic { .. }
                | Self::PutPoolStatic { .. }
                | Self::InvokePoolMethod { .. }
        )
    }

    /// `(min_slots_on_stack, slot_delta)` for the operand stack, in JVMS
    /// §2.6.1 *slot* units (a `long`/`double` is two slots).
    pub(super) fn stack_effect(&self) -> (usize, i32) {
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
            Self::ReadSurfaceField { value_type, .. } => (1, value_type.slot_width() as i32 - 1),
            Self::WriteSurfaceField { value_type, .. } => {
                let w = value_type.slot_width() as i32;
                ((1 + w) as usize, -(1 + w))
            }
            Self::GetSurfaceStatic { value_type, .. } => (0, value_type.slot_width() as i32),
            Self::ArrayLength => (1, 0),
            Self::ArrayLoad(kind) => (2, kind.value_width() as i32 - 2),
            Self::ArrayStore(kind) => {
                let width = kind.value_width() as i32;
                ((2 + width) as usize, -(2 + width))
            }
            Self::MonitorEnter | Self::MonitorExit => (1, -1),
            Self::MultiANewArray { dims, .. } => (usize::from(*dims), 1 - i32::from(*dims)),
            Self::SwitchBootstrap { .. } => (2, -1),
            Self::ArrayClone => (1, 0),
            Self::ClientOnlyTrap {
                pops, push_slots, ..
            }
            | Self::Tier3CallTrap {
                pops, push_slots, ..
            }
            | Self::AbsentOptionalDepTrap {
                pops, push_slots, ..
            } => (*pops, *push_slots as i32 - *pops as i32),
            Self::PopGoto { pops, .. } | Self::PopN(pops) => (*pops, -(*pops as i32)),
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
            Self::NewPoolObject { .. } => (0, 1),
            Self::GetPoolField { value_type, .. } => (1, value_type.slot_width() as i32 - 1),
            Self::GetPoolStatic { value_type, .. } => (0, value_type.slot_width() as i32),
            Self::PutPoolField { value_type, .. } => {
                let w = value_type.slot_width() as i32;
                ((1 + w) as usize, -(1 + w))
            }
            Self::PutPoolStatic { value_type, .. } => {
                let w = value_type.slot_width() as i32;
                (w as usize, -w)
            }
            Self::InvokePoolMethod {
                kind,
                params,
                result,
                ..
            } => {
                let pops = usize::from(*kind != PoolCallKind::Static)
                    + params.iter().map(|t| t.slot_width()).sum::<usize>();
                let push = result.map_or(0, WideType::slot_width) as i32;
                (pops, push - pops as i32)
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
    pub(super) fn element_effect(&self) -> Option<(usize, i32)> {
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
            Self::NewPoolObject { .. } => (0, 1),
            Self::GetPoolField { .. } => (1, 0),
            Self::GetPoolStatic { .. } => (0, 1),
            Self::PutPoolField { .. } => (2, -2),
            Self::PutPoolStatic { .. } => (1, -1),
            Self::InvokePoolMethod {
                kind,
                params,
                result,
                ..
            } => {
                let pops = usize::from(*kind != PoolCallKind::Static) + params.len();
                (pops, i32::from(result.is_some()) - pops as i32)
            }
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
            Self::LdcClass(_) | Self::PureConst(_) | Self::GetSurfaceStatic { .. } => (0, 1),
            Self::ReadVec3Coord(_) | Self::ReadAabbCoord(_) | Self::ReadSurfaceField { .. } => {
                (1, 0)
            }
            Self::WriteSurfaceField { .. } => (2, -2),
            Self::ClientOnlyTrap {
                elem_pops,
                elem_push,
                ..
            }
            | Self::Tier3CallTrap {
                elem_pops,
                elem_push,
                ..
            }
            | Self::AbsentOptionalDepTrap {
                elem_pops,
                elem_push,
                ..
            } => (*elem_pops, *elem_push as i32 - *elem_pops as i32),
            Self::LReturn | Self::DReturn => (1, -1),
            other => other.stack_effect(),
        })
    }
}
