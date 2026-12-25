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
use VmType::{Float as FT, Int as IT, Ref as RT, Str as ST};
use WideType::{Double as DT, Int as IT2, Long as LT, Ref as RT2, Str as ST2};

#[cfg(test)]
mod tests;
// --- bytecode_subset_vm submodules (the module files hold the code; this hub only wires) ---
mod arena;
mod classfile;
mod decode_base;
mod decode_field;
mod decode_invoke;
mod decode_ops;
mod descriptor;
mod errors;
mod execute;
mod execute_ext;
mod execute_pure_jdk_op;
mod execute_pure_jdk_op_datafixer;
mod execute_pure_jdk_op_streams;
mod execute_runtime_std_op;
mod execute_runtime_std_op_callbacks;
mod execute_runtime_std_op_intrinsics;
mod execute_runtime_std_op_wave4;
mod execute_runtime_std_op_wave6;
mod execute_wide;
mod execute_wide_init;
mod ext_ops;
mod host_allowlist;
mod host_calls;
mod insn;
mod invoke_lambda;
mod jdk_classes;
mod joml_exec;
mod joml_ops;
mod limits;
mod mod_fields;
mod mod_host_allowlist;
mod op_decls;
mod op_metadata;
mod pure_helpers;
mod pure_jdk_effects;
mod pure_jdk_resolve;
mod runtime_std_effects;
mod runtime_std_resolve;
mod runtime_std_resolve_waves;
mod shim_surface;
mod stream_collector;
pub mod testkit;
mod value;
mod verified_pool;
mod verify;
mod verify_inner;
mod wasm;
mod wasm_emit;
mod wide_helpers;
mod wide_host_calls;
mod wide_util;

