// SPDX-License-Identifier: LGPL-3.0-or-later
//! Natural spawn rules from the pinned 1.21.1 server
//! (59353fb40c36d304f2035d51e7d6e6baa98dc05c).
//! See `SpawnPlacements`, `Monster`, `NaturalSpawner`, and
//! `ChunkGenerator.getMobsAt`.

use megu_worldgen::block_registry::HeightmapKind;
use megu_worldgen::feature::{self, SpawnerData};
use megu_worldgen::json::{jparse, J};
use megu_worldgen::structure_transform::pinned_data_bytes;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NetherSpawnMobKind {
    ZombifiedPiglin,
    Ghast,
    MagmaCube,
    Enderman,
    Piglin,
    Hoglin,
    Skeleton,
    Strider,
    Blaze,
    WitherSkeleton,
}

impl NetherSpawnMobKind {
    pub fn from_id(id: &str) -> Option<Self> {
        Some(match id {
            "minecraft:zombified_piglin" => Self::ZombifiedPiglin,
            "minecraft:ghast" => Self::Ghast,
            "minecraft:magma_cube" => Self::MagmaCube,
            "minecraft:enderman" => Self::Enderman,
            "minecraft:piglin" => Self::Piglin,
            "minecraft:hoglin" => Self::Hoglin,
            "minecraft:skeleton" => Self::Skeleton,
            "minecraft:strider" => Self::Strider,
            "minecraft:blaze" => Self::Blaze,
            "minecraft:wither_skeleton" => Self::WitherSkeleton,
            _ => return None,
        })
    }

    /// True when `SpawnPlacements` registers this mob as `IN_LAVA` (otherwise
    /// `ON_GROUND`). Heightmap is always `MotionBlockingNoLeaves`.
    pub const fn is_in_lava(self) -> bool {
        matches!(self, Self::Strider)
    }

