// SPDX-License-Identifier: LGPL-3.0-or-later

use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};

use megu_client_gpu::entity_appearance::{
    EntityAppearanceQuery, EntityOverlayKind, RuntimeEntityAppearanceAtlas,
};
#[cfg(megu_vanilla_data)]
use megu_client_gpu::entity_appearance::EquipmentItem;
use megu_client_gpu::player_skins::{ResolvedPlayerSkin, SkinSource};
use megu_client_gpu::vanilla_jar::load_vanilla_entity_atlas_from_jar_bytes;
use megu_client_gpu::vanilla_official_extras::{default_skin_for_uuid, VanillaOfficialExtras};
use megu_core::hash::crc32_ieee;

static NEXT_JAR: AtomicUsize = AtomicUsize::new(0);

/// `assets/vanilla_graphics_facts_1211.json` is generated, gitignored output:
/// a clean wave checkout has none, so `visual_facts::active()` would answer
/// `None` and every dyed lookup (`resolve_ber`, dye tints, the dyed-sheet
/// catalogue in `entity_catalog_keys`) silently drops. This fixture is the
/// same whole-document shape `item_use_facts_tests` pins, carrying the
/// artifact's real dye table and dyed-sheet stems — the only sections this
/// binary reads. Installing it before the first atlas construction wins the
/// process-wide `OnceLock` deterministically.
fn install_visual_facts_fixture() {
    const FIXTURE: &str = r##"{
  "format": 1, "minecraft": "1.21.1",
  "jar_sha1": "30c73b1c5da787909b2f73340419fdf13b9def88",
  "generated_by": "tools/vanilla_graphics_facts.py", "extractor_version": 4,
  "derivation": {"dyes": "bytecode", "mob_effects": "bytecode",
    "dyed_entity_textures": "resource", "redstone_wire_tint": "bytecode",
    "block_tint_providers": "bytecode", "item_use": "bytecode",
    "crossbow_charge_enchantments": "resource", "model_materials": "bytecode",
    "firework": "bytecode"},
  "dyes": {"order": [], "entries": [
    {"id":0,"name":"white","sRGB":"#F9FFFE","firework":"#F0F0F0","text":"#FFFFFF"},
    {"id":1,"name":"orange","sRGB":"#F9801D","firework":"#EB8844","text":"#FF681F"},
    {"id":2,"name":"magenta","sRGB":"#C74EBD","firework":"#C354CD","text":"#FF00FF"},
    {"id":3,"name":"light_blue","sRGB":"#3AB3DA","firework":"#6689D3","text":"#9AC0CD"},
    {"id":4,"name":"yellow","sRGB":"#FED83D","firework":"#DECF2A","text":"#FFFF00"},
    {"id":5,"name":"lime","sRGB":"#80C71F","firework":"#41CD34","text":"#BFFF00"},
    {"id":6,"name":"pink","sRGB":"#F38BAA","firework":"#D88198","text":"#FF69B4"},
    {"id":7,"name":"gray","sRGB":"#474F52","firework":"#434343","text":"#808080"},
    {"id":8,"name":"light_gray","sRGB":"#9D9D97","firework":"#ABABAB","text":"#D3D3D3"},
    {"id":9,"name":"cyan","sRGB":"#169C9C","firework":"#287697","text":"#00FFFF"},
    {"id":10,"name":"purple","sRGB":"#8932B8","firework":"#7B2FBE","text":"#A020F0"},
    {"id":11,"name":"blue","sRGB":"#3C44AA","firework":"#253192","text":null},
    {"id":12,"name":"brown","sRGB":"#835432","firework":"#51301A","text":"#8B4513"},
    {"id":13,"name":"green","sRGB":"#5E7C16","firework":"#3B511A","text":"#00FF00"},
    {"id":14,"name":"red","sRGB":"#B02E26","firework":"#B3312C","text":"#FF0000"},
    {"id":15,"name":"black","sRGB":"#1D1D21","firework":"#1E1B1B","text":null}
  ]},
  "mob_effects": {"entries": [
    {"id":"speed","sprite":"sentry_sprite","category":"BENEFICIAL","rgb":"#000000"}
  ]},
  "dyed_entity_textures": {
    "bed": {"pattern":"entity/bed/{dye}","by_dye":{
      "white":"entity/bed/white","orange":"entity/bed/orange",
      "magenta":"entity/bed/magenta","light_blue":"entity/bed/light_blue",
      "yellow":"entity/bed/yellow","lime":"entity/bed/lime",
      "pink":"entity/bed/pink","gray":"entity/bed/gray",
      "light_gray":"entity/bed/light_gray","cyan":"entity/bed/cyan",
      "purple":"entity/bed/purple","blue":"entity/bed/blue",
      "brown":"entity/bed/brown","green":"entity/bed/green",
      "red":"entity/bed/red","black":"entity/bed/black"}},
    "shulker": {"pattern":"entity/shulker/shulker_{dye}","by_dye":{
      "white":"entity/shulker/shulker_white","orange":"entity/shulker/shulker_orange",
      "magenta":"entity/shulker/shulker_magenta","light_blue":"entity/shulker/shulker_light_blue",
      "yellow":"entity/shulker/shulker_yellow","lime":"entity/shulker/shulker_lime",
      "pink":"entity/shulker/shulker_pink","gray":"entity/shulker/shulker_gray",
      "light_gray":"entity/shulker/shulker_light_gray","cyan":"entity/shulker/shulker_cyan",
      "purple":"entity/shulker/shulker_purple","blue":"entity/shulker/shulker_blue",
      "brown":"entity/shulker/shulker_brown","green":"entity/shulker/shulker_green",
      "red":"entity/shulker/shulker_red","black":"entity/shulker/shulker_black"}}
  },
  "redstone_wire_tint": {"rgb": [
    "#4C0000","#700000","#7A0000","#840000","#8E0000","#990000","#A30000",
    "#AD0000","#B70000","#C10000","#CC0000","#D60000","#E00000","#EA0600",
    "#F41B00","#FF3200"
  ]},
  "block_tint_providers": [
    {"blocks":["sentry_grass"],"kinds":["grass"],"constants":[],
     "tint_index_gate":false,"returns_missing":false}
  ],
  "item_use": {
    "food": {"default_eat_seconds": 1.6, "fast_eat_seconds": 0.8,
             "ticks": "trunc(eat_seconds * 20)"},
    "crossbow": {"charge_seconds": 1.25, "charge_ticks": 25,
                 "use_duration_extra_ticks": 3},
    "entries": [
      {"id":"minecraft:apple","use_ticks":32,"use_anim":"EAT",
       "source":"Item.getUseDuration: minecraft:food eat_seconds=1.6 -> (int) (1.6 * 20)"}
    ],
    "stack_dependent": []
  },
  "crossbow_charge_enchantments": [
    {"enchantment":"minecraft:quick_charge",
     "effect":"minecraft:crossbow_charge_time",
     "operation":"minecraft:add",
     "value_type":"minecraft:linear",
     "base":-0.25,"per_level_above_first":-0.25,"max_level":3}
  ],
  "model_materials": {"sentry_fire_0": {"atlas":"sentry:atlas","sprite":"sentry/fire_0"}},
  "firework": {"shapes": [
    {"id":0,"name":"small_ball","spawn":"ball","radius":0.25,"steps":2}
  ]}
}"##;
    // Tests run on parallel threads: write the artifact exactly once so no
    // `VisualFacts::load` can observe a torn file.
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| {
        let dir = std::env::temp_dir().join(format!("megu-vf-fixture-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(megu_client::visual_facts::ARTIFACT), FIXTURE).unwrap();
        megu_client::visual_facts::install_from_assets_dir(&dir);
    });
}

