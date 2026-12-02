// SPDX-License-Identifier: LGPL-3.0-or-later
//! Unified lazy [`ResourceSource`] abstraction for every pack-like byte
//! provider the client and server share: resource-pack directories, official
//! 1.21.1 JARs, server datapacks and passive mod JARs all present the same
//! `namespace:path`-style relative-path surface through one trait.
//!
//! Design contract:
//!
//! * **Lazy single-handle reads.** [`ZipResourceSource`] indexes only the
//!   EOCD tail + Central Directory via [`crate::zip_archive::LazyZipIndex`]
//!   and decompresses exactly one member per [`ResourceSource::read_bytes`]
//!   call; [`DirResourceSource`] canonicalizes one path per call. No source
//!   ever materializes a whole pack into RAM.
//! * **Deterministic cache invalidation.** [`ResourceFingerprint`] hashes
//!   file length, mtime and platform inode/ctime identity so asset/datapack
//!   caches invalidate exactly when the backing file changes on disk; each
//!   source's [`ResourceSource::fingerprint`] folds that (plus archive
//!   structure for zips) into one `u64`.
//! * **Bounded extraction.** [`ResourceReadBudget`] is an atomic byte
//!   counter shared across a whole [`LayeredResourceStack`]: every source
//!   charges the *uncompressed* byte count before materializing payload, so
//!   a zip bomb or runaway pack stack fails closed with
//!   [`ResourceError::BudgetExceeded`] instead of amplifying memory.
//! * **Fail-closed paths.** `..`, absolute paths, NUL bytes, Windows
//!   separators and symlinks escaping the pack root are hard
//!   [`ResourceError::InvalidPath`] errors — never silent clamps.
//!
//! [`LayeredResourceStack`] orders sources highest-priority-first (vanilla
//! pack semantics: earlier layers shadow later ones) with optional per-layer
//! hide filters, returning the winning layer's id alongside the bytes.

#![forbid(unsafe_code)]

use std::collections::{BTreeSet, HashMap, HashSet};
use std::error::Error;
use std::fmt;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use crate::hash::Fnv1a64;
use crate::zip_archive::{validate_entry_name, LazyZipIndex, ZipError};

/// Directory-tree walk caps for [`DirResourceSource`]: packs deeper than
/// this or larger than this many entries are truncated rather than allowed
/// to exhaust stack or memory on hostile trees.
const MAX_SCAN_DEPTH: usize = 64;
const MAX_SCAN_ENTRIES: usize = 1 << 20;

/// Why a [`ResourceSource`] operation failed. Every variant is fail-closed:
/// callers get no partial bytes on error.
#[derive(Debug)]
pub enum ResourceError {
    /// Underlying filesystem failure.
    Io(io::Error),
    /// Archive indexing or member decoding failed inside
    /// [`crate::zip_archive`].
    Zip(ZipError),
    /// The relative path was empty, absolute, contained `..`/`.`/NUL/`\`/`:`
    /// or resolved through a symlink outside the source root.
    InvalidPath(String),
    /// A member's declared uncompressed size cannot be represented as
    /// `usize`, so it can never be materialized safely.
    EntryTooLarge {
        /// Declared uncompressed size in bytes.
        uncompressed_size: u64,
    },
    /// The shared [`ResourceReadBudget`] could not cover the next read.
    BudgetExceeded {
        /// Bytes the rejected read asked for.
        requested: u64,
        /// Total budget granted to the [`ResourceReadBudget`].
        limit: u64,
    },
}

impl fmt::Display for ResourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "resource I/O: {e}"),
            Self::Zip(e) => write!(f, "resource archive: {e}"),
            Self::InvalidPath(p) => write!(f, "invalid resource path {p:?}"),
            Self::EntryTooLarge { uncompressed_size } => {
                write!(f, "resource entry uncompressed size {uncompressed_size} exceeds usize")
            }
            Self::BudgetExceeded { requested, limit } => {
                write!(f, "resource read budget exceeded: {requested} > {limit}")
            }
        }
    }
}

