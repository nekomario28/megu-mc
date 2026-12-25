// SPDX-License-Identifier: LGPL-3.0-or-later
//! 12-byte compact voxel vertex stream and its WGSL unpack rewrites.

use super::*;

/// Section-in-region offset packed into `PackedVertex::attributes` bits
/// 24-31 for the shared 8x4x8-section region arena: `sx | (sy << 3) |
/// (sz << 5)` where `sx, sz in 0..8` and `sy in 0..4`. Every WGSL decode
/// and post-pack consumer reads only attribute bits 0-17, so the top
/// byte (quad extents/corner, dead on the GPU) is cleared and reused —
/// and the section-local `position` word keeps all 25 coordinate bits
/// (including the 1/1024 `ly` precision) 100% untouched.
#[doc(hidden)]
pub fn region_section_word(origin: [i32; 3], coord: SectionCoord) -> u32 {
    let sx = (coord.0 - origin[0]) as u32;
    let sy = (coord.1 - origin[1]) as u32;
    let sz = (coord.2 - origin[2]) as u32;
    (sx | (sy << 3) | (sz << 5)) << 24
}

/// Region-arena variant of [`COMPACT_VERTEX_WGSL_UNPACK`]. The arena's
/// opaque streams draw through the canonical shared index buffer, so the
/// quad extents + corner index in compact-attribute bits 20-29 are dead
/// on the GPU; [`RegionArena::insert`] writes the section-in-region word
/// `sx | sy<<3 | sz<<5` into bits 20-27 instead, and this decode lifts it
/// back into `attributes` bits 24-31 — the exact slot the 16-byte stream
/// carried (`let sec = attributes >> 24u`).
pub(super) const COMPACT_VERTEX_WGSL_UNPACK_REGION: &str = r#"
fn unpack_compact_voxel_vertex_region(input: CompactVoxelVertexInput) -> PackedVoxelVertexWords {
    let pos_index = input.word0 & 0x7fffffu;
    let attr_lo = input.word0 >> 23u;
    let attr_hi = input.word1 & 0x1fffffu;
    let attr = attr_lo | (attr_hi << 9u);

    let y_fixed = pos_index / 289u;
    let rem = pos_index - y_fixed * 289u;
    let z = rem / 17u;
    let x = rem - z * 17u;

    var out: PackedVoxelVertexWords;
    out.position = x | (z << 5u) | (y_fixed << 10u);
    out.state_id = ((input.word1 >> 21u) & 0x7ffu) | ((input.word2 & 0xffu) << 11u);
    out.attributes = (attr & 0xfffffu) | (((attr >> 20u) & 0xffu) << 24u);
    out.tint = input.word2 >> 8u;
    return out;
}
"#;