fn atlas_pixel(
    atlas: &megu_client_gpu::vanilla_jar::VanillaEntityTextureAtlas,
    uv: [f32; 4],
) -> [u8; 4] {
    let x = (uv[0] * atlas.width as f32).round() as usize;
    let y = (uv[1] * atlas.height as f32).round() as usize;
    let start = (y * atlas.width as usize + x) * 4;
    atlas.rgba[start..start + 4].try_into().unwrap()
}

fn valid_rect(uv: [f32; 4]) -> bool {
    uv.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)) && uv[0] < uv[2] && uv[1] < uv[3]
}

fn synthetic_extras(entries: &[(&str, u32, u32, [u8; 4])]) -> VanillaOfficialExtras {
    install_visual_facts_fixture();
    let zip_entries: Vec<(String, Vec<u8>)> = entries
        .iter()
        .map(|(key, width, height, color)| {
            (
                format!("assets/minecraft/textures/{key}"),
                png_rgba(*width, *height, *color),
            )
        })
        .collect();
    let zip_refs: Vec<(&str, &[u8])> = zip_entries
        .iter()
        .map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
        .collect();
    let jar = stored_zip(&zip_refs);
    let id = NEXT_JAR.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "megu-entity-appearance-{}-{id}.jar",
        std::process::id()
    ));
    fs::write(&path, jar).unwrap();
    let extras = VanillaOfficialExtras::load(Some(&path), None, "17");
    let _ = fs::remove_file(path);
    extras
}