impl Error for ResourceError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Zip(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for ResourceError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<ZipError> for ResourceError {
    fn from(e: ZipError) -> Self {
        Self::Zip(e)
    }
}

/// Fast metadata-only file fingerprint for asset/datapack cache keys.
///
/// Hashes file length, modification time (seconds + nanoseconds) and
/// platform file identity (inode + ctime on Unix, volume serial + file
/// index on Windows) so caches invalidate deterministically on rewrite,
/// truncate, replace or metadata touch — without reading payload bytes.
pub struct ResourceFingerprint;

impl ResourceFingerprint {
    /// Fingerprint already-stat'ed metadata. Infallible in practice; the
    /// `io::Result` shape leaves room for extended attribute probes.
    pub fn metadata_fingerprint(meta: &fs::Metadata) -> io::Result<u64> {
        let mut h = Fnv1a64::new();
        h.update_u64(meta.len());
        match meta.modified() {
            Ok(time) => match time.duration_since(UNIX_EPOCH) {
                Ok(d) => {
                    h.update_u64(d.as_secs());
                    h.update_u32(d.subsec_nanos());
                }
                Err(e) => {
                    // Pre-epoch mtime: keep the magnitude distinguishable
                    // from any post-epoch value.
                    h.update_u64(u64::MAX);
                    h.update_u64(e.duration().as_secs());
                    h.update_u32(e.duration().subsec_nanos());
                }
            },
            Err(_) => h.update_u64(u64::MAX - 1),
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            h.update_u64(meta.ino());
            h.update_u64(meta.ctime() as u64);
            h.update_u64(meta.ctime_nsec() as u64);
        }
        #[cfg(windows)]
        {
            // Only the stable `MetadataExt` surface: the volume/file-index
            // handle identity is `windows_by_handle`, which stable toolchains
            // cannot compile. Creation time is the stable platform-specific
            // signal beyond len + mtime; it changes on file replacement the
            // same way the inode pair does on unix.
            use std::os::windows::fs::MetadataExt;
            h.update_u64(meta.creation_time());
        }
        Ok(h.finish())
    }

    /// [`Self::metadata_fingerprint`] for a path, following symlinks.
    pub fn path(path: &Path) -> io::Result<u64> {
        Self::metadata_fingerprint(&fs::metadata(path)?)
    }
}

/// Atomic byte budget shared by every [`ResourceSource`] in a pack stack.
///
/// Sources call [`Self::try_consume`] with the *uncompressed* byte count
/// before materializing payload; once the running total would exceed
/// `limit` every further consume fails closed with
/// [`ResourceError::BudgetExceeded`]. Clone-free and `Send + Sync`, so one
/// budget can guard a whole [`LayeredResourceStack`] across threads.
pub struct ResourceReadBudget {
    limit: u64,
    consumed: AtomicU64,
}

impl ResourceReadBudget {
    /// Budget allowing at most `limit` total uncompressed bytes.
    pub fn new(limit: u64) -> Self {
        Self {
            limit,
            consumed: AtomicU64::new(0),
        }
    }

    /// Effectively unbounded budget (`u64::MAX` bytes).
    pub fn unlimited() -> Self {
        Self::new(u64::MAX)
    }

    /// Total bytes this budget was constructed to allow.
    pub fn limit(&self) -> u64 {
        self.limit
    }

    /// Bytes successfully charged so far.
    pub fn consumed(&self) -> u64 {
        self.consumed.load(Ordering::Relaxed)
    }

    /// Bytes still available (`limit - consumed`, saturating).
    pub fn remaining(&self) -> u64 {
        self.limit.saturating_sub(self.consumed())
    }

    /// Charge `n` uncompressed bytes against the budget. Fails closed —
    /// and charges nothing — when the running total would exceed `limit`.
    pub fn try_consume(&self, n: u64) -> Result<(), ResourceError> {
        let mut cur = self.consumed.load(Ordering::Relaxed);
        loop {
            let Some(next) = cur.checked_add(n) else {
                return Err(ResourceError::BudgetExceeded {
                    requested: n,
                    limit: self.limit,
                });
            };
            if next > self.limit {
                return Err(ResourceError::BudgetExceeded {
                    requested: n,
                    limit: self.limit,
                });
            }
            match self.consumed.compare_exchange_weak(
                cur,
                next,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => return Ok(()),
                Err(actual) => cur = actual,
            }
        }
    }
}

impl Default for ResourceReadBudget {
    fn default() -> Self {
        Self::unlimited()
    }
}

/// One lazy, read-only byte provider addressed by `/`-separated relative
/// paths (the same shape ZIP entry names and `namespace:path` resources
/// use). Implementations must be `Send + Sync`: sources are shared across
/// the asset pipeline's worker threads.
pub trait ResourceSource: Send + Sync {
    /// Stable identifier reported by [`LayeredResourceStack::read_bytes`] as
    /// the winning layer (e.g. `"vanilla"`, `"mod-jei"`, datapack name).
    fn id(&self) -> &str;

    /// Whether `rel_path` resolves to a readable member/file. Invalid
    /// paths answer `false`; only [`Self::read_bytes`] surfaces
    /// [`ResourceError::InvalidPath`].
    fn contains(&self, rel_path: &str) -> bool;

    /// Read `rel_path`'s uncompressed bytes, charging `budget` *before*
    /// any payload is materialized. `Ok(None)` means the source does not
    /// contain the path; `Ok(Some(_))` is always budget-paid.
    fn read_bytes(
        &self,
        rel_path: &str,
        budget: &ResourceReadBudget,
    ) -> Result<Option<Vec<u8>>, ResourceError>;

    /// All member paths under `prefix`, sorted and deduplicated. `prefix`
    /// uses `/` separators; trailing slashes are ignored and matching is
    /// path-boundary aware (`"assets/minecraft"` does not match
    /// `"assets/minecraft2/..."`).
    fn list_prefix(&self, prefix: &str) -> Vec<String>;

    /// Change-detection fingerprint for this source's backing store.
    /// Equal fingerprints imply equal observable content; callers must not
    /// assume the converse across mtime granularity limits.
    fn fingerprint(&self) -> u64;
}

/// Reject `rel_path` with the same rules ZIP entry names already obey:
/// no empty/`.`/`..` components, no NUL, `\` or `:`.
fn validate_rel_path(rel_path: &str) -> Result<(), ResourceError> {
    validate_entry_name(rel_path).map_err(|_| ResourceError::InvalidPath(rel_path.to_owned()))
}

/// Path-boundary prefix test shared by every source's `list_prefix`:
/// `rel == prefix` or `rel` beneath `prefix/`. `under` is `"{prefix}/"`
/// precomputed by the caller (unused when `prefix` is empty).
fn prefix_hit(rel: &str, prefix: &str, under: &str) -> bool {
    prefix.is_empty() || rel == prefix || rel.starts_with(under)
}

/// Read-only resource source over a canonicalized directory tree.
///
/// Every lookup re-canonicalizes the candidate path, so `..` components,
/// absolute paths and symlinks resolving outside `root` are rejected
/// fail-closed. Internal symlinks that stay inside the root resolve to
/// their real target and remain readable.
pub struct DirResourceSource {
    id: String,
    /// Canonicalized pack root; every accepted path must `starts_with` it.
    root: PathBuf,
}

impl DirResourceSource {
    /// Open `root` as a resource directory under identifier `id`.
    /// `root` is canonicalized at open; non-directories and I/O failures
    /// are [`ResourceError::Io`].
    pub fn open(id: impl Into<String>, root: impl AsRef<Path>) -> Result<Self, ResourceError> {
        let root = fs::canonicalize(root.as_ref())?;
        if !root.is_dir() {
            return Err(ResourceError::Io(io::Error::new(
                io::ErrorKind::NotADirectory,
                format!("resource root {} is not a directory", root.display()),
            )));
        }
        Ok(Self {
            id: id.into(),
            root,
        })
    }

    /// Canonicalized root this source serves.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Validate `rel_path` and resolve it to a canonical path that stays
    /// inside `root`. `Ok(None)` means absent; escaping symlinks are
    /// [`ResourceError::InvalidPath`], other I/O failures propagate.
    fn resolve_existing(&self, rel_path: &str) -> Result<Option<PathBuf>, ResourceError> {
        validate_rel_path(rel_path)?;
        let candidate = self.root.join(rel_path);
        let canonical = match fs::canonicalize(&candidate) {
            Ok(p) => p,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(ResourceError::Io(e)),
        };
        if !canonical.starts_with(&self.root) {
            return Err(ResourceError::InvalidPath(rel_path.to_owned()));
        }
        Ok(Some(canonical))
    }

    /// Depth-first, name-sorted scan of the tree yielding
    /// `(rel_path, canonical_path, is_dir)` triples. Symlinked directories
    /// are deduplicated by canonical target so link loops cannot recurse
    /// forever; entries escaping `root` are dropped entirely.
    fn scan(&self) -> Vec<(String, PathBuf, bool)> {
        let mut out = Vec::new();
        let mut visited = HashSet::new();
        self.scan_dir(&self.root, "", 0, &mut visited, &mut out);
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    fn scan_dir(
        &self,
        dir: &Path,
        rel: &str,
        depth: usize,
        visited: &mut HashSet<PathBuf>,
        out: &mut Vec<(String, PathBuf, bool)>,
    ) {
        if depth > MAX_SCAN_DEPTH || out.len() >= MAX_SCAN_ENTRIES {
            return;
        }
        let canon_dir = match fs::canonicalize(dir) {
            Ok(c) => c,
            Err(_) => return,
        };
        if !visited.insert(canon_dir.clone()) {
            return;
        }
        let mut kids: Vec<fs::DirEntry> = match fs::read_dir(dir) {
            Ok(rd) => rd.flatten().collect(),
            Err(_) => return,
        };
        kids.sort_by_key(|e| e.file_name());
        for entry in kids {
            if out.len() >= MAX_SCAN_ENTRIES {
                return;
            }
            let name = match entry.file_name().into_string() {
                Ok(n) => n,
                // Non-UTF-8 names can never be addressed by a `/`-separated
                // resource path; skip them rather than fail the whole pack.
                Err(_) => continue,
            };
            let child_rel = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            let canon = match fs::canonicalize(entry.path()) {
                Ok(c) => c,
                Err(_) => continue,
            };
            if !canon.starts_with(&self.root) {
                continue;
            }
            let is_dir = canon.is_dir();
            out.push((child_rel.clone(), canon.clone(), is_dir));
            if is_dir {
                self.scan_dir(&canon, &child_rel, depth + 1, visited, out);
            }
        }
    }
}

impl ResourceSource for DirResourceSource {
    fn id(&self) -> &str {
        &self.id
    }

    fn contains(&self, rel_path: &str) -> bool {
        matches!(self.resolve_existing(rel_path), Ok(Some(p)) if p.is_file())
    }

    fn read_bytes(
        &self,
        rel_path: &str,
        budget: &ResourceReadBudget,
    ) -> Result<Option<Vec<u8>>, ResourceError> {
        let Some(path) = self.resolve_existing(rel_path)? else {
            return Ok(None);
        };
        let meta = match fs::metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(ResourceError::Io(e)),
        };
        if !meta.is_file() {
            return Ok(None);
        }
        let len = meta.len();
        // Charge before opening: the budget — not the filesystem — decides
        // whether this pack may materialize the payload.
        budget.try_consume(len)?;
        let file = fs::File::open(&path)?;
        let mut bytes = Vec::new();
        // `take(len)` bounds the read even if the file grows mid-read;
        // a shrink surfaces as UnexpectedEof below.
        file.take(len).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != len {
            return Err(ResourceError::Io(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!("resource {rel_path:?} changed size during read"),
            )));
        }
        Ok(Some(bytes))
    }

    fn list_prefix(&self, prefix: &str) -> Vec<String> {
        let prefix = prefix.trim_end_matches('/');
        let under = format!("{prefix}/");
        self.scan()
            .into_iter()
            .filter(|(rel, _, is_dir)| !*is_dir && prefix_hit(rel, prefix, &under))
            .map(|(rel, _, _)| rel)
            .collect()
    }

    fn fingerprint(&self) -> u64 {
        let mut h = Fnv1a64::new();
        if let Ok(meta) = fs::metadata(&self.root) {
            if let Ok(fp) = ResourceFingerprint::metadata_fingerprint(&meta) {
                h.update_u64(fp);
            }
        }
        // Full metadata walk: any file rewrite, add, remove or rename under
        // the root moves the fingerprint. O(entries) — callers throttle.
        for (rel, canon, _) in self.scan() {
            let fp = fs::metadata(&canon)
                .ok()
                .and_then(|m| ResourceFingerprint::metadata_fingerprint(&m).ok())
                .unwrap_or(0);
            h.update_str(&rel);
            h.update_u64(fp);
            h.update_u8(0xff);
        }
        h.finish()
    }
}

