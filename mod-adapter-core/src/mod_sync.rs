// SPDX-License-Identifier: LGPL-3.0-or-later

//! Hardened server → client mod sync protocol, manifest, and security
//! verifier (Lane NET-2).
//!
//! A `megu` server advertises the exact set of `.jar` mods a connecting
//! client needs via a Protocol 767 `CustomPacketPayload` on channel
//! [`MOD_SYNC_CHANNEL`] (`megu:mod_sync_v1`) whose body is the compact
//! deterministic `MSY1` frame produced by [`encode_sync_manifest`]. The
//! client decodes it fail-closed with [`decode_sync_manifest`], computes a
//! [`ModSyncPlan`] with [`plan_mod_sync`], downloads each `to_download`
//! entry over HTTPS, and installs the bytes through
//! [`install_verified_bytes`].
//!
//! The security posture is zero-RCE / zero-arbitrary-file-drop /
//! zero-unverified-downloads, enforced fail-closed at every layer:
//!
//! 1. **Strict origin allowlist** — [`validate_download_url`] only accepts
//!    `https://` URLs whose host is exactly one of
//!    [`TRUSTED_MOD_CDN_HOSTS`] or an operator-pinned mirror registered via
//!    [`SyncPolicy::with_operator_mirrors`]. `http:`/`file:`/`ftp:`/
//!    `javascript:` schemes, credentials-in-URL (`user:pass@host` or any
//!    `@`), raw IP literals (dotted, dword, hex, or IPv6), `localhost`/
//!    `*.localhost`/internal-style suffixes, non-443 ports, control
//!    characters, and non-ASCII URLs are all hard errors.
//! 2. **Strict `.jar` filename jail** — [`validate_jar_file_name`] requires
//!    a plain ASCII basename ending in `.jar` (case-insensitive) and
//!    rejects path separators, `..`, `:`, NUL/control bytes, leading `.`
//!    (hidden files), and shell metacharacters (`$`, `` ` ``, `()`, `{}`,
//!    `|&;<>*?!'"~#`), so a manifest can never steer a write outside the
//!    client's `mods/` directory. [`install_verified_bytes`] additionally
//!    refuses to write through a pre-existing symlink at the target or
//!    temp path.
//! 3. **Zero-dependency SHA-256** — [`Sha256`] is a clean pure-`std`
//!    FIPS 180-4 implementation (no crates.io code) paired with the
//!    constant-time [`digest_eq`]. Every [`ModSyncEntry`] must carry a
//!    64-hex digest and an exact `size_bytes <= MAX_MOD_JAR_BYTES`;
//!    downloaded bytes are checked against BOTH before anything is
//!    written, and the installed file is re-hashed after the atomic rename.
//! 4. **Optimization-mod auto-skip + explicit consent** —
//!    [`plan_mod_sync`] auto-skips any entry whose advertised or
//!    filename-inferred mod id is in
//!    [`crate::fallback::BUILTIN_SUPERSEDED_PERF_MODS`], and
//!    [`install_verified_bytes`] writes nothing unless a
//!    [`ConsentToken`] with `user_approved == true` is presented.
//! 5. **Bounded wire format** — `MSY1` decoding rejects bad magic, counts
//!    above [`MAX_SYNC_MODS`], counts the remaining bytes provably cannot
//!    hold (checked *before* allocation), over-cap string lengths,
//!    truncation, trailing bytes, and any entry that fails the structural
//!    checks above.
//!
//! Clean-room note: this module only *syncs* third-party mod JARs the
//! server operator chose to require; matching mod ids against
//! [`crate::fallback::BUILTIN_SUPERSEDED_PERF_MODS`] is strictly factual
//! compatibility matching — no third-party code, assets, or data is copied,
//! linked, bundled, or derived from.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::fallback::BUILTIN_SUPERSEDED_PERF_MODS;
use crate::modpack::infer_candidate_mod_id;

pub use megu_core::crypto::{sha256, sha256_hex, Sha256};

/// Protocol 767 `CustomPacketPayload` channel carrying `MSY1` sync bodies.
pub const MOD_SYNC_CHANNEL: &str = "megu:mod_sync_v1";

/// Protocol 767 `CustomPacketPayload` channel carrying license-clean `MMT1`
/// distribution manifests (mirrored from `proto::mod_wire::MOD_MANIFEST_CHANNEL`).
pub const MOD_MANIFEST_CHANNEL: &str = "megu:mod_manifest_v1";

/// 4-byte magic prefix of every [`encode_sync_manifest`] body. The `1` is
/// the wire version: a future incompatible frame bumps the magic, so old
/// decoders fail closed on the magic check instead of misparsing.
pub const MSY1_MAGIC: [u8; 4] = *b"MSY1";

/// Fixed-size root-hash probe for servers and clients with matching manifests.
pub const MSH1_MAGIC: [u8; 4] = *b"MSH1";

/// Hard cap on manifest entries per sync body — checked before allocation.
pub const MAX_SYNC_MODS: usize = 512;

/// Maximum `.jar` size a manifest may advertise and the client will ever
/// accept: 256 MiB. Larger declared sizes are rejected, and on-disk files
/// larger than this hash as mismatches.
pub const MAX_MOD_JAR_BYTES: u64 = 256 * 1024 * 1024;

/// Maximum byte length of a [`ModSyncEntry::download_url`].
pub const MAX_SYNC_URL_LEN: usize = 2048;

/// Maximum byte length of a [`ModSyncEntry::file_name`] (one `NAME_MAX`).
pub const MAX_SYNC_FILE_NAME_LEN: usize = 255;

/// Maximum byte length of a [`ModSyncEntry::mod_id`].
pub const MAX_SYNC_MOD_ID_LEN: usize = 128;

/// Minimum wire size of one encoded entry: 1-byte id length + 1-byte name
/// length + 2-byte URL length + 8-byte size + 32-byte digest, with all
/// strings empty. A declared count exceeding what the remaining bytes can
/// hold is provably malformed before any allocation.
const MIN_ENTRY_WIRE_BYTES: usize = 1 + 1 + 2 + 8 + 32;

/// Canonical trusted mod-host CDNs. Matched exactly (after lowercasing and
/// stripping one trailing `.`) — `cdn.modrinth.com.evil.example` does NOT
/// match. Operator mirrors extend this only through
/// [`SyncPolicy::with_operator_mirrors`].
pub const TRUSTED_MOD_CDN_HOSTS: &[&str] = &[
    "cdn.modrinth.com",
    "edge.forgecdn.net",
    "mediafilez.forgecdn.net",
];

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Classification of a [`ModSyncError`] so callers and tests can match on
/// the failure mode without parsing message text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModSyncErrorKind {
    /// Wire body failed a structural check (magic, truncation, trailing
    /// bytes, length prefixes, UTF-8).
    MalformedManifest,
    /// Declared or supplied entry count exceeds [`MAX_SYNC_MODS`].
    TooManyEntries,
    /// Download URL failed the scheme/host/SSRF checks.
    UnsafeUrl,
    /// Target file name failed the `.jar` basename jail.
    UnsafeFileName,
    /// Operator-pinned mirror host is itself unsafe (IP literal, internal
    /// name, or malformed).
    UnsafeMirrorHost,
    /// A non-URL/non-filename field failed validation (mod id charset,
    /// digest hex, size bound, superseded id, duplicate name).
    InvalidEntry,
    /// [`install_verified_bytes`] was called with `user_approved == false`.
    ConsentRequired,
    /// Downloaded byte length differs from the manifest `size_bytes`.
    SizeMismatch,
    /// Downloaded or installed bytes failed SHA-256 verification.
    DigestMismatch,
    /// The install target or temp path is a symlink — refused to write
    /// through it.
    SymlinkEscape,
    /// Underlying filesystem error.
    Io,
}

/// Fail-closed error for every mod-sync check. Carries a [`ModSyncErrorKind`]
/// plus a human-readable reason for operator logs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModSyncError {
    kind: ModSyncErrorKind,
    reason: String,
}

impl ModSyncError {
    pub fn kind(&self) -> ModSyncErrorKind {
        self.kind
    }

    pub fn reason(&self) -> &str {
        &self.reason
    }
}

impl fmt::Display for ModSyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reason)
    }
}

impl std::error::Error for ModSyncError {}

fn err(kind: ModSyncErrorKind, msg: impl Into<String>) -> ModSyncError {
    ModSyncError {
        kind,
        reason: msg.into(),
    }
}

fn io_err(e: io::Error) -> ModSyncError {
    err(ModSyncErrorKind::Io, format!("I/O error: {e}"))
}

// ---------------------------------------------------------------------------
// Digest hex helpers (SHA-256 itself lives in `megu_core::crypto`)
// ---------------------------------------------------------------------------

/// Lowercase 64-char hex encoding of a 32-byte digest.
pub fn digest_hex(digest: &[u8; 32]) -> String {
    megu_core::crypto::hex_encode(digest)
}

/// Parse a strict 64-hex-char digest (either case). `None` for any other
/// length or non-hex character — fail closed.
pub fn parse_sha256_hex(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !text.is_ascii() {
        return None;
    }
    let mut out = [0u8; 32];
    let bytes = text.as_bytes();
    for i in 0..32 {
        let hi = (bytes[2 * i] as char).to_digit(16)?;
        let lo = (bytes[2 * i + 1] as char).to_digit(16)?;
        out[i] = ((hi << 4) | lo) as u8;
    }
    Some(out)
}

/// Constant-time equality of two 32-byte digests — never short-circuits on
/// a differing byte, so byte position leaks nothing through timing.
pub fn digest_eq(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// Stream-hash a file with the [`MAX_MOD_JAR_BYTES`] ceiling enforced while
/// reading. Returns `(digest, byte_len)`; when the file exceeds the cap the
/// returned digest is zeroed — the size check fails first in every caller,
/// so the zero digest can never produce a false verify.
fn hash_file_capped(path: &Path) -> io::Result<([u8; 32], u64)> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 8192];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > MAX_MOD_JAR_BYTES {
            return Ok(([0u8; 32], total));
        }
        hasher.update(&buf[..n]);
    }
    Ok((hasher.finalize(), total))
}

// ---------------------------------------------------------------------------
// Manifest types & client policy
// ---------------------------------------------------------------------------

/// One server-advertised mod the client must hold in `mods/`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModSyncEntry {
    /// Loader-style mod id (`create`, `jei`, `sodium`). ASCII
    /// `[a-zA-Z0-9._-]`, 1..=[`MAX_SYNC_MOD_ID_LEN`] bytes.
    pub mod_id: String,
    /// Plain `.jar` basename to install under `mods/` — passes the
    /// [`validate_jar_file_name`] jail.
    pub file_name: String,
    /// `https://` download URL on a trusted CDN (or operator mirror).
    pub download_url: String,
    /// 64-hex-char SHA-256 of the exact JAR bytes.
    pub sha256_hex: String,
    /// Exact JAR byte length, 1..=[`MAX_MOD_JAR_BYTES`].
    pub size_bytes: u64,
}

/// The decoded `MSY1` body: the ordered set of mods a client must hold.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncManifest {
    pub entries: Vec<ModSyncEntry>,
}

/// Alternative name used by the content-addressed diff sync protocol.
pub type ModSyncManifest = SyncManifest;

// ---------------------------------------------------------------------------
// License-clean distribution manifest policy (MMT1 mirror)
// ---------------------------------------------------------------------------
//
// `proto::mod_wire` owns the compact `MMT1` frame. This crate cannot depend
// on `megu-proto`, so the same reference shape is mirrored here for the
// client-side policy layer: a server may name a mod/version/SHA-256 plus a
// Modrinth/local/self-authored resolver, but it may NEVER push third-party
// JAR bytes or an unverified URL. Automatic resolution is allowed only for
// `LocalOnly` (verified local cache) or allowlisted HTTPS sources whose bytes
// are re-hashed against the manifest SHA-256 before install.

/// Vanilla fallback hint carried by a distribution manifest entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModVanillaFallbackMode {
    Disabled,
    Vanilla,
    ResourcePack,
}

/// Resolver reference for one [`ModManifestEntry`]. Mirrors
/// `proto::mod_wire::ModDistributionSource`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModDistributionSource {
    Modrinth {
        project_id: String,
        version_id: String,
        file_url: String,
    },
    LocalOnly,
    SelfAuthoredResourcePack {
        url: String,
        sha1: [u8; 20],
    },
}