fn player_test_extras(uuid: [u8; 16]) -> VanillaOfficialExtras {
    let (skin, slim) = default_skin_for_uuid(uuid);
    let skin_key = format!(
        "entity/player/{}/{skin}.png",
        if slim { "slim" } else { "wide" }
    );
    let entries = [
        (skin_key.as_str(), 64, 64, [10, 80, 140, 255]),
        ("entity/sheep/sheep_fur.png", 64, 64, [230, 230, 230, 255]),
        (
            "entity/creeper/creeper_armor.png",
            64,
            64,
            [80, 220, 80, 255],
        ),
        ("entity/spider_eyes.png", 64, 64, [255, 20, 20, 255]),
        (
            "entity/enderman/enderman_eyes.png",
            64,
            64,
            [220, 40, 220, 255],
        ),
        ("entity/villager/type/taiga.png", 64, 64, [120, 90, 50, 255]),
        (
            "entity/villager/profession/mason.png",
            64,
            64,
            [100, 100, 110, 255],
        ),
        (
            "entity/villager/profession_level/gold.png",
            64,
            64,
            [240, 200, 40, 255],
        ),
        (
            "entity/wolf/wolf_rusty_tame.png",
            64,
            64,
            [160, 90, 50, 255],
        ),
        ("entity/wolf/wolf_collar.png", 64, 64, [250, 250, 250, 255]),
        ("entity/horse/horse_white.png", 64, 64, [230, 230, 220, 255]),
        (
            "entity/horse/horse_markings_whitefield.png",
            64,
            64,
            [250, 250, 250, 255],
        ),
        (
            "entity/horse/armor/horse_armor_leather.png",
            64,
            64,
            [120, 70, 30, 255],
        ),
        ("entity/bed/red.png", 64, 64, [180, 20, 20, 255]),
        ("entity/bed/blue.png", 64, 64, [20, 20, 180, 255]),
        (
            "entity/shulker/shulker_lime.png",
            64,
            64,
            [80, 220, 40, 255],
        ),
        (
            "models/armor/netherite_layer_1.png",
            64,
            32,
            [45, 40, 45, 255],
        ),
        (
            "models/armor/netherite_layer_2.png",
            64,
            32,
            [45, 40, 45, 255],
        ),
        (
            "models/armor/diamond_layer_1.png",
            64,
            32,
            [60, 220, 220, 255],
        ),
        (
            "models/armor/diamond_layer_2.png",
            64,
            32,
            [60, 220, 220, 255],
        ),
        (
            "models/armor/leather_layer_1.png",
            64,
            32,
            [130, 80, 45, 255],
        ),
        (
            "models/armor/leather_layer_2.png",
            64,
            32,
            [130, 80, 45, 255],
        ),
        (
            "models/armor/leather_layer_1_overlay.png",
            64,
            32,
            [200, 160, 110, 255],
        ),
        (
            "models/armor/leather_layer_2_overlay.png",
            64,
            32,
            [200, 160, 110, 255],
        ),
        (
            "models/armor/chainmail_layer_1.png",
            64,
            32,
            [130, 130, 140, 255],
        ),
        (
            "models/armor/chainmail_layer_2.png",
            64,
            32,
            [130, 130, 140, 255],
        ),
        (
            "models/armor/gold_layer_1.png",
            64,
            32,
            [230, 190, 60, 255],
        ),
    ];
    synthetic_extras(&entries)
}