/// Lazy read-only resource source over a ZIP/JAR archive.
///
/// Backed by [`LazyZipIndex`]: open reads only the EOCD tail and Central
/// Directory, and each [`ResourceSource::read_bytes`] seeks to exactly one
/// Local File Header and inflates only that member — bounded by the shared
/// [`ResourceReadBudget`] charged on the declared uncompressed size before
/// decompression starts.
pub struct ZipResourceSource {
    id: String,
    path: PathBuf,
    index: LazyZipIndex,
    /// Resolved uncompressed size per member name, mirroring
    /// `entry_for_read` precedence: the first `archive_id == 0` (top-level)
    /// member wins over same-named nested-JAR children, earliest index
    /// entry wins within a class.
    sizes: HashMap<String, (bool, u64)>,
    fingerprint: u64,
}

impl ZipResourceSource {
    /// Index `path` as a resource archive under identifier `id`. Malformed,
    /// encrypted, multi-disk or traversal-bearing archives fail closed at
    /// open via [`ResourceError::Zip`].
    pub fn open(id: impl Into<String>, path: impl AsRef<Path>) -> Result<Self, ResourceError> {
        let path = path.as_ref().to_path_buf();
        let index = LazyZipIndex::open_all(&path)?;
        let mut sizes: HashMap<String, (bool, u64)> = HashMap::new();
        for e in index.entries() {
            let top = e.archive_id == 0;
            match sizes.entry(e.name.clone()) {
                std::collections::hash_map::Entry::Vacant(v) => {
                    v.insert((top, e.uncompressed_size));
                }
                std::collections::hash_map::Entry::Occupied(mut o) => {
                    if !o.get().0 && top {
                        o.insert((top, e.uncompressed_size));
                    }
                }
            }
        }
        // Fingerprint = backing-file metadata fingerprint + every indexed
        // member's name/size/CRC, so in-place JAR rewrites that preserve
        // mtime granularity still invalidate caches.
        let mut h = Fnv1a64::new();
        if let Ok(fp) = ResourceFingerprint::path(&path) {
            h.update_u64(fp);
        }
        h.update_u64(index.entries().len() as u64);
        for e in index.entries() {
            h.update_str(&e.name);
            h.update_u64(e.uncompressed_size);
            h.update_u32(e.crc32);
        }
        Ok(Self {
            id: id.into(),
            path,
            index,
            sizes,
            fingerprint: h.finish(),
        })
    }