/// One license-clean mod distribution reference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModManifestEntry {
    pub mod_id: String,
    pub version: String,
    pub sha256: [u8; 32],
    pub required_on_client: bool,
    pub source: ModDistributionSource,
    pub license_spdx: String,
    pub vanilla_fallback_mode: ModVanillaFallbackMode,
}

impl ModManifestEntry {
    pub fn sha256_hex(&self) -> String {
        digest_hex(&self.sha256)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModManifest {
    pub entries: Vec<ModManifestEntry>,
}

/// How a validated [`ModManifestEntry`] may be resolved. `VerifiedFetch`
/// still requires the caller to download `url` itself and pass the bytes
/// through [`verify_mod_manifest_bytes`] before anything is installed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModManifestPlan {
    /// No network resolution: only an already verified local artifact whose
    /// SHA-256 equals the manifest digest may satisfy this entry.
    LocalOnly,
    /// Allowlisted HTTPS fetch (Modrinth CDN or operator-pinned mirror).
    VerifiedFetch {
        url: String,
        sha256_hex: String,
        sha1_hex: Option<String>,
        source: ModDistributionSource,
    },
}

pub const MAX_MOD_MANIFEST_ENTRIES: usize = MAX_SYNC_MODS;
pub const MAX_MOD_MANIFEST_VERSION_LEN: usize = 128;
pub const MAX_MOD_MANIFEST_LICENSE_LEN: usize = 128;
pub const MAX_MOD_MANIFEST_PROJECT_ID_LEN: usize = 128;

/// Lowercase hex rendering of a 20-byte SHA-1 digest.
pub fn mod_manifest_sha1_hex(digest: &[u8; 20]) -> String {
    megu_core::crypto::hex_encode(digest)
}

/// Parse a strict 40-hex-character SHA-1 digest (either case).
pub fn parse_mod_manifest_sha1_hex(text: &str) -> Option<[u8; 20]> {
    if text.len() != 40 || !text.is_ascii() {
        return None;
    }
    let bytes = text.as_bytes();
    let mut out = [0u8; 20];
    for i in 0..20 {
        let hi = (bytes[2 * i] as char).to_digit(16)?;
        let lo = (bytes[2 * i + 1] as char).to_digit(16)?;
        out[i] = ((hi << 4) | lo) as u8;
    }
    Some(out)
}

fn valid_manifest_mod_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_SYNC_MOD_ID_LEN
        && value
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-' | b'.'))
}

fn valid_manifest_version(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_MOD_MANIFEST_VERSION_LEN
        && value.is_ascii()
        && !value.bytes().any(|b| b <= 0x20 || b == 0x7f)
}

fn valid_manifest_license(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_MOD_MANIFEST_LICENSE_LEN
        && value.is_ascii()
        && value.bytes().all(|b| (0x20..=0x7e).contains(&b))
}

fn valid_manifest_project_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_MOD_MANIFEST_PROJECT_ID_LEN
        && value.is_ascii()
        && value
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-'))
}

fn validate_manifest_source(
    source: &ModDistributionSource,
    policy: &SyncPolicy,
) -> Result<(), ModSyncError> {
    match source {
        ModDistributionSource::Modrinth {
            project_id,
            version_id,
            file_url,
        } => {
            if !valid_manifest_project_id(project_id) || !valid_manifest_project_id(version_id) {
                return Err(err(
                    ModSyncErrorKind::InvalidEntry,
                    "Modrinth project/version id is empty, over-cap, or has an illegal byte",
                ));
            }
            let host = validate_url_syntax(file_url)?;
            if host != "cdn.modrinth.com" {
                return Err(err(
                    ModSyncErrorKind::UnsafeUrl,
                    format!("Modrinth file URL host '{host}' is not cdn.modrinth.com"),
                ));
            }
        }
        ModDistributionSource::LocalOnly => {}
        ModDistributionSource::SelfAuthoredResourcePack { url, .. } => {
            // Self-authored packs still must be HTTPS on the trusted CDN or
            // an operator-pinned mirror — never an arbitrary third-party host.
            validate_download_url(url, policy)?;
        }
    }
    Ok(())
}

/// Validate one license-clean manifest reference under `policy`. This is the
/// fail-closed gate for the `MMT1` handshake: Modrinth entries must point at
/// `cdn.modrinth.com`, self-authored packs must use allowlisted HTTPS, and
/// `LocalOnly` carries no URL at all.
pub fn validate_mod_manifest_entry(
    entry: &ModManifestEntry,
    policy: &SyncPolicy,
) -> Result<(), ModSyncError> {
    if !valid_manifest_mod_id(&entry.mod_id) {
        return Err(err(
            ModSyncErrorKind::InvalidEntry,
            format!("manifest mod id {:?} is invalid", entry.mod_id),
        ));
    }
    if !valid_manifest_version(&entry.version) {
        return Err(err(
            ModSyncErrorKind::InvalidEntry,
            format!(
                "manifest version {:?} for '{}' is invalid",
                entry.version, entry.mod_id
            ),
        ));
    }
    if !valid_manifest_license(&entry.license_spdx) {
        return Err(err(
            ModSyncErrorKind::InvalidEntry,
            format!("manifest license SPDX for '{}' is invalid", entry.mod_id),
        ));
    }
    validate_manifest_source(&entry.source, policy)
}

/// Validate a whole manifest: entry cap, per-entry policy, and unique mod ids.
pub fn validate_mod_manifest(
    manifest: &ModManifest,
    policy: &SyncPolicy,
) -> Result<(), ModSyncError> {
    if manifest.entries.len() > MAX_MOD_MANIFEST_ENTRIES {
        return Err(err(
            ModSyncErrorKind::TooManyEntries,
            "mod manifest entry count exceeds cap",
        ));
    }
    let mut seen = BTreeSet::new();
    for entry in &manifest.entries {
        validate_mod_manifest_entry(entry, policy)?;
        if !seen.insert(entry.mod_id.to_ascii_lowercase()) {
            return Err(err(
                ModSyncErrorKind::InvalidEntry,
                format!("duplicate manifest mod id '{}'", entry.mod_id),
            ));
        }
    }
    Ok(())
}

/// Classify a validated manifest entry into its only legal resolution path.
/// Anything not explicitly allowlisted is a hard error — there is no
/// "unknown external auto-fetch" path for the license-clean handshake.
pub fn plan_mod_manifest_entry(
    entry: &ModManifestEntry,
    policy: &SyncPolicy,
) -> Result<ModManifestPlan, ModSyncError> {
    validate_mod_manifest_entry(entry, policy)?;
    match &entry.source {
        ModDistributionSource::LocalOnly => Ok(ModManifestPlan::LocalOnly),
        ModDistributionSource::Modrinth { file_url, .. } => Ok(ModManifestPlan::VerifiedFetch {
            url: file_url.clone(),
            sha256_hex: entry.sha256_hex(),
            sha1_hex: None,
            source: entry.source.clone(),
        }),
        ModDistributionSource::SelfAuthoredResourcePack { url, sha1 } => {
            Ok(ModManifestPlan::VerifiedFetch {
                url: url.clone(),
                sha256_hex: entry.sha256_hex(),
                sha1_hex: Some(mod_manifest_sha1_hex(sha1)),
                source: entry.source.clone(),
            })
        }
    }
}

/// Verify already-obtained artifact bytes against a manifest entry's SHA-256.
/// This is the mandatory check before local-cache acceptance or post-download
/// install; a mismatch fails closed and writes nothing.
pub fn verify_mod_manifest_bytes(
    entry: &ModManifestEntry,
    bytes: &[u8],
) -> Result<(), ModSyncError> {
    if bytes.is_empty() || bytes.len() as u64 > MAX_MOD_JAR_BYTES {
        return Err(err(
            ModSyncErrorKind::SizeMismatch,
            format!(
                "manifest artifact for '{}' is empty or exceeds {} bytes",
                entry.mod_id, MAX_MOD_JAR_BYTES
            ),
        ));
    }
    if !digest_eq(&sha256(bytes), &entry.sha256) {
        return Err(err(
            ModSyncErrorKind::DigestMismatch,
            format!(
                "manifest artifact for '{}' failed SHA-256 verification",
                entry.mod_id
            ),
        ));
    }
    Ok(())
}

/// Client-side trust policy: the canonical [`TRUSTED_MOD_CDN_HOSTS`]
/// allowlist plus any operator-pinned HTTPS mirror hostnames.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncPolicy {
    extra_trusted_hosts: Vec<String>,
}

impl SyncPolicy {
    /// The default policy — canonical CDNs only, no mirrors.
    pub fn canonical() -> Self {
        Self::default()
    }

    /// Canonical CDNs plus operator-pinned mirror hostnames. Each mirror is
    /// validated as a bare DNS host (no scheme, port, path, credentials, IP
    /// literal, or internal name) — an unusable or unsafe mirror is an
    /// error, not a silent skip.
    pub fn with_operator_mirrors(mirrors: &[&str]) -> Result<Self, ModSyncError> {
        let mut extra = Vec::with_capacity(mirrors.len());
        for raw in mirrors {
            let host = normalize_host(raw).map_err(|e| {
                err(
                    ModSyncErrorKind::UnsafeMirrorHost,
                    format!("operator mirror '{raw}': {}", e.reason()),
                )
            })?;
            if is_ip_literal_host(&host) || is_local_or_internal_host(&host) {
                return Err(err(
                    ModSyncErrorKind::UnsafeMirrorHost,
                    format!("operator mirror '{raw}' is an IP literal or internal name"),
                ));
            }
            extra.push(host);
        }
        Ok(Self {
            extra_trusted_hosts: extra,
        })
    }

    /// Normalized operator-pinned mirror hostnames (excludes the canonical
    /// CDN list).
    pub fn extra_trusted_hosts(&self) -> &[String] {
        &self.extra_trusted_hosts
    }
}

/// Explicit end-user consent required before any byte is written to `mods/`.
/// Construct via [`ConsentToken::approved`] / [`ConsentToken::denied`] or
/// set the field directly in tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsentToken {
    pub user_approved: bool,
}

impl ConsentToken {
    pub const fn approved() -> Self {
        Self {
            user_approved: true,
        }
    }

    pub const fn denied() -> Self {
        Self {
            user_approved: false,
        }
    }
}

// ---------------------------------------------------------------------------
// URL allowlist & filename jail
// ---------------------------------------------------------------------------

/// Lowercase `host`, strip one trailing DNS root `.`, then require a strict
/// DNS name: 1..=253 bytes of `[a-z0-9.-]`, every label non-empty and not
/// starting or ending with `-`. This kills IDN homoglyphs (punycode
/// `xn--` hosts never equal a plain allowlist name), underscores,
/// whitespace, and embedded port/userinfo residue.
fn normalize_host(host: &str) -> Result<String, ModSyncError> {
    if host.is_empty() || host.len() > 253 {
        return Err(err(
            ModSyncErrorKind::UnsafeUrl,
            format!("host length {} out of bounds", host.len()),
        ));
    }
    let mut h = host.to_ascii_lowercase();
    if h.ends_with('.') {
        h.pop();
    }
    if h.is_empty()
        || !h
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-'))
    {
        return Err(err(
            ModSyncErrorKind::UnsafeUrl,
            format!("host '{host}' is not a strict DNS name"),
        ));
    }
    for label in h.split('.') {
        if label.is_empty() || label.starts_with('-') || label.ends_with('-') {
            return Err(err(
                ModSyncErrorKind::UnsafeUrl,
                format!("host '{host}' has a malformed DNS label"),
            ));
        }
    }
    Ok(h)
}

/// `host` (already normalized) is a raw IP literal in any of the textual
/// forms a URL parser might accept: dotted `127.0.0.1` / truncated `127.1`
/// / octal, dword integer `2130706433`, or hex `0x7f000001`. `[::1]`-style
/// IPv6 literals are rejected earlier by the `[` authority check.
fn is_ip_literal_host(host: &str) -> bool {
    host.parse::<std::net::Ipv4Addr>().is_ok()
        || host.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        || host.starts_with("0x")
}

/// `host` (already normalized) names a loopback/internal SSRF target that
/// must never be contacted even if an operator fumbles a mirror pin.
fn is_local_or_internal_host(host: &str) -> bool {
    host == "localhost"
        || host.ends_with(".localhost")
        || host == "local"
        || host.ends_with(".local")
        || host.ends_with(".internal")
        || host.ends_with(".lan")
        || host.ends_with(".home")
        || host.ends_with(".corp")
        || host.ends_with(".intranet")
}