pub use arena::ARENA_HANDLE_TAG;
pub use arena::AnnotationValue;
pub use arena::ArenaComparatorKind;
pub use arena::ArenaPayload;
pub use arena::ArrayKind;
pub use arena::CodecDescriptor;
pub use arena::HookArena;
pub use arena::MAX_ARENA_ARRAY_LEN;
pub use arena::MAX_ARENA_OBJECTS;
pub use arena::MAX_HOOK_LOG_MESSAGES;
pub use arena::StreamCollectorKind;
pub use arena::is_arena_handle;
pub use classfile::InvokeDynamicReference;
pub use classfile::LambdaImplementation;
pub use classfile::ParsedClassMethods;
pub use classfile::ParsedExceptionHandler;
pub use classfile::ParsedMethod;
pub use classfile::parse_class_methods;
pub use decode_base::MAX_CLOSURE_METHODS;
pub use decode_base::MAX_POOL_CLASSES;
pub use descriptor::ParsedDescriptor;
pub use descriptor::parse_method_descriptor;
pub use errors::VmError;
pub use execute::VmResult;
pub use execute::WideVmResult;
pub use execute::execute_verified_method;
pub use execute::execute_verified_wide_method;
pub use host_allowlist::SubsetVmHost;
pub use host_calls::HostCallKind;
pub use host_calls::HostSig;
pub use host_calls::descriptor_mentions_client_only;
pub use host_calls::is_client_only_internal_class;
pub use host_calls::is_datagen_only_internal_class;
pub use host_calls::is_fabric_intermediary_class;
pub use host_calls::is_forbidden_host_class;
pub use jdk_classes::arena_constructible;
pub use jdk_classes::builtin_arena_constructible;
pub use limits::DEFAULT_FUEL;
pub use limits::MAX_CODE_LENGTH;
pub use limits::MAX_LAMBDA_CALL_DEPTH;
pub use limits::MAX_LOCAL_SLOTS;
pub use limits::MAX_OPERAND_STACK;
pub use limits::MAX_STRING_LEN;
pub use limits::MAX_WIDE_CODE_LENGTH;
pub use limits::MAX_WIDE_LOCAL_SLOTS;
pub use limits::TIER2_NO_WASM_LOWERING_OPCODES;
pub use limits::TIER2_SUPPORTED_OPCODES;
pub use limits::scan_method_opcodes;
pub use limits::tier2_lowerable_opcode;
pub use limits::tier2_supported_opcode;
pub use mod_fields::FieldStore;
pub use mod_fields::ModFieldHost;
pub use mod_fields::WideSubsetVmHost;
pub use op_metadata::CmpOp;
pub use op_metadata::Ldc2Const;
pub use op_metadata::LdcConst;
pub use op_metadata::ModFieldRef;
pub use shim_surface::ShimBacking;
pub use shim_surface::ShimClassSurface;
pub use shim_surface::ShimSurface;
pub use shim_surface::ShimSurfaceProvenance;
pub use shim_surface::event_is_cancellable;
pub use shim_surface::is_loader_event_class;
pub use shim_surface::shim_surface;
pub use shim_surface::shim_surface_provenance;
pub use value::VmType;
pub use value::VmValue;
pub use value::WideType;
pub use value::WideValue;
pub use verified_pool::VerifiedClassPool;
pub use verify::VerifiedMethod;
pub use verify::WidenProfile;
pub use verify::verify_subset_method;
pub use verify::verify_wide_method;
pub use wasm::EmittedWasmModule;
pub use wasm::REV3_EVENT_FIELD_CANCELLED;
pub use wasm::REV3_EVENT_FIELD_DAMAGE;
pub use wasm::REV3_EVENT_FIELD_ENTITY_HANDLE;
pub use wasm::REV3_EVENT_FIELD_PLAYER_HANDLE;
pub use wasm::WasmEmitOptions;
pub use wasm::WasmImportAbi;
pub use wasm_emit::emit_wasm_from_verified;
pub use wide_host_calls::ModHostCall;
pub use wide_host_calls::WideSig;
use classfile::BootstrapMethod;
use classfile::ConstantPool;
use classfile::CpEntry;
use decode_base::DResult;
use decode_base::Decoded;
use decode_base::VerifiedExceptionHandler;
use decode_base::operand_u1_at;
use decode_base::verr;
use decode_field::decode_field;
use decode_field::default_wide_value;
use decode_field::is_assignable_in_arena;
use decode_invoke::decode_invoke;
use decode_invoke::decode_invoke_dynamic;
use decode_ops::array_kind_of_load;
use decode_ops::array_kind_of_store;
use decode_ops::cp_ldc2;
use decode_ops::decode_invoke_special;
use decode_ops::decode_ldc;
use decode_ops::decode_new;
use decode_ops::decode_type_check;
use decode_ops::skip_switch_padding;
use descriptor::parse_field_type;
use execute::resolve_runtime_class;
use execute_ext::execute_ext_pure_op;
use execute_pure_jdk_op::execute_pure_jdk_op;
use execute_runtime_std_op::execute_runtime_std_op;
use execute_wide::execute_verified_wide_body;
use host_allowlist::CLAMP_CLASSES;
use host_allowlist::HostResolution;
use host_allowlist::MATH_CLASSES;
use host_allowlist::resolve_host_call;
use host_calls::descriptor_mentions_absent_optional_dep;
use host_calls::descriptor_mentions_client_only_with_pool;
use host_calls::is_client_or_datagen_trap_class;
use host_calls::is_forbidden_class;
use host_calls::is_pure_in_memory_io_class;
use host_calls::is_runtime_or_loader_core_namespace;
use host_calls::is_safe_granular_forbidden_owner;
use host_calls::is_safe_type_check_target;
use host_calls::method_has_client_only_annotation;
use insn::Insn;
use insn::PoolCallKind;
use invoke_lambda::compare_wide_values;
use invoke_lambda::extract_codec_desc;
use invoke_lambda::invoke_arena_lambda;
use invoke_lambda::take_int_stream_items;
use invoke_lambda::take_stream_items;
use jdk_classes::SurfaceResolution;
use jdk_classes::canonicalize_shaded_guava;
use jdk_classes::canonicalize_shaded_guava_descriptor;
use jdk_classes::resolve_surface_event_accessor;
use jdk_classes::standard_jdk_supertypes;
use joml_exec::execute_joml_math_op;
use joml_exec::format_uuid_bytes;
use joml_exec::parse_uuid_string;
use joml_exec::simple_base64_decode;
use joml_exec::simple_base64_encode;
use joml_exec::time_unit_scale;
use joml_exec::unescape_literal_pattern;
use limits::MAX_ATTRIBUTES;
use limits::MAX_CONSTANT_POOL;
use limits::MAX_FIELDS;
use limits::MAX_INTERFACES;
use limits::MAX_METHODS;
use mod_host_allowlist::ModHostResolution;
use mod_host_allowlist::resolve_mod_host_call;
use op_decls::ExtPureOp;
use op_decls::JomlMathOp;
use op_decls::PureConstKind;
use op_decls::PureJdkOp;
use op_decls::RuntimeStdOp;
use op_metadata::RecordMethodOp;
use op_metadata::StringConcatArg;
use op_metadata::SwitchBootstrapLabel;
use op_metadata::count_dfu_app_params;
use op_metadata::count_object_params;
use op_metadata::format_java_double;
use op_metadata::format_java_float;
use op_metadata::is_allowlisted_sam_method;
use op_metadata::is_backed_mutable_surface_owner;
use op_metadata::is_products_apply;
use op_metadata::parse_concat_params;
use op_metadata::parse_return_class;
use op_metadata::resolve_inherited_sam_interface;
use op_metadata::strip_array_base_class;
use pure_helpers::annotation_value_to_wide;
use pure_helpers::asm_descriptor_sort;
use pure_helpers::asm_descriptor_to_class_name;
use pure_helpers::clean_posix_path;
use pure_helpers::compute_break_boundaries;
use pure_helpers::extract_path_string;
use pure_helpers::hsb_to_rgb;
use pure_helpers::internal_to_asm_descriptor;
use pure_helpers::normalize_posix_path;
use pure_helpers::opt_str_to_wide;
use pure_helpers::parse_properties_bytes;
use pure_helpers::posix_name_components;
use pure_helpers::posix_parent;
use pure_helpers::sandbox_system_property;
use pure_helpers::split_asm_method_arg_descriptors;
use pure_helpers::split_rfc3986_uri;
use shim_surface::SURFACE_GAP_EVENT_ROWS;
use shim_surface::event_accessor_kind;
use shim_surface::split_method_entry;
use stream_collector::gson_parse_value;
use stream_collector::gson_serialize_value;
use stream_collector::run_stream_collector;
use verified_pool::VerifiedPoolClosure;
use verify::BranchRef;
use verify::BranchSlot;
use verify::DecodeCtx;
use verify::assign_branch;
use verify::has_clean_path_to_return;
use verify::is_wide_opcode;
use verify_inner::is_dead_client_dist_executor_lambda;
use verify_inner::is_safe_constant_private_field;
use verify_inner::read_s4;
use verify_inner::verify_with_profile_inner;
use wasm::ImportLayout;
use wasm::ImportResultBridge;
use wasm::LoweredCall;
use wasm::WasmEmitter;
use wasm::WasmKind;
use wasm::insn_successors;
use wasm::push_i32_leb;
use wasm::push_name;
use wasm::push_section;
use wasm::push_u32_leb;
use wasm::wasm_local_kinds;
use wide_helpers::DupX;
use wide_helpers::alloc_multidim_array;
use wide_helpers::array_element;
use wide_helpers::array_index;
use wide_helpers::byte_buf_is_be;
use wide_helpers::dup_x;
use wide_helpers::eval_switch_bootstrap;
use wide_helpers::execute_verified_wide_inner;
use wide_helpers::handle_of;
use wide_helpers::reject_arena_escape;
use wide_helpers::wide_value_slots;
use wide_helpers::write_bytes_to_arena_buf;
use wide_util::extract_char_sequence;
use wide_util::extract_collection_items;
use wide_util::extract_map_entries;
use wide_util::extract_throwable_message;
use wide_util::format_concat_value;
use wide_util::format_java_printf;
use wide_util::format_slf4j_message;
use wide_util::java_string_hash;
use wide_util::wide_value_as_bool;
use wide_util::wide_value_as_f64;
use wide_util::wide_value_as_i64;
use wide_util::wide_value_hash;
use wide_util::wide_value_to_display;
use wide_util::wide_value_to_string;
use wide_util::wide_values_equal;

