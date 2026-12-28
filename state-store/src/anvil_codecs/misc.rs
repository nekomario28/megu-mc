// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pure player-slot, UUID, path-safety and playerdata file helpers.
//! Self-contained over `std` only.

use super::region::anvil_atomic_write;

pub fn anvil_safe_path_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg != "."
        && seg != ".."
        && seg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// The region subdirectory a custom dimension exports to, relative to the
/// world root: vanilla 1.21.1 stores non-`DIM±1` dimensions under
/// `dimensions/<namespace>/<path>/region`.
pub fn anvil_custom_dim_region_dir(key: &str) -> Option<String> {
    let (ns, path) = key.split_once(':')?;
    if !anvil_safe_path_segment(ns) {
        return None;
    }
    let mut rel = String::with_capacity(key.len() + "dimensions//region".len());
    rel.push_str("dimensions/");
    rel.push_str(ns);
    rel.push('/');
    for seg in path.split('/') {
        if !anvil_safe_path_segment(seg) {
            return None;
        }
        rel.push_str(seg);
        rel.push('/');
    }
    rel.push_str("region");
    Some(rel)
}

/// The region subdirectory a dimension exports to, relative to the world root.
/// Vanilla dimensions keep their historical paths; a registered custom
/// dimension maps onto the vanilla `dimensions/<namespace>/<path>/region`
/// layout. `None` only for an unregistered slot or a key that fails path
/// sanitization.

pub fn anvil_mc_path_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg != "."
        && seg != ".."
        && seg
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-' | '.'))
}

/// Depth bound on the `dimensions/<ns>/<path>/...` walk — a real save nests
/// one segment deep; the bound keeps a pathological tree cheap to reject.
pub const ANVIL_DIM_SCAN_MAX_DEPTH: usize = 8;

/// `dimensions/<ns>/<path>/<leaf>` directories inside `world_root`, as
/// `(canonical "ns:path", leaf_dir)` pairs in canonical order. `leaf` is the
/// per-dimension directory vanilla keeps beside the region tree: `region` for the
/// chunks and `data` for the `SavedData` documents. A symlinked `dimensions` root or
/// any symlinked/invalid namespace or path segment skips that branch with a
/// diagnostic, so a crafted tree can never steer the scan outside the world or into
/// a name that fails ResourceLocation rules. A `<leaf>` directory directly under a
/// namespace (`dimensions/<ns>/<leaf>`) has no dimension path to name and is
/// ignored.
pub fn anvil_custom_dim_leaf_dirs(
    world_root: &std::path::Path,
    leaf: &str,
    errors: &mut Vec<String>,
) -> Vec<(String, std::path::PathBuf)> {
    let root = world_root.join("dimensions");
    if root
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_symlink() || !m.is_dir())
    {
        return Vec::new();
    }
    let mut found: Vec<(String, std::path::PathBuf)> = Vec::new();
    // (directory, namespace, path-so-far, depth)
    let mut stack: Vec<(std::path::PathBuf, String, String, usize)> = Vec::new();
    let mut entries: Vec<std::fs::DirEntry> = std::fs::read_dir(&root)
        .map(|read| read.flatten().collect())
        .unwrap_or_default();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if !kind.is_dir() {
            continue; // file_type() never follows: a symlinked dir fails is_dir
        }
        let Some(ns) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if anvil_mc_path_segment(&ns) {
            stack.push((entry.path(), ns, String::new(), 0));
        } else {
            errors.push(format!(
                "{}: unsafe dimension namespace segment",
                entry.path().display()
            ));
        }
    }
    while let Some((dir, ns, path, depth)) = stack.pop() {
        let mut entries: Vec<std::fs::DirEntry> = std::fs::read_dir(&dir)
            .map(|read| read.flatten().collect())
            .unwrap_or_default();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if !kind.is_dir() {
                continue;
            }
            let Some(seg) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if seg == leaf && !path.is_empty() {
                found.push((format!("{ns}:{path}"), entry.path()));
            }
            if depth + 1 >= ANVIL_DIM_SCAN_MAX_DEPTH {
                continue;
            }
            if !anvil_mc_path_segment(&seg) {
                errors.push(format!(
                    "{}: unsafe dimension path segment",
                    entry.path().display()
                ));
                continue;
            }
            let child = if path.is_empty() {
                seg
            } else {
                format!("{path}/{seg}")
            };
            stack.push((entry.path(), ns.clone(), child, depth + 1));
        }
    }
    found.sort();
    found
}