/// Scheme/host/port/SSRF validation that is independent of the allowlist —
/// shared by the encoder, decoder, and [`validate_download_url`]. Returns
/// the normalized hostname on success.
fn validate_url_syntax(url: &str) -> Result<String, ModSyncError> {
    let url_err = |m: String| err(ModSyncErrorKind::UnsafeUrl, m);
    if url.is_empty() || url.len() > MAX_SYNC_URL_LEN {
        return Err(url_err(format!(
            "URL length {} out of bounds (1..={MAX_SYNC_URL_LEN})",
            url.len()
        )));
    }
    if !url.is_ascii() {
        return Err(url_err("URL must be pure ASCII".to_string()));
    }
    if url.bytes().any(|b| b <= 0x20 || b == 0x7F) {
        return Err(url_err("URL contains a control/space byte".to_string()));
    }
    // HTTPS only — no http:, file:, ftp:, javascript:, or bare `host/path`.
    if url.len() < 9 || !url.as_bytes()[..8].eq_ignore_ascii_case(b"https://") {
        return Err(url_err(format!("URL '{url}' is not an https:// URL")));
    }
    let rest = &url[8..];
    let auth_end = rest
        .find(['/', '?', '#'])
        .unwrap_or(rest.len());
    let authority = &rest[..auth_end];
    if authority.is_empty() {
        return Err(url_err(format!("URL '{url}' has an empty authority")));
    }
    // Any '@' is credentials-in-URL or host-spoofing
    // (`cdn.modrinth.com@evil.example`) — always refused.
    if authority.contains('@') {
        return Err(url_err(format!(
            "URL '{url}' embeds credentials or userinfo"
        )));
    }
    let host = if authority.starts_with('[') {
        // IPv6 literal — raw IPs are never trusted download origins.
        return Err(url_err(format!("URL '{url}' uses an IPv6 literal")));
    } else if let Some(colon) = authority.rfind(':') {
        let port = &authority[colon + 1..];
        if port != "443" {
            return Err(url_err(format!("URL '{url}' uses a non-443 port")));
        }
        &authority[..colon]
    } else {
        authority
    };
    let host = normalize_host(host)?;
    if is_ip_literal_host(&host) {
        return Err(url_err(format!("URL '{url}' uses a raw IP literal host")));
    }
    if is_local_or_internal_host(&host) {
        return Err(url_err(format!(
            "URL '{url}' targets a local/internal host"
        )));
    }
    Ok(host)
}

/// Whether `host` is a trusted download origin under `policy`: an exact
/// match to a [`TRUSTED_MOD_CDN_HOSTS`] entry or a normalized
/// operator-pinned mirror. Never a suffix match.
pub fn is_trusted_mod_cdn_host(host: &str, policy: &SyncPolicy) -> bool {
    let Ok(h) = normalize_host(host) else {
        return false;
    };
    TRUSTED_MOD_CDN_HOSTS.contains(&h.as_str())
        || policy.extra_trusted_hosts.iter().any(|m| m == &h)
}

/// Full download-URL policy check: [`validate_url_syntax`] (HTTPS only, no
/// credentials, no IP literals, no local/internal hosts, no control bytes)
/// plus the trusted-host allowlist. Fail closed on every deviation.
pub fn validate_download_url(url: &str, policy: &SyncPolicy) -> Result<(), ModSyncError> {
    let host = validate_url_syntax(url)?;
    if !is_trusted_mod_cdn_host(&host, policy) {
        return Err(err(
            ModSyncErrorKind::UnsafeUrl,
            format!("URL host '{host}' is not a trusted mod CDN"),
        ));
    }
    Ok(())
}

/// The shared basename jail behind [`validate_jar_file_name`] and
/// [`validate_mmod_file_name`]: `name` must be a pure-ASCII plain file name
/// ending in `suffix` (case-insensitive) with a non-empty stem, and may not
/// contain `/`, `\`, `:`, `..`, NUL/control/DEL bytes, a leading `.`, or
/// shell metacharacters (`$` `` ` `` `(){}[]&;|<>*?!'"~#`). Space is
/// allowed — real archives carry it — but nothing that can traverse a
/// path or expand in a shell is.
fn validate_file_name_jail(name: &str, suffix: &str) -> Result<(), ModSyncError> {
    let name_err = |m: String| err(ModSyncErrorKind::UnsafeFileName, m);
    if name.is_empty() || name.len() > MAX_SYNC_FILE_NAME_LEN {
        return Err(name_err(format!(
            "file name length {} out of bounds (1..={MAX_SYNC_FILE_NAME_LEN})",
            name.len()
        )));
    }
    if !name.is_ascii() {
        return Err(name_err(format!("file name '{name}' is not ASCII")));
    }
    for b in name.bytes() {
        match b {
            0x00..=0x1F | 0x7F => {
                return Err(name_err(format!("file name '{name}' has a control byte")));
            }
            b'/' | b'\\' => {
                return Err(name_err(format!(
                    "file name '{name}' contains a path separator"
                )));
            }
            b':' => {
                return Err(name_err(format!("file name '{name}' contains ':'")));
            }
            b'`' | b'$' | b'(' | b')' | b'{' | b'}' | b'[' | b']' | b'&' | b';' | b'|' | b'<'
            | b'>' | b'*' | b'?' | b'!' | b'\'' | b'"' | b'~' | b'#' => {
                return Err(name_err(format!(
                    "file name '{name}' contains a shell metacharacter"
                )));
            }
            _ => {}
        }
    }
    if name.starts_with('.') {
        return Err(name_err(format!("file name '{name}' is a hidden dotfile")));
    }
    if name.contains("..") {
        return Err(name_err(format!("file name '{name}' contains '..'")));
    }
    let suffix_len = suffix.len();
    if name.len() <= suffix_len || !name[name.len() - suffix_len..].eq_ignore_ascii_case(suffix) {
        return Err(name_err(format!(
            "file name '{name}' is not a {suffix} basename"
        )));
    }
    Ok(())
}

/// The `.jar` basename jail: see [`validate_file_name_jail`].
pub fn validate_jar_file_name(name: &str) -> Result<(), ModSyncError> {
    validate_file_name_jail(name, ".jar")
}

/// The `.mmod` basename jail — identical rules to [`validate_jar_file_name`]
/// but for megu's pure-data declarative archives.
pub fn validate_mmod_file_name(name: &str) -> Result<(), ModSyncError> {
    validate_file_name_jail(name, ".mmod")
}

/// Structural validation that never touches policy: mod id charset, the
/// filename jail, a parseable 64-hex digest, and a size inside
/// `1..=MAX_MOD_JAR_BYTES`. Shared by encoder, decoder, and
/// [`validate_sync_entry`].
fn validate_entry_structure(entry: &ModSyncEntry) -> Result<(), ModSyncError> {
    validate_entry_core(entry)?;
    validate_jar_file_name(&entry.file_name)?;
    Ok(())
}

/// The filename-independent half of [`validate_entry_structure`]: mod id
/// charset, digest hex, and size bound. Reused by the profile-isolation
/// planner for `.mmod` entries, which fail the `.jar` jail by design.
fn validate_entry_core(entry: &ModSyncEntry) -> Result<(), ModSyncError> {
    if entry.mod_id.is_empty()
        || entry.mod_id.len() > MAX_SYNC_MOD_ID_LEN
        || !entry
            .mod_id
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-' | b'.'))
    {
        return Err(err(
            ModSyncErrorKind::InvalidEntry,
            format!(
                "mod id {:?} is empty, over-cap, or has an illegal byte",
                entry.mod_id
            ),
        ));
    }
    if parse_sha256_hex(&entry.sha256_hex).is_none() {
        return Err(err(
            ModSyncErrorKind::InvalidEntry,
            format!("entry '{}' sha256 is not a 64-hex digest", entry.file_name),
        ));
    }
    if entry.size_bytes == 0 || entry.size_bytes > MAX_MOD_JAR_BYTES {
        return Err(err(
            ModSyncErrorKind::InvalidEntry,
            format!(
                "entry '{}' size {} out of bounds (1..={MAX_MOD_JAR_BYTES})",
                entry.file_name, entry.size_bytes
            ),
        ));
    }
    Ok(())
}

/// Every per-entry check under `policy`: structure + syntax-checked HTTPS
/// URL on the trusted-host allowlist. Anything this rejects can never be
/// downloaded or installed.
pub fn validate_sync_entry(entry: &ModSyncEntry, policy: &SyncPolicy) -> Result<(), ModSyncError> {
    validate_entry_structure(entry)?;
    validate_download_url(&entry.download_url, policy)
}

// ---------------------------------------------------------------------------
// MSY1 wire codec
// ---------------------------------------------------------------------------

fn read_u8(bytes: &[u8], cursor: &mut usize) -> Result<u8, ModSyncError> {
    let b = *bytes.get(*cursor).ok_or_else(|| {
        err(
            ModSyncErrorKind::MalformedManifest,
            "truncated MSY1 body".to_string(),
        )
    })?;
    *cursor += 1;
    Ok(b)
}

/// Read a length-prefixed UTF-8 string, checking the cap and the byte bound
/// BEFORE any allocation — an over-cap or out-of-body length fails closed
/// with zero bytes allocated.
fn read_capped_str<'a>(
    bytes: &'a [u8],
    cursor: &mut usize,
    len: usize,
    cap: usize,
    what: &str,
) -> Result<&'a str, ModSyncError> {
    if len > cap {
        return Err(err(
            ModSyncErrorKind::MalformedManifest,
            format!("{what} length {len} exceeds cap {cap}"),
        ));
    }
    let end = cursor.checked_add(len).ok_or_else(|| {
        err(
            ModSyncErrorKind::MalformedManifest,
            format!("{what} length overflows body"),
        )
    })?;
    let slice = bytes.get(*cursor..end).ok_or_else(|| {
        err(
            ModSyncErrorKind::MalformedManifest,
            format!("{what} truncated mid-string"),
        )
    })?;
    let text = std::str::from_utf8(slice).map_err(|_| {
        err(
            ModSyncErrorKind::MalformedManifest,
            format!("{what} is not valid UTF-8"),
        )
    })?;
    *cursor = end;
    Ok(text)
}

/// Deterministically encode `manifest` as an `MSY1` body:
/// `"MSY1" | u16be count | per-entry {u8 id_len, id, u8 name_len, name,
/// u16be url_len, url, u64be size, 32-byte digest}`. Entries are emitted in
/// manifest order; the same manifest always produces the same bytes.
///
/// Fail closed: refuses to encode an entry that violates the structural
/// contract (string caps, `.jar` jail, digest, size bound) or the HTTPS
/// URL syntax — a server bug surfaces at encode time, not on the client's
/// decode path. The trusted-host *allowlist* is client policy and is not
/// evaluated here.
pub fn encode_sync_manifest(manifest: &SyncManifest) -> Result<Vec<u8>, ModSyncError> {
    if manifest.entries.len() > MAX_SYNC_MODS {
        return Err(err(
            ModSyncErrorKind::TooManyEntries,
            format!(
                "{} entries exceed MAX_SYNC_MODS={MAX_SYNC_MODS}",
                manifest.entries.len()
            ),
        ));
    }
    let mut out = Vec::with_capacity(6 + manifest.entries.len() * 96);
    out.extend_from_slice(&MSY1_MAGIC);
    out.extend_from_slice(&(manifest.entries.len() as u16).to_be_bytes());
    for entry in &manifest.entries {
        validate_entry_structure(entry)?;
        validate_url_syntax(&entry.download_url)?;
        let digest = parse_sha256_hex(&entry.sha256_hex).expect("structure-checked digest");
        out.push(entry.mod_id.len() as u8);
        out.extend_from_slice(entry.mod_id.as_bytes());
        out.push(entry.file_name.len() as u8);
        out.extend_from_slice(entry.file_name.as_bytes());
        out.extend_from_slice(&(entry.download_url.len() as u16).to_be_bytes());
        out.extend_from_slice(entry.download_url.as_bytes());
        out.extend_from_slice(&entry.size_bytes.to_be_bytes());
        out.extend_from_slice(&digest);
    }
    Ok(out)
}