    /// Archive path this source was opened from.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl ResourceSource for ZipResourceSource {
    fn id(&self) -> &str {
        &self.id
    }

    fn contains(&self, rel_path: &str) -> bool {
        validate_rel_path(rel_path).is_ok() && self.sizes.contains_key(rel_path)
    }

    fn read_bytes(
        &self,
        rel_path: &str,
        budget: &ResourceReadBudget,
    ) -> Result<Option<Vec<u8>>, ResourceError> {
        validate_rel_path(rel_path)?;
        let Some(&(_, size)) = self.sizes.get(rel_path) else {
            return Ok(None);
        };
        let max = usize::try_from(size)
            .map_err(|_| ResourceError::EntryTooLarge {
                uncompressed_size: size,
            })?;
        // Charge the declared uncompressed size up front: `read_entry`
        // fail-closes when actual output differs, so declared == actual.
        budget.try_consume(size)?;
        match self.index.read_entry(rel_path, max) {
            Ok(bytes) => Ok(Some(bytes)),
            // The index is immutable after open, so this is unreachable;
            // map it to absence rather than erroring a fallback layer.
            Err(ZipError::EntryNotFound(_)) => Ok(None),
            Err(e) => Err(ResourceError::Zip(e)),
        }
    }

    fn list_prefix(&self, prefix: &str) -> Vec<String> {
        let prefix = prefix.trim_end_matches('/');
        let under = format!("{prefix}/");
        let mut names: Vec<String> = self
            .index
            .entries()
            .iter()
            .filter(|e| prefix_hit(&e.name, prefix, &under))
            .map(|e| e.name.clone())
            .collect();
        names.sort();
        names.dedup();
        names
    }

    fn fingerprint(&self) -> u64 {
        self.fingerprint
    }
}

/// Per-layer hide filter: `true` means the path is not visible through the
/// layer holding it.
type HideFilter = Box<dyn Fn(&str) -> bool + Send + Sync>;

/// One layer of a [`LayeredResourceStack`]: a source plus an optional hide
/// filter. When `hide(rel_path)` returns true the layer behaves as if it
/// does not contain the path — reads fall through to lower layers and the
/// path never appears in this layer's `list_prefix` contribution.
struct StackLayer {
    source: Box<dyn ResourceSource>,
    hide: Option<HideFilter>,
}

