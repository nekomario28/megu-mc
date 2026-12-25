// SPDX-License-Identifier: LGPL-3.0-or-later

#[cfg(test)]
mod spawn_info_dim_tests {
    use super::*;

    /// The four single-byte flags after the seed: gamemode, previous gamemode,
    /// isDebug, isFlat.
    fn flag_bytes(info: &[u8]) -> [u8; 4] {
        let mut b = info;
        let _dim_type = read_varint(&mut b);
        let name_len = read_varint(&mut b).expect("dimension name length") as usize;
        b = &b[name_len..];
        b = &b[8..]; // seed
        [b[0], b[1], b[2], b[3]]
    }

    /// Vanilla sends `BiomeManager.obfuscateSeed(seed)`; the live 1.21.1 server
    /// answers 293737985876514017 for level seed 12345.
    #[test]
    fn spawn_info_carries_the_obfuscated_level_seed() {
        let _world = crate::world_guard();
        let prev = WORLD_SEED.swap(12345, Ordering::Relaxed);
        let info = spawn_info_dim(DimId::Overworld, 0);
        WORLD_SEED.store(prev, Ordering::Relaxed);
        let mut b = &info[..];
        let _dim_type = read_varint(&mut b);
        let name_len = read_varint(&mut b).expect("dimension name length") as usize;
        b = &b[name_len..];
        let hashed = i64::from_be_bytes(b[..8].try_into().expect("seed bytes"));
        assert_eq!(hashed, 293737985876514017);
    }

    #[test]
    fn spawn_info_is_flat_only_for_flat_generators() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        for dim in DimId::all_registered() {
            assert_eq!(
                flag_bytes(&spawn_info_dim(dim, 0)),
                [0, 255, 0, 0],
                "{dim:?}: normal worlds must not claim isFlat"
            );
        }
    }

    /// `CommonPlayerSpawnInfo.isFlat` is the level-data flag
    /// (`WorldData.isFlatWorld`), so a `minecraft:flat` overworld preset flips
    /// it for every dimension's spawn info — the byte the official server sent
    /// `true` for in the `level-type=minecraft\:flat` evidence.
    #[test]
    fn spawn_info_is_flat_follows_the_overworld_preset() {
        let _world = crate::world_guard();
        let gen = worldgen::OverworldGenerator::Flat(worldgen::FlatOverworld {
            layers: vec![(1, 4)],
            layer_blocks: vec!["minecraft:bedrock".to_string()],
            biome: "minecraft:plains".to_string(),
            biome_id: 0,
            lakes: false,
            features: false,
            structure_overrides: vec![],
        });
        assert!(worldgen::init_overworld(1, crate::name_to_state, gen));
        for dim in DimId::all_registered() {
            assert_eq!(
                flag_bytes(&spawn_info_dim(dim, 0)),
                [0, 255, 0, 1],
                "{dim:?}: a flat overworld reports isFlat on every dimension"
            );
        }
        worldgen::reset_dimension_registry();
    }
}
