// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pure `level.dat` `Data` compound builder and `WorldGenSettings` dimension tree.

use super::nbt::{
    anvil_gamerule_string, codec_nbt_f32, codec_nbt_f64, codec_nbt_i32, codec_nbt_i64,
    codec_nbt_i8, codec_nbt_obj, codec_nbt_put, codec_nbt_s, codec_nbt_str, codec_nbt_str_of,
    AnvilSchemaVersion, CodecNbt, ANVIL_LEVEL_VERSION,
};
use megu_core::nbt::NbtString as CodecNbtString;
use std::collections::BTreeMap;

/// Live world snapshot inputs used to assemble one `level.dat` `Data` compound.
pub struct LevelDatInput {
    pub level_name: String,
    pub data_version: i32,
    pub spawn: (f64, f64, f64, f32),
    pub border_center_x: f64,
    pub border_center_z: f64,
    pub border_size: f64,
    pub border_lerp_target: f64,
    pub border_lerp_ticks: i64,
    pub border_warning_blocks: f64,
    pub border_warning_time: f64,
    pub border_damage_per_block: f64,
    pub border_safe_zone: f64,
    pub raining: u64,
    pub thundering: u64,
    pub seed: i64,
    pub day_time: i64,
    pub world_age: i64,
    pub difficulty: u8,
    pub difficulty_locked: bool,
    pub game_mode: u8,
    pub allow_commands: bool,
    pub hardcore: bool,
    pub clear_weather_time: i32,
    pub gamerules: CodecNbt,
    pub dimensions: CodecNbt,
    pub preserved: BTreeMap<CodecNbtString, CodecNbt>,
}

/// Snapshot the live world state into a `Data` compound.
pub fn anvil_level_data_from_state(input: &LevelDatInput) -> CodecNbt {
    let schema = AnvilSchemaVersion::from_data_version(input.data_version);
    let mut data = BTreeMap::new();
    let mut put = |key: &str, value: CodecNbt| codec_nbt_put(&mut data, key, value);
    put("DataVersion", CodecNbt::Int(schema.data_version()));
    put("version", CodecNbt::Int(ANVIL_LEVEL_VERSION));
    put(
        "Version",
        codec_nbt_obj(&[
            ("Id", CodecNbt::Int(schema.data_version())),
            ("Name", codec_nbt_s(schema.release_name())),
            ("Series", codec_nbt_s("main")),
            ("Snapshot", CodecNbt::Byte(0)),
        ]),
    );
    put("LevelName", codec_nbt_s(&input.level_name));
    put(
        "WorldGenSettings",
        codec_nbt_obj(&[
            ("seed", CodecNbt::Long(input.seed)),
            ("generate_features", CodecNbt::Byte(1)),
            ("bonus_chest", CodecNbt::Byte(0)),
            ("dimensions", input.dimensions.clone()),
        ]),
    );
    put("SpawnX", CodecNbt::Int(input.spawn.0.floor() as i32));
    put("SpawnY", CodecNbt::Int(input.spawn.1.floor() as i32));
    put("SpawnZ", CodecNbt::Int(input.spawn.2.floor() as i32));
    put("SpawnAngle", CodecNbt::Float(input.spawn.3.to_bits()));
    put("Time", CodecNbt::Long(input.world_age));
    put("DayTime", CodecNbt::Long(input.day_time));
    put(
        "Difficulty",
        CodecNbt::Byte(input.difficulty.min(3) as i8),
    );
    put(
        "DifficultyLocked",
        CodecNbt::Byte(i8::from(input.difficulty_locked)),
    );
    put("GameType", CodecNbt::Int(i32::from(input.game_mode)));
    put(
        "allowCommands",
        CodecNbt::Byte(i8::from(input.allow_commands)),
    );
    put("hardcore", CodecNbt::Byte(i8::from(input.hardcore)));
    put("raining", CodecNbt::Byte((input.raining > 0) as i8));
    put(
        "rainTime",
        CodecNbt::Int(input.raining.min(i32::MAX as u64) as i32),
    );
    put("thundering", CodecNbt::Byte((input.thundering > 0) as i8));
    put(
        "thunderTime",
        CodecNbt::Int(input.thundering.min(i32::MAX as u64) as i32),
    );
    put("clearWeatherTime", CodecNbt::Int(input.clear_weather_time));
    put(
        "BorderCenterX",
        CodecNbt::Double(input.border_center_x.to_bits()),
    );
    put(
        "BorderCenterZ",
        CodecNbt::Double(input.border_center_z.to_bits()),
    );
    put(
        "BorderSize",
        CodecNbt::Double(input.border_size.to_bits()),
    );
    put(
        "BorderSizeLerpTarget",
        CodecNbt::Double(input.border_lerp_target.to_bits()),
    );
    put(
        "BorderSizeLerpTime",
        CodecNbt::Long(input.border_lerp_ticks),
    );
    put(
        "BorderWarningBlocks",
        CodecNbt::Double(input.border_warning_blocks.to_bits()),
    );
    put(
        "BorderWarningTime",
        CodecNbt::Double(input.border_warning_time.to_bits()),
    );
    put(
        "BorderDamagePerBlock",
        CodecNbt::Double(input.border_damage_per_block.to_bits()),
    );
    put(
        "BorderSafeZone",
        CodecNbt::Double(input.border_safe_zone.to_bits()),
    );
    put("GameRules", input.gamerules.clone());
    for (key, value) in &input.preserved {
        data.entry(key.clone()).or_insert_with(|| value.clone());
    }
    CodecNbt::Compound(data)
}

