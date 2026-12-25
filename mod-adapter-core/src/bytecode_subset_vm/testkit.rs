// SPDX-License-Identifier: LGPL-3.0-or-later
//! Minimal JVMS §4 `.class` assembler used to construct real
//! `0xCAFEBABE` class binaries in tests — deterministic, offline, and
//! toolchain-independent (no `javac` required). It emits a valid
//! `public` class extending `java/lang/Object` whose methods each carry
//! a single well-formed `Code` attribute.
//!
//! This is a test-support utility: it validates nothing beyond the
//! constant-pool index space, so tests can deliberately build hostile or
//! malformed classes (bad branch targets, disallowed opcodes, Runtime/
//! JNDI method refs) to exercise the verifier's fail-closed paths.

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
