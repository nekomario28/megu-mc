// SPDX-License-Identifier: LGPL-3.0-or-later

//! Tier-2 mod-runtime fast path: a GC-free per-hook bump arena, a
//! content-addressed `.wasm` AOT cache, and a declarative NeoForge
//! `IEventBus` static-subscription extractor.
//!
//! Each block replaces a concrete *owner* of boot/steady-state cost with a
//! bounded runtime structure or an authoritative data extraction — never a
//! downstream cosmetic fix (see `AGENTS.md`, "Structural vanilla parity"):
//!
//! | cost owner (JVM / loader) | Megu owner (this module) |
//! | --- | --- |
//! | `javac`-emitted `new BlockPos`/`new Vec3`/`new ItemStack`/`new ResourceLocation`/`new Component`/`StringBuilder`/small-array allocation sites running once per Tier-2 hook invocation | [`HookValueArena`] |
//! | the `.class` → `.wasm` re-lift performed on every launch | [`WasmAotCache`] |
//! | the `@Mod`-constructor `IEventBus.register(this)` boilerplate that forces a JVM for an otherwise Tier-2 mod | [`extract_static_bus_subscriptions`] |
//!
//! Design invariants:
//!
//! - **Zero GC, zero cross-tick leak.** [`HookValueArena`] is a bump arena for
//!   the ephemeral value objects of exactly one hook invocation. Handles are
//!   generation-tagged, so a handle surviving into the next invocation fails
//!   closed with [`ArenaError::StaleHandle`] instead of reading recycled
//!   memory. [`HookValueArena::reset`] drops the live prefix, zeroes the byte
//!   counter and bumps the generation, keeping the backing `Vec` capacity
//!   warm — the next invocation allocates nothing.
//! - **One FIPS 180-4 owner.** SHA-256 is not re-implemented here; the
//!   canonical zero-dependency [`megu_core::crypto::Sha256`] is re-exported as
//!   [`sha256`] so the AOT cache and every other Megu cache share one digest
//!   implementation (NIST vectors are pinned in the tests below).
//! - **Bounded, deterministic AOT entries.** `MWC1` entries are
//!   byte-deterministic, content-addressed by `(jar_sha256, class, method,
//!   desc, abi_rev)`, hash-validated on read, written through a unique
//!   sibling temp file and atomically renamed, and evicted oldest-first under
//!   a hard disk budget. A corrupt entry is *observable*
//!   ([`CacheError::CorruptEntry`]) and never surfaces as `.wasm` bytes.
//! - **Fail-closed class scanning.** [`extract_static_bus_subscriptions`] is a
//!   self-contained JVMS §4 `.class` scanner (zero JVM). A constructor is only
//!   [`StaticSubscriptionReport::constructor_only_registers_bus`] when its
//!   *entire* body is super-call + bus lookup + `register`/`addListener`;
//!   anything else (arbitrary `new`, reflection, `Runtime`, control flow,
//!   chained `this(...)`) is recorded verbatim in
//!   [`StaticSubscriptionReport::non_trivial_constructor_reasons`].
//!
//! The JVM bytecode walker in [`crate::class_mixin_scanner`] is owned by the
//! Mixin lane, so this module deliberately carries its own minimal reader: the
//! Tier-2 AOT path must not be coupled to a lane-owned parser.

use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Canonical FIPS 180-4 SHA-256 (one implementation for the whole workspace).
pub use megu_core::crypto::{sha256, sha256_hex};

// ---------------------------------------------------------------------------
// Bounded byte reader (shared by the `MWC1` decoder and the `.class` scanner)
// ---------------------------------------------------------------------------

/// Big-endian, bounds-checked cursor. Every accessor is total: `None` means
/// the input ended early, which the caller maps onto its own fail-closed error.
struct ByteReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn position(&self) -> usize {
        self.pos
    }

    fn is_done(&self) -> bool {
        self.pos == self.data.len()
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n)?;
        let slice = self.data.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }

    fn skip(&mut self, n: usize) -> Option<()> {
        self.take(n).map(|_| ())
    }

    fn u1(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn u2(&mut self) -> Option<u16> {
        let b = self.take(2)?;
        Some(u16::from_be_bytes([b[0], b[1]]))
    }

    fn u4(&mut self) -> Option<u32> {
        let b = self.take(4)?;
        Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
}

// ===========================================================================
// 1. GC-free per-hook bump arena
// ===========================================================================

/// Hard ceiling on live objects per hook invocation.
pub const MAX_ARENA_OBJECTS: usize = 256;
/// Hard ceiling on arena-owned payload bytes per hook invocation (64 KiB).
pub const MAX_ARENA_BYTES: usize = 64 * 1024;
/// Hard ceiling on one [`ArenaValue::SmallArray`] length.
pub const MAX_ARRAY_LEN: usize = 256;
/// Hard ceiling on one arena string payload, in bytes.
pub const MAX_STRING_LEN: usize = 4096;

/// Per-object bookkeeping charge: the slot word plus the enum discriminant.
/// Charged for every value so a hook cannot create 256 empty objects for free.
const ARENA_OBJECT_OVERHEAD: usize = 16;
/// Charge per [`ArenaValue::SmallArray`] element (`i64`).
const ARENA_ELEMENT_BYTES: usize = 8;

/// Bits reserved for the generation tag of a WASM `i32` handle.
const HANDLE_GENERATION_BITS: u32 = 8;
/// Mask of the generation tag.
const HANDLE_GENERATION_MASK: u32 = (1u32 << HANDLE_GENERATION_BITS) - 1;
/// Bits available for the slot in a WASM `i32` handle.
const HANDLE_SLOT_BITS: u32 = 8;
/// The WASM handle layout must be able to name every slot.
const _: () = assert!(MAX_ARENA_OBJECTS <= (1usize << HANDLE_SLOT_BITS));

/// A generation-tagged arena handle.
///
/// The generation is a per-invocation tag: [`HookValueArena::reset`] bumps it,
/// so every handle minted during the previous invocation is
/// [`ArenaError::StaleHandle`] on the next one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ArenaHandle {
    /// Slot index inside the arena, `< MAX_ARENA_OBJECTS`.
    pub slot: u16,
    /// Generation that minted the handle.
    pub generation: u32,
}

impl ArenaHandle {
    /// Lossless `u64` packing: generation in the high word, slot in the low.
    pub fn to_u64(self) -> u64 {
        (u64::from(self.generation) << 32) | u64::from(self.slot)
    }

    /// Inverse of [`ArenaHandle::to_u64`].
    pub fn from_u64(packed: u64) -> Self {
        Self {
            slot: packed as u16,
            generation: (packed >> 32) as u32,
        }
    }

    /// `i64` view of the same packing (wire/telemetry form).
    pub fn to_i64(self) -> i64 {
        self.to_u64() as i64
    }

    /// Inverse of [`ArenaHandle::to_i64`].
    pub fn from_i64(packed: i64) -> Self {
        Self::from_u64(packed as u64)
    }

    /// Pack into the `i32` handle a WASM guest can hold across a host call:
    /// low [`HANDLE_GENERATION_BITS`] bits are the generation tag, the rest is
    /// the slot. A stale tag is rejected by [`HookValueArena::get`] and
    /// friends, so a guest can never reach recycled memory.
    pub fn to_wasm_i32(self) -> i32 {
        ((u32::from(self.slot) << HANDLE_GENERATION_BITS)
            | (self.generation & HANDLE_GENERATION_MASK)) as i32
    }

    /// Decode an `i32` handle from a WASM guest.
    ///
    /// Fails closed: a negative value or an out-of-range slot becomes
    /// [`ArenaError::InvalidHandle`]; a well-formed handle from an earlier
    /// invocation still decodes and is then rejected as
    /// [`ArenaError::StaleHandle`] on use.
    pub fn from_wasm_i32(packed: i32) -> Result<Self, ArenaError> {
        if packed < 0 {
            return Err(ArenaError::InvalidHandle);
        }
        let bits = packed as u32;
        let slot = bits >> HANDLE_GENERATION_BITS;
        if slot as usize >= MAX_ARENA_OBJECTS {
            return Err(ArenaError::InvalidHandle);
        }
        Ok(Self {
            slot: slot as u16,
            generation: bits & HANDLE_GENERATION_MASK,
        })
    }
}

/// One ephemeral value object created during a single hook invocation.
///
/// These mirror the Java value objects simple mod methods allocate; none of
/// them needs a GC.
#[derive(Clone, Debug, PartialEq)]
pub enum ArenaValue {
    /// `new BlockPos(x, y, z)`.
    BlockPos { x: i32, y: i32, z: i32 },
    /// `new Vec3(x, y, z)`.
    Vec3 { x: f64, y: f64, z: f64 },
    /// `new ItemStack(item, count, damage)`.
    ItemStack {
        item_id: String,
        count: i32,
        damage: i32,
    },
    /// `new ResourceLocation(namespace, path)`.
    ResourceLocation { namespace: String, path: String },
    /// `Component.literal(text)`.
    Component { text: String },
    /// A `StringBuilder` body (grown with [`HookValueArena::string_buf_append`]).
    StringBuf(String),
    /// A small `long[]` / `int[]`-like scratch array of at most
    /// [`MAX_ARRAY_LEN`] elements.
    SmallArray(Vec<i64>),
}

impl ArenaValue {
    /// Bytes charged against the arena budget when this value is live.
    fn byte_cost(&self) -> usize {
        ARENA_OBJECT_OVERHEAD
            + match self {
                Self::BlockPos { .. } | Self::Vec3 { .. } => 0,
                Self::ItemStack { item_id, .. } => item_id.len(),
                Self::ResourceLocation { namespace, path } => namespace.len() + path.len(),
                Self::Component { text } => text.len(),
                Self::StringBuf(buf) => buf.len(),
                Self::SmallArray(items) => items.len() * ARENA_ELEMENT_BYTES,
            }
    }

    /// Human-readable kind, used in error messages only.
    fn kind(&self) -> &'static str {
        match self {
            Self::BlockPos { .. } => "BlockPos",
            Self::Vec3 { .. } => "Vec3",
            Self::ItemStack { .. } => "ItemStack",
            Self::ResourceLocation { .. } => "ResourceLocation",
            Self::Component { .. } => "Component",
            Self::StringBuf(_) => "StringBuf",
            Self::SmallArray(_) => "SmallArray",
        }
    }
}

/// Per-arena limits. [`ArenaBudget::clamped`] caps every field at the hard
/// ceiling; there is no way to configure an arena above
/// [`MAX_ARENA_OBJECTS`]/[`MAX_ARENA_BYTES`]/[`MAX_ARRAY_LEN`]/[`MAX_STRING_LEN`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArenaBudget {
    /// Maximum live objects.
    pub max_objects: usize,
    /// Maximum live payload bytes (see the per-value byte accounting).
    pub max_bytes: usize,
    /// Maximum length of one [`ArenaValue::SmallArray`].
    pub max_array_len: usize,
    /// Maximum length of one string payload, in bytes.
    pub max_string_len: usize,
}

impl ArenaBudget {
    /// The hard ceiling: `256` objects, `64 KiB`, `256` array elements,
    /// `4096`-byte strings.
    pub const HARD: Self = Self {
        max_objects: MAX_ARENA_OBJECTS,
        max_bytes: MAX_ARENA_BYTES,
        max_array_len: MAX_ARRAY_LEN,
        max_string_len: MAX_STRING_LEN,
    };

    /// A budget capped field-by-field at [`ArenaBudget::HARD`].
    pub const fn new(
        max_objects: usize,
        max_bytes: usize,
        max_array_len: usize,
        max_string_len: usize,
    ) -> Self {
        Self {
            max_objects: cap(max_objects, MAX_ARENA_OBJECTS),
            max_bytes: cap(max_bytes, MAX_ARENA_BYTES),
            max_array_len: cap(max_array_len, MAX_ARRAY_LEN),
            max_string_len: cap(max_string_len, MAX_STRING_LEN),
        }
    }

    /// This budget with every field capped at the hard ceiling.
    pub const fn clamped(self) -> Self {
        Self::new(
            self.max_objects,
            self.max_bytes,
            self.max_array_len,
            self.max_string_len,
        )
    }
}

impl Default for ArenaBudget {
    fn default() -> Self {
        Self::HARD
    }
}

/// Const `min` (the inherent `usize::min` is not usable in a `const fn` on
/// every supported compiler).
const fn cap(value: usize, ceiling: usize) -> usize {
    if value < ceiling {
        value
    } else {
        ceiling
    }
}

/// Fail-closed arena error. No variant carries a fallback value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArenaError {
    /// The handle was minted by an earlier invocation (generation mismatch).
    StaleHandle,
    /// The handle names a slot that was never allocated in this generation.
    InvalidHandle,
    /// The object budget ([`ArenaBudget::max_objects`]) is exhausted.
    ObjectLimitExceeded,
    /// The byte budget ([`ArenaBudget::max_bytes`]) is exhausted.
    ByteLimitExceeded,
    /// An array would exceed [`ArenaBudget::max_array_len`].
    ArrayTooLarge,
    /// A string would exceed [`ArenaBudget::max_string_len`].
    StringTooLong,
    /// An array index is outside the live array.
    IndexOutOfBounds,
    /// The helper was applied to a different [`ArenaValue`] kind.
    TypeMismatch,
}

impl fmt::Display for ArenaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StaleHandle => f.write_str("arena handle belongs to an earlier hook invocation"),
            Self::InvalidHandle => f.write_str("arena handle names an unallocated slot"),
            Self::ObjectLimitExceeded => f.write_str("arena object limit exceeded"),
            Self::ByteLimitExceeded => f.write_str("arena byte budget exceeded"),
            Self::ArrayTooLarge => f.write_str("arena array length limit exceeded"),
            Self::StringTooLong => f.write_str("arena string length limit exceeded"),
            Self::IndexOutOfBounds => f.write_str("arena array index out of bounds"),
            Self::TypeMismatch => f.write_str("arena value has a different type"),
        }
    }
}

impl std::error::Error for ArenaError {}

