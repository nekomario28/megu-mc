// SPDX-License-Identifier: LGPL-3.0-or-later
//! Small pure helpers the widened executors call: annotation-to-value conversion, URI splitting,
//! ASM descriptor sorting, properties parsing, POSIX path algebra, sandboxed system properties,
//! break iteration, and HSB→RGB.

use super::*;

pub(super) fn annotation_value_to_wide(av: &AnnotationValue, arena: &mut HookArena) -> Result<WideValue, VmError> {
    Ok(match av {
        AnnotationValue::Int(i) => WideValue::Int(*i),
        AnnotationValue::Long(l) => WideValue::Long(*l),
        AnnotationValue::Float(f) => WideValue::Float(*f),
        AnnotationValue::Double(d) => WideValue::Double(*d),
        AnnotationValue::Str(s) => WideValue::Str(s.clone()),
        AnnotationValue::Enum(cls, name) => {
            let h = arena.alloc(ArenaPayload::EnumInstance {
                class: cls.clone(),
                name: name.clone(),
                ordinal: 0,
            })?;
            WideValue::Ref(h)
        }
        AnnotationValue::Class(cls) => {
            let h = arena.intern_class_token(cls)?;
            WideValue::Ref(h)
        }
        AnnotationValue::Array(items) => {
            let mut elems = Vec::with_capacity(items.len());
            for item in items {
                elems.push(annotation_value_to_wide(item, arena)?);
            }
            let ah = arena.alloc(ArenaPayload::Array {
                kind: ArrayKind::Ref,
                element_class: None,
                elements: elems,
            })?;
            WideValue::Ref(ah)
        }
    })
}

pub(super) fn opt_str_to_wide(opt: Option<String>) -> WideValue {
    match opt {
        Some(s) => WideValue::Str(s),
        None => WideValue::Ref(0),
    }
}

pub(super) struct Rfc3986Parts {
    pub(super) scheme: Option<String>,
    pub(super) authority: Option<String>,
    pub(super) host: Option<String>,
    pub(super) port: i32,
    pub(super) path: String,
    pub(super) query: Option<String>,
    pub(super) fragment: Option<String>,
    pub(super) ssp: String,
}

pub(super) fn split_rfc3986_uri(raw: &str) -> Rfc3986Parts {
    let (without_frag, fragment) = match raw.split_once('#') {
        Some((a, f)) => (a, Some(f.to_string())),
        None => (raw, None),
    };
    let (scheme, ssp_str) = match without_frag.split_once(':') {
        Some((s, rest))
            if !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')) =>
        {
            (Some(s.to_string()), rest)
        }
        _ => (None, without_frag),
    };
    let ssp = ssp_str.to_string();
    let (before_q, query) = match ssp_str.split_once('?') {
        Some((a, q)) => (a, Some(q.to_string())),
        None => (ssp_str, None),
    };
    let (authority, path) = if let Some(rest) = before_q.strip_prefix("//") {
        match rest.find('/') {
            Some(i) => (Some(rest[..i].to_string()), rest[i..].to_string()),
            None => (Some(rest.to_string()), String::new()),
        }
    } else {
        (None, before_q.to_string())
    };
    let (host, port) = match authority.as_deref() {
        Some(auth) => {
            let hp = auth.rsplit_once('@').map_or(auth, |(_, x)| x);
            match hp.rsplit_once(':') {
                Some((h, p)) => match p.parse::<i32>() {
                    Ok(pn) => (Some(h.to_string()), pn),
                    Err(_) => (Some(hp.to_string()), -1),
                },
                None => (Some(hp.to_string()), -1),
            }
        }
        None => (None, -1),
    };
    Rfc3986Parts {
        scheme,
        authority,
        host,
        port,
        path,
        query,
        fragment,
        ssp,
    }
}

pub(super) fn internal_to_asm_descriptor(cls: &str) -> String {
    match cls {
        "void" => "V".to_string(),
        "boolean" => "Z".to_string(),
        "char" => "C".to_string(),
        "byte" => "B".to_string(),
        "short" => "S".to_string(),
        "int" => "I".to_string(),
        "float" => "F".to_string(),
        "long" => "J".to_string(),
        "double" => "D".to_string(),
        s if s.starts_with('[') => s.to_string(),
        s => format!("L{s};"),
    }
}

pub(super) fn asm_descriptor_sort(desc: &str) -> i32 {
    match desc.as_bytes().first().copied() {
        Some(b'V') => 0,
        Some(b'Z') => 1,
        Some(b'C') => 2,
        Some(b'B') => 3,
        Some(b'S') => 4,
        Some(b'I') => 5,
        Some(b'F') => 6,
        Some(b'J') => 7,
        Some(b'D') => 8,
        Some(b'[') => 9,
        Some(b'L') => 10,
        Some(b'(') => 11,
        _ => 10,
    }
}