/// Decode an `MSY1` body produced by [`encode_sync_manifest`]. Fail closed:
/// bad magic, a count over [`MAX_SYNC_MODS`], a count the remaining bytes
/// provably cannot hold, over-cap or truncated strings, trailing bytes,
/// and any entry failing [`validate_entry_structure`] or
/// [`validate_url_syntax`] all yield `Err` — a hostile body is dropped in
/// full, never partially applied.
pub fn decode_sync_manifest(bytes: &[u8]) -> Result<SyncManifest, ModSyncError> {
    let malformed = |m: &str| err(ModSyncErrorKind::MalformedManifest, m.to_string());
    if bytes.len() < 6 {
        return Err(malformed("MSY1 body shorter than header"));
    }
    if bytes[..4] != MSY1_MAGIC {
        return Err(malformed("bad MSY1 magic"));
    }
    let count = u16::from_be_bytes([bytes[4], bytes[5]]) as usize;
    if count > MAX_SYNC_MODS {
        return Err(err(
            ModSyncErrorKind::TooManyEntries,
            format!("declared count {count} exceeds MAX_SYNC_MODS={MAX_SYNC_MODS}"),
        ));
    }
    let mut cursor = 6usize;
    // Pre-allocation bound: each entry costs at least MIN_ENTRY_WIRE_BYTES,
    // so a larger count is provably malformed before Vec::with_capacity.
    if count > (bytes.len() - cursor) / MIN_ENTRY_WIRE_BYTES {
        return Err(malformed("declared count exceeds remaining body"));
    }
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        let id_len = read_u8(bytes, &mut cursor)? as usize;
        let mod_id =
            read_capped_str(bytes, &mut cursor, id_len, MAX_SYNC_MOD_ID_LEN, "mod_id")?.to_owned();
        let name_len = read_u8(bytes, &mut cursor)? as usize;
        let file_name = read_capped_str(
            bytes,
            &mut cursor,
            name_len,
            MAX_SYNC_FILE_NAME_LEN,
            "file_name",
        )?
        .to_owned();
        let url_len =
            u16::from_be_bytes([read_u8(bytes, &mut cursor)?, read_u8(bytes, &mut cursor)?])
                as usize;
        let download_url =
            read_capped_str(bytes, &mut cursor, url_len, MAX_SYNC_URL_LEN, "url")?.to_owned();
        let end = cursor
            .checked_add(8)
            .ok_or_else(|| malformed("size overflow"))?;
        let size_slice = bytes
            .get(cursor..end)
            .ok_or_else(|| malformed("truncated size"))?;
        let size_bytes = u64::from_be_bytes(size_slice.try_into().expect("8-byte slice"));
        cursor = end;
        let end = cursor
            .checked_add(32)
            .ok_or_else(|| malformed("digest overflow"))?;
        let digest_slice = bytes
            .get(cursor..end)
            .ok_or_else(|| malformed("truncated digest"))?;
        let mut digest = [0u8; 32];
        digest.copy_from_slice(digest_slice);
        cursor = end;
        entries.push(ModSyncEntry {
            mod_id,
            file_name,
            download_url,
            sha256_hex: digest_hex(&digest),
            size_bytes,
        });
    }
    if cursor != bytes.len() {
        return Err(malformed("trailing bytes after final entry"));
    }
    for entry in &entries {
        validate_entry_structure(entry)?;
        validate_url_syntax(&entry.download_url)?;
    }
    Ok(SyncManifest { entries })
}

// ---------------------------------------------------------------------------
// Content-addressed manifest identity and diff planning (NET-3c)
// ---------------------------------------------------------------------------

/// SHA-256 over the canonical sorted entries, independent of manifest order
/// and URL spelling. The input is `u32be count`, followed by each tuple in
/// `(mod_id, file_name, size_bytes, sha256)` order: length-prefixed UTF-8 id
/// and filename (`u64be` lengths), `u64be` size, and the lowercase hex digest
/// (`u64be` length followed by bytes). Length prefixes prevent ambiguity.
/// A root must only be trusted after the manifest itself has been validated.
pub fn manifest_root_hash(manifest: &ModSyncManifest) -> [u8; 32] {
    let mut entries: Vec<_> = manifest
        .entries
        .iter()
        .map(|e| {
            (
                &e.mod_id,
                &e.file_name,
                e.size_bytes,
                e.sha256_hex.to_ascii_lowercase(),
            )
        })
        .collect();
    entries.sort();

    let mut hasher = Sha256::new();
    hasher.update(&(entries.len() as u32).to_be_bytes());
    for (id, name, size, digest) in entries {
        for field in [id.as_bytes(), name.as_bytes()] {
            hasher.update(&(field.len() as u64).to_be_bytes());
            hasher.update(field);
        }
        hasher.update(&size.to_be_bytes());
        hasher.update(&(digest.len() as u64).to_be_bytes());
        hasher.update(digest.as_bytes());
    }
    hasher.finalize()
}

/// Encode the 36-byte `MSH1` fast-path probe.
pub fn encode_root_hash_probe(root_hash: &[u8; 32]) -> [u8; 36] {
    let mut probe = [0u8; 36];
    probe[..4].copy_from_slice(&MSH1_MAGIC);
    probe[4..].copy_from_slice(root_hash);
    probe
}

/// Reject probes of any other version or length, including trailing bytes.
pub fn decode_root_hash_probe(probe: &[u8]) -> Result<[u8; 32], ModSyncError> {
    if probe.len() != 36 || probe[..4] != MSH1_MAGIC {
        return Err(err(
            ModSyncErrorKind::MalformedManifest,
            "MSH1 probe must have exact magic and 36 bytes",
        ));
    }
    let mut root = [0u8; 32];
    root.copy_from_slice(&probe[4..]);
    Ok(root)
}

/// Disjoint diff for a validated server manifest against a client's known
/// entries. `removed` holds old filenames, including renamed updates.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModSyncDiff {
    pub unchanged: Vec<ModSyncEntry>,
    pub added: Vec<ModSyncEntry>,
    pub updated: Vec<ModSyncEntry>,
    pub removed: Vec<String>,
    pub skipped_builtin_perf: Vec<String>,
}

fn checked_manifest_entries<'a>(
    entries: &'a [ModSyncEntry],
    policy: Option<&SyncPolicy>,
) -> Result<BTreeMap<String, &'a ModSyncEntry>, ModSyncError> {
    if entries.len() > MAX_SYNC_MODS {
        return Err(err(
            ModSyncErrorKind::TooManyEntries,
            "manifest entry count exceeds cap",
        ));
    }
    let mut ids = BTreeMap::new();
    let mut names = BTreeSet::new();
    for entry in entries {
        validate_entry_structure(entry)?;
        if let Some(policy) = policy {
            validate_download_url(&entry.download_url, policy)?;
        }
        let id = entry.mod_id.to_ascii_lowercase();
        if !ids.contains_key(&id) && names.insert(entry.file_name.to_ascii_lowercase()) {
            ids.insert(id, entry);
        } else {
            return Err(err(
                ModSyncErrorKind::InvalidEntry,
                format!(
                    "duplicate mod id or filename in manifest: '{}'",
                    entry.file_name
                ),
            ));
        }
    }
    Ok(ids)
}

/// Validate the entire server manifest before computing any removals.
/// Canonical CDN policy applies unless the caller supplies pinned mirrors
/// through [`compute_manifest_diff_with_policy`].
pub fn compute_manifest_diff(
    local_entries: &[ModSyncEntry],
    server_manifest: &ModSyncManifest,
) -> Result<ModSyncDiff, ModSyncError> {
    compute_manifest_diff_with_policy(local_entries, server_manifest, &SyncPolicy::canonical())
}

/// Diff with an explicitly configured CDN/mirror allowlist.
pub fn compute_manifest_diff_with_policy(
    local_entries: &[ModSyncEntry],
    server_manifest: &ModSyncManifest,
    policy: &SyncPolicy,
) -> Result<ModSyncDiff, ModSyncError> {
    // Validation must complete before even considering the local inventory:
    // corrupt or hostile server input cannot produce a deletion list.
    let server = checked_manifest_entries(&server_manifest.entries, Some(policy))?;
    let local = checked_manifest_entries(local_entries, None)?;
    let server_names: BTreeSet<_> = server_manifest
        .entries
        .iter()
        .map(|e| e.file_name.to_ascii_lowercase())
        .collect();

    let mut diff = ModSyncDiff::default();
    for entry in &server_manifest.entries {
        if is_superseded_sync_entry(entry) {
            diff.skipped_builtin_perf.push(entry.mod_id.clone());
            continue;
        }
        match local.get(&entry.mod_id.to_ascii_lowercase()) {
            None => diff.added.push(entry.clone()),
            Some(old)
                if old.file_name == entry.file_name
                    && old.size_bytes == entry.size_bytes
                    && parse_sha256_hex(&old.sha256_hex) == parse_sha256_hex(&entry.sha256_hex) =>
            {
                diff.unchanged.push(entry.clone());
            }
            Some(_) => diff.updated.push(entry.clone()),
        }
    }
    for (id, old) in local {
        if is_superseded_sync_entry(old) {
            continue;
        }
        let retained_name = server_names.contains(&old.file_name.to_ascii_lowercase());
        let same_name = server
            .get(&id)
            .is_some_and(|new| new.file_name.eq_ignore_ascii_case(&old.file_name));
        if !retained_name && !same_name {
            diff.removed.push(old.file_name.clone());
        }
    }
    Ok(diff)
}

// ---------------------------------------------------------------------------
// Sync planning & verified install
// ---------------------------------------------------------------------------

/// Whether `entry` names a performance mod `megu` already implements
/// natively — checked by the advertised `mod_id` AND the id inferred from
/// the JAR filename, with `-`/`_` folded so `ferrite_core` still matches
/// `ferritecore`. Skipped entries are never downloaded.
pub fn is_superseded_sync_entry(entry: &ModSyncEntry) -> bool {
    is_superseded_id(&entry.mod_id)
        || infer_candidate_mod_id(&entry.file_name).is_some_and(|id| is_superseded_id(&id))
}

fn is_superseded_id(mod_id: &str) -> bool {
    let key = normalized_id_key(mod_id);
    BUILTIN_SUPERSEDED_PERF_MODS
        .iter()
        .any(|b| normalized_id_key(b) == key)
}

/// `-`/`_`-insensitive lowercase comparison key, matching
/// `modpack::normalized_mod_key` semantics.
fn normalized_id_key(id: &str) -> String {
    id.bytes()
        .filter(|b| !matches!(b, b'-' | b'_'))
        .map(|b| b.to_ascii_lowercase() as char)
        .collect()
}

/// A manifest entry the client will not download, with the reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RejectedSyncEntry {
    pub mod_id: String,
    pub file_name: String,
    pub reason: String,
}

/// What [`plan_mod_sync`] decided for a manifest against the client's
/// `mods/` directory. Disjoint partitions: every entry lands in exactly
/// one bucket.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModSyncPlan {
    /// `file_name`s whose on-disk bytes already match the manifest digest
    /// and size — nothing to fetch.
    pub already_installed_verified: Vec<String>,
    /// Entries that passed every check and must be downloaded over HTTPS,
    /// then installed through [`install_verified_bytes`].
    pub to_download: Vec<ModSyncEntry>,
    /// `mod_id`s auto-skipped because
    /// [`BUILTIN_SUPERSEDED_PERF_MODS`] already covers them.
    pub skipped_builtin_perf: Vec<String>,
    /// Entries that failed validation, duplicated a target name, or point
    /// at an unsafe on-disk target — with the fail-closed reason.
    pub rejected_entries: Vec<RejectedSyncEntry>,
}