/// One JSON string literal — `level.dat` NBT values become `dimension/*.json`
/// bodies through this and `anvil_nbt_to_json_into`.

pub fn anvil_dir_has_data(dir: &std::path::Path) -> bool {
    if dir.join("level.dat").is_file() {
        return true;
    }
    let has_mca = |dir: &std::path::Path| {
        std::fs::read_dir(dir).is_ok_and(|mut entries| {
            entries.any(|e| e.is_ok_and(|e| e.path().extension().is_some_and(|x| x == "mca")))
        })
    };
    ["region", "DIM-1/region", "DIM1/region"]
        .iter()
        .any(|rel| has_mca(&dir.join(rel)))
        || {
            let mut ignored = Vec::new();
            anvil_custom_dim_leaf_dirs(dir, "region", &mut ignored)
                .iter()
                .any(|(_, region_dir)| has_mca(region_dir))
        }
}

/// `level.dat` with vanilla's own rotation: the new contents are staged as
/// `level.dat_new` (fsynced), any existing `level.dat` becomes `level.dat_old`,
/// then the staged file takes the live name. A crash at any step leaves a
/// complete file under one of the three names; a failed final rename tries to
/// put the previous file back. Returns whether a backup was rotated.

pub const PLAYER_HOTBAR_SLOT_COUNT: u8 = 9;
pub const PLAYER_MAIN_SLOT_COUNT: u8 = 27;
pub const PLAYER_ARMOR_SLOT_COUNT: u8 = 4;
pub const PLAYER_MENU_HOTBAR_BASE: i16 = 36;
pub const PLAYER_MENU_MAIN_BASE: i16 = 9;
pub const PLAYER_MENU_ARMOR_FEET: i16 = 8;
pub const PLAYER_MENU_OFFHAND: i16 = 45;
pub const PLAYER_NBT_MAIN_BASE: u8 = 9;
pub const PLAYER_NBT_ARMOR_BASE: u8 = 100;
/// Vanilla writes the offhand as signed byte -106; keeping the raw bit pattern
/// as 150 makes the checked domain conversion lossless in both signed and
/// unsigned i16 representations.
pub const PLAYER_NBT_OFFHAND_BITS: u8 = 150;
/// Bound on one `active_effects` list: no vanilla effect set comes near it, and
/// the cap keeps a hostile file from growing the decoded record without bound.
pub const ANVIL_MAX_ACTIVE_EFFECTS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PlayerArmorSlot {
    Feet,
    Legs,
    Chest,
    Head,
}

impl PlayerArmorSlot {
    pub fn index(self) -> u8 {
        match self {
            Self::Feet => 0,
            Self::Legs => 1,
            Self::Chest => 2,
            Self::Head => 3,
        }
    }

    pub fn from_index(index: u8) -> Option<Self> {
        match index {
            0 => Some(Self::Feet),
            1 => Some(Self::Legs),
            2 => Some(Self::Chest),
            3 => Some(Self::Head),
            _ => None,
        }
    }
}

/// The one canonical player-inventory identity shared by the menu and NBT
/// slot domains. Indices are semantic inventory indices: hotbar/main both
/// count upward from zero, while armor is explicitly ordered feet to head.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PlayerInventorySlot {
    Hotbar(u8),
    Main(u8),
    Armor(PlayerArmorSlot),
    Offhand,
}

/// A window-0 player inventory slot after boundary validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PlayerMenuSlot(pub PlayerInventorySlot);

/// A vanilla playerdata `Slot` byte after boundary validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PlayerNbtSlot(pub PlayerInventorySlot);

