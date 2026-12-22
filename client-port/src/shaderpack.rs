// SPDX-License-Identifier: LGPL-3.0-or-later

//! **Internal headless tooling.** This Iris/OptiFine loader, preprocessor and
//! pass planner serves the `megu-client --render-png` lane (`client-app`'s
//! `sim`/`render` offline frame render and parity capture), reached through
//! [`plan_shader_pipeline_with_options`] from `client-app`'s
//! `shaderpack_runtime::activate_shaderpack`. It is not the shipped client's
//! render path: `megu-client-gpu` loads a `MeguWgslPack` (`megu-shader.toml`
//! manifest + `.wgsl` passes) and never calls the GLSL planning functions
//! below. Describe these planners as tooling capability, not as player-facing
//! renderer support.
//!
//! Clean-room Iris 1.7+ / OptiFine shaderpack loader, preprocessor, render-pass
//! pipeline planner and GPU capability validator.
//!
//! This module loads **user-supplied external** shaderpacks only. No shader
//! code, and no part of any third-party pack, is bundled here: every byte a
//! plan is built from comes out of a directory under `shaderpacks/<dir>/` or a
//! `.zip` the user dropped there, read under strict bounds
//! ([`MAX_PACK_FILES`], [`MAX_PACK_UNPACKED_BYTES`],
//! [`MAX_SHADER_FILE_BYTES`]) with fail-closed rejection of path traversal,
//! corrupt archives, `#include` cycles and unsupported GPU requirements.
//!
//! The pipeline is:
//!
//! 1. [`ShaderPackSource`] reads a pack into a bounded in-memory file table
//!    (from a directory, a `.zip`, or an in-memory map for tests/tooling).
//! 2. [`ShaderProperties`] parses `shaders.properties` (SSBOs, custom images
//!    and textures, buffer scales, flips, alpha tests, blends, shadow settings,
//!    profiles/screens/sliders and `iris.features.*` flags) while [`IdMap`]
//!    parses `block.properties` / `item.properties` / `entity.properties` into
//!    deterministic material-ID lookup tables.
//! 3. [`preprocess_shader_source`] expands `#include` directives inside the
//!    pack root under [`MAX_INCLUDE_DEPTH`] with cycle detection, then extracts
//!    `#version`, `#define` options, `/* DRAWBUFFERS:.. */` /
//!    `/* RENDERTARGETS:.. */`, `const ivec3 workGroups` and
//!    `const vec2 workGroupsRender`.
//! 4. [`plan_shader_pipeline`] discovers every Iris 1.7+ program, orders the
//!    stages (`Begin -> Shadow -> Prepare -> Gbuffers -> DistantHorizons ->
//!    Deferred -> Composite -> Final`) and validates the whole plan plus the
//!    pack's required feature flags against a [`GpuShaderCaps`] profile,
//!    producing a [`ShaderCompatibilityReport`] a renderer can use to decide
//!    between the shader pipeline and the vanilla fallback.
//! 5. [`plan_iris_bridge`] projects every program's standard Iris 1.7+ /
//!    OptiFine uniforms and texture samplers onto the canonical deterministic
//!    wgpu bind-group table ([`IrisUniformBindingPlan`]) and classifies each
//!    translated stage as a plain wgpu graphics pipeline, a compute/SSBO
//!    pipeline, or an unsupported pack that fails closed, with per-program
//!    diagnostics ([`IrisGlslCompatReport`]).

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::Path;

// ---------------------------------------------------------------------------
// Bounds (all fail-closed)
// ---------------------------------------------------------------------------

/// Maximum number of files a pack may contain.
pub const MAX_PACK_FILES: usize = 4096;
/// Maximum total uncompressed bytes across every file in a pack.
pub const MAX_PACK_UNPACKED_BYTES: u64 = 32 * 1024 * 1024;
/// Maximum uncompressed bytes for a single file in a pack.
pub const MAX_SHADER_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// Maximum on-disk bytes of a `.zip` archive itself.
pub const MAX_ZIP_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum `#include` nesting depth.
pub const MAX_INCLUDE_DEPTH: usize = 16;
/// Maximum total number of `#include` expansions in one shader translation
/// unit. Bounds the blow-up of diamond include graphs.
pub const MAX_TOTAL_INCLUDES: usize = 1024;
/// Maximum bytes of any `.properties` file.
pub const MAX_PROPERTIES_BYTES: u64 = 1024 * 1024;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Everything that can go wrong while loading or planning a shaderpack.
///
/// The loader is fail-closed: malformed input always produces one of these
/// errors rather than a partial or guessed result.
#[derive(Debug)]
#[non_exhaustive]
pub enum ShaderPackError {
    /// Underlying filesystem failure.
    Io {
        /// Path that failed.
        path: String,
        /// OS error.
        source: std::io::Error,
    },
    /// The path is not a directory or a `.zip` archive.
    NotAPack {
        /// Path that was rejected.
        path: String,
    },
    /// A path (inside a zip, on disk, or in an `#include`) escapes the pack
    /// root or contains forbidden characters (`..`, `\`, NUL, leading `/`,
    /// drive letters).
    UnsafePath {
        /// The offending path.
        path: String,
    },
    /// Pack contains more than [`MAX_PACK_FILES`] files.
    TooManyFiles {
        /// Files seen.
        count: usize,
    },
    /// Pack uncompressed payload exceeds [`MAX_PACK_UNPACKED_BYTES`].
    PackTooLarge {
        /// Bytes seen so far.
        bytes: u64,
    },
    /// A single file exceeds [`MAX_SHADER_FILE_BYTES`].
    FileTooLarge {
        /// File path.
        path: String,
        /// File size in bytes.
        bytes: u64,
    },
    /// The `.zip` container is structurally corrupt.
    ZipMalformed {
        /// What was wrong.
        reason: String,
    },
    /// The `.zip` uses a feature we deliberately do not implement
    /// (multi-disk, ZIP64, encryption, compression methods other than
    /// stored/deflate).
    ZipUnsupported {
        /// What was unsupported.
        reason: String,
    },
    /// `#include` target does not exist inside the pack.
    IncludeNotFound {
        /// Include as written.
        include: String,
        /// File that requested it.
        from: String,
    },
    /// `#include` nesting exceeded [`MAX_INCLUDE_DEPTH`].
    IncludeDepthExceeded {
        /// File that crossed the limit.
        path: String,
    },
    /// `#include` cycle detected.
    IncludeCycle {
        /// File that closes the cycle.
        path: String,
    },
    /// More than [`MAX_TOTAL_INCLUDES`] expansions in one translation unit.
    TooManyIncludes {
        /// Expansions seen.
        count: usize,
    },
    /// Malformed `#include` or other shader directive.
    MalformedShader {
        /// File containing the line.
        path: String,
        /// 1-based line number.
        line: usize,
        /// What was wrong.
        reason: String,
    },
    /// Malformed `.properties` content.
    MalformedProperties {
        /// File name (`shaders.properties`, `block.properties`, ...).
        file: String,
        /// 1-based line number.
        line: usize,
        /// What was wrong.
        reason: String,
    },
    /// A graphics program is missing its vertex or fragment stage, or mixes
    /// compute and graphics stages under one name.
    IncompleteProgram {
        /// Program name (e.g. `composite1`).
        name: String,
        /// What was missing/conflicting.
        reason: String,
    },
    /// No render passes were discovered at all.
    EmptyPack,
}

impl fmt::Display for ShaderPackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "I/O error on {path}: {source}"),
            Self::NotAPack { path } => {
                write!(f, "{path} is not a shaderpack directory or .zip")
            }
            Self::UnsafePath { path } => write!(f, "unsafe pack path rejected: {path:?}"),
            Self::TooManyFiles { count } => {
                write!(f, "pack has {count} files (limit {MAX_PACK_FILES})")
            }
            Self::PackTooLarge { bytes } => {
                write!(
                    f,
                    "pack exceeds {MAX_PACK_UNPACKED_BYTES} uncompressed bytes ({bytes} seen)"
                )
            }
            Self::FileTooLarge { path, bytes } => write!(
                f,
                "pack file {path} is {bytes} bytes (limit {MAX_SHADER_FILE_BYTES})"
            ),
            Self::ZipMalformed { reason } => write!(f, "corrupt zip archive: {reason}"),
            Self::ZipUnsupported { reason } => write!(f, "unsupported zip feature: {reason}"),
            Self::IncludeNotFound { include, from } => {
                write!(f, "{from}: #include {include:?} not found in pack")
            }
            Self::IncludeDepthExceeded { path } => write!(
                f,
                "{path}: #include depth exceeds {MAX_INCLUDE_DEPTH}"
            ),
            Self::IncludeCycle { path } => write!(f, "#include cycle at {path}"),
            Self::TooManyIncludes { count } => {
                write!(f, "more than {MAX_TOTAL_INCLUDES} #includes ({count})")
            }
            Self::MalformedShader {
                path,
                line,
                reason,
            } => write!(f, "{path}:{line}: {reason}"),
            Self::MalformedProperties {
                file,
                line,
                reason,
            } => write!(f, "{file}:{line}: {reason}"),
            Self::IncompleteProgram { name, reason } => {
                write!(f, "program {name}: {reason}")
            }
            Self::EmptyPack => write!(f, "shaderpack contains no render passes"),
        }
    }
}

impl std::error::Error for ShaderPackError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Virtual path handling
// ---------------------------------------------------------------------------

/// Validate a pack-internal virtual path (`/`-separated, relative to the
/// shader root). Fail-closed on anything that could escape or be
/// interpreted differently by a downstream consumer.
fn validate_virtual_path(path: &str) -> Result<(), ShaderPackError> {
    let bad = || ShaderPackError::UnsafePath {
        path: path.to_owned(),
    };
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path.contains('\0')
        || path.len() > 512
    {
        return Err(bad());
    }
    for comp in path.split('/') {
        if comp.is_empty() || comp == "." || comp == ".." {
            return Err(bad());
        }
        // Drive-letter / UNC style tricks.
        if comp.contains(':') {
            return Err(bad());
        }
    }
    Ok(())
}

/// Normalize a *relative* include or lookup path: resolve `.`/`..`
/// lexically, failing closed if the result escapes the root.
fn normalize_relative(path: &str) -> Result<String, ShaderPackError> {
    let bad = || ShaderPackError::UnsafePath {
        path: path.to_owned(),
    };
    if path.is_empty() || path.contains('\\') || path.contains('\0') || path.contains(':') {
        return Err(bad());
    }
    let mut out: Vec<&str> = Vec::new();
    for comp in path.split('/') {
        match comp {
            "" | "." => {}
            ".." => {
                if out.pop().is_none() {
                    return Err(bad());
                }
            }
            c => out.push(c),
        }
    }
    if out.is_empty() {
        return Err(bad());
    }
    Ok(out.join("/"))
}

/// Convert an externally supplied pack-relative key (zip entry name or
/// in-memory map key) into a shader-root-relative canonical key.
///
/// * Leading `/` and `\` are rejected outright.
/// * A leading `shaders/` segment is stripped so both `composite.fsh` and
///   `shaders/composite.fsh` name the same file.
fn canonical_key(raw: &str) -> Result<String, ShaderPackError> {
    let trimmed = raw.trim_start_matches("./");
    let stripped = trimmed.strip_prefix("shaders/").unwrap_or(trimmed);
    validate_virtual_path(stripped)?;
    Ok(stripped.to_owned())
}

/// `UnsafePath` for any printable pack-relative path.
fn unsafe_path(path: impl std::fmt::Display) -> ShaderPackError {
    ShaderPackError::UnsafePath {
        path: path.to_string(),
    }
}

/// Map an OS failure on `path` onto the pack error surface.
fn io_error(path: &Path, source: std::io::Error) -> ShaderPackError {
    ShaderPackError::Io {
        path: path.display().to_string(),
        source,
    }
}

// ---------------------------------------------------------------------------
// ShaderPackSource
// ---------------------------------------------------------------------------

/// How the pack was supplied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackOrigin {
    /// In-memory map (tests, tooling).
    InMemory,
    /// Directory on disk (`shaderpacks/<dir>/`).
    Directory,
    /// `.zip` archive on disk (`shaderpacks/<pack>.zip`).
    ZipArchive,
}

/// Bounded, immutable view of a loaded shaderpack.
///
/// Keys are canonical shader-root-relative virtual paths
/// (`composite.fsh`, `world0/gbuffers_terrain.vsh`, `lib/util.glsl`, ...).
/// For directory and zip packs the `shaders/` directory inside the pack is
/// the root; a pack with no `shaders/` directory is treated as rooted at the
/// pack itself (lenient, still fully bounded).
#[derive(Clone, Debug)]
pub struct ShaderPackSource {
    files: BTreeMap<String, Vec<u8>>,
    origin: PackOrigin,
}

/// Bounded file-table accumulator shared by every pack loader, so the
/// per-file/per-pack/per-count limits are enforced in exactly one place and
/// in one order.
#[derive(Default)]
struct PackBuilder {
    files: BTreeMap<String, Vec<u8>>,
    total: u64,
}

impl PackBuilder {
    /// Charge `len` bytes for `path` against the file, pack and count limits.
    fn reserve(&mut self, path: &str, len: u64) -> Result<(), ShaderPackError> {
        if len > MAX_SHADER_FILE_BYTES {
            return Err(ShaderPackError::FileTooLarge {
                path: path.to_owned(),
                bytes: len,
            });
        }
        self.total += len;
        if self.total > MAX_PACK_UNPACKED_BYTES {
            return Err(ShaderPackError::PackTooLarge { bytes: self.total });
        }
        if self.files.len() >= MAX_PACK_FILES {
            return Err(ShaderPackError::TooManyFiles {
                count: self.files.len() + 1,
            });
        }
        Ok(())
    }

    /// Reserve and store one already-read file.
    fn insert(&mut self, path: String, bytes: Vec<u8>) -> Result<(), ShaderPackError> {
        self.reserve(&path, bytes.len() as u64)?;
        self.files.insert(path, bytes);
        Ok(())
    }

    /// Store a file whose size was already charged through [`Self::reserve`].
    fn push_reserved(&mut self, path: String, bytes: Vec<u8>) {
        self.files.insert(path, bytes);
    }

    fn into_source(self, origin: PackOrigin) -> ShaderPackSource {
        ShaderPackSource {
            files: self.files,
            origin,
        }
    }
}

impl ShaderPackSource {
    /// Build a source from an in-memory map. Keys may be shader-root-relative
    /// (`composite.fsh`) or pack-root-relative (`shaders/composite.fsh`);
    /// all are canonicalized and validated.
    pub fn from_memory<K, V, I>(files: I) -> Result<Self, ShaderPackError>
    where
        K: AsRef<str>,
        V: AsRef<[u8]>,
        I: IntoIterator<Item = (K, V)>,
    {
        let mut pack = PackBuilder::default();
        for (k, v) in files {
            pack.insert(canonical_key(k.as_ref())?, v.as_ref().to_vec())?;
        }
        Ok(pack.into_source(PackOrigin::InMemory))
    }

    /// Open `path` as a directory or a `.zip` (extension-based dispatch).
    pub fn open(path: &Path) -> Result<Self, ShaderPackError> {
        let meta = fs::metadata(path).map_err(|source| io_error(path, source))?;
        if meta.is_dir() {
            Self::open_directory(path)
        } else if meta.is_file() && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")) {
            Self::open_zip(path)
        } else {
            Err(ShaderPackError::NotAPack {
                path: path.display().to_string(),
            })
        }
    }

    /// Load a pack from a directory. The `shaders/` subdirectory, when
    /// present, is the shader root. Symlinks escaping the directory are
    /// rejected.
    pub fn open_directory(root: &Path) -> Result<Self, ShaderPackError> {
        let canon_root = fs::canonicalize(root).map_err(|source| io_error(root, source))?;
        if !canon_root.is_dir() {
            return Err(ShaderPackError::NotAPack {
                path: root.display().to_string(),
            });
        }
        let shaders = canon_root.join("shaders");
        let base = if shaders.is_dir() { shaders } else { canon_root };
        let mut pack = PackBuilder::default();
        let mut pending = vec![base.clone()];
        while let Some(dir) = pending.pop() {
            let mut entries: Vec<_> = fs::read_dir(&dir)
                .map_err(|source| io_error(&dir, source))?
                .collect::<Result<_, _>>()
                .map_err(|source| io_error(&dir, source))?;
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                let raw_path = entry.path();
                // Canonicalize *every* path: any symlink resolving outside the
                // shader root is a traversal escape and is rejected.
                let canon = fs::canonicalize(&raw_path).map_err(|source| io_error(&raw_path, source))?;
                if !canon.starts_with(&base) {
                    return Err(unsafe_path(raw_path.display()));
                }
                let rel = canon
                    .strip_prefix(&base)
                    .map_err(|_| unsafe_path(raw_path.display()))?;
                let rel_str = path_to_virtual(rel)?;
                if canon.is_dir() {
                    pending.push(canon);
                } else if canon.is_file() {
                    let meta = fs::metadata(&canon).map_err(|source| io_error(&canon, source))?;
                    // Charge the size before reading so an oversized file is
                    // never pulled into memory.
                    pack.reserve(&rel_str, meta.len())?;
                    let bytes = fs::read(&canon).map_err(|source| io_error(&canon, source))?;
                    pack.push_reserved(rel_str, bytes);
                }
            }
        }
        Ok(pack.into_source(PackOrigin::Directory))
    }

    /// Load a pack from a `.zip` archive (stored or deflate entries).
    pub fn open_zip(path: &Path) -> Result<Self, ShaderPackError> {
        let meta = fs::metadata(path).map_err(|source| io_error(path, source))?;
        if meta.len() > MAX_ZIP_FILE_BYTES {
            return Err(ShaderPackError::PackTooLarge { bytes: meta.len() });
        }
        let bytes = fs::read(path).map_err(|source| io_error(path, source))?;
        let entries = read_zip_entries(&bytes)?;
        let mut pack = PackBuilder::default();
        // Find the shader root prefix: prefer `shaders/`, else a single
        // wrapping top-level directory containing `shaders/`, else the
        // archive root itself.
        let prefix = shader_root_prefix(entries.iter().map(|(n, _)| n.as_str()));
        for (name, data) in entries {
            let Some(rel) = name.strip_prefix(&prefix) else {
                continue;
            };
            pack.insert(canonical_key(rel)?, data)?;
        }
        Ok(pack.into_source(PackOrigin::ZipArchive))
    }

    /// How this pack was supplied.
    pub fn origin(&self) -> PackOrigin {
        self.origin
    }

    /// Read a file by shader-root-relative virtual path.
    pub fn read(&self, path: &str) -> Option<&[u8]> {
        self.files.get(path).map(Vec::as_slice)
    }

    /// Read a file as lossy UTF-8 (shader sources and `.properties` files are
    /// expected to be text; lossless-ness is not required for parsing).
    pub fn read_text(&self, path: &str) -> Option<String> {
        self.read(path)
            .map(|b| String::from_utf8_lossy(b).into_owned())
    }

    /// Whether a file exists.
    pub fn contains(&self, path: &str) -> bool {
        self.files.contains_key(path)
    }

    /// Iterate all virtual paths in deterministic (sorted) order.
    pub fn list(&self) -> impl Iterator<Item = &str> {
        self.files.keys().map(String::as_str)
    }

    /// Number of files in the pack.
    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// Whether the pack is empty.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Dimension directories discovered (`world0`, `world-1`, `world1`,
    /// `world<N>`), sorted ascending.
    pub fn dimensions(&self) -> Vec<i32> {
        self.files
            .keys()
            .filter_map(|k| k.split('/').next().and_then(parse_world_dir))
            .collect::<BTreeSet<i32>>()
            .into_iter()
            .collect()
    }
}

/// Convert a relative `Path` into a `/`-separated virtual path.
fn path_to_virtual(rel: &Path) -> Result<String, ShaderPackError> {
    let mut parts = Vec::new();
    for comp in rel.components() {
        match comp {
            std::path::Component::Normal(os) => {
                let s = os.to_str().ok_or_else(|| unsafe_path(rel.display()))?;
                parts.push(s);
            }
            _ => return Err(unsafe_path(rel.display())),
        }
    }
    let joined = parts.join("/");
    validate_virtual_path(&joined)?;
    Ok(joined)
}

/// `world0`, `world-1`, `world1`, `world<N>` -> `N`. Returns `None` for
/// anything else.
fn parse_world_dir(name: &str) -> Option<i32> {
    let rest = name.strip_prefix("world")?;
    if rest.is_empty() || rest.len() > 6 {
        return None;
    }
    let (sign, digits) = match rest.strip_prefix('-') {
        Some(d) => (-1i32, d),
        None => (1i32, rest),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<i32>().ok().map(|n| sign * n)
}

/// Determine the shader-root prefix for a set of archive entry names:
/// `shaders/` if any entry lives there, else `<top>/shaders/` when every
/// entry shares one top-level dir that wraps a `shaders/` dir, else `""`.
fn shader_root_prefix<'a>(names: impl Iterator<Item = &'a str>) -> String {
    let names: Vec<&str> = names.collect();
    if names.iter().any(|n| n.starts_with("shaders/")) {
        return "shaders/".to_owned();
    }
    let tops: BTreeSet<&str> = names
        .iter()
        .map(|n| n.split_once('/').map_or("", |(top, _)| top))
        .collect();
    if tops.len() == 1 {
        let top = tops.into_iter().next().unwrap_or_default();
        if !top.is_empty() {
            let prefix = format!("{top}/shaders/");
            if names.iter().any(|n| n.starts_with(&prefix)) {
                return prefix;
            }
        }
    }
    String::new()
}

// ---------------------------------------------------------------------------
// Bounded ZIP reader (delegates to `megu_core::zip_archive::ZipSliceIndex`)
// ---------------------------------------------------------------------------

/// Map a canonical ZIP index failure onto the pack error surface.
fn zip_index_error(error: megu_core::zip_archive::ZipError) -> ShaderPackError {
    use megu_core::zip_archive::ZipError as Z;
    match error {
        Z::InvalidEntryName(path) => ShaderPackError::UnsafePath { path },
        Z::MultiDisk => ShaderPackError::ZipUnsupported {
            reason: "multi-disk archive".to_owned(),
        },
        Z::Encrypted(name) => ShaderPackError::ZipUnsupported {
            reason: format!("encrypted entry {name}"),
        },
        Z::UnsupportedMethod(method) => ShaderPackError::ZipUnsupported {
            reason: format!("compression method {method}"),
        },
        other => ShaderPackError::ZipMalformed {
            reason: other.to_string(),
        },
    }
}