/// Partition `manifest` against the client's `mods/` directory. Purely
/// observational — reads and hashes existing files but writes nothing.
/// Entries are checked in order: full validation first (a malformed
/// "sodium" entry is *rejected*, not silently skipped), then duplicate
/// `file_name` detection, then [`BUILTIN_SUPERSEDED_PERF_MODS`]
/// auto-skip, then on-disk verification.
pub fn plan_mod_sync(manifest: &SyncManifest, mods_dir: &Path, policy: &SyncPolicy) -> ModSyncPlan {
    let mut plan = ModSyncPlan::default();
    let mut seen_names = BTreeSet::new();
    for entry in &manifest.entries {
        let reject = |plan: &mut ModSyncPlan, reason: String| {
            plan.rejected_entries.push(RejectedSyncEntry {
                mod_id: entry.mod_id.clone(),
                file_name: entry.file_name.clone(),
                reason,
            });
        };
        if let Err(e) = validate_sync_entry(entry, policy) {
            reject(&mut plan, e.to_string());
            continue;
        }
        // `a.jar` and `A.JAR` collide on every case-insensitive client FS —
        // keep the first, reject the rest rather than race the last write.
        if !seen_names.insert(entry.file_name.to_ascii_lowercase()) {
            reject(
                &mut plan,
                format!("duplicate target file name '{}'", entry.file_name),
            );
            continue;
        }
        if is_superseded_sync_entry(entry) {
            plan.skipped_builtin_perf.push(entry.mod_id.clone());
            continue;
        }
        let target = mods_dir.join(&entry.file_name);
        match fs::symlink_metadata(&target) {
            Ok(meta) if meta.file_type().is_symlink() => {
                reject(
                    &mut plan,
                    format!(
                        "existing '{}' is a symlink — refusing to touch it",
                        entry.file_name
                    ),
                );
            }
            Ok(meta) if meta.is_dir() => {
                reject(
                    &mut plan,
                    format!(
                        "existing '{}' is a directory — cannot overwrite",
                        entry.file_name
                    ),
                );
            }
            Ok(_) => match hash_file_capped(&target) {
                Ok((digest, len)) => {
                    let expected =
                        parse_sha256_hex(&entry.sha256_hex).expect("structure-checked digest");
                    if len == entry.size_bytes && digest_eq(&digest, &expected) {
                        plan.already_installed_verified
                            .push(entry.file_name.clone());
                    } else {
                        plan.to_download.push(entry.clone());
                    }
                }
                Err(_) => plan.to_download.push(entry.clone()),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                plan.to_download.push(entry.clone());
            }
            Err(e) => reject(&mut plan, format!("cannot stat target: {e}")),
        }
    }
    plan
}

// All staging basenames stay short even when an accepted JAR basename is
// exactly NAME_MAX bytes. Per-process monotonic ids avoid timestamp entropy.
static NEXT_STAGE_ID: AtomicU64 = AtomicU64::new(0);

fn stage_path(dir: &Path) -> PathBuf {
    dir.join(format!(
        ".msync-{:x}-{:x}.part",
        std::process::id(),
        NEXT_STAGE_ID.fetch_add(1, Ordering::Relaxed)
    ))
}

struct StagedPath {
    path: PathBuf,
    cleanup: bool,
}

impl StagedPath {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            cleanup: true,
        }
    }

    fn published(&mut self) {
        self.cleanup = false;
    }
}

impl Drop for StagedPath {
    fn drop(&mut self) {
        if self.cleanup {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn create_stage(dir: &Path) -> io::Result<(fs::File, StagedPath)> {
    for _ in 0..32 {
        let path = stage_path(dir);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((file, StagedPath::new(path))),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "staging filenames exhausted",
    ))
}

fn refuse_symlink_or_directory(path: &Path) -> Result<(), ModSyncError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(err(
            ModSyncErrorKind::SymlinkEscape,
            format!("symlink refused at '{}'", path.display()),
        )),
        Ok(meta) if meta.is_dir() => Err(err(
            ModSyncErrorKind::InvalidEntry,
            format!("expected a regular file at '{}'", path.display()),
        )),
        Ok(meta) if !meta.is_file() => Err(err(
            ModSyncErrorKind::InvalidEntry,
            format!("special file refused at '{}'", path.display()),
        )),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io_err(e)),
    }
}

fn refuse_symlink_ancestors(path: &Path) -> Result<(), ModSyncError> {
    for ancestor in path.ancestors() {
        match fs::symlink_metadata(ancestor) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(err(
                    ModSyncErrorKind::SymlinkEscape,
                    format!(
                        "symlink directory component refused at '{}'",
                        ancestor.display()
                    ),
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_err(e)),
            _ => {}
        }
    }
    Ok(())
}

fn ensure_real_directory(path: &Path) -> Result<(), ModSyncError> {
    refuse_symlink_ancestors(path)?;
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(err(
            ModSyncErrorKind::SymlinkEscape,
            format!("symlink directory refused at '{}'", path.display()),
        )),
        Ok(meta) if !meta.is_dir() => Err(err(
            ModSyncErrorKind::InvalidEntry,
            format!("not a directory: '{}'", path.display()),
        )),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(path).map_err(io_err)?;
            ensure_real_directory(path)
        }
        Err(e) => Err(io_err(e)),
    }
}

fn verified_blob(path: &Path, expected: &[u8; 32]) -> Result<(), ModSyncError> {
    refuse_symlink_or_directory(path)?;
    let (digest, len) = hash_file_capped(path).map_err(io_err)?;
    if len == 0 || len > MAX_MOD_JAR_BYTES || !digest_eq(&digest, expected) {
        return Err(err(
            ModSyncErrorKind::DigestMismatch,
            format!(
                "cached or staged blob '{}' failed SHA-256 verification",
                path.display()
            ),
        ));
    }
    Ok(())
}

/// Shared verified JAR store. The digest is the cache key, so different mod
/// filenames and profiles can reuse the same blob safely.
#[derive(Clone, Debug)]
pub struct ContentAddressedModCache {
    root: PathBuf,
}

impl ContentAddressedModCache {
    pub fn new(cache_root: impl Into<PathBuf>) -> Self {
        Self {
            root: cache_root.into(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Install verified bytes under `<cache_root>/<sha256>.jar` exactly once.
    /// An exclusive temp write and `hard_link` publish prevent overwriting a
    /// concurrently inserted blob or a pre-planted symlink.
    pub fn store_verified_bytes(
        &self,
        sha256: &[u8; 32],
        bytes: &[u8],
    ) -> Result<PathBuf, ModSyncError> {
        if bytes.is_empty() || bytes.len() as u64 > MAX_MOD_JAR_BYTES {
            return Err(err(
                ModSyncErrorKind::SizeMismatch,
                "cache blob size is out of bounds",
            ));
        }
        if !digest_eq(&crate::mod_sync::sha256(bytes), sha256) {
            return Err(err(
                ModSyncErrorKind::DigestMismatch,
                "cache input digest mismatch",
            ));
        }
        ensure_real_directory(&self.root)?;
        let target = self.root.join(format!("{}.jar", digest_hex(sha256)));
        if fs::symlink_metadata(&target).is_ok() {
            verified_blob(&target, sha256)?;
            return Ok(target);
        }

        let (mut file, stage) = create_stage(&self.root).map_err(io_err)?;
        file.write_all(bytes).map_err(io_err)?;
        file.sync_all().map_err(io_err)?;
        // Hardlinked profile copies inherit read-only cache permissions.
        // Unix allows unlinking a read-only file from a writable directory.
        #[cfg(unix)]
        {
            let mut permissions = file.metadata().map_err(io_err)?.permissions();
            permissions.set_readonly(true);
            file.set_permissions(permissions).map_err(io_err)?;
        }
        drop(file);
        verified_blob(&stage.path, sha256)?;
        match fs::hard_link(&stage.path, &target) {
            Ok(()) => Ok(target),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                verified_blob(&target, sha256)?;
                Ok(target)
            }
            Err(e) => Err(io_err(e)),
        }
    }

    pub fn materialize_into_profile(
        &self,
        sha256: &[u8; 32],
        profile_mods_dir: &Path,
        file_name: &str,
        consent: &ConsentToken,
    ) -> Result<PathBuf, ModSyncError> {
        materialize_into_profile(&self.root, sha256, profile_mods_dir, file_name, consent)
    }

    pub fn prune_removed(
        &self,
        profile_mods_dir: &Path,
        removed_file_names: &[String],
        consent: &ConsentToken,
    ) -> Result<usize, ModSyncError> {
        prune_removed(profile_mods_dir, removed_file_names, consent)
    }
}

/// Materialize a verified cached JAR, preferring an atomic hard-link install
/// and falling back to a staged atomic copy across filesystems.
pub fn materialize_into_profile(
    cache_root: &Path,
    sha256: &[u8; 32],
    profile_mods_dir: &Path,
    file_name: &str,
    consent: &ConsentToken,
) -> Result<PathBuf, ModSyncError> {
    if !consent.user_approved {
        return Err(err(
            ModSyncErrorKind::ConsentRequired,
            "mod install requires consent",
        ));
    }
    validate_jar_file_name(file_name)?;
    ensure_real_directory(cache_root)?;
    let cached = cache_root.join(format!("{}.jar", digest_hex(sha256)));
    verified_blob(&cached, sha256)?;
    ensure_real_directory(profile_mods_dir)?;
    let target = profile_mods_dir.join(file_name);
    refuse_symlink_or_directory(&target)?;

    let mut linked = None;
    let mut fallback = false;
    for _ in 0..32 {
        let path = stage_path(profile_mods_dir);
        match fs::hard_link(&cached, &path) {
            Ok(()) => {
                linked = Some(StagedPath::new(path));
                break;
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(_) => {
                fallback = true;
                break;
            }
        }
    }
    let mut stage = if let Some(stage) = linked {
        stage
    } else if fallback {
        // create_new is O_EXCL, so a hostile staging symlink is never opened.
        let (mut file, stage) = create_stage(profile_mods_dir).map_err(io_err)?;
        let source = fs::File::open(&cached).map_err(io_err)?;
        let copied =
            io::copy(&mut source.take(MAX_MOD_JAR_BYTES + 1), &mut file).map_err(io_err)?;
        if copied > MAX_MOD_JAR_BYTES {
            return Err(err(
                ModSyncErrorKind::SizeMismatch,
                "cached blob grew beyond the size cap",
            ));
        }
        file.sync_all().map_err(io_err)?;
        drop(file);
        stage
    } else {
        return Err(io_err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "staging filenames exhausted",
        )));
    };
    verified_blob(&stage.path, sha256)?;
    refuse_symlink_or_directory(&target)?;
    fs::rename(&stage.path, &target).map_err(io_err)?;
    stage.published();
    if let Err(error) = verified_blob(&target, sha256) {
        let _ = fs::remove_file(&target);
        return Err(error);
    }
    Ok(target)
}

/// Delete only approved plain `.jar` basenames from a real profile directory.
/// Every name and candidate target is checked before the first deletion.
pub fn prune_removed(
    profile_mods_dir: &Path,
    removed_file_names: &[String],
    consent: &ConsentToken,
) -> Result<usize, ModSyncError> {
    if !consent.user_approved {
        return Err(err(
            ModSyncErrorKind::ConsentRequired,
            "mod removal requires consent",
        ));
    }
    for name in removed_file_names {
        validate_jar_file_name(name)?;
    }
    refuse_symlink_ancestors(profile_mods_dir)?;
    match fs::symlink_metadata(profile_mods_dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(io_err(e)),
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(err(
                ModSyncErrorKind::SymlinkEscape,
                "profile mods directory is a symlink",
            ));
        }
        Ok(meta) if !meta.is_dir() => {
            return Err(err(
                ModSyncErrorKind::InvalidEntry,
                "profile mods path is not a directory",
            ));
        }
        Ok(_) => {}
    }
    for name in removed_file_names {
        refuse_symlink_or_directory(&profile_mods_dir.join(name))?;
    }
    let mut removed = 0;
    for name in removed_file_names {
        match fs::remove_file(profile_mods_dir.join(name)) {
            Ok(()) => removed += 1,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_err(e)),
        }
    }
    Ok(removed)
}

