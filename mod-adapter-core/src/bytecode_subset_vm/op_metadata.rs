// SPDX-License-Identifier: LGPL-3.0-or-later
//! Decoded-instruction metadata: `ldc` payloads, comparison and switch kinds, mod-field
//! references, `StringConcatFactory` argument shapes, and the SAM bookkeeping the
//! `invokedynamic` path resolves through.

use super::*;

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
pub(super) enum StringConcatArg {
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
    pub(super) fn wide_type(self) -> WideType {
        match self {
            Self::Boolean | Self::Byte | Self::Char | Self::Short | Self::Int => WideType::Int,
            Self::Long => WideType::Long,
            Self::Float => WideType::Float,
            Self::Double => WideType::Double,
            Self::String => WideType::Str,
            Self::Ref => WideType::Ref,
        }
    }

    pub(super) fn slot_width(self) -> usize {
        self.wide_type().slot_width()
    }
}

/// Static label argument for Java 21 `SwitchBootstraps.typeSwitch` / `enumSwitch`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SwitchBootstrapLabel {
    Class(String),
    Int(i32),
    Str(String),
}

/// Which `java/lang/runtime/ObjectMethods.bootstrap` method a Java `record`
/// synthesized.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RecordMethodOp {
    ToString,
    HashCode,
    Equals,
}