pub fn checked_slot_index(raw: i16, base: i16, count: u8) -> Option<u8> {
    u8::try_from(raw.checked_sub(base)?)
        .ok()
        .filter(|index| *index < count)
}

pub fn checked_inverse_slot_index(raw: i16, top: i16, count: u8) -> Option<u8> {
    u8::try_from(top.checked_sub(raw)?)
        .ok()
        .filter(|index| *index < count)
}

impl PlayerInventorySlot {
    pub fn from_menu_raw(raw: i16) -> Option<Self> {
        if raw == PLAYER_MENU_OFFHAND {
            return Some(Self::Offhand);
        }
        if let Some(index) =
            checked_inverse_slot_index(raw, PLAYER_MENU_ARMOR_FEET, PLAYER_ARMOR_SLOT_COUNT)
        {
            return PlayerArmorSlot::from_index(index).map(Self::Armor);
        }
        if let Some(index) =
            checked_slot_index(raw, PLAYER_MENU_HOTBAR_BASE, PLAYER_HOTBAR_SLOT_COUNT)
        {
            return Some(Self::Hotbar(index));
        }
        checked_slot_index(raw, PLAYER_MENU_MAIN_BASE, PLAYER_MAIN_SLOT_COUNT).map(Self::Main)
    }

    pub fn menu_raw(self) -> i16 {
        match self {
            Self::Hotbar(index) => PLAYER_MENU_HOTBAR_BASE + i16::from(index),
            Self::Main(index) => PLAYER_MENU_MAIN_BASE + i16::from(index),
            Self::Armor(slot) => PLAYER_MENU_ARMOR_FEET - i16::from(slot.index()),
            Self::Offhand => PLAYER_MENU_OFFHAND,
        }
    }

    pub fn from_nbt_bits(bits: u8) -> Option<Self> {
        if bits == PLAYER_NBT_OFFHAND_BITS {
            return Some(Self::Offhand);
        }
        let raw = i16::from(bits);
        if bits < PLAYER_NBT_MAIN_BASE {
            return Some(Self::Hotbar(bits));
        }
        if let Some(index) =
            checked_slot_index(raw, i16::from(PLAYER_NBT_MAIN_BASE), PLAYER_MAIN_SLOT_COUNT)
        {
            return Some(Self::Main(index));
        }
        if let Some(index) = checked_slot_index(
            raw,
            i16::from(PLAYER_NBT_ARMOR_BASE),
            PLAYER_ARMOR_SLOT_COUNT,
        ) {
            return PlayerArmorSlot::from_index(index).map(Self::Armor);
        }
        None
    }

    pub fn nbt_bits(self) -> u8 {
        match self {
            Self::Hotbar(index) => index,
            Self::Main(index) => PLAYER_NBT_MAIN_BASE + index,
            Self::Armor(slot) => PLAYER_NBT_ARMOR_BASE + slot.index(),
            Self::Offhand => PLAYER_NBT_OFFHAND_BITS,
        }
    }
}

impl PlayerMenuSlot {
    pub fn from_raw(raw: i16) -> Option<Self> {
        PlayerInventorySlot::from_menu_raw(raw).map(Self)
    }

    pub fn raw(self) -> i16 {
        self.0.menu_raw()
    }

    pub fn nbt_slot(self) -> PlayerNbtSlot {
        PlayerNbtSlot(self.0)
    }
}

impl PlayerNbtSlot {
    /// Accept both the signed byte value NBT decoding produces (-106) and the
    /// same byte's unsigned bit pattern (150); outside one byte is rejected.
    fn from_raw(raw: i16) -> Option<Self> {
        let bits = if raw >= 0 {
            u8::try_from(raw).ok()?
        } else {
            i8::try_from(raw).ok()? as u8
        };
        PlayerInventorySlot::from_nbt_bits(bits).map(Self)
    }

    fn raw(self) -> i16 {
        i16::from(self.0.nbt_bits())
    }

    pub fn menu_slot(self) -> PlayerMenuSlot {
        PlayerMenuSlot(self.0)
    }
}