/// Atomically install already-downloaded `bytes` for `entry` into
/// `mods_dir`, gated on explicit user consent.
///
/// Fail-closed sequence — anything short of full success writes NOTHING
/// (or removes a partially staged temp file):
/// 1. `consent.user_approved` must be `true`.
/// 2. [`validate_sync_entry`] — URL allowlist, filename jail, digest,
///    size — plus the superseded-perf-mod guard.
/// 3. `bytes.len() == entry.size_bytes` and
///    `sha256(bytes) ==` the manifest digest, compared in constant time.
/// 4. Refuse to write through a pre-existing symlink at the target or the
///    staging path (both are unlinked inside `mods/` only).
/// 5. Stage to a bounded, unique `.msync-*.part` inside `mods/` (created
///    `O_EXCL`, fsynced), then rename — atomic on POSIX.
/// 6. Re-hash the installed file; on mismatch the file is removed.
///
/// Returns the installed path. No network I/O happens here — the caller
/// downloads `to_download` URLs itself.
pub fn install_verified_bytes(
    mods_dir: &Path,
    entry: &ModSyncEntry,
    bytes: &[u8],
    consent: &ConsentToken,
    policy: &SyncPolicy,
) -> Result<PathBuf, ModSyncError> {
    if !consent.user_approved {
        return Err(err(
            ModSyncErrorKind::ConsentRequired,
            format!(
                "user consent required before installing '{}'",
                entry.file_name
            ),
        ));
    }
    validate_sync_entry(entry, policy)?;
    if is_superseded_sync_entry(entry) {
        return Err(err(
            ModSyncErrorKind::InvalidEntry,
            format!(
                "'{}' is superseded by built-in optimizations — never installed",
                entry.mod_id
            ),
        ));
    }
    if bytes.len() as u64 != entry.size_bytes {
        return Err(err(
            ModSyncErrorKind::SizeMismatch,
            format!(
                "'{}': downloaded {} bytes, manifest expects {}",
                entry.file_name,
                bytes.len(),
                entry.size_bytes
            ),
        ));
    }
    let expected = parse_sha256_hex(&entry.sha256_hex).expect("structure-checked digest");
    if !digest_eq(&sha256(bytes), &expected) {
        return Err(err(
            ModSyncErrorKind::DigestMismatch,
            format!("'{}' failed SHA-256 verification", entry.file_name),
        ));
    }

    ensure_real_directory(mods_dir)?;
    let target = mods_dir.join(&entry.file_name);
    if let Ok(meta) = fs::symlink_metadata(&target) {
        if meta.file_type().is_symlink() {
            return Err(err(
                ModSyncErrorKind::SymlinkEscape,
                format!(
                    "'{}' exists as a symlink — refusing to write through it",
                    entry.file_name
                ),
            ));
        }
    }

    // Stage on the same filesystem under a short, unique O_EXCL basename.
    // Only the stage created by this call is ever removed on failure.
    let (mut file, mut stage) = create_stage(mods_dir).map_err(io_err)?;
    file.write_all(bytes).map_err(io_err)?;
    file.sync_all().map_err(io_err)?;
    drop(file);
    if let Err(first) = fs::rename(&stage.path, &target) {
        // Windows refuses rename-over-existing; remove the target (a
        // symlink swap-in only loses the link itself) and retry once.
        let _ = first;
        refuse_symlink_or_directory(&target)?;
        if fs::symlink_metadata(&target).is_ok() {
            fs::remove_file(&target).map_err(io_err)?;
        }
        if let Err(e) = fs::rename(&stage.path, &target) {
            return Err(io_err(e));
        }
    }
    stage.published();
    // Post-install verification: hash what's actually on disk now. A
    // mismatch deletes the planted file rather than leaving corrupt bytes
    // in `mods/`.
    let verified = hash_file_capped(&target)
        .map(|(digest, len)| len == entry.size_bytes && digest_eq(&digest, &expected))
        .unwrap_or(false);
    if !verified {
        let _ = fs::remove_file(&target);
        return Err(err(
            ModSyncErrorKind::DigestMismatch,
            format!("'{}' failed post-install re-verification", entry.file_name),
        ));
    }
    // Best-effort directory fsync so the rename survives a crash; not all
    // filesystems support it, so the result is ignored.
    if let Ok(dir) = fs::File::open(mods_dir) {
        let _ = dir.sync_all();
    }
    Ok(target)
}

// ---------------------------------------------------------------------------
// Sandboxed per-server profiles & explicit consent approval plan
// ---------------------------------------------------------------------------
//
// SAFE-MODSYNC-PROFILE-ISOLATION: the legacy flow installs server-required
// mods into the player's shared `mods/` directory, so connecting to the
// wrong server can scramble a working setup. This section adds a pure,
// deterministic planner that instead gives EVERY server its own sandboxed
// profile directory (`profiles/server-<hash>/mods/`) and overlays the
// player's personal client-only mods on top — suspending (never deleting)
// any personal mod that conflicts with a server requirement for that
// session only.
//
// Four distribution sources are recognised, each routed to the safest
// possible handling:
//
// - [`ModSourceKind::ModrinthCdn`] and [`ModSourceKind::GitHubRelease`]
//   are hash-pinned direct fetches — they land in
//   `auto_fetch_after_consent` and may only run after the user approves
//   the [`ModSyncApprovalPlan`].
// - [`ModSourceKind::CurseForgeBrowserPickup`] honours CurseForge's
//   distribution terms: the client opens the official project page and
//   the user drops the downloaded file into a pickup folder, matched by
//   exact SHA-256. These NEVER auto-fetch.
// - [`ModSourceKind::ServerDeclarativeMmod`] covers megu's pure-data
//   `.mmod` archives. A direct in-session server push (marked by
//   [`SERVER_PUSH_URL_SCHEME`]) is accepted ONLY for `.mmod` basenames —
//   a pushed `.jar`/`.class`/executable is a hard error, so server push
//   can never become an RCE or arbitrary-file-drop vector.
//
// [`build_sync_approval_plan`] is pure: no clock, no filesystem, no
// network — the same inputs always produce the same plan.

/// `download_url` marker for a direct in-session server push. The bytes
/// ride the session payload rather than HTTPS; `sha256_hex` +
/// `size_bytes` are still enforced before install. ONLY valid for
/// `.mmod` entries — pushing a `.jar` (or any other executable format)
/// is rejected outright.
pub const SERVER_PUSH_URL_SCHEME: &str = "megu-server-push:";

/// Distribution channel a planned sync entry belongs to. The badge is
/// shown to the user in the consent UI so they know exactly where each
/// file will come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModSourceKind {
    /// `https://cdn.modrinth.com/...` — verified SHA-256 direct fetch.
    ModrinthCdn,
    /// `https://github.com/<owner>/<repo>/releases/download/<tag>/<file>`
    /// — verified SHA-256 direct fetch, URL shape strictly validated.
    GitHubRelease,
    /// CurseForge project page / forgecdn host — 100% TOS-compliant
    /// manual browser pickup matched by SHA-256; never auto-fetched.
    CurseForgeBrowserPickup,
    /// megu `.mmod` pure-data/asset archive — server push or verified
    /// fetch; contains no executable bytecode by construction.
    ServerDeclarativeMmod,
    /// Any other HTTPS origin — routed to manual browser pickup only,
    /// never auto-fetched, so an unexpected host can never silently
    /// become a download source.
    UnknownExternal,
}

/// One manifest entry's planned handling under a [`ModSyncApprovalPlan`].
/// Carries everything the consent UI and the fetch/install stages need:
/// the exact expected bytes (`sha256_hex` + `size_bytes`), the official
/// URL to show the user, and the [`ModSourceKind`] badge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncPlanEntry {
    pub mod_id: String,
    pub file_name: String,
    pub download_url: String,
    pub sha256_hex: String,
    pub size_bytes: u64,
    pub source: ModSourceKind,
}

/// The explicit user-approval plan for syncing `manifest` into one
/// server's sandboxed profile. Produced by
/// [`build_sync_approval_plan`]; nothing is fetched or written until the
/// user consents and the fetch/install stages run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModSyncApprovalPlan {
    /// Sandboxed profile directory name under the client's profiles
    /// root: `"server-<16 lowercase hex chars of SHA-256(server_id)>"`.
    /// Two different servers can never collide onto the same directory,
    /// and the player's base `mods/` is never touched.
    pub profile_dir_name: String,
    /// Hash-pinned entries (Modrinth CDN, GitHub releases, declarative
    /// `.mmod`) that MAY be fetched over HTTPS — but only after the user
    /// approves this plan.
    pub auto_fetch_after_consent: Vec<SyncPlanEntry>,
    /// Entries requiring manual browser pickup (CurseForge and any
    /// unrecognised origin). The official URL plus expected SHA-256 are
    /// carried so the pickup folder can match the file the user
    /// downloads by hand.
    pub manual_browser_pickup: Vec<SyncPlanEntry>,
    /// Personal client-only mod ids kept active in the overlay — they do
    /// not conflict with anything the server requires.
    pub preserved_personal_mods: Vec<String>,
    /// `(mod_id, reason)` pairs for personal mods temporarily suspended
    /// for THIS server session only — never deleted, restored on
    /// disconnect or when switching servers.
    pub temporarily_suspended_personal_mods: Vec<(String, String)>,
    /// `true` whenever ANY change is needed: a non-empty fetch list, a
    /// non-empty pickup list, or any suspended personal mod. `false`
    /// only when the profile is already 100% in sync with zero changes.
    pub requires_explicit_user_consent: bool,
}

/// `download_url` names a direct in-session server push.
fn is_server_push_url(url: &str) -> bool {
    url.starts_with(SERVER_PUSH_URL_SCHEME)
}