fn runtime_with_extras(uuid: [u8; 16]) -> RuntimeEntityAppearanceAtlas {
    let base = load_vanilla_entity_atlas_from_jar_bytes(&[], &[]);
    RuntimeEntityAppearanceAtlas::new(&base, &player_test_extras(uuid))
}

#[cfg(megu_vanilla_data)]
fn kinds(
    layers: &megu_client_gpu::entity_appearance::EntityVisualLayers,
) -> Vec<EntityOverlayKind> {
    layers.overlays.iter().map(|layer| layer.kind).collect()
}

#[test]
fn player_uuid_default_then_custom_mojang_skin_and_cape_bump_revision() {
    let uuid = [0x42; 16];
    let (default_name, default_slim) = default_skin_for_uuid(uuid);
    let mut runtime = runtime_with_extras(uuid);
    assert_eq!(runtime.revision(), 0);
    assert!(runtime.is_dirty());
    assert!(runtime.take_dirty());
    assert!(!runtime.is_dirty());
    assert_eq!(
        runtime.atlas().rgba.len(),
        (runtime.atlas().width * runtime.atlas().height * 4) as usize
    );

    let query = EntityAppearanceQuery {
        entity_name: Some("minecraft:player"),
        uuid: Some(uuid),
        ..Default::default()
    };
    let initial = runtime.resolve_entity(&query);
    assert_eq!(initial.slim_arms, default_slim);
    let default_key = format!(
        "entity/player/{}/{default_name}.png",
        if default_slim { "slim" } else { "wide" }
    );
    assert_eq!(initial.base_uv, runtime.texture_uv(&default_key));
    assert!(valid_rect(initial.base_uv.unwrap()));
    assert_eq!(
        atlas_pixel(runtime.atlas(), initial.base_uv.unwrap()),
        [10, 80, 140, 255]
    );
    assert!(initial.overlays.iter().all(|layer| valid_rect(layer.uv)));

    let skin_rgba = (0..64 * 64)
        .flat_map(|n| [(n % 251) as u8, 30, 200, 255])
        .collect::<Vec<_>>();
    let cape_rgba = (0..64 * 32)
        .flat_map(|n| [220, (n % 241) as u8, 20, 255])
        .collect::<Vec<_>>();
    let resolved = ResolvedPlayerSkin {
        uuid,
        skin_rgba,
        width: 64,
        height: 64,
        slim: !default_slim,
        cape_rgba: Some((64, 32, cape_rgba)),
        source: SkinSource::Mojang,
    };
    assert!(runtime.upsert_player_skin(uuid, &resolved));
    assert_eq!(runtime.revision(), 1);
    assert!(runtime.is_dirty());

    let custom = runtime.resolve_entity(&query);
    assert_eq!(custom.slim_arms, !default_slim);
    assert_eq!(custom.base_uv, runtime.player_skin_uv(uuid));
    assert!(valid_rect(custom.base_uv.unwrap()));
    assert_eq!(
        atlas_pixel(runtime.atlas(), custom.base_uv.unwrap()),
        [0, 30, 200, 255]
    );
    let capes: Vec<_> = custom
        .overlays
        .iter()
        .filter(|layer| layer.kind == EntityOverlayKind::Cape)
        .collect();
    assert_eq!(capes.len(), 1);
    assert_eq!(Some(capes[0].uv), runtime.player_cape_uv(uuid));
    assert!(valid_rect(capes[0].uv));
    assert_eq!(atlas_pixel(runtime.atlas(), capes[0].uv), [220, 0, 20, 255]);

    assert!(!runtime.upsert_player_skin(uuid, &resolved));
    assert_eq!(runtime.revision(), 1);
}