pub(super) fn format_java_float(value: f32) -> String {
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

pub(super) fn format_java_double(value: f64) -> String {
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

pub(super) fn strip_array_base_class(descriptor_or_internal: &str) -> Option<&str> {
    let stripped = descriptor_or_internal.trim_start_matches('[');
    if stripped.len() == descriptor_or_internal.len() {
        return Some(descriptor_or_internal);
    }
    stripped.strip_prefix('L').and_then(|s| s.strip_suffix(';'))
}

pub(super) fn parse_concat_params(descriptor: &str) -> Option<Vec<StringConcatArg>> {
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

pub(super) fn parse_return_class(descriptor: &str) -> Option<&str> {
    let close = descriptor.find(')')?;
    let ret = &descriptor[close + 1..];
    ret.strip_prefix('L').and_then(|s| s.strip_suffix(';'))
}

/// Pure JDK functional-interface SAM signatures dispatchable on a hook-local
/// `ArenaPayload::Lambda` handle.
pub(super) fn is_allowlisted_sam_method(class: &str, name: &str, descriptor: &str) -> bool {
    ALLOWLISTED_SAM_SIGNATURES
        .iter()
        .any(|&(c, n, d)| c == class && n == name && d == descriptor)
}

pub(super) const ALLOWLISTED_SAM_SIGNATURES: &[(&str, &str, &str)] = &[
    ("java/lang/Runnable", "run", "()V"),
    ("java/util/function/Supplier", "get", "()Ljava/lang/Object;"),
    ("java/util/function/IntSupplier", "getAsInt", "()I"),
    ("java/util/function/LongSupplier", "getAsLong", "()J"),
    ("java/util/function/DoubleSupplier", "getAsDouble", "()D"),
    ("java/util/function/BooleanSupplier", "getAsBoolean", "()Z"),
    ("java/util/function/Consumer", "accept", "(Ljava/lang/Object;)V"),
    ("java/util/function/IntConsumer", "accept", "(I)V"),
    ("java/util/function/LongConsumer", "accept", "(J)V"),
    ("java/util/function/DoubleConsumer", "accept", "(D)V"),
    ("java/util/function/Predicate", "test", "(Ljava/lang/Object;)Z"),
    ("java/util/function/IntPredicate", "test", "(I)Z"),
    ("java/util/function/LongPredicate", "test", "(J)Z"),
    ("java/util/function/DoublePredicate", "test", "(D)Z"),
    ("java/util/function/Function", "apply", "(Ljava/lang/Object;)Ljava/lang/Object;"),
    ("java/util/function/UnaryOperator", "apply", "(Ljava/lang/Object;)Ljava/lang/Object;"),
    ("java/util/function/IntUnaryOperator", "applyAsInt", "(I)I"),
    ("java/util/function/LongUnaryOperator", "applyAsLong", "(J)J"),
    ("java/util/function/DoubleUnaryOperator", "applyAsDouble", "(D)D"),
    ("java/util/function/IntBinaryOperator", "applyAsInt", "(II)I"),
    ("java/util/function/IntFunction", "apply", "(I)Ljava/lang/Object;"),
    ("java/util/function/ToIntFunction", "applyAsInt", "(Ljava/lang/Object;)I"),
    ("java/util/function/ToLongFunction", "applyAsLong", "(Ljava/lang/Object;)J"),
    ("java/util/function/ToDoubleFunction", "applyAsDouble", "(Ljava/lang/Object;)D"),
    ("java/util/function/BiConsumer", "accept", "(Ljava/lang/Object;Ljava/lang/Object;)V"),
    ("java/util/function/BiPredicate", "test", "(Ljava/lang/Object;Ljava/lang/Object;)Z"),
    ("java/util/function/BiFunction", "apply", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;"),
    ("java/util/function/BinaryOperator", "apply", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;"),
    ("java/util/Comparator", "compare", "(Ljava/lang/Object;Ljava/lang/Object;)I"),
    ("com/google/common/base/Supplier", "get", "()Ljava/lang/Object;"),
    ("com/google/common/base/Function", "apply", "(Ljava/lang/Object;)Ljava/lang/Object;"),
    ("com/google/common/base/Predicate", "apply", "(Ljava/lang/Object;)Z"),
    ("com/google/common/base/Predicate", "test", "(Ljava/lang/Object;)Z"),
    ("net/minecraft/util/TimeSource$NanoTimeSource", "getAsLong", "()J"),
    ("kotlin/jvm/functions/Function0", "invoke", "()Ljava/lang/Object;"),
    ("kotlin/jvm/functions/Function1", "invoke", "(Ljava/lang/Object;)Ljava/lang/Object;"),
    ("kotlin/jvm/functions/Function2", "invoke", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;"),
    ("kotlin/jvm/functions/Function3", "invoke", "(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;"),
    ("kotlin/jvm/functions/Function4", "invoke", "(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;"),
    ("kotlin/jvm/functions/Function5", "invoke", "(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;"),
    ("kotlin/jvm/functions/Function6", "invoke", "(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;"),
    ("kotlin/jvm/functions/Function7", "invoke", "(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;"),
    ("kotlin/jvm/functions/Function8", "invoke", "(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;"),
    ("org/apache/logging/log4j/util/TriConsumer", "accept", "(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)V"),
];

pub(super) fn resolve_inherited_sam_interface(
    pool: &VerifiedClassPool,
    class: &str,
    name: &str,
    descriptor: &str,
) -> Option<&'static str> {
    ALLOWLISTED_SAM_SIGNATURES
        .iter()
        .find(|&&(iface, m, d)| m == name && d == descriptor && pool.is_assignable(class, iface))
        .map(|&(iface, _, _)| iface)
}

/// Backed host/math owners whose declared public/protected instance fields
/// may be updated via `0xB5 putfield` inside a hook-local rollback overlay
/// (`putstatic` and `at_fields` remain strictly forbidden).
pub(super) fn is_backed_mutable_surface_owner(class: &str) -> bool {
    if is_forbidden_class(class) {
        return false;
    }
    matches!(
        class,
        "net/minecraft/world/entity/player/Abilities"
            | "net/minecraft/world/food/FoodData"
            | "net/minecraft/world/inventory/Slot"
            | "net/minecraft/world/level/Level"
            | "net/minecraft/core/BlockPos$MutableBlockPos"
            | "net/minecraft/server/network/ServerGamePacketListenerImpl"
            | "net/minecraft/world/level/block/state/BlockBehaviour$Properties"
            | "org/joml/Vector2f"
            | "org/joml/Vector2d"
            | "org/joml/Vector2i"
            | "org/joml/Vector3f"
            | "org/joml/Vector3d"
            | "org/joml/Vector3i"
            | "org/joml/Vector4f"
            | "org/joml/Vector4d"
            | "org/joml/Quaternionf"
            | "org/joml/Quaterniond"
            | "org/joml/Matrix3f"
            | "org/joml/Matrix4f"
            | "org/joml/Matrix3d"
            | "org/joml/Matrix4d"
    ) || class.starts_with("kotlin/jvm/internal/Ref$")
        || shim_surface().is_assignable(class, "net/minecraft/world/entity/Entity")
}

/// Count `Lcom/mojang/datafixers/kinds/App;` parameters (1..=16) for `RecordCodecBuilder$Instance.group`.
pub(super) fn count_dfu_app_params(descriptor: &str) -> Option<u8> {
    let close = descriptor.find(')')?;
    let body = &descriptor.strip_prefix('(')?.as_bytes()[..close - 1];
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
pub(super) fn is_products_apply(class: &str, descriptor: &str) -> bool {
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
pub(super) fn count_object_params(descriptor: &str, ret: &str) -> Option<u8> {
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