/// A window-0 slot `PlayerSave` carries -> the `Slot` key vanilla writes.
pub fn playerdata_slot_to_vanilla(slot: i16) -> Option<i16> {
    PlayerMenuSlot::from_raw(slot).map(|slot| slot.nbt_slot().raw())
}

/// A `Slot` key read back from NBT -> the window-0 slot `PlayerSave` uses.
pub fn playerdata_slot_from_vanilla(slot: i16) -> Option<i16> {
    PlayerNbtSlot::from_raw(slot).map(|slot| slot.menu_slot().raw())
}


/// The lowercase dashed `<8-4-4-4-12>.dat` name vanilla gives a player file.
pub fn playerdata_file_name(uuid: &[u8; 16]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut name = String::with_capacity(40);
    for (index, byte) in uuid.iter().enumerate() {
        if matches!(index, 4 | 6 | 8 | 10) {
            name.push('-');
        }
        name.push(HEX[usize::from(byte >> 4)] as char);
        name.push(HEX[usize::from(byte & 0xF)] as char);
    }
    name.push_str(".dat");
    name
}

/// The 16 bytes a `<8-4-4-4-12>` file stem stands for: strict — exactly 36
/// chars, hyphens only in the four canonical slots, hex elsewhere — so a `..`
/// or otherwise odd name never resolves to a path the loader would touch.
pub fn playerdata_uuid_of(stem: &str) -> Option<[u8; 16]> {
    let b = stem.as_bytes();
    if b.len() != 36 {
        return None;
    }
    let mut uuid = [0u8; 16];
    let mut nibble = true;
    let mut out = 0usize;
    for (index, &c) in b.iter().enumerate() {
        if matches!(index, 8 | 13 | 18 | 23) {
            if c != b'-' {
                return None;
            }
            continue;
        }
        let digit = match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            b'A'..=b'F' => c - b'A' + 10,
            _ => return None,
        };
        if nibble {
            uuid[out] = digit << 4;
        } else {
            uuid[out] |= digit;
            out += 1;
        }
        nibble = !nibble;
    }
    Some(uuid)
}

/// `Tag::Float`/`Tag::Double` hold raw bits; this is the same coercion the
/// `anvil_f*` key accessors apply, for list elements.

pub fn uuid_to_int_array(uuid: &[u8; 16]) -> Vec<i32> {
    (0..4)
        .map(|i| {
            i32::from_be_bytes([
                uuid[4 * i],
                uuid[4 * i + 1],
                uuid[4 * i + 2],
                uuid[4 * i + 3],
            ])
        })
        .collect()
}

pub fn uuid_from_int_array(values: &[i32]) -> Option<[u8; 16]> {
    if values.len() != 4 {
        return None;
    }
    let mut uuid = [0u8; 16];
    for (i, v) in values.iter().enumerate() {
        uuid[4 * i..4 * i + 4].copy_from_slice(&v.to_be_bytes());
    }
    Some(uuid)
}

/// Read one player file's NBT back into a `PlayerSave`. Required fields that
/// are missing or misshapen abort the file; vanilla extras the record does not
// model are ignored.

pub const PLAYERDATA_BACKUP_SUFFIX: &str = "_old";
pub const PLAYERDATA_CORRUPT_SUFFIX: &str = ".corrupt";
/// Bound on the quarantine suffix search; a directory that already holds this
/// many copies of one player's rejects is not a state worth renaming into.
pub const PLAYERDATA_CORRUPT_ATTEMPTS: u32 = 256;

/// `<uuid>.dat` -> `<uuid>.dat_old`.
pub fn playerdata_backup_path(path: &std::path::Path) -> std::path::PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(PLAYERDATA_BACKUP_SUFFIX);
    std::path::PathBuf::from(name)
}

/// The file name one generation of a player's record carries, for diagnostics.
pub fn playerdata_generation_name(uuid: &[u8; 16], backup: bool) -> String {
    let live = playerdata_file_name(uuid);
    if backup {
        format!("{live}{PLAYERDATA_BACKUP_SUFFIX}")
    } else {
        live
    }
}