/// GC-free bump arena for the ephemeral values of one Tier-2 hook invocation.
///
/// Invariant: slots `0..objects` are occupied and nothing else is, so
/// [`HookValueArena::reset`] only has to drop a live prefix bounded by
/// [`MAX_ARENA_OBJECTS`] — a compile-time constant, independent of history or
/// input size — and keeps the backing allocation for the next invocation.
#[derive(Debug)]
pub struct HookValueArena {
    slots: Vec<Option<ArenaValue>>,
    objects: usize,
    generation: u32,
    bytes_used: usize,
    budget: ArenaBudget,
}

impl HookValueArena {
    /// An arena at the hard ceiling ([`ArenaBudget::HARD`]).
    pub fn new() -> Self {
        Self::with_budget(ArenaBudget::HARD)
    }

    /// An arena with a caller-chosen budget, capped at the hard ceiling.
    pub fn with_budget(budget: ArenaBudget) -> Self {
        let budget = budget.clamped();
        Self {
            slots: Vec::new(),
            objects: 0,
            generation: 0,
            bytes_used: 0,
            budget,
        }
    }

    /// The effective (already capped) budget.
    pub fn budget(&self) -> ArenaBudget {
        self.budget
    }

    /// Number of live objects.
    pub fn object_count(&self) -> usize {
        self.objects
    }

    /// Bytes currently charged against the budget.
    pub fn bytes_used(&self) -> usize {
        self.bytes_used
    }

    /// Current generation tag.
    pub fn generation(&self) -> u32 {
        self.generation
    }

    /// Slots the backing allocation can hold without reallocating.
    pub fn slot_capacity(&self) -> usize {
        self.slots.capacity()
    }

    /// Allocate `value` for the current invocation.
    pub fn alloc(&mut self, value: ArenaValue) -> Result<ArenaHandle, ArenaError> {
        self.check_value(&value)?;
        if self.objects >= self.budget.max_objects {
            return Err(ArenaError::ObjectLimitExceeded);
        }
        let cost = value.byte_cost();
        let new_total = self
            .bytes_used
            .checked_add(cost)
            .ok_or(ArenaError::ByteLimitExceeded)?;
        if new_total > self.budget.max_bytes {
            return Err(ArenaError::ByteLimitExceeded);
        }
        let slot = self.objects;
        if slot >= self.slots.len() {
            self.slots.push(None);
        }
        self.slots[slot] = Some(value);
        self.objects += 1;
        self.bytes_used = new_total;
        Ok(ArenaHandle {
            slot: slot as u16,
            generation: self.generation,
        })
    }

    /// Resolve a handle to a live slot index, failing closed on staleness.
    fn resolve(&self, handle: ArenaHandle) -> Result<usize, ArenaError> {
        if handle.generation != self.generation {
            return Err(ArenaError::StaleHandle);
        }
        let slot = usize::from(handle.slot);
        if slot >= self.objects {
            return Err(ArenaError::InvalidHandle);
        }
        Ok(slot)
    }

    /// Borrow the value behind a handle.
    pub fn get(&self, handle: ArenaHandle) -> Result<&ArenaValue, ArenaError> {
        let slot = self.resolve(handle)?;
        self.slots[slot].as_ref().ok_or(ArenaError::InvalidHandle)
    }

    /// Mutably borrow the value behind a handle.
    ///
    /// Scalar fields (`BlockPos`/`Vec3`/`ItemStack` counters) may be written
    /// here. String and array payloads must grow through
    /// [`HookValueArena::string_buf_append`] / [`HookValueArena::array_push`]
    /// / [`HookValueArena::array_set`] so the byte budget stays exact.
    pub fn get_mut(&mut self, handle: ArenaHandle) -> Result<&mut ArenaValue, ArenaError> {
        let slot = self.resolve(handle)?;
        self.slots[slot].as_mut().ok_or(ArenaError::InvalidHandle)
    }

    /// Append `s` to a [`ArenaValue::StringBuf`], enforcing the string-length
    /// and byte budgets before mutating anything.
    pub fn string_buf_append(&mut self, handle: ArenaHandle, s: &str) -> Result<(), ArenaError> {
        let slot = self.resolve(handle)?;
        let max_string_len = self.budget.max_string_len;
        let max_bytes = self.budget.max_bytes;
        let bytes_used = self.bytes_used;
        let value = self.slots[slot].as_mut().ok_or(ArenaError::InvalidHandle)?;
        let ArenaValue::StringBuf(buf) = value else {
            return Err(ArenaError::TypeMismatch);
        };
        let new_len = buf
            .len()
            .checked_add(s.len())
            .ok_or(ArenaError::StringTooLong)?;
        if new_len > max_string_len {
            return Err(ArenaError::StringTooLong);
        }
        let new_total = bytes_used
            .checked_add(s.len())
            .ok_or(ArenaError::ByteLimitExceeded)?;
        if new_total > max_bytes {
            return Err(ArenaError::ByteLimitExceeded);
        }
        buf.push_str(s);
        self.bytes_used = new_total;
        Ok(())
    }

    /// Read one element of an [`ArenaValue::SmallArray`].
    pub fn array_get(&self, handle: ArenaHandle, index: usize) -> Result<i64, ArenaError> {
        let slot = self.resolve(handle)?;
        match self.slots[slot].as_ref().ok_or(ArenaError::InvalidHandle)? {
            ArenaValue::SmallArray(items) => items
                .get(index)
                .copied()
                .ok_or(ArenaError::IndexOutOfBounds),
            _ => Err(ArenaError::TypeMismatch),
        }
    }

    /// Write one element of an [`ArenaValue::SmallArray`].
    pub fn array_set(
        &mut self,
        handle: ArenaHandle,
        index: usize,
        value: i64,
    ) -> Result<(), ArenaError> {
        let slot = self.resolve(handle)?;
        match self.slots[slot].as_mut().ok_or(ArenaError::InvalidHandle)? {
            ArenaValue::SmallArray(items) => {
                *items.get_mut(index).ok_or(ArenaError::IndexOutOfBounds)? = value;
                Ok(())
            }
            _ => Err(ArenaError::TypeMismatch),
        }
    }

    /// Append one element to an [`ArenaValue::SmallArray`], enforcing the
    /// array-length and byte budgets before mutating anything.
    pub fn array_push(&mut self, handle: ArenaHandle, value: i64) -> Result<(), ArenaError> {
        let slot = self.resolve(handle)?;
        let max_array_len = self.budget.max_array_len;
        let max_bytes = self.budget.max_bytes;
        let bytes_used = self.bytes_used;
        let target = self.slots[slot].as_mut().ok_or(ArenaError::InvalidHandle)?;
        let ArenaValue::SmallArray(items) = target else {
            return Err(ArenaError::TypeMismatch);
        };
        if items.len() >= max_array_len {
            return Err(ArenaError::ArrayTooLarge);
        }
        let new_total = bytes_used
            .checked_add(ARENA_ELEMENT_BYTES)
            .ok_or(ArenaError::ByteLimitExceeded)?;
        if new_total > max_bytes {
            return Err(ArenaError::ByteLimitExceeded);
        }
        items.push(value);
        self.bytes_used = new_total;
        Ok(())
    }

    /// Length of an [`ArenaValue::SmallArray`].
    pub fn array_len(&self, handle: ArenaHandle) -> Result<usize, ArenaError> {
        let slot = self.resolve(handle)?;
        match self.slots[slot].as_ref().ok_or(ArenaError::InvalidHandle)? {
            ArenaValue::SmallArray(items) => Ok(items.len()),
            _ => Err(ArenaError::TypeMismatch),
        }
    }

    /// End the hook invocation: drop the live prefix, zero the byte counter and
    /// invalidate every existing handle, keeping the backing allocation warm.
    pub fn reset(&mut self) {
        for slot in self.slots.iter_mut().take(self.objects) {
            *slot = None;
        }
        self.objects = 0;
        self.bytes_used = 0;
        self.generation = (self.generation + 1) & HANDLE_GENERATION_MASK;
    }

    /// Validate the per-value structural caps that do not depend on the budget.
    fn check_value(&self, value: &ArenaValue) -> Result<(), ArenaError> {
        let max_string_len = self.budget.max_string_len;
        let max_array_len = self.budget.max_array_len;
        let check_string = |s: &str| {
            if s.len() > max_string_len {
                Err(ArenaError::StringTooLong)
            } else {
                Ok(())
            }
        };
        match value {
            ArenaValue::BlockPos { .. } | ArenaValue::Vec3 { .. } => Ok(()),
            ArenaValue::ItemStack { item_id, .. } => check_string(item_id),
            ArenaValue::ResourceLocation { namespace, path } => {
                check_string(namespace)?;
                check_string(path)
            }
            ArenaValue::Component { text } => check_string(text),
            ArenaValue::StringBuf(buf) => check_string(buf),
            ArenaValue::SmallArray(items) => {
                if items.len() > max_array_len {
                    Err(ArenaError::ArrayTooLarge)
                } else {
                    Ok(())
                }
            }
        }
    }

    /// The declared kind behind a handle, for diagnostics.
    pub fn kind(&self, handle: ArenaHandle) -> Result<&'static str, ArenaError> {
        Ok(self.get(handle)?.kind())
    }
}

impl Default for HookValueArena {
    fn default() -> Self {
        Self::new()
    }
}

// ===========================================================================
// 2. Content-addressed `.wasm` AOT cache
// ===========================================================================

/// `MWC1` entry magic.
pub const MWC1_MAGIC: [u8; 4] = *b"MWC1";
/// `MWC1` format version written and accepted by this module.
pub const MWC1_VERSION: u16 = 1;
/// The WebAssembly 1.0 module header (magic + version) every stored payload
/// must start with.
pub const WASM_MAGIC: [u8; 8] = [0x00, b'a', b's', b'm', 0x01, 0x00, 0x00, 0x00];
/// Largest `.wasm` payload the cache accepts (4 MiB).
pub const MAX_WASM_BYTES: usize = 4 * 1024 * 1024;
/// Largest number of recorded required imports per entry.
pub const MAX_REQUIRED_IMPORTS: usize = 256;
/// Largest length of one recorded import name, in bytes.
pub const MAX_IMPORT_NAME_LEN: usize = 512;
/// Cache file extension (`<key_hash>.mwc1`).
pub const MWC1_EXTENSION: &str = "mwc1";

/// Bytes of the fixed `MWC1` header:
/// magic(4) + version(2) + abi_rev(4) + jar(32) + key(32) + payload(32)
/// + imports_count(2).
const MWC1_HEADER_LEN: usize = 4 + 2 + 4 + 32 + 32 + 32 + 2;

/// Fail-closed cache error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CacheError {
    /// The entry is malformed, truncated, mis-hashed, or not an `MWC1` file.
    /// Never accompanied by `.wasm` bytes.
    CorruptEntry,
    /// The payload is not a WebAssembly 1.0 module.
    InvalidWasm,
    /// The payload exceeds [`MAX_WASM_BYTES`].
    WasmTooLarge,
    /// More than [`MAX_REQUIRED_IMPORTS`] imports were supplied.
    TooManyImports,
    /// An import name is empty or longer than [`MAX_IMPORT_NAME_LEN`].
    InvalidImportName,
    /// The entry cannot fit inside the cache's total disk budget.
    BudgetExceeded,
    /// The cache path is a symlink or a directory: reading or writing through
    /// it could plant or leak bytes outside the cache directory.
    UnsafePath,
    /// File-system failure; the string names the operation.
    Io(String),
}

impl fmt::Display for CacheError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CorruptEntry => f.write_str("corrupt or truncated MWC1 cache entry"),
            Self::InvalidWasm => f.write_str("payload is not a WebAssembly 1.0 module"),
            Self::WasmTooLarge => f.write_str("payload exceeds the AOT cache WASM size limit"),
            Self::TooManyImports => f.write_str("too many required imports for one AOT entry"),
            Self::InvalidImportName => f.write_str("invalid required-import name"),
            Self::BudgetExceeded => f.write_str("AOT entry does not fit the cache disk budget"),
            Self::UnsafePath => f.write_str("AOT cache path is a symlink or directory"),
            Self::Io(message) => write!(f, "AOT cache I/O failure: {message}"),
        }
    }
}

impl std::error::Error for CacheError {}

fn io_err(context: &str, error: std::io::Error) -> CacheError {
    CacheError::Io(format!("{context}: {error}"))
}

/// Cache identity of one lifted method.
///
/// The file name is derived from [`WasmAotCacheKey::key_sha256`], which covers
/// `jar_sha256`, `class_name`, `method_name`, `method_desc` **and** `abi_rev`,
/// so an ABI bump lands on a fresh file instead of re-using an incompatible
/// module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WasmAotCacheKey {
    /// SHA-256 of the source JAR (or of the whole mod artifact).
    pub jar_sha256: [u8; 32],
    /// Binary class name, dot-separated (`net.example.mod.Entry`).
    pub class_name: String,
    /// Java method name (`<init>`, `onTrample`, ...).
    pub method_name: String,
    /// JVMS method descriptor (`(Lnet/example/Event;)V`).
    pub method_desc: String,
    /// ABI revision the emitted `.wasm` was produced against.
    pub abi_rev: u32,
}

impl WasmAotCacheKey {
    /// Deterministic identity encoding hashed into
    /// [`WasmAotCacheKey::key_sha256`].
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(
            32 + 4 + 12 + self.class_name.len() + self.method_name.len() + self.method_desc.len(),
        );
        out.extend_from_slice(&self.jar_sha256);
        out.extend_from_slice(&self.abi_rev.to_le_bytes());
        for part in [&self.class_name, &self.method_name, &self.method_desc] {
            out.extend_from_slice(&(part.len() as u32).to_le_bytes());
            out.extend_from_slice(part.as_bytes());
        }
        out
    }

    /// SHA-256 of [`WasmAotCacheKey::canonical_bytes`].
    pub fn key_sha256(&self) -> [u8; 32] {
        sha256(&self.canonical_bytes())
    }

    /// Deterministic cache file name: lowercase hex key hash + `.mwc1`.
    pub fn file_name(&self) -> String {
        let mut name = sha256_hex(&self.canonical_bytes());
        name.push('.');
        name.push_str(MWC1_EXTENSION);
        name
    }
}

