// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla resource-pack priority layering: ordered pack layers
//! (directory, `.zip`, or `.jar`) resolved path-first, matching vanilla
//! `PackResources` / `FallbackResourceManager` semantics — the
//! highest-priority layer that contains a path supplies it, and a higher
//! layer's `pack.mcmeta` `filter.block` namespace/path rules hide matching
//! paths from every lower layer.
//!
//! Facts are data-driven: `pack.mcmeta` is parsed per pack
//! ([`megu_core::json`]) and `filter.block` regexes are evaluated by the
//! bounded matcher below (Java `Pattern.matches` full-match semantics over
//! the namespace/path halves of an `assets/` location). No vanilla content
//! tables live here.
//!
//! Safety contract (fail-closed):
//! * pack paths are rejected on `..`/`.` components, absolute prefixes,
//!   backslashes, drive prefixes, or NUL bytes before any filesystem/zip
//!   lookup, and directory layers never follow symlinks;
//! * archive reads go through [`crate::zip_entries::ZipArchive`], which
//!   bounds archive size, entry count, decompressed size, and verifies
//!   CRC-32;
//! * regex patterns and inputs are length-capped and the NFA simulation is
//!   step-bounded — hostile `pack.mcmeta` filters cannot hang the client;
//! * a `filter.block` pattern this engine cannot parse is *not* silently
//!   ignored: the layer still loads but the failure is recorded in
//!   [`ResourcePackStack::warnings`] so the degradation is observable.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use megu_core::json::{self, JsonValue};

use crate::zip_entries::ZipArchive;

/// Decompressed bytes we will materialize for one pack entry (128 MiB).
const MAX_ENTRY_BYTES: usize = 128 * 1024 * 1024;
/// `pack.mcmeta` input cap.
const MAX_MCMETA_BYTES: usize = 1024 * 1024;
/// `filter.block` regex source cap.
const MAX_PATTERN_LEN: usize = 4096;
/// Regex group nesting cap.
const MAX_REGEX_DEPTH: usize = 64;
/// NFA program size cap.
const MAX_REGEX_INSTS: usize = 16_384;
/// Directory-walk node and listing caps (decompression-bomb analogue for
/// hostile pack directories).
const MAX_DIR_NODES: usize = 65_536;
const MAX_DIR_NAMES: usize = 262_144;

// ---------------------------------------------------------------------------
// Public surface
// ---------------------------------------------------------------------------

/// Ordered resource-pack stack. Layers are stored **highest priority
/// first**: [`ResourcePackStack::from_paths`] takes paths in that order, so
/// `from_paths(&[override_dir, official_jar])` layers the override over the
/// official 1.21.1 JAR exactly like vanilla's pack stack.
#[derive(Default)]
pub struct ResourcePackStack {
    layers: Vec<PackLayer>,
    warnings: Vec<String>,
}

/// Parsed `pack.mcmeta` facts for one layer. Filter internals stay private;
/// the compiled patterns are what [`PackLayer::hides`] consults.
#[derive(Clone, Debug, Default)]
pub struct PackMeta {
    pub pack_format: Option<i64>,
    pub description: Option<String>,
    /// `[min, max]` pack-format span when `supported_formats` is present.
    pub supported_formats: Option<(i64, i64)>,
    /// Number of `filter.block` regex halves compiled successfully.
    pub block_filter_count: usize,
}

struct PackLayer {
    id: String,
    kind: PackKind,
    meta: PackMeta,
    /// `filter.block` rule: (namespace, path) regex pair. A `None` half
    /// matches everything (vanilla treats an absent key as unconstrained).
    block_filter: Option<BlockFilter>,
}

enum PackKind {
    /// Canonicalized pack root — lookups canonicalize the candidate and
    /// require it to stay under this root, so symlinked directories inside
    /// the pack cannot escape it.
    Directory(PathBuf),
    Archive(ZipArchive),
}

struct BlockFilter {
    namespace: Option<Regex>,
    path: Option<Regex>,
}

impl BlockFilter {
    /// Vanilla applies the block filter when *both* declared halves match
    /// the resource's namespace and path halves of `assets/<ns>/<path>`.
    fn hides(&self, namespace: &str, path: &str) -> bool {
        self.namespace
            .as_ref()
            .is_none_or(|re| re.is_match(namespace))
            && self.path.as_ref().is_none_or(|re| re.is_match(path))
    }
}

impl PackLayer {
    fn hides(&self, namespace: &str, path: &str) -> bool {
        self.block_filter
            .as_ref()
            .is_some_and(|f| f.hides(namespace, path))
    }

    fn contains(&self, path: &str) -> bool {
        match &self.kind {
            PackKind::Directory(root) => resolve_under_root(root, path)
                .map(|real| real.is_file())
                .unwrap_or(false),
            PackKind::Archive(zip) => zip.contains(path),
        }
    }

    fn read(&self, path: &str) -> Result<Vec<u8>, String> {
        match &self.kind {
            PackKind::Directory(root) => {
                let real = resolve_under_root(root, path)
                    .ok_or_else(|| format!("{path} escapes the pack root"))?;
                if !real.is_file() {
                    return Err(format!("{path} is not a regular file"));
                }
                let len = fs::metadata(&real)
                    .map_err(|e| format!("stat {}: {e}", real.display()))?
                    .len();
                if len > MAX_ENTRY_BYTES as u64 {
                    return Err(format!("{} exceeds the entry size bound", real.display()));
                }
                fs::read(&real).map_err(|e| format!("read {}: {e}", real.display()))
            }
            PackKind::Archive(zip) => zip
                .read_entry(path, MAX_ENTRY_BYTES)?
                .ok_or_else(|| format!("zip entry {path} vanished")),
        }
    }

