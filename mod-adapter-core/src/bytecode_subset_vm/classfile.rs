// SPDX-License-Identifier: LGPL-3.0-or-later
//! JVMS §4 `.class` parsing: the constant pool (dual-slot `Long`/`Double` included), methods
//! with their `Code` attribute, bootstrap methods, and runtime-visible annotations.
//! Truncation, bad magic, oversized counts, and malformed modified UTF-8 are hard errors —
//! never a panic, never a partial class.

use super::*;

// JVMS §4 parsing
// ---------------------------------------------------------------------------

/// Big-endian bounds-checked cursor over one byte slice.
pub(super) struct Cursor<'a> {
    pub(super) bytes: &'a [u8],
    pub(super) pos: usize,
}

impl<'a> Cursor<'a> {
    pub(super) fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    pub(super) fn take(&mut self, n: usize, what: &'static str) -> Result<&'a [u8], VmError> {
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

    pub(super) fn skip(&mut self, n: usize, what: &'static str) -> Result<(), VmError> {
        self.take(n, what).map(|_| ())
    }

    pub(super) fn u1(&mut self, what: &'static str) -> Result<u8, VmError> {
        Ok(self.take(1, what)?[0])
    }

    pub(super) fn u2(&mut self, what: &'static str) -> Result<u16, VmError> {
        let b = self.take(2, what)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    pub(super) fn u4(&mut self, what: &'static str) -> Result<u32, VmError> {
        let b = self.take(4, what)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
}

/// Constant-pool entries the VM resolves. Dual-slot `Long`/`Double`
/// members occupy two indices exactly as the JVMS requires.
#[derive(Clone, Debug)]
pub(super) enum CpEntry {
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
pub(super) struct ConstantPool(Vec<CpEntry>);

impl ConstantPool {
    pub(super) fn entry(&self, index: u16, ctx: &'static str) -> Result<&CpEntry, VmError> {
        self.0
            .get(usize::from(index))
            .ok_or(VmError::BadConstantPoolIndex(ctx))
    }

    pub(super) fn utf8(&self, index: u16, ctx: &'static str) -> Result<&str, VmError> {
        match self.entry(index, ctx)? {
            CpEntry::Utf8(s) => Ok(s),
            _ => Err(VmError::BadConstantPoolTag(ctx)),
        }
    }

    pub(super) fn class_name(&self, index: u16, ctx: &'static str) -> Result<&str, VmError> {
        match self.entry(index, ctx)? {
            CpEntry::Class { name_index } => self.utf8(*name_index, ctx),
            _ => Err(VmError::BadConstantPoolTag(ctx)),
        }
    }

    /// `(class_name, method_name, descriptor)` for a `Methodref` or
    /// `InterfaceMethodref` constant-pool slot.
    pub(super) fn method_ref(&self, index: u16) -> Result<(&str, &str, &str), VmError> {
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
    pub(super) fn field_ref(&self, index: u16) -> Result<(&str, &str, &str), VmError> {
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

    pub(super) fn string_const(&self, index: u16, ctx: &'static str) -> Result<&str, VmError> {
        match self.entry(index, ctx)? {
            CpEntry::String { utf8_index } => self.utf8(*utf8_index, ctx),
            _ => Err(VmError::BadConstantPoolTag(ctx)),
        }
    }

    pub(super) fn method_type(&self, index: u16, ctx: &'static str) -> Result<&str, VmError> {
        match self.entry(index, ctx)? {
            CpEntry::MethodType { descriptor_index } => self.utf8(*descriptor_index, ctx),
            _ => Err(VmError::BadConstantPoolTag(ctx)),
        }
    }

    pub(super) fn method_handle(&self, index: u16, ctx: &'static str) -> Result<(u8, u16), VmError> {
        match self.entry(index, ctx)? {
            CpEntry::MethodHandle {
                reference_kind,
                reference_index,
            } => Ok((*reference_kind, *reference_index)),
            _ => Err(VmError::BadConstantPoolTag(ctx)),
        }
    }

    pub(super) fn invoke_dynamic(&self, index: u16) -> Result<(u16, &str, &str), VmError> {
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

    pub(super) fn bootstrap_static_arg(&self, index: u16, at: usize) -> Result<String, VmError> {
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
pub(super) fn mutf8_decode(bytes: &[u8]) -> Result<String, VmError> {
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

pub(super) fn read_constant_pool(r: &mut Cursor<'_>, count: u16) -> Result<ConstantPool, VmError> {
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
    /// Parsed `RuntimeVisibleAnnotations` on this method (internal annotation class -> pairs).
    pub annotations: BTreeMap<String, BTreeMap<String, AnnotationValue>>,
}

/// One `BootstrapMethods` table entry: the bootstrap method handle plus
/// its static constant-pool arguments. Java lambda bootstraps place the
/// implementation `MethodHandle` in argument slot 1.
#[derive(Clone, Debug)]
pub(super) struct BootstrapMethod {
    pub(super) bootstrap_method_ref: u16,
    pub(super) arguments: Vec<u16>,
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
    /// Direct superinterfaces declared by this class (`interfaces[]`).
    pub interfaces: Vec<String>,
    /// Declared fields `(name, descriptor, access_flags)`.
    pub fields: Vec<(String, String, u16)>,
    /// Every `method_info` that carried a `Code` attribute. A method
    /// listed here always has code; abstract/native methods are omitted
    /// (verification reports [`VmError::MethodNotFound`] for them).
    pub methods: Vec<ParsedMethod>,
    /// Class-level `RuntimeVisibleAnnotations` (JVMS §4.7.16):
    /// `annotation_internal_name -> (element_name -> value)`.
    pub class_annotations: BTreeMap<String, BTreeMap<String, AnnotationValue>>,
    /// Declared `@interface` annotation member signatures `(name, descriptor)`
    /// (abstract no-Code members of annotation interfaces).
    pub annotation_methods: Vec<(String, String)>,
    /// `@interface` member `AnnotationDefault` values (JVMS §4.7.22).
    pub annotation_defaults: BTreeMap<String, AnnotationValue>,
    pub(super) cp: ConstantPool,
    pub(super) bootstrap_methods: Vec<BootstrapMethod>,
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
pub(super) fn skip_attributes(r: &mut Cursor<'_>, what: &'static str) -> Result<(), VmError> {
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
    let interfaces_count = usize::from(r.u2("interfaces_count")?);
    if interfaces_count > MAX_INTERFACES {
        return Err(VmError::LimitExceeded("interfaces_count"));
    }
    let mut interfaces = Vec::with_capacity(interfaces_count.min(32));
    for _ in 0..interfaces_count {
        let iface_idx = r.u2("interface_index")?;
        interfaces.push(cp.class_name(iface_idx, "interface")?.to_string());
    }

    let fields_count = usize::from(r.u2("fields_count")?);
    if fields_count > MAX_FIELDS {
        return Err(VmError::LimitExceeded("fields_count"));
    }
    let mut fields = Vec::with_capacity(fields_count.min(64));
    for _ in 0..fields_count {
        let f_flags = r.u2("field access_flags")?;
        let f_name = cp.utf8(r.u2("field name_index")?, "field name")?.to_string();
        let f_desc = cp
            .utf8(r.u2("field descriptor_index")?, "field descriptor")?
            .to_string();
        fields.push((f_name, f_desc, f_flags));
        skip_attributes(&mut r, "field attributes_count")?;
    }

    let methods_count = usize::from(r.u2("methods_count")?);
    if methods_count > MAX_METHODS {
        return Err(VmError::LimitExceeded("methods_count"));
    }
    let mut methods = Vec::with_capacity(methods_count.min(64));
    let mut annotation_methods: Vec<(String, String)> = Vec::new();
    let mut annotation_defaults: BTreeMap<String, AnnotationValue> = BTreeMap::new();
    let is_annotation_iface = interfaces.iter().any(|i| i == "java/lang/annotation/Annotation");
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
        let mut method_annotations: BTreeMap<String, BTreeMap<String, AnnotationValue>> =
            BTreeMap::new();
        for _ in 0..attr_count {
            let attr_name = cp.utf8(r.u2("attribute_name_index")?, "attribute name")?;
            let len = r.u4("attribute_length")? as usize;
            let payload = r.take(len, "method attribute payload")?;
            if attr_name == "RuntimeVisibleAnnotations" {
                parse_runtime_visible_annotations(payload, &cp, &mut method_annotations);
                continue;
            }
            if attr_name == "AnnotationDefault" && is_annotation_iface {
                let mut ac = Cursor::new(payload);
                if let Some(val) = parse_annotation_element_value(&mut ac, &cp, 0) {
                    annotation_defaults.insert(name.clone(), val);
                }
                continue;
            }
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
                annotations: method_annotations,
            });
        } else if is_annotation_iface && descriptor.starts_with("()") {
            annotation_methods.push((name, descriptor));
        }
    }

    let class_attr_count = usize::from(r.u2("class attributes_count")?);
    if class_attr_count > MAX_ATTRIBUTES {
        return Err(VmError::LimitExceeded("class attributes_count"));
    }
    let mut bootstrap_methods = Vec::new();
    let mut class_annotations: BTreeMap<String, BTreeMap<String, AnnotationValue>> = BTreeMap::new();
    for _ in 0..class_attr_count {
        let attr_name = cp.utf8(r.u2("attribute_name_index")?, "attribute name")?;
        let len = r.u4("attribute_length")? as usize;
        let payload = r.take(len, "class attribute payload")?;
        if attr_name == "RuntimeVisibleAnnotations" {
            parse_runtime_visible_annotations(payload, &cp, &mut class_annotations);
            continue;
        }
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
        interfaces,
        fields,
        methods,
        class_annotations,
        annotation_methods,
        annotation_defaults,
        cp,
        bootstrap_methods,
    })
}

pub(super) fn descriptor_to_internal_name(desc: &str) -> Option<String> {
    desc.strip_prefix('L')
        .and_then(|s| s.strip_suffix(';'))
        .map(str::to_string)
}

pub(super) fn parse_annotation_element_value(
    c: &mut Cursor<'_>,
    cp: &ConstantPool,
    depth: u8,
) -> Option<AnnotationValue> {
    if depth > 4 {
        return None;
    }
    let tag = c.u1("annotation element_value tag").ok()?;
    match tag {
        b'B' | b'C' | b'I' | b'S' | b'Z' => {
            let idx = c.u2("const_value_index").ok()?;
            match cp.entry(idx, "annotation int").ok()? {
                CpEntry::Integer(v) => Some(AnnotationValue::Int(*v)),
                _ => None,
            }
        }
        b'J' => {
            let idx = c.u2("const_value_index").ok()?;
            match cp.entry(idx, "annotation long").ok()? {
                CpEntry::Long(v) => Some(AnnotationValue::Long(*v)),
                _ => None,
            }
        }
        b'F' => {
            let idx = c.u2("const_value_index").ok()?;
            match cp.entry(idx, "annotation float").ok()? {
                CpEntry::Float(v) => Some(AnnotationValue::Float(*v)),
                _ => None,
            }
        }
        b'D' => {
            let idx = c.u2("const_value_index").ok()?;
            match cp.entry(idx, "annotation double").ok()? {
                CpEntry::Double(v) => Some(AnnotationValue::Double(*v)),
                _ => None,
            }
        }
        b's' => {
            let idx = c.u2("const_value_index").ok()?;
            Some(AnnotationValue::Str(
                cp.utf8(idx, "annotation string").ok()?.to_string(),
            ))
        }
        b'e' => {
            let type_idx = c.u2("enum type_name_index").ok()?;
            let const_idx = c.u2("enum const_name_index").ok()?;
            let desc = cp.utf8(type_idx, "enum type").ok()?;
            let name = cp.utf8(const_idx, "enum const").ok()?.to_string();
            let internal = descriptor_to_internal_name(desc).unwrap_or_else(|| desc.to_string());
            Some(AnnotationValue::Enum(internal, name))
        }
        b'c' => {
            let idx = c.u2("class_info_index").ok()?;
            let desc = cp.utf8(idx, "class_info").ok()?;
            let internal = descriptor_to_internal_name(desc).unwrap_or_else(|| desc.to_string());
            Some(AnnotationValue::Class(internal))
        }
        b'@' => {
            let _type_idx = c.u2("nested annotation type").ok()?;
            let n_pairs = usize::from(c.u2("nested annotation pairs").ok()?);
            if n_pairs > 64 {
                return None;
            }
            for _ in 0..n_pairs {
                let _name_idx = c.u2("nested pair name").ok()?;
                parse_annotation_element_value(c, cp, depth + 1)?;
            }
            Some(AnnotationValue::Str("@nested".to_string()))
        }
        b'[' => {
            let n = usize::from(c.u2("array_value num_values").ok()?);
            if n > 64 {
                return None;
            }
            let mut items = Vec::with_capacity(n);
            for _ in 0..n {
                items.push(parse_annotation_element_value(c, cp, depth + 1)?);
            }
            Some(AnnotationValue::Array(items))
        }
        _ => None,
    }
}

pub(super) fn parse_runtime_visible_annotations(
    payload: &[u8],
    cp: &ConstantPool,
    out: &mut BTreeMap<String, BTreeMap<String, AnnotationValue>>,
) {
    let mut c = Cursor::new(payload);
    let Ok(num_ann) = c.u2("num_annotations") else {
        return;
    };
    for _ in 0..usize::from(num_ann).min(64) {
        let Ok(type_idx) = c.u2("annotation type_index") else {
            return;
        };
        let Ok(type_desc) = cp.utf8(type_idx, "annotation type") else {
            return;
        };
        let Some(ann_cls) = descriptor_to_internal_name(type_desc) else {
            return;
        };
        let Ok(n_pairs) = c.u2("num_element_value_pairs") else {
            return;
        };
        let mut pairs = BTreeMap::new();
        for _ in 0..usize::from(n_pairs).min(64) {
            let Ok(name_idx) = c.u2("element_name_index") else {
                return;
            };
            let Ok(elem_name) = cp.utf8(name_idx, "element_name") else {
                return;
            };
            let Some(val) = parse_annotation_element_value(&mut c, cp, 0) else {
                return;
            };
            pairs.insert(elem_name.to_string(), val);
        }
        out.insert(ann_cls, pairs);
    }
}

// ---------------------------------------------------------------------------