/// Parse the central directory of `zip` and decompress every regular file
/// entry. EOCD/Central-Directory walking, name validation, ZIP64, multi-disk
/// and encryption rejection are delegated to the canonical
/// [`megu_core::zip_archive::ZipSliceIndex`]; returns `(name,
/// uncompressed-bytes)` pairs in archive order.
fn read_zip_entries(zip: &[u8]) -> Result<Vec<(String, Vec<u8>)>, ShaderPackError> {
    let index = megu_core::zip_archive::ZipSliceIndex::open(zip).map_err(zip_index_error)?;
    let mut out = Vec::new();
    for meta in index.entries() {
        // Only top-level members are pack files; Jar-in-Jar children are
        // not part of the shaderpack layout.
        if meta.archive_id != 0 {
            continue;
        }
        let name = meta.name.clone();
        if meta.uncompressed_size > MAX_SHADER_FILE_BYTES {
            return Err(ShaderPackError::FileTooLarge {
                path: name,
                bytes: meta.uncompressed_size,
            });
        }
        let bytes = index
            .read_entry(&name, MAX_SHADER_FILE_BYTES as usize)
            .map_err(|e| match e {
                megu_core::zip_archive::ZipError::UnsupportedMethod(method) => {
                    ShaderPackError::ZipUnsupported {
                        reason: format!("compression method {method}"),
                    }
                }
                other => ShaderPackError::ZipMalformed {
                    reason: format!("{name}: {other}"),
                },
            })?;
        out.push((name, bytes));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// .properties parsing (shared by shaders.properties and the ID maps)
// ---------------------------------------------------------------------------

/// One parsed `key = value` record plus its 1-based logical line number.
struct RawProperty {
    key: String,
    value: String,
    line: usize,
}

impl RawProperty {
    /// Parse `tok` (a token from this line, or its value) as `T`.
    fn field<T: std::str::FromStr>(&self, tok: &str, what: &str) -> Result<T, ShaderPackError> {
        tok.parse()
            .map_err(|_| malformed_props(SHADERS_PROPERTIES, self.line, what))
    }

    /// Parse `tok` as a boolean property token (`true`/`on`/`yes`/`1`, ...).
    fn flag(&self, tok: &str, what: &str) -> Result<bool, ShaderPackError> {
        parse_bool_token(tok).ok_or_else(|| malformed_props(SHADERS_PROPERTIES, self.line, what))
    }
}

/// Parse Java-`.properties` text: `\` line continuations, `#`/`!` comments,
/// `key=value`, `key:value` or `key value` separators. Deterministic.
fn parse_properties(text: &str, file: &str) -> Result<Vec<RawProperty>, ShaderPackError> {
    // Join continuation lines: a trailing odd number of backslashes merges
    // with the next line.
    let mut logical: Vec<(usize, String)> = Vec::new();
    let mut buf = String::new();
    let mut start_line = 0usize;
    for (idx, phys) in text.split('\n').enumerate() {
        let line_no = idx + 1;
        if buf.is_empty() {
            start_line = line_no;
        }
        let stripped = phys.strip_suffix('\r').unwrap_or(phys);
        let bs_run = stripped.chars().rev().take_while(|&c| c == '\\').count();
        if bs_run % 2 == 1 {
            buf.push_str(&stripped[..stripped.len() - 1]);
        } else {
            buf.push_str(stripped);
            logical.push((start_line, std::mem::take(&mut buf)));
        }
    }
    if !buf.is_empty() {
        logical.push((start_line, buf));
    }
    let mut out = Vec::new();
    for (line_no, line) in logical {
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('!') {
            continue;
        }
        // Split on the first unescaped separator: '=' or ':' (optionally
        // surrounded by whitespace), or bare whitespace.
        let bytes = trimmed.as_bytes();
        let mut sep = None;
        for (i, &b) in bytes.iter().enumerate() {
            if b == b'=' || b == b':' || b == b' ' || b == b'\t' {
                sep = Some(i);
                break;
            }
        }
        let Some(sep) = sep else {
            // A bare key with no value: treat as empty value.
            out.push(RawProperty {
                key: trimmed.to_owned(),
                value: String::new(),
                line: line_no,
            });
            continue;
        };
        let key = trimmed[..sep].trim_end();
        let mut rest = &trimmed[sep..];
        if rest.starts_with([' ', '\t']) {
            // Whitespace separator, optionally followed by `=` or `:`.
            rest = rest.trim_start();
            if rest.starts_with(['=', ':']) {
                rest = &rest[1..];
            }
        } else {
            rest = &rest[1..];
        }
        let value = rest.trim().to_owned();
        if key.is_empty() {
            return Err(ShaderPackError::MalformedProperties {
                file: file.to_owned(),
                line: line_no,
                reason: "empty key".to_owned(),
            });
        }
        out.push(RawProperty {
            key: key.to_owned(),
            value,
            line: line_no,
        });
    }
    Ok(out)
}

fn malformed_props(file: &str, line: usize, reason: impl Into<String>) -> ShaderPackError {
    ShaderPackError::MalformedProperties {
        file: file.to_owned(),
        line,
        reason: reason.into(),
    }
}

fn parse_bool_token(tok: &str) -> Option<bool> {
    match tok {
        "true" | "on" | "yes" | "1" => Some(true),
        "false" | "off" | "no" | "0" => Some(false),
        _ => None,
    }
}

/// The only file applied through [`ShaderProperties`]; `apply` blames its
/// line numbers on it.
const SHADERS_PROPERTIES: &str = "shaders.properties";

/// A whitespace-separated token list, as owned strings (option screens,
/// sliders, profiles and blend functions all use this shape).
fn words(value: &str) -> Vec<String> {
    value.split_whitespace().map(str::to_owned).collect()
}

// ---------------------------------------------------------------------------
// Iris / OptiFine feature flags
// ---------------------------------------------------------------------------

/// Iris 1.7+ feature flags usable in `iris.features.required` /
/// `iris.features.optional`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum IrisFeature {
    /// `COMPUTE_SHADERS` — `.csh` compute passes (begin/shadowcomp/prepare/
    /// deferred/composite).
    ComputeShaders,
    /// `SSBO` — `bufferObject.<N>` shader storage buffers.
    Ssbo,
    /// `CUSTOM_IMAGES` — `image.<name>` custom image units.
    CustomImages,
    /// `ENTITY_TRANSLUCENT` — translucent entity gbuffers programs.
    EntityTranslucent,
    /// `SEPARATE_HARDWARE_SAMPLERS` — distinct sampler hardware units.
    SeparateHardwareSamplers,
    /// `PER_BUFFER_BLENDING` — `blend.<pass>.<buf>` directives.
    PerBufferBlending,
    /// Any other flag, preserved verbatim for fail-closed reporting.
    Unknown(String),
}

impl IrisFeature {
    fn parse(tok: &str) -> Self {
        match tok.to_ascii_uppercase().as_str() {
            "COMPUTE_SHADERS" => Self::ComputeShaders,
            "SSBO" => Self::Ssbo,
            "CUSTOM_IMAGES" => Self::CustomImages,
            "ENTITY_TRANSLUCENT" => Self::EntityTranslucent,
            "SEPARATE_HARDWARE_SAMPLERS" => Self::SeparateHardwareSamplers,
            "PER_BUFFER_BLENDING" => Self::PerBufferBlending,
            other => Self::Unknown(other.to_owned()),
        }
    }
}

// ---------------------------------------------------------------------------
// shaders.properties model
// ---------------------------------------------------------------------------

/// `bufferObject.<id>` — a shader storage buffer declaration.
#[derive(Clone, Debug, PartialEq)]
pub struct SsboSpec {
    /// Binding index from the property key.
    pub binding: u32,
    /// `bufferObject.<id> = <byte_size>` static size.
    pub byte_size: u64,
    /// Optional `bufferObject.<id>.scale` factor for relative sizing.
    pub scale: Option<f64>,
}

/// `image.<name>` — a custom image declaration.
#[derive(Clone, Debug, PartialEq)]
pub struct CustomImage {
    /// Image name (the part after `image.`).
    pub name: String,
    /// Sampler name shaders bind it as.
    pub sampler: String,
    /// Format token (e.g. `rgba8`).
    pub format: String,
    /// Internal-format token.
    pub internal_format: String,
    /// Pixel-type token (e.g. `ubyte`, `float`).
    pub pixel_type: String,
    /// Whether the image is cleared each frame.
    pub clear: bool,
    /// Whether `size` values are relative to the render resolution.
    pub relative: bool,
    /// 1-3 size components (pixels or scale factors when `relative`).
    pub size: Vec<f64>,
}

/// `texture.<stage>.<sampler> = <path>` — a custom texture binding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomTexture {
    /// Program stage (`gbuffers`, `deferred`, `composite`, ...; empty for
    /// stage-less bindings like `texture.noise`).
    pub stage: String,
    /// Sampler name.
    pub name: String,
    /// Pack-relative texture path.
    pub path: String,
}

/// `alphaTest.<pass>` value.
#[derive(Clone, Debug, PartialEq)]
pub enum AlphaTest {
    /// `off` / `false`.
    Off,
    /// `always` / `on`.
    Always,
    /// `never`.
    Never,
    /// Comparison function + threshold (`GREATER 0.1`, `LESS 0.5`, ...).
    Func {
        /// `greater`, `less`, `equal`, `notequal`, `gequal`, `lequal`.
        func: String,
        /// Threshold.
        value: f64,
    },
    /// Anything else, preserved verbatim.
    Raw(String),
}

/// `blend.<pass>.<buf> = <tokens>` — per-buffer blending directive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlendDirective {
    /// Program name.
    pub pass: String,
    /// Color attachment the blend applies to.
    pub buffer: String,
    /// Blend function tokens (e.g. `src_alpha one_minus_src_alpha`).
    pub tokens: Vec<String>,
}

/// Shadow-map settings from `shaders.properties`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShadowSettings {
    /// `shadow.enabled`.
    pub enabled: Option<bool>,
    /// `shadowDistance`.
    pub distance: Option<f64>,
    /// `shadowMapResolution`.
    pub resolution: Option<u32>,
}

/// `profile.<NAME> = <tokens>` — a user-selectable option profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    /// Profile name (the part after `profile.`).
    pub name: String,
    /// `key:value` / `program:<name>` tokens, in file order.
    pub tokens: Vec<String>,
}

/// Parsed `shaders.properties`.
#[derive(Clone, Debug, Default)]
pub struct ShaderProperties {
    /// `bufferObject.<id>` SSBOs, by binding.
    pub ssbos: BTreeMap<u32, SsboSpec>,
    /// `image.<name>` custom images, by name.
    pub images: BTreeMap<String, CustomImage>,
    /// `texture.<stage>.<sampler>` bindings, by (stage, sampler).
    pub textures: BTreeMap<(String, String), CustomTexture>,
    /// `size.buffer.<name>` explicit buffer sizes.
    pub buffer_sizes: BTreeMap<String, (u32, u32)>,
    /// `scale.<pass>` scale factors (1-2 components).
    pub pass_scales: BTreeMap<String, Vec<f64>>,
    /// `flip.<pass>.<buffer>` directives `(pass, buffer, flip)`.
    pub flips: Vec<(String, String, bool)>,
    /// `alphaTest.<pass>` directives.
    pub alpha_tests: BTreeMap<String, AlphaTest>,
    /// `blend.<pass>.<buf>` directives.
    pub blends: Vec<BlendDirective>,
    /// Shadow settings.
    pub shadow: ShadowSettings,
    /// `profile.<NAME>` option profiles.
    pub profiles: BTreeMap<String, Profile>,
    /// `screen` / `screen.<SUB>` option-screen layouts (`""` = main screen).
    pub screens: BTreeMap<String, Vec<String>>,
    /// `sliders` list.
    pub sliders: Vec<String>,
    /// `iris.features.required`.
    pub required_features: BTreeSet<IrisFeature>,
    /// `iris.features.optional`.
    pub optional_features: BTreeSet<IrisFeature>,
    /// All raw key/value pairs, last-one-wins, for forward-compatible access.
    pub raw: BTreeMap<String, String>,
}

impl ShaderProperties {
    /// Parse `shaders.properties` text.
    pub fn parse(text: &str) -> Result<Self, ShaderPackError> {
        let mut out = Self::default();
        for prop in parse_properties(text, SHADERS_PROPERTIES)? {
            out.raw.insert(prop.key.clone(), prop.value.clone());
            Self::apply(&mut out, &prop)?;
        }
        Ok(out)
    }

    /// Apply one parsed property line. Unknown keys are kept in `raw` for
    /// forward compatibility; they are not errors.
    fn apply(out: &mut Self, prop: &RawProperty) -> Result<(), ShaderPackError> {
        let key = prop.key.as_str();
        if let Some(rest) = key.strip_prefix("bufferObject.") {
            Self::apply_buffer_object(out, rest, prop)?;
        } else if let Some(name) = key.strip_prefix("image.") {
            Self::apply_image(out, name, prop)?;
        } else if let Some(rest) = key.strip_prefix("texture.") {
            Self::apply_texture(out, rest, prop);
        } else if let Some(name) = key.strip_prefix("size.buffer.") {
            Self::apply_buffer_size(out, name, prop)?;
        } else if let Some(pass) = key.strip_prefix("scale.") {
            Self::apply_pass_scale(out, pass, prop)?;
        } else if let Some(rest) = key.strip_prefix("flip.") {
            Self::apply_flip(out, rest, prop)?;
        } else if let Some(pass) = key.strip_prefix("alphaTest.") {
            Self::apply_alpha_test(out, pass, prop)?;
        } else if let Some(rest) = key.strip_prefix("blend.") {
            Self::apply_blend(out, rest, prop);
        } else if let Some(name) = key.strip_prefix("profile.") {
            out.profiles.insert(
                name.to_owned(),
                Profile {
                    name: name.to_owned(),
                    tokens: words(&prop.value),
                },
            );
        } else {
            Self::apply_plain_key(out, key, prop)?;
        }
        Ok(())
    }

    /// `bufferObject.<id> = <byte_size>` / `bufferObject.<id>.scale = <f64>`.
    fn apply_buffer_object(out: &mut Self, rest: &str, prop: &RawProperty) -> Result<(), ShaderPackError> {
        let (id, scaled) = match rest.strip_suffix(".scale") {
            Some(id) => (id, true),
            None => (rest, false),
        };
        let binding: u32 = prop.field(id, "bad bufferObject id")?;
        let spec = out
            .ssbos
            .entry(binding)
            .or_insert(SsboSpec { binding, byte_size: 0, scale: None });
        if scaled {
            spec.scale = Some(prop.field(&prop.value, "bad bufferObject scale")?);
        } else {
            spec.byte_size = prop.field(&prop.value, "bad bufferObject byte size")?;
        }
        Ok(())
    }

    /// `image.<name> = <sampler> <format> <internalFormat> <pixelType>
    /// <clear> <relative> <size...>`.
    fn apply_image(out: &mut Self, name: &str, prop: &RawProperty) -> Result<(), ShaderPackError> {
        let toks: Vec<&str> = prop.value.split_whitespace().collect();
        if toks.len() < 7 {
            return Err(malformed_props(
                SHADERS_PROPERTIES,
                prop.line,
                "image needs: <sampler> <format> <internalFormat> <pixelType> <clear> <relative> <size...>",
            ));
        }
        let clear = prop.flag(toks[4], "bad image clear flag")?;
        let relative = prop.flag(toks[5], "bad image relative flag")?;
        let mut size = Vec::with_capacity(3);
        for t in &toks[6..] {
            size.push(prop.field(t, "bad image size")?);
        }
        out.images.insert(
            name.to_owned(),
            CustomImage {
                name: name.to_owned(),
                sampler: toks[0].to_owned(),
                format: toks[1].to_owned(),
                internal_format: toks[2].to_owned(),
                pixel_type: toks[3].to_owned(),
                clear,
                relative,
                size,
            },
        );
        Ok(())
    }

    /// `texture.<stage>.<sampler> = <path>` (stage-less `texture.<name>` keeps
    /// an empty stage).
    fn apply_texture(out: &mut Self, rest: &str, prop: &RawProperty) {
        let (stage, name) = match rest.split_once('.') {
            Some((s, n)) => (s.to_owned(), n.to_owned()),
            None => (String::new(), rest.to_owned()),
        };
        out.textures.insert(
            (stage.clone(), name.clone()),
            CustomTexture {
                stage,
                name,
                path: prop.value.clone(),
            },
        );
    }

    /// `size.buffer.<name> = <width> <height>`.
    fn apply_buffer_size(out: &mut Self, name: &str, prop: &RawProperty) -> Result<(), ShaderPackError> {
        let toks: Vec<&str> = prop.value.split_whitespace().collect();
        if toks.len() != 2 {
            return Err(malformed_props(SHADERS_PROPERTIES, prop.line, "size.buffer needs two ints"));
        }
        let w: u32 = prop.field(toks[0], "bad buffer width")?;
        let h: u32 = prop.field(toks[1], "bad buffer height")?;
        out.buffer_sizes.insert(name.to_owned(), (w, h));
        Ok(())
    }

    /// `scale.<pass> = <sx> [<sy>]`.
    fn apply_pass_scale(out: &mut Self, pass: &str, prop: &RawProperty) -> Result<(), ShaderPackError> {
        let mut vals = Vec::new();
        for t in prop.value.split_whitespace() {
            vals.push(prop.field(t, "bad scale value")?);
        }
        if vals.is_empty() || vals.len() > 2 {
            return Err(malformed_props(SHADERS_PROPERTIES, prop.line, "scale needs 1-2 values"));
        }
        out.pass_scales.insert(pass.to_owned(), vals);
        Ok(())
    }

    /// `flip.<pass>.<buffer> = <bool>`.
    fn apply_flip(out: &mut Self, rest: &str, prop: &RawProperty) -> Result<(), ShaderPackError> {
        let (pass, buf) = rest
            .split_once('.')
            .ok_or_else(|| malformed_props(SHADERS_PROPERTIES, prop.line, "flip needs <pass>.<buf>"))?;
        let flip = prop.flag(&prop.value, "bad flip value")?;
        out.flips.push((pass.to_owned(), buf.to_owned(), flip));
        Ok(())
    }

    /// `alphaTest.<pass> = off|always|never|<func> <threshold>|...`.
    fn apply_alpha_test(out: &mut Self, pass: &str, prop: &RawProperty) -> Result<(), ShaderPackError> {
        let toks: Vec<&str> = prop.value.split_whitespace().collect();
        let test = match toks.first().map(|t| t.to_ascii_lowercase()) {
            Some(t) if t == "off" || t == "false" => AlphaTest::Off,
            Some(t) if t == "always" || t == "on" || t == "true" => AlphaTest::Always,
            Some(t) if t == "never" => AlphaTest::Never,
            Some(t)
                if matches!(
                    t.as_str(),
                    "greater" | "less" | "equal" | "notequal" | "gequal" | "lequal"
                ) && toks.len() == 2 =>
            {
                let value = prop.field(toks[1], "bad alphaTest value")?;
                AlphaTest::Func { func: t, value }
            }
            _ => AlphaTest::Raw(prop.value.clone()),
        };
        out.alpha_tests.insert(pass.to_owned(), test);
        Ok(())
    }

    /// `blend.<pass>[.<buffer>] = <function tokens>`.
    fn apply_blend(out: &mut Self, rest: &str, prop: &RawProperty) {
        let (pass, buffer) = match rest.split_once('.') {
            Some((p, b)) => (p.to_owned(), b.to_owned()),
            None => (rest.to_owned(), String::new()),
        };
        out.blends.push(BlendDirective {
            pass,
            buffer,
            tokens: words(&prop.value),
        });
    }

    /// Shadow settings, option screens/sliders and `iris.features.*` — the
    /// keys that are not `<namespace>.<...>` directives.
    fn apply_plain_key(out: &mut Self, key: &str, prop: &RawProperty) -> Result<(), ShaderPackError> {
        match key {
            "shadow.enabled" => {
                out.shadow.enabled = Some(prop.flag(&prop.value, "bad shadow.enabled")?);
            }
            "shadowDistance" => {
                out.shadow.distance = Some(prop.field(&prop.value, "bad shadowDistance")?);
            }
            "shadowMapResolution" => {
                out.shadow.resolution = Some(prop.field(&prop.value, "bad shadowMapResolution")?);
            }
            "screen" => {
                out.screens.insert(String::new(), words(&prop.value));
            }
            "sliders" => {
                out.sliders = words(&prop.value);
            }
            "iris.features.required" => {
                out.required_features = prop.value.split_whitespace().map(IrisFeature::parse).collect();
            }
            "iris.features.optional" => {
                out.optional_features = prop.value.split_whitespace().map(IrisFeature::parse).collect();
            }
            _ => {
                if let Some(sub) = key.strip_prefix("screen.") {
                    out.screens.insert(sub.to_owned(), words(&prop.value));
                }
            }
        }
        Ok(())
    }

    /// Convenience: read and parse `shaders.properties` from a pack.
    pub fn load(source: &ShaderPackSource) -> Result<Option<Self>, ShaderPackError> {
        match source.read_text("shaders.properties") {
            Some(text) => {
                if text.len() as u64 > MAX_PROPERTIES_BYTES {
                    return Err(ShaderPackError::FileTooLarge {
                        path: "shaders.properties".to_owned(),
                        bytes: text.len() as u64,
                    });
                }
                Self::parse(&text).map(Some)
            }
            None => Ok(None),
        }
    }
}

// ---------------------------------------------------------------------------
// block/item/entity.properties material-ID maps
// ---------------------------------------------------------------------------

/// One block/item/entity specifier: a normalized `namespace:name` plus
/// optional `prop=value` constraints (`:prop=val` suffixes and `nbt.*` keys).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdMatcher {
    /// Normalized `namespace:name` (bare names become `minecraft:name`).
    pub name: String,
    /// Property constraints; a matcher applies when every constraint is
    /// satisfied by the queried state.
    pub properties: BTreeMap<String, String>,
}

/// Deterministic material-ID table built from `block.properties`,
/// `item.properties` or `entity.properties`.
///
/// Grammar: `block.<id> = <ns:name[:prop=val...]> <ns:name...>`, with `\`
/// line continuations handled by the shared `.properties` reader. Lookups
/// scan IDs ascending, so the lowest declared ID wins for a name matched by
/// several entries.
#[derive(Clone, Debug, Default)]
pub struct IdMap {
    /// `(id, matchers)` sorted by id then declaration order.
    entries: Vec<(u16, Vec<IdMatcher>)>,
}

impl IdMap {
    fn parse(text: &str, file: &str, prefix: &str) -> Result<Self, ShaderPackError> {
        let mut by_id: BTreeMap<u16, Vec<IdMatcher>> = BTreeMap::new();
        for prop in parse_properties(text, file)? {
            let Some(id_s) = prop.key.strip_prefix(prefix) else {
                continue;
            };
            let id: u16 = id_s
                .parse()
                .map_err(|_| malformed_props(file, prop.line, "bad numeric id key"))?;
            let matchers = by_id.entry(id).or_default();
            for spec in prop.value.split_whitespace() {
                matchers.push(parse_id_matcher(spec, file, prop.line)?);
            }
        }
        Ok(Self {
            entries: by_id.into_iter().collect(),
        })
    }

    /// Parse `block.properties`.
    pub fn from_block_properties(text: &str) -> Result<Self, ShaderPackError> {
        Self::parse(text, "block.properties", "block.")
    }

    /// Parse `item.properties`.
    pub fn from_item_properties(text: &str) -> Result<Self, ShaderPackError> {
        Self::parse(text, "item.properties", "item.")
    }

    /// Parse `entity.properties`.
    pub fn from_entity_properties(text: &str) -> Result<Self, ShaderPackError> {
        Self::parse(text, "entity.properties", "entity.")
    }

    /// Look up a `name` (`ns:name` or bare `name`, which becomes
    /// `minecraft:name`) with state `properties`. Returns the lowest ID whose
    /// matcher name equals `name` and whose property constraints are a subset
    /// of `properties` (a constraint-free matcher always fits).
    pub fn lookup(
        &self,
        name: &str,
        properties: &BTreeMap<String, String>,
    ) -> Option<u16> {
        let norm = normalize_resource_name(name);
        for (id, matchers) in &self.entries {
            for m in matchers {
                if m.name == norm
                    && m.properties
                        .iter()
                        .all(|(k, v)| properties.get(k) == Some(v))
                {
                    return Some(*id);
                }
            }
        }
        None
    }

    /// Look up by name only (no state properties).
    pub fn lookup_name(&self, name: &str) -> Option<u16> {
        self.lookup(name, &BTreeMap::new())
    }

    /// Iterate `(id, matchers)` in deterministic order.
    pub fn entries(&self) -> &[(u16, Vec<IdMatcher>)] {
        &self.entries
    }
}

/// `stone` -> `minecraft:stone`; `ns:name` stays.
fn normalize_resource_name(name: &str) -> String {
    if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    }
}

fn parse_id_matcher(spec: &str, file: &str, line: usize) -> Result<IdMatcher, ShaderPackError> {
    let bad_spec = || malformed_props(file, line, format!("bad block/item specifier {spec:?}"));
    let parts: Vec<&str> = spec.split(':').collect();
    // Name portion = parts before the first part containing '='.
    let name_len = parts
        .iter()
        .position(|p| p.contains('='))
        .unwrap_or(parts.len());
    let name_parts = &parts[..name_len];
    if name_parts.iter().any(|p| p.is_empty()) {
        return Err(bad_spec());
    }
    let name = match name_parts {
        [n] => format!("minecraft:{n}"),
        [ns, n] => format!("{ns}:{n}"),
        _ => return Err(bad_spec()),
    };
    let mut properties = BTreeMap::new();
    for p in &parts[name_len..] {
        let (k, v) = p
            .split_once('=')
            .ok_or_else(|| malformed_props(file, line, format!("bad property {p:?}")))?;
        properties.insert(k.to_owned(), v.to_owned());
    }
    Ok(IdMatcher { name, properties })
}

// ---------------------------------------------------------------------------
// #include preprocessor + directive extraction
// ---------------------------------------------------------------------------

