// SPDX-License-Identifier: LGPL-3.0-or-later
//! The static verifier entry points: `verify_subset_method` (the original category-1 subset,
//! unchanged) and `verify_wide_method` (the widened profile), plus the branch bookkeeping both
//! passes share.

use super::*;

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
    pub(super) insns: Vec<Insn>,
    pub(super) offsets: Vec<usize>,
    /// Verified local exception handlers in JVMS declaration order.
    pub(super) exception_handlers: Vec<VerifiedExceptionHandler>,
    /// Pre-verified same-class synthetic lambda implementation targets
    /// referenced by `Insn::MakeLambda` inside this method.
    pub(super) lambda_targets: BTreeMap<(String, String), VerifiedMethod>,
    /// Pre-verified multi-class closure when verified via [`VerifiedClassPool`].
    pub(super) pool_closure: Option<std::sync::Arc<VerifiedPoolClosure>>,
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
pub(super) enum BranchSlot {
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
pub(super) struct BranchRef {
    /// Byte offset of the branch instruction.
    pub(super) at: usize,
    /// Raw byte target, checked against the instruction boundary map.
    pub(super) target: usize,
    pub(super) slot: BranchSlot,
}

/// Everything one decode pass needs. Keeping it in one struct avoids a
/// seven-parameter decoder and keeps the profile gate in one place.
pub(super) struct DecodeCtx<'a> {
    pub(super) code: &'a [u8],
    pub(super) cp: &'a ConstantPool,
    pub(super) own_class: &'a str,
    pub(super) bootstrap_methods: &'a [BootstrapMethod],
    pub(super) class_methods: &'a [ParsedMethod],
    pub(super) profile: WidenProfile,
    pub(super) pool: Option<&'a VerifiedClassPool>,
    pub(super) branches: Vec<BranchRef>,
}

/// Opcodes only the widened profile accepts. The narrow profile rejects
/// every one of them with [`VmError::DisallowedOpcode`] before decoding a
/// single operand, so its contract is byte-for-byte what it always was.
pub(super) fn is_wide_opcode(opcode: u8) -> bool {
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
            | 0xC2
            | 0xC3
            | 0xC4
            | 0xC5
            | 0xC6
            | 0xC7
            | 0xC8
    )
}

/// Assign one resolved branch target to the instruction's branch slot.
/// `false` means the decoded instruction does not carry that slot, which
/// would be an internal inconsistency, never hostile input.
pub(super) fn assign_branch(insn: &mut Insn, slot: BranchSlot, target: usize) -> bool {
    match (insn, slot) {
        (Insn::If { target: t, .. }, BranchSlot::Only)
        | (Insn::IfICmp { target: t, .. }, BranchSlot::Only)
        | (Insn::IfACmp { target: t, .. }, BranchSlot::Only)
        | (Insn::IfNull { target: t, .. }, BranchSlot::Only)
        | (Insn::Goto { target: t }, BranchSlot::Only)
        | (Insn::PopGoto { target: t, .. }, BranchSlot::Only) => {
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

pub(super) fn verify_with_profile(
    class: &ParsedClassMethods,
    name: &str,
    descriptor: &str,
    profile: WidenProfile,
) -> Result<VerifiedMethod, VmError> {
    let mut visiting = BTreeSet::new();
    verify_with_profile_inner(class, name, descriptor, profile, &mut visiting, None)
}

/// Intra-procedural CFG reachability prover (Pillar 1): returns `true` iff at
/// least one normal control-flow path exists from `pc = 0` to a normal `*return`
/// without executing any instruction index in `bad_sites` (nor any trap/`athrow`).
/// Exception-handler edges are intentionally NOT treated as clean paths.
pub(super) fn has_clean_path_to_return(insns: &[Insn], bad_sites: &BTreeSet<usize>) -> bool {
    if insns.is_empty() || bad_sites.contains(&0) {
        return false;
    }
    let mut visited = vec![false; insns.len()];
    let mut queue = std::collections::VecDeque::new();
    visited[0] = true;
    queue.push_back(0usize);
    while let Some(pc) = queue.pop_front() {
        if bad_sites.contains(&pc) {
            continue;
        }
        match &insns[pc] {
            Insn::Return
            | Insn::IReturn
            | Insn::FReturn
            | Insn::LReturn
            | Insn::DReturn
            | Insn::AReturn => return true,
            Insn::AThrow
            | Insn::ClientOnlyTrap { .. }
            | Insn::Tier3CallTrap { .. }
            | Insn::AbsentOptionalDepTrap { .. } => {}
            Insn::Goto { target } | Insn::PopGoto { target, .. } => {
                if *target < insns.len() && !visited[*target] && !bad_sites.contains(target) {
                    visited[*target] = true;
                    queue.push_back(*target);
                }
            }
            Insn::If { target, .. }
            | Insn::IfICmp { target, .. }
            | Insn::IfACmp { target, .. }
            | Insn::IfNull { target, .. } => {
                for next in [*target, pc + 1] {
                    if next < insns.len() && !visited[next] && !bad_sites.contains(&next) {
                        visited[next] = true;
                        queue.push_back(next);
                    }
                }
            }
            Insn::TableSwitch {
                default, targets, ..
            }
            | Insn::LookupSwitch {
                default, targets, ..
            } => {
                for &next in std::iter::once(default).chain(targets.iter()) {
                    if next < insns.len() && !visited[next] && !bad_sites.contains(&next) {
                        visited[next] = true;
                        queue.push_back(next);
                    }
                }
            }
            _ => {
                let next = pc + 1;
                if next < insns.len() && !visited[next] && !bad_sites.contains(&next) {
                    visited[next] = true;
                    queue.push_back(next);
                }
            }
        }
    }
    false
}