    pub const fn heightmap(self) -> HeightmapKind {
        HeightmapKind::MotionBlockingNoLeaves
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NetherFortressBounds {
    Structure,
    Piece,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NetherMonsterLight {
    pub block_limit: i32,
    pub spawn_limit: i32,
}

impl NetherMonsterLight {
    pub fn from_dimension_type(data: &[u8]) -> Option<Self> {
        let dimension = jparse(data)?;
        let level = |key| match dimension.get(key)? {
            J::Num(n) if (0.0..=15.0).contains(n) && n.fract() == 0.0 => Some(*n as i32),
            _ => None,
        };
        Some(Self {
            block_limit: level("monster_spawn_block_light_limit")?,
            spawn_limit: level("monster_spawn_light_level")?,
        })
    }

    pub fn allows_with(
        &self,
        block_light: impl FnOnce() -> i32,
        next_int: impl FnOnce(i32) -> i32,
        light_rule: impl FnOnce(i32, i32, i32, &mut dyn FnMut() -> i32, i32, &mut dyn FnMut() -> i32) -> bool,
    ) -> bool {
        // Monster.isDarkEnoughToSpawn still rolls for skylight in the Nether.
        // There is no skylight, time is fixed, and ConstantInt.sample consumes no RNG.
        let mut bl = Some(block_light);
        let mut read_bl = || bl.take().map_or(0, |f| f());
        let spawn_limit = self.spawn_limit;
        let mut sample_limit = || spawn_limit;
        light_rule(0, next_int(32), self.block_limit, &mut read_bl, 0, &mut sample_limit)
    }
}

/// Core 1.21.1 Nether natural-spawn rule table. Host adapters bridge their
/// `MobCategory`, `SpawnPlacementType`, `NaturalSpawnPos`, and
/// `monster_spawn_light_allows` into these methods.
pub struct NetherSpawnRulesCore {
    light: NetherMonsterLight,
    /// `nether_fortress_structure`'s `spawn_overrides.monster`, read from
    /// `worldgen/structure/fortress.json` by `structure_pipeline`. An empty slice
    /// would mean the same thing it means there: suppress the category.
    fortress_spawners: Option<&'static [SpawnerData]>,
}

impl NetherSpawnRulesCore {
    pub fn vanilla() -> Self {
        Self {
            light: pinned_data_bytes(
                "datapacks/vanilla/data/minecraft/dimension_type/the_nether.json",
            )
            .and_then(|bytes| match NetherMonsterLight::from_dimension_type(&bytes) {
                Some(light) => Some(light),
                None => {
                    eprintln!("[nether_spawn_rules] invalid pinned Nether dimension_type; using 1.21.1 defaults");
                    None
                }
            })
            // No `datapacks/` tree (or malformed pinned JSON): the pinned 1.21.1
            // file's own values - block-light limit 15, constant light level 7.
            .unwrap_or(NetherMonsterLight {
                block_limit: 15,
                spawn_limit: 7,
            }),
            fortress_spawners: fortress_spawners(),
        }
    }

    pub const fn light(&self) -> NetherMonsterLight {
        self.light
    }

    pub const fn fortress_spawners(&self) -> Option<&'static [SpawnerData]> {
        self.fortress_spawners
    }

    /// `SpawnPlacements.checkSpawnRules` for `MobSpawnType.NATURAL`, using raw
    /// `(x, y, z)` positions and host-supplied light evaluation.
    #[allow(clippy::too_many_arguments)]
    pub fn allows_raw<Q>(
        &self,
        mob: NetherSpawnMobKind,
        pos: (i32, i32, i32),
        world: &Q,
        is_peaceful: impl FnOnce(&Q) -> bool,
        block_id: impl FnOnce(&Q, (i32, i32, i32)) -> bool,
        block_light: impl FnOnce(&Q, (i32, i32, i32)) -> i32,
        is_valid_spawn: impl FnOnce(&Q, (i32, i32, i32), NetherSpawnMobKind) -> bool,
        mut is_lava: impl FnMut(&Q, (i32, i32, i32)) -> bool,
        is_air: impl FnOnce(&Q, (i32, i32, i32)) -> bool,
        next_int: impl FnOnce(i32) -> i32,
        light_allows: impl FnOnce(i32, i32, &mut dyn FnMut() -> i32, i32) -> bool,
    ) -> bool {
        let below = (pos.0, pos.1 - 1, pos.2);
        match mob {
            // ZombifiedPiglin.checkZombifiedPiglinSpawnRules
            NetherSpawnMobKind::ZombifiedPiglin => !is_peaceful(world) && !block_id(world, below),
            // Ghast.checkGhastSpawnRules
            NetherSpawnMobKind::Ghast => {
                !is_peaceful(world) && next_int(20) == 0 && is_valid_spawn(world, below, mob)
            }
            // MagmaCube.checkMagmaCubeSpawnRules
            NetherSpawnMobKind::MagmaCube => !is_peaceful(world),
            // Piglin.checkPiglinSpawnRules and Hoglin.checkHoglinSpawnRules
            NetherSpawnMobKind::Piglin | NetherSpawnMobKind::Hoglin => !block_id(world, below),
            // Monster.checkMonsterSpawnRules
            NetherSpawnMobKind::Enderman
            | NetherSpawnMobKind::Skeleton
            | NetherSpawnMobKind::WitherSkeleton => {
                if is_peaceful(world) {
                    return false;
                }
                let mut read = Some(block_light);
                let mut read_bl = || read.take().map_or(0, |f| f(world, pos));
                light_allows(
                    self.light.block_limit,
                    next_int(32),
                    &mut read_bl,
                    self.light.spawn_limit,
                ) && is_valid_spawn(world, below, mob)
            }
            // Monster.checkAnyLightMonsterSpawnRules
            NetherSpawnMobKind::Blaze => !is_peaceful(world) && is_valid_spawn(world, below, mob),
            // Strider.checkStriderSpawnRules starts one block above the candidate.
            NetherSpawnMobKind::Strider => {
                let mut above = (pos.0, pos.1 + 1, pos.2);
                while is_lava(world, above) {
                    above.1 += 1;
                }
                is_air(world, above)
            }
        }
    }

    /// Returns the Nether Fortress `monster` override when `is_monster` and
    /// either `NaturalSpawner.isInNetherFortressBounds` or piece bounds hold.
    pub fn fortress_override_at(
        &self,
        is_monster: bool,
        pos: (i32, i32, i32),
        below_is_nether_bricks: impl FnOnce((i32, i32, i32)) -> bool,
        mut in_fortress: impl FnMut((i32, i32, i32), NetherFortressBounds) -> bool,
    ) -> Option<&[SpawnerData]> {
        let below = (pos.0, pos.1 - 1, pos.2);
        if is_monster
            && ((below_is_nether_bricks(below)
                && in_fortress(pos, NetherFortressBounds::Structure))
                || in_fortress(pos, NetherFortressBounds::Piece))
        {
            return self.fortress_spawners;
        }
        None
    }
}

/// `NetherFortressStructure`'s piece-level `monster` override, from the datapack.
///
/// `FORTRESS_ENEMIES` has no separate bytecode table to port: 1.21.1 registers it as
/// `spawn_overrides.monster` in `worldgen/structure/fortress.json`, which is exactly
/// what `structure_pipeline` parses. Reading it from there keeps one copy of
/// `blaze 10 / zombified_piglin 5 / wither_skeleton 8 / skeleton 2 / magma_cube 3`
/// instead of two that can drift.
fn fortress_spawners() -> Option<&'static [SpawnerData]> {
    let list = feature::structure_spawn_override("minecraft:fortress", "monster");
    if list.is_none() {
        // Only reachable with no `worldgen/structure` data mounted at all. The reader
        // then falls back to the biome table, which is observable here and in
        // `spawners_at`'s own comment, never a quiet approximation of the fortress list.
        static WARNED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
        if WARNED.set(()).is_ok() {
            eprintln!(
                "NSPAWN worldgen/structure/fortress.json declares no `monster` spawn override; \
                 Nether Fortress spawns fall back to the biome table"
            );
        }
    }
    list
}

/// `WeightedRandomList.getRandom`, using the same subtraction as `choose_nightly_spawner`.
/// The random query implements `nextInt`, returning a value in `0..bound`.
pub fn choose_nether_spawner(
    entries: &[SpawnerData],
    next_int: impl FnOnce(i32) -> i32,
) -> Option<&SpawnerData> {
    let weight = entries.iter().try_fold(0i32, |total, entry| {
        total
            .checked_add(entry.weight)
            .filter(|_| entry.weight >= 0)
    })?;
    if weight == 0 {
        return None;
    }
    let mut roll = next_int(weight);
    entries.iter().find(|entry| {
        roll -= entry.weight;
        roll < 0
    })
}

#[cfg(test)]
mod nether_spawn_tests {
    use super::*;
    use NetherSpawnMobKind::*;