/// One 16-byte `PackedVertex` WGSL input struct to rewrite for the
/// 12-byte compact stream: the struct name, the parameter name its
/// vertex entries bind, and the original `@location` field names in
/// order. Field 3 is `tint` for terrain, `sway_kind` for the cutout
/// caster — both alias the packed tint word's slot in the upload stream.
pub(super) struct PackedVertexInputSpec {
    pub(super) input_struct: &'static str,
    pub(super) param: &'static str,
    pub(super) fields: [&'static str; 4],
}

pub(super) const PACKED_VERTEX_INPUT_SPECS: &[PackedVertexInputSpec] = &[
    PackedVertexInputSpec {
        input_struct: "TerrainVertex",
        param: "in",
        fields: ["packed_pos", "state_id", "attributes", "tint"],
    },
    PackedVertexInputSpec {
        input_struct: "TranslucentVertex",
        param: "in",
        fields: ["packed_pos", "state_id", "attributes", "tint"],
    },
    PackedVertexInputSpec {
        input_struct: "CutoutInput",
        param: "input",
        fields: ["packed_pos", "state_id", "attributes", "sway_kind"],
    },
];

/// Rewrite a built-in packed-terrain WGSL module for the 12-byte
/// `CompactVoxelVertex` stream: every four-word vertex-input struct
/// becomes `word0..2`, each consuming vertex entry unpacks through the
/// exact `client-port` bit layout and rebinds a `<Struct>Packed` record
/// with the original field names so every decode body stays
/// byte-identical, and the unpack code is appended. `region_opaque_fn`
/// names the one entry that consumes region-arena vertices — it unpacks
/// through the section-word variant instead. Panics on anchor drift,
/// matching `region_opaque_wgsl`: a silently wrong layout is worse than
/// a loud build failure.
pub fn compact_terrain_wgsl(source: &str, region_opaque_fn: Option<&str>) -> String {
    let mut out = source.to_string();
    for spec in PACKED_VERTEX_INPUT_SPECS {
        // Struct bodies may interleave field comments (`CutoutInput`
        // documents `sway_kind`), so match the record by brace range and
        // verify each `@location` line individually.
        let open = format!("struct {} {{", spec.input_struct);
        let Some(struct_at) = out.find(&open) else {
            continue;
        };
        let Some(close_rel) = out[struct_at..].find("};") else {
            panic!("compact WGSL: {} body unterminated", spec.input_struct);
        };
        for (loc, field) in spec.fields.iter().enumerate() {
            let attr = format!("@location({loc}) {field}: u32");
            assert!(
                out[struct_at..struct_at + close_rel].contains(&attr),
                "compact WGSL: {} lost {attr}",
                spec.input_struct
            );
        }
        out.replace_range(
            struct_at..struct_at + close_rel + 2,
            &format!(
                "struct {} {{\n    @location(0) word0: u32,\n    @location(1) word1: u32,\n    @location(2) word2: u32,\n}};\n\nstruct {}Packed {{\n    {}: u32,\n    {}: u32,\n    {}: u32,\n    {}: u32,\n}};",
                spec.input_struct,
                spec.input_struct,
                spec.fields[0],
                spec.fields[1],
                spec.fields[2],
                spec.fields[3]
            ),
        );
        // Inject the unpack + rebind at the top of every vertex entry
        // taking `(param: Struct)`. Entries' `cv_packed` rebinds share the
        // name — each fn body is a fresh scope.
        let signature = format!("({}: {})", spec.param, spec.input_struct);
        let mut injected = 0u32;
        let mut search = 0usize;
        while let Some(rel) = out[search..].find(&signature) {
            let sig_open = search + rel;
            search = sig_open + signature.len();
            let name_start = out[..sig_open]
                .rfind(|c: char| !(c.is_alphanumeric() || c == '_'))
                .map_or(0, |index| index + 1);
            if !out[..name_start].trim_end().ends_with("fn") {
                continue;
            }
            let fn_name = &out[name_start..sig_open];
            let unpack = if region_opaque_fn == Some(fn_name) {
                "unpack_compact_voxel_vertex_region"
            } else {
                "unpack_compact_voxel_vertex"
            };
            let Some(brace_rel) = out[sig_open..].find('{') else {
                break;
            };
            let insert_at = sig_open + brace_rel + 1;
            let injection = format!(
                "\n    let pv_words = {unpack}(CompactVoxelVertexInput({p}.word0, {p}.word1, {p}.word2));\n    let cv_packed = {s}Packed(pv_words.position, pv_words.state_id, pv_words.attributes, pv_words.tint);",
                p = spec.param,
                s = spec.input_struct,
            );
            out.insert_str(insert_at, &injection);
            search = insert_at + injection.len();
            injected += 1;
        }
        assert!(
            injected > 0,
            "compact WGSL: no vertex entry consumes {}",
            spec.input_struct
        );
    }
    // Rebind every original field access to the unpacked words — fragment
    // inputs declare none of these names, so each pattern only occurs in
    // a rewritten vertex body.
    for spec in PACKED_VERTEX_INPUT_SPECS {
        for field in spec.fields {
            out = out.replace(
                &format!("{}.{field}", spec.param),
                &format!("cv_packed.{field}"),
            );
        }
    }
    out.push('\n');
    out.push_str(COMPACT_VERTEX_WGSL_UNPACK);
    if region_opaque_fn.is_some() {
        out.push_str(COMPACT_VERTEX_WGSL_UNPACK_REGION);
    }
    // Anchor verification: the compact stream is only correct when an
    // unpack bound every rewritten entry and no 16-byte field access
    // survived.
    assert!(
        out.contains("unpack_compact_voxel_vertex(CompactVoxelVertexInput(")
            || out.contains("unpack_compact_voxel_vertex_region(CompactVoxelVertexInput("),
        "compact WGSL lost its vertex unpack"
    );
    for spec in PACKED_VERTEX_INPUT_SPECS {
        for field in spec.fields {
            assert!(
                !out.contains(&format!("{}.{field}", spec.param)),
                "compact WGSL kept a 16-byte field access: {}.{field}",
                spec.param
            );
        }
    }
    // Camera-relative terrain lane. `COMPOSITE_TERRAIN_WGSL` already carries
    // the new decls and decode natively, so every replace below is a no-op
    // on it; the simple-path modules (`TERRAIN_OPAQUE_WGSL` /
    // `TERRAIN_TRANSLUCENT_WGSL`, owned by `client-app`) and the shadow
    // cutout caster's `ShadowSection` get the same contract spliced in
    // here — one transform covers every terrain module this helper sees.
    out = out.replace(
        "    fog_end: f32,\n    _pad: vec2<f32>,\n};",
        "    fog_end: f32,\n    _pad: vec4<f32>,\n    camera_anchor: vec3<i32>,\n    _pad_anchor: i32,\n    camera_frac: vec3<f32>,\n    _pad_frac: f32,\n    view_proj_rel: mat4x4<f32>,\n};",
    );
    out = out.replace(
        "    biome_tint_strength: f32,\n};",
        "    biome_tint_strength: f32,\n    origin_i: vec3<i32>,\n    _pad_origin_i: i32,\n};",
    );
    out = out.replace(
        "let world = section.origin + vec3<f32>(lx, ly, lz);",
        "let world_rel = vec3<f32>(section.origin_i - frame.camera_anchor) + vec3<f32>(lx, ly, lz) - frame.camera_frac;",
    );
    out = out.replace(
        "out.clip = frame.view_proj * vec4<f32>(world, 1.0);",
        "out.clip = frame.view_proj_rel * vec4<f32>(world_rel, 1.0);",
    );
    out = out.replace(
        "let dist = distance(world, frame.camera_pos);",
        "let dist = length(world_rel);",
    );
    // A module that still clips through the absolute `view_proj` would
    // compile (the field remains in the uniform) yet keep far-world f32
    // jitter — fail the build instead of shipping the silent fallback.
    assert!(
        !out.contains("out.clip = frame.view_proj * vec4<f32>(world, 1.0);"),
        "compact WGSL kept an absolute view_proj terrain clip"
    );
    out
}

/// A pack-authored vertex-input struct that matches the 16-byte
/// `PackedVertex` upload contract: exactly four `u32` fields at
/// `@location(0..3)` under arbitrary names. `fields` lists
/// `(location, field_name)` in declaration order.
pub(super) struct PackInputStruct {
    pub(super) name: String,
    pub(super) fields: Vec<(u32, String)>,
}

/// A pack `@vertex` entry whose parameters carry the four packed words
/// as free `@location(0..3) name: u32` arguments instead of a struct.
pub(super) struct PackFreeEntry {
    pub(super) name: String,
    pub(super) params: Vec<(u32, String)>,
}

/// `PackedVoxelVertexWords` field each `@location` index feeds — the
/// semantic contract every packed-terrain input shares regardless of
/// the names a pack (or the built-in modules) chose.
pub(super) const PACK_WORD_BY_LOCATION: [&str; 4] = ["position", "state_id", "attributes", "tint"];

/// Offset of the `)` matching the `(` at `open`, tracking nested parens
/// (attributes like `@location(0)` inside a parameter list).
pub(super) fn paren_close(source: &str, open: usize) -> Option<usize> {
    let mut depth = 0i32;
    for (index, ch) in source[open..].char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + index);
                }
            }
            _ => {}
        }
    }
    None
}