/// A validated `MWC1` entry as read back from disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedWasmModule {
    /// ABI revision the payload was lifted against.
    pub abi_rev: u32,
    /// JAR digest the entry was keyed by.
    pub jar_sha256: [u8; 32],
    /// Identity hash (`WasmAotCacheKey::key_sha256`) the entry was written for.
    pub key_sha256: [u8; 32],
    /// SHA-256 of [`CachedWasmModule::wasm`], re-verified on read.
    pub payload_sha256: [u8; 32],
    /// Host imports the module requires, in the order recorded at `put` time.
    pub imports: Vec<String>,
    /// The validated `.wasm` module bytes.
    pub wasm: Vec<u8>,
}

/// One decoded `MWC1` entry (validated; never handed out on error).
struct DecodedEntry {
    abi_rev: u32,
    jar_sha256: [u8; 32],
    key_sha256: [u8; 32],
    payload_sha256: [u8; 32],
    imports: Vec<String>,
    wasm: Vec<u8>,
}

fn read_digest(reader: &mut ByteReader<'_>) -> Result<[u8; 32], CacheError> {
    let raw = reader.take(32).ok_or(CacheError::CorruptEntry)?;
    let mut digest = [0u8; 32];
    digest.copy_from_slice(raw);
    Ok(digest)
}

/// Encode one `MWC1` entry deterministically:
///
/// ```text
/// magic[4]="MWC1" | version u16 | abi_rev u32 | jar_sha256[32]
/// | key_sha256[32] | payload_sha256[32] | imports_count u16
/// | imports_count * (len u16 | utf8{len}) | wasm_len u32 | wasm{wasm_len}
/// ```
///
/// All integers are little-endian.
fn encode_entry(key: &WasmAotCacheKey, wasm: &[u8], imports: &[String]) -> Vec<u8> {
    let body: usize = imports.iter().map(|name| 2 + name.len()).sum();
    let mut out = Vec::with_capacity(MWC1_HEADER_LEN + body + 4 + wasm.len());
    out.extend_from_slice(&MWC1_MAGIC);
    out.extend_from_slice(&MWC1_VERSION.to_le_bytes());
    out.extend_from_slice(&key.abi_rev.to_le_bytes());
    out.extend_from_slice(&key.jar_sha256);
    out.extend_from_slice(&key.key_sha256());
    out.extend_from_slice(&sha256(wasm));
    out.extend_from_slice(&(imports.len() as u16).to_le_bytes());
    for name in imports {
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(name.as_bytes());
    }
    out.extend_from_slice(&(wasm.len() as u32).to_le_bytes());
    out.extend_from_slice(wasm);
    out
}

/// Decode and fully validate an `MWC1` entry.
///
/// Any structural, magic, version, or payload-hash mismatch is
/// [`CacheError::CorruptEntry`]: the caller never sees partially trusted bytes.
fn decode_entry(bytes: &[u8]) -> Result<DecodedEntry, CacheError> {
    if bytes.len() < MWC1_HEADER_LEN {
        return Err(CacheError::CorruptEntry);
    }
    let mut reader = ByteReader::new(bytes);
    if reader.take(4) != Some(&MWC1_MAGIC[..]) {
        return Err(CacheError::CorruptEntry);
    }
    let read_u16_le = |r: &mut ByteReader<'_>| -> Result<u16, CacheError> {
        let b = r.take(2).ok_or(CacheError::CorruptEntry)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    };
    let read_u32_le = |r: &mut ByteReader<'_>| -> Result<u32, CacheError> {
        let b = r.take(4).ok_or(CacheError::CorruptEntry)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    if read_u16_le(&mut reader)? != MWC1_VERSION {
        return Err(CacheError::CorruptEntry);
    }
    let abi_rev = read_u32_le(&mut reader)?;
    let jar_sha256 = read_digest(&mut reader)?;
    let key_sha256 = read_digest(&mut reader)?;
    let payload_sha256 = read_digest(&mut reader)?;
    let imports_count = usize::from(read_u16_le(&mut reader)?);
    if imports_count > MAX_REQUIRED_IMPORTS {
        return Err(CacheError::CorruptEntry);
    }
    let mut imports = Vec::with_capacity(imports_count);
    for _ in 0..imports_count {
        let len = usize::from(read_u16_le(&mut reader)?);
        if len == 0 || len > MAX_IMPORT_NAME_LEN {
            return Err(CacheError::CorruptEntry);
        }
        let raw = reader.take(len).ok_or(CacheError::CorruptEntry)?;
        let name = std::str::from_utf8(raw).map_err(|_| CacheError::CorruptEntry)?;
        imports.push(name.to_string());
    }
    let wasm_len = read_u32_le(&mut reader)? as usize;
    if wasm_len > MAX_WASM_BYTES {
        return Err(CacheError::CorruptEntry);
    }
    let wasm = reader.take(wasm_len).ok_or(CacheError::CorruptEntry)?;
    if !reader.is_done() {
        return Err(CacheError::CorruptEntry);
    }
    if wasm.len() < WASM_MAGIC.len() || !wasm.starts_with(&WASM_MAGIC) {
        return Err(CacheError::CorruptEntry);
    }
    if sha256(wasm) != payload_sha256 {
        return Err(CacheError::CorruptEntry);
    }
    Ok(DecodedEntry {
        abi_rev,
        jar_sha256,
        key_sha256,
        payload_sha256,
        imports,
        wasm: wasm.to_vec(),
    })
}

/// Monotonic disambiguator for staging files.
static STAGE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Content-addressed `.wasm` AOT cache under one directory with a hard total
/// disk budget.
#[derive(Debug)]
pub struct WasmAotCache {
    dir: PathBuf,
    max_total_bytes: u64,
}

impl WasmAotCache {
    /// Open (creating if needed) a cache rooted at `dir`, bounded to
    /// `max_total_bytes` for every `*.mwc1` entry together.
    pub fn open(dir: impl AsRef<Path>, max_total_bytes: u64) -> Result<Self, CacheError> {
        let dir = dir.as_ref().to_path_buf();
        fs::create_dir_all(&dir).map_err(|e| io_err("create cache directory", e))?;
        Ok(Self {
            dir,
            max_total_bytes,
        })
    }

    /// Cache root.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Total disk budget for `*.mwc1` entries.
    pub fn max_total_bytes(&self) -> u64 {
        self.max_total_bytes
    }

    /// Path of the entry for `key` (`<dir>/<key_hash>.mwc1`).
    pub fn entry_path(&self, key: &WasmAotCacheKey) -> PathBuf {
        self.dir.join(key.file_name())
    }

    /// Look up `key`.
    ///
    /// * `Ok(None)` — no entry, or the entry was written for another
    ///   `abi_rev`/`jar_sha256` (a *miss*: the module is not compatible with the
    ///   current identity, and the caller re-lifts and overwrites it).
    /// * `Err(CacheError::CorruptEntry)` — magic/version/identity-hash/payload
    ///   hash mismatch, truncation, or trailing bytes.
    ///
    /// Check order is part of the contract: identity mismatch is a miss, and
    /// everything after it is corruption, so a tampered file is always loud.
    pub fn get(&self, key: &WasmAotCacheKey) -> Result<Option<CachedWasmModule>, CacheError> {
        let path = self.entry_path(key);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() || meta.is_dir() => {
                return Err(CacheError::UnsafePath)
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_err("stat cache entry", error)),
        }
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_err("read cache entry", error)),
        };
        let entry = decode_entry(&bytes)?;
        if entry.abi_rev != key.abi_rev {
            return Ok(None);
        }
        if entry.jar_sha256 != key.jar_sha256 {
            return Ok(None);
        }
        if entry.key_sha256 != key.key_sha256() {
            return Err(CacheError::CorruptEntry);
        }
        Ok(Some(CachedWasmModule {
            abi_rev: entry.abi_rev,
            jar_sha256: entry.jar_sha256,
            key_sha256: entry.key_sha256,
            payload_sha256: entry.payload_sha256,
            imports: entry.imports,
            wasm: entry.wasm,
        }))
    }

    /// Store `wasm_bytes` for `key`.
    ///
    /// Validates the WebAssembly magic, the per-entry size caps, and the disk
    /// budget *before* touching the disk, stages into a unique sibling temp
    /// file, fsyncs, renames atomically, then evicts oldest entries until the
    /// directory is inside budget. Returns the installed path.
    pub fn put(
        &self,
        key: &WasmAotCacheKey,
        wasm_bytes: &[u8],
        required_imports: &[String],
    ) -> Result<PathBuf, CacheError> {
        if wasm_bytes.len() < WASM_MAGIC.len() || !wasm_bytes.starts_with(&WASM_MAGIC) {
            return Err(CacheError::InvalidWasm);
        }
        if wasm_bytes.len() > MAX_WASM_BYTES {
            return Err(CacheError::WasmTooLarge);
        }
        if required_imports.len() > MAX_REQUIRED_IMPORTS {
            return Err(CacheError::TooManyImports);
        }
        for name in required_imports {
            if name.is_empty() || name.len() > MAX_IMPORT_NAME_LEN {
                return Err(CacheError::InvalidImportName);
            }
        }
        if self.max_total_bytes == 0 {
            return Err(CacheError::BudgetExceeded);
        }
        let encoded = encode_entry(key, wasm_bytes, required_imports);
        if encoded.len() as u64 > self.max_total_bytes {
            return Err(CacheError::BudgetExceeded);
        }

        let target = self.entry_path(key);
        if let Ok(meta) = fs::symlink_metadata(&target) {
            if meta.file_type().is_symlink() || meta.is_dir() {
                return Err(CacheError::UnsafePath);
            }
        }

        let stage = self.stage_path(&target);
        let written = (|| -> Result<(), CacheError> {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&stage)
                .map_err(|e| io_err("create staging file", e))?;
            file.write_all(&encoded)
                .map_err(|e| io_err("write staging file", e))?;
            file.sync_all()
                .map_err(|e| io_err("fsync staging file", e))?;
            Ok(())
        })();
        if let Err(error) = written {
            let _ = fs::remove_file(&stage);
            return Err(error);
        }
        if let Err(first) = fs::rename(&stage, &target) {
            // Windows refuses rename-over-existing; a symlink swap-in only
            // loses the link itself, so remove and retry once.
            let _ = first;
            let retry = (|| -> Result<(), CacheError> {
                if let Ok(meta) = fs::symlink_metadata(&target) {
                    if meta.is_dir() {
                        return Err(CacheError::UnsafePath);
                    }
                    fs::remove_file(&target).map_err(|e| io_err("replace cache entry", e))?;
                }
                fs::rename(&stage, &target).map_err(|e| io_err("install cache entry", e))
            })();
            if let Err(error) = retry {
                let _ = fs::remove_file(&stage);
                return Err(error);
            }
        }
        self.evict_to_budget(&target)?;
        Ok(target)
    }

    /// Remove the entry for `key` after the caller observed
    /// [`CacheError::CorruptEntry`]. `Ok(false)` means it was already gone.
    pub fn invalidate_corrupt(&self, key: &WasmAotCacheKey) -> Result<bool, CacheError> {
        let path = self.entry_path(key);
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(io_err("remove cache entry", error)),
        }
    }

    /// Sum of every `*.mwc1` entry size in the cache directory.
    pub fn total_bytes(&self) -> Result<u64, CacheError> {
        let mut total = 0u64;
        for (_, len) in self.entries()? {
            total = total.saturating_add(len);
        }
        Ok(total)
    }

    /// `(path, len)` of every regular `*.mwc1` file, unreadable entries skipped.
    fn entries(&self) -> Result<Vec<(PathBuf, u64)>, CacheError> {
        let mut found = Vec::new();
        let read = fs::read_dir(&self.dir).map_err(|e| io_err("list cache directory", e))?;
        for entry in read {
            let entry = entry.map_err(|e| io_err("read cache directory entry", e))?;
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some(MWC1_EXTENSION) {
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !meta.file_type().is_file() {
                continue;
            }
            found.push((path, meta.len()));
        }
        Ok(found)
    }

    /// Evict oldest-first (mtime, then file name) until the directory fits the
    /// budget. `keep` is never evicted: the entry just written is inside budget
    /// by construction, so this always terminates.
    fn evict_to_budget(&self, keep: &Path) -> Result<(), CacheError> {
        let mut entries = Vec::new();
        for (path, len) in self.entries()? {
            let modified = fs::metadata(&path)
                .and_then(|meta| meta.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            entries.push((modified, path, len));
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let mut total: u64 = entries.iter().map(|(_, _, len)| *len).sum();
        for (_, path, len) in &entries {
            if total <= self.max_total_bytes {
                break;
            }
            if path.as_path() == keep {
                continue;
            }
            match fs::remove_file(path) {
                Ok(()) => total = total.saturating_sub(*len),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    total = total.saturating_sub(*len)
                }
                Err(error) => return Err(io_err("evict cache entry", error)),
            }
        }
        Ok(())
    }

    /// A unique sibling staging path (created with `create_new`, so a
    /// pre-existing file or symlink is never written through).
    fn stage_path(&self, target: &Path) -> PathBuf {
        let counter = STAGE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let name = target
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("entry");
        self.dir.join(format!(".{name}.{pid}.{counter}.part"))
    }
}

// ===========================================================================
// 3. Declarative `IEventBus` static subscription extractor
// ===========================================================================

/// NeoForge `@Mod` (class-level mod entry point marker).
const MOD_ANNOTATION: &str = "Lnet/neoforged/fml/common/Mod;";
/// NeoForge `@EventBusSubscriber` (class-level automatic bus registration).
const EVENT_BUS_SUBSCRIBER_ANNOTATION: &str = "Lnet/neoforged/fml/common/EventBusSubscriber;";
/// NeoForge `@SubscribeEvent` (event-handler marker on a method).
const SUBSCRIBE_EVENT_ANNOTATION: &str = "Lnet/neoforged/bus/api/SubscribeEvent;";
/// Internal name of the NeoForge event bus interface.
const EVENT_BUS_OWNER: &str = "net/neoforged/bus/api/IEventBus";
/// Descriptor of the NeoForge event bus interface.
const EVENT_BUS_DESC: &str = "Lnet/neoforged/bus/api/IEventBus;";
/// Internal name of the `NeoForge` helpers class that owns `EVENT_BUS`.
const NEOFORGE_OWNER: &str = "net/neoforged/neoforge/common/NeoForge";
/// Field name of the static game event bus.
const EVENT_BUS_FIELD: &str = "EVENT_BUS";
/// Internal name of the Java FML loading context (mod bus accessor).
const FML_CONTEXT_OWNER: &str = "net/neoforged/fml/javafmlmod/FMLJavaModLoadingContext";
/// Internal name of the FML mod container (mod bus accessor).
const FML_CONTAINER_OWNER: &str = "net/neoforged/fml/javafmlmod/FMLModContainer";
/// Method on the FML loading context that hands out the mod event bus.
const GET_MOD_EVENT_BUS: &str = "getModEventBus";
/// Bus registration methods on `IEventBus`.
const BUS_REGISTER_METHODS: [&str; 2] = ["register", "addListener"];

/// Deepest `@`/`[` annotation nesting accepted.
const MAX_ANNOTATION_DEPTH: usize = 16;

/// Which NeoForge bus a subscription lives on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StaticBusKind {
    /// `NeoForge.EVENT_BUS`, the game bus.
    Game,
    /// The mod bus (injected `IEventBus`, `getModEventBus()`,
    /// `@EventBusSubscriber(bus = Bus.MOD)`).
    Mod,
}

