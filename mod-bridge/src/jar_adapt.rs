// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pure ZIP member scanner extracted from `src/live_mod_bridge/jar_adapt.rs`.

#[cfg(feature = "mod-suite")]
pub fn live_mod_zip_members(
    jar: &[u8],
    include: &dyn Fn(&str) -> bool,
    max_members: usize,
    max_member_bytes: usize,
    max_total_bytes: usize,
) -> Result<Vec<mod_adapter_core::loot_modifier_engine::LootDataEntry>, &'static str> {
    let index = megu_core::zip_archive::ZipSliceIndex::open_filtered(jar, |name| include(name))
        .map_err(|_| "invalid zip archive")?;
    let mut decoded_total = 0usize;
    let mut entries = Vec::new();
    for meta in index.entries() {
        if meta.archive_id != 0 {
            continue;
        }
        if entries.len() >= max_members || meta.uncompressed_size > max_member_bytes as u64 {
            return Err("loot member count or size bound exceeded");
        }
        let decoded = index
            .read_entry(&meta.name, max_member_bytes)
            .map_err(|_| "invalid loot zip member")?;
        decoded_total = decoded_total
            .checked_add(decoded.len())
            .ok_or("loot total size overflow")?;
        if decoded.len() as u64 != meta.uncompressed_size || decoded_total > max_total_bytes {
            return Err("loot expanded size mismatch or total bound exceeded");
        }
        entries.push(mod_adapter_core::loot_modifier_engine::LootDataEntry::new(
            meta.name.clone(),
            decoded,
        ));
    }
    Ok(entries)
}