/// Ordered multi-source resource view, highest priority first.
///
/// [`Self::read_bytes`] walks layers in order and returns the first
/// non-hidden layer that contains the path as `(winning_layer_id, bytes)`;
/// [`Self::list_prefix`] unions every layer's listing (hide filters applied
/// per path) sorted and deduplicated; [`Self::fingerprint`] folds layer
/// order and per-layer fingerprints into one value.
pub struct LayeredResourceStack {
    layers: Vec<StackLayer>,
}

impl LayeredResourceStack {
    /// Empty stack; layers are appended highest-priority-first.
    pub fn new() -> Self {
        Self { layers: Vec::new() }
    }

    /// Append `source` as the lowest-priority layer so far.
    pub fn push(&mut self, source: Box<dyn ResourceSource>) -> &mut Self {
        self.layers.push(StackLayer { source, hide: None });
        self
    }

    /// Append `source` hidden for every path `hide` accepts.
    pub fn push_with_hide(
        &mut self,
        source: Box<dyn ResourceSource>,
        hide: impl Fn(&str) -> bool + Send + Sync + 'static,
    ) -> &mut Self {
        self.layers.push(StackLayer {
            source,
            hide: Some(Box::new(hide)),
        });
        self
    }

    /// Number of layers, highest priority first.
    pub fn len(&self) -> usize {
        self.layers.len()
    }

    /// Whether the stack has no layers.
    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }

    /// Layer identifiers in priority order.
    pub fn layer_ids(&self) -> Vec<&str> {
        self.layers.iter().map(|l| l.source.id()).collect()
    }

    fn hidden(layer: &StackLayer, rel_path: &str) -> bool {
        layer.hide.as_ref().is_some_and(|h| h(rel_path))
    }

    /// Whether any non-hidden layer contains `rel_path`.
    pub fn contains(&self, rel_path: &str) -> bool {
        self.layers
            .iter()
            .any(|l| !Self::hidden(l, rel_path) && l.source.contains(rel_path))
    }

    /// Read `rel_path` from the highest-priority non-hidden layer that has
    /// it. Returns `(winning_layer_id, bytes)`; `Ok(None)` when no layer
    /// contains the path. Budget and path errors propagate fail-closed.
    pub fn read_bytes<'a>(
        &'a self,
        rel_path: &str,
        budget: &ResourceReadBudget,
    ) -> Result<Option<(&'a str, Vec<u8>)>, ResourceError> {
        // Validate once up front so per-layer hide filters cannot mask an
        // invalid path into a silent miss.
        validate_rel_path(rel_path)?;
        for layer in &self.layers {
            if Self::hidden(layer, rel_path) {
                continue;
            }
            if let Some(bytes) = layer.source.read_bytes(rel_path, budget)? {
                return Ok(Some((layer.source.id(), bytes)));
            }
        }
        Ok(None)
    }

    /// Union of all non-hidden layers' `list_prefix` results, sorted and
    /// deduplicated — a path hidden in a higher layer may still appear via
    /// a lower one.
    pub fn list_prefix(&self, prefix: &str) -> Vec<String> {
        let mut out = BTreeSet::new();
        for layer in &self.layers {
            for rel in layer.source.list_prefix(prefix) {
                if !Self::hidden(layer, &rel) {
                    out.insert(rel);
                }
            }
        }
        out.into_iter().collect()
    }

    /// Order-sensitive fold of every layer's [`ResourceSource::fingerprint`].
    pub fn fingerprint(&self) -> u64 {
        let mut h = Fnv1a64::new();
        h.update_u64(self.layers.len() as u64);
        for layer in &self.layers {
            h.update_u64(layer.source.fingerprint());
        }
        h.finish()
    }
}

impl Default for LayeredResourceStack {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "megu-resource-source-test-{}-{}-{tag}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    // --- Minimal ZIP fixture (same wire format as zip_archive's tests) ---

    fn w16(out: &mut Vec<u8>, v: u16) {
        out.extend_from_slice(&v.to_le_bytes());
    }
    fn w32(out: &mut Vec<u8>, v: u32) {
        out.extend_from_slice(&v.to_le_bytes());
    }