/// A `#define` user option discovered in a shader source.
#[derive(Clone, Debug, PartialEq)]
pub struct ShaderOption {
    /// Option name.
    pub name: String,
    /// Value after the name (`#define FOG 0.5`), when present.
    pub value: Option<String>,
    /// `false` for `// #define FOG` (disabled but user-toggleable).
    pub enabled: bool,
}

/// Fully preprocessed shader translation unit plus extracted directives.
#[derive(Clone, Debug)]
pub struct PreprocessedShader {
    /// Canonical pack path this unit was compiled from.
    pub path: String,
    /// Source with all `#include`s expanded.
    pub source: String,
    /// `#version` number (e.g. `460`), when declared.
    pub glsl_version: Option<u32>,
    /// `#version` profile word (`core`, `compatibility`, ...).
    pub version_profile: Option<String>,
    /// `#define`/`// #define` options, by name (enabled wins over commented).
    pub defines: BTreeMap<String, ShaderOption>,
    /// Render-target token list from `/* RENDERTARGETS:... */` (preferred)
    /// or `/* DRAWBUFFERS:... */`.
    pub render_targets: Option<Vec<String>>,
    /// `const ivec3 workGroups = ivec3(x, y, z)`.
    pub work_groups: Option<[u32; 3]>,
    /// `const vec2 workGroupsRender = vec2(x, y)`.
    pub work_groups_render: Option<[f64; 2]>,
    /// Pack files that were `#include`d, sorted and deduplicated.
    pub included: Vec<String>,
}

/// Preprocess the shader at `path` (shader-root-relative, e.g.
/// `composite.fsh` or `world0/composite.fsh`): expand every `#include`
/// inside the pack root under [`MAX_INCLUDE_DEPTH`] with cycle detection and
/// a global expansion cap, then extract compiler directives.
///
/// `#include "file.glsl"` resolves against the including file's directory
/// first, then the shader root; `#include "/abs.glsl"` resolves from the
/// shader root. Any attempt to escape the root, any cycle, and any missing
/// file is a hard error.
pub fn preprocess_shader_source(
    source: &ShaderPackSource,
    path: &str,
) -> Result<PreprocessedShader, ShaderPackError> {
    validate_virtual_path(path)?;
    let mut state = PreprocessState {
        source,
        stack: Vec::new(),
        included: BTreeSet::new(),
        expansions: 0,
    };
    let text = state.expand(path, 0)?;
    let mut pp = extract_directives(&text);
    pp.path = path.to_owned();
    pp.source = text;
    pp.included = state.included.iter().cloned().collect();
    Ok(pp)
}

struct PreprocessState<'a> {
    source: &'a ShaderPackSource,
    stack: Vec<String>,
    included: BTreeSet<String>,
    expansions: usize,
}

impl<'a> PreprocessState<'a> {
    /// The file that pulled the current one in (`<entry>` at the root), used
    /// for `IncludeNotFound` diagnostics.
    fn including(&self) -> String {
        self.stack
            .last()
            .cloned()
            .unwrap_or_else(|| "<entry>".to_owned())
    }

    /// Expand `path` (canonical key) at `depth`; returns the expanded text.
    fn expand(&mut self, path: &str, depth: usize) -> Result<String, ShaderPackError> {
        if depth > MAX_INCLUDE_DEPTH {
            return Err(ShaderPackError::IncludeDepthExceeded {
                path: path.to_owned(),
            });
        }
        if self.stack.iter().any(|p| p == path) {
            return Err(ShaderPackError::IncludeCycle {
                path: path.to_owned(),
            });
        }
        let raw = self
            .source
            .read(path)
            .ok_or_else(|| ShaderPackError::IncludeNotFound {
                include: path.to_owned(),
                from: self.including(),
            })?;
        let text = String::from_utf8_lossy(raw).into_owned();
        let dir = dir_of(path);
        let commented = lines_in_block_comment(&text);
        self.stack.push(path.to_owned());
        let mut out = String::with_capacity(text.len());
        for (idx, line) in text.split('\n').enumerate() {
            let line_no = idx + 1;
            let include = if commented.get(idx).copied().unwrap_or(false) {
                None
            } else {
                parse_include_line(line)
            };
            match include {
                None => {
                    out.push_str(line);
                    out.push('\n');
                }
                Some(Ok(spec)) => {
                    self.expansions += 1;
                    if self.expansions > MAX_TOTAL_INCLUDES {
                        return Err(ShaderPackError::TooManyIncludes {
                            count: self.expansions,
                        });
                    }
                    let resolved = self.resolve(&dir, &spec)?;
                    out.push_str(&self.expand(&resolved, depth + 1)?);
                    if !out.ends_with('\n') {
                        out.push('\n');
                    }
                    self.included.insert(resolved);
                }
                Some(Err(reason)) => {
                    return Err(ShaderPackError::MalformedShader {
                        path: path.to_owned(),
                        line: line_no,
                        reason,
                    });
                }
            }
        }
        self.stack.pop();
        Ok(out)
    }

    /// Resolve an `#include` spec to a canonical key: `/x` from the shader
    /// root, `x` relative to the including file's dir then the root.
    fn resolve(&self, dir: &str, spec: &str) -> Result<String, ShaderPackError> {
        let from = self.including();
        let candidates: Vec<String> = if let Some(abs) = spec.strip_prefix('/') {
            vec![normalize_relative(abs)?]
        } else {
            let mut c = Vec::with_capacity(2);
            if !dir.is_empty() {
                if let Ok(joined) = normalize_relative(&format!("{dir}/{spec}")) {
                    c.push(joined);
                }
            }
            if let Ok(root) = normalize_relative(spec) {
                c.push(root);
            }
            c
        };
        for cand in &candidates {
            if self.source.contains(cand) {
                return Ok(cand.clone());
            }
        }
        // Reject traversal explicitly even when the file simply does not
        // exist, so escapes are always reported as unsafe.
        if spec.contains("..") {
            return Err(unsafe_path(spec));
        }
        Err(ShaderPackError::IncludeNotFound {
            include: spec.to_owned(),
            from,
        })
    }
}

/// Directory part of a virtual path (`a/b/c.fsh` -> `a/b`, `c.fsh` -> ``).
fn dir_of(path: &str) -> String {
    match path.rfind('/') {
        Some(i) => path[..i].to_owned(),
        None => String::new(),
    }
}

/// If `line` is an `#include` directive, return `Some(Ok(spec))` or
/// `Some(Err(reason))` for a malformed one. `None` for everything else.
fn parse_include_line(line: &str) -> Option<Result<String, String>> {
    let t = line.trim_start();
    let rest = t.strip_prefix('#')?.trim_start();
    let rest = rest.strip_prefix("include")?;
    // `include` must be a full token (not `includefoo`).
    if !rest.is_empty() && !rest.starts_with([' ', '\t', '"', '<']) {
        return None;
    }
    let rest = rest.trim_start();
    if let Some(r) = rest.strip_prefix('"') {
        match r.find('"') {
            Some(end) => {
                let spec = &r[..end];
                if r[end + 1..].trim().is_empty() {
                    Some(Ok(spec.to_owned()))
                } else {
                    Some(Err("trailing tokens after #include".to_owned()))
                }
            }
            None => Some(Err("unterminated #include string".to_owned())),
        }
    } else if rest.starts_with('<') {
        Some(Err("#include <...> is not supported".to_owned()))
    } else if rest.is_empty() {
        Some(Err("empty #include".to_owned()))
    } else {
        Some(Err("malformed #include".to_owned()))
    }
}

/// Lexical class of one emitted char.
#[derive(Clone, Copy, PartialEq)]
enum LexClass {
    /// Ordinary source text.
    Code,
    /// String-literal text, where comment markers are not special.
    Str,
    /// Second char of a string escape (never starts a new line).
    Escaped,
    /// Comment text, including the `//` and `/*` openers, but not a position
    /// inside an already-open block (so it cannot begin a comment line).
    Comment,
    /// Inside an already-open `/* */` block, its closing `*/` included.
    Block,
}

/// Walk `src`, reporting the [`LexClass`] of every char in order, and return
/// the class of the state left at end of input. Comment delimiters are
/// classed as part of the comment they open and the closing `*/` as part of
/// the block it closes, so a consumer can mask comments by offset.
fn scan_comments(src: &str, mut emit: impl FnMut(char, LexClass)) -> LexClass {
    let mut state = LexClass::Code;
    let mut chars = src.chars().peekable();
    while let Some(c) = chars.next() {
        match state {
            LexClass::Code => match c {
                '/' if chars.peek() == Some(&'/') => {
                    emit(c, LexClass::Comment);
                    emit(chars.next().unwrap_or('/'), LexClass::Comment);
                    state = LexClass::Comment;
                }
                '/' if chars.peek() == Some(&'*') => {
                    emit(c, LexClass::Comment);
                    emit(chars.next().unwrap_or('*'), LexClass::Comment);
                    state = LexClass::Block;
                }
                '"' => {
                    emit(c, LexClass::Str);
                    state = LexClass::Str;
                }
                _ => emit(c, LexClass::Code),
            },
            LexClass::Comment => {
                if c == '\n' {
                    emit(c, LexClass::Code);
                    state = LexClass::Code;
                } else {
                    emit(c, LexClass::Comment);
                }
            }
            LexClass::Block => {
                if c == '*' && chars.peek() == Some(&'/') {
                    emit(c, LexClass::Block);
                    emit(chars.next().unwrap_or('/'), LexClass::Block);
                    state = LexClass::Code;
                } else {
                    emit(c, LexClass::Block);
                }
            }
            _ => {
                emit(c, LexClass::Str);
                if c == '\\' {
                    if let Some(escaped) = chars.next() {
                        emit(escaped, LexClass::Escaped);
                    }
                } else if c == '"' {
                    state = LexClass::Code;
                }
            }
        }
    }
    state
}

/// For each `\n`-separated line, whether it starts inside a `/* */` block
/// comment. Lines inside a block comment cannot contain directives.
fn lines_in_block_comment(src: &str) -> Vec<bool> {
    let mut out = vec![false];
    let mut at_line_start = false;
    let end = scan_comments(src, |c, class| {
        if std::mem::take(&mut at_line_start) {
            out.push(class == LexClass::Block);
        }
        if c == '\n' && class != LexClass::Escaped {
            at_line_start = true;
        }
    });
    if at_line_start {
        out.push(end == LexClass::Block);
    }
    out
}

/// Remove `//` and `/* */` comments while preserving newlines (line numbers
/// stay stable for diagnostics). String literals are respected.
fn strip_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    scan_comments(src, |c, class| {
        let comment = matches!(class, LexClass::Comment | LexClass::Block);
        out.push(if comment && c != '\n' { ' ' } else { c });
    });
    out
}

/// Scan raw source for `/* DRAWBUFFERS:tokens */` / `/* RENDERTARGETS:tokens */`
/// markers. RENDERTARGETS wins when both exist.
fn extract_render_targets(src: &str) -> Option<Vec<String>> {
    let mut drawbuffers = None;
    let mut rendertargets = None;
    let mut rest = src;
    while let Some(start) = rest.find("/*") {
        let body_start = start + 2;
        let Some(end) = rest[body_start..].find("*/") else {
            break;
        };
        let body = &rest[body_start..body_start + end];
        let body = body.trim_start();
        for (marker, slot) in [
            ("RENDERTARGETS:", &mut rendertargets),
            ("DRAWBUFFERS:", &mut drawbuffers),
        ] {
            if slot.is_none() {
                *slot = body.strip_prefix(marker).map(parse_target_list);
            }
        }
        rest = &rest[body_start + end + 2..];
    }
    rendertargets.or(drawbuffers)
}

/// `0,1,2` -> ["0","1","2"]; `012` -> ["0","1","2"]. Tokens are alphanumeric.
fn parse_target_list(list: &str) -> Vec<String> {
    let list = list.trim();
    if list.contains(',') {
        list.split(',')
            .map(|t| t.trim())
            .filter(|t| !t.is_empty() && t.chars().all(|c| c.is_ascii_alphanumeric()))
            .map(str::to_owned)
            .collect()
    } else {
        list.chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_string())
            .collect()
    }
}

/// Split the argument list of a `const <ty> <name> = <ty>(...)` declaration
/// from comment-stripped source. `None` unless the marker, `=`, constructor
/// and parentheses all appear.
fn work_group_args<'a>(src: &'a str, marker: &str, ty: &str) -> Option<Vec<&'a str>> {
    let pos = src.find(marker)?;
    let after = src[pos + marker.len()..].trim_start();
    let after = after.strip_prefix('=')?.trim_start();
    let after = after.strip_prefix(ty)?.trim_start();
    let after = after.strip_prefix('(')?;
    let close = after.find(')')?;
    Some(after[..close].split(',').collect())
}

/// Parse `const ivec3 workGroups = ivec3(a, b, c)` from comment-stripped
/// source. Literal integers only; anything else yields `None`.
fn extract_work_groups(src: &str) -> Option<[u32; 3]> {
    let args = work_group_args(src, "const ivec3 workGroups", "ivec3")?;
    if args.len() != 3 {
        return None;
    }
    let mut out = [0u32; 3];
    for (slot, a) in out.iter_mut().zip(args.iter()) {
        let t = a.trim().trim_end_matches('u').trim_end_matches('U');
        *slot = t.parse::<u32>().ok()?;
    }
    Some(out)
}

/// Parse `const vec2 workGroupsRender = vec2(x, y)`.
fn extract_work_groups_render(src: &str) -> Option<[f64; 2]> {
    let args = work_group_args(src, "const vec2 workGroupsRender", "vec2")?;
    if args.len() != 2 {
        return None;
    }
    let x = args[0].trim().trim_end_matches(['f', 'F']).parse::<f64>().ok()?;
    let y = args[1].trim().trim_end_matches(['f', 'F']).parse::<f64>().ok()?;
    Some([x, y])
}

/// Parse the body of a `#define` directive into `(name, value)`. `None` when
/// the name is empty or not an identifier, so malformed defines are ignored
/// exactly like non-defines.
fn parse_define_body(body: &str) -> Option<(String, Option<String>)> {
    let mut toks = body.trim_start().splitn(2, char::is_whitespace);
    let name = toks.next().unwrap_or_default().trim();
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    let value = toks.next().map(|s| s.trim().to_owned());
    Some((name.to_owned(), value))
}

/// Extract `#version`, `#define` options and the geometry/workgroup
/// constants from expanded source. `raw` is the expanded source; comments
/// are stripped for directive parsing but `// #define` options are picked up
/// from the raw text.
fn extract_directives(raw: &str) -> PreprocessedShader {
    let stripped = strip_comments(raw);
    let mut glsl_version = None;
    let mut version_profile = None;
    let mut defines: BTreeMap<String, ShaderOption> = BTreeMap::new();
    for line in stripped.lines() {
        let t = line.trim_start();
        let Some(rest) = t.strip_prefix('#') else {
            continue;
        };
        let rest = rest.trim_start();
        if let Some(v) = rest.strip_prefix("version") {
            if glsl_version.is_none() {
                let mut toks = v.split_whitespace();
                if let Some(n) = toks.next().and_then(|t| t.parse::<u32>().ok()) {
                    glsl_version = Some(n);
                    version_profile = toks.next().map(str::to_owned);
                }
            }
        } else if let Some(v) = rest.strip_prefix("define") {
            if !v.is_empty() && !v.starts_with([' ', '\t']) {
                continue;
            }
            let Some((name, value)) = parse_define_body(v) else {
                continue;
            };
            defines.insert(
                name.clone(),
                ShaderOption { name, value, enabled: true },
            );
        }
    }
    // `// #define OPTION [value]` — disabled options still surface in the UI.
    for line in raw.lines() {
        let t = line.trim_start();
        let Some(rest) = t.strip_prefix("//") else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(rest) = rest.strip_prefix('#') else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(v) = rest.strip_prefix("define") else {
            continue;
        };
        if !v.is_empty() && !v.starts_with([' ', '\t']) {
            continue;
        }
        let Some((name, value)) = parse_define_body(v) else {
            continue;
        };
        if defines.contains_key(&name) {
            continue;
        }
        defines.insert(
            name.clone(),
            ShaderOption { name, value, enabled: false },
        );
    }
    PreprocessedShader {
        path: String::new(),
        source: String::new(),
        glsl_version,
        version_profile,
        defines,
        render_targets: extract_render_targets(raw),
        work_groups: extract_work_groups(&stripped),
        work_groups_render: extract_work_groups_render(&stripped),
        included: Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// Pipeline planner + capability validation
// ---------------------------------------------------------------------------

/// GLSL shader stage kinds recognized in program filenames.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ShaderKind {
    /// `.vsh`
    Vertex,
    /// `.tcs`
    TessControl,
    /// `.tes`
    TessEval,
    /// `.gsh`
    Geometry,
    /// `.fsh`
    Fragment,
    /// `.csh`
    Compute,
}

impl ShaderKind {
    fn from_extension(ext: &str) -> Option<Self> {
        Some(match ext {
            "vsh" => Self::Vertex,
            "tcs" => Self::TessControl,
            "tes" => Self::TessEval,
            "gsh" => Self::Geometry,
            "fsh" => Self::Fragment,
            "csh" => Self::Compute,
            _ => return None,
        })
    }
}

/// Render pipeline stages in Iris 1.7+ execution order.
///
/// `DistantHorizons` `dh_*` programs render after the vanilla gbuffers and
/// before the deferred/composite chain (the DH pass draws into the main
/// framebuffer the composite passes then process).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PipelineStage {
    /// `begin*.csh` — frame setup compute.
    Begin,
    /// `shadow*` (shadow-map render) then `shadowcomp*` passes.
    Shadow,
    /// `prepare*` passes.
    Prepare,
    /// `gbuffers_*` geometry passes.
    Gbuffers,
    /// `dh_*` DistantHorizons terrain/water passes.
    DistantHorizons,
    /// `deferred*` full-screen passes.
    Deferred,
    /// `composite*` full-screen passes.
    Composite,
    /// `final` full-screen pass.
    Final,
}

impl PipelineStage {
    /// All stages in execution order.
    pub const ALL: [PipelineStage; 8] = [
        Self::Begin,
        Self::Shadow,
        Self::Prepare,
        Self::Gbuffers,
        Self::DistantHorizons,
        Self::Deferred,
        Self::Composite,
        Self::Final,
    ];
}

/// How a pass executes on the GPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PassKind {
    /// `.csh` compute dispatch.
    Compute,
    /// vertex + fragment (+optional geometry/tessellation) draw.
    Graphics,
}

/// Which dimension's `world<N>` subdirectory to read programs from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackDimension {
    /// `world0` — the Overworld.
    Overworld,
    /// `world-1` — the Nether.
    Nether,
    /// `world1` — the End.
    End,
    /// `world<N>` — any other Iris dimension id.
    Custom(i32),
}

impl PackDimension {
    /// Directory name inside the pack (`world0`, `world-1`, ...).
    pub fn dir_name(self) -> String {
        match self {
            Self::Overworld => "world0".to_owned(),
            Self::Nether => "world-1".to_owned(),
            Self::End => "world1".to_owned(),
            Self::Custom(n) => format!("world{n}"),
        }
    }
}

/// One ordered render pass (a program name plus its shader stages).
#[derive(Clone, Debug)]
pub struct ShaderPass {
    /// Program name (`gbuffers_terrain`, `composite1`, `begin`, `final`, ...).
    pub name: String,
    /// Pipeline stage this pass belongs to.
    pub stage: PipelineStage,
    /// Compute or graphics.
    pub kind: PassKind,
    /// Preprocessed shader units by stage kind.
    pub shaders: BTreeMap<ShaderKind, PreprocessedShader>,
    /// Render-target list from the fragment/compute shader's
    /// `RENDERTARGETS`/`DRAWBUFFERS` marker.
    pub render_targets: Option<Vec<String>>,
    /// Compute workgroup counts from `const ivec3 workGroups`.
    pub work_groups: Option<[u32; 3]>,
}

/// Report produced by [`plan_shader_pipeline`] describing whether the GPU
/// capability profile can run the pack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShaderCompatibilityReport {
    /// Every requirement is satisfied.
    Compatible,
    /// One or more requirements are unmet; `missing` lists human-readable
    /// reasons in deterministic order.
    MissingCapabilities {
        /// Reason strings (e.g. `compute shaders required by begin.csh`,
        /// `unknown Iris feature: FOO`).
        missing: Vec<String>,
    },
}

impl ShaderCompatibilityReport {
    /// Whether the pack can run on this GPU profile.
    pub fn is_compatible(&self) -> bool {
        matches!(self, Self::Compatible)
    }

    /// Reason strings, or empty when compatible.
    pub fn missing(&self) -> &[String] {
        match self {
            Self::Compatible => &[],
            Self::MissingCapabilities { missing } => missing,
        }
    }
}

/// GPU capability profile the pack is validated against.
#[derive(Clone, Debug, PartialEq)]
pub struct GpuShaderCaps {
    /// Maximum GLSL `#version` the backend accepts (e.g. `460`, `410`).
    pub max_glsl_version: u32,
    /// Compute dispatch support (`supports_compute`).
    pub supports_compute: bool,
    /// Shader storage buffer (`bufferObject.*`) support.
    pub supports_ssbo: bool,
    /// `image.*` custom image unit support.
    pub supports_custom_images: bool,
    /// Largest single `bufferObject` byte size.
    pub max_ssbo_bytes: u64,
    /// Largest `RENDERTARGETS`/`DRAWBUFFERS` list length.
    pub max_color_attachments: u32,
}

impl GpuShaderCaps {
    /// Vulkan/wgpu-class backend: GLSL 4.60, compute + SSBO + custom images,
    /// 128 MiB storage buffers, 8 color attachments.
    pub fn modern_compute() -> Self {
        Self::compute_ssbo()
    }

    /// Canonical compute-class profile every compute/SSBO pack is measured
    /// against: GLSL 4.60, compute dispatches, shader storage buffers, custom
    /// (`image.*`) units, 128 MiB storage buffers and 8 color attachments.
    pub fn compute_ssbo() -> Self {
        Self {
            max_glsl_version: 460,
            supports_compute: true,
            supports_ssbo: true,
            supports_custom_images: true,
            max_ssbo_bytes: 128 * 1024 * 1024,
            max_color_attachments: 8,
        }
    }

    /// Legacy OpenGL 4.1-class low-spec profile: GLSL 4.10, no compute, no
    /// SSBO, no custom images — packs requiring those fail closed.
    pub fn legacy_opengl() -> Self {
        Self {
            max_glsl_version: 410,
            supports_compute: false,
            supports_ssbo: false,
            supports_custom_images: false,
            max_ssbo_bytes: 0,
            max_color_attachments: 4,
        }
    }
}

/// A fully-planned shaderpack: ordered passes, parsed properties, material
/// ID maps, uniform/buffer requirements, pack family classification, and
/// the GPU compatibility verdict.
#[derive(Clone, Debug)]
pub struct ShaderPipelinePlan {
    /// Dimension the plan was built for.
    pub dimension: PackDimension,
    /// Broad shaderpack architecture family detected from passes and properties.
    pub family: ShaderPackFamily,
    /// Passes in execution order (stage, then program order).
    pub passes: Vec<ShaderPass>,
    /// Parsed `shaders.properties`, when present.
    pub properties: Option<ShaderProperties>,
    /// `block.properties` material IDs.
    pub block_ids: Option<IdMap>,
    /// `item.properties` material IDs.
    pub item_ids: Option<IdMap>,
    /// `entity.properties` material IDs.
    pub entity_ids: Option<IdMap>,
    /// Uniform, buffer, dual-hand lighting and DistantHorizons LOD requirements
    /// discovered across all preprocessed passes.
    pub uniforms: ShaderUniformRequirements,
    /// Canonical Iris uniform/sampler bind-group layout plus the GLSL-to-wgpu
    /// compatibility classification of every program.
    pub iris: IrisBridgePlan,
    /// Compatibility verdict against the supplied caps.
    pub compatibility: ShaderCompatibilityReport,
}

impl ShaderPipelinePlan {
    /// Passes belonging to `stage`, in order.
    pub fn passes_in_stage(
        &self,
        stage: PipelineStage,
    ) -> impl Iterator<Item = &ShaderPass> {
        self.passes.iter().filter(move |p| p.stage == stage)
    }