/// The three vanilla dimensions plus every registered custom dimension.
pub fn anvil_level_dimensions_core(
    overworld_generator: Option<CodecNbt>,
    custom: Vec<(String, CodecNbt, CodecNbt)>,
) -> CodecNbt {
    let noise = |settings: &str, biome_source: CodecNbt| {
        codec_nbt_obj(&[
            ("type", codec_nbt_s("minecraft:noise")),
            ("settings", codec_nbt_s(settings)),
            ("biome_source", biome_source),
        ])
    };
    let multi_noise = |preset: &str| {
        codec_nbt_obj(&[
            ("type", codec_nbt_s("minecraft:multi_noise")),
            ("preset", codec_nbt_s(preset)),
        ])
    };
    let overworld_generator = overworld_generator.unwrap_or_else(|| {
        noise(
            "minecraft:overworld",
            multi_noise("minecraft:overworld"),
        )
    });
    let mut dims = codec_nbt_obj(&[
        (
            "minecraft:overworld",
            codec_nbt_obj(&[
                ("type", codec_nbt_s("minecraft:overworld")),
                ("generator", overworld_generator),
            ]),
        ),
        (
            "minecraft:the_nether",
            codec_nbt_obj(&[
                ("type", codec_nbt_s("minecraft:the_nether")),
                (
                    "generator",
                    noise("minecraft:nether", multi_noise("minecraft:nether")),
                ),
            ]),
        ),
        (
            "minecraft:the_end",
            codec_nbt_obj(&[
                ("type", codec_nbt_s("minecraft:the_end")),
                (
                    "generator",
                    noise(
                        "minecraft:end",
                        codec_nbt_obj(&[
                            ("type", codec_nbt_s("minecraft:the_end")),
                            ("seed", CodecNbt::Long(0)),
                        ]),
                    ),
                ),
            ]),
        ),
    ]);
    if let CodecNbt::Compound(fields) = &mut dims {
        for (key, dim_type, generator) in custom {
            codec_nbt_put(
                fields,
                &key,
                codec_nbt_obj(&[("type", dim_type), ("generator", generator)]),
            );
        }
    }
    dims
}

/// Every gamerule value as vanilla's `GameRules` compound stores it.
pub fn anvil_gamerules_nbt_core(rules: &[(String, i32, bool)]) -> CodecNbt {
    codec_nbt_obj(
        &rules
            .iter()
            .map(|(name, value, is_bool)| {
                (
                    name.as_str(),
                    codec_nbt_s(&anvil_gamerule_string(*is_bool, *value)),
                )
            })
            .collect::<Vec<_>>(),
    )
}

/// A parsed `level.dat`: the whole `Data` compound is kept verbatim.
#[derive(Clone, Debug, PartialEq)]
pub struct AnvilLevelDat {
    pub data: CodecNbt,
}