pub(super) fn asm_descriptor_to_class_name(desc: &str) -> String {
    match desc {
        "V" => "void".to_string(),
        "Z" => "boolean".to_string(),
        "C" => "char".to_string(),
        "B" => "byte".to_string(),
        "S" => "short".to_string(),
        "I" => "int".to_string(),
        "F" => "float".to_string(),
        "J" => "long".to_string(),
        "D" => "double".to_string(),
        s if s.starts_with('[') => {
            let dims = s.bytes().take_while(|&b| b == b'[').count();
            let mut out = asm_descriptor_to_class_name(&s[dims..]);
            for _ in 0..dims {
                out.push_str("[]");
            }
            out
        }
        s => s
            .strip_prefix('L')
            .and_then(|x| x.strip_suffix(';'))
            .unwrap_or(s)
            .replace('/', "."),
    }
}

pub(super) fn split_asm_method_arg_descriptors(desc: &str) -> Vec<String> {
    let mut out = Vec::new();
    let Some(inner) = desc.strip_prefix('(').and_then(|s| s.split_once(')')).map(|(a, _)| a) else {
        return out;
    };
    let bytes = inner.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        while i < bytes.len() && bytes[i] == b'[' {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == b'L' {
            if let Some(rel) = inner[i + 1..].find(';') {
                i += rel + 2;
            } else {
                break;
            }
        } else {
            i += 1;
        }
        out.push(inner[start..i].to_string());
    }
    out
}

pub(super) fn parse_properties_bytes(bytes: &[u8]) -> BTreeMap<String, String> {
    let text = String::from_utf8_lossy(bytes);
    let mut out = BTreeMap::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('!') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=').or_else(|| line.split_once(':')) {
            if out.len() >= 1024 {
                break;
            }
            out.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    out
}

pub(super) fn clean_posix_path(raw: &str) -> String {
    let s = raw.replace('\\', "/");
    let abs = s.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in s.split('/') {
        if !seg.is_empty() {
            parts.push(seg);
        }
    }
    let joined = parts.join("/");
    if abs {
        format!("/{joined}")
    } else {
        joined
    }
}

pub(super) fn normalize_posix_path(raw: &str) -> String {
    let s = raw.replace('\\', "/");
    let abs = s.starts_with('/');
    let mut stack: Vec<&str> = Vec::new();
    for seg in s.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if stack.last().is_some_and(|last| *last != "..") {
                    stack.pop();
                } else if !abs {
                    stack.push("..");
                }
            }
            other => stack.push(other),
        }
    }
    let joined = stack.join("/");
    if abs {
        format!("/{joined}")
    } else {
        joined
    }
}

pub(super) fn posix_name_components(path: &str) -> Vec<&str> {
    path.split('/').filter(|seg| !seg.is_empty()).collect()
}

pub(super) fn posix_parent(path: &str) -> Option<String> {
    let abs = path.starts_with('/');
    let parts = posix_name_components(path);
    if parts.is_empty() {
        return None;
    }
    if parts.len() == 1 {
        return if abs { Some("/".to_string()) } else { None };
    }
    let parent = parts[..parts.len() - 1].join("/");
    Some(if abs { format!("/{parent}") } else { parent })
}

pub(super) fn extract_path_string(val: &WideValue, arena: &HookArena) -> String {
    match val {
        WideValue::Str(s) => s.replace('\\', "/"),
        WideValue::Ref(h) if is_arena_handle(*h) => match arena.get(*h) {
            Some(ArenaPayload::PathValue { path }) => path.clone(),
            _ => wide_value_to_string(val, arena).replace('\\', "/"),
        },
        _ => wide_value_to_string(val, arena).replace('\\', "/"),
    }
}

pub(super) fn sandbox_system_property(key: &str) -> Option<&'static str> {
    match key {
        "line.separator" => Some("\n"),
        "file.separator" => Some("/"),
        "path.separator" => Some(":"),
        "os.name" => Some("Linux"),
        "os.arch" => Some("amd64"),
        "os.version" => Some("6.0"),
        "java.version" | "java.specification.version" => Some("21"),
        "java.vm.name" => Some("Megu Tier-2 Bytecode VM"),
        "java.vendor" | "java.vm.vendor" => Some("Megu"),
        "file.encoding" | "native.encoding" => Some("UTF-8"),
        "user.language" => Some("en"),
        "user.country" => Some("US"),
        "user.timezone" => Some("UTC"),
        "user.dir" => Some("/megu"),
        "java.io.tmpdir" => Some("/tmp"),
        _ => None,
    }
}