    /// Stages that contain at least one pass, in execution order.
    pub fn stages(&self) -> Vec<PipelineStage> {
        self.passes
            .iter()
            .map(|p| p.stage)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    /// Whether the plan is compatible with the GPU profile it was checked
    /// against.
    pub fn is_compatible(&self) -> bool {
        self.compatibility.is_compatible()
    }

    /// Whether this pack defines any DistantHorizons/LOD passes
    /// (`dh_terrain`, `dh_water`, `dh_shadow`, ...).
    pub fn has_dh_lod_passes(&self) -> bool {
        self.passes.iter().any(|p| p.name.starts_with("dh_"))
    }

    /// How the pack's GLSL reaches wgpu: plain graphics pipelines,
    /// compute/SSBO pipelines, or an unsupported construct.
    pub fn iris_route(&self) -> IrisWgslRoute {
        self.iris.route
    }

    /// The bridge plan of the program named `name`, when the pack defines it.
    pub fn iris_program(&self, name: &str) -> Option<&IrisProgramBridge> {
        self.iris.program(name)
    }
}

/// Canonical OptiFine/Iris gbuffers program order: known programs sort here
/// first, unknown `gbuffers_*` names sort after, alphabetically.
const GBUFFERS_ORDER: &[&str] = &[
    "gbuffers_basic",
    "gbuffers_line",
    "gbuffers_textured",
    "gbuffers_textured_lit",
    "gbuffers_skybasic",
    "gbuffers_skytextured",
    "gbuffers_clouds",
    "gbuffers_terrain",
    "gbuffers_damagedblock",
    "gbuffers_block",
    "gbuffers_beaconbeam",
    "gbuffers_item",
    "gbuffers_entities",
    "gbuffers_entities_glowing",
    "gbuffers_armor_glint",
    "gbuffers_spidereyes",
    "gbuffers_hand",
    "gbuffers_weather",
    "gbuffers_particles",
    "gbuffers_lightning",
    "gbuffers_hand_water",
    "gbuffers_water",
];

/// `name` == `prefix` or `name` == `prefix` + decimal digits.
fn prefixed_digits(name: &str, prefix: &str) -> bool {
    name == prefix
        || name
            .strip_prefix(prefix)
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
}

/// Map a program basename to a pipeline stage.
fn program_stage(name: &str) -> Option<PipelineStage> {
    if name == "final" {
        Some(PipelineStage::Final)
    } else if prefixed_digits(name, "composite") {
        Some(PipelineStage::Composite)
    } else if prefixed_digits(name, "deferred") {
        Some(PipelineStage::Deferred)
    } else if prefixed_digits(name, "prepare") {
        Some(PipelineStage::Prepare)
    } else if prefixed_digits(name, "begin") {
        Some(PipelineStage::Begin)
    } else if prefixed_digits(name, "shadowcomp")
        || prefixed_digits(name, "shadow")
        || name == "dh_shadow"
    {
        Some(PipelineStage::Shadow)
    } else if name.starts_with("gbuffers_") {
        Some(PipelineStage::Gbuffers)
    } else if name.starts_with("dh_") {
        Some(PipelineStage::DistantHorizons)
    } else {
        None
    }
}

/// Sort key within a stage: shadow-map programs (`shadow*` -> `dh_shadow` ->
/// `shadowcomp*`), known gbuffers programs in canonical order, `dh_terrain`
/// before `dh_water`, numbered suffixes numerically, then by name.
fn pass_sort_key(pass_name: &str, stage: PipelineStage) -> (u32, u32) {
    let group = match (stage, pass_name) {
        (PipelineStage::Shadow, "dh_shadow") => 1,
        (PipelineStage::Shadow, name) if name.starts_with("shadowcomp") => 2,
        _ => 0,
    };
    let order = if stage == PipelineStage::Gbuffers {
        GBUFFERS_ORDER
            .iter()
            .position(|&n| n == pass_name)
            .map(|i| i as u32)
            .unwrap_or(u32::MAX)
    } else if stage == PipelineStage::DistantHorizons {
        match pass_name {
            "dh_terrain" => 0,
            "dh_water" => 1,
            _ => u32::MAX,
        }
    } else {
        u32::MAX
    };
    (group, order)
}

/// Discover every program, order the stages, preprocess every shader file
/// and validate the result plus `iris.features.required` against `caps`.
///
/// Files inside `world<dim>/` override same-named root files for the chosen
/// `dimension`; `shaders.properties` and the `*.properties` ID maps are read
/// from the shader root only.
pub fn plan_shader_pipeline(
    source: &ShaderPackSource,
    dimension: PackDimension,
    caps: &GpuShaderCaps,
) -> Result<ShaderPipelinePlan, ShaderPackError> {
    plan_shader_pipeline_with_options(
        source,
        dimension,
        caps,
        &ShaderOptionOverrides::default(),
    )
}

/// Discovered shaders for one program: its pipeline stage plus the file that
/// provides each shader stage kind.
type ProgramFiles = (PipelineStage, BTreeMap<ShaderKind, String>);

/// Map every program basename visible to `dim_dir` onto its stage and shader
/// files. Root-level programs are always included; same-named files inside
/// `world<dim>/` replace them.
fn discover_programs(source: &ShaderPackSource, dim_dir: &str) -> BTreeMap<String, ProgramFiles> {
    let mut programs: BTreeMap<String, ProgramFiles> = BTreeMap::new();
    for path in source.list() {
        let name = match path.rsplit_once('/') {
            Some((dir, file)) if dir == dim_dir => file,
            Some(_) => continue,
            None => path,
        };
        let Some((base, ext)) = name.rsplit_once('.') else {
            continue;
        };
        let Some(kind) = ShaderKind::from_extension(ext) else {
            continue;
        };
        let Some(stage) = program_stage(base) else {
            continue;
        };
        programs
            .entry(base.to_owned())
            .or_insert_with(|| (stage, BTreeMap::new()))
            .1
            .insert(kind, path.to_owned());
    }
    programs
}

/// Validate that `files` forms a complete program: a compute program is a
/// lone `.csh`, a graphics program has both `.vsh` and `.fsh`.
fn check_program_shape(
    name: &str,
    files: &BTreeMap<ShaderKind, String>,
) -> Result<(), ShaderPackError> {
    let incomplete = |reason: &str| ShaderPackError::IncompleteProgram {
        name: name.to_owned(),
        reason: reason.to_owned(),
    };
    let has_compute = files.contains_key(&ShaderKind::Compute);
    let has_graphics = files
        .keys()
        .any(|k| matches!(k, ShaderKind::Vertex | ShaderKind::Fragment));
    if has_compute && files.len() > 1 {
        return Err(incomplete("compute program mixes .csh with graphics stages"));
    }
    let complete = files.contains_key(&ShaderKind::Vertex)
        && files.contains_key(&ShaderKind::Fragment);
    if has_graphics && !complete {
        return Err(incomplete("graphics program needs both .vsh and .fsh"));
    }
    Ok(())
}

/// Preprocess every shader file of every program and assemble the passes
/// (the caller orders them).
fn build_passes(
    source: &ShaderPackSource,
    programs: BTreeMap<String, ProgramFiles>,
    overrides: &BTreeMap<String, Option<String>>,
) -> Result<Vec<ShaderPass>, ShaderPackError> {
    let mut passes = Vec::with_capacity(programs.len());
    for (name, (stage, files)) in programs {
        check_program_shape(&name, &files)?;
        let mut shaders = BTreeMap::new();
        for (kind, path) in &files {
            let mut pp = preprocess_shader_source(source, path)?;
            if !overrides.is_empty() {
                apply_option_overrides_to_unit(&mut pp, overrides);
            }
            shaders.insert(*kind, pp);
        }
        let render_targets = shaders
            .get(&ShaderKind::Fragment)
            .or_else(|| shaders.get(&ShaderKind::Compute))
            .and_then(|s| s.render_targets.clone());
        let work_groups = shaders
            .get(&ShaderKind::Compute)
            .and_then(|s| s.work_groups);
        let kind = if files.contains_key(&ShaderKind::Compute) {
            PassKind::Compute
        } else {
            PassKind::Graphics
        };
        passes.push(ShaderPass {
            name,
            stage,
            kind,
            shaders,
            render_targets,
            work_groups,
        });
    }
    Ok(passes)
}

/// Like [`plan_shader_pipeline`], additionally applying a named
/// `profile.<NAME>` (from `shaders.properties`) and explicit per-option
/// overrides to every `#define`/`// #define` option in the preprocessed
/// shader sources before capability and uniform inspection.
pub fn plan_shader_pipeline_with_options(
    source: &ShaderPackSource,
    dimension: PackDimension,
    caps: &GpuShaderCaps,
    overrides: &ShaderOptionOverrides,
) -> Result<ShaderPipelinePlan, ShaderPackError> {
    // --- pack-level properties first so profile.<NAME> can drive options --
    let properties = ShaderProperties::load(source)?;
    let resolved_overrides = resolve_option_overrides(properties.as_ref(), overrides);

    // --- discover, preprocess and order every program ---------------------
    let programs = discover_programs(source, &dimension.dir_name());
    if programs.is_empty() {
        return Err(ShaderPackError::EmptyPack);
    }
    let mut passes = build_passes(source, programs, &resolved_overrides)?;
    // --- deterministic ordering ------------------------------------------
    passes.sort_by(|a, b| {
        a.stage
            .cmp(&b.stage)
            .then_with(|| pass_sort_key(&a.name, a.stage).cmp(&pass_sort_key(&b.name, b.stage)))
            .then_with(|| program_num(&a.name).cmp(&program_num(&b.name)))
            .then_with(|| a.name.cmp(&b.name))
    });
    let load_map = |file: &str, f: fn(&str) -> Result<IdMap, ShaderPackError>| {
        match source.read_text(file) {
            Some(t) => f(&t).map(Some),
            None => Ok(None),
        }
    };
    let block_ids = load_map("block.properties", IdMap::from_block_properties)?;
    let item_ids = load_map("item.properties", IdMap::from_item_properties)?;
    let entity_ids = load_map("entity.properties", IdMap::from_entity_properties)?;
    let uniforms = analyze_uniform_requirements(&passes);
    let family = classify_pack_family(&passes, properties.as_ref(), &uniforms);
    let iris = plan_iris_bridge(&passes, &resolved_overrides);
    // The GPU verdict owns both the declared feature/caps checks and the
    // per-program GLSL compatibility classification, so a pack that names an
    // untranslatable construct fails closed instead of breaking at pipeline
    // creation time.
    let mut missing = validate_capabilities(&passes, properties.as_ref(), caps)
        .missing()
        .to_vec();
    missing.extend(iris.missing(caps));
    let compatibility = report_from_missing(missing);
    Ok(ShaderPipelinePlan {
        dimension,
        family,
        passes,
        properties,
        block_ids,
        item_ids,
        entity_ids,
        uniforms,
        iris,
        compatibility,
    })
}

/// Trailing digits of a numbered program name (`composite12` -> 12).
fn program_num(name: &str) -> u32 {
    name.rsplit(|c: char| !c.is_ascii_digit())
        .next()
        .and_then(|digits| digits.parse().ok())
        .unwrap_or(0)
}

/// Deterministic compatibility verdict from the accumulated reasons.
fn report_from_missing(mut missing: Vec<String>) -> ShaderCompatibilityReport {
    missing.sort();
    missing.dedup();
    if missing.is_empty() {
        ShaderCompatibilityReport::Compatible
    } else {
        ShaderCompatibilityReport::MissingCapabilities { missing }
    }
}

/// Record a color-attachment list that exceeds the profile's limit.
fn check_color_attachments(
    pass: &str,
    count: usize,
    caps: &GpuShaderCaps,
    missing: &mut Vec<String>,
) {
    if count as u32 > caps.max_color_attachments {
        missing.push(format!(
            "{pass}: {count} color attachments required (max {})",
            caps.max_color_attachments
        ));
    }
}

/// Validate passes + declared properties + required features against caps.
fn validate_capabilities(
    passes: &[ShaderPass],
    properties: Option<&ShaderProperties>,
    caps: &GpuShaderCaps,
) -> ShaderCompatibilityReport {
    let mut missing = Vec::new();
    let mut need_compute = false;
    let mut need_ssbo = false;
    let mut need_images = false;
    if let Some(props) = properties {
        for feat in &props.required_features {
            match feat {
                IrisFeature::ComputeShaders => need_compute = true,
                IrisFeature::Ssbo => need_ssbo = true,
                IrisFeature::CustomImages => need_images = true,
                // Engine-side features this renderer implements; they impose
                // no GPU capability beyond what the passes already require.
                IrisFeature::EntityTranslucent
                | IrisFeature::SeparateHardwareSamplers
                | IrisFeature::PerBufferBlending => {}
                IrisFeature::Unknown(name) => {
                    missing.push(format!("unknown Iris feature required: {name}"));
                }
            }
        }
        for spec in props.ssbos.values() {
            need_ssbo = true;
            if spec.byte_size > caps.max_ssbo_bytes {
                missing.push(format!(
                    "bufferObject.{} needs {} bytes (limit {})",
                    spec.binding, spec.byte_size, caps.max_ssbo_bytes
                ));
            }
        }
        if !props.images.is_empty() {
            need_images = true;
        }
    }
    for pass in passes {
        if pass.kind == PassKind::Compute {
            need_compute = true;
        }
        for shader in pass.shaders.values() {
            if let Some(v) = shader.glsl_version {
                if v > caps.max_glsl_version {
                    missing.push(format!(
                        "{}: GLSL {} required (max {})",
                        shader.path, v, caps.max_glsl_version
                    ));
                }
            }
        }
        if let Some(targets) = &pass.render_targets {
            check_color_attachments(&pass.name, targets.len(), caps, &mut missing);
        }
    }
    if need_compute && !caps.supports_compute {
        missing.push("compute shaders required".to_owned());
    }
    if need_ssbo && !caps.supports_ssbo {
        missing.push("shader storage buffers (SSBO) required".to_owned());
    }
    if need_images && !caps.supports_custom_images {
        missing.push("custom image units required".to_owned());
    }
    report_from_missing(missing)
}

// ---------------------------------------------------------------------------
// Broad pack family classification, uniform analysis & lang/*.lang UI strings
// ---------------------------------------------------------------------------

/// High-level shaderpack family inferred from passes, GLSL versions, and
/// pack manifest. Used for diagnostics and pipeline routing — never restricts
/// a pack by brand name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShaderPackFamily {
    /// Classic OptiFine-style pack (GLSL 120..330, `gbuffers_*`/`composite*`/
    /// `final`, `colortex`/`depthtex`/`shadowtex`, `DRAWBUFFERS`, no compute,
    /// no SSBO, no custom images).
    ClassicOptiFine,
    /// Next-gen Iris 1.7..1.11+ pack (GLSL 430..460, `.csh` compute passes,
    /// `bufferObject.*` SSBOs, `image.*` custom images, `begin`/`shadowcomp`/
    /// `prepare`/`deferred`, or `RENDERTARGETS`).
    IrisModern,
    /// OptiFine/Iris pack that additionally supplies DistantHorizons LOD
    /// passes (`dh_terrain`, `dh_water`, `dh_shadow`) for native Megu LOD
    /// integration.
    DistantHorizonsHybrid,
    /// Megu native WGSL pack (`megu-shader.toml` + `.wgsl` modules) with zero
    /// GLSL translation overhead on Vulkan/Metal/DX12.
    MeguNativeWgsl,
}

impl ShaderPackFamily {
    /// Stable lowercase identifier for logs and JSON reports.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ClassicOptiFine => "classic-optifine",
            Self::IrisModern => "iris-modern",
            Self::DistantHorizonsHybrid => "distant-horizons-hybrid",
            Self::MeguNativeWgsl => "megu-native-wgsl",
        }
    }
}

/// Standard uniform, attachment, dual-hand lighting and LOD inputs referenced
/// across a shaderpack's preprocessed passes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShaderUniformRequirements {
    /// Referenced color attachments (`colortex0`..`colortex15`, normalized
    /// from legacy `gcolor`/`gdepth`/`gnormal`/`composite`/`gaux1..4` aliases).
    pub color_attachments: BTreeSet<u8>,
    /// Referenced depth attachments (`depthtex0`..`depthtex2`).
    pub depth_attachments: BTreeSet<u8>,
    /// Referenced shadow depth maps (`shadowtex0`, `shadowtex1`, `shadow`).
    pub shadow_depth_attachments: BTreeSet<u8>,
    /// Referenced shadow color buffers (`shadowcolor0`, `shadowcolor1`).
    pub shadow_color_attachments: BTreeSet<u8>,
    /// Whether any pass reads main-hand held light (`heldItemId` /
    /// `heldBlockLightValue`).
    pub uses_main_hand_light: bool,
    /// Whether any pass reads off-hand held light (`heldItemId2` /
    /// `heldBlockLightValue2`).
    pub uses_off_hand_light: bool,
    /// Whether any pass reads DistantHorizons/LOD uniforms (`dhDepthTex0/1`,
    /// `dhRenderDistance`, `dhNearPlane`, `dhFarPlane`) or defines a `dh_*`
    /// program.
    pub uses_dh_lod: bool,
    /// Highest GLSL `#version` observed across all passes (`None` if undeclared).
    pub max_glsl_version: Option<u32>,
    /// Lowest GLSL `#version` observed across all passes (`None` if undeclared).
    pub min_glsl_version: Option<u32>,
}

impl ShaderUniformRequirements {
    /// True when the pack uses both main-hand and off-hand dynamic light
    /// uniforms (Iris 1.7+ dual-hand lighting).
    pub const fn uses_dual_hand_light(&self) -> bool {
        self.uses_main_hand_light && self.uses_off_hand_light
    }
}

/// Whether `src` references `ident` as a whole GLSL identifier (so `gcolor`
/// does not match inside `gcolor2`).
fn contains_ident(src: &str, ident: &str) -> bool {
    !ident.is_empty()
        && src
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .any(|tok| tok == ident)
}

/// Insert the index of every `prefix<idx>` identifier referenced in `src`.
fn collect_ident_indices(
    src: &str,
    prefix: &str,
    range: std::ops::RangeInclusive<u8>,
    out: &mut BTreeSet<u8>,
) {
    for idx in range {
        if contains_ident(src, &format!("{prefix}{idx}")) {
            out.insert(idx);
        }
    }
}

fn analyze_uniform_requirements(passes: &[ShaderPass]) -> ShaderUniformRequirements {
    const LEGACY_COLOR_ALIASES: &[(&str, u8)] = &[
        ("gcolor", 0),
        ("gdepth", 1),
        ("gnormal", 2),
        ("composite", 3),
        ("gaux1", 4),
        ("gaux2", 5),
        ("gaux3", 6),
        ("gaux4", 7),
    ];
    const MAIN_HAND_LIGHT: &[&str] = &["heldItemId", "heldBlockLightValue"];
    const OFF_HAND_LIGHT: &[&str] = &["heldItemId2", "heldBlockLightValue2"];
    const DH_LOD_IDENTS: &[&str] = &[
        "dhDepthTex0",
        "dhDepthTex1",
        "dhRenderDistance",
        "dhNearPlane",
        "dhFarPlane",
    ];
    let mut req = ShaderUniformRequirements::default();
    for pass in passes {
        if pass.name.starts_with("dh_") {
            req.uses_dh_lod = true;
        }
        for shader in pass.shaders.values() {
            if let Some(v) = shader.glsl_version {
                req.max_glsl_version = Some(req.max_glsl_version.map_or(v, |m| m.max(v)));
                req.min_glsl_version = Some(req.min_glsl_version.map_or(v, |m| m.min(v)));
            }
            let s = shader.source.as_str();
            collect_ident_indices(s, "colortex", 0..=15, &mut req.color_attachments);
            for &(alias, idx) in LEGACY_COLOR_ALIASES {
                if contains_ident(s, alias) {
                    req.color_attachments.insert(idx);
                }
            }
            collect_ident_indices(s, "depthtex", 0..=2, &mut req.depth_attachments);
            collect_ident_indices(s, "shadowtex", 0..=1, &mut req.shadow_depth_attachments);
            collect_ident_indices(s, "shadowcolor", 0..=1, &mut req.shadow_color_attachments);
            if contains_ident(s, "shadow") && contains_ident(s, "sampler2D") {
                req.shadow_depth_attachments.insert(0);
            }
            if MAIN_HAND_LIGHT.iter().any(|id| contains_ident(s, id)) {
                req.uses_main_hand_light = true;
            }
            if OFF_HAND_LIGHT.iter().any(|id| contains_ident(s, id)) {
                req.uses_off_hand_light = true;
            }
            if DH_LOD_IDENTS.iter().any(|id| contains_ident(s, id)) {
                req.uses_dh_lod = true;
            }
        }
    }
    req
}

fn classify_pack_family(
    passes: &[ShaderPass],
    properties: Option<&ShaderProperties>,
    uniforms: &ShaderUniformRequirements,
) -> ShaderPackFamily {
    if passes.iter().any(|p| p.name.starts_with("dh_")) || uniforms.uses_dh_lod {
        return ShaderPackFamily::DistantHorizonsHybrid;
    }
    let has_modern_stage = passes.iter().any(|p| {
        p.kind == PassKind::Compute
            || matches!(p.stage, PipelineStage::Begin | PipelineStage::Prepare)
            || p.name.starts_with("shadowcomp")
    });
    let has_modern_props = properties.is_some_and(|p| {
        !p.ssbos.is_empty() || !p.images.is_empty() || !p.required_features.is_empty()
    });
    let has_modern_glsl = uniforms.max_glsl_version.is_some_and(|v| v >= 430);
    if has_modern_stage || has_modern_props || has_modern_glsl {
        ShaderPackFamily::IrisModern
    } else {
        ShaderPackFamily::ClassicOptiFine
    }
}

/// Option & profile overrides applied before shader preprocessing completes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShaderOptionOverrides {
    /// Optional `profile.<NAME>` from `shaders.properties` to activate first.
    pub profile: Option<String>,
    /// Explicit per-option overrides (`Some(val)` sets `#define NAME val`,
    /// `Some("")` sets `#define NAME`, `None` disables to `// #define NAME`).
    pub options: BTreeMap<String, Option<String>>,
}

fn resolve_option_overrides(
    props: Option<&ShaderProperties>,
    overrides: &ShaderOptionOverrides,
) -> BTreeMap<String, Option<String>> {
    let mut resolved = BTreeMap::new();
    if let (Some(props), Some(profile_name)) = (props, overrides.profile.as_deref()) {
        if let Some(profile) = props.profiles.get(profile_name) {
            for tok in &profile.tokens {
                if tok.starts_with("program:") {
                    continue;
                }
                if let Some(stripped) = tok.strip_prefix('!') {
                    if !stripped.is_empty() {
                        resolved.insert(stripped.to_owned(), None);
                    }
                } else if let Some((k, v)) = tok.split_once('=') {
                    resolved.insert(k.trim().to_owned(), Some(v.trim().to_owned()));
                } else if !tok.is_empty() {
                    resolved.insert(tok.clone(), Some(String::new()));
                }
            }
        }
    }
    for (k, v) in &overrides.options {
        resolved.insert(k.clone(), v.clone());
    }
    resolved
}

/// Split a `#define ...` or `// #define ...` line into `(commented, body)`,
/// where `body` is the text after the directive keyword. `None` for every
/// other line.
fn define_line(line: &str) -> Option<(bool, &str)> {
    let trimmed = line.trim_start();
    let (commented, rest) = match trimmed.strip_prefix("//") {
        Some(rest) => (true, rest.trim_start()),
        None => (false, trimmed),
    };
    let body = rest.strip_prefix('#')?.trim_start().strip_prefix("define")?;
    body.starts_with([' ', '\t']).then(|| (commented, body.trim_start()))
}

fn apply_option_overrides_to_unit(
    unit: &mut PreprocessedShader,
    overrides: &BTreeMap<String, Option<String>>,
) {
    let mut new_lines = Vec::new();
    let mut changed = false;
    for line in unit.source.split('\n') {
        let Some((was_commented, body)) = define_line(line) else {
            new_lines.push(line.to_owned());
            continue;
        };
        let name: String = body
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        let Some(override_val) = overrides.get(&name) else {
            new_lines.push(line.to_owned());
            continue;
        };
        changed = true;
        new_lines.push(match override_val {
            None => format!("// #define {name}"),
            Some(v) if v.is_empty() => format!("#define {name}"),
            Some(v) => format!("#define {name} {v}"),
        });
        let opt = unit.defines.entry(name.clone()).or_insert(ShaderOption {
            name: name.clone(),
            value: None,
            enabled: !was_commented,
        });
        match override_val {
            None => opt.enabled = false,
            Some(v) => {
                opt.enabled = true;
                opt.value = if v.is_empty() { None } else { Some(v.clone()) };
            }
        }
    }
    if changed {
        unit.source = new_lines.join("\n");
    }
}