fn has_suffix_ci(name: &str, suffix: &str) -> bool {
    name.len() > suffix.len() && name[name.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
}

/// Deterministic sandboxed profile directory name for `server_id`:
/// `"server-"` + the first 16 lowercase hex chars of
/// `SHA-256(server_id)`. Server A and Server B therefore always get
/// distinct directories — zero cross-contamination — while repeat
/// connects to the same server reuse the same profile.
///
/// `server_id` must be non-empty, at most 256 bytes of pure ASCII
/// without control/space bytes; anything else is a hard error rather
/// than a silently hashed surprise.
pub fn server_profile_dir_name(server_id: &str) -> Result<String, ModSyncError> {
    if server_id.is_empty()
        || server_id.len() > 256
        || !server_id.is_ascii()
        || server_id.bytes().any(|b| b <= 0x20 || b == 0x7F)
    {
        return Err(err(
            ModSyncErrorKind::InvalidEntry,
            format!("server id {server_id:?} is empty, over-cap, or not clean ASCII"),
        ));
    }
    let digest = digest_hex(&sha256(server_id.as_bytes()));
    Ok(format!("server-{}", &digest[..16]))
}

/// Strict `https://github.com/<owner>/<repo>/releases/download/<tag>/<file>`
/// validation. On top of [`validate_url_syntax`] (HTTPS-only, no
/// credentials, no IP literals, no local/internal hosts, port 443 only)
/// this requires the exact release-download path shape and rejects `..`
/// traversal segments, percent-encoding, backslashes, `@`, query strings,
/// and fragments — a GitHub badge can never be forged by URL trickery.
fn validate_github_release_url(url: &str) -> Result<(), ModSyncError> {
    let url_err = |m: String| err(ModSyncErrorKind::UnsafeUrl, m);
    let host = validate_url_syntax(url)?;
    if host != "github.com" {
        return Err(url_err(format!(
            "URL host '{host}' is not github.com"
        )));
    }
    // No query or fragment — release download URLs carry neither, and
    // either is a classic parameter-pollution/trickery vector.
    if url.contains('?') || url.contains('#') {
        return Err(url_err(format!(
            "GitHub release URL '{url}' carries a query or fragment"
        )));
    }
    let rest = &url[8..]; // past "https://" (any casing — same length)
    let auth_end = rest.find('/').unwrap_or(rest.len());
    let path = &rest[auth_end..];
    if !path.starts_with('/') {
        return Err(url_err(format!(
            "GitHub release URL '{url}' has no path"
        )));
    }
    let segments: Vec<&str> = path[1..].split('/').collect();
    // Exactly: <owner>/<repo>/releases/download/<tag>/<file>
    if segments.len() != 6
        || segments[2] != "releases"
        || segments[3] != "download"
    {
        return Err(url_err(format!(
            "URL '{url}' is not a github.com releases/download path"
        )));
    }
    let owner_ok = |s: &str| {
        !s.is_empty()
            && s.len() <= 100
            && s.bytes()
                .all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-'))
    };
    let repo_ok = |s: &str| {
        !s.is_empty()
            && s.len() <= 100
            && s.bytes().all(|b| {
                matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_')
            })
    };
    // Tag and asset name: printable ASCII minus the trickery bytes.
    // `%` (encoding tricks), `\` (separator confusion), `@` (authority
    // spoof residue), `..`/`.` segments (traversal).
    let loose_ok = |s: &str| {
        !s.is_empty()
            && s != "."
            && s != ".."
            && !s.contains("..")
            && s.bytes()
                .all(|b| (0x21..=0x7E).contains(&b) && !matches!(b, b'%' | b'\\' | b'@'))
    };
    if !owner_ok(segments[0])
        || !repo_ok(segments[1])
        || !loose_ok(segments[4])
        || !loose_ok(segments[5])
    {
        return Err(url_err(format!(
            "GitHub release URL '{url}' has a malformed path segment"
        )));
    }
    Ok(())
}

/// `host` (already normalized) is a CurseForge distribution origin:
/// `curseforge.com`/`*.curseforge.com` project pages or the `forgecdn.net`
/// file CDN. Suffix matching requires the dot boundary, so
/// `notcurseforge.com` never matches.
fn is_curseforge_host(host: &str) -> bool {
    host == "curseforge.com"
        || host.ends_with(".curseforge.com")
        || host == "forgecdn.net"
        || host.ends_with(".forgecdn.net")
}

/// Classify one manifest entry into its [`ModSourceKind`] and target
/// bucket, applying every fail-closed guard:
///
/// - Server push (`megu-server-push:` URLs) is ONLY legal for `.mmod`
///   basenames — a pushed `.jar` is an RCE/arbitrary-drop attempt and is
///   a hard error for the whole plan.
/// - `.mmod` entries are pure-data archives: the `.mmod` jail applies and
///   the URL may be a server push or any syntactically valid HTTPS URL
///   (the bytes are hash-pinned, so the host allowlist is not required).
/// - `.jar` entries must pass the `.jar` jail and the full URL syntax
///   check, then classify by host: Modrinth CDN / strict GitHub release
///   path → auto-fetch; CurseForge → manual pickup; anything else →
///   manual pickup under [`ModSourceKind::UnknownExternal`].
/// - Any other extension is rejected — the planner only knows how to
///   handle mods and declarative archives.
fn classify_plan_entry(entry: &ModSyncEntry) -> Result<(ModSourceKind, bool), ModSyncError> {
    let entry_err = |m: String| err(ModSyncErrorKind::InvalidEntry, m);
    validate_entry_core(entry)?;

    if is_server_push_url(&entry.download_url) {
        if !has_suffix_ci(&entry.file_name, ".mmod") {
            return Err(entry_err(format!(
                "direct server push of '{}' refused — only .mmod declarative archives may be pushed",
                entry.file_name
            )));
        }
        validate_mmod_file_name(&entry.file_name)?;
        return Ok((ModSourceKind::ServerDeclarativeMmod, true));
    }

    if has_suffix_ci(&entry.file_name, ".mmod") {
        validate_mmod_file_name(&entry.file_name)?;
        // Inert data + hash pin: any well-formed HTTPS origin is safe to
        // fetch after consent, so only URL *syntax* is enforced here.
        validate_url_syntax(&entry.download_url)?;
        return Ok((ModSourceKind::ServerDeclarativeMmod, true));
    }

    if has_suffix_ci(&entry.file_name, ".jar") {
        validate_jar_file_name(&entry.file_name)?;
        let host = validate_url_syntax(&entry.download_url)?;
        if host == "cdn.modrinth.com" {
            return Ok((ModSourceKind::ModrinthCdn, true));
        }
        if host == "github.com" {
            validate_github_release_url(&entry.download_url)?;
            return Ok((ModSourceKind::GitHubRelease, true));
        }
        if is_curseforge_host(&host) {
            return Ok((ModSourceKind::CurseForgeBrowserPickup, false));
        }
        return Ok((ModSourceKind::UnknownExternal, false));
    }

    Err(entry_err(format!(
        "unsupported sync file type '{}' — only .jar mods and .mmod declarative archives are plannable",
        entry.file_name
    )))
}

/// Whether `existing` already satisfies `wanted` byte-for-byte: same
/// file name, size, and SHA-256 digest. Mirrors the unchanged-check in
/// [`compute_manifest_diff`].
fn profile_entry_satisfies(existing: &ModSyncEntry, wanted: &ModSyncEntry) -> bool {
    existing.file_name == wanted.file_name
        && existing.size_bytes == wanted.size_bytes
        && parse_sha256_hex(&existing.sha256_hex) == parse_sha256_hex(&wanted.sha256_hex)
}

/// Resolve a personal client-mod descriptor to the identifiers used for
/// conflict matching. Accepts a bare mod id (`iris`, `sodium-fabric`)
/// or a file name/path (`sodium-fabric-0.6.13+mc1.21.1.jar`,
/// `client-personal/shaders/rubidium.jar`, `foo-dev.mmod`). Matching is
/// `-`/`_`/case-insensitive via [`normalized_id_key`], plus exact
/// case-insensitive file-name equality.
fn personal_mod_match_keys(raw: &str) -> (String, BTreeSet<String>) {
    let trimmed = raw.trim();
    let mut keys = BTreeSet::new();
    if !trimmed.is_empty() {
        keys.insert(normalized_id_key(trimmed));
    }
    let base = trimmed.rsplit('/').next().unwrap_or(trimmed);
    if let Some(id) = infer_candidate_mod_id(base) {
        keys.insert(normalized_id_key(&id));
    }
    for suffix in [".jar", ".mmod"] {
        if has_suffix_ci(base, suffix) {
            let stem = &base[..base.len() - suffix.len()];
            keys.insert(normalized_id_key(stem));
        }
    }
    // Display id: prefer the inferred mod id, else the file stem, else
    // the raw descriptor.
    let display = infer_candidate_mod_id(base)
        .or_else(|| {
            [".jar", ".mmod"]
                .iter()
                .find(|s| has_suffix_ci(base, s))
                .map(|s| base[..base.len() - s.len()].to_string())
        })
        .unwrap_or_else(|| trimmed.to_string());
    (display, keys)
}

/// Whether personal mod `raw` conflicts with any manifest entry — by
/// normalised mod id (advertised id or filename-inferred id) or by exact
/// case-insensitive file name.
fn personal_conflicts_with_manifest(raw: &str, manifest: &SyncManifest) -> Option<String> {
    let (_, keys) = personal_mod_match_keys(raw);
    let file_name = raw.rsplit('/').next().unwrap_or(raw).to_ascii_lowercase();
    for entry in &manifest.entries {
        if keys.contains(&normalized_id_key(&entry.mod_id)) {
            return Some(entry.mod_id.clone());
        }
        if let Some(id) = infer_candidate_mod_id(&entry.file_name) {
            if keys.contains(&normalized_id_key(&id)) {
                return Some(entry.mod_id.clone());
            }
        }
        if !file_name.is_empty() && file_name == entry.file_name.to_ascii_lowercase() {
            return Some(entry.mod_id.clone());
        }
    }
    None
}

/// Build the explicit [`ModSyncApprovalPlan`] for syncing `manifest`
/// into `server_id`'s sandboxed profile. Pure and deterministic — no
/// clock, filesystem, or network access.
///
/// - `server_id` names the sandbox; see [`server_profile_dir_name`].
/// - `manifest` is the server-advertised mod set (already wire-validated
///   upstream; every entry is re-checked here fail-closed).
/// - `existing_profile_mods` is the current content of THAT server's
///   profile — entries already byte-identical are not re-planned, so a
///   fully in-sync profile yields `requires_explicit_user_consent ==
///   false`.
/// - `personal_client_mods` lists the player's personal client-only mod
///   descriptors (ids or file names). Non-conflicting ones land in
///   `preserved_personal_mods`; conflicting ones land in
///   `temporarily_suspended_personal_mods` with a reason — suspended for
///   this session only, NEVER deleted.
pub fn build_sync_approval_plan(
    server_id: &str,
    manifest: &SyncManifest,
    existing_profile_mods: &[ModSyncEntry],
    personal_client_mods: &[String],
) -> Result<ModSyncApprovalPlan, ModSyncError> {
    if manifest.entries.len() > MAX_SYNC_MODS {
        return Err(err(
            ModSyncErrorKind::TooManyEntries,
            "manifest entry count exceeds cap",
        ));
    }
    let profile_dir_name = server_profile_dir_name(server_id)?;

    // Duplicate mod ids or file names would make the plan ambiguous —
    // reject the whole manifest rather than silently pick a winner.
    let mut seen_ids = BTreeSet::new();
    let mut seen_names = BTreeSet::new();
    for entry in &manifest.entries {
        if !seen_ids.insert(entry.mod_id.to_ascii_lowercase())
            || !seen_names.insert(entry.file_name.to_ascii_lowercase())
        {
            return Err(err(
                ModSyncErrorKind::InvalidEntry,
                format!(
                    "duplicate mod id or file name in manifest: '{}'",
                    entry.file_name
                ),
            ));
        }
    }

    let mut plan = ModSyncApprovalPlan {
        profile_dir_name,
        ..ModSyncApprovalPlan::default()
    };

    for entry in &manifest.entries {
        let (source, auto_fetch) = classify_plan_entry(entry)?;
        // Already byte-identical in this server's profile → nothing to do.
        if existing_profile_mods
            .iter()
            .any(|old| old.mod_id.eq_ignore_ascii_case(&entry.mod_id) && profile_entry_satisfies(old, entry))
        {
            continue;
        }
        let planned = SyncPlanEntry {
            mod_id: entry.mod_id.clone(),
            file_name: entry.file_name.clone(),
            download_url: entry.download_url.clone(),
            sha256_hex: entry.sha256_hex.clone(),
            size_bytes: entry.size_bytes,
            source,
        };
        if auto_fetch {
            plan.auto_fetch_after_consent.push(planned);
        } else {
            plan.manual_browser_pickup.push(planned);
        }
    }

    for raw in personal_client_mods {
        let (display, _) = personal_mod_match_keys(raw);
        match personal_conflicts_with_manifest(raw, manifest) {
            Some(conflicting_mod_id) => plan.temporarily_suspended_personal_mods.push((
                display,
                format!("conflicts with server-required mod '{conflicting_mod_id}' — suspended for this session only"),
            )),
            None => plan.preserved_personal_mods.push(display),
        }
    }

    plan.requires_explicit_user_consent = !plan.auto_fetch_after_consent.is_empty()
        || !plan.manual_browser_pickup.is_empty()
        || !plan.temporarily_suspended_personal_mods.is_empty();
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex_of(bytes: &[u8]) -> String {
        digest_hex(&sha256(bytes))
    }

    fn jar_entry(mod_id: &str, file_name: &str, url: &str) -> ModSyncEntry {
        ModSyncEntry {
            mod_id: mod_id.to_string(),
            file_name: file_name.to_string(),
            download_url: url.to_string(),
            sha256_hex: hex_of(b"jar-bytes"),
            size_bytes: 9,
        }
    }

    fn mmod_entry(mod_id: &str, file_name: &str, url: &str) -> ModSyncEntry {
        ModSyncEntry {
            mod_id: mod_id.to_string(),
            file_name: file_name.to_string(),
            download_url: url.to_string(),
            sha256_hex: hex_of(b"mmod-bytes"),
            size_bytes: 10,
        }
    }

    fn manifest(entries: Vec<ModSyncEntry>) -> SyncManifest {
        SyncManifest { entries }
    }

    #[test]
    fn distinct_servers_get_distinct_sandboxed_profiles() {
        let m = manifest(vec![jar_entry(
            "sodium",
            "sodium-fabric-0.6.13.jar",
            "https://cdn.modrinth.com/data/AAAA/versions/B/sodium.jar",
        )]);
        let a = build_sync_approval_plan("server-alpha.example", &m, &[], &[]).unwrap();
        let b = build_sync_approval_plan("server-beta.example", &m, &[], &[]).unwrap();
        assert_ne!(a.profile_dir_name, b.profile_dir_name);
        for plan in [&a, &b] {
            assert!(plan.profile_dir_name.starts_with("server-"));
            assert_eq!(plan.profile_dir_name.len(), "server-".len() + 16);
            assert!(plan
                .profile_dir_name
                .chars()
                .skip("server-".len())
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        }
        // Same server id → same profile (stable reuse).
        let a2 = build_sync_approval_plan("server-alpha.example", &m, &[], &[]).unwrap();
        assert_eq!(a.profile_dir_name, a2.profile_dir_name);
    }

    #[test]
    fn personal_mods_preserved_and_conflicts_suspended_never_deleted() {
        let m = manifest(vec![jar_entry(
            "sodium",
            "sodium-fabric-0.6.13.jar",
            "https://cdn.modrinth.com/data/AAAA/versions/B/sodium.jar",
        )]);
        let personal = vec![
            "iris".to_string(),
            "sodium-fabric-0.6.13+mc1.21.1.jar".to_string(),
        ];
        let plan = build_sync_approval_plan("srv", &m, &[], &personal).unwrap();
        assert_eq!(plan.preserved_personal_mods, vec!["iris".to_string()]);
        assert_eq!(plan.temporarily_suspended_personal_mods.len(), 1);
        let (mod_id, reason) = &plan.temporarily_suspended_personal_mods[0];
        assert_eq!(mod_id, "sodium");
        assert!(reason.contains("suspended for this session only"));
        assert!(plan.requires_explicit_user_consent);
    }

    #[test]
    fn four_sources_classify_into_auto_fetch_vs_manual_pickup() {
        let m = manifest(vec![
            jar_entry(
                "sodium",
                "sodium-fabric-0.6.13.jar",
                "https://cdn.modrinth.com/data/AAAA/versions/B/sodium.jar",
            ),
            jar_entry(
                "mymod",
                "mymod-1.0.jar",
                "https://github.com/acme/mymod/releases/download/v1.0.0/mymod-1.0.jar",
            ),
            jar_entry(
                "jei",
                "jei-1.21.jar",
                "https://www.curseforge.com/minecraft/mc-mods/jei",
            ),
            mmod_entry(
                "serverpack",
                "server-pack.mmod",
                "megu-server-push:session-1",
            ),
        ]);
        let plan = build_sync_approval_plan("srv", &m, &[], &[]).unwrap();
        assert_eq!(plan.auto_fetch_after_consent.len(), 3);
        assert_eq!(plan.manual_browser_pickup.len(), 1);

        let sources: Vec<ModSourceKind> = plan
            .auto_fetch_after_consent
            .iter()
            .map(|e| e.source)
            .collect();
        assert!(sources.contains(&ModSourceKind::ModrinthCdn));
        assert!(sources.contains(&ModSourceKind::GitHubRelease));
        assert!(sources.contains(&ModSourceKind::ServerDeclarativeMmod));
        assert_eq!(
            plan.manual_browser_pickup[0].source,
            ModSourceKind::CurseForgeBrowserPickup
        );
        // Every planned entry carries the exact hash pin and badge data.
        for e in plan
            .auto_fetch_after_consent
            .iter()
            .chain(plan.manual_browser_pickup.iter())
        {
            assert_eq!(e.sha256_hex.len(), 64);
            assert!(e.size_bytes > 0);
        }
    }

    #[test]
    fn unknown_https_origin_is_manual_pickup_never_auto_fetch() {
        let m = manifest(vec![jar_entry(
            "mymod",
            "mymod-1.0.jar",
            "https://mods.example.com/files/mymod-1.0.jar",
        )]);
        let plan = build_sync_approval_plan("srv", &m, &[], &[]).unwrap();
        assert!(plan.auto_fetch_after_consent.is_empty());
        assert_eq!(plan.manual_browser_pickup.len(), 1);
        assert_eq!(
            plan.manual_browser_pickup[0].source,
            ModSourceKind::UnknownExternal
        );
    }

    #[test]
    fn security_guards_reject_jar_push_and_bad_github_urls() {
        // Direct server push of a .jar — RCE/arbitrary-drop attempt.
        let jar_push = manifest(vec![jar_entry(
            "evil",
            "evil-1.0.jar",
            "megu-server-push:session-1",
        )]);
        assert!(build_sync_approval_plan("srv", &jar_push, &[], &[]).is_err());

        // .mmod push is accepted.
        let mmod_push = manifest(vec![mmod_entry(
            "pack",
            "pack.mmod",
            "megu-server-push:session-1",
        )]);
        let plan = build_sync_approval_plan("srv", &mmod_push, &[], &[]).unwrap();
        assert_eq!(plan.auto_fetch_after_consent.len(), 1);

        // GitHub release URL guards — anything github.com-hosted but
        // malformed is a hard error.
        for bad in [
            "http://github.com/acme/mymod/releases/download/v1/mymod.jar",
            "https://github.com/acme/mymod/releases/download/../v1/mymod.jar",
            "https://github.com/acme/mymod/releases/download/v1/mymod.jar?x=1",
            "https://user@github.com/acme/mymod/releases/download/v1/mymod.jar",
            "https://github.com/acme/mymod/archive/refs/heads/main.zip",
        ] {
            let m = manifest(vec![jar_entry("mymod", "mymod.jar", bad)]);
            assert!(
                build_sync_approval_plan("srv", &m, &[], &[]).is_err(),
                "expected rejection: {bad}"
            );
        }
        // A github-shaped path on an arbitrary host is NOT a
        // GitHubRelease — it degrades to manual pickup, never auto-fetch.
        let m = manifest(vec![jar_entry(
            "mymod",
            "mymod.jar",
            "https://evil.example.com/acme/mymod/releases/download/v1/mymod.jar",
        )]);
        let plan = build_sync_approval_plan("srv", &m, &[], &[]).unwrap();
        assert!(plan.auto_fetch_after_consent.is_empty());
        assert_eq!(
            plan.manual_browser_pickup[0].source,
            ModSourceKind::UnknownExternal
        );
        // Non-HTTPS anything is a hard error, not a manual pickup.
        let m = manifest(vec![jar_entry(
            "mymod",
            "mymod.jar",
            "http://cdn.modrinth.com/data/x/y.jar",
        )]);
        assert!(build_sync_approval_plan("srv", &m, &[], &[]).is_err());
    }

    #[test]
    fn consent_required_only_when_changes_needed() {
        // Empty manifest, no personal mods → already in sync.
        let plan =
            build_sync_approval_plan("srv", &manifest(vec![]), &[], &[]).unwrap();
        assert!(!plan.requires_explicit_user_consent);
        assert!(plan.auto_fetch_after_consent.is_empty());
        assert!(plan.manual_browser_pickup.is_empty());

        // Profile already byte-identical → no consent needed.
        let entry = jar_entry(
            "sodium",
            "sodium-fabric-0.6.13.jar",
            "https://cdn.modrinth.com/data/AAAA/versions/B/sodium.jar",
        );
        let m = manifest(vec![entry.clone()]);
        let plan = build_sync_approval_plan("srv", &m, &[entry], &[]).unwrap();
        assert!(!plan.requires_explicit_user_consent);

        // One fetch needed → consent required.
        let plan = build_sync_approval_plan("srv", &m, &[], &[]).unwrap();
        assert!(plan.requires_explicit_user_consent);

        // Suspension alone (impossible with empty manifest, so use a
        // manifest whose only entry is already satisfied) still forces
        // consent because the overlay changes.
        let plan = build_sync_approval_plan(
            "srv",
            &m,
            &[m.entries[0].clone()],
            &["sodium".to_string()],
        )
        .unwrap();
        assert!(plan.requires_explicit_user_consent);
        assert_eq!(plan.temporarily_suspended_personal_mods.len(), 1);
    }

    // -- License-clean distribution manifest (MMT1 policy mirror) ----------

    fn manifest_entry(source: ModDistributionSource) -> ModManifestEntry {
        ModManifestEntry {
            mod_id: "sodium".to_string(),
            version: "0.6.13".to_string(),
            sha256: sha256(b"exact-artifact-bytes"),
            required_on_client: true,
            source,
            license_spdx: "MIT".to_string(),
            vanilla_fallback_mode: ModVanillaFallbackMode::Disabled,
        }
    }

    #[test]
    fn mod_manifest_policy_allows_only_verified_resolution_paths() {
        let policy = SyncPolicy::canonical();
        let modrinth = manifest_entry(ModDistributionSource::Modrinth {
            project_id: "AANobbMI".to_string(),
            version_id: "HjCIGFHK".to_string(),
            file_url: "https://cdn.modrinth.com/data/AANobbMI/versions/HjCIGFHK/sodium.jar"
                .to_string(),
        });
        let plan = plan_mod_manifest_entry(&modrinth, &policy).unwrap();
        match plan {
            ModManifestPlan::VerifiedFetch {
                url,
                sha256_hex,
                sha1_hex,
                ..
            } => {
                assert_eq!(
                    url,
                    "https://cdn.modrinth.com/data/AANobbMI/versions/HjCIGFHK/sodium.jar"
                );
                assert_eq!(sha256_hex, modrinth.sha256_hex());
                assert_eq!(sha1_hex, None);
            }
            other => panic!("Modrinth entry must plan a verified fetch, got {other:?}"),
        }

        // Verified local cache path: no URL is involved at all.
        let local = manifest_entry(ModDistributionSource::LocalOnly);
        assert_eq!(
            plan_mod_manifest_entry(&local, &policy).unwrap(),
            ModManifestPlan::LocalOnly
        );

        // Self-authored resource pack on an operator-allowlisted HTTPS host.
        let mut sha1 = [0u8; 20];
        sha1[0] = 0xab;
        let pack = manifest_entry(ModDistributionSource::SelfAuthoredResourcePack {
            url: "https://cdn.modrinth.com/data/AAAA/versions/B/pack.zip".to_string(),
            sha1,
        });
        match plan_mod_manifest_entry(&pack, &policy).unwrap() {
            ModManifestPlan::VerifiedFetch { sha1_hex, .. } => {
                assert_eq!(
                    sha1_hex.as_deref(),
                    Some("ab00000000000000000000000000000000000000")
                );
            }
            other => panic!("resource pack must plan a verified fetch, got {other:?}"),
        }
    }

    #[test]
    fn mod_manifest_policy_fails_closed_on_unsafe_sources() {
        let policy = SyncPolicy::canonical();

        // Modrinth resolver pointing anywhere but cdn.modrinth.com is a hard
        // error — a server cannot smuggle an arbitrary third-party URL.
        let evil_modrinth = manifest_entry(ModDistributionSource::Modrinth {
            project_id: "AANobbMI".to_string(),
            version_id: "HjCIGFHK".to_string(),
            file_url: "https://evil.example.com/mod.jar".to_string(),
        });
        let err = validate_mod_manifest_entry(&evil_modrinth, &policy).unwrap_err();
        assert_eq!(err.kind(), ModSyncErrorKind::UnsafeUrl);

        // Non-HTTPS self-authored URL is rejected outright.
        let http_pack = manifest_entry(ModDistributionSource::SelfAuthoredResourcePack {
            url: "http://cdn.modrinth.com/data/x/y.zip".to_string(),
            sha1: [0u8; 20],
        });
        assert!(validate_mod_manifest_entry(&http_pack, &policy).is_err());

        // Untrusted HTTPS host outside the canonical CDN/operator mirrors is
        // rejected even for self-authored packs.
        let third_party = manifest_entry(ModDistributionSource::SelfAuthoredResourcePack {
            url: "https://downloads.example.net/pack.zip".to_string(),
            sha1: [0u8; 20],
        });
        let err = validate_mod_manifest_entry(&third_party, &policy).unwrap_err();
        assert_eq!(err.kind(), ModSyncErrorKind::UnsafeUrl);

        // Malformed fields fail closed before any resolution is planned.
        let mut bad = manifest_entry(ModDistributionSource::LocalOnly);
        bad.mod_id = "bad id/with space".to_string();
        assert_eq!(
            validate_mod_manifest_entry(&bad, &policy)
                .unwrap_err()
                .kind(),
            ModSyncErrorKind::InvalidEntry
        );

        // Duplicate mod ids across one manifest are rejected.
        let dup = ModManifest {
            entries: vec![
                manifest_entry(ModDistributionSource::LocalOnly),
                manifest_entry(ModDistributionSource::LocalOnly),
            ],
        };
        assert!(validate_mod_manifest(&dup, &policy).is_err());
    }

    #[test]
    fn mod_manifest_bytes_verify_exact_sha256() {
        let entry = manifest_entry(ModDistributionSource::LocalOnly);
        let good = b"exact-artifact-bytes";
        verify_mod_manifest_bytes(&entry, good).unwrap();

        // Mismatched SHA-256 fails closed — nothing may be installed.
        let err = verify_mod_manifest_bytes(&entry, b"tampered-bytes").unwrap_err();
        assert_eq!(err.kind(), ModSyncErrorKind::DigestMismatch);

        // Empty artifacts are rejected before hashing matters. (The
        // MAX_MOD_JAR_BYTES ceiling is enforced by the same size check;
        // allocating 256 MiB+1 in a unit test is not worth the coverage.)
        assert_eq!(
            verify_mod_manifest_bytes(&entry, b"").unwrap_err().kind(),
            ModSyncErrorKind::SizeMismatch
        );
    }
}