impl fmt::Display for StaticBusKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Game => f.write_str("game"),
            Self::Mod => f.write_str("mod"),
        }
    }
}

/// One `@SubscribeEvent` method of a mod class, with the statically proven bus.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StaticEventSubscription {
    /// Class that owns the handler (dot-separated binary name).
    pub owner_class: String,
    /// Handler method name.
    pub method_name: String,
    /// Handler method descriptor (`(L...;)V`).
    pub method_descriptor: String,
    /// Event class passed to the handler (`BlockEvent$FarmlandTrampleEvent`
    /// spelled as `net.neoforged.neoforge.event.level.BlockEvent$FarmlandTrampleEvent`).
    pub event_class: String,
    /// Bus the class registers this handler on.
    pub bus: StaticBusKind,
    /// The class's `@Mod` constructor registers the bus (`EVENT_BUS.register(this)`
    /// or an injected `IEventBus`).
    pub via_constructor_register: bool,
    /// The class carries `@EventBusSubscriber`.
    pub via_bus_subscriber_annotation: bool,
}

/// Result of scanning one mod class for declarative bus subscriptions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StaticSubscriptionReport {
    /// Scanned class (dot-separated binary name).
    pub class_name: String,
    /// The class carries `@Mod`.
    pub is_mod_entrypoint: bool,
    /// The `<init>` body is *only* super-call + bus lookup + `register`/
    /// `addListener`, i.e. a JVM is needed for nothing else.
    pub constructor_only_registers_bus: bool,
    /// Every `@SubscribeEvent` handler with a valid `(L<event>;)V` shape.
    pub subscriptions: Vec<StaticEventSubscription>,
    /// Exact reasons the constructor is not pure bus-registration boilerplate.
    pub non_trivial_constructor_reasons: Vec<String>,
    /// `@SubscribeEvent` methods whose descriptor is not a single-event
    /// `(L<event>;)V` handler; recorded so a malformed handler is observable
    /// instead of silently dropped.
    pub non_conforming_subscribe_methods: Vec<String>,
}

/// Fail-closed `.class` scanning error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StaticBusScanError {
    /// Missing `0xCAFEBABE`.
    BadMagic,
    /// The class file ends before a declared field does.
    Truncated,
    /// Structurally invalid in some other way; the string names where.
    Malformed(&'static str),
    /// Invalid modified UTF-8 in a `CONSTANT_Utf8`.
    InvalidUtf8,
    /// A constant-pool index is out of range.
    BadConstantPoolIndex,
    /// A constant-pool slot has the wrong tag for its use.
    BadConstantPoolTag,
    /// A constant-pool tag this scanner does not know.
    UnsupportedConstantPoolTag(u8),
    /// Annotation element nesting exceeds [`MAX_ANNOTATION_DEPTH`].
    AnnotationNestingTooDeep,
}

impl fmt::Display for StaticBusScanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadMagic => f.write_str("not a 0xCAFEBABE class file"),
            Self::Truncated => f.write_str("truncated class file"),
            Self::Malformed(what) => write!(f, "malformed class file: {what}"),
            Self::InvalidUtf8 => f.write_str("invalid modified UTF-8 in CONSTANT_Utf8"),
            Self::BadConstantPoolIndex => f.write_str("constant-pool index out of range"),
            Self::BadConstantPoolTag => f.write_str("constant-pool slot has the wrong tag"),
            Self::UnsupportedConstantPoolTag(tag) => {
                write!(f, "unsupported constant-pool tag {tag}")
            }
            Self::AnnotationNestingTooDeep => f.write_str("annotation nesting too deep"),
        }
    }
}

impl std::error::Error for StaticBusScanError {}

/// One constant-pool slot this scanner resolves.
enum CpEntry {
    /// Index 0 and the second slot of `Long`/`Double`.
    Vacant,
    /// `CONSTANT_Utf8`.
    Utf8(String),
    /// `CONSTANT_Class` → `name_index`.
    Class(u16),
    /// `CONSTANT_Fieldref`/`Methodref`/`InterfaceMethodref`.
    MemberRef {
        class_index: u16,
        name_and_type_index: u16,
    },
    /// `CONSTANT_NameAndType`.
    NameAndType {
        name_index: u16,
        descriptor_index: u16,
    },
    /// Every tag this scanner skips structurally.
    Other,
}

struct ConstantPool(Vec<CpEntry>);

impl ConstantPool {
    fn entry(&self, index: u16) -> Result<&CpEntry, StaticBusScanError> {
        self.0
            .get(usize::from(index))
            .ok_or(StaticBusScanError::BadConstantPoolIndex)
    }

    fn utf8(&self, index: u16) -> Result<&str, StaticBusScanError> {
        match self.entry(index)? {
            CpEntry::Utf8(text) => Ok(text),
            _ => Err(StaticBusScanError::BadConstantPoolTag),
        }
    }

    fn class_internal_name(&self, index: u16) -> Result<&str, StaticBusScanError> {
        match self.entry(index)? {
            CpEntry::Class(name_index) => self.utf8(*name_index),
            _ => Err(StaticBusScanError::BadConstantPoolTag),
        }
    }

    /// `(owner, name, descriptor)` of a field/method reference.
    fn member(&self, index: u16) -> Result<(&str, &str, &str), StaticBusScanError> {
        let (class_index, name_and_type_index) = match self.entry(index)? {
            CpEntry::MemberRef {
                class_index,
                name_and_type_index,
            } => (*class_index, *name_and_type_index),
            _ => return Err(StaticBusScanError::BadConstantPoolTag),
        };
        let owner = self.class_internal_name(class_index)?;
        let (name_index, descriptor_index) = match self.entry(name_and_type_index)? {
            CpEntry::NameAndType {
                name_index,
                descriptor_index,
            } => (*name_index, *descriptor_index),
            _ => return Err(StaticBusScanError::BadConstantPoolTag),
        };
        Ok((owner, self.utf8(name_index)?, self.utf8(descriptor_index)?))
    }
}

/// Decode one `CONSTANT_Utf8` payload (modified UTF-8: `0xC0 0x80` is NUL,
/// supplementary characters arrive as paired UTF-16 surrogates, a bare `0x00`
/// byte is invalid).
fn mutf8_decode(bytes: &[u8]) -> Result<String, StaticBusScanError> {
    let mut units = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == 0 {
            return Err(StaticBusScanError::InvalidUtf8);
        } else if b < 0x80 {
            units.push(u16::from(b));
            i += 1;
        } else if b >> 5 == 0b110 {
            let Some(&b2) = bytes.get(i + 1) else {
                return Err(StaticBusScanError::InvalidUtf8);
            };
            if b2 & 0xC0 != 0x80 {
                return Err(StaticBusScanError::InvalidUtf8);
            }
            units.push((u16::from(b & 0x1F) << 6) | u16::from(b2 & 0x3F));
            i += 2;
        } else if b >> 4 == 0b1110 {
            let (Some(&b2), Some(&b3)) = (bytes.get(i + 1), bytes.get(i + 2)) else {
                return Err(StaticBusScanError::InvalidUtf8);
            };
            if b2 & 0xC0 != 0x80 || b3 & 0xC0 != 0x80 {
                return Err(StaticBusScanError::InvalidUtf8);
            }
            units.push(
                (u16::from(b & 0x0F) << 12) | (u16::from(b2 & 0x3F) << 6) | u16::from(b3 & 0x3F),
            );
            i += 3;
        } else {
            return Err(StaticBusScanError::InvalidUtf8);
        }
    }
    String::from_utf16(&units).map_err(|_| StaticBusScanError::InvalidUtf8)
}

fn read_constant_pool(
    reader: &mut ByteReader<'_>,
    count: u16,
) -> Result<ConstantPool, StaticBusScanError> {
    let mut entries = Vec::with_capacity(usize::from(count));
    entries.push(CpEntry::Vacant);
    let mut index = 1u32;
    while index < u32::from(count) {
        let tag = reader.u1().ok_or(StaticBusScanError::Truncated)?;
        let entry = match tag {
            1 => {
                let len = usize::from(reader.u2().ok_or(StaticBusScanError::Truncated)?);
                let raw = reader.take(len).ok_or(StaticBusScanError::Truncated)?;
                CpEntry::Utf8(mutf8_decode(raw)?)
            }
            3 | 4 => {
                reader.skip(4).ok_or(StaticBusScanError::Truncated)?;
                CpEntry::Other
            }
            5 | 6 => {
                reader.skip(8).ok_or(StaticBusScanError::Truncated)?;
                entries.push(CpEntry::Other);
                entries.push(CpEntry::Vacant);
                index += 2;
                continue;
            }
            7 => CpEntry::Class(reader.u2().ok_or(StaticBusScanError::Truncated)?),
            8 => {
                reader.skip(2).ok_or(StaticBusScanError::Truncated)?;
                CpEntry::Other
            }
            9..=11 => CpEntry::MemberRef {
                class_index: reader.u2().ok_or(StaticBusScanError::Truncated)?,
                name_and_type_index: reader.u2().ok_or(StaticBusScanError::Truncated)?,
            },
            12 => CpEntry::NameAndType {
                name_index: reader.u2().ok_or(StaticBusScanError::Truncated)?,
                descriptor_index: reader.u2().ok_or(StaticBusScanError::Truncated)?,
            },
            15 => {
                reader.skip(3).ok_or(StaticBusScanError::Truncated)?;
                CpEntry::Other
            }
            16 | 19 | 20 => {
                reader.skip(2).ok_or(StaticBusScanError::Truncated)?;
                CpEntry::Other
            }
            17 | 18 => {
                reader.skip(4).ok_or(StaticBusScanError::Truncated)?;
                CpEntry::Other
            }
            other => return Err(StaticBusScanError::UnsupportedConstantPoolTag(other)),
        };
        entries.push(entry);
        index += 1;
    }
    Ok(ConstantPool(entries))
}

/// One decoded annotation. Values are resolved against the constant pool while
/// parsing, so a wrong-tag slot fails closed here.
struct ClassAnnotation {
    type_desc: String,
    elements: Vec<(String, ElemValue)>,
}

/// The subset of `element_value` payloads the bus extractor reads.
enum ElemValue {
    /// `e` — an enum constant (`Bus.GAME`, `Bus.MOD`).
    Enum { type_desc: String, constant: String },
    /// `c` — a class literal (validated, not consumed here).
    Class,
    /// `@` — a nested annotation (validated, not consumed here).
    Nested,
    /// `[` — an array of element values (validated, not consumed here).
    Array,
    /// `B C D F I J S Z s` — a scalar constant, opaque here.
    Scalar,
}

fn read_annotation(
    reader: &mut ByteReader<'_>,
    pool: &ConstantPool,
    depth: usize,
) -> Result<ClassAnnotation, StaticBusScanError> {
    let type_desc = pool
        .utf8(reader.u2().ok_or(StaticBusScanError::Truncated)?)?
        .to_string();
    let pairs = reader.u2().ok_or(StaticBusScanError::Truncated)?;
    let mut elements = Vec::with_capacity(usize::from(pairs).min(32));
    for _ in 0..pairs {
        let name = pool
            .utf8(reader.u2().ok_or(StaticBusScanError::Truncated)?)?
            .to_string();
        elements.push((name, read_element_value(reader, pool, depth)?));
    }
    Ok(ClassAnnotation {
        type_desc,
        elements,
    })
}

fn read_element_value(
    reader: &mut ByteReader<'_>,
    pool: &ConstantPool,
    depth: usize,
) -> Result<ElemValue, StaticBusScanError> {
    let tag = reader.u1().ok_or(StaticBusScanError::Truncated)?;
    match tag {
        b'B' | b'C' | b'D' | b'F' | b'I' | b'J' | b'S' | b'Z' | b's' => {
            reader.skip(2).ok_or(StaticBusScanError::Truncated)?;
            Ok(ElemValue::Scalar)
        }
        b'e' => {
            let type_desc = pool
                .utf8(reader.u2().ok_or(StaticBusScanError::Truncated)?)?
                .to_string();
            let constant = pool
                .utf8(reader.u2().ok_or(StaticBusScanError::Truncated)?)?
                .to_string();
            Ok(ElemValue::Enum {
                type_desc,
                constant,
            })
        }
        b'c' => {
            // A class literal names a `CONSTANT_Utf8` descriptor.
            pool.utf8(reader.u2().ok_or(StaticBusScanError::Truncated)?)?;
            Ok(ElemValue::Class)
        }
        b'@' | b'[' => {
            if depth >= MAX_ANNOTATION_DEPTH {
                return Err(StaticBusScanError::AnnotationNestingTooDeep);
            }
            if tag == b'@' {
                read_annotation(reader, pool, depth + 1)?;
                Ok(ElemValue::Nested)
            } else {
                let count = reader.u2().ok_or(StaticBusScanError::Truncated)?;
                for _ in 0..count {
                    read_element_value(reader, pool, depth + 1)?;
                }
                Ok(ElemValue::Array)
            }
        }
        _ => Err(StaticBusScanError::Malformed("unknown element_value tag")),
    }
}

/// A class or method attribute table, reduced to what the extractor needs.
#[derive(Default)]
struct MemberAttributes {
    annotations: Vec<ClassAnnotation>,
    code: Option<Vec<u8>>,
}

