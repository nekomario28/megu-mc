// SPDX-License-Identifier: LGPL-3.0-or-later
//! JVMS §4.3 descriptor parsing: field types, method descriptors, and the slot widths the
//! verifier and the interpreter agree on.

use super::*;

/// One parsed JVM method descriptor. `result` is `None` for `V`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedDescriptor {
    /// Declared parameters, left-to-right.
    pub params: Vec<WideType>,
    /// Single result type, `None` for `void` (MVP has one result at most).
    pub result: Option<WideType>,
}

/// Parse one field type at `*pos`, advancing past it.
pub(super) fn parse_field_type(descriptor: &str, pos: &mut usize) -> Option<WideType> {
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
