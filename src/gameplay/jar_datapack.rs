// SPDX-License-Identifier: LGPL-3.0-or-later
// Extracted into `megu_server_files::jar_datapack`; re-exported here with the
// host `reload_datapacks` integration test.
pub(crate) use megu_server_files::jar_datapack::*;

#[cfg(test)]
mod jar_datapack_host_reload_tests {
    use super::*;
    use std::io::Write;

    fn zip(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, body, deflate) in entries {
            let name_bytes = name.as_bytes();
            let packed = if *deflate {
                let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
                encoder.write_all(body).unwrap();
                encoder.finish().unwrap()
            } else { body.to_vec() };
            let method = if *deflate { 8u16 } else { 0 };
            let offset = out.len();
            let crc = megu_core::hash::crc32_ieee(body);
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&[0; 4]);
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(packed.len() as u32).to_le_bytes());
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(&packed);
            central.extend_from_slice(b"PK\x01\x02");
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&method.to_le_bytes());
            central.extend_from_slice(&[0; 4]);
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&(packed.len() as u32).to_le_bytes());
            central.extend_from_slice(&(body.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            central.extend_from_slice(&[0; 8]);
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&(offset as u32).to_le_bytes());
            central.extend_from_slice(name_bytes);
        }
        let start = out.len();
        out.extend_from_slice(&central);
        let central_len = central.len();
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(central_len as u32).to_le_bytes());
        out.extend_from_slice(&(start as u32).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn fixture_entries() -> Vec<(&'static str, &'static [u8], bool)> {
        vec![
            ("data/minecraft/recipe/crafting_table.json", br#"{"type":"minecraft:crafting_shaped"}"#, true),
            ("data/minecraft/tags/item/test.json", br#"{"values":["minecraft:stone"]}"#, false),
            ("data/minecraft/loot_table/chests/simple_dungeon.json", br#"{"pools":[]}"#, true),
            ("data/minecraft/advancement/story/root.json", br#"{}"#, true),
            ("data/minecraft/dimension_type/overworld.json", br#"{"min_y":-64}"#, true),
            ("data/minecraft/worldgen/noise_settings/overworld.json", br#"{}"#, true),
            ("data/minecraft/worldgen/biome/plains.json", br#"{}"#, true),
            ("data/minecraft/tags/block/mineable/pickaxe.json", br#"{"values":[]}"#, true),
        ]
    }

    #[test]
    fn absent_directory_uses_jar_in_reload_and_existing_vanilla_directory_wins() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "megu-jar-datapack-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let base = root.join("datapacks");
        std::fs::create_dir_all(&base).unwrap();
        let mut source = fixture_entries();
        source.extend([
            (
                "data/minecraft/worldgen/noise/test.json",
                b"{}".as_slice(),
                true,
            ),
            (
                "data/minecraft/structure/test.nbt",
                b"\x1f\x8btest".as_slice(),
                true,
            ),
            (
                "data/minecraft/structures/legacy.nbt",
                b"\x1f\x8blegacy".as_slice(),
                false,
            ),
        ]);
        let archive = zip(&source);
        let jar = root.join("fallback.jar");
        std::fs::write(&jar, archive).unwrap();
        let original_dir = std::env::current_dir().unwrap();
        std::env::set_current_dir(&root).unwrap();
        std::env::set_var("MEGU_VANILLA_JAR", &jar);
        worldgen::register_vanilla_jar_resources(vanilla_jar_data_read, vanilla_jar_worldgen_files);
        assert_eq!(worldgen::Gen::dp_files("noise")["minecraft:test"], b"{}");
        assert_eq!(
            worldgen::Gen::dp_resource("structure", "minecraft:test", "nbt").unwrap(),
            b"\x1f\x8btest"
        );
        assert_eq!(
            worldgen::Gen::dp_resource("structure", "minecraft:legacy", "nbt").unwrap(),
            b"\x1f\x8blegacy"
        );
        assert_eq!(reload_datapacks(&base, None, false).unwrap(), 1);
        assert!(packs()
            .lock()
            .unwrap()
            .iter()
            .any(|p| p.name == "vanilla_jar"));
        let vanilla = base.join("vanilla");
        std::fs::create_dir_all(vanilla.join("data/minecraft/tags/item")).unwrap();
        std::fs::create_dir_all(vanilla.join("data/minecraft/dimension_type")).unwrap();
        std::fs::create_dir_all(vanilla.join("data/minecraft/worldgen/noise_settings")).unwrap();
        std::fs::create_dir_all(vanilla.join("data/minecraft/worldgen/biome")).unwrap();
        std::fs::write(
            vanilla.join("data/minecraft/dimension_type/overworld.json"),
            "{}",
        )
        .unwrap();
        std::fs::write(
            vanilla.join("data/minecraft/worldgen/noise_settings/overworld.json"),
            "{}",
        )
        .unwrap();
        std::fs::write(
            vanilla.join("data/minecraft/worldgen/biome/plains.json"),
            "{}",
        )
        .unwrap();
        std::fs::write(
            vanilla.join("pack.mcmeta"),
            r#"{"pack":{"pack_format":48,"description":"test"}}"#,
        )
        .unwrap();
        std::fs::write(
            vanilla.join("data/minecraft/tags/item/disk.json"),
            r#"{"values":["minecraft:dirt"]}"#,
        )
        .unwrap();
        assert_eq!(reload_datapacks(&base, None, false).unwrap(), 1);
        assert!(!packs()
            .lock_unpoison()
            .iter()
            .any(|p| p.name == "vanilla_jar"));
        assert!(datapack_registry()
            .lock_unpoison()
            .tags
            .get("item")
            .is_some_and(|tags| tags.contains_key("minecraft:disk")));
        assert!(worldgen::Gen::dp_files("noise").is_empty());
        assert!(worldgen::Gen::dp_resource("structure", "minecraft:test", "nbt").is_none());
        std::env::set_current_dir(original_dir).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }
}