/// Parse the body of `struct <name> { body }` at `open..close` in
/// `source`: qualifies when every member is a `@location(k) <ident>:
/// u32` field and the locations are exactly `{0, 1, 2, 3}` — the
/// four-word packed-terrain contract under any naming. Bodies carrying
/// other member kinds or extra locations cannot be fed by the compact
/// stream and are left for the device to reject.
pub(super) fn pack_input_struct(source: &str, name: &str) -> Option<PackInputStruct> {
    let open = source.find(&format!("struct {name} {{"))?;
    let close_rel = source[open..].find("};")?;
    let body = &source[open..open + close_rel];
    let brace = body.find('{')?;
    let body = &body[brace + 1..];
    let mut fields: Vec<(u32, String, usize, usize)> = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel) = body[cursor..].find("@location(") {
        let at = cursor + rel;
        let after = at + "@location(".len();
        let digits_end = body[after..]
            .find(|c: char| !c.is_ascii_digit())
            .map_or(after, |d| after + d);
        let loc: u32 = body[after..digits_end].parse().ok()?;
        let mut rest = digits_end;
        rest += body[rest..].find(')')? + 1;
        rest += body[rest..].find(|c: char| !c.is_whitespace())?;
        let name_end = body[rest..]
            .find(|c: char| !(c.is_alphanumeric() || c == '_'))
            .map_or(body.len(), |e| rest + e);
        let field = body[rest..name_end].to_string();
        rest = name_end + body[name_end..].find(':')? + 1;
        rest += body[rest..].find(|c: char| !c.is_whitespace())?;
        let type_end = body[rest..]
            .find(|c: char| !(c.is_alphanumeric() || c == '_'))
            .map_or(body.len(), |e| rest + e);
        if &body[rest..type_end] != "u32" {
            return None;
        }
        fields.push((loc, field, at, type_end));
        cursor = type_end;
    }
    // Nothing but the four matched fields, `//` comments, and
    // `,`/`;`/whitespace may remain — any other member breaks the match.
    let mut residue = String::with_capacity(body.len());
    let mut last = 0usize;
    for (_, _, at, end) in &fields {
        residue.push_str(&body[last..*at]);
        last = *end;
    }
    residue.push_str(&body[last..]);
    for line in residue.lines() {
        let line = line.split("//").next().unwrap_or("");
        if line
            .trim_matches(|c: char| c.is_whitespace() || c == ',' || c == ';')
            .is_empty()
        {
            continue;
        }
        return None;
    }
    let mut by_loc: Vec<u32> = fields.iter().map(|f| f.0).collect();
    by_loc.sort_unstable();
    if by_loc != [0, 1, 2, 3] {
        return None;
    }
    Some(PackInputStruct {
        name: name.to_string(),
        fields: fields
            .into_iter()
            .map(|(loc, field, _, _)| (loc, field))
            .collect(),
    })
}