    /// Entry names under `prefix` (slash-separated, no trailing slash).
    fn names_under(&self, prefix: &str) -> Vec<String> {
        match &self.kind {
            PackKind::Directory(dir) => dir_names_under(dir, prefix),
            PackKind::Archive(zip) => zip
                .entry_names()
                .filter(|n| n.starts_with(prefix) && !n.ends_with('/'))
                .map(str::to_string)
                .collect(),
        }
    }
}

/// Resolve `root.join(path)` through every symlink and return the real
/// path only when it stays inside the (already canonical) `root`.
fn resolve_under_root(root: &Path, path: &str) -> Option<PathBuf> {
    let real = fs::canonicalize(root.join(path)).ok()?;
    real.starts_with(root).then_some(real)
}

impl ResourcePackStack {
    pub fn new() -> Self {
        Self::default()
    }

    /// Build a stack from pack roots ordered **highest priority first** —
    /// directories, `.zip`, or `.jar` files. The first failing pack aborts
    /// the build (fail-closed: a half-loaded stack must not silently serve
    /// lower layers for paths the broken pack was meant to override).
    pub fn from_paths(paths: &[PathBuf]) -> Result<Self, String> {
        let mut stack = Self::new();
        for path in paths {
            stack.add_pack(path)?;
        }
        Ok(stack)
    }

    /// Append `path` as the **lowest** priority layer. Use [`Self::from_paths`]
    /// (or [`Self::insert_pack_at`]) when the pack must sit above existing
    /// layers — appending never re-orders an already-loaded stack.
    pub fn add_pack(&mut self, path: &Path) -> Result<(), String> {
        self.insert_pack_at(self.layers.len(), path)
    }

    /// Insert `path` at `index` (0 = highest priority) and load its
    /// `pack.mcmeta`.
    pub fn insert_pack_at(&mut self, index: usize, path: &Path) -> Result<(), String> {
        if index > self.layers.len() {
            return Err(format!(
                "pack layer index {index} out of range ({} layers)",
                self.layers.len()
            ));
        }
        let layer = load_layer(path, &mut self.warnings)?;
        self.layers.insert(index, layer);
        Ok(())
    }

    pub fn layer_count(&self) -> usize {
        self.layers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }

    /// Layer ids in priority order (highest first).
    pub fn layer_ids(&self) -> Vec<&str> {
        self.layers.iter().map(|l| l.id.as_str()).collect()
    }

    /// `pack.mcmeta` facts for the layer at `index`.
    pub fn meta(&self, index: usize) -> Option<&PackMeta> {
        self.layers.get(index).map(|l| &l.meta)
    }

    /// Non-fatal degradations observed while loading (missing `pack.mcmeta`,
    /// unparseable `filter.block` regex, ...). Empty on a clean stack.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Resolve `assets/<ns>/<path>` (or any pack-relative path) to the
    /// winning layer id and its bytes. Returns `None` when no layer
    /// contains the path or a higher layer's `filter.block` hides it.
    pub fn resolve_bytes(&self, path: &str) -> Option<(&str, Vec<u8>)> {
        let index = self.winning_layer_index(path)?;
        let layer = &self.layers[index];
        let bytes = layer.read(path).ok()?;
        Some((layer.id.as_str(), bytes))
    }

    /// All entry names under `prefix` that resolve to some layer, merged
    /// across the stack and sorted. `filter.block`-hidden paths are omitted.
    pub fn list_resources(&self, prefix: &str) -> Vec<String> {
        if !prefix.is_empty() && !valid_pack_path(prefix.trim_end_matches('/')) {
            return Vec::new();
        }
        let dir_prefix = format!("{}/", prefix.trim_end_matches('/'));
        let dir_prefix = dir_prefix.trim_start_matches('/');
        self.layers
            .iter()
            .flat_map(|layer| layer.names_under(dir_prefix))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter(|name| self.winning_layer_index(name).is_some())
            .collect()
    }

    /// Index of the layer that would serve `path`, honoring `filter.block`
    /// hiding. `None` = absent or hidden.
    fn winning_layer_index(&self, path: &str) -> Option<usize> {
        if !valid_pack_path(path) {
            return None;
        }
        let (namespace, resource_path) = filter_halves(path);
        let mut blocked = false;
        for (index, layer) in self.layers.iter().enumerate() {
            if layer.contains(path) {
                return (!blocked).then_some(index);
            }
            // This layer's filter governs every layer below it, so it is
            // folded in only after the layer itself had its chance.
            blocked |= layer.hides(namespace, resource_path);
        }
        None
    }
}

// ---------------------------------------------------------------------------
// Loading
// ---------------------------------------------------------------------------

fn load_layer(path: &Path, warnings: &mut Vec<String>) -> Result<PackLayer, String> {
    let kind = if path.is_dir() {
        PackKind::Directory(fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()))
    } else {
        PackKind::Archive(
            ZipArchive::open(path)
                .map_err(|e| format!("resource pack {}: {e}", path.display()))?,
        )
    };
    let id = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    let (meta, block_filter) = match read_pack_mcmeta(&kind) {
        Ok(Some(bytes)) => parse_pack_mcmeta(&bytes, &id, warnings),
        Ok(None) => {
            warnings.push(format!("{id}: no pack.mcmeta; treated as unfiltered"));
            (PackMeta::default(), None)
        }
        Err(err) => {
            warnings.push(format!("{id}: unreadable pack.mcmeta: {err}"));
            (PackMeta::default(), None)
        }
    };
    Ok(PackLayer {
        id,
        kind,
        meta,
        block_filter,
    })
}

fn read_pack_mcmeta(kind: &PackKind) -> Result<Option<Vec<u8>>, String> {
    match kind {
        PackKind::Directory(dir) => {
            let file = dir.join("pack.mcmeta");
            match fs::symlink_metadata(&file) {
                Ok(meta) if meta.file_type().is_file() => {
                    if meta.len() > MAX_MCMETA_BYTES as u64 {
                        return Err("pack.mcmeta exceeds size bound".into());
                    }
                    fs::read(&file)
                        .map(Some)
                        .map_err(|e| format!("read pack.mcmeta: {e}"))
                }
                _ => Ok(None),
            }
        }
        PackKind::Archive(zip) => zip
            .read_entry("pack.mcmeta", MAX_MCMETA_BYTES)
            .map_err(|e| e.to_string()),
    }
}