#[test]
fn representative_base_entity_and_ber_pixels_are_retained() {
    let base = load_vanilla_entity_atlas_from_jar_bytes(&[], &[]);
    let zombie_uv = base.entity_uv(124).unwrap();
    let chest_uv = base.ber_uv("chest").unwrap();
    let zombie_pixel = atlas_pixel(&base, zombie_uv);
    let chest_pixel = atlas_pixel(&base, chest_uv);
    let runtime = RuntimeEntityAppearanceAtlas::new(&base, &player_test_extras([0x11; 16]));

    let zombie = runtime.resolve_entity(&EntityAppearanceQuery {
        entity_type_id: Some(124),
        ..Default::default()
    });
    assert_eq!(
        atlas_pixel(runtime.atlas(), zombie.base_uv.unwrap()),
        zombie_pixel
    );
    let chest = runtime.resolve_ber("chest", "").unwrap();
    assert_eq!(atlas_pixel(runtime.atlas(), chest), chest_pixel);
}

#[cfg(megu_vanilla_data)]
#[test]
fn mob_variants_state_overlays_villager_layers_armor_and_ber_lookup() {
    let uuid = [0x24; 16];
    let runtime = runtime_with_extras(uuid);

    let sheep = runtime.resolve_entity(&EntityAppearanceQuery {
        entity_name: Some("sheep"),
        color: Some("blue"),
        ..Default::default()
    });
    assert!(valid_rect(sheep.base_uv.unwrap()));
    let wool: Vec<_> = sheep
        .overlays
        .iter()
        .filter(|layer| layer.kind == EntityOverlayKind::SheepWool)
        .collect();
    assert_eq!(wool.len(), 1);
    assert_ne!(wool[0].tint, [1.0, 1.0, 1.0]);
    assert!(valid_rect(wool[0].uv));
    assert_eq!(
        atlas_pixel(runtime.atlas(), wool[0].uv),
        [230, 230, 230, 255]
    );
    let sheared = runtime.resolve_entity(&EntityAppearanceQuery {
        entity_name: Some("sheep"),
        color: Some("blue"),
        sheared: true,
        ..Default::default()
    });
    assert!(!kinds(&sheared).contains(&EntityOverlayKind::SheepWool));

    let creeper = runtime.resolve_entity(&EntityAppearanceQuery {
        entity_name: Some("creeper"),
        powered: true,
        ..Default::default()
    });
    assert!(kinds(&creeper).contains(&EntityOverlayKind::CreeperCharge));

    for entity in ["spider", "enderman"] {
        let visual = runtime.resolve_entity(&EntityAppearanceQuery {
            entity_name: Some(entity),
            ..Default::default()
        });
        let eyes: Vec<_> = visual
            .overlays
            .iter()
            .filter(|layer| layer.kind == EntityOverlayKind::EmissiveEyes)
            .collect();
        assert_eq!(eyes.len(), 1, "{entity} eyes");
        assert!(eyes[0].emissive);
        assert!(valid_rect(eyes[0].uv));
    }

    let villager = runtime.resolve_entity(&EntityAppearanceQuery {
        entity_name: Some("villager"),
        villager_biome: Some("taiga"),
        villager_profession: Some("mason"),
        villager_level: 3,
        ..Default::default()
    });
    let villager_kinds = kinds(&villager);
    for kind in [
        EntityOverlayKind::VillagerBiome,
        EntityOverlayKind::VillagerProfession,
        EntityOverlayKind::VillagerLevel,
    ] {
        assert!(villager_kinds.contains(&kind), "missing {kind:?}");
    }

    let wolf = runtime.resolve_entity(&EntityAppearanceQuery {
        entity_name: Some("wolf"),
        variant: Some("rusty"),
        tame: true,
        collar_color: Some("blue"),
        ..Default::default()
    });
    assert_eq!(
        wolf.base_uv,
        runtime.texture_uv("entity/wolf/wolf_rusty_tame.png")
    );
    assert_eq!(
        atlas_pixel(runtime.atlas(), wolf.base_uv.unwrap()),
        [160, 90, 50, 255]
    );
    assert!(kinds(&wolf).contains(&EntityOverlayKind::WolfCollar));

    let horse = runtime.resolve_entity(&EntityAppearanceQuery {
        entity_name: Some("horse"),
        variant: Some("white"),
        marking: Some("whitefield"),
        horse_armor: Some("leather"),
        ..Default::default()
    });
    assert_eq!(
        horse.base_uv,
        runtime.texture_uv("entity/horse/horse_white.png")
    );
    let horse_kinds = kinds(&horse);
    assert!(horse_kinds.contains(&EntityOverlayKind::HorseMarking));
    assert!(horse_kinds.contains(&EntityOverlayKind::HorseArmor));

    let armored = runtime.resolve_entity(&EntityAppearanceQuery {
        entity_name: Some("zombie"),
        equipment: megu_client_gpu::entity_appearance::EntityEquipmentSlots {
            head: Some(EquipmentItem::new("minecraft:netherite_helmet")),
            // A dyed, glinting chestplate: the tint arrives as a fact from the
            // decoded `minecraft:dyed_color` component and the glint from
            // `ItemStack.hasFoil()`, so the atlas never re-parses the item id.
            chest: Some(EquipmentItem {
                item_name: "diamond_chestplate".to_owned(),
                tint: Some([0.2, 0.4, 0.6]),
                glint: true,
            }),
            legs: Some(EquipmentItem::new("leather_leggings")),
            feet: Some(EquipmentItem::new("chainmail_boots")),
        },
        ..Default::default()
    });
    let armor_kinds = kinds(&armored);
    assert_eq!(
        armor_kinds
            .iter()
            .filter(|kind| **kind == EntityOverlayKind::ArmorLayer1)
            .count(),
        3
    );
    assert_eq!(
        armor_kinds
            .iter()
            .filter(|kind| **kind == EntityOverlayKind::ArmorLayer2)
            .count(),
        2,
        "leather leggings contribute the dyeable overlay as a second layer"
    );
    assert!(
        armored.armor_glint,
        "the foil on the chestplate reaches the additive glint lane as a fact"
    );
    assert!(
        armored
            .overlays
            .iter()
            .all(|layer| Some(layer.uv) != runtime.texture_uv("misc/enchanted_glint_entity.png")),
        "the glint texture is opaque, so it must not ride the lit overlay stream"
    );
    assert!(armored.overlays.iter().all(|layer| valid_rect(layer.uv)));
    // The layers are the JAR's armor textures, not a re-derived item name, and
    // the dye/glint facts arrive with the equipment.
    let chest_layer = armored
        .overlays
        .iter()
        .find(|layer| {
            layer.kind == EntityOverlayKind::ArmorLayer1
                && Some(layer.uv) == runtime.texture_uv("models/armor/diamond_layer_1.png")
        })
        .expect("the diamond chestplate resolves its own armor layer");
    assert_eq!(chest_layer.tint, [0.2, 0.4, 0.6]);
    // Leather is the JAR's dyeable material: its `_overlay` layer rides the
    // vanilla `-6265536` default tint when no dye component arrives.
    let leather_leggings = runtime.resolve_entity(&EntityAppearanceQuery {
        entity_name: Some("zombie"),
        equipment: megu_client_gpu::entity_appearance::EntityEquipmentSlots {
            legs: Some(EquipmentItem::new("leather_leggings")),
            ..Default::default()
        },
        ..Default::default()
    });
    let legs_layer = leather_leggings
        .overlays
        .iter()
        .find(|layer| layer.kind == EntityOverlayKind::ArmorLayer2)
        .expect("layer 2 is the leggings model");
    assert_eq!(
        legs_layer.uv,
        runtime
            .texture_uv("models/armor/leather_layer_2.png")
            .unwrap()
    );
    assert_eq!(
        legs_layer.tint,
        megu_client_gpu::entity_appearance::VANILLA_DYED_ARMOR_DEFAULT_TINT
    );
    assert!(
        !leather_leggings.armor_glint,
        "a plain stack carries no foil into the armor glint lane"
    );
    // Trim-threshold names are not armour-material lookups: `golden` resolves
    // to the JAR's `gold` layer through the atlas, not a hardcoded table.
    let golden = runtime.resolve_entity(&EntityAppearanceQuery {
        entity_name: Some("zombie"),
        equipment: megu_client_gpu::entity_appearance::EntityEquipmentSlots {
            head: Some(EquipmentItem::new("minecraft:golden_helmet")),
            ..Default::default()
        },
        ..Default::default()
    });
    let helmet = golden
        .overlays
        .iter()
        .find(|layer| layer.kind == EntityOverlayKind::ArmorLayer1)
        .expect("a golden helmet resolves the gold layer");
    assert_eq!(
        helmet.uv,
        runtime.texture_uv("models/armor/gold_layer_1.png").unwrap()
    );
    // A non-armor stack in an armor slot grows no layer at all — vanilla's
    // equip-slot contract, not item-name matching.
    let mismatched = runtime.resolve_entity(&EntityAppearanceQuery {
        entity_name: Some("zombie"),
        equipment: megu_client_gpu::entity_appearance::EntityEquipmentSlots {
            chest: Some(EquipmentItem::new("minecraft:diamond_sword")),
            ..Default::default()
        },
        ..Default::default()
    });
    assert!(mismatched.overlays.is_empty());

    let red_bed = runtime.resolve_ber("bed", "red").unwrap();
    let blue_bed = runtime.resolve_ber("minecraft:bed", "blue").unwrap();
    assert!(valid_rect(red_bed));
    assert!(valid_rect(blue_bed));
    assert_ne!(red_bed, blue_bed);
    assert_eq!(atlas_pixel(runtime.atlas(), blue_bed), [20, 20, 180, 255]);
    assert!(valid_rect(
        runtime.resolve_ber("shulker_box", "lime").unwrap()
    ));
}