fn read_attributes(
    reader: &mut ByteReader<'_>,
    pool: &ConstantPool,
    want_code: bool,
) -> Result<MemberAttributes, StaticBusScanError> {
    let count = reader.u2().ok_or(StaticBusScanError::Truncated)?;
    let mut attributes = MemberAttributes::default();
    for _ in 0..count {
        let name = pool
            .utf8(reader.u2().ok_or(StaticBusScanError::Truncated)?)?
            .to_string();
        let len = reader.u4().ok_or(StaticBusScanError::Truncated)? as usize;
        let payload = reader.take(len).ok_or(StaticBusScanError::Truncated)?;
        let mut sub = ByteReader::new(payload);
        match name.as_str() {
            "RuntimeVisibleAnnotations" | "RuntimeInvisibleAnnotations" => {
                let num = sub.u2().ok_or(StaticBusScanError::Truncated)?;
                for _ in 0..num {
                    attributes
                        .annotations
                        .push(read_annotation(&mut sub, pool, 0)?);
                }
                if !sub.is_done() {
                    return Err(StaticBusScanError::Malformed(
                        "trailing bytes in annotations attribute",
                    ));
                }
            }
            "Code" if want_code => {
                let _max_stack = sub.u2().ok_or(StaticBusScanError::Truncated)?;
                let _max_locals = sub.u2().ok_or(StaticBusScanError::Truncated)?;
                let code_len = sub.u4().ok_or(StaticBusScanError::Truncated)? as usize;
                let code = sub.take(code_len).ok_or(StaticBusScanError::Truncated)?;
                attributes.code = Some(code.to_vec());
            }
            _ => {}
        }
    }
    Ok(attributes)
}

struct ParsedMethod {
    name: String,
    descriptor: String,
    annotations: Vec<ClassAnnotation>,
    code: Option<Vec<u8>>,
}

struct ParsedClass {
    /// Internal name (`net/example/Entry`).
    name: String,
    /// Internal name of the superclass.
    super_name: String,
    annotations: Vec<ClassAnnotation>,
    methods: Vec<ParsedMethod>,
    /// Constant pool, kept for the constructor bytecode walk.
    pool: ConstantPool,
}

fn parse_class(bytes: &[u8]) -> Result<ParsedClass, StaticBusScanError> {
    let mut reader = ByteReader::new(bytes);
    if reader.take(4) != Some(&[0xCA, 0xFE, 0xBA, 0xBE][..]) {
        return Err(StaticBusScanError::BadMagic);
    }
    let _minor = reader.u2().ok_or(StaticBusScanError::Truncated)?;
    let _major = reader.u2().ok_or(StaticBusScanError::Truncated)?;
    let pool_count = reader.u2().ok_or(StaticBusScanError::Truncated)?;
    if pool_count == 0 {
        return Err(StaticBusScanError::Malformed("empty constant pool"));
    }
    let pool = read_constant_pool(&mut reader, pool_count)?;

    let _access_flags = reader.u2().ok_or(StaticBusScanError::Truncated)?;
    let this_index = reader.u2().ok_or(StaticBusScanError::Truncated)?;
    let super_index = reader.u2().ok_or(StaticBusScanError::Truncated)?;
    let name = pool.class_internal_name(this_index)?.to_string();
    let super_name = if super_index == 0 {
        String::new()
    } else {
        pool.class_internal_name(super_index)?.to_string()
    };

    let interfaces = reader.u2().ok_or(StaticBusScanError::Truncated)?;
    for _ in 0..interfaces {
        reader.u2().ok_or(StaticBusScanError::Truncated)?;
    }

    let fields = reader.u2().ok_or(StaticBusScanError::Truncated)?;
    for _ in 0..fields {
        reader.skip(6).ok_or(StaticBusScanError::Truncated)?;
        read_attributes(&mut reader, &pool, false)?;
    }

    let method_count = reader.u2().ok_or(StaticBusScanError::Truncated)?;
    let mut methods = Vec::with_capacity(usize::from(method_count));
    for _ in 0..method_count {
        let _flags = reader.u2().ok_or(StaticBusScanError::Truncated)?;
        let name = pool
            .utf8(reader.u2().ok_or(StaticBusScanError::Truncated)?)?
            .to_string();
        let descriptor = pool
            .utf8(reader.u2().ok_or(StaticBusScanError::Truncated)?)?
            .to_string();
        let attributes = read_attributes(&mut reader, &pool, true)?;
        methods.push(ParsedMethod {
            name,
            descriptor,
            annotations: attributes.annotations,
            code: attributes.code,
        });
    }

    let class_attributes = read_attributes(&mut reader, &pool, false)?;
    if !reader.is_done() {
        return Err(StaticBusScanError::Malformed(
            "trailing bytes after class attributes",
        ));
    }
    Ok(ParsedClass {
        name,
        super_name,
        annotations: class_attributes.annotations,
        methods,
        pool,
    })
}

/// Split a JVMS method descriptor into its parameter field descriptors.
fn descriptor_parameters(descriptor: &str) -> Option<Vec<&str>> {
    let bytes = descriptor.as_bytes();
    if bytes.first() != Some(&b'(') {
        return None;
    }
    let mut params = Vec::new();
    let mut i = 1;
    while i < bytes.len() {
        if bytes[i] == b')' {
            return Some(params);
        }
        let start = i;
        while i < bytes.len() && bytes[i] == b'[' {
            i += 1;
        }
        match bytes.get(i) {
            Some(b'L') => {
                while i < bytes.len() && bytes[i] != b';' {
                    i += 1;
                }
                if i >= bytes.len() {
                    return None;
                }
                i += 1;
            }
            Some(b'Z' | b'B' | b'C' | b'S' | b'I' | b'J' | b'F' | b'D') => i += 1,
            _ => return None,
        }
        params.push(&descriptor[start..i]);
    }
    None
}

/// JVM argument-slot count of a descriptor (`long`/`double` take two slots,
/// which matters for `max_locals`/local indices; callers here count values).
fn descriptor_value_count(descriptor: &str) -> Option<usize> {
    descriptor_parameters(descriptor).map(|params| params.len())
}

fn descriptor_returns_void(descriptor: &str) -> bool {
    match descriptor.rfind(')') {
        Some(at) => &descriptor[at + 1..] == "V",
        None => false,
    }
}

/// Extract the event class internal name of a `(L<event>;)V` handler.
fn single_event_parameter(descriptor: &str) -> Option<&str> {
    let params = descriptor_parameters(descriptor)?;
    if params.len() != 1 || !descriptor_returns_void(descriptor) {
        return None;
    }
    let param = params[0];
    if !param.starts_with('L') || !param.ends_with(';') {
        return None;
    }
    Some(&param[1..param.len() - 1])
}

/// Internal class name → dot-separated binary name (`$` preserved).
fn internal_to_binary(name: &str) -> String {
    name.replace('/', ".")
}

/// Symbolic value tracked on the constructor's operand stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SVal {
    /// `this`.
    This,
    /// A constructor parameter that is an `IEventBus` (mod bus).
    ParamBus(StaticBusKind),
    /// A statically known event bus reference.
    Bus(StaticBusKind),
    /// Anything else (a non-bus parameter).
    Other,
}

/// Verdict for one `<init>` body.
struct ConstructorAnalysis {
    reasons: Vec<String>,
    registers_bus: bool,
    bus: Option<StaticBusKind>,
}

/// Strictly analyse one constructor body.
///
/// The allowlist is deliberately tiny — super call, bus lookup, `register`/
/// `addListener`, `this`/parameter loads, `pop`/`dup`/`checkcast`, `return`.
/// Anything else ends the walk with an exact reason, so the caller can never
/// mistake a constructor that does real work for bus boilerplate.
fn analyze_constructor(class: &ParsedClass, method: &ParsedMethod) -> ConstructorAnalysis {
    let Some(code) = method.code.as_deref() else {
        return ConstructorAnalysis {
            reasons: vec![format!(
                "constructor {} has no Code attribute",
                method.descriptor
            )],
            registers_bus: false,
            bus: None,
        };
    };
    let params = match descriptor_parameters(&method.descriptor) {
        Some(params) => params,
        None => {
            return ConstructorAnalysis {
                reasons: vec![format!(
                    "constructor {} has an undecodable descriptor",
                    method.descriptor
                )],
                registers_bus: false,
                bus: None,
            }
        }
    };
    let local_kind = |index: usize| -> SVal {
        if index == 0 {
            SVal::This
        } else if params.get(index - 1) == Some(&EVENT_BUS_DESC) {
            SVal::ParamBus(StaticBusKind::Mod)
        } else {
            SVal::Other
        }
    };

    let mut reasons = Vec::new();
    let mut registers_bus = false;
    let mut bus: Option<StaticBusKind> = None;
    let mut stack: Vec<SVal> = Vec::new();
    let mut reader = ByteReader::new(code);

    while !reader.is_done() {
        let at = reader.position();
        let Some(op) = reader.u1() else {
            reasons.push(format!("truncated bytecode at +{at}"));
            break;
        };
        match op {
            0x00 => {}
            0x19 => {
                let Some(index) = reader.u1() else {
                    reasons.push(format!("truncated aload at +{at}"));
                    break;
                };
                stack.push(local_kind(usize::from(index)));
            }
            0x2a..=0x2d => stack.push(local_kind(usize::from(op - 0x2a))),
            0x57 | 0x58 => {
                let pops = if op == 0x57 { 1 } else { 2 };
                let mut underflow = false;
                for _ in 0..pops {
                    if stack.pop().is_none() {
                        underflow = true;
                        break;
                    }
                }
                if underflow {
                    reasons.push(format!("operand stack underflow at +{at}"));
                    break;
                }
            }
            0x59 => match stack.last() {
                Some(value) => stack.push(*value),
                None => {
                    reasons.push(format!("operand stack underflow at +{at}"));
                    break;
                }
            },
            0xb1 => {}
            0xc0 => {
                if reader.skip(2).is_none() {
                    reasons.push(format!("truncated checkcast at +{at}"));
                    break;
                }
            }
            0xb2 => {
                let Some(index) = reader.u2() else {
                    reasons.push(format!("truncated getstatic at +{at}"));
                    break;
                };
                let (owner, name, desc) = match class.pool.member(index) {
                    Ok(member) => member,
                    Err(error) => {
                        reasons.push(format!("unreadable getstatic at +{at}: {error}"));
                        break;
                    }
                };
                if owner != NEOFORGE_OWNER || name != EVENT_BUS_FIELD || desc != EVENT_BUS_DESC {
                    reasons.push(format!(
                        "constructor reads static field {owner}.{name} at +{at}, which is not NeoForge.EVENT_BUS"
                    ));
                    break;
                }
                stack.push(SVal::Bus(StaticBusKind::Game));
            }
            0xb6..=0xb9 => {
                let Some(index) = reader.u2() else {
                    reasons.push(format!("truncated invoke at +{at}"));
                    break;
                };
                if op == 0xb9 && reader.skip(2).is_none() {
                    reasons.push(format!("truncated invokeinterface at +{at}"));
                    break;
                }
                let (owner, name, desc) = match class.pool.member(index) {
                    Ok(member) => member,
                    Err(error) => {
                        reasons.push(format!("unreadable invoke at +{at}: {error}"));
                        break;
                    }
                };
                let Some(values) = descriptor_value_count(desc) else {
                    reasons.push(format!("undecodable invoke descriptor at +{at}"));
                    break;
                };
                let arity = values + if op == 0xb8 { 0 } else { 1 };
                let mut popped: Vec<SVal> = Vec::with_capacity(arity.min(8));
                let mut underflow = false;
                for _ in 0..arity {
                    match stack.pop() {
                        Some(value) => popped.push(value),
                        None => {
                            underflow = true;
                            break;
                        }
                    }
                }
                if underflow {
                    reasons.push(format!("operand stack underflow at +{at}"));
                    break;
                }
                popped.reverse();
                if op == 0xb7 && owner == class.super_name && name == "<init>" && desc == "()V" {
                    if popped.first() != Some(&SVal::This) {
                        reasons.push(format!(
                            "super constructor invoked on a non-this receiver at +{at}"
                        ));
                        break;
                    }
                } else if op == 0xb7 && owner == class.name && name == "<init>" {
                    reasons.push(format!(
                        "constructor chains to another constructor (this(...)) at +{at}"
                    ));
                    break;
                } else if matches!(op, 0xb6 | 0xb9)
                    && owner == EVENT_BUS_OWNER
                    && BUS_REGISTER_METHODS.contains(&name)
                {
                    let kind = match popped.first() {
                        Some(SVal::Bus(kind)) | Some(SVal::ParamBus(kind)) => *kind,
                        _ => {
                            reasons.push(format!(
                                "IEventBus.{name} receiver at +{at} is not a statically known event bus"
                            ));
                            break;
                        }
                    };
                    registers_bus = true;
                    bus = Some(kind);
                    if !descriptor_returns_void(desc) {
                        stack.push(SVal::Bus(kind));
                    }
                } else if (op == 0xb8 && owner == FML_CONTEXT_OWNER && name == "get")
                    || (op == 0xb6
                        && (owner == FML_CONTEXT_OWNER || owner == FML_CONTAINER_OWNER)
                        && name == GET_MOD_EVENT_BUS)
                {
                    stack.push(SVal::Bus(StaticBusKind::Mod));
                } else {
                    reasons.push(format!(
                        "constructor invokes {owner}.{name}{desc} at +{at}, which is not bus-registration boilerplate"
                    ));
                    break;
                }
            }
            other => {
                reasons.push(format!(
                    "constructor uses opcode 0x{other:02x} at +{at}, which is not bus-registration boilerplate"
                ));
                break;
            }
        }
    }

    if reasons.is_empty() && !registers_bus {
        reasons.push("constructor body never registers an event-bus listener".to_string());
    }
    ConstructorAnalysis {
        reasons,
        registers_bus,
        bus,
    }
}