/// Move one unparseable playerdata file aside instead of dropping it: the bytes
/// are the only evidence of what went wrong, and leaving them under the live
/// name would let the next save rotate the bad file over a good `.dat_old`.
pub fn playerdata_quarantine(path: &std::path::Path) -> Result<std::path::PathBuf, String> {
    for attempt in 0..PLAYERDATA_CORRUPT_ATTEMPTS {
        let mut name = path.as_os_str().to_owned();
        name.push(PLAYERDATA_CORRUPT_SUFFIX);
        if attempt > 0 {
            name.push(format!(".{attempt}"));
        }
        let target = std::path::PathBuf::from(name);
        if target.exists() {
            continue;
        }
        std::fs::rename(path, &target).map_err(|e| {
            format!(
                "cannot quarantine {} as {}: {e}",
                path.display(),
                target.display()
            )
        })?;
        return Ok(target);
    }
    Err(format!(
        "cannot quarantine {}: every {PLAYERDATA_CORRUPT_SUFFIX} name is taken",
        path.display()
    ))
}

/// Write one player's `.dat` with the rotation `write_level_dat_rotating` gives
/// `level.dat`: the new bytes are staged as `<uuid>.dat.tmp` (fsynced), an
/// existing `<uuid>.dat` becomes `<uuid>.dat_old`, then the staged file takes
/// the live name. A crash at any step leaves a complete file under one of the
/// three names, and a failed final rename puts the rotated file back rather than
/// leaving the player with nothing.

pub fn playerdata_write_rotating(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    if !path.exists() {
        return anvil_atomic_write(path, bytes);
    }
    let backup = playerdata_backup_path(path);
    std::fs::rename(path, &backup).map_err(|e| {
        format!(
            "cannot rotate {} to {}: {e}",
            path.display(),
            backup.display()
        )
    })?;
    match anvil_atomic_write(path, bytes) {
        Ok(()) => Ok(()),
        Err(e) => {
            let rollback = std::fs::rename(&backup, path).err();
            match rollback {
                None => Err(e),
                Some(rollback) => {
                    let message = format!(
                        "{e}; rollback of {} to {} failed too: {rollback}",
                        backup.display(),
                        path.display()
                    );
                    eprintln!("anvil: {message}");
                    Err(message)
                }
            }
        }
    }
}

/// Every record a save should write: the persisted `saved_players` snapshots
/// with each *online* player's live state merged over its own stale snapshot.
///
/// `saved_players` only receives a live capture on disconnect (`save_live_player_snapshot`),
/// so a save that read it alone wrote whatever the player looked like when they
/// last left — a `/save-all` during play persisted a position, health, food,
/// inventory and XP the player had already outgrown. Vanilla's

pub fn anvil_in_chunk(cx: i32, cz: i32, x: i32, z: i32) -> bool {
    x >> 4 == cx && z >> 4 == cz
}


/// Stage `bytes` as `<path>_new`, rotate an existing `<path>` to `<path>_old`,
/// and rename the staged file over `<path>` with rollback on failure.
pub fn write_bytes_rotating(path: &std::path::Path, bytes: &[u8]) -> Result<bool, String> {
    let mut new_name = path.as_os_str().to_owned();
    new_name.push("_new");
    let staged = std::path::PathBuf::from(new_name);
    {
        let mut f = std::fs::File::create(&staged)
            .map_err(|e| format!("cannot create {}: {e}", staged.display()))?;
        if let Err(e) = std::io::Write::write_all(&mut f, bytes).and_then(|_| f.sync_all()) {
            drop(f);
            super::region::anvil_discard_staged(&staged);
            return Err(format!("cannot write {}: {e}", staged.display()));
        }
    }
    let mut old_name = path.as_os_str().to_owned();
    old_name.push("_old");
    let backup = std::path::PathBuf::from(old_name);
    let mut rotated = false;
    if path.exists() {
        std::fs::rename(path, &backup).map_err(|e| {
            super::region::anvil_discard_staged(&staged);
            format!(
                "cannot rotate {} to {}: {e}",
                path.display(),
                backup.display()
            )
        })?;
        rotated = true;
    }
    match std::fs::rename(&staged, path) {
        Ok(()) => {
            super::region::anvil_sync_parent_dir_core(path);
            Ok(rotated)
        }
        Err(e) => {
            super::region::anvil_discard_staged(&staged);
            let rollback = if rotated {
                std::fs::rename(&backup, path).err()
            } else {
                None
            };
            if let Some(rollback) = rollback {
                let message = format!(
                    "cannot rename {} over {}: {e}; rollback of {} failed too: {rollback}",
                    staged.display(),
                    path.display(),
                    backup.display()
                );
                eprintln!("anvil: {message}");
                return Err(message);
            }
            Err(format!(
                "cannot rename {} over {}: {e}",
                staged.display(),
                path.display()
            ))
        }
    }
}