/// Pure deterministic UTF-16 code-unit boundary table for `java/text/BreakIterator`
/// (modes: 0=line, 1=word, 2=character, 3=sentence).
pub(super) fn compute_break_boundaries(mode: u8, text: &str) -> Vec<usize> {
    let utf16_len: usize = text.encode_utf16().count();
    if utf16_len == 0 {
        return vec![0];
    }
    let mut bounds = vec![0usize];
    let chars: Vec<(usize, char)> = {
        let mut pos = 0usize;
        let mut out = Vec::new();
        for ch in text.chars() {
            out.push((pos, ch));
            pos += ch.len_utf16();
        }
        out
    };
    match mode {
        2 => {
            // Character breaks: every scalar value boundary.
            for (pos, ch) in &chars {
                let end = pos + ch.len_utf16();
                if *bounds.last().unwrap_or(&0) != end {
                    bounds.push(end);
                }
            }
        }
        1 => {
            // Word breaks: transitions between alphanumeric/underscore and non-word runs.
            let is_word = |c: char| c.is_alphanumeric() || c == '_';
            for i in 1..chars.len() {
                let prev = chars[i - 1].1;
                let curr = chars[i].1;
                if is_word(prev) != is_word(curr) || (!is_word(prev) && !is_word(curr) && prev.is_whitespace() != curr.is_whitespace()) {
                    bounds.push(chars[i].0);
                }
            }
            if *bounds.last().unwrap_or(&0) != utf16_len {
                bounds.push(utf16_len);
            }
        }
        3 => {
            // Sentence breaks: after `.` / `!` / `?` followed by whitespace or EOL.
            for i in 0..chars.len() {
                let c = chars[i].1;
                if matches!(c, '.' | '!' | '?') {
                    let mut j = i + 1;
                    while j < chars.len() && chars[j].1.is_whitespace() {
                        j += 1;
                    }
                    let b = if j < chars.len() { chars[j].0 } else { utf16_len };
                    if *bounds.last().unwrap_or(&0) < b {
                        bounds.push(b);
                    }
                }
            }
            if *bounds.last().unwrap_or(&0) != utf16_len {
                bounds.push(utf16_len);
            }
        }
        _ => {
            // Line breaks (UAX #14 essential subset): after whitespace runs, hyphens, or `\n`.
            let mut i = 0usize;
            while i < chars.len() {
                let (_, c) = chars[i];
                if c == '\n' {
                    let b = chars[i].0 + c.len_utf16();
                    if *bounds.last().unwrap_or(&0) < b {
                        bounds.push(b);
                    }
                    i += 1;
                } else if c.is_whitespace() {
                    while i < chars.len() && chars[i].1.is_whitespace() && chars[i].1 != '\n' {
                        i += 1;
                    }
                    let b = if i < chars.len() { chars[i].0 } else { utf16_len };
                    if *bounds.last().unwrap_or(&0) < b {
                        bounds.push(b);
                    }
                } else if c == '-' {
                    let b = chars[i].0 + c.len_utf16();
                    if *bounds.last().unwrap_or(&0) < b {
                        bounds.push(b);
                    }
                    i += 1;
                } else {
                    i += 1;
                }
            }
            if *bounds.last().unwrap_or(&0) != utf16_len {
                bounds.push(utf16_len);
            }
        }
    }
    bounds
}

pub(super) fn hsb_to_rgb(hue: f32, saturation: f32, brightness: f32) -> i32 {
    let (r, g, b) = if saturation == 0.0 {
        let v = (brightness * 255.0 + 0.5) as u32 & 0xFF;
        (v, v, v)
    } else {
        let h = (hue - hue.floor()) * 6.0;
        let f = h - h.floor();
        let p = brightness * (1.0 - saturation);
        let q = brightness * (1.0 - saturation * f);
        let t = brightness * (1.0 - (saturation * (1.0 - f)));
        let u = |x: f32| (x.clamp(0.0, 1.0) * 255.0 + 0.5) as u32 & 0xFF;
        match h as i32 {
            0 => (u(brightness), u(t), u(p)),
            1 => (u(q), u(brightness), u(p)),
            2 => (u(p), u(brightness), u(t)),
            3 => (u(p), u(q), u(brightness)),
            4 => (u(t), u(p), u(brightness)),
            _ => (u(brightness), u(p), u(q)),
        }
    };
    (0xFF00_0000 | (r << 16) | (g << 8) | b) as i32
}