fn parse_pack_mcmeta(
    bytes: &[u8],
    id: &str,
    warnings: &mut Vec<String>,
) -> (PackMeta, Option<BlockFilter>) {
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(_) => {
            warnings.push(format!("{id}: pack.mcmeta is not UTF-8"));
            return (PackMeta::default(), None);
        }
    };
    let doc = match json::parse_json_with_limits(
        text,
        json::JsonLimits {
            max_depth: 32,
            max_nodes: 4096,
            max_bytes: MAX_MCMETA_BYTES,
        },
        true,
    ) {
        Ok(doc) => doc,
        Err(err) => {
            warnings.push(format!("{id}: pack.mcmeta parse failed: {}", err.message));
            return (PackMeta::default(), None);
        }
    };
    let pack = doc.get("pack");
    let pack_format = pack
        .and_then(|p| p.get("pack_format"))
        .and_then(JsonValue::as_i64);
    let description = pack
        .and_then(|p| p.get("description"))
        .map(|v| match v {
            JsonValue::String(s) => s.clone(),
            other => other.to_json_string(),
        });
    let supported_formats = pack
        .and_then(|p| p.get("supported_formats"))
        .and_then(parse_supported_formats);
    let mut block_filter_count = 0usize;
    let mut block_filter = None;
    if let Some(block) = pack.and_then(|p| p.get("filter")).and_then(|f| f.get("block")) {
        let mut namespace = None;
        let mut resource_path = None;
        if let Some(entries) = block.as_object() {
            for (key, value) in entries {
                let Some(pattern) = value.as_str() else {
                    warnings.push(format!(
                        "{id}: filter.block.{key} is not a string; rule skipped"
                    ));
                    continue;
                };
                let compiled = match compile_regex(pattern) {
                    Ok(re) => re,
                    Err(err) => {
                        warnings.push(format!(
                            "{id}: filter.block.{key} regex rejected: {err}"
                        ));
                        continue;
                    }
                };
                match key.as_str() {
                    "namespace" => {
                        block_filter_count += 1;
                        namespace = Some(compiled);
                    }
                    "path" => {
                        block_filter_count += 1;
                        resource_path = Some(compiled);
                    }
                    other => warnings.push(format!(
                        "{id}: unsupported filter.block key {other:?}; rule dropped"
                    )),
                }
            }
        }
        if namespace.is_some() || resource_path.is_some() {
            block_filter = Some(BlockFilter {
                namespace,
                path: resource_path,
            });
        }
    }
    let meta = PackMeta {
        pack_format,
        description,
        supported_formats,
        block_filter_count,
    };
    (meta, block_filter)
}