/// Read the `playerdata/` directory into the live and previous generations per UUID.
pub fn playerdata_candidates(
    world_dir: &std::path::Path,
) -> Result<
    Vec<(
        [u8; 16],
        Option<std::path::PathBuf>,
        Option<std::path::PathBuf>,
    )>,
    String,
> {
    let dir = world_dir.join("playerdata");
    if dir
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_symlink())
    {
        return Err(format!(
            "{} is a symlink; refusing to load playerdata from it",
            dir.display()
        ));
    }
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut entries: Vec<_> = std::fs::read_dir(&dir)
        .map_err(|e| format!("cannot list {}: {e}", dir.display()))?
        .collect::<Result<_, _>>()
        .map_err(|e| format!("cannot list {}: {e}", dir.display()))?;
    entries.sort_by_key(|e| e.file_name());
    let mut live: std::collections::BTreeMap<[u8; 16], std::path::PathBuf> = Default::default();
    let mut previous: std::collections::BTreeMap<[u8; 16], std::path::PathBuf> =
        Default::default();
    for entry in entries {
        let file_type = entry
            .file_type()
            .map_err(|e| format!("cannot stat {}: {e}", entry.path().display()))?;
        if file_type.is_symlink() {
            eprintln!(
                "[spine] {} is a symlink; skipping it",
                entry.path().display()
            );
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if let Some(stem) = name.strip_suffix(".dat") {
            let Some(uuid) = playerdata_uuid_of(stem) else {
                eprintln!("[spine] skipping malformed playerdata name {name}");
                continue;
            };
            live.insert(uuid, entry.path());
        } else if let Some(stem) = name.strip_suffix(PLAYERDATA_BACKUP_SUFFIX) {
            let Some(stem) = stem.strip_suffix(".dat") else {
                continue;
            };
            if let Some(uuid) = playerdata_uuid_of(stem) {
                previous.insert(uuid, entry.path());
            }
        }
    }
    let candidates: std::collections::BTreeSet<[u8; 16]> =
        live.keys().chain(previous.keys()).copied().collect();
    Ok(candidates
        .into_iter()
        .map(|uuid| (uuid, live.get(&uuid).cloned(), previous.get(&uuid).cloned()))
        .collect())
}

/// Write one player's `.dat` bytes with symlink refusal and rotation.
pub fn write_player_bytes(
    world_dir: &std::path::Path,
    uuid: &[u8; 16],
    bytes: &[u8],
) -> Result<(), String> {
    let dir = world_dir.join("playerdata");
    if dir
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_symlink())
    {
        return Err(format!(
            "{} is a symlink; refusing to write playerdata into it",
            dir.display()
        ));
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    playerdata_write_rotating(&dir.join(playerdata_file_name(uuid)), bytes)
}

#[cfg(test)]
mod anvil_slot_conversion_tests {
    use super::*;

    fn all_player_inventory_slots() -> Vec<PlayerInventorySlot> {
        (0..PLAYER_HOTBAR_SLOT_COUNT)
            .map(PlayerInventorySlot::Hotbar)
            .chain((0..PLAYER_MAIN_SLOT_COUNT).map(PlayerInventorySlot::Main))
            .chain(
                [
                    PlayerArmorSlot::Feet,
                    PlayerArmorSlot::Legs,
                    PlayerArmorSlot::Chest,
                    PlayerArmorSlot::Head,
                ]
                .into_iter()
                .map(PlayerInventorySlot::Armor),
            )
            .chain(std::iter::once(PlayerInventorySlot::Offhand))
            .collect()
    }