/// Parsed `lang/<locale>.lang` localization table for shaderpack option UIs
/// (`option.<NAME>`, `value.<NAME>.<VAL>`, `profile.<NAME>`, `screen.<NAME>`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShaderPackLang {
    /// Resolved locale tag (e.g. `ja_JP`, `en_US`), or `""` when empty.
    pub locale: String,
    /// `key -> localized text`, merged with `en_US` fallback when present.
    pub entries: BTreeMap<String, String>,
}

impl ShaderPackLang {
    /// Parse a single `.lang` file (`key=value` lines, `#` comments).
    pub fn parse(locale: impl Into<String>, text: &str) -> Self {
        let mut entries = BTreeMap::new();
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                let key = k.trim();
                if !key.is_empty() {
                    entries.insert(key.to_owned(), v.trim().to_owned());
                }
            }
        }
        Self {
            locale: locale.into(),
            entries,
        }
    }

    /// Look up `key`, falling back to `default` when it has no translation.
    fn resolved<'a>(&'a self, key: String, default: &'a str) -> &'a str {
        self.entries.get(&key).map(String::as_str).unwrap_or(default)
    }

    /// Look up the localized display name for an option, falling back to `name`.
    pub fn option_label<'a>(&'a self, name: &'a str) -> &'a str {
        self.resolved(format!("option.{name}"), name)
    }

    /// Look up the localized tooltip/comment for an option, if present.
    pub fn option_comment(&self, name: &str) -> Option<&str> {
        self.entries.get(&format!("option.{name}.comment")).map(String::as_str)
    }

    /// Look up a localized option value label (`value.<OPTION>.<VAL>`),
    /// falling back to `val`.
    pub fn value_label<'a>(&'a self, option: &str, val: &'a str) -> &'a str {
        self.resolved(format!("value.{option}.{val}"), val)
    }

    /// Look up a localized profile name (`profile.<NAME>`), falling back to `name`.
    pub fn profile_label<'a>(&'a self, name: &'a str) -> &'a str {
        self.resolved(format!("profile.{name}"), name)
    }

    /// Look up a localized screen title (`screen.<NAME>`), falling back to `name`.
    pub fn screen_label<'a>(&'a self, name: &'a str) -> &'a str {
        self.resolved(format!("screen.{name}"), name)
    }
}

/// The locale stem of a `lang/<locale>.lang` path, `None` for any other path.
fn lang_stem(path: &str) -> Option<&str> {
    let stem = path.strip_prefix("lang/")?.strip_suffix(".lang")?;
    (!stem.is_empty() && !stem.contains('/')).then_some(stem)
}

impl ShaderPackSource {
    /// Sorted list of locale names available under `lang/<locale>.lang`.
    pub fn available_locales(&self) -> Vec<String> {
        self.list()
            .filter_map(lang_stem)
            .map(str::to_owned)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    /// Load `lang/<locale>.lang` (case-insensitive locale match) layered over
    /// `lang/en_US.lang` so missing translations fall back cleanly to English
    /// and then to the raw key.
    pub fn load_lang(&self, locale: &str) -> ShaderPackLang {
        let find_file = |want: &str| -> Option<(String, String)> {
            for path in self.list() {
                if let Some(stem) = lang_stem(path) {
                    if stem.eq_ignore_ascii_case(want) {
                        if let Some(text) = self.read_text(path) {
                            return Some((stem.to_owned(), text));
                        }
                    }
                }
            }
            None
        };
        let mut merged = match find_file("en_US") {
            Some((loc, text)) => ShaderPackLang::parse(loc, &text),
            None => ShaderPackLang::default(),
        };
        if !locale.eq_ignore_ascii_case("en_US") {
            if let Some((loc, text)) = find_file(locale) {
                let overlay = ShaderPackLang::parse(loc.clone(), &text);
                merged.locale = loc;
                for (k, v) in overlay.entries {
                    merged.entries.insert(k, v);
                }
            }
        }
        merged
    }
}

// ---------------------------------------------------------------------------
// Megu Native WGSL Shaderpack (`megu-shader.toml` + `.wgsl` passes)
// ---------------------------------------------------------------------------

/// `MalformedProperties` for the `megu-shader.toml` manifest at `line`.
fn megu_bad(line: usize, reason: impl Into<String>) -> ShaderPackError {
    malformed_props(MEGU_WGSL_MANIFEST, line, reason)
}

/// Default manifest path inside a Megu native WGSL shaderpack.
pub const MEGU_WGSL_MANIFEST: &str = "megu-shader.toml";

/// One pass declared inside a Megu native WGSL shaderpack (`[pass.<name>]`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MeguWgslPass {
    /// Pass name (e.g. `terrain_opaque`, `lod_terrain`, `composite0`, `final`).
    pub name: String,
    /// Pipeline stage this pass executes in.
    pub stage: PipelineStage,
    /// Graphics or compute pass kind.
    pub kind: PassKind,
    /// Pack-relative `.wgsl` file path.
    pub file: String,
    /// Raw WGSL source text read from [`ShaderPackSource`].
    pub wgsl_source: String,
    /// Declared color attachment targets, if any.
    pub render_targets: Vec<String>,
    /// Compute workgroup dispatch count `[x, y, z]`, when `kind == Compute`.
    pub work_groups: Option<[u32; 3]>,
}

/// Loaded Megu native WGSL shaderpack — zero GLSL translation overhead on
/// Vulkan/Metal/DX12 backends, sharing the same bounded [`ShaderPackSource`]
/// loader and [`GpuShaderCaps`] validation as external OptiFine/Iris packs.
#[derive(Clone, Debug)]
pub struct MeguWgslPack {
    /// Human-readable pack display name.
    pub name: String,
    /// Pack author (optional).
    pub author: String,
    /// Pack version string (optional).
    pub version: String,
    /// Manifest API version (currently `1`).
    pub api_version: u32,
    /// Whether the pack explicitly requires GPU compute shaders.
    pub requires_compute: bool,
    /// Whether the pack explicitly requires SSBO storage buffers.
    pub requires_ssbo: bool,
    /// Whether the pack provides native Megu LOD shading passes.
    pub supports_lod: bool,
    /// Ordered WGSL passes.
    pub passes: Vec<MeguWgslPass>,
    /// GPU capability verdict against the supplied [`GpuShaderCaps`].
    pub compatibility: ShaderCompatibilityReport,
}

impl MeguWgslPack {
    /// Whether this WGSL pack can execute on the validated GPU capabilities.
    pub fn is_compatible(&self) -> bool {
        self.compatibility.is_compatible()
    }
}

fn parse_megu_stage(tok: &str) -> Option<PipelineStage> {
    match tok.trim().to_ascii_lowercase().as_str() {
        "begin" => Some(PipelineStage::Begin),
        "shadow" => Some(PipelineStage::Shadow),
        "prepare" => Some(PipelineStage::Prepare),
        "gbuffers" | "terrain" | "opaque" | "translucent" => Some(PipelineStage::Gbuffers),
        "lod" | "distant_horizons" | "dh" => Some(PipelineStage::DistantHorizons),
        "deferred" => Some(PipelineStage::Deferred),
        "composite" => Some(PipelineStage::Composite),
        "final" => Some(PipelineStage::Final),
        _ => None,
    }
}

fn unquote_toml_str(s: &str) -> String {
    let t = s.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        t[1..t.len() - 1].to_owned()
    } else {
        t.to_owned()
    }
}

/// Detect whether `source` is a Megu native WGSL pack (`megu-shader.toml`).
pub fn is_megu_wgsl_pack(source: &ShaderPackSource) -> bool {
    source.read(MEGU_WGSL_MANIFEST).is_some()
}

/// One `[pass.<name>]` section of a `megu-shader.toml` manifest, before its
/// WGSL file is read.
#[derive(Default)]
struct MeguRawPass {
    stage: Option<PipelineStage>,
    kind: Option<PassKind>,
    file: Option<String>,
    targets: Vec<String>,
    work_groups: Option<[u32; 3]>,
}

/// A parsed `megu-shader.toml`: pack metadata plus its raw pass sections.
#[derive(Default)]
struct MeguManifest {
    name: String,
    author: String,
    version: String,
    api_version: u32,
    requires_compute: bool,
    requires_ssbo: bool,
    supports_lod: bool,
    passes: BTreeMap<String, MeguRawPass>,
}

impl MeguManifest {
    /// Parse the manifest (a flat TOML subset: `[section]` headers and
    /// `key = value` lines, `#` comments).
    fn parse(text: &str) -> Result<Self, ShaderPackError> {
        let mut out = Self {
            name: "megu-wgsl-pack".to_owned(),
            version: "0.1.0".to_owned(),
            api_version: 1,
            ..Self::default()
        };
        let mut section = String::new();
        for (idx, raw_line) in text.lines().enumerate() {
            let line_no = idx + 1;
            let line = match raw_line.find('#') {
                Some(c) => raw_line[..c].trim(),
                None => raw_line.trim(),
            };
            if line.is_empty() {
                continue;
            }
            if let Some(header) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                section = header.trim().to_owned();
                if let Some(pass_name) = section.strip_prefix("pass.") {
                    out.passes.entry(pass_name.trim().to_owned()).or_default();
                }
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                return Err(megu_bad(line_no, "expected key = value"));
            };
            let (key, val) = (k.trim(), v.trim());
            if section.is_empty() || section == "pack" {
                out.apply_pack_entry(key, val, line_no)?;
            } else if let Some(pass_name) = section.strip_prefix("pass.") {
                let entry = out.passes.entry(pass_name.trim().to_owned()).or_default();
                apply_pass_entry(entry, key, val, line_no)?;
            }
        }
        if out.passes.is_empty() {
            return Err(ShaderPackError::EmptyPack);
        }
        Ok(out)
    }

    /// Apply one `key = value` line of the `[pack]` section.
    fn apply_pack_entry(&mut self, key: &str, val: &str, line: usize) -> Result<(), ShaderPackError> {
        match key {
            "name" => self.name = unquote_toml_str(val),
            "author" => self.author = unquote_toml_str(val),
            "version" => self.version = unquote_toml_str(val),
            "api" | "api_version" => {
                self.api_version =
                    val.parse()
                        .map_err(|_| megu_bad(line, "invalid api_version"))?;
            }
            "requires_compute" => self.requires_compute = val == "true",
            "requires_ssbo" => self.requires_ssbo = val == "true",
            "supports_lod" => self.supports_lod = val == "true",
            _ => {}
        }
        Ok(())
    }
}

/// Apply one `key = value` line of a `[pass.<name>]` section.
fn apply_pass_entry(
    entry: &mut MeguRawPass,
    key: &str,
    val: &str,
    line: usize,
) -> Result<(), ShaderPackError> {
    match key {
        "stage" => {
            let stage = unquote_toml_str(val);
            entry.stage =
                Some(parse_megu_stage(&stage).ok_or_else(|| megu_bad(line, "unknown pipeline stage"))?);
        }
        "kind" => {
            let kind = unquote_toml_str(val).to_ascii_lowercase();
            entry.kind = Some(match kind.as_str() {
                "compute" => PassKind::Compute,
                "graphics" => PassKind::Graphics,
                _ => return Err(megu_bad(line, "kind must be graphics or compute")),
            });
        }
        "file" => entry.file = Some(unquote_toml_str(val)),
        "targets" => {
            let list = toml_list(val);
            entry.targets = list.split(',').map(unquote_toml_str).filter(|s| !s.is_empty()).collect();
        }
        "workgroups" => {
            let nums = toml_list(val)
                .split(',')
                .map(|s| s.trim().parse::<u32>().map_err(|_| megu_bad(line, "bad workgroups")))
                .collect::<Result<Vec<u32>, _>>()?;
            let [x, y, z] = nums[..] else {
                return Err(megu_bad(line, "workgroups must be 3 positive integers"));
            };
            if x == 0 || y == 0 || z == 0 {
                return Err(megu_bad(line, "workgroups must be 3 positive integers"));
            }
            entry.work_groups = Some([x, y, z]);
        }
        _ => {}
    }
    Ok(())
}

/// Strip the brackets around an inline TOML array value.
fn toml_list(val: &str) -> &str {
    val.trim_start_matches('[').trim_end_matches(']')
}

/// Read every declared pass file into [`MeguWgslPass`]es, sorted by stage and
/// name. Also reports whether the passes themselves imply compute/LOD usage.
fn build_megu_passes(
    source: &ShaderPackSource,
    raw: BTreeMap<String, MeguRawPass>,
) -> Result<(Vec<MeguWgslPass>, bool, bool), ShaderPackError> {
    let mut passes = Vec::with_capacity(raw.len());
    let mut requires_compute = false;
    let mut supports_lod = false;
    for (name, rp) in raw {
        let stage = rp.stage.unwrap_or(PipelineStage::Gbuffers);
        let kind = rp.kind.unwrap_or(PassKind::Graphics);
        let file = rp.file.ok_or_else(|| ShaderPackError::IncompleteProgram {
            name: name.clone(),
            reason: "WGSL pass missing `file`".to_owned(),
        })?;
        validate_virtual_path(&file)?;
        let wgsl_source = source
            .read_text(&file)
            .ok_or_else(|| ShaderPackError::IncludeNotFound {
                include: file.clone(),
                from: MEGU_WGSL_MANIFEST.to_owned(),
            })?;
        supports_lod |= stage == PipelineStage::DistantHorizons;
        requires_compute |= kind == PassKind::Compute;
        passes.push(MeguWgslPass {
            name,
            stage,
            kind,
            file,
            wgsl_source,
            render_targets: rp.targets,
            work_groups: rp.work_groups,
        });
    }
    passes.sort_by(|a, b| a.stage.cmp(&b.stage).then_with(|| a.name.cmp(&b.name)));
    Ok((passes, requires_compute, supports_lod))
}

/// Load and validate a Megu native WGSL pack (`megu-shader.toml` + `.wgsl`
/// files) against `caps`.
pub fn load_megu_wgsl_pack(
    source: &ShaderPackSource,
    caps: &GpuShaderCaps,
) -> Result<MeguWgslPack, ShaderPackError> {
    let text = source
        .read_text(MEGU_WGSL_MANIFEST)
        .ok_or(ShaderPackError::EmptyPack)?;
    let manifest = MeguManifest::parse(&text)?;
    let (passes, uses_compute, uses_lod) = build_megu_passes(source, manifest.passes)?;
    let requires_compute = manifest.requires_compute || uses_compute;
    let requires_ssbo = manifest.requires_ssbo;
    let mut missing = Vec::new();
    if manifest.api_version != 1 {
        missing.push(format!(
            "unsupported megu-shader API version {} (supported: 1)",
            manifest.api_version
        ));
    }
    if requires_compute && !caps.supports_compute {
        missing.push("compute shaders required by WGSL pack".to_owned());
    }
    if requires_ssbo && !caps.supports_ssbo {
        missing.push("shader storage buffers (SSBO) required by WGSL pack".to_owned());
    }
    for pass in &passes {
        check_color_attachments(&pass.name, pass.render_targets.len(), caps, &mut missing);
    }
    Ok(MeguWgslPack {
        name: manifest.name,
        author: manifest.author,
        version: manifest.version,
        api_version: manifest.api_version,
        requires_compute,
        requires_ssbo,
        supports_lod: manifest.supports_lod || uses_lod,
        passes,
        compatibility: report_from_missing(missing),
    })
}

// ---------------------------------------------------------------------------
// Iris 1.7+ / OptiFine uniform, sampler & GLSL-to-wgpu bridge contract
// ---------------------------------------------------------------------------

/// wgpu bind group that carries scalar and matrix Iris uniforms.
pub const IRIS_UNIFORM_GROUP: u8 = 0;
/// wgpu bind group that carries sampled Iris textures.
pub const IRIS_SAMPLER_GROUP: u8 = 1;
/// GLSL version every translated translation unit is normalized to: the
/// lowest version wgpu/naga accepts that already carries compute,
/// storage-buffer and storage-image syntax in core.
pub const IRIS_TARGET_GLSL_VERSION: u32 = 450;
/// `colortex<N>` attachments Iris exposes as samplers (`colortex0..15`).
pub const IRIS_COLOR_TARGETS: u8 = 16;
/// `depthtex<N>` depth attachments (`depthtex0..2`).
pub const IRIS_DEPTH_TEXTURES: u8 = 3;
/// `shadowtex<N>` shadow depth maps (`shadowtex0..1`).
pub const IRIS_SHADOW_DEPTH_TEXTURES: u8 = 2;
/// `shadowcolor<N>` shadow color buffers (`shadowcolor0..1`).
pub const IRIS_SHADOW_COLOR_BUFFERS: u8 = 2;

/// Texture binding of `depthtex0`, immediately after the color attachments.
const IRIS_DEPTH_BINDING_BASE: u32 = IRIS_COLOR_TARGETS as u32;
/// Texture binding of `shadowtex0`.
const IRIS_SHADOW_DEPTH_BINDING_BASE: u32 = IRIS_DEPTH_BINDING_BASE + IRIS_DEPTH_TEXTURES as u32;
/// Texture binding of `shadowcolor0`.
const IRIS_SHADOW_COLOR_BINDING_BASE: u32 =
    IRIS_SHADOW_DEPTH_BINDING_BASE + IRIS_SHADOW_DEPTH_TEXTURES as u32;
/// Texture binding of `noisetex`.
const IRIS_NOISE_BINDING: u32 = IRIS_SHADOW_COLOR_BINDING_BASE + IRIS_SHADOW_COLOR_BUFFERS as u32;

/// Classic OptiFine sampler aliases and the `colortex<N>` slot each names.
const IRIS_SAMPLER_ALIASES: &[(&str, u8)] = &[("gcolor", 0), ("gdepth", 1), ("gnormal", 2)];

/// GLSL type of one standard Iris uniform.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum IrisUniformType {
    /// `mat4`
    Mat4,
    /// `mat3`
    Mat3,
    /// `vec4`
    Vec4,
    /// `vec3`
    Vec3,
    /// `vec2`
    Vec2,
    /// `float`
    Float,
    /// `int`
    Int,
    /// `uint`
    Uint,
    /// `bool`
    Bool,
}

impl IrisUniformType {
    /// GLSL spelling of this type.
    pub const fn glsl(self) -> &'static str {
        match self {
            Self::Mat4 => "mat4",
            Self::Mat3 => "mat3",
            Self::Vec4 => "vec4",
            Self::Vec3 => "vec3",
            Self::Vec2 => "vec2",
            Self::Float => "float",
            Self::Int => "int",
            Self::Uint => "uint",
            Self::Bool => "bool",
        }
    }

    /// wgpu/WGSL spelling of this type.
    pub const fn wgsl(self) -> &'static str {
        match self {
            Self::Mat4 => "mat4x4<f32>",
            Self::Mat3 => "mat3x3<f32>",
            Self::Vec4 => "vec4<f32>",
            Self::Vec3 => "vec3<f32>",
            Self::Vec2 => "vec2<f32>",
            Self::Float => "f32",
            Self::Int => "i32",
            Self::Uint => "u32",
            Self::Bool => "u32",
        }
    }

    /// Padded size in bytes when the value sits in a uniform buffer
    /// (`std140` alignment: every `vec3` occupies a `vec4` slot, every
    /// matrix column a `vec4` slot).
    pub const fn std140_bytes(self) -> u32 {
        match self {
            Self::Mat4 => 64,
            Self::Mat3 => 48,
            Self::Vec4 => 16,
            Self::Vec3 => 16,
            Self::Vec2 => 8,
            Self::Float | Self::Int | Self::Uint | Self::Bool => 4,
        }
    }
}

/// Per-frame state block a standard Iris uniform belongs to. The renderer may
/// pack each block into one uniform buffer; the canonical slot of every
/// uniform stays stable regardless of which programs reference it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum IrisUniformBlock {
    /// Main-camera matrices and position.
    Camera,
    /// Shadow-pass camera matrices.
    ShadowCamera,
    /// Sun/moon/shadow-light positions.
    Celestial,
    /// Sky and fog colors.
    Sky,
    /// `worldTime` / `frameTimeCounter`.
    Time,
    /// `rainStrength` / `wetness`.
    Weather,
    /// Viewport extents, clip planes and `renderStage`.
    Framebuffer,
    /// Held-item dynamic light.
    Hand,
    /// Per-draw entity identity.
    Entity,
}

impl IrisUniformBlock {
    /// Stable lowercase identifier for logs and JSON reports.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Camera => "camera",
            Self::ShadowCamera => "shadow-camera",
            Self::Celestial => "celestial",
            Self::Sky => "sky",
            Self::Time => "time",
            Self::Weather => "weather",
            Self::Framebuffer => "framebuffer",
            Self::Hand => "hand",
            Self::Entity => "entity",
        }
    }
}

/// The canonical Iris 1.7+ / OptiFine uniform table, in bind-group order.
///
/// A uniform's group-0 binding is its position in this table, so the same
/// layout serves every program and one bind group can be reused across the
/// whole frame. Programs only bind the entries they reference.
pub const IRIS_UNIFORM_TABLE: &[(&str, IrisUniformType, IrisUniformBlock)] = &[
    ("gbufferModelView", IrisUniformType::Mat4, IrisUniformBlock::Camera),
    (
        "gbufferModelViewInverse",
        IrisUniformType::Mat4,
        IrisUniformBlock::Camera,
    ),
    ("gbufferProjection", IrisUniformType::Mat4, IrisUniformBlock::Camera),
    (
        "gbufferProjectionInverse",
        IrisUniformType::Mat4,
        IrisUniformBlock::Camera,
    ),
    ("shadowModelView", IrisUniformType::Mat4, IrisUniformBlock::ShadowCamera),
    ("shadowProjection", IrisUniformType::Mat4, IrisUniformBlock::ShadowCamera),
    ("cameraPosition", IrisUniformType::Vec3, IrisUniformBlock::Camera),
    (
        "previousCameraPosition",
        IrisUniformType::Vec3,
        IrisUniformBlock::Camera,
    ),
    ("sunPosition", IrisUniformType::Vec3, IrisUniformBlock::Celestial),
    ("moonPosition", IrisUniformType::Vec3, IrisUniformBlock::Celestial),
    (
        "shadowLightPosition",
        IrisUniformType::Vec3,
        IrisUniformBlock::Celestial,
    ),
    ("skyColor", IrisUniformType::Vec3, IrisUniformBlock::Sky),
    ("fogColor", IrisUniformType::Vec3, IrisUniformBlock::Sky),
    ("worldTime", IrisUniformType::Int, IrisUniformBlock::Time),
    ("frameTimeCounter", IrisUniformType::Float, IrisUniformBlock::Time),
    ("rainStrength", IrisUniformType::Float, IrisUniformBlock::Weather),
    ("wetness", IrisUniformType::Float, IrisUniformBlock::Weather),
    ("viewWidth", IrisUniformType::Float, IrisUniformBlock::Framebuffer),
    ("viewHeight", IrisUniformType::Float, IrisUniformBlock::Framebuffer),
    ("near", IrisUniformType::Float, IrisUniformBlock::Framebuffer),
    ("far", IrisUniformType::Float, IrisUniformBlock::Framebuffer),
    ("renderStage", IrisUniformType::Int, IrisUniformBlock::Framebuffer),
    ("heldItemId", IrisUniformType::Int, IrisUniformBlock::Hand),
    ("heldBlockLightValue", IrisUniformType::Int, IrisUniformBlock::Hand),
    ("heldItemId2", IrisUniformType::Int, IrisUniformBlock::Hand),
    (
        "heldBlockLightValue2",
        IrisUniformType::Int,
        IrisUniformBlock::Hand,
    ),
    ("entityId", IrisUniformType::Int, IrisUniformBlock::Entity),
    ("blockEntityId", IrisUniformType::Int, IrisUniformBlock::Entity),
];