/// Extract every statically proven `IEventBus` subscription of one mod class.
///
/// A class annotated `@Mod` whose constructor is
/// `super(); NeoForge.EVENT_BUS.register(this);` and whose handlers carry
/// `@SubscribeEvent (L<event>;)V` yields
/// [`StaticSubscriptionReport::constructor_only_registers_bus`] `== true` plus
/// one [`StaticEventSubscription`] per handler, so the Tier-2 lifter can bind
/// them without a JVM. A constructor that does anything else fails closed.
pub fn extract_static_bus_subscriptions(
    class_bytes: &[u8],
) -> Result<StaticSubscriptionReport, StaticBusScanError> {
    let class = parse_class(class_bytes)?;
    let is_mod_entrypoint = class
        .annotations
        .iter()
        .any(|annotation| annotation.type_desc == MOD_ANNOTATION);
    let subscriber_annotation = class
        .annotations
        .iter()
        .find(|annotation| annotation.type_desc == EVENT_BUS_SUBSCRIBER_ANNOTATION);
    let annotation_bus = subscriber_annotation.map(subscriber_bus);

    let mut reasons = Vec::new();
    let mut constructor_registers = false;
    let mut constructor_bus: Option<StaticBusKind> = None;
    let mut saw_constructor = false;
    for method in class.methods.iter().filter(|m| m.name == "<init>") {
        saw_constructor = true;
        let analysis = analyze_constructor(&class, method);
        reasons.extend(analysis.reasons);
        if analysis.registers_bus {
            constructor_registers = true;
            constructor_bus = analysis.bus.or(constructor_bus);
        }
    }
    if !saw_constructor {
        reasons.push("class declares no <init> constructor".to_string());
    }
    let constructor_only_registers_bus = saw_constructor && reasons.is_empty();
    let bus = constructor_bus
        .or(annotation_bus)
        .unwrap_or(StaticBusKind::Game);

    let owner_class = internal_to_binary(&class.name);
    let mut subscriptions = Vec::new();
    let mut non_conforming = Vec::new();
    for method in &class.methods {
        if !method
            .annotations
            .iter()
            .any(|annotation| annotation.type_desc == SUBSCRIBE_EVENT_ANNOTATION)
        {
            continue;
        }
        match single_event_parameter(&method.descriptor) {
            Some(event_internal) => subscriptions.push(StaticEventSubscription {
                owner_class: owner_class.clone(),
                method_name: method.name.clone(),
                method_descriptor: method.descriptor.clone(),
                event_class: internal_to_binary(event_internal),
                bus,
                via_constructor_register: constructor_registers,
                via_bus_subscriber_annotation: subscriber_annotation.is_some(),
            }),
            None => non_conforming.push(format!(
                "@SubscribeEvent {} {} is not a single-event (L<event>;)V handler",
                method.name, method.descriptor
            )),
        }
    }

    Ok(StaticSubscriptionReport {
        class_name: owner_class,
        is_mod_entrypoint,
        constructor_only_registers_bus,
        subscriptions,
        non_trivial_constructor_reasons: reasons,
        non_conforming_subscribe_methods: non_conforming,
    })
}