/// Discover every `@vertex` entry in `source` and classify its terrain
/// input: a struct param whose record matches the four-word contract,
/// or free `@location(0..3) u32` params. Returns the qualifying struct
/// specs (deduped by name) and the free-param entries.
pub(super) fn pack_vertex_inputs(source: &str) -> (Vec<PackInputStruct>, Vec<PackFreeEntry>) {
    let mut structs: Vec<PackInputStruct> = Vec::new();
    let mut frees: Vec<PackFreeEntry> = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel) = source[cursor..].find("@vertex") {
        let mut at = cursor + rel + "@vertex".len();
        let Some(fn_rel) = source[at..].find("fn ") else {
            break;
        };
        at += fn_rel + 3;
        // A different attribute sitting between `@vertex` and `fn` means
        // this function is not the vertex entry — skip it.
        if source[cursor + rel + "@vertex".len()..at - 3].contains('@') {
            cursor = at;
            continue;
        }
        at += source[at..].find(|c: char| !c.is_whitespace()).unwrap_or(0);
        let name_end = source[at..]
            .find(|c: char| !(c.is_alphanumeric() || c == '_'))
            .map_or(at, |e| at + e);
        let fn_name = &source[at..name_end];
        let Some(paren_rel) = source[name_end..].find('(') else {
            cursor = name_end;
            continue;
        };
        let paren = name_end + paren_rel;
        let Some(close_abs) = paren_close(source, paren) else {
            cursor = paren;
            continue;
        };
        let params_src = &source[paren + 1..close_abs];
        let mut free: Vec<(u32, String)> = Vec::new();
        for param in params_src.split(',') {
            let param = param.trim();
            if let Some((decl, type_name)) = param.split_once(':') {
                let decl = decl.trim();
                let type_name = type_name.trim();
                if let Some(loc_open) = decl.find("@location(") {
                    let digits = &decl[loc_open + "@location(".len()..];
                    let loc: u32 = digits
                        .split(|c: char| !c.is_ascii_digit())
                        .next()
                        .and_then(|d| d.parse().ok())
                        .unwrap_or(u32::MAX);
                    let name = decl[loc_open..]
                        .split(')')
                        .nth(1)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if type_name == "u32" && loc < 4 && !name.is_empty() {
                        free.push((loc, name));
                    }
                } else if type_name.chars().all(|c| c.is_alphanumeric() || c == '_')
                    && !type_name.is_empty()
                    && structs
                        .iter()
                        .all(|s: &PackInputStruct| s.name != type_name)
                {
                    if let Some(spec) = pack_input_struct(source, type_name) {
                        structs.push(spec);
                    }
                }
            }
        }
        let mut locs: Vec<u32> = free.iter().map(|f| f.0).collect();
        locs.sort_unstable();
        if locs == [0, 1, 2, 3] {
            frees.push(PackFreeEntry {
                name: fn_name.to_string(),
                params: free,
            });
        }
        cursor = close_abs;
    }
    (structs, frees)
}