fn png_rgba(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
    let row_bytes = width as usize * 4;
    let mut filtered = Vec::with_capacity((row_bytes + 1) * height as usize);
    let row = color.repeat(width as usize);
    for _ in 0..height {
        filtered.extend_from_slice(&[0]);
        filtered.extend_from_slice(&row);
    }
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    png_chunk(&mut out, b"IHDR", &ihdr);
    png_chunk(&mut out, b"IDAT", &zlib_stored(&filtered));
    png_chunk(&mut out, b"IEND", &[]);
    out
}

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32_ieee(&crc_input).to_be_bytes());
}

fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let count = data.len().div_ceil(65_535);
    for (index, chunk) in data.chunks(65_535).enumerate() {
        out.push(u8::from(index + 1 == count));
        let len = chunk.len() as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(chunk);
    }
    let mut a = 1u32;
    let mut b = 0u32;
    for byte in data {
        a = (a + u32::from(*byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    out.extend_from_slice(&((b << 16) | a).to_be_bytes());
    out
}

fn stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    fn w16(out: &mut Vec<u8>, value: u16) {
        out.extend_from_slice(&value.to_le_bytes());
    }
    fn w32(out: &mut Vec<u8>, value: u32) {
        out.extend_from_slice(&value.to_le_bytes());
    }
    let mut out = Vec::new();
    let mut central = Vec::new();
    for &(name, payload) in entries {
        let local_offset = out.len() as u32;
        let crc = crc32_ieee(payload);
        let len = payload.len() as u32;
        w32(&mut out, 0x0403_4b50);
        w16(&mut out, 20);
        w16(&mut out, 0);
        w16(&mut out, 0);
        w16(&mut out, 0);
        w16(&mut out, 0);
        w32(&mut out, crc);
        w32(&mut out, len);
        w32(&mut out, len);
        w16(&mut out, name.len() as u16);
        w16(&mut out, 0);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(payload);

        w32(&mut central, 0x0201_4b50);
        w16(&mut central, 20);
        w16(&mut central, 20);
        w16(&mut central, 0);
        w16(&mut central, 0);
        w16(&mut central, 0);
        w16(&mut central, 0);
        w32(&mut central, crc);
        w32(&mut central, len);
        w32(&mut central, len);
        w16(&mut central, name.len() as u16);
        w16(&mut central, 0);
        w16(&mut central, 0);
        w16(&mut central, 0);
        w16(&mut central, 0);
        w32(&mut central, 0);
        w32(&mut central, local_offset);
        central.extend_from_slice(name.as_bytes());
    }
    let central_offset = out.len() as u32;
    let central_size = central.len() as u32;
    out.extend_from_slice(&central);
    w32(&mut out, 0x0605_4b50);
    w16(&mut out, 0);
    w16(&mut out, 0);
    w16(&mut out, entries.len() as u16);
    w16(&mut out, entries.len() as u16);
    w32(&mut out, central_size);
    w32(&mut out, central_offset);
    w16(&mut out, 0);
    out
}