    #[cfg(megu_vanilla_data)]
    const NETHER_DIMENSION_TYPE: &[u8] =
        include_bytes!("../../datapacks/vanilla/data/minecraft/dimension_type/the_nether.json");

    const POS: (i32, i32, i32) = (6, 40, -5);

    fn light_allows(
        block_light_limit: i32,
        sky_roll: i32,
        read_block_light: &mut dyn FnMut() -> i32,
        spawn_light_limit: i32,
    ) -> bool {
        if 0 > sky_roll {
            return false;
        }
        let block_light = read_block_light();
        if block_light_limit < 15 && block_light > block_light_limit {
            return false;
        }
        block_light.max(0) <= spawn_light_limit
    }

    struct TestWorld {
        peaceful: bool,
        floor: &'static str,
        light: i32,
        valid_support: bool,
        lava_above: i32,
        above_lava: &'static str,
    }

    impl Default for TestWorld {
        fn default() -> Self {
            Self {
                peaceful: false,
                floor: "minecraft:netherrack",
                light: 0,
                valid_support: true,
                lava_above: 0,
                above_lava: "minecraft:air",
            }
        }
    }

    fn eval(
        rules: &NetherSpawnRulesCore,
        mob: NetherSpawnMobKind,
        world: &TestWorld,
        next_int: impl FnOnce(i32) -> i32,
    ) -> bool {
        rules.allows_raw(
            mob,
            POS,
            world,
            |w| w.peaceful,
            |w, p| {
                assert_eq!(p, (POS.0, 39, POS.2));
                w.floor == "minecraft:nether_wart_block"
            },
            |w, p| {
                assert_eq!(p, POS);
                w.light
            },
            |w, p, m| {
                assert_eq!(p, (POS.0, 39, POS.2));
                assert!(matches!(
                    m,
                    Ghast | Enderman | Skeleton | Blaze | WitherSkeleton
                ));
                w.valid_support
            },
            |w, p| {
                assert_eq!((p.0, p.2), (POS.0, POS.2));
                assert!(p.1 > POS.1);
                p.1 <= POS.1 + w.lava_above
            },
            |w, p| {
                assert_eq!(p, (POS.0, POS.1 + w.lava_above + 1, POS.2));
                matches!(
                    w.above_lava,
                    "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
                )
            },
            next_int,
            light_allows,
        )
    }