impl AnvilLevelDat {
    pub fn from_core(data: CodecNbt) -> Self {
        Self { data }
    }
    pub fn data(&self) -> &CodecNbt {
        &self.data
    }
    pub fn data_mut(&mut self) -> &mut CodecNbt {
        &mut self.data
    }
    pub fn data_version(&self) -> i32 {
        codec_nbt_i32(self.data(), "DataVersion").unwrap_or(0)
    }
    pub fn version_id(&self) -> i32 {
        codec_nbt_i32(self.data(), "version").unwrap_or(0)
    }
    pub fn level_name(&self) -> String {
        codec_nbt_str(self.data(), "LevelName").unwrap_or_default()
    }
    pub fn seed(&self) -> i64 {
        self.data()
            .get("WorldGenSettings")
            .and_then(|w| codec_nbt_i64(w, "seed"))
            .unwrap_or(0)
    }
    /// (SpawnX, SpawnY, SpawnZ, SpawnAngle).
    pub fn spawn(&self) -> (i32, i32, i32, f32) {
        (
            codec_nbt_i32(self.data(), "SpawnX").unwrap_or(0),
            codec_nbt_i32(self.data(), "SpawnY").unwrap_or(0),
            codec_nbt_i32(self.data(), "SpawnZ").unwrap_or(0),
            codec_nbt_f32(self.data(), "SpawnAngle").unwrap_or(0.0),
        )
    }
    pub fn time(&self) -> i64 {
        codec_nbt_i64(self.data(), "Time").unwrap_or(0)
    }
    pub fn day_time(&self) -> i64 {
        codec_nbt_i64(self.data(), "DayTime").unwrap_or(0)
    }
    pub fn difficulty(&self) -> i8 {
        codec_nbt_i8(self.data(), "Difficulty").unwrap_or(2)
    }
    pub fn difficulty_locked(&self) -> bool {
        codec_nbt_i8(self.data(), "DifficultyLocked").unwrap_or(0) != 0
    }
    pub fn hardcore(&self) -> bool {
        codec_nbt_i8(self.data(), "hardcore").unwrap_or(0) != 0
    }
    pub fn allow_commands(&self) -> bool {
        codec_nbt_i8(self.data(), "allowCommands").unwrap_or(0) != 0
    }
    pub fn game_type(&self) -> i32 {
        codec_nbt_i32(self.data(), "GameType").unwrap_or(0)
    }
    /// (raining, rainTime, thundering, thunderTime).
    pub fn weather(&self) -> (bool, i32, bool, i32) {
        (
            codec_nbt_i8(self.data(), "raining").unwrap_or(0) != 0,
            codec_nbt_i32(self.data(), "rainTime").unwrap_or(0),
            codec_nbt_i8(self.data(), "thundering").unwrap_or(0) != 0,
            codec_nbt_i32(self.data(), "thunderTime").unwrap_or(0),
        )
    }
    /// (BorderSizeLerpTarget, BorderSizeLerpTime).
    pub fn border_lerp(&self) -> (f64, i64) {
        (
            codec_nbt_f64(self.data(), "BorderSizeLerpTarget").unwrap_or(0.0),
            codec_nbt_i64(self.data(), "BorderSizeLerpTime").unwrap_or(0),
        )
    }
    pub fn clear_weather_time(&self) -> i32 {
        codec_nbt_i32(self.data(), "clearWeatherTime")
            .unwrap_or(0)
            .max(0)
    }
    /// name -> the string-encoded value vanilla stores ("true"/"false"/digits).
    pub fn game_rules(&self) -> BTreeMap<String, String> {
        let mut rules = BTreeMap::new();
        if let Some(CodecNbt::Compound(values)) = self.data().get("GameRules") {
            for (k, v) in values {
                if let Some(v) = codec_nbt_str_of(v) {
                    rules.insert(String::from_utf16_lossy(&k.0), v);
                }
            }
        }
        rules
    }
    /// One field write into the `Data` compound.
    pub fn set(&mut self, key: &str, value: CodecNbt) {
        if let CodecNbt::Compound(values) = self.data_mut() {
            codec_nbt_put(values, key, value);
        }
    }
}

/// The `(world age, time of day)` a `level.dat` carries.
pub fn anvil_level_times_core(level: &AnvilLevelDat) -> (u64, u64) {
    let age = level.time().max(0) as u64;
    let day = level.day_time().max(0) as u64;
    (age, if day == 0 { age } else { day })
}