/// Texture semantic of one standard Iris sampler.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum IrisSamplerSemantic {
    /// `colortex<N>` main color attachment `N`.
    Color(u8),
    /// `depthtex<N>` main depth attachment `N`.
    Depth(u8),
    /// `shadowtex<N>` shadow depth map `N`.
    ShadowDepth(u8),
    /// `shadowcolor<N>` shadow color buffer `N`.
    ShadowColor(u8),
    /// `noisetex` blue-noise texture.
    Noise,
}

impl IrisSamplerSemantic {
    /// Stable lowercase identifier for logs and JSON reports.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Color(_) => "color",
            Self::Depth(_) => "depth",
            Self::ShadowDepth(_) => "shadow-depth",
            Self::ShadowColor(_) => "shadow-color",
            Self::Noise => "noise",
        }
    }

    /// Attachment index of this semantic, or `None` for `noisetex`.
    pub const fn index(self) -> Option<u8> {
        match self {
            Self::Color(i) | Self::Depth(i) | Self::ShadowDepth(i) | Self::ShadowColor(i) => {
                Some(i)
            }
            Self::Noise => None,
        }
    }

    /// Canonical GLSL name of this semantic (`colortex0`, `depthtex1`,
    /// `noisetex`).
    pub fn canonical_name(self) -> String {
        match self {
            Self::Color(i) => format!("colortex{i}"),
            Self::Depth(i) => format!("depthtex{i}"),
            Self::ShadowDepth(i) => format!("shadowtex{i}"),
            Self::ShadowColor(i) => format!("shadowcolor{i}"),
            Self::Noise => "noisetex".to_owned(),
        }
    }
}

/// Canonical slot of a standard Iris uniform: `(group, binding, type, block)`.
pub fn iris_uniform_slot(
    name: &str,
) -> Option<(u8, u32, IrisUniformType, IrisUniformBlock)> {
    IRIS_UNIFORM_TABLE
        .iter()
        .position(|(n, _, _)| *n == name)
        .map(|index| {
            let (_, ty, block) = IRIS_UNIFORM_TABLE[index];
            (IRIS_UNIFORM_GROUP, index as u32, ty, block)
        })
}

/// Canonical slot of a standard Iris sampler: `(group, binding, semantic)`.
///
/// Both the canonical names (`colortex0..15`, `depthtex0..2`, `shadowtex0..1`,
/// `shadowcolor0..1`, `noisetex`) and the classic OptiFine aliases (`gcolor`,
/// `gdepth`, `gnormal`) resolve here, and aliases resolve to the slot of the
/// `colortex<N>` attachment they name.
pub fn iris_sampler_slot(name: &str) -> Option<(u8, u32, IrisSamplerSemantic)> {
    let digits = |prefix: &str| -> Option<u8> {
        let rest = name.strip_prefix(prefix)?;
        if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        rest.parse::<u8>().ok()
    };
    if let Some(index) = digits("colortex") {
        return (index < IRIS_COLOR_TARGETS).then_some((
            IRIS_SAMPLER_GROUP,
            u32::from(index),
            IrisSamplerSemantic::Color(index),
        ));
    }
    if let Some(index) = digits("depthtex") {
        return (index < IRIS_DEPTH_TEXTURES).then_some((
            IRIS_SAMPLER_GROUP,
            IRIS_DEPTH_BINDING_BASE + u32::from(index),
            IrisSamplerSemantic::Depth(index),
        ));
    }
    if let Some(index) = digits("shadowtex") {
        return (index < IRIS_SHADOW_DEPTH_TEXTURES).then_some((
            IRIS_SAMPLER_GROUP,
            IRIS_SHADOW_DEPTH_BINDING_BASE + u32::from(index),
            IrisSamplerSemantic::ShadowDepth(index),
        ));
    }
    if let Some(index) = digits("shadowcolor") {
        return (index < IRIS_SHADOW_COLOR_BUFFERS).then_some((
            IRIS_SAMPLER_GROUP,
            IRIS_SHADOW_COLOR_BINDING_BASE + u32::from(index),
            IrisSamplerSemantic::ShadowColor(index),
        ));
    }
    if let Some(&(_, color)) = IRIS_SAMPLER_ALIASES.iter().find(|(alias, _)| *alias == name) {
        return Some((
            IRIS_SAMPLER_GROUP,
            u32::from(color),
            IrisSamplerSemantic::Color(color),
        ));
    }
    (name == "noisetex").then_some((
        IRIS_SAMPLER_GROUP,
        IRIS_NOISE_BINDING,
        IrisSamplerSemantic::Noise,
    ))
}

/// Every canonical sampler name in slot order.
pub fn iris_sampler_names() -> Vec<String> {
    let mut names = Vec::new();
    for index in 0..IRIS_COLOR_TARGETS {
        names.push(format!("colortex{index}"));
    }
    for index in 0..IRIS_DEPTH_TEXTURES {
        names.push(format!("depthtex{index}"));
    }
    for index in 0..IRIS_SHADOW_DEPTH_TEXTURES {
        names.push(format!("shadowtex{index}"));
    }
    for index in 0..IRIS_SHADOW_COLOR_BUFFERS {
        names.push(format!("shadowcolor{index}"));
    }
    names.push("noisetex".to_owned());
    names
}

/// One standard Iris uniform bound at its canonical slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IrisUniformBinding {
    /// Uniform name as written in GLSL (`gbufferModelView`, `sunPosition`).
    pub name: String,
    /// Declared GLSL type.
    pub ty: IrisUniformType,
    /// Per-frame state block the uniform belongs to.
    pub block: IrisUniformBlock,
    /// wgpu bind group.
    pub group: u8,
    /// wgpu binding inside `group`.
    pub binding: u32,
}

/// One standard Iris sampler bound at its canonical slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IrisSamplerBinding {
    /// Canonical sampler name (`colortex0`, `depthtex1`, `noisetex`).
    pub name: String,
    /// Attachment semantic of this sampler.
    pub semantic: IrisSamplerSemantic,
    /// wgpu bind group.
    pub group: u8,
    /// wgpu binding inside `group`.
    pub binding: u32,
    /// Classic OptiFine aliases (`gcolor`, `gdepth`, `gnormal`) the program
    /// also used for this slot.
    pub aliases: Vec<String>,
}

/// Resource class of one bind-group entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum IrisBindingKind {
    /// Scalar or matrix uniform.
    Uniform(IrisUniformType),
    /// Sampled texture plus its sampler.
    SampledTexture(IrisSamplerSemantic),
}

impl IrisBindingKind {
    /// Stable lowercase identifier for logs and JSON reports.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Uniform(_) => "uniform",
            Self::SampledTexture(_) => "sampled-texture",
        }
    }
}

/// One entry of a wgpu bind-group layout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IrisBindGroupEntry {
    /// Resource name as written in GLSL.
    pub name: String,
    /// wgpu binding index inside the owning group.
    pub binding: u32,
    /// Resource class.
    pub kind: IrisBindingKind,
}

/// One wgpu bind-group layout of the canonical Iris layout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IrisBindGroupLayout {
    /// wgpu bind group index.
    pub group: u8,
    /// Human-readable group role (`uniforms`, `textures`).
    pub label: &'static str,
    /// Entries sorted by `binding`.
    pub entries: Vec<IrisBindGroupEntry>,
}

/// Canonical Iris uniform and sampler bind-group layout of one program.
///
/// The binding of every entry comes from [`IRIS_UNIFORM_TABLE`] and
/// [`iris_sampler_slot`], never from declaration order, so the same layout is
/// valid for every program of a pack and across packs. Only the resources a
/// program actually references are listed, so a bind group can be built from
/// the plan directly.
///
/// Group 0 carries uniforms, group 1 carries sampled textures — the same
/// split [`plan_wgsl_binding_table`](crate::shaderpack_reflect::plan_wgsl_binding_table)
/// uses for per-program WGSL allocation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IrisUniformBindingPlan {
    /// Referenced uniforms in canonical slot order.
    pub uniforms: Vec<IrisUniformBinding>,
    /// Referenced samplers in canonical slot order.
    pub samplers: Vec<IrisSamplerBinding>,
    /// Ready-to-create bind-group layouts, group 0 first.
    pub groups: Vec<IrisBindGroupLayout>,
}

impl IrisUniformBindingPlan {
    /// Plan one translation unit.
    pub fn for_source(source: &str) -> Self {
        Self::for_sources([source])
    }

    /// Plan the union of several translation units (one program's stages).
    pub fn for_sources<'a>(sources: impl IntoIterator<Item = &'a str>) -> Self {
        let stripped: Vec<String> = sources.into_iter().map(strip_comments).collect();
        let referenced = |name: &str| stripped.iter().any(|src| contains_ident(src, name));
        let mut uniforms = Vec::new();
        for (index, &(name, ty, block)) in IRIS_UNIFORM_TABLE.iter().enumerate() {
            if referenced(name) {
                uniforms.push(IrisUniformBinding {
                    name: name.to_owned(),
                    ty,
                    block,
                    group: IRIS_UNIFORM_GROUP,
                    binding: index as u32,
                });
            }
        }
        let mut samplers = Vec::new();
        for name in iris_sampler_names() {
            let Some((group, binding, semantic)) = iris_sampler_slot(&name) else {
                continue;
            };
            // A classic alias keeps its canonical slot; the alias itself is
            // recorded so the renderer can log which pack spelling was used.
            let mut aliases: Vec<String> = Vec::new();
            for &(alias, _) in IRIS_SAMPLER_ALIASES {
                if iris_sampler_slot(alias) == Some((group, binding, semantic)) && referenced(alias)
                {
                    aliases.push(alias.to_owned());
                }
            }
            if referenced(&name) || !aliases.is_empty() {
                samplers.push(IrisSamplerBinding {
                    name,
                    semantic,
                    group,
                    binding,
                    aliases,
                });
            }
        }
        let mut plan = Self {
            uniforms,
            samplers,
            groups: Vec::new(),
        };
        plan.groups = plan.build_groups();
        plan
    }

    /// Plan every stage of every pass.
    pub fn for_passes(passes: &[ShaderPass]) -> Self {
        Self::for_sources(
            passes
                .iter()
                .flat_map(|pass| pass.shaders.values().map(|unit| unit.source.as_str())),
        )
    }

    /// The binding of `name`, when the program references that uniform.
    pub fn uniform(&self, name: &str) -> Option<&IrisUniformBinding> {
        self.uniforms.iter().find(|entry| entry.name == name)
    }

    /// The binding of `name`, when the program references that sampler.
    pub fn sampler(&self, name: &str) -> Option<&IrisSamplerBinding> {
        self.samplers.iter().find(|entry| entry.name == name)
    }

    /// The bind-group layout of `group`.
    pub fn group(&self, group: u8) -> Option<&IrisBindGroupLayout> {
        self.groups.iter().find(|layout| layout.group == group)
    }

    /// Total number of bound resources.
    pub fn entry_count(&self) -> usize {
        self.uniforms.len() + self.samplers.len()
    }

    /// True when the program references no standard Iris resource.
    pub fn is_empty(&self) -> bool {
        self.entry_count() == 0
    }

    fn build_groups(&self) -> Vec<IrisBindGroupLayout> {
        let mut groups = Vec::with_capacity(2);
        if !self.uniforms.is_empty() {
            let mut entries: Vec<IrisBindGroupEntry> = self
                .uniforms
                .iter()
                .map(|entry| IrisBindGroupEntry {
                    name: entry.name.clone(),
                    binding: entry.binding,
                    kind: IrisBindingKind::Uniform(entry.ty),
                })
                .collect();
            entries.sort_by_key(|entry| entry.binding);
            groups.push(IrisBindGroupLayout {
                group: IRIS_UNIFORM_GROUP,
                label: "uniforms",
                entries,
            });
        }
        if !self.samplers.is_empty() {
            let mut entries: Vec<IrisBindGroupEntry> = self
                .samplers
                .iter()
                .map(|entry| IrisBindGroupEntry {
                    name: entry.name.clone(),
                    binding: entry.binding,
                    kind: IrisBindingKind::SampledTexture(entry.semantic),
                })
                .collect();
            entries.sort_by_key(|entry| entry.binding);
            groups.push(IrisBindGroupLayout {
                group: IRIS_SAMPLER_GROUP,
                label: "textures",
                entries,
            });
        }
        groups
    }
}

/// How a program's GLSL reaches a wgpu pipeline.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum IrisWgslRoute {
    /// Classic graphics program: a plain vertex/fragment wgpu pipeline.
    #[default]
    StandardGraphics,
    /// Needs compute dispatches and/or storage buffers/images
    /// ([`GpuShaderCaps::compute_ssbo`]).
    ComputeSsbo,
    /// Names a construct wgpu cannot express; the pack fails closed.
    Unsupported,
}

impl IrisWgslRoute {
    /// Stable lowercase identifier for logs and JSON reports.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::StandardGraphics => "standard-graphics",
            Self::ComputeSsbo => "compute-ssbo",
            Self::Unsupported => "unsupported",
        }
    }
}

/// GPU capabilities one pack (or one program) needs on top of the plain
/// graphics pipeline.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IrisRequiredCapabilities {
    /// Compute dispatches are required.
    pub compute: bool,
    /// Shader storage buffers are required.
    pub ssbo: bool,
    /// Custom (`image.*`) units are required.
    pub custom_images: bool,
    /// Highest GLSL `#version` the pack itself declares (`0` when it declares
    /// none). This is the pack's own requirement; the version
    /// [`preprocess_iris_glsl_for_wgpu`] emits is reported separately as
    /// [`IrisGlslCompatReport::emitted_version`].
    pub min_glsl_version: u32,
}

impl IrisRequiredCapabilities {
    /// Fold another program's or stage's requirement in.
    pub fn merge(&mut self, other: Self) {
        self.compute |= other.compute;
        self.ssbo |= other.ssbo;
        self.custom_images |= other.custom_images;
        self.min_glsl_version = self.min_glsl_version.max(other.min_glsl_version);
    }

    /// Reasons `caps` cannot satisfy this requirement, in deterministic order.
    pub fn missing(&self, caps: &GpuShaderCaps) -> Vec<String> {
        let mut missing = Vec::new();
        if self.min_glsl_version > caps.max_glsl_version {
            missing.push(format!(
                "GLSL {} required (max {})",
                self.min_glsl_version, caps.max_glsl_version
            ));
        }
        if self.compute && !caps.supports_compute {
            missing.push("compute shaders required".to_owned());
        }
        if self.ssbo && !caps.supports_ssbo {
            missing.push("shader storage buffers (SSBO) required".to_owned());
        }
        if self.custom_images && !caps.supports_custom_images {
            missing.push("custom image units required".to_owned());
        }
        missing
    }

    /// Whether `caps` satisfies this requirement.
    pub fn is_met_by(&self, caps: &GpuShaderCaps) -> bool {
        self.missing(caps).is_empty()
    }
}

/// Severity of one [`IrisGlslDiagnostic`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum IrisGlslSeverity {
    /// Informational note about a translation the bridge performs.
    Info,
    /// Translation the renderer must complete, or pack style worth reporting.
    Warning,
    /// Untranslatable construct; the pack fails closed.
    Error,
}

impl IrisGlslSeverity {
    /// Stable lowercase identifier for logs and JSON reports.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }
}

/// What one [`IrisGlslDiagnostic`] reports.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum IrisGlslDiagnosticCode {
    /// The program is a compute program.
    ComputeStage,
    /// A shader storage buffer block was declared.
    StorageBuffer,
    /// A storage image was declared.
    StorageImage,
    /// A `#extension` directive names something wgpu cannot express.
    UnsupportedExtension {
        /// Extension name as written (`GL_NV_gpu_shader5`).
        name: String,
    },
    /// A construct with no wgpu equivalent (`atomic_uint`, malformed
    /// `#version`, ...).
    UnsupportedConstruct {
        /// What was unsupported.
        what: String,
    },
    /// A legacy builtin that was rewritten onto a standard Iris uniform.
    LegacyBuiltin {
        /// Builtin as written (`gl_ModelViewProjectionMatrix`).
        name: String,
    },
    /// Fixed-function state no wgpu pipeline can recover.
    FixedFunctionState {
        /// Builtin as written (`gl_Vertex`).
        name: String,
    },
}

/// One structured translation diagnostic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IrisGlslDiagnostic {
    /// Severity of this diagnostic.
    pub severity: IrisGlslSeverity,
    /// What was reported.
    pub code: IrisGlslDiagnosticCode,
    /// 1-based source line, or `0` for a whole-translation-unit diagnostic.
    pub line: usize,
    /// Human-readable message shown in logs and the pack UI.
    pub message: String,
}

impl IrisGlslDiagnostic {
    /// Render as `"<location>:<line>: <message>"`, or `"<location>: <message>"`
    /// for whole-unit diagnostics.
    pub fn render(&self, location: &str) -> String {
        if self.line == 0 {
            format!("{location}: {}", self.message)
        } else {
            format!("{location}:{}: {}", self.line, self.message)
        }
    }
}

/// Source-level rewrite [`preprocess_iris_glsl_for_wgpu`] performed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum IrisGlslRewrite {
    /// `#version` normalized to GLSL 450 core.
    VersionNormalized,
    /// `attribute`/`varying` restated as `in`/`out`.
    LegacyKeyword,
    /// `texture2D`/`textureCube`/... restated as `texture`/`textureLod`/...
    LegacyFunction,
    /// `gl_ModelViewProjectionMatrix`/`gl_FragColor`/... mapped onto the
    /// standard Iris contract.
    LegacyBuiltin,
    /// A fragment output declaration was injected for `gl_FragColor` /
    /// `gl_FragData[n]`.
    FragmentOutput,
}

impl IrisGlslRewrite {
    /// Stable lowercase identifier for logs and JSON reports.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::VersionNormalized => "version-normalized",
            Self::LegacyKeyword => "legacy-keyword",
            Self::LegacyFunction => "legacy-function",
            Self::LegacyBuiltin => "legacy-builtin",
            Self::FragmentOutput => "fragment-output",
        }
    }
}

/// Structured verdict for one translated GLSL translation unit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IrisGlslCompatReport {
    /// How the unit reaches wgpu.
    pub route: IrisWgslRoute,
    /// `#version` the pack declared, if any.
    pub declared_version: Option<u32>,
    /// `#version` the emitted source declares (at least
    /// [`IRIS_TARGET_GLSL_VERSION`]).
    pub emitted_version: u32,
    /// `#version` profile word the pack declared (`core`, `compatibility`).
    pub version_profile: Option<String>,
    /// GPU capabilities the unit needs.
    pub required: IrisRequiredCapabilities,
    /// Rewrite counts by kind.
    pub rewrites: BTreeMap<IrisGlslRewrite, usize>,
    /// Diagnostics in source order, one per distinct code.
    pub diagnostics: Vec<IrisGlslDiagnostic>,
}

impl IrisGlslCompatReport {
    /// True when nothing in the unit failed closed.
    pub fn is_compatible(&self) -> bool {
        !self.has_errors()
    }

    fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity == IrisGlslSeverity::Error)
    }

    /// Error diagnostics only.
    pub fn errors(&self) -> impl Iterator<Item = &IrisGlslDiagnostic> {
        self.diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.severity == IrisGlslSeverity::Error)
    }

    /// Number of rewrites of `kind` applied to the unit.
    pub fn rewrite_count(&self, kind: IrisGlslRewrite) -> usize {
        self.rewrites.get(&kind).copied().unwrap_or(0)
    }

    /// Reasons this unit cannot run on `caps`: unmet capabilities first, then
    /// every fail-closed diagnostic.
    pub fn missing(&self, caps: &GpuShaderCaps) -> Vec<String> {
        let mut missing = self.required.missing(caps);
        missing.extend(self.errors().map(|diagnostic| diagnostic.message.clone()));
        missing.sort();
        missing.dedup();
        missing
    }

    /// Whether `caps` both satisfies the unit's requirements and translates
    /// every construct it names.
    pub fn is_compatible_with(&self, caps: &GpuShaderCaps) -> bool {
        self.missing(caps).is_empty()
    }

    /// One-line summary for logs.
    pub fn summary(&self) -> String {
        format!(
            "{} glsl={} declared={} rewrites={} diagnostics={}",
            self.route.as_str(),
            self.emitted_version,
            self.declared_version
                .map_or_else(|| "none".to_owned(), |version| version.to_string()),
            self.rewrites.values().sum::<usize>(),
            self.diagnostics.len(),
        )
    }
}

/// A translated GLSL translation unit plus its verdict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IrisTranslatedShader {
    /// Normalized GLSL source.
    pub source: String,
    /// Structured verdict for this unit.
    pub report: IrisGlslCompatReport,
}

/// Legacy GLSL sample functions restated as their modern core equivalents.
/// Every entry is a pure identifier rename, so call arguments carry over.
const IRIS_LEGACY_FUNCTION_RENAMES: &[(&str, &str)] = &[
    ("texture1D", "texture"),
    ("texture2D", "texture"),
    ("texture3D", "texture"),
    ("textureCube", "texture"),
    ("texture2DProj", "textureProj"),
    ("texture3DProj", "textureProj"),
    ("texture2DLod", "textureLod"),
    ("texture2DProjLod", "textureProjLod"),
    ("texture3DLod", "textureLod"),
    ("textureCubeLod", "textureLod"),
    ("texture2DGrad", "textureGrad"),
    ("texture3DGrad", "textureGrad"),
    ("textureCubeGrad", "textureGrad"),
];

/// Classic comparison-sampler builtins: they return a `vec4` comparison
/// result, which no wgpu texture fetch reproduces, so they fail closed instead
/// of being rewritten into a `float`-returning `texture()` call.
const IRIS_COMPARISON_SHADOW_FUNCTIONS: &[&str] =
    &["shadow1D", "shadow1DProj", "shadow2D", "shadow2DProj"];

/// Legacy builtins restated as standard Iris uniforms or explicit outputs.
const IRIS_LEGACY_BUILTIN_RENAMES: &[(&str, &str)] = &[
    (
        "gl_ModelViewProjectionMatrix",
        "(gbufferProjection * gbufferModelView)",
    ),
    ("gl_ModelViewMatrix", "gbufferModelView"),
    ("gl_ProjectionMatrix", "gbufferProjection"),
    ("gl_FragData", "megu_FragData"),
    ("gl_FragColor", "megu_FragColor"),
];

/// Zero-argument classic functions expanded to an expression.
const IRIS_LEGACY_CALL_EXPRESSIONS: &[(&str, &str)] =
    &[("ftransform", "(gbufferProjection * gbufferModelView * gl_Vertex)")];

/// Fixed-function state with no wgpu equivalent: reported once per program and
/// left for the renderer's vertex-input mapping.
const IRIS_FIXED_FUNCTION_STATE: &[&str] = &[
    "gl_Vertex",
    "gl_Normal",
    "gl_Color",
    "gl_SecondaryColor",
    "gl_MultiTexCoord0",
    "gl_MultiTexCoord1",
    "gl_MultiTexCoord2",
    "gl_MultiTexCoord3",
    "gl_NormalMatrix",
    "gl_TexCoord",
    "gl_FogFragCoord",
    "gl_FrontColor",
    "gl_FrontSecondaryColor",
    "gl_ModelViewMatrixInverse",
    "gl_ProjectionMatrixInverse",
];

/// Standard Iris uniforms injected as declarations when a rewrite depends on
/// them and the pack does not declare them itself.
const IRIS_INJECTABLE_UNIFORMS: &[(&str, &str)] = &[
    ("gbufferProjection", "mat4"),
    ("gbufferModelView", "mat4"),
];

/// Storage image type names (`image.*` custom images).
const IRIS_STORAGE_IMAGE_TYPES: &[&str] = &[
    "image1D",
    "image2D",
    "image3D",
    "imageCube",
    "image1DArray",
    "image2DArray",
    "imageCubeArray",
    "imageBuffer",
];

/// What a `#extension` directive costs on wgpu.
enum IrisExtensionSupport {
    /// Already core in GLSL 450; nothing to emulate.
    Promoted,
    /// Expressible, but only with compute dispatches.
    Compute,
    /// Expressible, but only with shader storage buffers.
    Ssbo,
    /// Expressible, but only with custom (storage) images.
    CustomImages,
    /// No wgpu equivalent; the pack fails closed.
    Unsupported,
}