/// Bus declared by `@EventBusSubscriber`. NeoForge's `bus` element defaults to
/// `Bus.GAME`, so an absent/foreign element means the game bus.
fn subscriber_bus(annotation: &ClassAnnotation) -> StaticBusKind {
    for (name, value) in &annotation.elements {
        if name != "bus" {
            continue;
        }
        if let ElemValue::Enum {
            type_desc,
            constant,
        } = value
        {
            // Only NeoForge's own `Bus` enum can spell a bus here.
            if !type_desc.ends_with("$Bus;") {
                continue;
            }
            return if constant.as_str() == "MOD" {
                StaticBusKind::Mod
            } else {
                StaticBusKind::Game
            };
        }
    }
    StaticBusKind::Game
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::atomic::AtomicUsize;

    use super::*;

    // -- arena --------------------------------------------------------------

    #[test]
    fn arena_allocates_every_value_kind_and_mutates_in_place() {
        let mut arena = HookValueArena::new();
        let pos = arena
            .alloc(ArenaValue::BlockPos { x: 1, y: 2, z: 3 })
            .expect("block pos");
        let vec3 = arena
            .alloc(ArenaValue::Vec3 {
                x: 0.5,
                y: -0.5,
                z: 1.0,
            })
            .expect("vec3");
        let stack = arena
            .alloc(ArenaValue::ItemStack {
                item_id: "minecraft:dirt".to_string(),
                count: 3,
                damage: 0,
            })
            .expect("item stack");
        let location = arena
            .alloc(ArenaValue::ResourceLocation {
                namespace: "minecraft".to_string(),
                path: "stone".to_string(),
            })
            .expect("resource location");
        let component = arena
            .alloc(ArenaValue::Component {
                text: "hello".to_string(),
            })
            .expect("component");
        let buf = arena
            .alloc(ArenaValue::StringBuf("a".to_string()))
            .expect("string buf");
        let array = arena
            .alloc(ArenaValue::SmallArray(vec![1, 2, 3]))
            .expect("small array");

        assert_eq!(arena.object_count(), 7);
        assert_eq!(arena.kind(pos), Ok("BlockPos"));
        assert_eq!(
            arena.get(vec3),
            Ok(&ArenaValue::Vec3 {
                x: 0.5,
                y: -0.5,
                z: 1.0
            })
        );
        assert_eq!(arena.kind(stack), Ok("ItemStack"));
        assert_eq!(arena.kind(location), Ok("ResourceLocation"));
        assert_eq!(arena.kind(component), Ok("Component"));

        arena.string_buf_append(buf, "bc").expect("append");
        assert_eq!(
            arena.get(buf),
            Ok(&ArenaValue::StringBuf("abc".to_string()))
        );

        arena.array_set(array, 1, 42).expect("array set");
        arena.array_push(array, 4).expect("array push");
        assert_eq!(arena.array_len(array), Ok(4));
        assert_eq!(arena.array_get(array, 1), Ok(42));
        assert_eq!(arena.array_get(array, 3), Ok(4));
        assert_eq!(arena.array_get(array, 4), Err(ArenaError::IndexOutOfBounds));

        // Mutating a scalar through `get_mut` is the documented path.
        match arena.get_mut(pos).expect("mutable") {
            ArenaValue::BlockPos { y, .. } => *y = 9,
            other => panic!("unexpected kind {other:?}"),
        }
        assert_eq!(
            arena.get(pos),
            Ok(&ArenaValue::BlockPos { x: 1, y: 9, z: 3 })
        );

        // Type-mismatched helpers fail closed.
        assert_eq!(
            arena.string_buf_append(component, "x"),
            Err(ArenaError::TypeMismatch)
        );
        assert_eq!(arena.array_len(component), Err(ArenaError::TypeMismatch));
    }

    #[test]
    fn arena_reset_invalidates_handles_and_frees_bytes() {
        let mut arena = HookValueArena::new();
        let handle = arena
            .alloc(ArenaValue::Component {
                text: "tick value".to_string(),
            })
            .expect("alloc");
        assert!(arena.bytes_used() > 0);
        assert_eq!(arena.generation(), 0);

        arena.reset();
        assert_eq!(arena.object_count(), 0);
        assert_eq!(arena.bytes_used(), 0);
        assert_eq!(arena.generation(), 1);

        // The stale handle fails closed on every entry point.
        assert_eq!(arena.get(handle), Err(ArenaError::StaleHandle));
        assert_eq!(arena.get_mut(handle), Err(ArenaError::StaleHandle));
        assert_eq!(
            arena.string_buf_append(handle, "x"),
            Err(ArenaError::StaleHandle)
        );
        assert_eq!(arena.array_len(handle), Err(ArenaError::StaleHandle));

        // The backing allocation stays warm for the next invocation.
        let capacity = arena.slot_capacity();
        let fresh = arena
            .alloc(ArenaValue::BlockPos { x: 0, y: 0, z: 0 })
            .expect("alloc after reset");
        assert_eq!(fresh.generation, 1);
        assert!(arena.slot_capacity() >= capacity);
        assert_ne!(fresh, handle);

        // Slot 0 exists again but only for the current generation.
        let recycled = ArenaHandle {
            slot: 0,
            generation: 0,
        };
        assert_eq!(arena.get(recycled), Err(ArenaError::StaleHandle));
        let unallocated = ArenaHandle {
            slot: 99,
            generation: 1,
        };
        assert_eq!(arena.get(unallocated), Err(ArenaError::InvalidHandle));
    }

    #[test]
    fn arena_handles_pack_into_wasm_i32_and_fail_closed() {
        let mut arena = HookValueArena::new();
        let handle = arena.alloc(ArenaValue::SmallArray(vec![7])).expect("alloc");
        let packed = handle.to_wasm_i32();
        assert!(packed >= 0);
        let decoded = ArenaHandle::from_wasm_i32(packed).expect("decode");
        assert_eq!(decoded, handle);
        assert_eq!(arena.array_get(decoded, 0), Ok(7));

        // `u64`/`i64` round-trips are lossless.
        assert_eq!(ArenaHandle::from_u64(handle.to_u64()), handle);
        assert_eq!(ArenaHandle::from_i64(handle.to_i64()), handle);

        // Out-of-range encodings are rejected, not truncated into a live slot.
        assert_eq!(
            ArenaHandle::from_wasm_i32(-1),
            Err(ArenaError::InvalidHandle)
        );
        // Slot index `MAX_ARENA_OBJECTS` with generation 0: one past the end of
        // the arena, so it must be rejected rather than truncated into a slot.
        let wild_slot = (MAX_ARENA_OBJECTS as i32) << HANDLE_GENERATION_BITS;
        assert_eq!(
            ArenaHandle::from_wasm_i32(wild_slot),
            Err(ArenaError::InvalidHandle)
        );

        // A handle from the previous invocation decodes but is stale.
        arena.reset();
        let stale = ArenaHandle::from_wasm_i32(packed).expect("decode stale");
        assert_eq!(arena.array_len(stale), Err(ArenaError::StaleHandle));
    }

    #[test]
    fn arena_object_budget_fails_closed() {
        let mut arena = HookValueArena::new();
        for _ in 0..MAX_ARENA_OBJECTS {
            arena
                .alloc(ArenaValue::BlockPos { x: 0, y: 0, z: 0 })
                .expect("within object budget");
        }
        assert_eq!(
            arena.alloc(ArenaValue::BlockPos { x: 0, y: 0, z: 0 }),
            Err(ArenaError::ObjectLimitExceeded)
        );

        // A caller-supplied budget is capped at the hard ceiling, never above.
        let capped = HookValueArena::with_budget(ArenaBudget::new(
            10_000,
            usize::MAX,
            usize::MAX,
            usize::MAX,
        ));
        assert_eq!(capped.budget().max_objects, MAX_ARENA_OBJECTS);
        assert_eq!(capped.budget().max_bytes, MAX_ARENA_BYTES);
        assert_eq!(capped.budget().max_array_len, MAX_ARRAY_LEN);
        assert_eq!(capped.budget().max_string_len, MAX_STRING_LEN);
    }

    #[test]
    fn arena_byte_budget_fails_closed() {
        let mut arena = HookValueArena::with_budget(ArenaBudget::new(16, 64, 8, 64));
        arena
            .alloc(ArenaValue::Component {
                text: "0123456789".to_string(),
            })
            .expect("26 bytes fits");
        arena
            .alloc(ArenaValue::Component {
                text: "0123456789".to_string(),
            })
            .expect("52 bytes fits");
        assert_eq!(arena.bytes_used(), 52);
        assert_eq!(
            arena.alloc(ArenaValue::Component {
                text: "0123456789".to_string()
            }),
            Err(ArenaError::ByteLimitExceeded)
        );

        // Growing a string buffer is also budget-checked before mutation.
        arena.reset();
        assert_eq!(
            arena.alloc(ArenaValue::StringBuf("x".repeat(50))),
            Err(ArenaError::ByteLimitExceeded)
        );
        let buf = arena
            .alloc(ArenaValue::StringBuf("y".repeat(40)))
            .expect("56 bytes fits");
        arena.string_buf_append(buf, "01234567").expect("at 64");
        assert_eq!(arena.bytes_used(), 64);
        assert_eq!(
            arena.string_buf_append(buf, "9"),
            Err(ArenaError::ByteLimitExceeded)
        );
        assert_eq!(
            arena.get(buf),
            Ok(&ArenaValue::StringBuf(format!(
                "{}{}",
                "y".repeat(40),
                "01234567"
            )))
        );

        // Arrays check per-element bytes too.
        arena.reset();
        let array = arena
            .alloc(ArenaValue::SmallArray(Vec::new()))
            .expect("empty array");
        for index in 0..6 {
            arena.array_push(array, index).expect("within byte budget");
        }
        assert_eq!(arena.bytes_used(), 64);
        assert_eq!(
            arena.array_push(array, 6),
            Err(ArenaError::ByteLimitExceeded)
        );
        assert_eq!(arena.array_len(array), Ok(6));
    }

    #[test]
    fn arena_string_and_array_length_caps_fail_closed() {
        let mut arena = HookValueArena::with_budget(ArenaBudget::new(8, 4096, 4, 8));
        assert_eq!(
            arena.alloc(ArenaValue::Component {
                text: "012345678".to_string()
            }),
            Err(ArenaError::StringTooLong)
        );
        assert_eq!(
            arena.alloc(ArenaValue::SmallArray(vec![0; 5])),
            Err(ArenaError::ArrayTooLarge)
        );
        let buf = arena
            .alloc(ArenaValue::StringBuf("01234567".to_string()))
            .expect("at the cap");
        assert_eq!(
            arena.string_buf_append(buf, "8"),
            Err(ArenaError::StringTooLong)
        );
        assert_eq!(
            arena.get(buf),
            Ok(&ArenaValue::StringBuf("01234567".to_string()))
        );

        let array = arena
            .alloc(ArenaValue::SmallArray(vec![0, 1, 2, 3]))
            .expect("array at the cap");
        assert_eq!(arena.array_push(array, 4), Err(ArenaError::ArrayTooLarge));
        assert_eq!(arena.array_len(array), Ok(4));
    }

    // -- digest -------------------------------------------------------------

    #[test]
    fn sha256_matches_nist_fips_180_4_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        // The one-shot helper and the hex renderer agree.
        assert_eq!(
            sha256_hex(b"abc"),
            megu_core::crypto::hex_encode(&sha256(b"abc"))
        );
    }

    // -- AOT cache ----------------------------------------------------------

    static NEXT_CACHE_DIR: AtomicUsize = AtomicUsize::new(0);

    fn cache_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "megu-mwc1-{}-{}-{tag}",
            std::process::id(),
            NEXT_CACHE_DIR.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create cache dir");
        dir
    }

    fn test_wasm(body: &[u8]) -> Vec<u8> {
        let mut wasm = WASM_MAGIC.to_vec();
        wasm.extend_from_slice(body);
        wasm
    }

    fn key(abi_rev: u32, method: &str) -> WasmAotCacheKey {
        WasmAotCacheKey {
            jar_sha256: sha256(b"seedprotect-1.0.0.jar"),
            class_name: "net.example.seedprotect.SeedProtectMod".to_string(),
            method_name: method.to_string(),
            method_desc: "(Lnet/neoforged/neoforge/event/level/BlockEvent$FarmlandTrampleEvent;)V"
                .to_string(),
            abi_rev,
        }
    }

    #[test]
    fn wasm_aot_cache_round_trips_a_module() {
        let dir = cache_dir("roundtrip");
        let cache = WasmAotCache::open(&dir, 1024 * 1024).expect("open");
        let entry_key = key(3, "onTrample");
        let wasm = test_wasm(b"payload-bytes");
        let imports = vec!["megu.on_event".to_string(), "megu.emit".to_string()];

        let path = cache
            .put(&entry_key, &wasm, &imports)
            .expect("put succeeds");
        assert!(path.starts_with(&dir));
        assert_eq!(path, cache.entry_path(&entry_key));
        assert!(path
            .file_name()
            .and_then(|name| name.to_str())
            .map(|name| name.ends_with(".mwc1"))
            .unwrap_or(false));

        let cached = cache
            .get(&entry_key)
            .expect("read succeeds")
            .expect("entry present");
        assert_eq!(cached.wasm, wasm);
        assert_eq!(cached.imports, imports);
        assert_eq!(cached.abi_rev, 3);
        assert_eq!(cached.jar_sha256, entry_key.jar_sha256);
        assert_eq!(cached.key_sha256, entry_key.key_sha256());
        assert_eq!(cached.payload_sha256, sha256(&wasm));
        assert!(cache.total_bytes().expect("total") >= wasm.len() as u64);

        // A different method name is a different identity: a clean miss.
        assert_eq!(cache.get(&key(3, "other")).expect("miss"), None);

        // Invalidate only removes the entry it names.
        cache.invalidate_corrupt(&entry_key).expect("invalidate");
        assert_eq!(cache.get(&entry_key).expect("miss"), None);
        assert!(!cache.invalidate_corrupt(&entry_key).expect("already gone"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn wasm_aot_cache_rejects_corruption_and_never_returns_wasm() {
        let dir = cache_dir("corrupt");
        let cache = WasmAotCache::open(&dir, 1024 * 1024).expect("open");
        let entry_key = key(3, "onTrample");
        let wasm = test_wasm(b"payload-bytes");
        let path = cache.put(&entry_key, &wasm, &[]).expect("put succeeds");
        let good = fs::read(&path).expect("read entry");

        // Bit flip inside the payload: hash mismatch is loud.
        let mut bit_flipped = good.clone();
        let last = bit_flipped.len() - 1;
        bit_flipped[last] ^= 0xFF;
        fs::write(&path, &bit_flipped).expect("write corruption");
        assert_eq!(cache.get(&entry_key), Err(CacheError::CorruptEntry));
        cache
            .invalidate_corrupt(&entry_key)
            .expect("cleanup corrupt entry");

        // Truncation is loud too.
        fs::write(&path, &good[..MWC1_HEADER_LEN + 2]).expect("write truncation");
        assert_eq!(cache.get(&entry_key), Err(CacheError::CorruptEntry));

        // So is a wrong magic and trailing bytes.
        let mut wrong_magic = good.clone();
        wrong_magic[0] = b'X';
        fs::write(&path, &wrong_magic).expect("write wrong magic");
        assert_eq!(cache.get(&entry_key), Err(CacheError::CorruptEntry));

        let mut extra = good.clone();
        extra.push(0);
        fs::write(&path, &extra).expect("write trailing bytes");
        assert_eq!(cache.get(&entry_key), Err(CacheError::CorruptEntry));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn wasm_aot_cache_misses_on_abi_revision_bump() {
        let dir = cache_dir("abi");
        let cache = WasmAotCache::open(&dir, 1024 * 1024).expect("open");
        let old = key(3, "onTrample");
        let new = key(4, "onTrample");
        let wasm = test_wasm(b"v3-module");
        let path = cache.put(&old, &wasm, &[]).expect("put succeeds");

        // Simulate an ABI bump that leaves the old artifact behind under the
        // new identity's name: the header gate must turn it into a miss, and
        // the caller then re-lifts and overwrites.
        fs::copy(&path, cache.entry_path(&new)).expect("copy old entry");
        assert_eq!(cache.get(&new).expect("abi miss"), None);
        cache
            .put(&new, &test_wasm(b"v4-module"), &[])
            .expect("overwrite with new abi");
        let cached = cache.get(&new).expect("hit").expect("present");
        assert_eq!(cached.abi_rev, 4);
        assert_eq!(cached.wasm, test_wasm(b"v4-module"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn wasm_aot_cache_rejects_non_wasm_and_oversized_payloads() {
        let dir = cache_dir("invalid");
        let cache = WasmAotCache::open(&dir, 8 * 1024 * 1024).expect("open");
        let entry_key = key(1, "onTrample");

        assert_eq!(
            cache.put(&entry_key, b"not-a-wasm-module", &[]),
            Err(CacheError::InvalidWasm)
        );
        assert_eq!(
            cache.put(&entry_key, &wasm_like(b"", 1), &[]),
            Err(CacheError::InvalidWasm)
        );
        assert_eq!(cache.total_bytes().expect("total"), 0);

        let too_many: Vec<String> = (0..=MAX_REQUIRED_IMPORTS)
            .map(|index| format!("megu.import_{index}"))
            .collect();
        assert_eq!(
            cache.put(&entry_key, &test_wasm(b"x"), &too_many),
            Err(CacheError::TooManyImports)
        );
        assert_eq!(
            cache.put(&entry_key, &test_wasm(b"x"), &["".to_string()]),
            Err(CacheError::InvalidImportName)
        );
        // A WASM-prefixed payload above the per-entry cap is rejected on size.
        let mut oversized = WASM_MAGIC.to_vec();
        oversized.resize(MAX_WASM_BYTES + 1, 0);
        assert_eq!(
            cache.put(&entry_key, &oversized, &[]),
            Err(CacheError::WasmTooLarge)
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// A payload with a chosen magic prefix length and total length.
    fn wasm_like(body: &[u8], magic_bytes: usize) -> Vec<u8> {
        let mut out = vec![0u8; magic_bytes];
        out.extend_from_slice(body);
        out
    }

    #[test]
    fn wasm_aot_cache_evicts_oldest_entries_under_disk_budget() {
        let dir = cache_dir("evict");
        let budget = 1024u64;
        let cache = WasmAotCache::open(&dir, budget).expect("open");
        let body = vec![b'w'; 180];
        let wasm = test_wasm(&body);

        let mut keys = Vec::new();
        for index in 0..6 {
            let entry_key = key(1, &format!("handler_{index}"));
            cache.put(&entry_key, &wasm, &[]).expect("put");
            // Distinct mtimes drive deterministic oldest-first eviction.
            std::thread::sleep(std::time::Duration::from_millis(15));
            keys.push(entry_key);
        }

        assert!(cache.total_bytes().expect("total") <= budget);
        assert_eq!(cache.get(&keys[0]).expect("oldest"), None);
        assert!(cache.get(&keys[5]).expect("newest").is_some());

        // A single entry that cannot fit the budget is refused up front.
        let tiny_dir = cache_dir("tiny");
        let tiny = WasmAotCache::open(&tiny_dir, 16).expect("open tiny");
        assert_eq!(
            tiny.put(&keys[0], &wasm, &[]),
            Err(CacheError::BudgetExceeded)
        );
        let _ = fs::remove_dir_all(&tiny_dir);
        let _ = fs::remove_dir_all(&dir);
    }

    // -- class-file fixture builder ----------------------------------------

    struct Pool {
        entries: Vec<Vec<u8>>,
        utf8_index: BTreeMap<String, u16>,
        class_index: BTreeMap<String, u16>,
        nat_index: BTreeMap<(String, String), u16>,
        member_index: BTreeMap<(u8, String, String, String), u16>,
    }

    impl Pool {
        fn new() -> Self {
            Self {
                entries: Vec::new(),
                utf8_index: BTreeMap::new(),
                class_index: BTreeMap::new(),
                nat_index: BTreeMap::new(),
                member_index: BTreeMap::new(),
            }
        }

        fn push(&mut self, entry: Vec<u8>) -> u16 {
            self.entries.push(entry);
            self.entries.len() as u16
        }

        fn utf8(&mut self, text: &str) -> u16 {
            if let Some(&index) = self.utf8_index.get(text) {
                return index;
            }
            let mut entry = vec![1u8];
            entry.extend_from_slice(&(text.len() as u16).to_be_bytes());
            entry.extend_from_slice(text.as_bytes());
            let index = self.push(entry);
            self.utf8_index.insert(text.to_string(), index);
            index
        }

        fn class(&mut self, name: &str) -> u16 {
            if let Some(&index) = self.class_index.get(name) {
                return index;
            }
            let name_index = self.utf8(name);
            let mut entry = vec![7u8];
            entry.extend_from_slice(&name_index.to_be_bytes());
            let index = self.push(entry);
            self.class_index.insert(name.to_string(), index);
            index
        }

        fn name_and_type(&mut self, name: &str, descriptor: &str) -> u16 {
            let key = (name.to_string(), descriptor.to_string());
            if let Some(&index) = self.nat_index.get(&key) {
                return index;
            }
            let name_index = self.utf8(name);
            let descriptor_index = self.utf8(descriptor);
            let mut entry = vec![12u8];
            entry.extend_from_slice(&name_index.to_be_bytes());
            entry.extend_from_slice(&descriptor_index.to_be_bytes());
            let index = self.push(entry);
            self.nat_index.insert(key, index);
            index
        }

        fn member(&mut self, tag: u8, owner: &str, name: &str, descriptor: &str) -> u16 {
            let key = (
                tag,
                owner.to_string(),
                name.to_string(),
                descriptor.to_string(),
            );
            if let Some(&index) = self.member_index.get(&key) {
                return index;
            }
            let class_index = self.class(owner);
            let name_and_type = self.name_and_type(name, descriptor);
            let mut entry = vec![tag];
            entry.extend_from_slice(&class_index.to_be_bytes());
            entry.extend_from_slice(&name_and_type.to_be_bytes());
            let index = self.push(entry);
            self.member_index.insert(key, index);
            index
        }
    }

    struct FixtureMethod {
        access: u16,
        name: String,
        descriptor: String,
        annotations: Vec<Vec<u8>>,
        code: Option<Vec<u8>>,
        max_stack: u16,
        max_locals: u16,
    }

    struct ClassFixture {
        pool: Pool,
        this_name: String,
        super_name: String,
        class_annotations: Vec<Vec<u8>>,
        methods: Vec<FixtureMethod>,
    }

    impl ClassFixture {
        fn new(this_name: &str) -> Self {
            Self {
                pool: Pool::new(),
                this_name: this_name.to_string(),
                super_name: "java/lang/Object".to_string(),
                class_annotations: Vec::new(),
                methods: Vec::new(),
            }
        }

        fn annotation(&mut self, type_desc: &str, enum_elements: &[(&str, &str, &str)]) -> Vec<u8> {
            let type_index = self.pool.utf8(type_desc);
            let mut out = Vec::new();
            out.extend_from_slice(&type_index.to_be_bytes());
            out.extend_from_slice(&(enum_elements.len() as u16).to_be_bytes());
            for (name, enum_type, constant) in enum_elements {
                let name_index = self.pool.utf8(name);
                out.extend_from_slice(&name_index.to_be_bytes());
                out.push(b'e');
                let enum_type_index = self.pool.utf8(enum_type);
                out.extend_from_slice(&enum_type_index.to_be_bytes());
                let constant_index = self.pool.utf8(constant);
                out.extend_from_slice(&constant_index.to_be_bytes());
            }
            out
        }

        fn add_method(&mut self, method: FixtureMethod) {
            self.methods.push(method);
        }

        fn bytes(&mut self) -> Vec<u8> {
            let this_name = self.this_name.clone();
            let super_name = self.super_name.clone();
            let this_index = self.pool.class(&this_name);
            let super_index = self.pool.class(&super_name);
            let code_attr = self.pool.utf8("Code");
            let annotations_attr = self.pool.utf8("RuntimeVisibleAnnotations");

            // Resolve every method name/descriptor index *before* the pool is
            // serialized: a `CONSTANT_Utf8` added afterwards would not be in
            // the emitted pool. Annotations were already encoded (and are
            // therefore already pooled) while the fixture was built.
            let methods = std::mem::take(&mut self.methods);
            let mut resolved = Vec::with_capacity(methods.len());
            for method in &methods {
                let name_index = self.pool.utf8(&method.name);
                let descriptor_index = self.pool.utf8(&method.descriptor);
                resolved.push((name_index, descriptor_index));
            }

            let mut out = Vec::new();
            out.extend_from_slice(&[0xCA, 0xFE, 0xBA, 0xBE]);
            out.extend_from_slice(&0u16.to_be_bytes());
            out.extend_from_slice(&61u16.to_be_bytes());
            out.extend_from_slice(&((self.pool.entries.len() + 1) as u16).to_be_bytes());
            for entry in &self.pool.entries {
                out.extend_from_slice(entry);
            }
            out.extend_from_slice(&0x0021u16.to_be_bytes());
            out.extend_from_slice(&this_index.to_be_bytes());
            out.extend_from_slice(&super_index.to_be_bytes());
            out.extend_from_slice(&0u16.to_be_bytes());
            out.extend_from_slice(&0u16.to_be_bytes());

            out.extend_from_slice(&(methods.len() as u16).to_be_bytes());
            for (method, (name_index, descriptor_index)) in methods.iter().zip(&resolved) {
                out.extend_from_slice(&method.access.to_be_bytes());
                out.extend_from_slice(&name_index.to_be_bytes());
                out.extend_from_slice(&descriptor_index.to_be_bytes());
                let mut attributes = 0u16;
                if !method.annotations.is_empty() {
                    attributes += 1;
                }
                if method.code.is_some() {
                    attributes += 1;
                }
                out.extend_from_slice(&attributes.to_be_bytes());
                if !method.annotations.is_empty() {
                    let mut body = Vec::new();
                    body.extend_from_slice(&(method.annotations.len() as u16).to_be_bytes());
                    for annotation in &method.annotations {
                        body.extend_from_slice(annotation);
                    }
                    out.extend_from_slice(&annotations_attr.to_be_bytes());
                    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
                    out.extend_from_slice(&body);
                }
                if let Some(code) = &method.code {
                    let mut body = Vec::new();
                    body.extend_from_slice(&method.max_stack.to_be_bytes());
                    body.extend_from_slice(&method.max_locals.to_be_bytes());
                    body.extend_from_slice(&(code.len() as u32).to_be_bytes());
                    body.extend_from_slice(code);
                    body.extend_from_slice(&0u16.to_be_bytes());
                    body.extend_from_slice(&0u16.to_be_bytes());
                    out.extend_from_slice(&code_attr.to_be_bytes());
                    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
                    out.extend_from_slice(&body);
                }
            }
            self.methods = methods;

            let class_annotations = std::mem::take(&mut self.class_annotations);
            if class_annotations.is_empty() {
                out.extend_from_slice(&0u16.to_be_bytes());
            } else {
                let mut body = Vec::new();
                body.extend_from_slice(&(class_annotations.len() as u16).to_be_bytes());
                for annotation in &class_annotations {
                    body.extend_from_slice(annotation);
                }
                out.extend_from_slice(&1u16.to_be_bytes());
                out.extend_from_slice(&annotations_attr.to_be_bytes());
                out.extend_from_slice(&(body.len() as u32).to_be_bytes());
                out.extend_from_slice(&body);
            }
            self.class_annotations = class_annotations;
            out
        }
    }

    const TRAMPLE_DESC: &str =
        "(Lnet/neoforged/neoforge/event/level/BlockEvent$FarmlandTrampleEvent;)V";

    /// The two-line `@Mod` constructor boilerplate every NeoForge mod class
    /// carries: `super(); NeoForge.EVENT_BUS.register(this);`.
    fn bus_registering_constructor(fixture: &mut ClassFixture) -> Vec<u8> {
        let super_init = fixture.pool.member(10, "java/lang/Object", "<init>", "()V");
        let event_bus = fixture
            .pool
            .member(9, NEOFORGE_OWNER, EVENT_BUS_FIELD, EVENT_BUS_DESC);
        let register = fixture.pool.member(
            11,
            EVENT_BUS_OWNER,
            "register",
            "(Ljava/lang/Object;)Lnet/neoforged/bus/api/IEventBus;",
        );
        let mut code = vec![0x2a];
        code.extend_from_slice(&[0xb7]);
        code.extend_from_slice(&super_init.to_be_bytes());
        code.extend_from_slice(&[0xb2]);
        code.extend_from_slice(&event_bus.to_be_bytes());
        code.extend_from_slice(&[0x2a, 0xb9]);
        code.extend_from_slice(&register.to_be_bytes());
        code.extend_from_slice(&[0x01, 0x00]);
        code.extend_from_slice(&[0x57, 0xb1]);
        code
    }

    #[test]
    fn extracts_seedprotect_style_constructor_bus_registration() {
        let mut fixture = ClassFixture::new("net/example/seedprotect/SeedProtectMod");
        let mod_annotation = fixture.annotation(MOD_ANNOTATION, &[]);
        fixture.class_annotations.push(mod_annotation);
        let code = bus_registering_constructor(&mut fixture);
        fixture.add_method(FixtureMethod {
            access: 0x0001,
            name: "<init>".to_string(),
            descriptor: "()V".to_string(),
            annotations: Vec::new(),
            code: Some(code),
            max_stack: 2,
            max_locals: 1,
        });
        let subscribe = fixture.annotation(SUBSCRIBE_EVENT_ANNOTATION, &[]);
        fixture.add_method(FixtureMethod {
            access: 0x0001,
            name: "onTrample".to_string(),
            descriptor: TRAMPLE_DESC.to_string(),
            annotations: vec![subscribe],
            code: Some(vec![0xb1]),
            max_stack: 0,
            max_locals: 2,
        });
        let bytes = fixture.bytes();

        let report = extract_static_bus_subscriptions(&bytes).expect("extract");
        assert_eq!(report.class_name, "net.example.seedprotect.SeedProtectMod");
        assert!(report.is_mod_entrypoint);
        assert!(
            report.constructor_only_registers_bus,
            "reasons: {:?}",
            report.non_trivial_constructor_reasons
        );
        assert!(report.non_trivial_constructor_reasons.is_empty());
        assert!(report.non_conforming_subscribe_methods.is_empty());
        assert_eq!(
            report.subscriptions,
            vec![StaticEventSubscription {
                owner_class: "net.example.seedprotect.SeedProtectMod".to_string(),
                method_name: "onTrample".to_string(),
                method_descriptor: TRAMPLE_DESC.to_string(),
                event_class: "net.neoforged.neoforge.event.level.BlockEvent$FarmlandTrampleEvent"
                    .to_string(),
                bus: StaticBusKind::Game,
                via_constructor_register: true,
                via_bus_subscriber_annotation: false,
            }]
        );
    }

    #[test]
    fn rejects_constructor_that_does_more_than_register_the_bus() {
        let mut fixture = ClassFixture::new("net/example/seedprotect/SeedProtectMod");
        let mod_annotation = fixture.annotation(MOD_ANNOTATION, &[]);
        fixture.class_annotations.push(mod_annotation);
        let super_init = fixture.pool.member(10, "java/lang/Object", "<init>", "()V");
        let runtime = fixture.pool.member(
            10,
            "java/lang/Runtime",
            "getRuntime",
            "()Ljava/lang/Runtime;",
        );
        let mut code = vec![0x2a, 0xb7];
        code.extend_from_slice(&super_init.to_be_bytes());
        code.extend_from_slice(&[0xb8]);
        code.extend_from_slice(&runtime.to_be_bytes());
        code.push(0x57);
        code.push(0xb1);
        fixture.add_method(FixtureMethod {
            access: 0x0001,
            name: "<init>".to_string(),
            descriptor: "()V".to_string(),
            annotations: Vec::new(),
            code: Some(code),
            max_stack: 2,
            max_locals: 1,
        });
        let subscribe = fixture.annotation(SUBSCRIBE_EVENT_ANNOTATION, &[]);
        fixture.add_method(FixtureMethod {
            access: 0x0001,
            name: "onTrample".to_string(),
            descriptor: TRAMPLE_DESC.to_string(),
            annotations: vec![subscribe],
            code: Some(vec![0xb1]),
            max_stack: 0,
            max_locals: 2,
        });
        let bytes = fixture.bytes();

        let report = extract_static_bus_subscriptions(&bytes).expect("extract");
        assert!(report.is_mod_entrypoint);
        assert!(
            !report.constructor_only_registers_bus,
            "a Runtime call in the constructor must fail closed"
        );
        assert!(!report.non_trivial_constructor_reasons.is_empty());
        assert!(
            report
                .non_trivial_constructor_reasons
                .iter()
                .any(|reason| reason.contains("java/lang/Runtime")),
            "reasons: {:?}",
            report.non_trivial_constructor_reasons
        );
        assert_eq!(report.subscriptions.len(), 1);
        assert!(!report.subscriptions[0].via_constructor_register);
    }

    #[test]
    fn detects_event_bus_subscriber_mod_bus_and_injected_bus() {
        // `@EventBusSubscriber(bus = Bus.MOD)` with a trivial constructor.
        let mut fixture = ClassFixture::new("net/example/seedprotect/Listeners");
        let subscriber = fixture.annotation(
            EVENT_BUS_SUBSCRIBER_ANNOTATION,
            &[(
                "bus",
                "Lnet/neoforged/fml/common/EventBusSubscriber$Bus;",
                "MOD",
            )],
        );
        fixture.class_annotations.push(subscriber);
        let super_init = fixture.pool.member(10, "java/lang/Object", "<init>", "()V");
        let mut code = vec![0x2a, 0xb7];
        code.extend_from_slice(&super_init.to_be_bytes());
        code.push(0xb1);
        fixture.add_method(FixtureMethod {
            access: 0x0001,
            name: "<init>".to_string(),
            descriptor: "()V".to_string(),
            annotations: Vec::new(),
            code: Some(code),
            max_stack: 1,
            max_locals: 1,
        });
        let subscribe = fixture.annotation(SUBSCRIBE_EVENT_ANNOTATION, &[]);
        fixture.add_method(FixtureMethod {
            access: 0x0001,
            name: "onTrample".to_string(),
            descriptor: TRAMPLE_DESC.to_string(),
            annotations: vec![subscribe],
            code: Some(vec![0xb1]),
            max_stack: 0,
            max_locals: 2,
        });
        // A malformed `@SubscribeEvent` is observable, never silently dropped.
        let malformed = fixture.annotation(SUBSCRIBE_EVENT_ANNOTATION, &[]);
        fixture.add_method(FixtureMethod {
            access: 0x0001,
            name: "notAHandler".to_string(),
            descriptor: "(Ljava/lang/String;)I".to_string(),
            annotations: vec![malformed],
            code: Some(vec![0x03, 0xac]),
            max_stack: 1,
            max_locals: 2,
        });
        let bytes = fixture.bytes();

        let report = extract_static_bus_subscriptions(&bytes).expect("extract");
        assert!(!report.is_mod_entrypoint);
        assert!(!report.constructor_only_registers_bus);
        assert_eq!(report.subscriptions.len(), 1);
        assert_eq!(report.subscriptions[0].bus, StaticBusKind::Mod);
        assert!(!report.subscriptions[0].via_constructor_register);
        assert!(report.subscriptions[0].via_bus_subscriber_annotation);
        assert_eq!(report.non_conforming_subscribe_methods.len(), 1);

        // A `@Mod` constructor with an injected `IEventBus` parameter is the
        // mod-bus form of the same boilerplate.
        let mut injected = ClassFixture::new("net/example/seedprotect/InjectedMod");
        let mod_annotation = injected.annotation(MOD_ANNOTATION, &[]);
        injected.class_annotations.push(mod_annotation);
        let super_init = injected
            .pool
            .member(10, "java/lang/Object", "<init>", "()V");
        let register = injected.pool.member(
            11,
            EVENT_BUS_OWNER,
            "register",
            "(Ljava/lang/Object;)Lnet/neoforged/bus/api/IEventBus;",
        );
        let mut code = vec![0x2a, 0xb7];
        code.extend_from_slice(&super_init.to_be_bytes());
        code.extend_from_slice(&[0x2b, 0x2a, 0xb9]);
        code.extend_from_slice(&register.to_be_bytes());
        code.extend_from_slice(&[0x01, 0x00, 0x57, 0xb1]);
        injected.add_method(FixtureMethod {
            access: 0x0001,
            name: "<init>".to_string(),
            descriptor: format!("({})V", EVENT_BUS_DESC),
            annotations: Vec::new(),
            code: Some(code),
            max_stack: 2,
            max_locals: 2,
        });
        let subscribe = injected.annotation(SUBSCRIBE_EVENT_ANNOTATION, &[]);
        injected.add_method(FixtureMethod {
            access: 0x0001,
            name: "onTrample".to_string(),
            descriptor: TRAMPLE_DESC.to_string(),
            annotations: vec![subscribe],
            code: Some(vec![0xb1]),
            max_stack: 0,
            max_locals: 2,
        });
        let bytes = injected.bytes();
        let report = extract_static_bus_subscriptions(&bytes).expect("extract");
        assert!(
            report.constructor_only_registers_bus,
            "reasons: {:?}",
            report.non_trivial_constructor_reasons
        );
        assert_eq!(report.subscriptions.len(), 1);
        assert_eq!(report.subscriptions[0].bus, StaticBusKind::Mod);
        assert!(report.subscriptions[0].via_constructor_register);
    }

    #[test]
    fn rejects_non_class_bytes_and_unknown_static_field_reads() {
        assert_eq!(
            extract_static_bus_subscriptions(b"not a class"),
            Err(StaticBusScanError::BadMagic)
        );
        assert_eq!(
            extract_static_bus_subscriptions(&[0xCA, 0xFE, 0xBA, 0xBE, 0x00]),
            Err(StaticBusScanError::Truncated)
        );

        // A constructor reading any other static field is not boilerplate.
        let mut fixture = ClassFixture::new("net/example/seedprotect/OtherMod");
        let mod_annotation = fixture.annotation(MOD_ANNOTATION, &[]);
        fixture.class_annotations.push(mod_annotation);
        let super_init = fixture.pool.member(10, "java/lang/Object", "<init>", "()V");
        let foreign = fixture.pool.member(
            9,
            "net/example/seedprotect/Registry",
            "INSTANCE",
            "Lnet/example/seedprotect/Registry;",
        );
        let mut code = vec![0x2a, 0xb7];
        code.extend_from_slice(&super_init.to_be_bytes());
        code.push(0xb2);
        code.extend_from_slice(&foreign.to_be_bytes());
        code.extend_from_slice(&[0x57, 0xb1]);
        fixture.add_method(FixtureMethod {
            access: 0x0001,
            name: "<init>".to_string(),
            descriptor: "()V".to_string(),
            annotations: Vec::new(),
            code: Some(code),
            max_stack: 1,
            max_locals: 1,
        });
        let bytes = fixture.bytes();
        let report = extract_static_bus_subscriptions(&bytes).expect("extract");
        assert!(!report.constructor_only_registers_bus);
        assert!(
            report
                .non_trivial_constructor_reasons
                .iter()
                .any(|reason| reason.contains("net/example/seedprotect/Registry.INSTANCE")),
            "reasons: {:?}",
            report.non_trivial_constructor_reasons
        );
        assert!(report.subscriptions.is_empty());
    }
}