// --- facts that stay in the hub ---
// The two `include_str!` surfaces resolve against this file's directory, so they
// are compiled in here rather than from a submodule: `../../compat/...` is the
// repository `compat/` tree from `mod-adapter-core/src/`.
/// The NeoForge 1.21.1 shim surface, compiled in so a binary built from this
/// tree always carries the exact checked-in facts.
pub const EMBEDDED_NEOFORGE_SHIM_SURFACE: &str =
    include_str!("../../compat/neoforge-events/shim-surface.json");

/// The Fabric shim surface, compiled in for the same reason.
pub const EMBEDDED_FABRIC_SHIM_SURFACE: &str =
    include_str!("../../compat/fabric-probe/shim-surface.json");

// `decode_insn` stays in the hub because it *is* the opcode contract the audits
// read: `tools/mod_tier_classifier.py` and
// `tests::opcode_table::tier2_supported_opcodes_match_every_decode_arm` both parse
// its `match opcode` arms out of this exact path. Moving it would silently blind
// both guards, so the hub keeps the decoder and the submodules keep its helpers.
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
                if is_forbidden_class(base) && !is_safe_type_check_target(base) {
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
        0xC2 => Decoded {
            insn: Insn::MonitorEnter,
            width: 1,
        },
        0xC3 => Decoded {
            insn: Insn::MonitorExit,
            width: 1,
        },
        0xC4 => {
            let sub = operand_u1(0)?;
            let idx = usize::from(u16::from_be_bytes([operand_u1(1)?, operand_u1(2)?]));
            match sub {
                0x15 => Decoded { insn: Insn::ILoad(idx), width: 4 },
                0x16 => Decoded { insn: Insn::LLoad(idx), width: 4 },
                0x17 => Decoded { insn: Insn::FLoad(idx), width: 4 },
                0x18 => Decoded { insn: Insn::DLoad(idx), width: 4 },
                0x19 => Decoded { insn: Insn::ALoad(idx), width: 4 },
                0x36 => Decoded { insn: Insn::IStore(idx), width: 4 },
                0x37 => Decoded { insn: Insn::LStore(idx), width: 4 },
                0x38 => Decoded { insn: Insn::FStore(idx), width: 4 },
                0x39 => Decoded { insn: Insn::DStore(idx), width: 4 },
                0x3A => Decoded { insn: Insn::AStore(idx), width: 4 },
                0x84 => {
                    let delta = i32::from(i16::from_be_bytes([operand_u1(3)?, operand_u1(4)?]));
                    Decoded {
                        insn: Insn::IInc { slot: idx, delta },
                        width: 6,
                    }
                }
                other => {
                    return Err(verr(VmError::DisallowedOpcode {
                        offset: at,
                        opcode: other,
                    }))
                }
            }
        },
        0xC5 => {
            let index = operand_u2()?;
            let dims = operand_u1(2)?;
            let element_class = cp.class_name(index, "multianewarray class")?.to_string();
            let array_dims = element_class.bytes().take_while(|&b| b == b'[').count();
            if dims == 0 || usize::from(dims) > array_dims || dims > 8 {
                return Err(verr(VmError::Malformed("multianewarray dimensions")));
            }
            if let Some(base) = strip_array_base_class(&element_class) {
                if is_forbidden_class(base) && !is_safe_type_check_target(base) {
                    return Err(verr(VmError::ForbiddenHostClass {
                        offset: at,
                        class: element_class,
                    }));
                }
            }
            Decoded {
                insn: Insn::MultiANewArray {
                    element_class,
                    dims,
                },
                width: 4,
            }
        },
        other => {
            return Err(verr(VmError::DisallowedOpcode {
                offset: at,
                opcode: other,
            }))
        }
    })
}