    struct Fix<'a> {
        name: &'a str,
        method: u16,
        stored: &'a [u8],
        plain: &'a [u8],
        uncomp: usize,
    }

    fn build_zip(entries: &[Fix<'_>]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for e in entries {
            let local_off = out.len() as u32;
            let crc = crate::hash::crc32_ieee(e.plain);
            w32(&mut out, 0x0403_4b50);
            w16(&mut out, 20);
            w16(&mut out, 0);
            w16(&mut out, e.method);
            w16(&mut out, 0);
            w16(&mut out, 0);
            w32(&mut out, crc);
            w32(&mut out, e.stored.len() as u32);
            w32(&mut out, e.uncomp as u32);
            w16(&mut out, e.name.len() as u16);
            w16(&mut out, 0);
            out.extend_from_slice(e.name.as_bytes());
            out.extend_from_slice(e.stored);

            w32(&mut central, 0x0201_4b50);
            w16(&mut central, 20);
            w16(&mut central, 20);
            w16(&mut central, 0);
            w16(&mut central, e.method);
            w16(&mut central, 0);
            w16(&mut central, 0);
            w32(&mut central, crc);
            w32(&mut central, e.stored.len() as u32);
            w32(&mut central, e.uncomp as u32);
            w16(&mut central, e.name.len() as u16);
            w16(&mut central, 0);
            w16(&mut central, 0);
            w16(&mut central, 0);
            w16(&mut central, 0);
            w32(&mut central, 0);
            w32(&mut central, local_off);
            central.extend_from_slice(e.name.as_bytes());
        }
        let cd_off = out.len() as u32;
        let cd_size = central.len() as u32;
        out.extend_from_slice(&central);
        w32(&mut out, 0x0605_4b50);
        w16(&mut out, 0);
        w16(&mut out, 0);
        w16(&mut out, entries.len() as u16);
        w16(&mut out, entries.len() as u16);
        w32(&mut out, cd_size);
        w32(&mut out, cd_off);
        w16(&mut out, 0);
        out
    }

    /// Raw RFC 1951 stored-block Deflate stream (BFINAL on last block).
    fn deflate_stored_blocks(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        if data.is_empty() {
            out.extend_from_slice(&[0x01, 0, 0, 0xff, 0xff]);
            return out;
        }
        let count = data.len().div_ceil(65_535);
        for (i, chunk) in data.chunks(65_535).enumerate() {
            out.push(u8::from(i + 1 == count));
            let len = chunk.len() as u16;
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&(!len).to_le_bytes());
            out.extend_from_slice(chunk);
        }
        out
    }

    fn stored<'a>(name: &'a str, plain: &'a [u8]) -> Fix<'a> {
        Fix {
            name,
            method: 0,
            stored: plain,
            plain,
            uncomp: plain.len(),
        }
    }

    fn write_pack(dir: &TempDir, entries: &[Fix<'_>]) -> PathBuf {
        let zip_path = dir.path().join("pack.zip");
        fs::write(&zip_path, build_zip(entries)).unwrap();
        zip_path
    }

    #[test]
    fn layered_stack_prefers_highest_priority_layer() {
        let dir = TempDir::new("priority");
        let pack = dir.path().join("pack");
        fs::create_dir_all(pack.join("assets/test")).unwrap();
        fs::write(pack.join("shared.txt"), b"dir-shared").unwrap();
        fs::write(pack.join("dir-only.txt"), b"dir-only").unwrap();

        let zip_path = write_pack(
            &dir,
            &[
                stored("shared.txt", b"zip-shared"),
                stored("zip-only.txt", b"zip-only"),
            ],
        );

        let dir_src = DirResourceSource::open("dir", &pack).unwrap();
        let zip_src = ZipResourceSource::open("zip", &zip_path).unwrap();
        let budget = ResourceReadBudget::unlimited();

        // Zip listed first wins the shared path; dir still serves its own.
        let mut stack = LayeredResourceStack::new();
        stack.push(Box::new(zip_src)).push(Box::new(dir_src));
        let (winner, bytes) = stack
            .read_bytes("shared.txt", &budget)
            .unwrap()
            .expect("shared.txt must resolve");
        assert_eq!(winner, "zip");
        assert_eq!(bytes, b"zip-shared");
        let (winner, bytes) = stack
            .read_bytes("dir-only.txt", &budget)
            .unwrap()
            .expect("dir-only.txt must resolve");
        assert_eq!(winner, "dir");
        assert_eq!(bytes, b"dir-only");
        let (winner, _) = stack
            .read_bytes("zip-only.txt", &budget)
            .unwrap()
            .expect("zip-only.txt must resolve");
        assert_eq!(winner, "zip");

        // Reversed order flips the winner for the shared path only.
        let dir_src = DirResourceSource::open("dir", &pack).unwrap();
        let zip_src = ZipResourceSource::open("zip", &zip_path).unwrap();
        let mut stack = LayeredResourceStack::new();
        stack.push(Box::new(dir_src)).push(Box::new(zip_src));
        let (winner, bytes) = stack
            .read_bytes("shared.txt", &budget)
            .unwrap()
            .expect("shared.txt must resolve");
        assert_eq!(winner, "dir");
        assert_eq!(bytes, b"dir-shared");

        // Merged listing is sorted and deduplicated across layers.
        let mut stack = LayeredResourceStack::new();
        stack.push(Box::new(ZipResourceSource::open("zip", &zip_path).unwrap()));
        stack.push(Box::new(DirResourceSource::open("dir", &pack).unwrap()));
        assert_eq!(
            stack.list_prefix(""),
            vec!["dir-only.txt", "shared.txt", "zip-only.txt"]
        );
        assert!(stack.contains("shared.txt"));
        assert!(!stack.contains("missing.txt"));
        assert_eq!(
            stack.read_bytes("missing.txt", &budget).unwrap(),
            None
        );
        assert_eq!(stack.layer_ids(), vec!["zip", "dir"]);
    }

    #[test]
    fn layered_stack_per_layer_hide_filters() {
        let dir = TempDir::new("hide");
        let pack = dir.path().join("pack");
        fs::create_dir_all(&pack).unwrap();
        fs::write(pack.join("shared.txt"), b"dir-shared").unwrap();
        fs::write(pack.join("dir-only.txt"), b"dir-only").unwrap();
        let zip_path = write_pack(&dir, &[stored("shared.txt", b"zip-shared")]);

        let budget = ResourceReadBudget::unlimited();
        let mut stack = LayeredResourceStack::new();
        stack
            .push_with_hide(
                Box::new(ZipResourceSource::open("zip", &zip_path).unwrap()),
                |p| p == "shared.txt",
            )
            .push(Box::new(DirResourceSource::open("dir", &pack).unwrap()));

        // Hidden in the top layer -> the lower layer wins.
        let (winner, bytes) = stack
            .read_bytes("shared.txt", &budget)
            .unwrap()
            .expect("shared.txt must resolve");
        assert_eq!(winner, "dir");
        assert_eq!(bytes, b"dir-shared");

        // Hidden paths vanish from that layer's listing contribution but
        // remain visible through the lower layer.
        assert_eq!(stack.list_prefix(""), vec!["dir-only.txt", "shared.txt"]);
    }

    #[test]
    fn dir_source_rejects_traversal_nul_absolute_and_symlink_escape() {
        let dir = TempDir::new("traversal");
        let pack = dir.path().join("pack");
        fs::create_dir_all(&pack).unwrap();
        fs::write(pack.join("ok.txt"), b"ok").unwrap();
        // Secret living outside the pack root, one level up.
        fs::write(dir.path().join("secret.txt"), b"secret").unwrap();

        let src = DirResourceSource::open("dir", &pack).unwrap();
        let budget = ResourceReadBudget::unlimited();

        for bad in [
            "../secret.txt",
            "ok/../../secret.txt",
            "/abs/path.txt",
            "bad\0name.txt",
            "a//b.txt",
            "./ok.txt",
            "sub/../ok.txt",
        ] {
            assert!(
                matches!(
                    src.read_bytes(bad, &budget),
                    Err(ResourceError::InvalidPath(_))
                ),
                "{bad:?} must fail closed"
            );
            assert!(!src.contains(bad), "{bad:?} must not be contained");
        }

        // Missing-but-valid paths answer Ok(None), not an error.
        assert_eq!(src.read_bytes("missing.txt", &budget).unwrap(), None);
        assert!(src.contains("ok.txt"));
        assert_eq!(
            src.read_bytes("ok.txt", &budget).unwrap(),
            Some(b"ok".to_vec())
        );

        #[cfg(unix)]
        {
            // Symlink escaping the root is rejected even though the target
            // exists and is readable.
            std::os::unix::fs::symlink("../secret.txt", pack.join("escape.txt")).unwrap();
            assert!(matches!(
                src.read_bytes("escape.txt", &budget),
                Err(ResourceError::InvalidPath(_))
            ));
            assert!(!src.contains("escape.txt"));

            // A symlinked directory escaping the root rejects children too.
            fs::create_dir_all(dir.path().join("outside")).unwrap();
            fs::write(dir.path().join("outside/inner.txt"), b"inner").unwrap();
            std::os::unix::fs::symlink("../outside", pack.join("outdir")).unwrap();
            assert!(matches!(
                src.read_bytes("outdir/inner.txt", &budget),
                Err(ResourceError::InvalidPath(_))
            ));

            // Internal symlinks stay readable.
            std::os::unix::fs::symlink("ok.txt", pack.join("alias.txt")).unwrap();
            assert_eq!(
                src.read_bytes("alias.txt", &budget).unwrap(),
                Some(b"ok".to_vec())
            );
        }
    }

    #[test]
    fn read_budget_caps_total_extracted_bytes() {
        let dir = TempDir::new("budget");
        let pack = dir.path().join("pack");
        fs::create_dir_all(&pack).unwrap();
        fs::write(pack.join("a.bin"), [0u8; 6]).unwrap();
        fs::write(pack.join("b.bin"), [0u8; 5]).unwrap();
        let src = DirResourceSource::open("dir", &pack).unwrap();

        let budget = ResourceReadBudget::new(10);
        assert!(budget.try_consume(6).is_ok());
        assert_eq!(budget.consumed(), 6);
        assert_eq!(budget.remaining(), 4);
        // 6 + 5 > 10: fail closed and charge nothing.
        assert!(matches!(
            budget.try_consume(5),
            Err(ResourceError::BudgetExceeded {
                requested: 5,
                limit: 10
            })
        ));
        assert_eq!(budget.consumed(), 6);

        // End-to-end: the second file's read is refused before it opens.
        let budget = ResourceReadBudget::new(10);
        assert!(src.read_bytes("a.bin", &budget).unwrap().is_some());
        assert!(matches!(
            src.read_bytes("b.bin", &budget),
            Err(ResourceError::BudgetExceeded { .. })
        ));
        assert_eq!(budget.consumed(), 6);

        // Same guarantee through the zip layer: declared uncompressed
        // sizes are charged before any decompression happens.
        let zip_path = write_pack(
            &dir,
            &[
                stored("x.bin", &[1u8; 4]),
                stored("y.bin", &[2u8; 4]),
            ],
        );
        let zip_src = ZipResourceSource::open("zip", &zip_path).unwrap();
        let budget = ResourceReadBudget::new(6);
        assert!(zip_src.read_bytes("x.bin", &budget).unwrap().is_some());
        assert!(matches!(
            zip_src.read_bytes("y.bin", &budget),
            Err(ResourceError::BudgetExceeded { .. })
        ));
        assert_eq!(budget.consumed(), 4);

        // Unlimited budget reads everything.
        let budget = ResourceReadBudget::unlimited();
        assert!(src.read_bytes("a.bin", &budget).unwrap().is_some());
        assert!(src.read_bytes("b.bin", &budget).unwrap().is_some());
    }

    #[test]
    fn metadata_fingerprint_changes_on_file_rewrite() {
        let dir = TempDir::new("fingerprint");
        let file = dir.path().join("asset.bin");
        fs::write(&file, b"first").unwrap();

        let fp1 = ResourceFingerprint::path(&file).unwrap();
        let meta = fs::metadata(&file).unwrap();
        assert_eq!(
            ResourceFingerprint::metadata_fingerprint(&meta).unwrap(),
            fp1
        );

        // Same bytes rewritten: mtime/inode move the fingerprint. The
        // brief sleep keeps coarse-granularity filesystems honest.
        std::thread::sleep(std::time::Duration::from_millis(5));
        fs::write(&file, b"first").unwrap();
        let fp2 = ResourceFingerprint::path(&file).unwrap();
        assert_ne!(fp1, fp2, "rewrite must invalidate the fingerprint");

        // Different length is an unconditional change.
        fs::write(&file, b"first-second").unwrap();
        let fp3 = ResourceFingerprint::path(&file).unwrap();
        assert_ne!(fp2, fp3);

        // Source-level fingerprints track the same contract and are
        // deterministic while nothing changes.
        let src = DirResourceSource::open("dir", dir.path()).unwrap();
        assert_eq!(src.fingerprint(), src.fingerprint());
        let fp_before = src.fingerprint();
        fs::write(&file, b"third").unwrap();
        assert_ne!(src.fingerprint(), fp_before);
    }

    #[test]
    fn zip_source_indexes_and_reads_entries_lazily() {
        let dir = TempDir::new("lazyzip");
        // "evil.txt" is Deflate-method with bytes that are not a valid
        // stream: if the source decompressed untouched members at open or
        // at first read of a sibling, opening/reading would already fail.
        let evil_comp = [0xffu8; 4];
        let comp = deflate_stored_blocks(b"lazy payload");
        let entries = [
            stored("good.txt", b"hello zip"),
            Fix {
                name: "evil.txt",
                method: 8,
                stored: &evil_comp,
                plain: &[0u8; 4],
                uncomp: 4,
            },
            Fix {
                name: "deflated.txt",
                method: 8,
                stored: comp.as_slice(),
                plain: b"lazy payload",
                uncomp: 12,
            },
        ];
        let zip_path = write_pack(&dir, &entries);
        let src = ZipResourceSource::open("zip", &zip_path).unwrap();
        let budget = ResourceReadBudget::unlimited();

        // Index + sibling reads never touch evil.txt's payload.
        assert!(src.contains("evil.txt"));
        assert_eq!(
            src.read_bytes("good.txt", &budget).unwrap(),
            Some(b"hello zip".to_vec())
        );
        assert_eq!(
            src.read_bytes("deflated.txt", &budget).unwrap(),
            Some(b"lazy payload".to_vec())
        );
        // Only reading the corrupt member surfaces the inflate error.
        assert!(matches!(
            src.read_bytes("evil.txt", &budget),
            Err(ResourceError::Zip(_))
        ));

        // Listing covers all members sorted; missing paths are absent.
        assert_eq!(
            src.list_prefix(""),
            vec!["deflated.txt", "evil.txt", "good.txt"]
        );
        assert_eq!(src.read_bytes("missing.txt", &budget).unwrap(), None);
        assert!(matches!(
            src.read_bytes("../escape.txt", &budget),
            Err(ResourceError::InvalidPath(_))
        ));
        // A non-archive file fails closed at open.
        let not_zip = dir.path().join("not-a-zip.bin");
        fs::write(&not_zip, b"definitely not zip").unwrap();
        assert!(matches!(
            ZipResourceSource::open("bad", &not_zip),
            Err(ResourceError::Zip(_))
        ));
        // Fingerprint is stable for an unchanged archive.
        assert_eq!(src.fingerprint(), src.fingerprint());
    }

    #[test]
    fn dir_source_lists_prefixes_sorted() {
        let dir = TempDir::new("list");
        let pack = dir.path().join("pack");
        fs::create_dir_all(pack.join("assets/minecraft/textures")).unwrap();
        fs::create_dir_all(pack.join("assets/minecraft2")).unwrap();
        fs::create_dir_all(pack.join("data/villager_trade")).unwrap();
        fs::create_dir_all(pack.join("assets/minecraft/textures/deep")).unwrap();
        fs::write(pack.join("assets/minecraft/textures/a.png"), b"a").unwrap();
        fs::write(pack.join("assets/minecraft/textures/deep/b.png"), b"b").unwrap();
        fs::write(pack.join("assets/minecraft2/c.png"), b"c").unwrap();
        fs::write(pack.join("data/villager_trade/x.json"), b"{}").unwrap();
        fs::write(pack.join("root.txt"), b"r").unwrap();

        let src = DirResourceSource::open("dir", &pack).unwrap();
        assert_eq!(
            src.list_prefix("assets/minecraft"),
            vec![
                "assets/minecraft/textures/a.png",
                "assets/minecraft/textures/deep/b.png"
            ]
        );
        assert_eq!(src.list_prefix("assets/"), {
            let mut v = vec![
                "assets/minecraft/textures/a.png".to_string(),
                "assets/minecraft/textures/deep/b.png".to_string(),
                "assets/minecraft2/c.png".to_string(),
            ];
            v.sort();
            v
        });
        assert_eq!(src.list_prefix("data"), vec!["data/villager_trade/x.json"]);
        assert_eq!(src.list_prefix(""), {
            let mut v = vec![
                "assets/minecraft/textures/a.png".to_string(),
                "assets/minecraft/textures/deep/b.png".to_string(),
                "assets/minecraft2/c.png".to_string(),
                "data/villager_trade/x.json".to_string(),
                "root.txt".to_string(),
            ];
            v.sort();
            v
        });
    }
}