/// Classify a GLSL extension by what wgpu needs to run it.
fn classify_iris_extension(name: &str) -> IrisExtensionSupport {
    match name {
        // Promoted into GLSL 4.50 core: already available, nothing to emulate.
        "GL_ARB_shading_language_420pack"
        | "GL_ARB_explicit_attrib_location"
        | "GL_ARB_explicit_uniform_location"
        | "GL_ARB_uniform_buffer_object"
        | "GL_ARB_shader_subroutine"
        | "GL_ARB_separate_shader_objects"
        | "GL_ARB_shader_texture_lod"
        | "GL_ARB_texture_query_lod"
        | "GL_ARB_texture_gather"
        | "GL_ARB_gpu_shader5"
        | "GL_ARB_derivative_control"
        | "GL_ARB_sample_shading"
        | "GL_ARB_shading_language_include"
        | "GL_ARB_shader_bit_encoding"
        | "GL_EXT_shader_texture_lod" => IrisExtensionSupport::Promoted,
        "GL_ARB_compute_shader" => IrisExtensionSupport::Compute,
        "GL_ARB_shader_storage_buffer_object" => IrisExtensionSupport::Ssbo,
        "GL_ARB_shader_image_load_store" => IrisExtensionSupport::CustomImages,
        // Vendor extensions and anything unmodelled fail closed: transpiling
        // them would silently change shading.
        _ => IrisExtensionSupport::Unsupported,
    }
}

/// Replace a `#define`/`// #define` option line with its override, using the
/// same `None` = disabled, `Some("")` = bare, `Some(value)` = valued
/// convention as [`ShaderOptionOverrides::options`].
fn iris_define_override(
    line: &str,
    overrides: &BTreeMap<String, Option<String>>,
) -> Option<String> {
    let (_, body) = define_line(line)?;
    let name: String = body
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if name.is_empty() {
        return None;
    }
    Some(match overrides.get(&name)? {
        None => format!("// #define {name}"),
        Some(value) if value.is_empty() => format!("#define {name}"),
        Some(value) => format!("#define {name} {value}"),
    })
}

/// Parse `#version` arguments (`120`, `330 compatibility`, `460 core`).
fn iris_parse_version(rest: &str) -> Option<(u32, Option<String>)> {
    let mut tokens = rest.split_whitespace();
    let version = tokens.next()?.parse::<u32>().ok()?;
    Some((version, tokens.next().map(str::to_owned)))
}

/// Rewrite a `#version` line to `#version <version> core`, keeping the
/// original indentation.
fn iris_version_line(line: &str, version: u32) -> String {
    let indent: String = line
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect();
    format!("{indent}#version {version} core")
}

/// Index just past an empty call argument list at `from`, ignoring blanks.
fn iris_empty_call_end(bytes: &[u8], from: usize) -> Option<usize> {
    let skip = |mut index: usize| {
        while index < bytes.len() && (bytes[index] == b' ' || bytes[index] == b'\t') {
            index += 1;
        }
        index
    };
    let open = skip(from);
    if bytes.get(open).copied() != Some(b'(') {
        return None;
    }
    let close = skip(open + 1);
    (bytes.get(close).copied() == Some(b')')).then_some(close + 1)
}

/// Parsed integer index of an `[<digits>]` subscript starting at `from`.
fn iris_index_after(bytes: &[u8], from: usize) -> Option<usize> {
    let mut index = from;
    while index < bytes.len() && (bytes[index] == b' ' || bytes[index] == b'\t') {
        index += 1;
    }
    if bytes.get(index).copied() != Some(b'[') {
        return None;
    }
    index += 1;
    while index < bytes.len() && (bytes[index] == b' ' || bytes[index] == b'\t') {
        index += 1;
    }
    let start = index;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    if index == start {
        return None;
    }
    std::str::from_utf8(&bytes[start..index])
        .ok()?
        .parse()
        .ok()
}

/// Number of fragment render targets a `DRAWBUFFERS`/`RENDERTARGETS` marker
/// declares (`0` when the unit declares none).
fn iris_render_target_count(src: &str) -> usize {
    extract_render_targets(src).map_or(0, |targets| {
        targets
            .iter()
            .filter_map(|token| token.parse::<usize>().ok())
            .map(|index| index + 1)
            .max()
            .unwrap_or(0)
    })
}

/// File extension of a shader stage kind (`composite.fsh` -> `fsh`).
fn iris_stage_extension(kind: ShaderKind) -> &'static str {
    match kind {
        ShaderKind::Vertex => "vsh",
        ShaderKind::TessControl => "tcs",
        ShaderKind::TessEval => "tes",
        ShaderKind::Geometry => "gsh",
        ShaderKind::Fragment => "fsh",
        ShaderKind::Compute => "csh",
    }
}

/// Mutable state of one translation.
struct IrisTranslationState {
    stage: ShaderKind,
    report: IrisGlslCompatReport,
    seen_codes: BTreeSet<IrisGlslDiagnosticCode>,
    inject_uniforms: BTreeSet<&'static str>,
    declared_uniforms: BTreeSet<&'static str>,
    frag_data_len: usize,
    wants_frag_color: bool,
    target_count: usize,
}

impl IrisTranslationState {
    fn new(stage: ShaderKind, src: &str) -> Self {
        let mut declared_uniforms = BTreeSet::new();
        for &(name, _) in IRIS_INJECTABLE_UNIFORMS {
            if contains_ident(src, name) {
                declared_uniforms.insert(name);
            }
        }
        Self {
            stage,
            report: IrisGlslCompatReport {
                route: IrisWgslRoute::StandardGraphics,
                emitted_version: IRIS_TARGET_GLSL_VERSION,
                ..IrisGlslCompatReport::default()
            },
            seen_codes: BTreeSet::new(),
            inject_uniforms: BTreeSet::new(),
            declared_uniforms,
            frag_data_len: 0,
            wants_frag_color: false,
            target_count: iris_render_target_count(src),
        }
    }

    fn count(&mut self, kind: IrisGlslRewrite) {
        *self.report.rewrites.entry(kind).or_insert(0) += 1;
    }

    fn note(
        &mut self,
        severity: IrisGlslSeverity,
        code: IrisGlslDiagnosticCode,
        line: usize,
        message: String,
    ) {
        if self.seen_codes.insert(code.clone()) {
            self.report.diagnostics.push(IrisGlslDiagnostic {
                severity,
                code,
                line,
                message,
            });
        }
    }

    fn request_uniform(&mut self, name: &'static str) {
        self.inject_uniforms.insert(name);
    }

    fn note_extension(&mut self, rest: &str, line_no: usize) {
        let name = rest
            .split([':', ' ', '\t'])
            .map(str::trim)
            .find(|token| !token.is_empty())
            .unwrap_or_default();
        if name.is_empty() {
            return;
        }
        match classify_iris_extension(name) {
            IrisExtensionSupport::Promoted => {}
            IrisExtensionSupport::Compute => self.report.required.compute = true,
            IrisExtensionSupport::Ssbo => self.report.required.ssbo = true,
            IrisExtensionSupport::CustomImages => self.report.required.custom_images = true,
            IrisExtensionSupport::Unsupported => self.note(
                IrisGlslSeverity::Error,
                IrisGlslDiagnosticCode::UnsupportedExtension {
                    name: name.to_owned(),
                },
                line_no,
                format!("unsupported GLSL extension {name}: no wgpu equivalent"),
            ),
        }
    }

    /// Classify declarations on a code line (storage buffers, storage images,
    /// atomic counters).
    fn scan_declaration(&mut self, line: &str, line_no: usize) {
        let code = strip_comments(line);
        if contains_ident(&code, "buffer") {
            self.report.required.ssbo = true;
            self.note(
                IrisGlslSeverity::Info,
                IrisGlslDiagnosticCode::StorageBuffer,
                line_no,
                "shader storage buffer block requires the SSBO capability".to_owned(),
            );
        }
        let mut storage_image = None;
        for &ty in IRIS_STORAGE_IMAGE_TYPES {
            if contains_ident(&code, ty) {
                storage_image = Some(ty);
                break;
            }
        }
        if let Some(ty) = storage_image {
            self.report.required.custom_images = true;
            self.note(
                IrisGlslSeverity::Info,
                IrisGlslDiagnosticCode::StorageImage,
                line_no,
                format!("storage image {ty} requires the custom image capability"),
            );
        }
        if contains_ident(&code, "atomic_uint") {
            self.note(
                IrisGlslSeverity::Error,
                IrisGlslDiagnosticCode::UnsupportedConstruct {
                    what: "atomic counters (atomic_uint)".to_owned(),
                },
                line_no,
                "atomic counters have no wgpu equivalent; use a storage buffer with atomics"
                    .to_owned(),
            );
        }
    }

    /// Rewrite the body of a `#define`/`// #define` line, leaving the macro
    /// name untouched so a macro is never renamed into a reserved keyword.
    fn rewrite_define_body(&mut self, line: &str, line_no: usize) -> String {
        let Some((_, body)) = define_line(line) else {
            return line.to_owned();
        };
        let name_len = body
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .count();
        // `define_line` only trims prefixes, so the body is a suffix of `line`.
        let body_start = line.len() - body.len();
        let split = body_start + name_len;
        let rewritten = self.rewrite_line(&line[split..], line_no);
        format!("{}{rewritten}", &line[..split])
    }

    /// Rewrite one code line's legacy keywords, sample functions and builtins.
    fn rewrite_line(&mut self, line: &str, line_no: usize) -> String {
        let mut out = String::with_capacity(line.len() + 8);
        let bytes = line.as_bytes();
        let mut index = 0;
        while index < bytes.len() {
            let Some(current) = line[index..].chars().next() else {
                break;
            };
            if current.is_ascii_alphabetic() || current == '_' {
                let start = index;
                let mut end = index;
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_')
                {
                    end += 1;
                }
                index = self.emit_ident(line, start, end, line_no, &mut out);
                continue;
            }
            out.push(current);
            index += current.len_utf8();
        }
        out
    }

    fn emit_ident(
        &mut self,
        line: &str,
        start: usize,
        end: usize,
        line_no: usize,
        out: &mut String,
    ) -> usize {
        let ident = &line[start..end];
        let bytes = line.as_bytes();
        if ident == "attribute" || ident == "varying" {
            // `varying` is an output in the vertex stage and an input after it.
            let target = if ident == "varying" && self.stage == ShaderKind::Vertex {
                "out"
            } else {
                "in"
            };
            self.count(IrisGlslRewrite::LegacyKeyword);
            out.push_str(target);
            return end;
        }
        for &(from, to) in IRIS_LEGACY_FUNCTION_RENAMES {
            if from == ident {
                self.count(IrisGlslRewrite::LegacyFunction);
                out.push_str(to);
                return end;
            }
        }
        if IRIS_COMPARISON_SHADOW_FUNCTIONS.contains(&ident) {
            self.note(
                IrisGlslSeverity::Error,
                IrisGlslDiagnosticCode::UnsupportedConstruct {
                    what: format!("{ident} (comparison sampler builtin)"),
                },
                line_no,
                format!(
                    "{ident} returns a comparison vec4 that no wgpu texture fetch reproduces; sample the shadow texture with texture() instead"
                ),
            );
            out.push_str(ident);
            return end;
        }
        for &(from, expression) in IRIS_LEGACY_CALL_EXPRESSIONS {
            if from == ident {
                if let Some(after) = iris_empty_call_end(bytes, end) {
                    self.count(IrisGlslRewrite::LegacyBuiltin);
                    self.request_uniform("gbufferProjection");
                    self.request_uniform("gbufferModelView");
                    self.note_fixed_function("gl_Vertex", line_no);
                    out.push_str(expression);
                    return after;
                }
            }
        }
        for &(from, to) in IRIS_LEGACY_BUILTIN_RENAMES {
            if from == ident {
                self.count(IrisGlslRewrite::LegacyBuiltin);
                match from {
                    "gl_ModelViewProjectionMatrix" => {
                        self.request_uniform("gbufferProjection");
                        self.request_uniform("gbufferModelView");
                    }
                    "gl_ModelViewMatrix" => self.request_uniform("gbufferModelView"),
                    "gl_ProjectionMatrix" => self.request_uniform("gbufferProjection"),
                    "gl_FragData" => {
                        let len = iris_index_after(bytes, end).map_or(1, |index| index + 1);
                        self.frag_data_len = self.frag_data_len.max(len);
                    }
                    "gl_FragColor" => self.wants_frag_color = true,
                    _ => {}
                }
                out.push_str(to);
                return end;
            }
        }
        if IRIS_FIXED_FUNCTION_STATE.contains(&ident) {
            self.note_fixed_function(ident, line_no);
        }
        out.push_str(ident);
        end
    }

    /// Report fixed-function state the renderer must still map to a vertex
    /// input, once per program.
    fn note_fixed_function(&mut self, ident: &str, line_no: usize) {
        self.note(
            IrisGlslSeverity::Warning,
            IrisGlslDiagnosticCode::FixedFunctionState {
                name: ident.to_owned(),
            },
            line_no,
            format!(
                "fixed-function builtin {ident} has no wgpu equivalent; the renderer must supply it as a vertex input"
            ),
        );
    }

    /// Insert the declarations a rewrite depends on, after the leading
    /// `#version`/`#extension` header block.
    fn insert_declarations(&mut self, lines: &mut Vec<String>) {
        let mut declarations: Vec<String> = Vec::new();
        for &(name, glsl_type) in IRIS_INJECTABLE_UNIFORMS {
            if self.inject_uniforms.contains(name) && !self.declared_uniforms.contains(name) {
                declarations.push(format!("uniform {glsl_type} {name};"));
            }
        }
        if self.stage == ShaderKind::Fragment {
            if self.wants_frag_color {
                declarations.push("out vec4 megu_FragColor;".to_owned());
                self.count(IrisGlslRewrite::FragmentOutput);
            }
            if self.frag_data_len > 0 {
                let len = self.frag_data_len.max(self.target_count).max(1);
                declarations.push(format!("out vec4 megu_FragData[{len}];"));
                self.count(IrisGlslRewrite::FragmentOutput);
            }
        }
        if declarations.is_empty() {
            return;
        }
        let mut header = 0;
        for line in lines.iter() {
            let trimmed = line.trim_start();
            if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with('#') {
                header += 1;
            } else {
                break;
            }
        }
        for (offset, declaration) in declarations.into_iter().enumerate() {
            lines.insert(header + offset, declaration);
        }
    }

    fn into_report(self) -> IrisGlslCompatReport {
        let mut report = self.report;
        report.emitted_version = report
            .declared_version
            .map_or(IRIS_TARGET_GLSL_VERSION, |declared| {
                declared.max(IRIS_TARGET_GLSL_VERSION)
            });
        report.required.min_glsl_version = report.declared_version.unwrap_or(0);
        report.route = if report.has_errors() {
            IrisWgslRoute::Unsupported
        } else if report.required.compute
            || report.required.ssbo
            || report.required.custom_images
        {
            IrisWgslRoute::ComputeSsbo
        } else {
            IrisWgslRoute::StandardGraphics
        };
        report
    }
}

/// Normalize one GLSL translation unit of an Iris 1.7+ / OptiFine shaderpack
/// into the shape wgpu pipelines consume, and classify what it needs.
///
/// The rewrite is total and lexical: it never fails and never guesses. It
///
/// * injects the caller's `#define` option overrides (`None` disables the
///   define, `Some("")` enables it bare, `Some(value)` sets the value),
/// * normalizes `#version` to at least [`IRIS_TARGET_GLSL_VERSION`] core,
/// * restates the GLSL 1.20-era `attribute`/`varying` qualifiers and
///   `texture2D`/`textureCube`/`texture2DLod`/... sample functions in modern
///   core vocabulary (`shadow2D`-class comparison builtins fail closed because
///   no wgpu fetch reproduces their `vec4` result),
/// * maps `gl_ModelViewProjectionMatrix`, `gl_ModelViewMatrix`,
///   `gl_ProjectionMatrix` and `ftransform()` onto the standard Iris uniforms
///   and injects those uniform declarations when the pack lacks them,
/// * turns `gl_FragColor` / `gl_FragData[n]` into declared fragment outputs,
/// * classifies compute/storage/storage-image usage as
///   [`IrisWgslRoute::ComputeSsbo`] and fails closed
///   ([`IrisWgslRoute::Unsupported`]) on `#extension` directives and
///   constructs wgpu has no equivalent for.
///
/// Anything the renderer still has to do (fixed-function vertex inputs) is
/// reported as a [`IrisGlslDiagnostic`], never silently dropped.
///
/// `options.profile` is ignored: profiles are resolved against
/// `shaders.properties` by [`plan_shader_pipeline_with_options`] and reach
/// here flattened into [`ShaderOptionOverrides::options`].
pub fn preprocess_iris_glsl_for_wgpu(
    src: &str,
    options: &ShaderOptionOverrides,
    stage: ShaderKind,
) -> IrisTranslatedShader {
    let mut state = IrisTranslationState::new(stage, src);
    if stage == ShaderKind::Compute {
        state.report.required.compute = true;
        state.note(
            IrisGlslSeverity::Info,
            IrisGlslDiagnosticCode::ComputeStage,
            0,
            "compute program runs as a wgpu compute pipeline dispatch".to_owned(),
        );
    }
    let mut lines: Vec<String> = Vec::new();
    let mut saw_version = false;
    for (index, line) in src.split('\n').enumerate() {
        let line_no = index + 1;
        if let Some(replacement) = iris_define_override(line, &options.options) {
            lines.push(replacement);
            continue;
        }
        let trimmed = line.trim_start();
        let Some(directive) = trimmed.strip_prefix('#').map(str::trim_start) else {
            state.scan_declaration(line, line_no);
            lines.push(state.rewrite_line(line, line_no));
            continue;
        };
        if let Some(rest) = directive.strip_prefix("version") {
            saw_version = true;
            match iris_parse_version(rest) {
                Some((version, profile)) => {
                    state.report.declared_version = Some(version);
                    state.report.version_profile = profile;
                    if version < IRIS_TARGET_GLSL_VERSION {
                        state.count(IrisGlslRewrite::VersionNormalized);
                        lines.push(iris_version_line(line, IRIS_TARGET_GLSL_VERSION));
                    } else {
                        lines.push(line.to_owned());
                    }
                }
                None => {
                    state.count(IrisGlslRewrite::VersionNormalized);
                    state.note(
                        IrisGlslSeverity::Warning,
                        IrisGlslDiagnosticCode::UnsupportedConstruct {
                            what: "#version".to_owned(),
                        },
                        line_no,
                        "malformed #version directive normalized to GLSL 450 core".to_owned(),
                    );
                    lines.push(iris_version_line(line, IRIS_TARGET_GLSL_VERSION));
                }
            }
            continue;
        }
        if let Some(rest) = directive.strip_prefix("extension") {
            state.note_extension(rest, line_no);
            lines.push(line.to_owned());
            continue;
        }
        if directive.starts_with("define") {
            lines.push(state.rewrite_define_body(line, line_no));
            continue;
        }
        lines.push(line.to_owned());
    }
    if !saw_version {
        state.count(IrisGlslRewrite::VersionNormalized);
        lines.insert(0, format!("#version {} core", IRIS_TARGET_GLSL_VERSION));
    }
    state.insert_declarations(&mut lines);
    IrisTranslatedShader {
        source: lines.join("\n"),
        report: state.into_report(),
    }
}

/// Canonical Iris bind-group layout plus the GLSL-to-wgpu verdict of every
/// stage of one program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IrisProgramBridge {
    /// Program name (`gbuffers_terrain`, `composite1`, `begin`, `final`, ...).
    pub pass: String,
    /// Pipeline stage the program runs in.
    pub stage: PipelineStage,
    /// Union of the program's uniforms and samplers on the canonical layout.
    pub layout: IrisUniformBindingPlan,
    /// Worst route across the program's shader stages.
    pub route: IrisWgslRoute,
    /// Merged capability requirement of the program's stages.
    pub required: IrisRequiredCapabilities,
    /// One verdict per shader stage kind, in stage-kind order.
    pub stages: BTreeMap<ShaderKind, IrisGlslCompatReport>,
    /// `"<program>.<ext>: <message>"` diagnostics, sorted and deduplicated.
    pub diagnostics: Vec<String>,
}

impl IrisProgramBridge {
    /// Whether every stage of the program translates to a wgpu pipeline.
    pub fn is_compatible(&self) -> bool {
        self.route != IrisWgslRoute::Unsupported
    }

    /// Verdict of one shader stage kind.
    pub fn stage_report(&self, kind: ShaderKind) -> Option<&IrisGlslCompatReport> {
        self.stages.get(&kind)
    }

    /// Reasons this program cannot run on `caps`, prefixed with the program
    /// name so a multi-program pack stays readable.
    pub fn missing(&self, caps: &GpuShaderCaps) -> Vec<String> {
        let mut missing: Vec<String> = self
            .required
            .missing(caps)
            .into_iter()
            .map(|reason| format!("{}: {reason}", self.pass))
            .collect();
        missing.sort();
        missing.dedup();
        missing
    }
}

/// Pack-wide Iris bridge: one shared bind-group layout, the merged capability
/// requirement, and every program's classification.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IrisBridgePlan {
    /// Canonical layout of every standard Iris resource the pack references.
    pub layout: IrisUniformBindingPlan,
    /// Merged capability requirement of every program.
    pub required: IrisRequiredCapabilities,
    /// Worst route across every program.
    pub route: IrisWgslRoute,
    /// Per-program bridges in pipeline order.
    pub programs: Vec<IrisProgramBridge>,
}

impl IrisBridgePlan {
    /// The bridge of the program named `name`.
    pub fn program(&self, name: &str) -> Option<&IrisProgramBridge> {
        self.programs.iter().find(|program| program.pass == name)
    }

    /// Every program bridge of `stage`, in pipeline order.
    pub fn programs_in_stage(
        &self,
        stage: PipelineStage,
    ) -> impl Iterator<Item = &IrisProgramBridge> {
        self.programs
            .iter()
            .filter(move |program| program.stage == stage)
    }

    /// Whether every program of the pack translates to a wgpu pipeline.
    pub fn is_compatible(&self) -> bool {
        self.route != IrisWgslRoute::Unsupported
    }

    /// Reasons the pack cannot run on `caps`: unmet capabilities, then every
    /// fail-closed per-program diagnostic with its `program.ext` location.
    pub fn missing(&self, caps: &GpuShaderCaps) -> Vec<String> {
        let mut missing = self.required.missing(caps);
        for program in &self.programs {
            for (kind, report) in &program.stages {
                for diagnostic in report.errors() {
                    missing.push(format!(
                        "{}.{}: {}",
                        program.pass,
                        iris_stage_extension(*kind),
                        diagnostic.message
                    ));
                }
            }
        }
        missing.sort();
        missing.dedup();
        missing
    }

    /// Whether `caps` satisfies every program of the pack.
    pub fn is_compatible_with(&self, caps: &GpuShaderCaps) -> bool {
        self.missing(caps).is_empty()
    }

    /// Bind-group layouts ready to create, group 0 (uniforms) first.
    pub fn bind_group_layouts(&self) -> &[IrisBindGroupLayout] {
        &self.layout.groups
    }

    /// One-line summary for logs and the pack UI.
    pub fn summary(&self) -> String {
        format!(
            "route={} programs={} uniforms={} samplers={}",
            self.route.as_str(),
            self.programs.len(),
            self.layout.uniforms.len(),
            self.layout.samplers.len(),
        )
    }
}

/// Plan the canonical Iris bind-group layout and the GLSL-to-wgpu
/// classification of every program in `passes`.
///
/// Each program's sources were already `#include`-expanded by
/// [`plan_shader_pipeline_with_options`]; `overrides` is the resolved
/// `#define` override map those sources were built with, so re-applying it is
/// idempotent and keeps the emitted rewrite identical to the executed source.
pub fn plan_iris_bridge(
    passes: &[ShaderPass],
    overrides: &BTreeMap<String, Option<String>>,
) -> IrisBridgePlan {
    let options = ShaderOptionOverrides {
        profile: None,
        options: overrides.clone(),
    };
    let mut programs = Vec::with_capacity(passes.len());
    let mut required = IrisRequiredCapabilities::default();
    let mut route = IrisWgslRoute::StandardGraphics;
    for pass in passes {
        let mut stages = BTreeMap::new();
        let mut diagnostics = Vec::new();
        let mut program_required = IrisRequiredCapabilities::default();
        let mut program_route = IrisWgslRoute::StandardGraphics;
        for (kind, unit) in &pass.shaders {
            let translated = preprocess_iris_glsl_for_wgpu(&unit.source, &options, *kind);
            for diagnostic in &translated.report.diagnostics {
                diagnostics.push(format!(
                    "{}.{}: {}",
                    pass.name,
                    iris_stage_extension(*kind),
                    diagnostic.message
                ));
            }
            program_required.merge(translated.report.required);
            program_route = program_route.max(translated.report.route);
            stages.insert(*kind, translated.report);
        }
        diagnostics.sort();
        diagnostics.dedup();
        required.merge(program_required);
        route = route.max(program_route);
        programs.push(IrisProgramBridge {
            pass: pass.name.clone(),
            stage: pass.stage,
            layout: IrisUniformBindingPlan::for_sources(
                pass.shaders.values().map(|unit| unit.source.as_str()),
            ),
            route: program_route,
            required: program_required,
            stages,
            diagnostics,
        });
    }
    IrisBridgePlan {
        layout: IrisUniformBindingPlan::for_passes(passes),
        required,
        route,
        programs,
    }
}

