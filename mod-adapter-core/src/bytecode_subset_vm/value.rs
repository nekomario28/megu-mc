// SPDX-License-Identifier: LGPL-3.0-or-later
//! The category-1 value universe (`VmValue`) and the widened category-1/category-2 universe
//! (`WideValue`) shared by the verifier, the interpreter, and the WASM lowering.

use super::*;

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
    pub(super) fn ty(&self) -> VmType {
        match self {
            Self::Int(_) => VmType::Int,
            Self::Float(_) => VmType::Float,
            Self::Ref(_) => VmType::Ref,
            Self::Str(_) => VmType::Str,
        }
    }

    pub(super) fn is_ref_kind(&self) -> bool {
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