/// Rewrite a shaderpack-authored WGSL module for the 12-byte
/// `CompactVoxelVertex` stream — the pack-facing twin of
/// [`compact_terrain_wgsl`], generic over the pack's own struct/field
/// naming. Every vertex input matching the four-word packed contract is
/// rebuilt from `word0..2` through the canonical unpack, so pack shader
/// bodies keep reading the same four logical words they were authored
/// against. Modules without a matching vertex input pass through
/// unchanged and the device rejects them exactly as before — the
/// fallback path stays the safety net.
pub fn compact_pack_terrain_wgsl(source: &str) -> String {
    let (structs, frees) = pack_vertex_inputs(source);
    if structs.is_empty() && frees.is_empty() {
        return source.to_string();
    }
    let mut out = source.to_string();
    for spec in &structs {
        let open = format!("struct {} {{", spec.name);
        let Some(struct_at) = out.find(&open) else {
            continue;
        };
        let Some(close_rel) = out[struct_at..].find("};") else {
            continue;
        };
        // `<Struct>Packed` keeps the original field names in declaration
        // order; the constructor binds each field to the unpack word its
        // `@location` index carries.
        let mut packed_fields = String::new();
        let mut ctor_args = String::new();
        for (loc, field) in &spec.fields {
            packed_fields.push_str(&format!("    {field}: u32,\n"));
            ctor_args.push_str(&format!(
                "pv_words.{}, ",
                PACK_WORD_BY_LOCATION[*loc as usize]
            ));
        }
        let ctor_args = ctor_args.trim_end_matches(", ");
        out.replace_range(
            struct_at..struct_at + close_rel + 2,
            &format!(
                "struct {} {{\n    @location(0) word0: u32,\n    @location(1) word1: u32,\n    @location(2) word2: u32,\n}};\n\nstruct {}Packed {{\n{packed_fields}}};",
                spec.name, spec.name
            ),
        );
        // Inject the unpack + rebind at the top of every entry taking a
        // `<param>: <Struct>` argument, then rebind `param.field` within
        // that entry's body only — a fragment entry reusing the same
        // parameter name must not see `cv_packed`.
        let signature_suffix = format!(": {})", spec.name);
        let mut search = 0usize;
        while let Some(rel) = out[search..].find(&signature_suffix) {
            let sig_close = search + rel;
            search = sig_close + signature_suffix.len();
            // Walk back over balanced parens (attributes like
            // `@location(`/`@builtin(` may precede the typed param) to
            // the enclosing parameter list.
            let mut depth = 0i32;
            let mut param_open_rel = 0usize;
            let mut found_open = false;
            for (index, ch) in out[..sig_close].char_indices().rev() {
                match ch {
                    ')' => depth += 1,
                    '(' => {
                        if depth == 0 {
                            param_open_rel = index;
                            found_open = true;
                            break;
                        }
                        depth -= 1;
                    }
                    _ => {}
                }
            }
            if !found_open {
                continue;
            }
            let params_src = &out[param_open_rel + 1..sig_close];
            let decl = params_src.split(',').next_back().unwrap_or("").trim();
            let param = decl.rsplit(')').next().unwrap_or(decl).trim().to_string();
            if param.is_empty() || !param.chars().all(|c| c.is_alphanumeric() || c == '_') {
                continue;
            }
            let name_start = out[..param_open_rel]
                .rfind(|c: char| !(c.is_alphanumeric() || c == '_'))
                .map_or(0, |index| index + 1);
            if !out[..name_start].trim_end().ends_with("fn") {
                continue;
            }
            let Some(brace_rel) = out[sig_close..].find('{') else {
                break;
            };
            let insert_at = sig_close + brace_rel + 1;
            let injection = format!(
                "\n    let pv_words = unpack_compact_voxel_vertex(CompactVoxelVertexInput({p}.word0, {p}.word1, {p}.word2));\n    let cv_packed = {s}Packed({ctor_args});",
                p = param,
                s = spec.name,
            );
            out.insert_str(insert_at, &injection);
            // Rebind original field accesses inside this entry's body.
            let body_start = insert_at + injection.len();
            let mut depth = 1i32;
            let mut body_end = body_start;
            for (index, ch) in out[body_start..].char_indices() {
                match ch {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            body_end = body_start + index;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let mut body = out[body_start..body_end].to_string();
            for (_, field) in &spec.fields {
                let needle = format!("{param}.{field}");
                let mut rebuilt = String::with_capacity(body.len());
                let mut cursor = 0usize;
                while let Some(at) = body[cursor..].find(&needle) {
                    let abs = cursor + at;
                    let left_ok = abs == 0
                        || !body[..abs]
                            .chars()
                            .last()
                            .is_some_and(|c| c.is_alphanumeric() || c == '_');
                    rebuilt.push_str(&body[cursor..abs]);
                    if left_ok {
                        rebuilt.push_str(&format!("cv_packed.{field}"));
                    } else {
                        rebuilt.push_str(&needle);
                    }
                    cursor = abs + needle.len();
                }
                rebuilt.push_str(&body[cursor..]);
                body = rebuilt;
            }
            out.replace_range(body_start..body_end, &body);
            search = body_start + body.len();
        }
    }
    for entry in &frees {
        let needle = format!("fn {}(", entry.name);
        let Some(fn_at) = out.find(&needle) else {
            continue;
        };
        let paren = fn_at + needle.len() - 1;
        let Some(close_abs) = paren_close(out.as_str(), paren) else {
            continue;
        };
        let params_src = &out[paren + 1..close_abs];
        let matched: Vec<&str> = entry
            .params
            .iter()
            .map(|(loc, name)| {
                params_src
                    .split(',')
                    .map(str::trim)
                    .find(|p| {
                        p.starts_with(&format!("@location({loc})"))
                            && p.ends_with(&format!("{name}: u32"))
                    })
                    .unwrap_or("")
            })
            .collect();
        if matched.iter().any(|m| m.is_empty()) {
            continue;
        }
        let kept: Vec<&str> = params_src
            .split(',')
            .map(str::trim)
            .filter(|p| !p.is_empty() && !matched.contains(p))
            .collect();
        let mut new_params = String::from(
            "@location(0) word0: u32, @location(1) word1: u32, @location(2) word2: u32",
        );
        for p in kept {
            new_params.push_str(", ");
            new_params.push_str(p);
        }
        out.replace_range(paren + 1..close_abs, &new_params);
        let Some(brace_rel) = out[paren..].find('{') else {
            continue;
        };
        let insert_at = paren + brace_rel + 1;
        let mut injection = String::from(
            "\n    let pv_words = unpack_compact_voxel_vertex(CompactVoxelVertexInput(word0, word1, word2));",
        );
        for (loc, name) in &entry.params {
            injection.push_str(&format!(
                "\n    let {name} = pv_words.{};",
                PACK_WORD_BY_LOCATION[*loc as usize]
            ));
        }
        out.insert_str(insert_at, &injection);
    }
    out.push('\n');
    out.push_str(COMPACT_VERTEX_WGSL_UNPACK);
    out
}

/// The shadow-caster module (`MEGU_SHADOW_DEPTH_WGSL` +
/// `MEGU_SHADOW_CASTERS_WGSL`) for the compact stream: `vs_terrain`'s
/// free `@location` parameter becomes `word0..2`, the body rebinds
/// `packed_pos` from the unpack, and — for the region pipeline — the
/// section-in-region word folds into the integer decode exactly as
/// `region_caster_wgsl` did for the 16-byte stream. `vs_lit`/`vs_inst`
/// keep their typed layouts untouched.
pub fn compact_caster_wgsl(region: bool) -> String {
    let source = format!("{MEGU_SHADOW_DEPTH_WGSL}\n{MEGU_SHADOW_CASTERS_WGSL}");
    let unpack = if region {
        "unpack_compact_voxel_vertex_region"
    } else {
        "unpack_compact_voxel_vertex"
    };
    let mut out = source.replacen(
        "fn vs_terrain(@location(0) packed_pos: u32) -> @builtin(position) vec4<f32> {",
        &format!(
            "fn vs_terrain(@location(0) word0: u32, @location(1) word1: u32, @location(2) word2: u32) -> @builtin(position) vec4<f32> {{\n    let pv_words = {unpack}(CompactVoxelVertexInput(word0, word1, word2));\n    let packed_pos = pv_words.position;"
        ),
        1,
    );
    assert!(
        out.contains("fn vs_terrain(@location(0) word0: u32"),
        "compact caster anchor missing"
    );
    if region {
        out = out.replacen(
            "let local = vec3<f32>(f32(packed_pos & 31u),\n        f32(packed_pos >> 10u) / 1024.0, f32((packed_pos >> 5u) & 31u));",
            "let sec = pv_words.attributes >> 24u;\n    let local = vec3<f32>(f32(packed_pos & 31u) + f32((sec & 7u) * 16u),\n        f32((packed_pos >> 10u) + ((sec >> 3u) & 3u) * 16384u) / 1024.0, f32((packed_pos >> 5u) & 31u) + f32(sec >> 5u) * 16.0);",
            1,
        );
        assert!(
            out.contains("let sec = pv_words.attributes >> 24u;"),
            "region caster anchor missing"
        );
    }
    // Camera-relative caster lane: `ShadowSection` gains the exact integer
    // origin, `ShadowUniforms` gains the `shadow_rel` tail (written after
    // `ShadowUniforms` in every caster uniform buffer), and the shared
    // frame UBO's camera anchor/fraction arrives through `frame_rel`.
    out = out.replacen(
        "    celestial_params: vec4<f32>,\n};",
        "    celestial_params: vec4<f32>,\n    shadow_rel: array<mat4x4<f32>, 3>,\n};",
        1,
    );
    assert!(
        out.contains("shadow_rel: array<mat4x4<f32>, 3>"),
        "caster shadow uniform anchor missing"
    );
    out = out.replacen(
        "    biome_tint_strength: f32,\n};",
        "    biome_tint_strength: f32,\n    origin_i: vec3<i32>,\n    _pad_origin_i: i32,\n};",
        1,
    );
    assert!(
        out.contains("origin_i: vec3<i32>"),
        "caster section uniform anchor missing"
    );
    out = out.replacen(
        "let world = section.origin + local;\n    return shadow.light_view_proj[u32(shadow.shadow_params.w)] * vec4<f32>(world, 1.0);",
        "let world_rel = vec3<f32>(section.origin_i - frame_rel.camera_anchor) + local - frame_rel.camera_frac;\n    return shadow.shadow_rel[u32(shadow.shadow_params.w)] * vec4<f32>(world_rel, 1.0);",
        1,
    );
    assert!(
        out.contains("shadow.shadow_rel[u32(shadow.shadow_params.w)]"),
        "caster camera-relative anchor missing"
    );
    out.push_str(CASTER_FRAME_REL_WGSL);
    out.push_str(COMPACT_VERTEX_WGSL_UNPACK);
    if region {
        out.push_str(COMPACT_VERTEX_WGSL_UNPACK_REGION);
    }
    out
}

/// `MEGU_SHADOW_CUTOUT_DEPTH_WGSL` camera-relative pass, applied after
/// [`compact_terrain_wgsl`] (which already grew `ShadowSection.origin_i`).
/// The cutout vertex keeps an absolute `world` for the wind-sway block
/// phase, but the depth position comes from `world_rel` through the
/// `shadow_rel` cascade matrices — same contract as `vs_terrain`.
pub fn cutout_camrel_wgsl(source: &str) -> String {
    let mut out = source.to_string();
    out = out.replacen(
        "    celestial_params: vec4<f32>,\n};",
        "    celestial_params: vec4<f32>,\n    shadow_rel: array<mat4x4<f32>, 3>,\n};",
        1,
    );
    assert!(
        out.contains("shadow_rel: array<mat4x4<f32>, 3>"),
        "cutout shadow uniform anchor missing"
    );
    out = out.replacen(
        "    var world = section.origin + local;",
        "    var world_rel = vec3<f32>(section.origin_i - frame_rel.camera_anchor) + local - frame_rel.camera_frac;\n    var world = frame_rel.camera_pos + world_rel;",
        1,
    );
    // `compact_terrain_wgsl` already rebound `input.*` to `cv_packed.*`,
    // so the sway anchors name the packed record's field.
    out = out.replacen(
        "        world = world + megu_wind_sway(local, cutout_block_phase(world),\n                                       wind_time, 0.35, cv_packed.sway_kind);",
        "        let sway = megu_wind_sway(local, cutout_block_phase(world),\n                                       wind_time, 0.35, cv_packed.sway_kind);\n        world = world + sway;\n        world_rel = world_rel + sway;",
        1,
    );
    out = out.replacen(
        "    out.position = shadow.light_view_proj[\n        min(u32(shadow.shadow_params.w), 2u)] * vec4<f32>(world, 1.0);",
        "    out.position = shadow.shadow_rel[\n        min(u32(shadow.shadow_params.w), 2u)] * vec4<f32>(world_rel, 1.0);",
        1,
    );
    for anchor in [
        "world_rel = world_rel + sway;",
        "vec4<f32>(world_rel, 1.0)",
        "section.origin_i - frame_rel.camera_anchor",
    ] {
        assert!(
            out.contains(anchor),
            "cutout camera-relative anchor missing: {anchor}"
        );
    }
    out.push_str(CASTER_FRAME_REL_WGSL);
    out
}

/// `true` when `vertex` fits the compact section-local domain for the
/// region arena — identical to [`CompactVoxelVertex::is_representable`]
/// minus the quad-extent fields (the arena's canonical index stream
/// makes width/height/corner dead on the GPU, and their compact bits
/// carry the section-in-region word instead).
#[doc(hidden)]
pub fn compact_arena_representable(vertex: &PackedVertex) -> bool {
    let position = vertex.position;
    position & 0xc000_0000 == 0
        && position & 0x1f <= COMPACT_VERTEX_MAX_EDGE
        && (position >> 5) & 0x1f <= COMPACT_VERTEX_MAX_EDGE
        && (position >> 10) & 0x000f_ffff <= COMPACT_VERTEX_MAX_Y_FIXED
        && vertex.state_id <= COMPACT_VERTEX_MAX_STATE_ID
        && vertex.tint <= COMPACT_VERTEX_MAX_TINT
}

/// Serialize `vertex` into the region-arena's compact record: the
/// standard 12-byte layout except compact-attribute bits 20-27 carry
/// `section_word >> 4` (the section-in-region byte moved out of the
/// packed attributes' top byte). `COMPACT_VERTEX_WGSL_UNPACK_REGION`
/// lifts them back into `attributes` bits 24-31.
#[doc(hidden)]
pub fn compact_arena_words(vertex: &PackedVertex, section_word: u32) -> [u32; 3] {
    let x = vertex.position & 0x1f;
    let z = (vertex.position >> 5) & 0x1f;
    let y_fixed = (vertex.position >> 10) & 0x000f_ffff;
    let position_index = x + 17 * (z + 17 * y_fixed);
    let attr = (vertex.attributes & 0xf_ffff) | (section_word >> 4);
    [
        position_index | ((attr & 0x1ff) << 23),
        ((attr >> 9) & 0x1f_ffff) | ((vertex.state_id & 0x7ff) << 21),
        ((vertex.state_id >> 11) & 0xff) | (vertex.tint << 8),
    ]
}

/// Serialize a quad-aligned `PackedVertex` stream into the 12-byte
/// compact byte layout inside the retained `scratch` — zero allocation
/// once the buffer reaches steady-state capacity. A quad containing an
/// unrepresentable vertex writes four zeroed vertices (a degenerate,
/// invisible quad) instead of silently truncating bits the format
/// cannot express; the caller accumulates the count in
/// `compact_unrepresentable_quads` so the domain check stays observable.
#[doc(hidden)]
pub fn stage_compact_verts(scratch: &mut Vec<u8>, verts: &[PackedVertex]) -> u64 {
    stage_compact_verts_with_smooth_lighting(scratch, verts, true)
}

/// As [`stage_compact_verts`], with AO attributes flattened when smooth
/// lighting is disabled. AO occupies bits 3..4 of the packed attributes.
#[doc(hidden)]
pub fn stage_compact_verts_with_smooth_lighting(
    scratch: &mut Vec<u8>,
    verts: &[PackedVertex],
    smooth_lighting: bool,
) -> u64 {
    scratch.clear();
    scratch.reserve(verts.len() * REGION_VERTEX_BYTES);
    let mut bad_quads = 0u64;
    for quad in verts.chunks(4) {
        if quad.iter().all(CompactVoxelVertex::is_representable) {
            for vertex in quad {
                let mut adjusted = *vertex;
                if !smooth_lighting {
                    adjusted.attributes = (adjusted.attributes & !(0x3 << 3)) | (0x3 << 3);
                }
                let compact = CompactVoxelVertex::from_packed(&adjusted);
                scratch.extend_from_slice(&compact.word0.to_ne_bytes());
                scratch.extend_from_slice(&compact.word1.to_ne_bytes());
                scratch.extend_from_slice(&compact.word2.to_ne_bytes());
            }
        } else {
            bad_quads += 1;
            scratch.extend_from_slice(&[0u8; REGION_VERTEX_BYTES * 4]);
        }
    }
    bad_quads
}

/// Byte stride of one arena vertex record (12-byte `CompactVoxelVertex`).
pub(super) const REGION_VERTEX_BYTES: usize = std::mem::size_of::<CompactVoxelVertex>();