#[cfg(test)]
mod iris_bridge_tests {
    use super::*;

    fn memory_pack(entries: &[(&str, &str)]) -> ShaderPackSource {
        ShaderPackSource::from_memory(
            entries
                .iter()
                .map(|(path, body)| ((*path).to_owned(), body.as_bytes().to_vec())),
        )
        .expect("in-memory shaderpack")
    }

    fn overrides(pairs: &[(&str, Option<&str>)]) -> ShaderOptionOverrides {
        ShaderOptionOverrides {
            profile: None,
            options: pairs
                .iter()
                .map(|(key, value)| ((*key).to_owned(), value.map(str::to_owned)))
                .collect(),
        }
    }

    // -- (a) canonical uniform & sampler bind-group layout reflection --------

    #[test]
    fn canonical_iris_uniform_table_assigns_stable_group_zero_slots() {
        assert_eq!(IRIS_UNIFORM_TABLE.len(), 28);
        let names: BTreeSet<&str> = IRIS_UNIFORM_TABLE.iter().map(|(name, _, _)| *name).collect();
        assert_eq!(names.len(), IRIS_UNIFORM_TABLE.len(), "uniform names are unique");
        for expected in [
            "gbufferModelView",
            "gbufferModelViewInverse",
            "gbufferProjection",
            "gbufferProjectionInverse",
            "shadowModelView",
            "shadowProjection",
            "cameraPosition",
            "previousCameraPosition",
            "sunPosition",
            "moonPosition",
            "shadowLightPosition",
            "skyColor",
            "fogColor",
            "worldTime",
            "frameTimeCounter",
            "rainStrength",
            "wetness",
            "viewWidth",
            "viewHeight",
            "near",
            "far",
            "renderStage",
            "heldItemId",
            "heldBlockLightValue",
            "heldItemId2",
            "heldBlockLightValue2",
            "entityId",
            "blockEntityId",
        ] {
            assert!(names.contains(expected), "canonical uniform {expected}");
        }
        assert_eq!(
            iris_uniform_slot("gbufferModelView"),
            Some((0, 0, IrisUniformType::Mat4, IrisUniformBlock::Camera))
        );
        assert_eq!(
            iris_uniform_slot("gbufferProjection"),
            Some((0, 2, IrisUniformType::Mat4, IrisUniformBlock::Camera))
        );
        assert_eq!(
            iris_uniform_slot("shadowModelView"),
            Some((0, 4, IrisUniformType::Mat4, IrisUniformBlock::ShadowCamera))
        );
        assert_eq!(
            iris_uniform_slot("sunPosition"),
            Some((0, 8, IrisUniformType::Vec3, IrisUniformBlock::Celestial))
        );
        assert_eq!(
            iris_uniform_slot("worldTime"),
            Some((0, 13, IrisUniformType::Int, IrisUniformBlock::Time))
        );
        assert_eq!(
            iris_uniform_slot("renderStage"),
            Some((0, 21, IrisUniformType::Int, IrisUniformBlock::Framebuffer))
        );
        assert_eq!(
            iris_uniform_slot("blockEntityId"),
            Some((0, 27, IrisUniformType::Int, IrisUniformBlock::Entity))
        );
        assert_eq!(iris_uniform_slot("notAnIrisUniform"), None);
        assert_eq!(IrisUniformType::Mat4.std140_bytes(), 64);
        assert_eq!(IrisUniformType::Vec3.std140_bytes(), 16);
    }

    #[test]
    fn colortex_depthtex_shadowtex_and_noise_samplers_keep_fixed_texture_slots() {
        assert_eq!(
            iris_sampler_slot("colortex0"),
            Some((1, 0, IrisSamplerSemantic::Color(0)))
        );
        assert_eq!(
            iris_sampler_slot("colortex15"),
            Some((1, 15, IrisSamplerSemantic::Color(15)))
        );
        assert_eq!(iris_sampler_slot("colortex16"), None);
        assert_eq!(
            iris_sampler_slot("depthtex0"),
            Some((1, 16, IrisSamplerSemantic::Depth(0)))
        );
        assert_eq!(
            iris_sampler_slot("depthtex2"),
            Some((1, 18, IrisSamplerSemantic::Depth(2)))
        );
        assert_eq!(iris_sampler_slot("depthtex3"), None);
        assert_eq!(
            iris_sampler_slot("shadowtex0"),
            Some((1, 19, IrisSamplerSemantic::ShadowDepth(0)))
        );
        assert_eq!(
            iris_sampler_slot("shadowtex1"),
            Some((1, 20, IrisSamplerSemantic::ShadowDepth(1)))
        );
        assert_eq!(
            iris_sampler_slot("shadowcolor0"),
            Some((1, 21, IrisSamplerSemantic::ShadowColor(0)))
        );
        assert_eq!(
            iris_sampler_slot("shadowcolor1"),
            Some((1, 22, IrisSamplerSemantic::ShadowColor(1)))
        );
        assert_eq!(
            iris_sampler_slot("noisetex"),
            Some((1, 23, IrisSamplerSemantic::Noise))
        );
        // Classic OptiFine aliases resolve onto the attachment they name.
        assert_eq!(
            iris_sampler_slot("gcolor"),
            Some((1, 0, IrisSamplerSemantic::Color(0)))
        );
        assert_eq!(
            iris_sampler_slot("gdepth"),
            Some((1, 1, IrisSamplerSemantic::Color(1)))
        );
        assert_eq!(
            iris_sampler_slot("gnormal"),
            Some((1, 2, IrisSamplerSemantic::Color(2)))
        );
        assert_eq!(iris_sampler_slot("colortexX"), None);
        assert_eq!(iris_sampler_names().len(), 24);
        assert_eq!(IrisSamplerSemantic::ShadowColor(1).canonical_name(), "shadowcolor1");
    }

    #[test]
    fn binding_plan_reflects_only_referenced_resources_onto_one_shared_layout() {
        let source = "#version 330 compatibility\n\
             uniform mat4 gbufferModelView;\n\
             uniform vec3 sunPosition;\n\
             uniform sampler2D colortex4;\n\
             uniform sampler2D gcolor;\n\
             uniform sampler2D noisetex;\n\
             void main(){}\n";
        let plan = IrisUniformBindingPlan::for_source(source);
        let uniforms: Vec<(&str, u32)> = plan
            .uniforms
            .iter()
            .map(|binding| (binding.name.as_str(), binding.binding))
            .collect();
        assert_eq!(
            uniforms,
            vec![("gbufferModelView", 0u32), ("sunPosition", 8u32)]
        );
        let samplers: Vec<(&str, u32)> = plan
            .samplers
            .iter()
            .map(|binding| (binding.name.as_str(), binding.binding))
            .collect();
        assert_eq!(
            samplers,
            vec![
                ("colortex0", 0u32),
                ("colortex4", 4u32),
                ("noisetex", 23u32)
            ]
        );
        let gcolor = plan.sampler("colortex0").expect("colortex0 slot");
        assert_eq!(gcolor.aliases, vec!["gcolor".to_owned()]);
        assert_eq!(gcolor.semantic, IrisSamplerSemantic::Color(0));

        let uniform_group = plan.group(IRIS_UNIFORM_GROUP).expect("uniform group");
        assert_eq!(uniform_group.label, "uniforms");
        assert_eq!(uniform_group.entries.len(), 2);
        assert_eq!(
            uniform_group.entries[0].kind,
            IrisBindingKind::Uniform(IrisUniformType::Mat4)
        );
        let texture_group = plan.group(IRIS_SAMPLER_GROUP).expect("texture group");
        assert_eq!(texture_group.label, "textures");
        assert_eq!(texture_group.entries.len(), 3);
        assert_eq!(
            texture_group.entries[0].kind,
            IrisBindingKind::SampledTexture(IrisSamplerSemantic::Color(0))
        );
        assert_eq!(plan.entry_count(), 5);

        // A program that references nothing standard binds nothing.
        assert!(IrisUniformBindingPlan::for_source("#version 330\nvoid main(){}\n").is_empty());
    }

    // -- (b) option #define injection & compatibility macro rewrite ---------

    #[test]
    fn option_overrides_inject_defines_and_legacy_sample_functions_are_rewritten() {
        let source = "#version 120\n\
             // #define BLOOM\n\
             #define SHADOW_RES 512\n\
             uniform sampler2D gcolor;\n\
             void main() {\n\
             \x20   gl_FragData[0] = texture2D(gcolor, vec2(0.0));\n\
             }\n";
        let selection = overrides(&[("BLOOM", Some("")), ("SHADOW_RES", Some("2048"))]);
        let translated = preprocess_iris_glsl_for_wgpu(source, &selection, ShaderKind::Fragment);
        let out = &translated.source;
        assert!(out.starts_with("#version 450 core"), "got {out}");
        assert!(out.contains("#define BLOOM\n"), "got {out}");
        assert!(out.contains("#define SHADOW_RES 2048\n"), "got {out}");
        assert!(!out.contains("texture2D"), "got {out}");
        assert!(out.contains("megu_FragData[0] = texture(gcolor, vec2(0.0));"));
        assert!(out.contains("out vec4 megu_FragData[1];"), "got {out}");

        let report = &translated.report;
        assert_eq!(report.declared_version, Some(120));
        assert_eq!(report.emitted_version, IRIS_TARGET_GLSL_VERSION);
        assert_eq!(report.version_profile, None);
        assert_eq!(report.rewrite_count(IrisGlslRewrite::VersionNormalized), 1);
        assert_eq!(report.rewrite_count(IrisGlslRewrite::LegacyFunction), 1);
        assert_eq!(report.rewrite_count(IrisGlslRewrite::LegacyBuiltin), 1);
        assert_eq!(report.rewrite_count(IrisGlslRewrite::FragmentOutput), 1);
        assert_eq!(report.route, IrisWgslRoute::StandardGraphics);
        assert!(report.is_compatible());
        // The pack's own requirement stays the version it declared.
        assert_eq!(report.required.min_glsl_version, 120);
    }

    #[test]
    fn disabled_and_valued_option_overrides_round_trip_the_define_convention() {
        let source = "#version 330 compatibility\n\
             #define FOG 1\n\
             #define AO\n\
             void main(){}\n";
        let selection = overrides(&[("FOG", None), ("AO", Some(""))]);
        let out = preprocess_iris_glsl_for_wgpu(source, &selection, ShaderKind::Fragment).source;
        assert!(out.contains("// #define FOG"), "got {out}");
        assert!(!out.contains("#define FOG 1"));
        assert!(out.contains("#define AO"), "got {out}");
    }

    #[test]
    fn legacy_vertex_builtins_rewrite_onto_the_canonical_iris_uniforms() {
        let source = "#version 120\n\
             attribute vec3 megu_pos;\n\
             varying vec2 uv;\n\
             void main() {\n\
             \x20   gl_Position = gl_ModelViewProjectionMatrix * vec4(megu_pos, 1.0);\n\
             \x20   uv = vec2(0.0);\n\
             }\n";
        let translated =
            preprocess_iris_glsl_for_wgpu(source, &ShaderOptionOverrides::default(), ShaderKind::Vertex);
        let out = &translated.source;
        assert!(out.contains("in vec3 megu_pos;"), "got {out}");
        assert!(out.contains("out vec2 uv;"), "got {out}");
        assert!(
            out.contains("(gbufferProjection * gbufferModelView) * vec4(megu_pos, 1.0)"),
            "got {out}"
        );
        assert!(out.contains("uniform mat4 gbufferProjection;"), "got {out}");
        assert!(out.contains("uniform mat4 gbufferModelView;"), "got {out}");
        assert_eq!(
            translated.report.rewrite_count(IrisGlslRewrite::LegacyKeyword),
            2
        );
        assert_eq!(
            translated.report.rewrite_count(IrisGlslRewrite::LegacyBuiltin),
            1
        );
        assert!(translated.report.is_compatible());
    }

    #[test]
    fn ftransform_and_frag_color_normalize_and_report_fixed_function_state() {
        let vertex = "#version 120\n\
             void main() {\n\
             \x20   vec4 p = gl_Vertex;\n\
             \x20   gl_Position = ftransform();\n\
             }\n";
        let translated =
            preprocess_iris_glsl_for_wgpu(vertex, &ShaderOptionOverrides::default(), ShaderKind::Vertex);
        assert!(translated
            .source
            .contains("(gbufferProjection * gbufferModelView * gl_Vertex)"));
        assert!(translated.report.diagnostics.iter().any(|diagnostic| {
            diagnostic.severity == IrisGlslSeverity::Warning
                && diagnostic.code
                    == IrisGlslDiagnosticCode::FixedFunctionState {
                        name: "gl_Vertex".to_owned(),
                    }
        }));
        assert!(translated.report.is_compatible());

        let fragment = "#version 120\n\
             uniform sampler2D colortex0;\n\
             void main() { gl_FragColor = texture2D(colortex0, vec2(0.0)); }\n";
        let translated = preprocess_iris_glsl_for_wgpu(
            fragment,
            &ShaderOptionOverrides::default(),
            ShaderKind::Fragment,
        );
        assert!(translated.source.contains("out vec4 megu_FragColor;"));
        assert!(translated
            .source
            .contains("megu_FragColor = texture(colortex0, vec2(0.0));"));
        assert!(translated.report.is_compatible());
    }

    #[test]
    fn unit_without_a_version_directive_is_normalized_and_declared_resources_survive() {
        let translated = preprocess_iris_glsl_for_wgpu(
            "void main(){}\n",
            &ShaderOptionOverrides::default(),
            ShaderKind::Fragment,
        );
        assert_eq!(translated.source, "#version 450 core\nvoid main(){}\n");
        assert_eq!(translated.report.declared_version, None);
        assert_eq!(translated.report.required.min_glsl_version, 0);
        assert_eq!(
            translated.report.rewrite_count(IrisGlslRewrite::VersionNormalized),
            1
        );
    }

    // -- (c) compute/SSBO and unsupported-construct classification ----------

    #[test]
    fn glsl_460_compute_ssbo_program_classifies_as_compute_ssbo_instead_of_failing() {
        let source = "#version 460 core\n\
             layout(std430, binding = 0) buffer VoxelCells { vec4 cells[]; };\n\
             const ivec3 workGroups = ivec3(8, 8, 1);\n\
             void main() {}\n";
        let translated =
            preprocess_iris_glsl_for_wgpu(source, &ShaderOptionOverrides::default(), ShaderKind::Compute);
        let report = &translated.report;
        assert_eq!(report.route, IrisWgslRoute::ComputeSsbo);
        assert!(report.required.compute);
        assert!(report.required.ssbo);
        assert!(!report.required.custom_images);
        assert_eq!(report.emitted_version, 460);
        assert!(translated.source.contains("#version 460 core"));
        assert!(report.is_compatible());
        assert!(report.is_compatible_with(&GpuShaderCaps::compute_ssbo()));
        assert!(!report.is_compatible_with(&GpuShaderCaps::legacy_opengl()));
        let missing = report.missing(&GpuShaderCaps::legacy_opengl());
        assert!(missing.iter().any(|reason| reason.contains("compute shaders required")));
        assert!(missing
            .iter()
            .any(|reason| reason.contains("shader storage buffers (SSBO) required")));
        assert!(missing.iter().any(|reason| reason.contains("GLSL 460 required")));
        assert_eq!(
            report.diagnostics.first().map(|diagnostic| diagnostic.line),
            Some(0)
        );
    }

    #[test]
    fn storage_images_require_custom_images_and_atomic_counters_fail_closed() {
        let image = "#version 460\n\
             layout(rgba16f, binding = 0) uniform image3D voxelVolume;\n\
             void main() { imageStore(voxelVolume, ivec3(0), vec4(0.0)); }\n";
        let translated =
            preprocess_iris_glsl_for_wgpu(image, &ShaderOptionOverrides::default(), ShaderKind::Compute);
        assert!(translated.report.required.custom_images);
        assert_eq!(translated.report.route, IrisWgslRoute::ComputeSsbo);
        assert!(!translated
            .report
            .is_compatible_with(&GpuShaderCaps::legacy_opengl()));
        assert!(translated
            .report
            .is_compatible_with(&GpuShaderCaps::compute_ssbo()));

        let counters = "#version 460\n\
             layout(binding = 0) uniform atomic_uint visitors;\n\
             void main() {}\n";
        let translated = preprocess_iris_glsl_for_wgpu(
            counters,
            &ShaderOptionOverrides::default(),
            ShaderKind::Compute,
        );
        assert_eq!(translated.report.route, IrisWgslRoute::Unsupported);
        assert!(!translated.report.is_compatible());
    }

    #[test]
    fn unsupported_extension_fails_closed_with_a_per_program_diagnostic() {
        let source = "#version 460 core\n\
             #extension GL_NV_gpu_shader5 : require\n\
             void main() {}\n";
        let translated = preprocess_iris_glsl_for_wgpu(
            source,
            &ShaderOptionOverrides::default(),
            ShaderKind::Fragment,
        );
        assert_eq!(translated.report.route, IrisWgslRoute::Unsupported);
        assert!(!translated.report.is_compatible());
        let error = translated.report.errors().next().expect("one error");
        assert_eq!(
            error.code,
            IrisGlslDiagnosticCode::UnsupportedExtension {
                name: "GL_NV_gpu_shader5".to_owned(),
            }
        );
        assert_eq!(error.line, 2);
        assert_eq!(
            error.render("composite.fsh"),
            "composite.fsh:2: unsupported GLSL extension GL_NV_gpu_shader5: no wgpu equivalent"
        );

        // Promoted core extensions stay compatible.
        let promoted = preprocess_iris_glsl_for_wgpu(
            "#version 460\n#extension GL_ARB_gpu_shader5 : enable\nvoid main() {}\n",
            &ShaderOptionOverrides::default(),
            ShaderKind::Fragment,
        );
        assert_eq!(promoted.report.route, IrisWgslRoute::StandardGraphics);
        assert!(promoted.report.is_compatible());

        // Capability-class extensions classify instead of failing.
        let compute = preprocess_iris_glsl_for_wgpu(
            "#version 460\n#extension GL_ARB_compute_shader : require\nvoid main() {}\n",
            &ShaderOptionOverrides::default(),
            ShaderKind::Fragment,
        );
        assert!(compute.report.required.compute);
        assert_eq!(compute.report.route, IrisWgslRoute::ComputeSsbo);
    }

    // -- pack-level projection ---------------------------------------------

    #[test]
    fn pack_bridge_plan_orders_programs_on_one_layout_and_gates_activation() {
        let pack = memory_pack(&[
            (
                "shaders/composite.vsh",
                "#version 120\nvoid main(){ gl_Position = vec4(0.0); }\n",
            ),
            (
                "shaders/composite.fsh",
                "#version 120\nuniform sampler2D colortex0;\nvoid main(){ gl_FragColor = texture2D(colortex0, vec2(0.0)); }\n",
            ),
            (
                "shaders/final.vsh",
                "#version 330 compatibility\nvoid main(){ gl_Position = vec4(0.0); }\n",
            ),
            (
                "shaders/final.fsh",
                "#version 330 compatibility\nuniform sampler2D colortex0;\nuniform vec3 sunPosition;\nvoid main(){ gl_FragColor = texture(colortex0, vec2(0.0)); }\n",
            ),
        ]);
        let plan = plan_shader_pipeline(
            &pack,
            PackDimension::Overworld,
            &GpuShaderCaps::legacy_opengl(),
        )
        .expect("planned pack");
        assert_eq!(plan.iris_route(), IrisWgslRoute::StandardGraphics);
        assert!(plan.iris.is_compatible_with(&GpuShaderCaps::legacy_opengl()));
        assert_eq!(plan.iris.programs.len(), 2);
        assert_eq!(plan.iris.programs[0].pass, "composite");
        assert_eq!(plan.iris.programs[1].pass, "final");

        let composite = plan.iris_program("composite").expect("composite bridge");
        assert_eq!(composite.stage, PipelineStage::Composite);
        assert_eq!(composite.route, IrisWgslRoute::StandardGraphics);
        assert_eq!(
            composite
                .stage_report(ShaderKind::Fragment)
                .expect("fragment verdict")
                .declared_version,
            Some(120)
        );
        assert!(composite.layout.sampler("colortex0").is_some());

        let final_pass = plan.iris_program("final").expect("final bridge");
        assert_eq!(
            final_pass
                .stage_report(ShaderKind::Fragment)
                .expect("fragment verdict")
                .rewrite_count(IrisGlslRewrite::LegacyFunction),
            0
        );

        // One shared layout covers every program of the pack.
        assert_eq!(plan.iris.layout.samplers.len(), 1);
        assert_eq!(plan.iris.layout.uniforms.len(), 1);
        assert_eq!(plan.iris.layout.uniform("sunPosition").map(|u| u.binding), Some(8));
        assert_eq!(
            plan.iris.bind_group_layouts().len(),
            2,
            "uniform and texture groups"
        );

        // An untranslatable extension fails the whole pack closed, with the
        // offending program named in the diagnostics.
        let bad = memory_pack(&[
            (
                "shaders/composite.vsh",
                "#version 460 core\nvoid main(){ gl_Position = vec4(0.0); }\n",
            ),
            (
                "shaders/composite.fsh",
                "#version 460 core\n#extension GL_AMD_shader_explicit_vertex_parameter : require\nvoid main(){}\n",
            ),
        ]);
        let plan =
            plan_shader_pipeline(&bad, PackDimension::Overworld, &GpuShaderCaps::compute_ssbo())
                .expect("planned pack");
        assert!(!plan.is_compatible());
        assert_eq!(plan.iris_route(), IrisWgslRoute::Unsupported);
        assert!(plan.compatibility.missing().iter().any(|reason| {
            reason.contains("composite.fsh")
                && reason.contains("GL_AMD_shader_explicit_vertex_parameter")
        }));
    }

    #[test]
    fn define_bodies_are_rewritten_without_renaming_the_macro() {
        let source = "#version 120\n\
             #define SAMPLE texture2D(gcolor, vec2(0.0))\n\
             void main(){ gl_FragColor = SAMPLE; }\n";
        let translated = preprocess_iris_glsl_for_wgpu(
            source,
            &ShaderOptionOverrides::default(),
            ShaderKind::Fragment,
        );
        assert!(
            translated
                .source
                .contains("#define SAMPLE texture(gcolor, vec2(0.0))"),
            "got {}",
            translated.source
        );
        assert_eq!(
            translated.report.rewrite_count(IrisGlslRewrite::LegacyFunction),
            1
        );
        assert!(translated.report.is_compatible());
    }

    #[test]
    fn classic_comparison_shadow_builtin_fails_closed_instead_of_changing_type() {
        let source = "#version 120\n\
             uniform sampler2DShadow shadowtex0;\n\
             void main(){ gl_FragColor = shadow2D(shadowtex0, vec3(0.5)); }\n";
        let translated = preprocess_iris_glsl_for_wgpu(
            source,
            &ShaderOptionOverrides::default(),
            ShaderKind::Fragment,
        );
        assert_eq!(translated.report.route, IrisWgslRoute::Unsupported);
        assert!(translated.report.errors().any(|diagnostic| {
            diagnostic.code
                == IrisGlslDiagnosticCode::UnsupportedConstruct {
                    what: "shadow2D (comparison sampler builtin)".to_owned(),
                }
        }));
        assert!(translated.source.contains("shadow2D("));
    }
}