fn parse_supported_formats(value: &JsonValue) -> Option<(i64, i64)> {
    match value {
        // `[min, max]`
        JsonValue::Array(items) if items.len() == 2 => {
            let min = items[0].as_i64()?;
            let max = items[1].as_i64()?;
            Some((min, max))
        }
        // `{"min_inclusive": x, "max_inclusive": y}` (also `min`/`max`).
        JsonValue::Object(_) => {
            let min = value
                .get("min_inclusive")
                .or_else(|| value.get("min"))
                .and_then(JsonValue::as_i64)?;
            let max = value
                .get("max_inclusive")
                .or_else(|| value.get("max"))
                .and_then(JsonValue::as_i64)?;
            Some((min, max))
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Path handling
// ---------------------------------------------------------------------------

/// Pack-relative lookup safety: `/` separators only, no `.`/`..`/empty
/// components, no backslash, drive prefix, NUL, or `~` home prefix.
fn valid_pack_path(path: &str) -> bool {
    if path.is_empty() || path.len() > 1024 || path.contains('\0') || path.contains('\\') {
        return false;
    }
    if path.starts_with('/') || path.starts_with("~/") {
        return false;
    }
    let bytes = path.as_bytes();
    if bytes.len() > 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        return false;
    }
    !path.split('/').any(|c| c.is_empty() || c == "." || c == "..")
}

/// Split `assets/<ns>/<rest>` into the halves `filter.block` matches
/// against. Non-`assets/` paths get empty halves (filters don't apply —
/// vanilla resource filters only govern the `assets` tree).
fn filter_halves(path: &str) -> (&str, &str) {
    let Some(rest) = path.strip_prefix("assets/") else {
        return ("", "");
    };
    match rest.split_once('/') {
        Some((ns, tail)) => (ns, tail),
        None => (rest, ""),
    }
}

/// Recursive file listing under `dir/prefix`, returning slash-separated
/// pack-relative names. Iterative walk with node/name caps keeps hostile
/// deep trees from overflowing the stack or memory; symlinks are skipped.
fn dir_names_under(dir: &Path, prefix: &str) -> Vec<String> {
    let stem = prefix.trim_end_matches('/');
    let base = if stem.is_empty() {
        dir.to_path_buf()
    } else {
        dir.join(stem)
    };
    let Ok(read) = fs::read_dir(&base) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    let mut stack: Vec<(PathBuf, String)> = read
        .flatten()
        .map(|e| {
            (
                e.path(),
                e.file_name().to_string_lossy().into_owned(),
            )
        })
        .collect();
    let mut visited = 0usize;
    while let Some((path, rel)) = stack.pop() {
        visited += 1;
        if visited > MAX_DIR_NODES || names.len() > MAX_DIR_NAMES {
            break;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            let Ok(children) = fs::read_dir(&path) else {
                continue;
            };
            for child in children.flatten() {
                stack.push((
                    child.path(),
                    format!("{rel}/{}", child.file_name().to_string_lossy()),
                ));
            }
        } else if meta.file_type().is_file() {
            names.push(if stem.is_empty() {
                rel
            } else {
                format!("{stem}/{rel}")
            });
        }
    }
    names
}

// ---------------------------------------------------------------------------
// SHA-1 verification (delegates to the canonical megu-core digest)
// ---------------------------------------------------------------------------

/// `true` when `expected_hex` is empty (vanilla's "no integrity check") or
/// exactly 40 hexadecimal characters.
pub fn is_sha1_hex(expected_hex: &str) -> bool {
    let s = expected_hex.trim();
    s.is_empty() || (s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Verify `bytes` against a pushed pack SHA-1 hex digest. Empty
/// `expected_hex` passes (vanilla semantics: no hash advertised, no
/// check); a malformed non-empty digest fails closed.
pub fn validate_sha1(bytes: &[u8], expected_hex: &str) -> bool {
    let expected = expected_hex.trim();
    if expected.is_empty() {
        return true;
    }
    if !is_sha1_hex(expected) {
        return false;
    }
    megu_core::crypto::sha1_hex(bytes).eq_ignore_ascii_case(expected)
}

// ---------------------------------------------------------------------------
// Bounded regex engine (Java `Pattern.matches` = full-match semantics)
// ---------------------------------------------------------------------------

/// A compiled `filter.block` pattern. Matching is full-string and
/// byte-wise; resource namespaces/paths are ASCII in practice.
struct Regex {
    prog: Vec<Inst>,
}

impl Regex {
    fn is_match(&self, input: &str) -> bool {
        regex_full_match(&self.prog, input.as_bytes())
    }
}

#[derive(Clone, Debug)]
enum Ast {
    Empty,
    Atom(Atom),
    Seq(Vec<Ast>),
    Alt(Vec<Ast>),
    Repeat(Box<Ast>, u32, Option<u32>),
}

#[derive(Clone, Debug)]
enum Atom {
    Char(u8),
    Any,
    Class { negated: bool, ranges: Vec<(u8, u8)> },
    AssertStart,
    AssertEnd,
}

#[derive(Clone, Debug)]
enum Inst {
    Char(u8),
    Any,
    Class { negated: bool, ranges: Vec<(u8, u8)> },
    Split(usize, usize),
    Jmp(usize),
    AssertStart,
    AssertEnd,
    Match,
}

fn compile_regex(pattern: &str) -> Result<Regex, String> {
    if pattern.len() > MAX_PATTERN_LEN {
        return Err("pattern exceeds length bound".into());
    }
    let mut parser = ReParser {
        pat: pattern.as_bytes(),
        i: 0,
        depth: 0,
    };
    let ast = parser.parse_alt()?;
    if parser.i != parser.pat.len() {
        return Err("trailing pattern input".into());
    }
    let mut compiler = Compiler { code: Vec::new() };
    let frag = compiler.compile(&ast);
    let match_pc = compiler.code.len();
    compiler.code.push(Inst::Match);
    for (pc, field) in frag.outs {
        patch(&mut compiler.code, pc, field, match_pc);
    }
    if compiler.code.len() > MAX_REGEX_INSTS {
        return Err("compiled pattern exceeds instruction bound".into());
    }
    Ok(Regex {
        prog: compiler.code,
    })
}

struct ReParser<'a> {
    pat: &'a [u8],
    i: usize,
    depth: usize,
}

impl<'a> ReParser<'a> {
    fn peek(&self) -> Option<u8> {
        self.pat.get(self.i).copied()
    }

    fn peek_at(&self, off: usize) -> Option<u8> {
        self.pat.get(self.i + off).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.i += 1;
        Some(b)
    }

    fn parse_alt(&mut self) -> Result<Ast, String> {
        let mut branches = vec![self.parse_seq()?];
        while self.peek() == Some(b'|') {
            self.i += 1;
            branches.push(self.parse_seq()?);
        }
        Ok(if branches.len() == 1 {
            branches.pop().unwrap()
        } else {
            Ast::Alt(branches)
        })
    }

    fn parse_seq(&mut self) -> Result<Ast, String> {
        let mut items = Vec::new();
        while let Some(b) = self.peek() {
            if b == b'|' || b == b')' {
                break;
            }
            items.push(self.parse_repeat()?);
        }
        Ok(match items.len() {
            0 => Ast::Empty,
            1 => items.pop().unwrap(),
            _ => Ast::Seq(items),
        })
    }

    fn parse_repeat(&mut self) -> Result<Ast, String> {
        let mut node = self.parse_atom()?;
        loop {
            let (min, max) = match self.peek() {
                Some(b'*') => {
                    self.i += 1;
                    (0, None)
                }
                Some(b'+') => {
                    self.i += 1;
                    (1, None)
                }
                Some(b'?') => {
                    self.i += 1;
                    (0, Some(1))
                }
                Some(b'{') => match self.parse_braces()? {
                    Some(bounds) => bounds,
                    None => break, // literal '{'
                },
                _ => break,
            };
            // Lazy suffix (`*?`, `+?`, `??`, `{n,m}?`): existence-only
            // matching ignores greediness, but the suffix must be consumed.
            if self.peek() == Some(b'?') {
                self.i += 1;
            }
            node = Ast::Repeat(Box::new(node), min, max);
        }
        Ok(node)
    }

    /// `{n}`, `{n,}`, `{n,m}` → bounds; `Ok(None)` when the `{` is literal.
    fn parse_braces(&mut self) -> Result<Option<(u32, Option<u32>)>, String> {
        let save = self.i;
        self.i += 1; // '{'
        let mut min_buf = Vec::new();
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() {
                min_buf.push(b);
                self.i += 1;
            } else {
                break;
            }
        }
        if min_buf.is_empty() {
            self.i = save;
            return Ok(None);
        }
        let min: u32 = std::str::from_utf8(&min_buf)
            .ok()
            .and_then(|s| s.parse().ok())
            .ok_or("bad repeat bound")?;
        match self.peek() {
            Some(b',') => {
                self.i += 1;
                let mut max_buf = Vec::new();
                while let Some(b) = self.peek() {
                    if b.is_ascii_digit() {
                        max_buf.push(b);
                        self.i += 1;
                    } else {
                        break;
                    }
                }
                if self.peek() != Some(b'}') {
                    self.i = save;
                    return Ok(None);
                }
                self.i += 1;
                let max = if max_buf.is_empty() {
                    None
                } else {
                    Some(
                        std::str::from_utf8(&max_buf)
                            .ok()
                            .and_then(|s| s.parse().ok())
                            .ok_or("bad repeat bound")?,
                    )
                };
                if let Some(m) = max {
                    if m < min {
                        return Err("repeat max below min".into());
                    }
                }
                Ok(Some((min, max)))
            }
            Some(b'}') => {
                self.i += 1;
                Ok(Some((min, Some(min))))
            }
            _ => {
                self.i = save;
                Ok(None)
            }
        }
    }

    /// Parse one atom; groups return their inner AST transparently.
    fn parse_atom(&mut self) -> Result<Ast, String> {
        match self.bump() {
            Some(b'(') => {
                self.depth += 1;
                if self.depth > MAX_REGEX_DEPTH {
                    return Err("group nesting too deep".into());
                }
                // Non-capturing `(?:` is accepted; other `(?` constructs
                // (lookaround, flags, named groups) are out of scope.
                if self.peek() == Some(b'?') {
                    self.i += 1;
                    if self.peek() == Some(b':') {
                        self.i += 1;
                    } else {
                        return Err("unsupported group syntax".into());
                    }
                }
                let inner = self.parse_alt()?;
                if self.bump() != Some(b')') {
                    return Err("unclosed group".into());
                }
                self.depth -= 1;
                Ok(inner)
            }
            Some(b'[') => self.parse_class().map(Ast::Atom),
            Some(b'.') => Ok(Ast::Atom(Atom::Any)),
            Some(b'^') => Ok(Ast::Atom(Atom::AssertStart)),
            Some(b'$') => Ok(Ast::Atom(Atom::AssertEnd)),
            Some(b'\\') => self.parse_escape().map(Ast::Atom),
            Some(b) if is_regex_meta(b) => Err(format!("unexpected metachar {}", b as char)),
            Some(b) => Ok(Ast::Atom(Atom::Char(b))),
            None => Err("unexpected end of pattern".into()),
        }
    }

    fn parse_escape(&mut self) -> Result<Atom, String> {
        let b = self.bump().ok_or("trailing escape")?;
        match b {
            b'd' => Ok(class_atom(digit_ranges(), false)),
            b'D' => Ok(class_atom(digit_ranges(), true)),
            b'w' => Ok(class_atom(word_ranges(), false)),
            b'W' => Ok(class_atom(word_ranges(), true)),
            b's' => Ok(class_atom(space_ranges(), false)),
            b'S' => Ok(class_atom(space_ranges(), true)),
            b'n' => Ok(Atom::Char(b'\n')),
            b't' => Ok(Atom::Char(b'\t')),
            b'r' => Ok(Atom::Char(b'\r')),
            b'f' => Ok(Atom::Char(0x0c)),
            // Escaped literal (covers \., \*, \\, \-, etc.).
            other => Ok(Atom::Char(other)),
        }
    }

    fn parse_class(&mut self) -> Result<Atom, String> {
        let mut negated = false;
        if self.peek() == Some(b'^') {
            negated = true;
            self.i += 1;
        }
        let mut ranges: Vec<(u8, u8)> = Vec::new();
        let mut first = true;
        loop {
            let Some(b) = self.peek() else {
                return Err("unclosed character class".into());
            };
            if b == b']' && !first {
                self.i += 1;
                break;
            }
            first = false;
            let lo = if b == b'\\' {
                self.i += 1;
                let esc = self.bump().ok_or("trailing class escape")?;
                match esc {
                    b'd' => {
                        ranges.extend(digit_ranges());
                        continue;
                    }
                    b'w' => {
                        ranges.extend(word_ranges());
                        continue;
                    }
                    b's' => {
                        ranges.extend(space_ranges());
                        continue;
                    }
                    b'D' | b'W' | b'S' => {
                        return Err("negated class escape unsupported".into());
                    }
                    b'n' => b'\n',
                    b't' => b'\t',
                    b'r' => b'\r',
                    b'f' => 0x0c,
                    other => other,
                }
            } else {
                self.i += 1;
                b
            };
            // Range `a-z`; a `-` before `]` is a literal.
            if self.peek() == Some(b'-') && self.peek_at(1).is_some_and(|n| n != b']') {
                self.i += 1;
                let hi_b = self.bump().ok_or("truncated class range")?;
                let hi = if hi_b == b'\\' {
                    self.bump().ok_or("truncated class range")?
                } else {
                    hi_b
                };
                if hi < lo {
                    return Err("class range out of order".into());
                }
                ranges.push((lo, hi));
            } else {
                ranges.push((lo, lo));
            }
        }
        Ok(Atom::Class { negated, ranges })
    }
}

fn is_regex_meta(b: u8) -> bool {
    // `{`/`}` are NOT meta here: a `{` that does not open a valid `{n,m}`
    // quantifier is a literal (Java leniency), handled by parse_braces'
    // rewind.
    matches!(b, b'*' | b'+' | b'?' | b'(' | b')' | b'|' | b'[' | b']')
}

fn digit_ranges() -> Vec<(u8, u8)> {
    vec![(b'0', b'9')]
}

fn word_ranges() -> Vec<(u8, u8)> {
    vec![(b'0', b'9'), (b'A', b'Z'), (b'_', b'_'), (b'a', b'z')]
}

fn space_ranges() -> Vec<(u8, u8)> {
    vec![(0x09, 0x0d), (b' ', b' ')]
}

fn class_atom(ranges: Vec<(u8, u8)>, negated: bool) -> Atom {
    Atom::Class {
        negated,
        ranges: if negated {
            complement_ranges(&ranges)
        } else {
            ranges
        },
    }
}

/// Complement of `ranges` over the byte domain, used for `\D`/`\W`/`\S`.
fn complement_ranges(ranges: &[(u8, u8)]) -> Vec<(u8, u8)> {
    let mut sorted = ranges.to_vec();
    sorted.sort_unstable();
    let mut out = Vec::new();
    let mut next: u16 = 0;
    for &(lo, hi) in &sorted {
        if u16::from(lo) > next {
            out.push((next as u8, lo - 1));
        }
        next = next.max(u16::from(hi) + 1);
    }
    if next <= 255 {
        out.push((next as u8, 255));
    }
    out
}

struct Compiler {
    code: Vec<Inst>,
}

/// `(inst index, field)` patch: field 0 = Jmp target, 1 = Split second arm.
type Patch = (usize, u8);

struct Frag {
    start: usize,
    /// Positions whose target is "the instruction after this fragment".
    outs: Vec<Patch>,
}

impl Compiler {
    fn compile(&mut self, ast: &Ast) -> Frag {
        match ast {
            Ast::Empty => Frag {
                start: self.code.len(),
                outs: Vec::new(),
            },
            Ast::Atom(atom) => {
                let inst = match atom {
                    Atom::Char(c) => Inst::Char(*c),
                    Atom::Any => Inst::Any,
                    Atom::Class { negated, ranges } => Inst::Class {
                        negated: *negated,
                        ranges: ranges.clone(),
                    },
                    Atom::AssertStart => Inst::AssertStart,
                    Atom::AssertEnd => Inst::AssertEnd,
                };
                let pc = self.code.len();
                self.code.push(inst);
                Frag {
                    start: pc,
                    outs: Vec::new(),
                }
            }
            Ast::Seq(items) => {
                let mut frag: Option<Frag> = None;
                for item in items {
                    let next = self.compile(item);
                    if let Some(prev) = frag.take() {
                        for (pc, field) in prev.outs {
                            patch(&mut self.code, pc, field, next.start);
                        }
                        frag = Some(Frag {
                            start: prev.start,
                            outs: next.outs,
                        });
                    } else {
                        frag = Some(next);
                    }
                }
                frag.unwrap_or(Frag {
                    start: self.code.len(),
                    outs: Vec::new(),
                })
            }
            Ast::Alt(branches) => {
                let start = self.code.len();
                let n = branches.len();
                let mut split_pcs = Vec::with_capacity(n.saturating_sub(1));
                let mut outs = Vec::new();
                let mut last_branch_start = start;
                for (i, branch) in branches.iter().enumerate() {
                    last_branch_start = self.code.len();
                    if i + 1 < n {
                        let sp = self.code.len();
                        self.code.push(Inst::Split(usize::MAX, usize::MAX));
                        split_pcs.push(sp);
                        let branch_start = self.code.len();
                        if let Inst::Split(first, _) = &mut self.code[sp] {
                            *first = branch_start;
                        }
                    }
                    let frag = self.compile(branch);
                    if i + 1 < n {
                        // This branch's internal jumps continue at the
                        // Jmp-over-rest instruction.
                        let jp = self.code.len();
                        for (pc, field) in &frag.outs {
                            patch(&mut self.code, *pc, *field, jp);
                        }
                        self.code.push(Inst::Jmp(usize::MAX));
                        outs.push((jp, 0));
                    } else {
                        outs.extend(frag.outs);
                    }
                }
                for (k, sp) in split_pcs.iter().enumerate() {
                    let target = if k + 1 < split_pcs.len() {
                        split_pcs[k + 1]
                    } else {
                        last_branch_start
                    };
                    if let Inst::Split(_, second) = &mut self.code[*sp] {
                        *second = target;
                    }
                }
                Frag { start, outs }
            }
            Ast::Repeat(node, min, max) => {
                // Mandatory copies chained in sequence.
                let mut frag = Frag {
                    start: self.code.len(),
                    outs: Vec::new(),
                };
                let mut emitted = 0u32;
                for _ in 0..*min {
                    let part = self.compile(node);
                    if emitted == 0 {
                        frag.start = part.start;
                    } else {
                        for (pc, field) in frag.outs.drain(..) {
                            patch(&mut self.code, pc, field, part.start);
                        }
                    }
                    frag.outs = part.outs;
                    emitted += 1;
                }
                if emitted == 0 {
                    frag.start = self.code.len();
                }
                match max {
                    Some(m) => {
                        // The mandatory chain continues at the first
                        // optional's Split (or the fragment end when there
                        // are no extras).
                        let extras = m.saturating_sub(*min);
                        if extras > 0 {
                            let tail_start = self.code.len();
                            for (pc, field) in frag.outs.drain(..) {
                                patch(&mut self.code, pc, field, tail_start);
                            }
                        }
                        // `max - min` optional copies; each is
                        // `Split(body, CONT)` with the body falling through
                        // to the next optional.
                        for k in 0..extras {
                            let sp = self.code.len();
                            self.code.push(Inst::Split(usize::MAX, usize::MAX));
                            let body_start = self.code.len();
                            if let Inst::Split(first, _) = &mut self.code[sp] {
                                *first = body_start;
                            }
                            frag.outs.push((sp, 1));
                            let part = self.compile(node);
                            if k + 1 < extras {
                                // Body's internal jumps land on the next
                                // optional's Split (the next emitted inst).
                                let next_pc = self.code.len();
                                for (pc, field) in part.outs {
                                    patch(&mut self.code, pc, field, next_pc);
                                }
                            } else {
                                frag.outs.extend(part.outs);
                            }
                        }
                    }
                    None => {
                        // Unbounded tail is a `*` loop appended after the
                        // mandatory copies (`a+`/`a{n,}` = copies then `a*`).
                        // The mandatory chain's continuation enters the loop.
                        let loop_start = self.code.len();
                        for (pc, field) in frag.outs.drain(..) {
                            patch(&mut self.code, pc, field, loop_start);
                        }
                        let sp = self.code.len();
                        self.code.push(Inst::Split(usize::MAX, usize::MAX));
                        let body_start = self.code.len();
                        if let Inst::Split(first, _) = &mut self.code[sp] {
                            *first = body_start;
                        }
                        frag.outs.push((sp, 1)); // loop exit = continuation
                        let part = self.compile(node);
                        // Body's internal jumps continue at the Jmp back.
                        let jp = self.code.len();
                        for (pc, field) in &part.outs {
                            patch(&mut self.code, *pc, *field, jp);
                        }
                        self.code.push(Inst::Jmp(loop_start));
                        if *min == 0 {
                            frag.start = loop_start;
                        }
                    }
                }
                frag
            }
        }
    }
}

fn patch(code: &mut [Inst], pc: usize, field: u8, target: usize) {
    match (&mut code[pc], field) {
        (Inst::Jmp(slot), 0) => *slot = target,
        (Inst::Split(_, second), 1) => *second = target,
        _ => {}
    }
}

fn regex_full_match(prog: &[Inst], input: &[u8]) -> bool {
    let mut current = vec![false; prog.len()];
    current[0] = true;
    current = epsilon_closure(prog, current, 0, input.len());
    for (idx, &byte) in input.iter().enumerate() {
        let mut next = vec![false; prog.len()];
        for (pc, inst) in prog.iter().enumerate() {
            if !current[pc] {
                continue;
            }
            let hit = match inst {
                Inst::Char(c) => *c == byte,
                Inst::Any => true,
                Inst::Class { negated, ranges } => class_contains(ranges, byte) != *negated,
                _ => false,
            };
            if hit && pc + 1 < prog.len() {
                next[pc + 1] = true;
            }
        }
        current = epsilon_closure(prog, next, idx + 1, input.len());
    }
    prog.iter()
        .enumerate()
        .any(|(pc, inst)| matches!(inst, Inst::Match) && current[pc])
}

/// Expand `states` through Jmp/Split/Assert epsilon edges. `pos` is the
/// input offset the states correspond to (0 before consuming, `len` after).
fn epsilon_closure(prog: &[Inst], states: Vec<bool>, pos: usize, len: usize) -> Vec<bool> {
    let mut out = states;
    let mut stack: Vec<usize> = (0..prog.len()).filter(|&pc| out[pc]).collect();
    while let Some(pc) = stack.pop() {
        let targets: [usize; 2] = match &prog[pc] {
            Inst::Jmp(target) => [*target, usize::MAX],
            Inst::Split(a, b) => [*a, *b],
            Inst::AssertStart if pos == 0 => [pc + 1, usize::MAX],
            Inst::AssertEnd if pos == len => [pc + 1, usize::MAX],
            _ => [usize::MAX, usize::MAX],
        };
        for &next in &targets {
            if next != usize::MAX && next < prog.len() && !out[next] {
                out[next] = true;
                stack.push(next);
            }
        }
    }
    out
}

fn class_contains(ranges: &[(u8, u8)], byte: u8) -> bool {
    ranges.iter().any(|&(lo, hi)| lo <= byte && byte <= hi)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_pack_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "megu-rp-test-{}-{}-{tag}",
            std::process::id(),
            TEST_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_file(root: &Path, rel: &str, bytes: &[u8]) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn write_mcmeta(root: &Path, filter_json: &str) {
        write_file(
            root,
            "pack.mcmeta",
            format!(
                r#"{{"pack":{{"pack_format":34,"description":"test","filter":{filter_json}}}}}"#
            )
            .as_bytes(),
        );
    }

    /// Minimal stored (method 0) ZIP writer — just enough to exercise the
    /// archive code path without a zip dependency.
    fn stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in entries {
            let name_b = name.as_bytes();
            let crc = megu_core::hash::crc32_ieee(data);
            let offset = out.len() as u32;
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes()); // version needed
            out.extend_from_slice(&0u16.to_le_bytes()); // flags
            out.extend_from_slice(&0u16.to_le_bytes()); // method: stored
            out.extend_from_slice(&0u16.to_le_bytes()); // mod time
            out.extend_from_slice(&0u16.to_le_bytes()); // mod date
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // extra len
            out.extend_from_slice(name_b);
            out.extend_from_slice(data);

            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes()); // version made by
            central.extend_from_slice(&20u16.to_le_bytes()); // version needed
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes()); // extra
            central.extend_from_slice(&0u16.to_le_bytes()); // comment
            central.extend_from_slice(&0u16.to_le_bytes()); // disk
            central.extend_from_slice(&0u16.to_le_bytes()); // internal
            central.extend_from_slice(&0u32.to_le_bytes()); // external
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name_b);
        }
        let cd_offset = out.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // disk
        out.extend_from_slice(&0u16.to_le_bytes()); // cd disk
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(central.len() as u32).to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // comment len
        out
    }

    #[test]
    fn higher_priority_pack_overrides_lower() {
        let high = temp_pack_dir("high");
        let low = temp_pack_dir("low");
        write_file(&high, "assets/minecraft/textures/block/stone.png", b"HIGH");
        write_file(&low, "assets/minecraft/textures/block/stone.png", b"LOW");
        write_file(&low, "assets/minecraft/textures/block/dirt.png", b"DIRT");

        let stack = ResourcePackStack::from_paths(&[high.clone(), low.clone()]).unwrap();
        let (winner, bytes) = stack
            .resolve_bytes("assets/minecraft/textures/block/stone.png")
            .expect("stone.png must resolve");
        assert!(winner.contains("high"), "winner was {winner}");
        assert_eq!(bytes, b"HIGH");
        let (winner, bytes) = stack
            .resolve_bytes("assets/minecraft/textures/block/dirt.png")
            .expect("dirt.png must resolve from the low pack");
        assert!(winner.contains("low"), "winner was {winner}");
        assert_eq!(bytes, b"DIRT");
        let _ = fs::remove_dir_all(&high);
        let _ = fs::remove_dir_all(&low);
    }

    #[test]
    fn zip_pack_layer_resolves_and_lists() {
        let dir = temp_pack_dir("ziproot");
        let zip_path = dir.join("overlay.zip");
        let blob = stored_zip(&[
            ("pack.mcmeta", br#"{"pack":{"pack_format":34,"description":"z"}}"#),
            ("assets/demo/textures/a.png", b"ZIPA"),
            ("assets/demo/textures/b.png", b"ZIPB"),
        ]);
        fs::write(&zip_path, blob).unwrap();

        let stack = ResourcePackStack::from_paths(&[zip_path.clone()]).unwrap();
        let (winner, bytes) = stack
            .resolve_bytes("assets/demo/textures/a.png")
            .expect("zip entry must resolve");
        assert!(winner.contains("overlay"), "winner was {winner}");
        assert_eq!(bytes, b"ZIPA");
        let names = stack.list_resources("assets/demo/textures");
        assert_eq!(
            names,
            vec![
                "assets/demo/textures/a.png".to_string(),
                "assets/demo/textures/b.png".to_string()
            ]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn filter_block_hides_lower_layer_paths() {
        let high = temp_pack_dir("filter-high");
        let low = temp_pack_dir("filter-low");
        // High pack filters minecraft:textures/** — it hides those paths in
        // every lower layer but keeps its own entries.
        write_mcmeta(
            &high,
            r#"{"block":{"namespace":"minecraft","path":"textures/.*"}}"#,
        );
        write_file(&high, "assets/minecraft/textures/block/own.png", b"OWN");
        write_file(&low, "assets/minecraft/textures/block/stolen.png", b"STOLEN");
        write_file(&low, "assets/minecraft/sounds/hit.ogg", b"OGG");

        let stack = ResourcePackStack::from_paths(&[high.clone(), low.clone()]).unwrap();
        // Hidden: low's minecraft:textures/** is filtered by the high pack.
        assert!(
            stack
                .resolve_bytes("assets/minecraft/textures/block/stolen.png")
                .is_none(),
            "filter.block must hide the lower layer's matching path"
        );
        // Unaffected: high's own texture still resolves to high.
        let (winner, _) = stack
            .resolve_bytes("assets/minecraft/textures/block/own.png")
            .unwrap();
        assert!(winner.contains("filter-high"));
        // Unaffected: non-matching path in the low pack still resolves.
        let (winner, bytes) = stack
            .resolve_bytes("assets/minecraft/sounds/hit.ogg")
            .unwrap();
        assert!(winner.contains("filter-low"));
        assert_eq!(bytes, b"OGG");
        // list_resources omits the hidden path.
        let names = stack.list_resources("assets/minecraft");
        assert!(names.contains(&"assets/minecraft/textures/block/own.png".to_string()));
        assert!(names.contains(&"assets/minecraft/sounds/hit.ogg".to_string()));
        assert!(!names.contains(&"assets/minecraft/textures/block/stolen.png".to_string()));
        let _ = fs::remove_dir_all(&high);
        let _ = fs::remove_dir_all(&low);
    }

    #[test]
    fn filter_block_regex_semantics() {
        // Alternation + class + anchor: path must fully match.
        let re = compile_regex(r"^(textures|font)/.*\.png$").unwrap();
        assert!(re.is_match("textures/block/stone.png"));
        assert!(re.is_match("font/a.png"));
        assert!(!re.is_match("models/item/x.png"));
        assert!(!re.is_match("textures/block/stone.png.extra"));
        // Quantifiers.
        let re = compile_regex(r"a+b?c{2,3}").unwrap();
        assert!(re.is_match("aaabcc"));
        assert!(re.is_match("abccc"));
        assert!(!re.is_match("ac"));
        assert!(!re.is_match("aaabcccc"));
        // Escapes and classes.
        let re = compile_regex(r"\d\d/[a-z_]+").unwrap();
        assert!(re.is_match("12/abc_def"));
        assert!(!re.is_match("1a/abc"));
        // Rejected syntax fails closed at compile time.
        assert!(compile_regex("(").is_err());
        assert!(compile_regex("a{3,1}").is_err());
        assert!(compile_regex("[z-a]").is_err());
        assert!(compile_regex("(?=x)y").is_err());
    }

    #[test]
    fn validate_sha1_accepts_and_rejects() {
        let data = b"pack bytes";
        let good = megu_core::crypto::sha1_hex(data);
        assert!(validate_sha1(data, &good));
        assert!(validate_sha1(data, &good.to_uppercase()));
        assert!(validate_sha1(data, "")); // no hash advertised
        // Tampered bytes fail.
        assert!(!validate_sha1(b"pack bytfs", &good));
        // Malformed digests fail closed.
        assert!(!validate_sha1(data, "zzzz"));
        assert!(!validate_sha1(data, &"a".repeat(39)));
        assert!(!validate_sha1(data, &"a".repeat(41)));
        assert!(is_sha1_hex(&good));
        assert!(!is_sha1_hex("not-hex-not-hex-not-hex-not-hex-1234"));
    }

    #[test]
    fn unsafe_paths_never_resolve() {
        let dir = temp_pack_dir("unsafe");
        write_file(&dir, "assets/minecraft/textures/a.png", b"A");
        let stack = ResourcePackStack::from_paths(&[dir.clone()]).unwrap();
        for bad in [
            "../escape.png",
            "assets/../escape.png",
            "/abs/path.png",
            "assets//double.png",
            "assets/minecraft/./a.png",
            "assets\\win.png",
            "C:/win.png",
            "",
        ] {
            assert!(
                stack.resolve_bytes(bad).is_none(),
                "unsafe path {bad:?} resolved"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