    fn no_roll(_: i32) -> i32 {
        panic!("spawn rule should not draw RNG")
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn nether_spawn_light_uses_pinned_constant_and_consumes_one_sky_roll() {
        let light = NetherSpawnRulesCore::vanilla().light();
        assert_eq!((light.block_limit, light.spawn_limit), (15, 7));
        let dimension = jparse(NETHER_DIMENSION_TYPE).unwrap();
        assert_eq!(dimension.get("has_skylight").unwrap().num(), 0.0);
        assert_eq!(dimension.get("fixed_time").unwrap().num(), 18000.0);
        for block_light in 0..=15 {
            let mut bounds = Vec::new();
            assert_eq!(
                light.allows_with(
                    || block_light,
                    |bound| {
                        bounds.push(bound);
                        0
                    },
                    |sky, roll, bl_lim, read_bl, sky_dark, sample_lim| {
                        if sky > roll {
                            return false;
                        }
                        let bl = read_bl();
                        if bl_lim < 15 && bl > bl_lim {
                            return false;
                        }
                        bl.max(sky - sky_dark) <= sample_lim()
                    },
                ),
                block_light <= 7
            );
            assert_eq!(bounds, [32]);
        }
    }

    #[test]
    fn nether_spawn_registered_placements() {
        for (id, in_lava) in [
            ("minecraft:strider", true),
            ("minecraft:ghast", false),
            ("minecraft:zombified_piglin", false),
            ("minecraft:magma_cube", false),
            ("minecraft:enderman", false),
            ("minecraft:piglin", false),
            ("minecraft:hoglin", false),
            ("minecraft:skeleton", false),
            ("minecraft:blaze", false),
            ("minecraft:wither_skeleton", false),
        ] {
            let mob = NetherSpawnMobKind::from_id(id).unwrap();
            assert_eq!(mob.is_in_lava(), in_lava);
            assert_eq!(mob.heightmap(), HeightmapKind::MotionBlockingNoLeaves);
        }
        assert_eq!(NetherSpawnMobKind::from_id("minecraft:creeper"), None);
    }

    #[test]
    fn nether_spawn_zombified_piglin_requires_nonpeaceful_and_nonwart_floor() {
        let rules = NetherSpawnRulesCore::vanilla();
        let mut world = TestWorld::default();
        assert!(eval(&rules, ZombifiedPiglin, &world, no_roll));
        world.floor = "minecraft:nether_wart_block";
        assert!(!eval(&rules, ZombifiedPiglin, &world, no_roll));
        world.floor = "minecraft:warped_wart_block";
        assert!(eval(&rules, ZombifiedPiglin, &world, no_roll));
        world.peaceful = true;
        assert!(!eval(&rules, ZombifiedPiglin, &world, no_roll));
    }

    #[test]
    fn nether_spawn_piglin_and_hoglin_only_check_for_nether_wart_floor() {
        let rules = NetherSpawnRulesCore::vanilla();
        let mut world = TestWorld {
            peaceful: true,
            light: 15,
            valid_support: false,
            floor: "minecraft:warped_wart_block",
            ..TestWorld::default()
        };
        for mob in [Piglin, Hoglin] {
            assert!(eval(&rules, mob, &world, no_roll));
        }
        world.floor = "minecraft:nether_wart_block";
        for mob in [Piglin, Hoglin] {
            assert!(!eval(&rules, mob, &world, no_roll));
        }
    }

    #[test]
    fn nether_spawn_ghast_requires_nonpeaceful_zero_roll_and_valid_support() {
        let rules = NetherSpawnRulesCore::vanilla();
        let mut world = TestWorld {
            light: 15,
            ..TestWorld::default()
        };
        let zero = |bound| {
            assert_eq!(bound, 20);
            0
        };
        assert!(eval(&rules, Ghast, &world, zero));
        assert!(!eval(&rules, Ghast, &world, |_| 19));
        world.valid_support = false;
        assert!(!eval(&rules, Ghast, &world, zero));
        world.peaceful = true;
        assert!(!eval(&rules, Ghast, &world, no_roll));
    }

    #[test]
    fn nether_spawn_magma_cube_only_checks_difficulty() {
        let rules = NetherSpawnRulesCore::vanilla();
        let mut world = TestWorld {
            light: 15,
            valid_support: false,
            ..TestWorld::default()
        };
        assert!(eval(&rules, MagmaCube, &world, no_roll));
        world.peaceful = true;
        assert!(!eval(&rules, MagmaCube, &world, no_roll));
    }

    #[test]
    fn nether_spawn_strider_requires_air_above_the_lava_column() {
        let rules = NetherSpawnRulesCore::vanilla();
        let mut world = TestWorld {
            peaceful: true,
            ..TestWorld::default()
        };
        assert!(eval(&rules, Strider, &world, no_roll));
        world.lava_above = 3;
        world.above_lava = "minecraft:cave_air";
        assert!(eval(&rules, Strider, &world, no_roll));
        for block in ["minecraft:netherrack", "minecraft:crimson_roots"] {
            world.above_lava = block;
            assert!(!eval(&rules, Strider, &world, no_roll));
        }
    }

    #[test]
    fn nether_spawn_monster_rules_check_difficulty_light_and_support() {
        let rules = NetherSpawnRulesCore::vanilla();
        let sky_roll = |bound| {
            assert_eq!(bound, 32);
            31
        };
        for mob in [Enderman, Skeleton, WitherSkeleton] {
            let mut world = TestWorld {
                light: 7,
                ..TestWorld::default()
            };
            assert!(eval(&rules, mob, &world, sky_roll));
            world.light = 8;
            assert!(!eval(&rules, mob, &world, sky_roll));
            world.light = 0;
            world.valid_support = false;
            assert!(!eval(&rules, mob, &world, sky_roll));
            world.valid_support = true;
            world.peaceful = true;
            assert!(!eval(&rules, mob, &world, no_roll));
        }
    }

    #[test]
    fn nether_spawn_blaze_requires_nonpeaceful_and_valid_support_at_any_light() {
        let rules = NetherSpawnRulesCore::vanilla();
        let mut world = TestWorld {
            light: 15,
            ..TestWorld::default()
        };
        assert!(eval(&rules, Blaze, &world, no_roll));
        world.peaceful = true;
        assert!(!eval(&rules, Blaze, &world, no_roll));
        world.peaceful = false;
        world.valid_support = false;
        assert!(!eval(&rules, Blaze, &world, no_roll));
    }

    #[cfg(megu_vanilla_data)]
    fn assert_spawners(entries: &[SpawnerData], expected: &[(&str, i32, i32, i32)]) {
        let actual: Vec<_> = entries
            .iter()
            .map(|e| (e.kind.as_str(), e.min_count, e.max_count, e.weight))
            .collect();
        assert_eq!(actual, expected);
        let total: i32 = expected.iter().map(|entry| entry.3).sum();
        let mut start = 0;
        for entry in entries {
            for roll in [start, start + entry.weight - 1] {
                assert_eq!(
                    choose_nether_spawner(entries, |bound| {
                        assert_eq!(bound, total);
                        roll
                    }),
                    Some(entry)
                );
            }
            start += entry.weight;
        }
    }

    #[cfg(megu_vanilla_data)]
    fn ensure_repo_root_cwd() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            if let Some(root) = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent() {
                let _ = std::env::set_current_dir(root);
            }
        });
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn nether_spawn_biome_lists_and_weighted_picks() {
        ensure_repo_root_cwd();
        type BiomeSpawnCase<'a> = (&'a str, &'a [(&'a str, i32, i32, i32)]);
        let cases: &[BiomeSpawnCase<'_>] = &[
            (
                "minecraft:nether_wastes",
                &[
                    ("minecraft:ghast", 4, 4, 50),
                    ("minecraft:zombified_piglin", 4, 4, 100),
                    ("minecraft:magma_cube", 4, 4, 2),
                    ("minecraft:enderman", 4, 4, 1),
                    ("minecraft:piglin", 4, 4, 15),
                ],
            ),
            (
                "minecraft:soul_sand_valley",
                &[
                    ("minecraft:skeleton", 5, 5, 20),
                    ("minecraft:ghast", 4, 4, 50),
                    ("minecraft:enderman", 4, 4, 1),
                ],
            ),
            (
                "minecraft:crimson_forest",
                &[
                    ("minecraft:zombified_piglin", 2, 4, 1),
                    ("minecraft:hoglin", 3, 4, 9),
                    ("minecraft:piglin", 3, 4, 5),
                ],
            ),
            (
                "minecraft:warped_forest",
                &[("minecraft:enderman", 4, 4, 1)],
            ),
            (
                "minecraft:basalt_deltas",
                &[
                    ("minecraft:ghast", 1, 1, 40),
                    ("minecraft:magma_cube", 2, 5, 100),
                ],
            ),
        ];
        let rules = NetherSpawnRulesCore::vanilla();
        for (biome, monsters) in cases {
            let monsters_at = rules
                .fortress_override_at(true, POS, |_| false, |_, _| false)
                .or_else(|| feature::spawners_for(biome, "monster"))
                .unwrap_or_default();
            assert_spawners(monsters_at, monsters);
            let creatures_at = rules
                .fortress_override_at(false, POS, |_| false, |_, _| false)
                .or_else(|| feature::spawners_for(biome, "creature"))
                .unwrap_or_default();
            assert_spawners(creatures_at, &[("minecraft:strider", 1, 2, 60)]);
        }
        let empty = rules
            .fortress_override_at(false, POS, |_| false, |_, _| false)
            .or_else(|| feature::spawners_for("minecraft:nether_wastes", "ambient"))
            .unwrap_or_default();
        assert_eq!(choose_nether_spawner(empty, no_roll), None);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn nether_spawn_fortress_monster_overrides() {
        ensure_repo_root_cwd();
        let rules = NetherSpawnRulesCore::vanilla();
        let spawners = |is_monster, category, bricks, structure, piece| {
            rules
                .fortress_override_at(
                    is_monster,
                    POS,
                    |pos| {
                        assert_eq!(pos, (POS.0, 39, POS.2));
                        bricks
                    },
                    |pos, bounds| {
                        assert_eq!(pos, POS);
                        match bounds {
                            NetherFortressBounds::Structure => structure,
                            NetherFortressBounds::Piece => piece,
                        }
                    },
                )
                .or_else(|| feature::spawners_for("minecraft:warped_forest", category))
                .unwrap_or_default()
        };
        let fortress = [
            ("minecraft:blaze", 2, 3, 10),
            ("minecraft:zombified_piglin", 4, 4, 5),
            ("minecraft:wither_skeleton", 5, 5, 8),
            ("minecraft:skeleton", 5, 5, 2),
            ("minecraft:magma_cube", 4, 4, 3),
        ];
        for (bricks, structure, piece) in
            [(true, true, true), (true, true, false), (false, true, true)]
        {
            assert_spawners(spawners(true, "monster", bricks, structure, piece), &fortress);
        }
        for (bricks, structure) in [(false, false), (true, false), (false, true)] {
            assert_spawners(
                spawners(true, "monster", bricks, structure, false),
                &[("minecraft:enderman", 4, 4, 1)],
            );
        }
        assert_spawners(
            spawners(false, "creature", true, true, true),
            &[("minecraft:strider", 1, 2, 60)],
        );
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn the_fortress_override_is_read_from_the_structure_datapack() {
        ensure_repo_root_cwd();
        let data = feature::structure_spawn_override("minecraft:fortress", "monster")
            .expect("worldgen/structure/fortress.json declares a monster spawn override");
        let rules = NetherSpawnRulesCore::vanilla();
        assert_eq!(
            rules.fortress_spawners().map(|list| list.as_ptr()),
            Some(data.as_ptr()),
            "the rules must return the parsed slice itself"
        );
        let entries = rules
            .fortress_override_at(true, POS, |_| false, |_, b| b == NetherFortressBounds::Piece)
            .unwrap_or_default();
        assert_eq!(
            entries.as_ptr(),
            data.as_ptr(),
            "`spawners_at` must answer with the datapack's own list"
        );
    }
}