    #[test]
    fn anvil_slot_nbt_slot_roundtrip_covers_all_41_player_slots() {
        let slots = all_player_inventory_slots();
        assert_eq!(slots.len(), 41);
        let mut menu_raws = std::collections::HashSet::new();
        let mut nbt_raws = std::collections::HashSet::new();
        for inventory_slot in slots {
            let menu = PlayerMenuSlot(inventory_slot);
            let nbt = menu.nbt_slot();
            assert!(menu_raws.insert(menu.raw()), "duplicate menu slot");
            assert!(nbt_raws.insert(nbt.raw()), "duplicate NBT slot");
            assert_eq!(nbt.menu_slot(), menu);
            assert_eq!(PlayerMenuSlot::from_raw(menu.raw()), Some(menu));
            assert_eq!(PlayerNbtSlot::from_raw(nbt.raw()), Some(nbt));
            assert_eq!(
                playerdata_slot_from_vanilla(playerdata_slot_to_vanilla(menu.raw()).unwrap()),
                Some(menu.raw())
            );

            // The NBT codec exposes `Slot` as a signed byte. The offhand's
            // unsigned 150 bit pattern must decode identically as -106.
            let signed_raw = if nbt.raw() > i16::from(i8::MAX) {
                i16::from(nbt.raw() as u8 as i8)
            } else {
                nbt.raw()
            };
            assert_eq!(playerdata_slot_from_vanilla(signed_raw), Some(menu.raw()));
        }
    }

    #[test]
    fn anvil_slot_domain_mapping_matches_vanilla_coordinates() {
        for (menu, nbt) in [
            (36, 0),
            (44, 8),
            (9, 9),
            (35, 35),
            (8, 100),
            (7, 101),
            (6, 102),
            (5, 103),
            (45, 150),
        ] {
            assert_eq!(playerdata_slot_to_vanilla(menu), Some(nbt), "menu {menu}");
            assert_eq!(playerdata_slot_from_vanilla(nbt), Some(menu), "nbt {nbt}");
        }
        assert_eq!(playerdata_slot_from_vanilla(-106), Some(45));
    }

    #[test]
    fn anvil_slot_nbt_slot_rejects_out_of_range_values() {
        for menu in [i16::MIN, -1, 0, 4, 46, 100, i16::MAX] {
            assert_eq!(playerdata_slot_to_vanilla(menu), None, "menu {menu}");
            assert_eq!(PlayerMenuSlot::from_raw(menu), None, "menu {menu}");
        }
        for nbt in [
            i16::MIN,
            -107,
            -105,
            -1,
            36,
            99,
            104,
            149,
            151,
            255,
            256,
            i16::MAX,
        ] {
            assert_eq!(playerdata_slot_from_vanilla(nbt), None, "nbt {nbt}");
            assert_eq!(PlayerNbtSlot::from_raw(nbt), None, "nbt {nbt}");
        }
    }
}

/// A window-0 slot map re-keyed to the `Slot` keys vanilla writes.
pub fn playerdata_slots_to_vanilla<T: Clone, S: std::hash::BuildHasher + Default>(
    slots: &std::collections::HashMap<i16, T, S>,
) -> std::collections::HashMap<i16, T, S> {
    slots
        .iter()
        .filter_map(|(&slot, stack)| {
            playerdata_slot_to_vanilla(slot).map(|key| (key, stack.clone()))
        })
        .collect()
}

/// A vanilla `Slot`-keyed map re-keyed to window-0 player inventory slots.
pub fn playerdata_slots_from_vanilla<T, S: std::hash::BuildHasher + Default>(
    slots: std::collections::HashMap<i16, T, S>,
) -> std::collections::HashMap<i16, T, S> {
    slots
        .into_iter()
        .filter_map(|(slot, stack)| playerdata_slot_from_vanilla(slot).map(|key| (key, stack)))
        .collect()
}
