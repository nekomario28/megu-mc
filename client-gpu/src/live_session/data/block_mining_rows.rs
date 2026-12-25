// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla fact tables loaded from the pinned extractor output.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

/// Pinned Minecraft 1.21.1 block mining metadata generated from
/// `assets/blocks_1211.json`: `name|hardness|material|harvest-item-bitmask|diggable`.
/// Bits 0..29 are vanilla tool item ids 818..847; bit 40 is shears (983).
pub(in crate::live_session) const VANILLA_BLOCK_MINING_ROWS: &str = r#"acacia_button|0.5|mineable/axe|0|1
acacia_door|3|mineable/axe|0|1
acacia_fence|2|mineable/axe|0|1
acacia_fence_gate|2|mineable/axe|0|1
acacia_hanging_sign|1|mineable/axe|0|1
acacia_leaves|0.2|leaves;mineable/hoe|0|1
acacia_log|2|mineable/axe|0|1
acacia_planks|2|mineable/axe|0|1
acacia_pressure_plate|0.5|mineable/axe|0|1
acacia_sapling|0|plant;mineable/axe|0|1
acacia_sign|1|mineable/axe|0|1
acacia_slab|2|mineable/axe|0|1
acacia_stairs|2|mineable/axe|0|1
acacia_trapdoor|3|mineable/axe|0|1
acacia_wall_hanging_sign|1|mineable/axe|0|1
acacia_wall_sign|1|mineable/axe|0|1
acacia_wood|2|mineable/axe|0|1
activator_rail|0.7|mineable/pickaxe|0|1
air|0|default|0|0
allium|0|plant|0|1
amethyst_block|1.5|mineable/pickaxe|8421084|1
amethyst_cluster|1.5|mineable/pickaxe|0|1
ancient_debris|30|incorrect_for_wooden_tool|8400000|1
andesite|1.5|mineable/pickaxe|8421084|1
andesite_slab|1.5|mineable/pickaxe|8421084|1
andesite_stairs|1.5|mineable/pickaxe|8421084|1
andesite_wall|1.5|mineable/pickaxe|8421084|1
anvil|5|mineable/pickaxe|8421084|1
attached_melon_stem|0|plant;mineable/axe|0|1
attached_pumpkin_stem|0|plant;mineable/axe|0|1
azalea|0|plant;mineable/axe|0|1
azalea_leaves|0.2|leaves;mineable/hoe|0|1
azure_bluet|0|plant|0|1
bamboo|1|mineable/axe|0|1
bamboo_block|2|mineable/axe|0|1
bamboo_button|0.5|mineable/axe|0|1
bamboo_door|3|mineable/axe|0|1
bamboo_fence|2|mineable/axe|0|1
bamboo_fence_gate|2|mineable/axe|0|1
bamboo_hanging_sign|1|mineable/axe|0|1
bamboo_mosaic|2|mineable/axe|0|1
bamboo_mosaic_slab|2|mineable/axe|0|1
bamboo_mosaic_stairs|2|mineable/axe|0|1
bamboo_planks|2|mineable/axe|0|1
bamboo_pressure_plate|0.5|mineable/axe|0|1
bamboo_sapling|1|default|0|1
bamboo_sign|1|mineable/axe|0|1
bamboo_slab|2|mineable/axe|0|1
bamboo_stairs|2|mineable/axe|0|1
bamboo_trapdoor|3|mineable/axe|0|1
bamboo_wall_hanging_sign|1|mineable/axe|0|1
bamboo_wall_sign|1|mineable/axe|0|1
barrel|2.5|mineable/axe|0|1
barrier|-1|default|0|0
basalt|1.25|mineable/pickaxe|8421084|1
beacon|3|default|0|1
bedrock|-1|default|0|0
bee_nest|0.3|mineable/axe|0|1
beehive|0.6|mineable/axe|0|1
beetroots|0|plant;mineable/axe|0|1
bell|5|mineable/pickaxe|8421084|1
big_dripleaf|0.1|plant;mineable/axe|0|1
big_dripleaf_stem|0.1|plant;mineable/axe|0|1
birch_button|0.5|mineable/axe|0|1
birch_door|3|mineable/axe|0|1
birch_fence|2|mineable/axe|0|1
birch_fence_gate|2|mineable/axe|0|1
birch_hanging_sign|1|mineable/axe|0|1
birch_leaves|0.2|leaves;mineable/hoe|0|1
birch_log|2|mineable/axe|0|1
birch_planks|2|mineable/axe|0|1
birch_pressure_plate|0.5|mineable/axe|0|1
birch_sapling|0|plant;mineable/axe|0|1
birch_sign|1|mineable/axe|0|1
birch_slab|2|mineable/axe|0|1
birch_stairs|2|mineable/axe|0|1
birch_trapdoor|3|mineable/axe|0|1
birch_wall_hanging_sign|1|mineable/axe|0|1
birch_wall_sign|1|mineable/axe|0|1
birch_wood|2|mineable/axe|0|1
black_banner|1|mineable/axe|0|1
black_bed|0.2|default|0|1
black_candle|0.1|default|0|1
black_candle_cake|0.5|default|0|1
black_carpet|0.1|default|0|1
black_concrete|1.8|mineable/pickaxe|8421084|1
black_concrete_powder|0.5|mineable/shovel|0|1
black_glazed_terracotta|1.4|mineable/pickaxe|8421084|1
black_shulker_box|2|mineable/pickaxe|0|1
black_stained_glass|0.3|default|0|1
black_stained_glass_pane|0.3|default|0|1
black_terracotta|1.25|mineable/pickaxe|8421084|1
black_wall_banner|1|mineable/axe|0|1
black_wool|0.8|wool|0|1
blackstone|1.5|mineable/pickaxe|8421084|1
blackstone_slab|2|mineable/pickaxe|8421084|1
blackstone_stairs|1.5|mineable/pickaxe|8421084|1
blackstone_wall|1.5|mineable/pickaxe|8421084|1
blast_furnace|3.5|mineable/pickaxe|8421084|1
blue_banner|1|mineable/axe|0|1
blue_bed|0.2|default|0|1
blue_candle|0.1|default|0|1
blue_candle_cake|0.5|default|0|1
blue_carpet|0.1|default|0|1
blue_concrete|1.8|mineable/pickaxe|8421084|1
blue_concrete_powder|0.5|mineable/shovel|0|1
blue_glazed_terracotta|1.4|mineable/pickaxe|8421084|1
blue_ice|2.8|mineable/pickaxe|0|1
blue_orchid|0|plant|0|1
blue_shulker_box|2|mineable/pickaxe|0|1
blue_stained_glass|0.3|default|0|1
blue_stained_glass_pane|0.3|default|0|1
blue_terracotta|1.25|mineable/pickaxe|8421084|1
blue_wall_banner|1|mineable/axe|0|1
blue_wool|0.8|wool|0|1
bone_block|2|mineable/pickaxe|8421084|1
bookshelf|1.5|mineable/axe|0|1
brain_coral|0|default|0|1
brain_coral_block|1.5|mineable/pickaxe|8421084|1
brain_coral_fan|0|default|0|1
brain_coral_wall_fan|0|default|0|1
brewing_stand|0.5|mineable/pickaxe|8421084|1
brick_slab|2|mineable/pickaxe|8421084|1
brick_stairs|2|mineable/pickaxe|8421084|1
brick_wall|2|mineable/pickaxe|8421084|1
bricks|2|mineable/pickaxe|8421084|1
brown_banner|1|mineable/axe|0|1
brown_bed|0.2|default|0|1
brown_candle|0.1|default|0|1
brown_candle_cake|0.5|default|0|1
brown_carpet|0.1|default|0|1
brown_concrete|1.8|mineable/pickaxe|8421084|1
brown_concrete_powder|0.5|mineable/shovel|0|1
brown_glazed_terracotta|1.4|mineable/pickaxe|8421084|1
brown_mushroom|0|plant;mineable/axe|0|1
brown_mushroom_block|0.2|mineable/axe|0|1
brown_shulker_box|2|mineable/pickaxe|0|1
brown_stained_glass|0.3|default|0|1
brown_stained_glass_pane|0.3|default|0|1
brown_terracotta|1.25|mineable/pickaxe|8421084|1
brown_wall_banner|1|mineable/axe|0|1
brown_wool|0.8|wool|0|1
bubble_column|0|default|0|1
bubble_coral|0|default|0|1
bubble_coral_block|1.5|mineable/pickaxe|8421084|1
bubble_coral_fan|0|default|0|1
bubble_coral_wall_fan|0|default|0|1
budding_amethyst|1.5|mineable/pickaxe|8421084|1
cactus|0.4|default|0|1
cake|0.5|default|0|1
calcite|0.75|mineable/pickaxe|8421084|1
calibrated_sculk_sensor|1.5|mineable/hoe|0|1
campfire|2|mineable/axe|0|1
candle|0.1|default|0|1
candle_cake|0.5|default|0|1
carrots|0|plant;mineable/axe|0|1
cartography_table|2.5|mineable/axe|0|1
carved_pumpkin|1|plant;mineable/axe|0|1
cauldron|2|mineable/pickaxe|8421084|1
cave_air|0|default|0|0
cave_vines|0|plant;mineable/axe|0|1
cave_vines_plant|0|plant;mineable/axe|0|1
chain|5|mineable/pickaxe|8421084|1
chain_command_block|-1|default|0|0
cherry_button|0.5|mineable/axe|0|1
cherry_door|3|mineable/axe|0|1
cherry_fence|2|mineable/axe|0|1
cherry_fence_gate|2|mineable/axe|0|1
cherry_hanging_sign|1|mineable/axe|0|1
cherry_leaves|0.2|leaves;mineable/hoe|0|1
cherry_log|2|mineable/axe|0|1
cherry_planks|2|mineable/axe|0|1
cherry_pressure_plate|0.5|mineable/axe|0|1
cherry_sapling|0|plant;mineable/axe|0|1
cherry_sign|1|mineable/axe|0|1
cherry_slab|2|mineable/axe|0|1
cherry_stairs|2|mineable/axe|0|1
cherry_trapdoor|3|mineable/axe|0|1
cherry_wall_hanging_sign|1|mineable/axe|0|1
cherry_wall_sign|1|mineable/axe|0|1
cherry_wood|2|mineable/axe|0|1
chest|2.5|mineable/axe|0|1
chipped_anvil|5|mineable/pickaxe|8421084|1
chiseled_bookshelf|1.5|mineable/axe|0|1
chiseled_copper|3|incorrect_for_wooden_tool|8420080|1
chiseled_deepslate|3.5|mineable/pickaxe|8421084|1
chiseled_nether_bricks|2|mineable/pickaxe|8421084|1
chiseled_polished_blackstone|1.5|mineable/pickaxe|8421084|1
chiseled_quartz_block|0.8|mineable/pickaxe|8421084|1
chiseled_red_sandstone|0.8|mineable/pickaxe|8421084|1
chiseled_sandstone|0.8|mineable/pickaxe|8421084|1
chiseled_stone_bricks|1.5|mineable/pickaxe|8421084|1
chiseled_tuff|1.5|mineable/pickaxe|8421084|1
chiseled_tuff_bricks|1.5|mineable/pickaxe|8421084|1
chorus_flower|0.4|plant;mineable/axe|0|1
chorus_plant|0.4|plant;mineable/axe|0|1
clay|0.6|mineable/shovel|0|1
coal_block|5|mineable/pickaxe|8421084|1
coal_ore|3|mineable/pickaxe|8421084|1
coarse_dirt|0.5|mineable/shovel|0|1
cobbled_deepslate|3.5|mineable/pickaxe|8421084|1
cobbled_deepslate_slab|3.5|mineable/pickaxe|8421084|1
cobbled_deepslate_stairs|3.5|mineable/pickaxe|8421084|1
cobbled_deepslate_wall|3.5|mineable/pickaxe|8421084|1
cobblestone|2|mineable/pickaxe|8421084|1
cobblestone_slab|2|mineable/pickaxe|8421084|1
cobblestone_stairs|2|mineable/pickaxe|8421084|1
cobblestone_wall|2|mineable/pickaxe|8421084|1
cobweb|4|coweb|10002108421|1
cocoa|0.2|plant;mineable/axe|0|1
command_block|-1|default|0|0
comparator|0|default|0|1
composter|0.6|mineable/axe|0|1
conduit|3|mineable/pickaxe|0|1
copper_block|3|incorrect_for_wooden_tool|8420080|1
copper_bulb|3|incorrect_for_wooden_tool|8420080|1
copper_door|3|incorrect_for_wooden_tool|8420080|1
copper_grate|3|incorrect_for_wooden_tool|8420080|1
copper_ore|3|incorrect_for_wooden_tool|8420080|1
copper_trapdoor|3|incorrect_for_wooden_tool|8420080|1
cornflower|0|plant|0|1
cracked_deepslate_bricks|3.5|mineable/pickaxe|8421084|1
cracked_deepslate_tiles|3.5|mineable/pickaxe|8421084|1
cracked_nether_bricks|2|mineable/pickaxe|8421084|1
cracked_polished_blackstone_bricks|1.5|mineable/pickaxe|8421084|1
cracked_stone_bricks|1.5|mineable/pickaxe|8421084|1
crafter|1.5|incorrect_for_wooden_tool|0|1
crafting_table|2.5|mineable/axe|0|1
creeper_head|1|default|0|1
creeper_wall_head|1|default|0|1
crimson_button|0.5|mineable/axe|0|1
crimson_door|3|mineable/axe|0|1
crimson_fence|2|mineable/axe|0|1
crimson_fence_gate|2|mineable/axe|0|1
crimson_fungus|0|plant;mineable/axe|0|1
crimson_hanging_sign|1|mineable/axe|0|1
crimson_hyphae|2|mineable/axe|0|1
crimson_nylium|0.4|mineable/pickaxe|8421084|1
crimson_planks|2|mineable/axe|0|1
crimson_pressure_plate|0.5|mineable/axe|0|1
crimson_roots|0|plant|0|1
crimson_sign|1|mineable/axe|0|1
crimson_slab|2|mineable/axe|0|1
crimson_stairs|2|mineable/axe|0|1
crimson_stem|2|mineable/axe|0|1
crimson_trapdoor|3|mineable/axe|0|1
crimson_wall_hanging_sign|1|mineable/axe|0|1
crimson_wall_sign|1|mineable/axe|0|1
crying_obsidian|50|incorrect_for_wooden_tool|8400000|1
cut_copper|3|incorrect_for_wooden_tool|8420080|1
cut_copper_slab|3|incorrect_for_wooden_tool|8420080|1
cut_copper_stairs|3|incorrect_for_wooden_tool|8420080|1
cut_red_sandstone|0.8|mineable/pickaxe|8421084|1
cut_red_sandstone_slab|2|mineable/pickaxe|8421084|1
cut_sandstone|0.8|mineable/pickaxe|8421084|1
cut_sandstone_slab|2|mineable/pickaxe|8421084|1
cyan_banner|1|mineable/axe|0|1
cyan_bed|0.2|default|0|1
cyan_candle|0.1|default|0|1
cyan_candle_cake|0.5|default|0|1
cyan_carpet|0.1|default|0|1
cyan_concrete|1.8|mineable/pickaxe|8421084|1
cyan_concrete_powder|0.5|mineable/shovel|0|1
cyan_glazed_terracotta|1.4|mineable/pickaxe|8421084|1
cyan_shulker_box|2|mineable/pickaxe|0|1
cyan_stained_glass|0.3|default|0|1
cyan_stained_glass_pane|0.3|default|0|1
cyan_terracotta|1.25|mineable/pickaxe|8421084|1
cyan_wall_banner|1|mineable/axe|0|1
cyan_wool|0.8|wool|0|1
damaged_anvil|5|mineable/pickaxe|8421084|1
dandelion|0|plant|0|1
dark_oak_button|0.5|mineable/axe|0|1
dark_oak_door|3|mineable/axe|0|1
dark_oak_fence|2|mineable/axe|0|1
dark_oak_fence_gate|2|mineable/axe|0|1
dark_oak_hanging_sign|1|mineable/axe|0|1
dark_oak_leaves|0.2|leaves;mineable/hoe|0|1
dark_oak_log|2|mineable/axe|0|1
dark_oak_planks|2|mineable/axe|0|1
dark_oak_pressure_plate|0.5|mineable/axe|0|1
dark_oak_sapling|0|plant;mineable/axe|0|1
dark_oak_sign|1|mineable/axe|0|1
dark_oak_slab|2|mineable/axe|0|1
dark_oak_stairs|2|mineable/axe|0|1
dark_oak_trapdoor|3|mineable/axe|0|1
dark_oak_wall_hanging_sign|1|mineable/axe|0|1
dark_oak_wall_sign|1|mineable/axe|0|1
dark_oak_wood|2|mineable/axe|0|1
dark_prismarine|1.5|mineable/pickaxe|8421084|1
dark_prismarine_slab|1.5|mineable/pickaxe|8421084|1
dark_prismarine_stairs|1.5|mineable/pickaxe|8421084|1
daylight_detector|0.2|mineable/axe|0|1
dead_brain_coral|0|mineable/pickaxe|8421084|1
dead_brain_coral_block|1.5|mineable/pickaxe|8421084|1
dead_brain_coral_fan|0|mineable/pickaxe|8421084|1
dead_brain_coral_wall_fan|0|mineable/pickaxe|8421084|1
dead_bubble_coral|0|mineable/pickaxe|8421084|1
dead_bubble_coral_block|1.5|mineable/pickaxe|8421084|1
dead_bubble_coral_fan|0|mineable/pickaxe|8421084|1
dead_bubble_coral_wall_fan|0|mineable/pickaxe|8421084|1
dead_bush|0|plant;mineable/axe|0|1
dead_fire_coral|0|mineable/pickaxe|8421084|1
dead_fire_coral_block|1.5|mineable/pickaxe|8421084|1
dead_fire_coral_fan|0|mineable/pickaxe|8421084|1
dead_fire_coral_wall_fan|0|mineable/pickaxe|8421084|1
dead_horn_coral|0|mineable/pickaxe|8421084|1
dead_horn_coral_block|1.5|mineable/pickaxe|8421084|1
dead_horn_coral_fan|0|mineable/pickaxe|8421084|1
dead_horn_coral_wall_fan|0|mineable/pickaxe|8421084|1
dead_tube_coral|0|mineable/pickaxe|8421084|1
dead_tube_coral_block|1.5|mineable/pickaxe|8421084|1
dead_tube_coral_fan|0|mineable/pickaxe|8421084|1
dead_tube_coral_wall_fan|0|mineable/pickaxe|8421084|1
decorated_pot|0|default|0|1
deepslate|3|mineable/pickaxe|8421084|1
deepslate_brick_slab|3.5|mineable/pickaxe|8421084|1
deepslate_brick_stairs|3.5|mineable/pickaxe|8421084|1
deepslate_brick_wall|3.5|mineable/pickaxe|8421084|1
deepslate_bricks|3.5|mineable/pickaxe|8421084|1
deepslate_coal_ore|4.5|mineable/pickaxe|8421084|1
deepslate_copper_ore|4.5|incorrect_for_wooden_tool|8420080|1
deepslate_diamond_ore|4.5|incorrect_for_wooden_tool|8420000|1
deepslate_emerald_ore|4.5|incorrect_for_wooden_tool|8420000|1
deepslate_gold_ore|4.5|incorrect_for_wooden_tool|8420000|1
deepslate_iron_ore|4.5|incorrect_for_wooden_tool|8420080|1
deepslate_lapis_ore|4.5|incorrect_for_wooden_tool|8420080|1
deepslate_redstone_ore|4.5|incorrect_for_wooden_tool|8420000|1
deepslate_tile_slab|3.5|mineable/pickaxe|8421084|1
deepslate_tile_stairs|3.5|mineable/pickaxe|8421084|1
deepslate_tile_wall|3.5|mineable/pickaxe|8421084|1
deepslate_tiles|3.5|mineable/pickaxe|8421084|1
detector_rail|0.7|mineable/pickaxe|0|1
diamond_block|5|incorrect_for_wooden_tool|8420000|1
diamond_ore|3|incorrect_for_wooden_tool|8420000|1
diorite|1.5|mineable/pickaxe|8421084|1
diorite_slab|1.5|mineable/pickaxe|8421084|1
diorite_stairs|1.5|mineable/pickaxe|8421084|1
diorite_wall|1.5|mineable/pickaxe|8421084|1
dirt|0.5|mineable/shovel|0|1
dirt_path|0.65|mineable/shovel|0|1
dispenser|3.5|mineable/pickaxe|8421084|1
dragon_egg|3|default|0|1
dragon_head|1|default|0|1
dragon_wall_head|1|default|0|1
dried_kelp_block|0.5|mineable/hoe|0|1
dripstone_block|1.5|mineable/pickaxe|8421084|1
dropper|3.5|mineable/pickaxe|8421084|1
emerald_block|5|incorrect_for_wooden_tool|8420000|1
emerald_ore|3|incorrect_for_wooden_tool|8420000|1
enchanting_table|5|mineable/pickaxe|8421084|1
end_gateway|-1|default|0|0
end_portal|-1|default|0|0
end_portal_frame|-1|default|0|0
end_rod|0|default|0|1
end_stone|3|mineable/pickaxe|8421084|1
end_stone_brick_slab|3|mineable/pickaxe|8421084|1
end_stone_brick_stairs|3|mineable/pickaxe|8421084|1
end_stone_brick_wall|3|mineable/pickaxe|8421084|1
end_stone_bricks|3|mineable/pickaxe|8421084|1
ender_chest|22.5|mineable/pickaxe|8421084|1
exposed_chiseled_copper|3|incorrect_for_wooden_tool|8420080|1
exposed_copper|3|incorrect_for_wooden_tool|8420080|1
exposed_copper_bulb|3|incorrect_for_wooden_tool|8420080|1
exposed_copper_door|3|incorrect_for_wooden_tool|8420080|1
exposed_copper_grate|3|incorrect_for_wooden_tool|8420080|1
exposed_copper_trapdoor|3|incorrect_for_wooden_tool|8420080|1
exposed_cut_copper|3|incorrect_for_wooden_tool|8420080|1
exposed_cut_copper_slab|3|incorrect_for_wooden_tool|8420080|1
exposed_cut_copper_stairs|3|incorrect_for_wooden_tool|8420080|1
farmland|0.6|mineable/shovel|0|1
fern|0|plant;mineable/axe|0|1
fire|0|default|0|1
fire_coral|0|default|0|1
fire_coral_block|1.5|mineable/pickaxe|8421084|1
fire_coral_fan|0|default|0|1
fire_coral_wall_fan|0|default|0|1
fletching_table|2.5|mineable/axe|0|1
flower_pot|0|default|0|1
flowering_azalea|0|plant;mineable/axe|0|1
flowering_azalea_leaves|0.2|leaves;mineable/hoe|0|1
frogspawn|0|default|0|1
frosted_ice|0.5|default|0|1
furnace|3.5|mineable/pickaxe|8421084|1
gilded_blackstone|1.5|mineable/pickaxe|8421084|1
glass|0.3|default|0|1
glass_pane|0.3|default|0|1
glow_lichen|0.2|vine_or_glow_lichen;plant;mineable/axe|0|1
glowstone|0.3|default|0|1
gold_block|3|incorrect_for_wooden_tool|8420000|1
gold_ore|3|incorrect_for_wooden_tool|8420000|1
granite|1.5|mineable/pickaxe|8421084|1
granite_slab|1.5|mineable/pickaxe|8421084|1
granite_stairs|1.5|mineable/pickaxe|8421084|1
granite_wall|1.5|mineable/pickaxe|8421084|1
grass_block|0.6|mineable/shovel|0|1
gravel|0.6|mineable/shovel|0|1
gray_banner|1|mineable/axe|0|1
gray_bed|0.2|default|0|1
gray_candle|0.1|default|0|1
gray_candle_cake|0.5|default|0|1
gray_carpet|0.1|default|0|1
gray_concrete|1.8|mineable/pickaxe|8421084|1
gray_concrete_powder|0.5|mineable/shovel|0|1
gray_glazed_terracotta|1.4|mineable/pickaxe|8421084|1
gray_shulker_box|2|mineable/pickaxe|0|1
gray_stained_glass|0.3|default|0|1
gray_stained_glass_pane|0.3|default|0|1
gray_terracotta|1.25|mineable/pickaxe|8421084|1
gray_wall_banner|1|mineable/axe|0|1
gray_wool|0.8|wool|0|1
green_banner|1|mineable/axe|0|1
green_bed|0.2|default|0|1
green_candle|0.1|default|0|1
green_candle_cake|0.5|default|0|1
green_carpet|0.1|default|0|1
green_concrete|1.8|mineable/pickaxe|8421084|1
green_concrete_powder|0.5|mineable/shovel|0|1
green_glazed_terracotta|1.4|mineable/pickaxe|8421084|1
green_shulker_box|2|mineable/pickaxe|0|1
green_stained_glass|0.3|default|0|1
green_stained_glass_pane|0.3|default|0|1
green_terracotta|1.25|mineable/pickaxe|8421084|1
green_wall_banner|1|mineable/axe|0|1
green_wool|0.8|wool|0|1
grindstone|2|mineable/pickaxe|8421084|1
hanging_roots|0|plant;mineable/axe|0|1
hay_block|0.5|mineable/hoe|0|1
heavy_core|10|mineable/pickaxe|0|1
heavy_weighted_pressure_plate|0.5|mineable/pickaxe|8421084|1
honey_block|0|default|0|1
honeycomb_block|0.6|default|0|1
hopper|3|mineable/pickaxe|8421084|1
horn_coral|0|default|0|1
horn_coral_block|1.5|mineable/pickaxe|8421084|1
horn_coral_fan|0|default|0|1
horn_coral_wall_fan|0|default|0|1
ice|0.5|mineable/pickaxe|0|1
infested_chiseled_stone_bricks|0.75|mineable/pickaxe|0|1
infested_cobblestone|1|mineable/pickaxe|0|1
infested_cracked_stone_bricks|0.75|mineable/pickaxe|0|1
infested_deepslate|1.5|mineable/pickaxe|0|1
infested_mossy_stone_bricks|0.75|mineable/pickaxe|0|1
infested_stone|0.75|mineable/pickaxe|0|1
infested_stone_bricks|0.75|mineable/pickaxe|0|1
iron_bars|5|mineable/pickaxe|8421084|1
iron_block|5|incorrect_for_wooden_tool|8420080|1
iron_door|5|mineable/pickaxe|8421084|1
iron_ore|3|incorrect_for_wooden_tool|8420080|1
iron_trapdoor|5|mineable/pickaxe|8421084|1
jack_o_lantern|1|gourd;mineable/axe|0|1
jigsaw|-1|default|0|0
jukebox|2|mineable/axe|0|1
jungle_button|0.5|mineable/axe|0|1
jungle_door|3|mineable/axe|0|1
jungle_fence|2|mineable/axe|0|1
jungle_fence_gate|2|mineable/axe|0|1
jungle_hanging_sign|1|mineable/axe|0|1
jungle_leaves|0.2|leaves;mineable/hoe|0|1
jungle_log|2|mineable/axe|0|1
jungle_planks|2|mineable/axe|0|1
jungle_pressure_plate|0.5|mineable/axe|0|1
jungle_sapling|0|plant;mineable/axe|0|1
jungle_sign|1|mineable/axe|0|1
jungle_slab|2|mineable/axe|0|1
jungle_stairs|2|mineable/axe|0|1
jungle_trapdoor|3|mineable/axe|0|1
jungle_wall_hanging_sign|1|mineable/axe|0|1
jungle_wall_sign|1|mineable/axe|0|1
jungle_wood|2|mineable/axe|0|1
kelp|0|default|0|1
kelp_plant|0|default|0|1
ladder|0.4|mineable/axe|0|1
lantern|3.5|mineable/pickaxe|8421084|1
lapis_block|3|incorrect_for_wooden_tool|8420080|1
lapis_ore|3|incorrect_for_wooden_tool|8420080|1
large_amethyst_bud|1.5|mineable/pickaxe|0|1
large_fern|0|plant;mineable/axe|0|1
lava|100|default|0|1
lava_cauldron|2|mineable/pickaxe|8421084|1
lectern|2.5|mineable/axe|0|1
lever|0.5|default|0|1
light|-1|default|0|0
light_blue_banner|1|mineable/axe|0|1
light_blue_bed|0.2|default|0|1
light_blue_candle|0.1|default|0|1
light_blue_candle_cake|0.5|default|0|1
light_blue_carpet|0.1|default|0|1
light_blue_concrete|1.8|mineable/pickaxe|8421084|1
light_blue_concrete_powder|0.5|mineable/shovel|0|1
light_blue_glazed_terracotta|1.4|mineable/pickaxe|8421084|1
light_blue_shulker_box|2|mineable/pickaxe|0|1
light_blue_stained_glass|0.3|default|0|1
light_blue_stained_glass_pane|0.3|default|0|1
light_blue_terracotta|1.25|mineable/pickaxe|8421084|1
light_blue_wall_banner|1|mineable/axe|0|1
light_blue_wool|0.8|wool|0|1
light_gray_banner|1|mineable/axe|0|1
light_gray_bed|0.2|default|0|1
light_gray_candle|0.1|default|0|1
light_gray_candle_cake|0.5|default|0|1
light_gray_carpet|0.1|default|0|1
light_gray_concrete|1.8|mineable/pickaxe|8421084|1
light_gray_concrete_powder|0.5|mineable/shovel|0|1
light_gray_glazed_terracotta|1.4|mineable/pickaxe|8421084|1
light_gray_shulker_box|2|mineable/pickaxe|0|1
light_gray_stained_glass|0.3|default|0|1
light_gray_stained_glass_pane|0.3|default|0|1
light_gray_terracotta|1.25|mineable/pickaxe|8421084|1
light_gray_wall_banner|1|mineable/axe|0|1
light_gray_wool|0.8|wool|0|1
light_weighted_pressure_plate|0.5|mineable/pickaxe|8421084|1
lightning_rod|3|incorrect_for_wooden_tool|8420080|1
lilac|0|plant|0|1
lily_of_the_valley|0|plant|0|1
lily_pad|0|plant;mineable/axe|0|1
lime_banner|1|mineable/axe|0|1
lime_bed|0.2|default|0|1
lime_candle|0.1|default|0|1
lime_candle_cake|0.5|default|0|1
lime_carpet|0.1|default|0|1
lime_concrete|1.8|mineable/pickaxe|8421084|1
lime_concrete_powder|0.5|mineable/shovel|0|1
lime_glazed_terracotta|1.4|mineable/pickaxe|8421084|1
lime_shulker_box|2|mineable/pickaxe|0|1
lime_stained_glass|0.3|default|0|1
lime_stained_glass_pane|0.3|default|0|1
lime_terracotta|1.25|mineable/pickaxe|8421084|1
lime_wall_banner|1|mineable/axe|0|1
lime_wool|0.8|wool|0|1
lodestone|3.5|mineable/pickaxe|8421084|1
loom|2.5|mineable/axe|0|1
magenta_banner|1|mineable/axe|0|1
magenta_bed|0.2|default|0|1
magenta_candle|0.1|default|0|1
magenta_candle_cake|0.5|default|0|1
magenta_carpet|0.1|default|0|1
magenta_concrete|1.8|mineable/pickaxe|8421084|1
magenta_concrete_powder|0.5|mineable/shovel|0|1
magenta_glazed_terracotta|1.4|mineable/pickaxe|8421084|1
magenta_shulker_box|2|mineable/pickaxe|0|1
magenta_stained_glass|0.3|default|0|1
magenta_stained_glass_pane|0.3|default|0|1
magenta_terracotta|1.25|mineable/pickaxe|8421084|1
magenta_wall_banner|1|mineable/axe|0|1
magenta_wool|0.8|wool|0|1
magma_block|0.5|mineable/pickaxe|8421084|1
mangrove_button|0.5|mineable/axe|0|1
mangrove_door|3|mineable/axe|0|1
mangrove_fence|2|mineable/axe|0|1
mangrove_fence_gate|2|mineable/axe|0|1
mangrove_hanging_sign|1|mineable/axe|0|1
mangrove_leaves|0.2|leaves;mineable/hoe|0|1
mangrove_log|2|mineable/axe|0|1
mangrove_planks|2|mineable/axe|0|1
mangrove_pressure_plate|0.5|mineable/axe|0|1
mangrove_propagule|0|plant;mineable/axe|0|1
mangrove_roots|0.7|mineable/axe|0|1
mangrove_sign|1|mineable/axe|0|1
mangrove_slab|2|mineable/axe|0|1
mangrove_stairs|2|mineable/axe|0|1
mangrove_trapdoor|3|mineable/axe|0|1
mangrove_wall_hanging_sign|1|mineable/axe|0|1
mangrove_wall_sign|1|mineable/axe|0|1
mangrove_wood|2|mineable/axe|0|1
medium_amethyst_bud|1.5|mineable/pickaxe|0|1
melon|1|gourd;mineable/axe|0|1
melon_stem|0|plant;mineable/axe|0|1
moss_block|0.1|mineable/hoe|0|1
moss_carpet|0.1|plant|0|1
mossy_cobblestone|2|mineable/pickaxe|8421084|1
mossy_cobblestone_slab|2|mineable/pickaxe|8421084|1
mossy_cobblestone_stairs|2|mineable/pickaxe|8421084|1
mossy_cobblestone_wall|2|mineable/pickaxe|8421084|1
mossy_stone_brick_slab|1.5|mineable/pickaxe|8421084|1
mossy_stone_brick_stairs|1.5|mineable/pickaxe|8421084|1
mossy_stone_brick_wall|1.5|mineable/pickaxe|8421084|1
mossy_stone_bricks|1.5|mineable/pickaxe|8421084|1
moving_piston|-1|default|0|0
mud|0.5|mineable/shovel|0|1
mud_brick_slab|1.5|mineable/pickaxe|8421084|1
mud_brick_stairs|1.5|mineable/pickaxe|8421084|1
mud_brick_wall|1.5|mineable/pickaxe|8421084|1
mud_bricks|1.5|mineable/pickaxe|8421084|1
muddy_mangrove_roots|0.7|mineable/shovel|0|1
mushroom_stem|0.2|mineable/axe|0|1
mycelium|0.6|mineable/shovel|0|1
nether_brick_fence|2|mineable/pickaxe|8421084|1
nether_brick_slab|2|mineable/pickaxe|8421084|1
nether_brick_stairs|2|mineable/pickaxe|8421084|1
nether_brick_wall|2|mineable/pickaxe|8421084|1
nether_bricks|2|mineable/pickaxe|8421084|1
nether_gold_ore|3|mineable/pickaxe|8421084|1
nether_portal|-1|default|0|0
nether_quartz_ore|3|mineable/pickaxe|8421084|1
nether_sprouts|0|plant|0|1
nether_wart|0|plant;mineable/axe|0|1
nether_wart_block|1|mineable/hoe|0|1
netherite_block|50|incorrect_for_wooden_tool|8400000|1
netherrack|0.4|mineable/pickaxe|8421084|1
note_block|0.8|mineable/axe|0|1
oak_button|0.5|mineable/axe|0|1
oak_door|3|mineable/axe|0|1
oak_fence|2|mineable/axe|0|1
oak_fence_gate|2|mineable/axe|0|1
oak_hanging_sign|1|mineable/axe|0|1
oak_leaves|0.2|leaves;mineable/hoe|0|1
oak_log|2|mineable/axe|0|1
oak_planks|2|mineable/axe|0|1
oak_pressure_plate|0.5|mineable/axe|0|1
oak_sapling|0|plant;mineable/axe|0|1
oak_sign|1|mineable/axe|0|1
oak_slab|2|mineable/axe|0|1
oak_stairs|2|mineable/axe|0|1
oak_trapdoor|3|mineable/axe|0|1
oak_wall_hanging_sign|1|mineable/axe|0|1
oak_wall_sign|1|mineable/axe|0|1
oak_wood|2|mineable/axe|0|1
observer|3|mineable/pickaxe|8421084|1
obsidian|50|incorrect_for_wooden_tool|8400000|1
ochre_froglight|0.3|default|0|1
orange_banner|1|mineable/axe|0|1
orange_bed|0.2|default|0|1
orange_candle|0.1|default|0|1
orange_candle_cake|0.5|default|0|1
orange_carpet|0.1|default|0|1
orange_concrete|1.8|mineable/pickaxe|8421084|1
orange_concrete_powder|0.5|mineable/shovel|0|1
orange_glazed_terracotta|1.4|mineable/pickaxe|8421084|1
orange_shulker_box|2|mineable/pickaxe|0|1
orange_stained_glass|0.3|default|0|1
orange_stained_glass_pane|0.3|default|0|1
orange_terracotta|1.25|mineable/pickaxe|8421084|1
orange_tulip|0|plant|0|1
orange_wall_banner|1|mineable/axe|0|1
orange_wool|0.8|wool|0|1
oxeye_daisy|0|plant|0|1
oxidized_chiseled_copper|3|incorrect_for_wooden_tool|8420080|1
oxidized_copper|3|incorrect_for_wooden_tool|8420080|1
oxidized_copper_bulb|3|incorrect_for_wooden_tool|8420080|1
oxidized_copper_door|3|incorrect_for_wooden_tool|8420080|1
oxidized_copper_grate|3|incorrect_for_wooden_tool|8420080|1
oxidized_copper_trapdoor|3|incorrect_for_wooden_tool|8420080|1
oxidized_cut_copper|3|incorrect_for_wooden_tool|8420080|1
oxidized_cut_copper_slab|3|incorrect_for_wooden_tool|8420080|1
oxidized_cut_copper_stairs|3|incorrect_for_wooden_tool|8420080|1
packed_ice|0.5|mineable/pickaxe|0|1
packed_mud|1|mineable/pickaxe|0|1
pearlescent_froglight|0.3|default|0|1
peony|0|plant|0|1
petrified_oak_slab|2|mineable/pickaxe|8421084|1
piglin_head|1|default|0|1
piglin_wall_head|1|default|0|1
pink_banner|1|mineable/axe|0|1
pink_bed|0.2|default|0|1
pink_candle|0.1|default|0|1
pink_candle_cake|0.5|default|0|1
pink_carpet|0.1|default|0|1
pink_concrete|1.8|mineable/pickaxe|8421084|1
pink_concrete_powder|0.5|mineable/shovel|0|1
pink_glazed_terracotta|1.4|mineable/pickaxe|8421084|1
pink_petals|0|plant|0|1
pink_shulker_box|2|mineable/pickaxe|0|1
pink_stained_glass|0.3|default|0|1
pink_stained_glass_pane|0.3|default|0|1
pink_terracotta|1.25|mineable/pickaxe|8421084|1
pink_tulip|0|plant|0|1
pink_wall_banner|1|mineable/axe|0|1
pink_wool|0.8|wool|0|1
piston|1.5|mineable/pickaxe|0|1
piston_head|1.5|mineable/pickaxe|0|1
pitcher_crop|0|plant|0|1
pitcher_plant|0|plant|0|1
player_head|1|default|0|1
player_wall_head|1|default|0|1
podzol|0.5|mineable/shovel|0|1
pointed_dripstone|1.5|mineable/pickaxe|0|1
polished_andesite|1.5|mineable/pickaxe|8421084|1
polished_andesite_slab|1.5|mineable/pickaxe|8421084|1
polished_andesite_stairs|1.5|mineable/pickaxe|8421084|1
polished_basalt|1.25|mineable/pickaxe|8421084|1
polished_blackstone|2|mineable/pickaxe|8421084|1
polished_blackstone_brick_slab|2|mineable/pickaxe|8421084|1
polished_blackstone_brick_stairs|1.5|mineable/pickaxe|8421084|1
polished_blackstone_brick_wall|1.5|mineable/pickaxe|8421084|1
polished_blackstone_bricks|1.5|mineable/pickaxe|8421084|1
polished_blackstone_button|0.5|mineable/pickaxe|0|1
polished_blackstone_pressure_plate|0.5|mineable/pickaxe|8421084|1
polished_blackstone_slab|2|mineable/pickaxe|8421084|1
polished_blackstone_stairs|2|mineable/pickaxe|8421084|1
polished_blackstone_wall|2|mineable/pickaxe|8421084|1
polished_deepslate|3.5|mineable/pickaxe|8421084|1
polished_deepslate_slab|3.5|mineable/pickaxe|8421084|1
polished_deepslate_stairs|3.5|mineable/pickaxe|8421084|1
polished_deepslate_wall|3.5|mineable/pickaxe|8421084|1
polished_diorite|1.5|mineable/pickaxe|8421084|1
polished_diorite_slab|1.5|mineable/pickaxe|8421084|1
polished_diorite_stairs|1.5|mineable/pickaxe|8421084|1
polished_granite|1.5|mineable/pickaxe|8421084|1
polished_granite_slab|1.5|mineable/pickaxe|8421084|1
polished_granite_stairs|1.5|mineable/pickaxe|8421084|1
polished_tuff|1.5|mineable/pickaxe|8421084|1
polished_tuff_slab|1.5|mineable/pickaxe|8421084|1
polished_tuff_stairs|1.5|mineable/pickaxe|8421084|1
polished_tuff_wall|1.5|mineable/pickaxe|8421084|1
poppy|0|plant|0|1
potatoes|0|plant;mineable/axe|0|1
potted_acacia_sapling|0|default|0|1
potted_allium|0|default|0|1
potted_azalea_bush|0|default|0|1
potted_azure_bluet|0|default|0|1
potted_bamboo|0|default|0|1
potted_birch_sapling|0|default|0|1
potted_blue_orchid|0|default|0|1
potted_brown_mushroom|0|default|0|1
potted_cactus|0|default|0|1
potted_cherry_sapling|0|default|0|1
potted_cornflower|0|default|0|1
potted_crimson_fungus|0|default|0|1
potted_crimson_roots|0|default|0|1
potted_dandelion|0|default|0|1
potted_dark_oak_sapling|0|default|0|1
potted_dead_bush|0|default|0|1
potted_fern|0|default|0|1
potted_flowering_azalea_bush|0|default|0|1
potted_jungle_sapling|0|default|0|1
potted_lily_of_the_valley|0|default|0|1
potted_mangrove_propagule|0|default|0|1
potted_oak_sapling|0|default|0|1
potted_orange_tulip|0|default|0|1
potted_oxeye_daisy|0|default|0|1
potted_pink_tulip|0|default|0|1
potted_poppy|0|default|0|1
potted_red_mushroom|0|default|0|1
potted_red_tulip|0|default|0|1
potted_spruce_sapling|0|default|0|1
potted_torchflower|0|default|0|1
potted_warped_fungus|0|default|0|1
potted_warped_roots|0|default|0|1
potted_white_tulip|0|default|0|1
potted_wither_rose|0|default|0|1
powder_snow|0.25|default|0|1
powder_snow_cauldron|2|mineable/pickaxe|8421084|1
powered_rail|0.7|mineable/pickaxe|0|1
prismarine|1.5|mineable/pickaxe|8421084|1
prismarine_brick_slab|1.5|mineable/pickaxe|8421084|1
prismarine_brick_stairs|1.5|mineable/pickaxe|8421084|1
prismarine_bricks|1.5|mineable/pickaxe|8421084|1
prismarine_slab|1.5|mineable/pickaxe|8421084|1
prismarine_stairs|1.5|mineable/pickaxe|8421084|1
prismarine_wall|1.5|mineable/pickaxe|8421084|1
pumpkin|1|gourd;mineable/axe|0|1
pumpkin_stem|0|plant;mineable/axe|0|1
purple_banner|1|mineable/axe|0|1
purple_bed|0.2|default|0|1
purple_candle|0.1|default|0|1
purple_candle_cake|0.5|default|0|1
purple_carpet|0.1|default|0|1
purple_concrete|1.8|mineable/pickaxe|8421084|1
purple_concrete_powder|0.5|mineable/shovel|0|1
purple_glazed_terracotta|1.4|mineable/pickaxe|8421084|1
purple_shulker_box|2|mineable/pickaxe|0|1
purple_stained_glass|0.3|default|0|1
purple_stained_glass_pane|0.3|default|0|1
purple_terracotta|1.25|mineable/pickaxe|8421084|1
purple_wall_banner|1|mineable/axe|0|1
purple_wool|0.8|wool|0|1
purpur_block|1.5|mineable/pickaxe|8421084|1
purpur_pillar|1.5|mineable/pickaxe|8421084|1
purpur_slab|2|mineable/pickaxe|8421084|1
purpur_stairs|1.5|mineable/pickaxe|8421084|1
quartz_block|0.8|mineable/pickaxe|8421084|1
quartz_bricks|0.8|mineable/pickaxe|8421084|1
quartz_pillar|0.8|mineable/pickaxe|8421084|1
quartz_slab|2|mineable/pickaxe|8421084|1
quartz_stairs|0.8|mineable/pickaxe|8421084|1
rail|0.7|mineable/pickaxe|0|1
raw_copper_block|5|incorrect_for_wooden_tool|8420080|1
raw_gold_block|5|incorrect_for_wooden_tool|8420000|1
raw_iron_block|5|incorrect_for_wooden_tool|8420080|1
red_banner|1|mineable/axe|0|1
red_bed|0.2|default|0|1
red_candle|0.1|default|0|1
red_candle_cake|0.5|default|0|1
red_carpet|0.1|default|0|1
red_concrete|1.8|mineable/pickaxe|8421084|1
red_concrete_powder|0.5|mineable/shovel|0|1
red_glazed_terracotta|1.4|mineable/pickaxe|8421084|1
red_mushroom|0|plant;mineable/axe|0|1
red_mushroom_block|0.2|mineable/axe|0|1
red_nether_brick_slab|2|mineable/pickaxe|8421084|1
red_nether_brick_stairs|2|mineable/pickaxe|8421084|1
red_nether_brick_wall|2|mineable/pickaxe|8421084|1
red_nether_bricks|2|mineable/pickaxe|8421084|1
red_sand|0.5|mineable/shovel|0|1
red_sandstone|0.8|mineable/pickaxe|8421084|1
red_sandstone_slab|2|mineable/pickaxe|8421084|1
red_sandstone_stairs|0.8|mineable/pickaxe|8421084|1
red_sandstone_wall|0.8|mineable/pickaxe|8421084|1
red_shulker_box|2|mineable/pickaxe|0|1
red_stained_glass|0.3|default|0|1
red_stained_glass_pane|0.3|default|0|1
red_terracotta|1.25|mineable/pickaxe|8421084|1
red_tulip|0|plant|0|1
red_wall_banner|1|mineable/axe|0|1
red_wool|0.8|wool|0|1
redstone_block|5|mineable/pickaxe|8421084|1
redstone_lamp|0.3|default|0|1
redstone_ore|3|incorrect_for_wooden_tool|8420000|1
redstone_torch|0|default|0|1
redstone_wall_torch|0|default|0|1
redstone_wire|0|default|0|1
reinforced_deepslate|55|default|0|1
repeater|0|default|0|1
repeating_command_block|-1|default|0|0
respawn_anchor|50|incorrect_for_wooden_tool|8400000|1
rooted_dirt|0.5|mineable/shovel|0|1
rose_bush|0|plant|0|1
sand|0.5|mineable/shovel|0|1
sandstone|0.8|mineable/pickaxe|8421084|1
sandstone_slab|2|mineable/pickaxe|8421084|1
sandstone_stairs|0.8|mineable/pickaxe|8421084|1
sandstone_wall|0.8|mineable/pickaxe|8421084|1
scaffolding|0|mineable/axe|0|1
sculk|0.2|mineable/hoe|0|1
sculk_catalyst|3|mineable/hoe|0|1
sculk_sensor|1.5|mineable/hoe|0|1
sculk_shrieker|3|mineable/hoe|0|1
sculk_vein|0.2|mineable/hoe|0|1
sea_lantern|0.3|default|0|1
sea_pickle|0|default|0|1
seagrass|0|default|0|1
short_grass|0|plant;mineable/axe|0|1
shroomlight|1|mineable/hoe|0|1
shulker_box|2|mineable/pickaxe|0|1
skeleton_skull|1|default|0|1
skeleton_wall_skull|1|default|0|1
slime_block|0|default|0|1
small_amethyst_bud|1.5|mineable/pickaxe|0|1
small_dripleaf|0|plant;mineable/axe|0|1
smithing_table|2.5|mineable/axe|0|1
smoker|3.5|mineable/pickaxe|8421084|1
smooth_basalt|1.25|mineable/pickaxe|8421084|1
smooth_quartz|2|mineable/pickaxe|8421084|1
smooth_quartz_slab|2|mineable/pickaxe|8421084|1
smooth_quartz_stairs|2|mineable/pickaxe|8421084|1
smooth_red_sandstone|2|mineable/pickaxe|8421084|1
smooth_red_sandstone_slab|2|mineable/pickaxe|8421084|1
smooth_red_sandstone_stairs|2|mineable/pickaxe|8421084|1
smooth_sandstone|2|mineable/pickaxe|8421084|1
smooth_sandstone_slab|2|mineable/pickaxe|8421084|1
smooth_sandstone_stairs|2|mineable/pickaxe|8421084|1
smooth_stone|2|mineable/pickaxe|8421084|1
smooth_stone_slab|2|mineable/pickaxe|8421084|1
sniffer_egg|0.5|default|0|1
snow|0.1|mineable/shovel|4210842|1
snow_block|0.2|mineable/shovel|4210842|1
soul_campfire|2|mineable/axe|0|1
soul_fire|0|default|0|1
soul_lantern|3.5|mineable/pickaxe|8421084|1
soul_sand|0.5|mineable/shovel|0|1
soul_soil|0.5|mineable/shovel|0|1
soul_torch|0|default|0|1
soul_wall_torch|0|default|0|1
spawner|5|mineable/pickaxe|8421084|1
sponge|0.6|mineable/hoe|0|1
spore_blossom|0|plant;mineable/axe|0|1
spruce_button|0.5|mineable/axe|0|1
spruce_door|3|mineable/axe|0|1
spruce_fence|2|mineable/axe|0|1
spruce_fence_gate|2|mineable/axe|0|1
spruce_hanging_sign|1|mineable/axe|0|1
spruce_leaves|0.2|leaves;mineable/hoe|0|1
spruce_log|2|mineable/axe|0|1
spruce_planks|2|mineable/axe|0|1
spruce_pressure_plate|0.5|mineable/axe|0|1
spruce_sapling|0|plant;mineable/axe|0|1
spruce_sign|1|mineable/axe|0|1
spruce_slab|2|mineable/axe|0|1
spruce_stairs|2|mineable/axe|0|1
spruce_trapdoor|3|mineable/axe|0|1
spruce_wall_hanging_sign|1|mineable/axe|0|1
spruce_wall_sign|1|mineable/axe|0|1
spruce_wood|2|mineable/axe|0|1
sticky_piston|1.5|mineable/pickaxe|0|1
stone|1.5|mineable/pickaxe|8421084|1
stone_brick_slab|2|mineable/pickaxe|8421084|1
stone_brick_stairs|1.5|mineable/pickaxe|8421084|1
stone_brick_wall|1.5|mineable/pickaxe|8421084|1
stone_bricks|1.5|mineable/pickaxe|8421084|1
stone_button|0.5|mineable/pickaxe|0|1
stone_pressure_plate|0.5|mineable/pickaxe|8421084|1
stone_slab|2|mineable/pickaxe|8421084|1
stone_stairs|1.5|mineable/pickaxe|8421084|1
stonecutter|3.5|mineable/pickaxe|8421084|1
stripped_acacia_log|2|mineable/axe|0|1
stripped_acacia_wood|2|mineable/axe|0|1
stripped_bamboo_block|2|mineable/axe|0|1
stripped_birch_log|2|mineable/axe|0|1
stripped_birch_wood|2|mineable/axe|0|1
stripped_cherry_log|2|mineable/axe|0|1
stripped_cherry_wood|2|mineable/axe|0|1
stripped_crimson_hyphae|2|mineable/axe|0|1
stripped_crimson_stem|2|mineable/axe|0|1
stripped_dark_oak_log|2|mineable/axe|0|1
stripped_dark_oak_wood|2|mineable/axe|0|1
stripped_jungle_log|2|mineable/axe|0|1
stripped_jungle_wood|2|mineable/axe|0|1
stripped_mangrove_log|2|mineable/axe|0|1
stripped_mangrove_wood|2|mineable/axe|0|1
stripped_oak_log|2|mineable/axe|0|1
stripped_oak_wood|2|mineable/axe|0|1
stripped_spruce_log|2|mineable/axe|0|1
stripped_spruce_wood|2|mineable/axe|0|1
stripped_warped_hyphae|2|mineable/axe|0|1
stripped_warped_stem|2|mineable/axe|0|1
structure_block|-1|default|0|0
structure_void|0|default|0|1
sugar_cane|0|plant;mineable/axe|0|1
sunflower|0|plant|0|1
suspicious_gravel|0.25|mineable/shovel|0|1
suspicious_sand|0.25|mineable/shovel|0|1
sweet_berry_bush|0|plant;mineable/axe|0|1
tall_grass|0|plant;mineable/axe|0|1
tall_seagrass|0|default|0|1
target|0.5|mineable/hoe|0|1
terracotta|1.25|mineable/pickaxe|8421084|1
tinted_glass|0.3|default|0|1
tnt|0|default|0|1
torch|0|default|0|1
torchflower|0|plant|0|1
torchflower_crop|0|plant|0|1
trapped_chest|2.5|mineable/axe|0|1
trial_spawner|50|default|0|1
tripwire|0|default|0|1
tripwire_hook|0|default|0|1
tube_coral|0|default|0|1
tube_coral_block|1.5|mineable/pickaxe|8421084|1
tube_coral_fan|0|default|0|1
tube_coral_wall_fan|0|default|0|1
tuff|1.5|mineable/pickaxe|8421084|1
tuff_brick_slab|1.5|mineable/pickaxe|8421084|1
tuff_brick_stairs|1.5|mineable/pickaxe|8421084|1
tuff_brick_wall|1.5|mineable/pickaxe|8421084|1
tuff_bricks|1.5|mineable/pickaxe|8421084|1
tuff_slab|1.5|mineable/pickaxe|8421084|1
tuff_stairs|1.5|mineable/pickaxe|8421084|1
tuff_wall|1.5|mineable/pickaxe|8421084|1
turtle_egg|0.5|default|0|1
twisting_vines|0|plant;mineable/axe|0|1
twisting_vines_plant|0|plant;mineable/axe|0|1
vault|50|default|0|1
verdant_froglight|0.3|default|0|1
vine|0.2|vine_or_glow_lichen;plant;mineable/axe|0|1
void_air|0|default|0|0
wall_torch|0|default|0|1
warped_button|0.5|mineable/axe|0|1
warped_door|3|mineable/axe|0|1
warped_fence|2|mineable/axe|0|1
warped_fence_gate|2|mineable/axe|0|1
warped_fungus|0|plant;mineable/axe|0|1
warped_hanging_sign|1|mineable/axe|0|1
warped_hyphae|2|mineable/axe|0|1
warped_nylium|0.4|mineable/pickaxe|8421084|1
warped_planks|2|mineable/axe|0|1
warped_pressure_plate|0.5|mineable/axe|0|1
warped_roots|0|plant|0|1
warped_sign|1|mineable/axe|0|1
warped_slab|2|mineable/axe|0|1
warped_stairs|2|mineable/axe|0|1
warped_stem|2|mineable/axe|0|1
warped_trapdoor|3|mineable/axe|0|1
warped_wall_hanging_sign|1|mineable/axe|0|1
warped_wall_sign|1|mineable/axe|0|1
warped_wart_block|1|mineable/hoe|0|1
water|100|default|0|1
water_cauldron|2|mineable/pickaxe|8421084|1
waxed_chiseled_copper|3|incorrect_for_wooden_tool|8420080|1
waxed_copper_block|3|incorrect_for_wooden_tool|8420080|1
waxed_copper_bulb|3|incorrect_for_wooden_tool|8420080|1
waxed_copper_door|3|incorrect_for_wooden_tool|8420080|1
waxed_copper_grate|3|incorrect_for_wooden_tool|8420080|1
waxed_copper_trapdoor|3|incorrect_for_wooden_tool|8420080|1
waxed_cut_copper|3|incorrect_for_wooden_tool|8420080|1
waxed_cut_copper_slab|3|incorrect_for_wooden_tool|8420080|1
waxed_cut_copper_stairs|3|incorrect_for_wooden_tool|8420080|1
waxed_exposed_chiseled_copper|3|incorrect_for_wooden_tool|8420080|1
waxed_exposed_copper|3|incorrect_for_wooden_tool|8420080|1
waxed_exposed_copper_bulb|3|incorrect_for_wooden_tool|8420080|1
waxed_exposed_copper_door|3|incorrect_for_wooden_tool|8420080|1
waxed_exposed_copper_grate|3|incorrect_for_wooden_tool|8420080|1
waxed_exposed_copper_trapdoor|3|incorrect_for_wooden_tool|8420080|1
waxed_exposed_cut_copper|3|incorrect_for_wooden_tool|8420080|1
waxed_exposed_cut_copper_slab|3|incorrect_for_wooden_tool|8420080|1
waxed_exposed_cut_copper_stairs|3|incorrect_for_wooden_tool|8420080|1
waxed_oxidized_chiseled_copper|3|incorrect_for_wooden_tool|8420080|1
waxed_oxidized_copper|3|incorrect_for_wooden_tool|8420080|1
waxed_oxidized_copper_bulb|3|incorrect_for_wooden_tool|8420080|1
waxed_oxidized_copper_door|3|incorrect_for_wooden_tool|8420080|1
waxed_oxidized_copper_grate|3|incorrect_for_wooden_tool|8420080|1
waxed_oxidized_copper_trapdoor|3|incorrect_for_wooden_tool|8420080|1
waxed_oxidized_cut_copper|3|incorrect_for_wooden_tool|8420080|1
waxed_oxidized_cut_copper_slab|3|incorrect_for_wooden_tool|8420080|1
waxed_oxidized_cut_copper_stairs|3|incorrect_for_wooden_tool|8420080|1
waxed_weathered_chiseled_copper|3|incorrect_for_wooden_tool|8420080|1
waxed_weathered_copper|3|incorrect_for_wooden_tool|8420080|1
waxed_weathered_copper_bulb|3|incorrect_for_wooden_tool|8420080|1
waxed_weathered_copper_door|3|incorrect_for_wooden_tool|8420080|1
waxed_weathered_copper_grate|3|incorrect_for_wooden_tool|8420080|1
waxed_weathered_copper_trapdoor|3|incorrect_for_wooden_tool|8420080|1
waxed_weathered_cut_copper|3|incorrect_for_wooden_tool|8420080|1
waxed_weathered_cut_copper_slab|3|incorrect_for_wooden_tool|8420080|1
waxed_weathered_cut_copper_stairs|3|incorrect_for_wooden_tool|8420080|1
weathered_chiseled_copper|3|incorrect_for_wooden_tool|8420080|1
weathered_copper|3|incorrect_for_wooden_tool|8420080|1
weathered_copper_bulb|3|incorrect_for_wooden_tool|8420080|1
weathered_copper_door|3|incorrect_for_wooden_tool|8420080|1
weathered_copper_grate|3|incorrect_for_wooden_tool|8420080|1
weathered_copper_trapdoor|3|incorrect_for_wooden_tool|8420080|1
weathered_cut_copper|3|incorrect_for_wooden_tool|8420080|1
weathered_cut_copper_slab|3|incorrect_for_wooden_tool|8420080|1
weathered_cut_copper_stairs|3|incorrect_for_wooden_tool|8420080|1
weeping_vines|0|plant;mineable/axe|0|1
weeping_vines_plant|0|plant;mineable/axe|0|1
wet_sponge|0.6|mineable/hoe|0|1
wheat|0|plant;mineable/axe|0|1
white_banner|1|mineable/axe|0|1
white_bed|0.2|default|0|1
white_candle|0.1|default|0|1
white_candle_cake|0.5|default|0|1
white_carpet|0.1|default|0|1
white_concrete|1.8|mineable/pickaxe|8421084|1
white_concrete_powder|0.5|mineable/shovel|0|1
white_glazed_terracotta|1.4|mineable/pickaxe|8421084|1
white_shulker_box|2|mineable/pickaxe|0|1
white_stained_glass|0.3|default|0|1
white_stained_glass_pane|0.3|default|0|1
white_terracotta|1.25|mineable/pickaxe|8421084|1
white_tulip|0|plant|0|1
white_wall_banner|1|mineable/axe|0|1
white_wool|0.8|wool|0|1
wither_rose|0|plant|0|1
wither_skeleton_skull|1|default|0|1
wither_skeleton_wall_skull|1|default|0|1
yellow_banner|1|mineable/axe|0|1
yellow_bed|0.2|default|0|1
yellow_candle|0.1|default|0|1
yellow_candle_cake|0.5|default|0|1
yellow_carpet|0.1|default|0|1
yellow_concrete|1.8|mineable/pickaxe|8421084|1
yellow_concrete_powder|0.5|mineable/shovel|0|1
yellow_glazed_terracotta|1.4|mineable/pickaxe|8421084|1
yellow_shulker_box|2|mineable/pickaxe|0|1
yellow_stained_glass|0.3|default|0|1
yellow_stained_glass_pane|0.3|default|0|1
yellow_terracotta|1.25|mineable/pickaxe|8421084|1
yellow_wall_banner|1|mineable/axe|0|1
yellow_wool|0.8|wool|0|1
zombie_head|1|default|0|1
zombie_wall_head|1|default|0|1"#;

#[derive(Clone, Copy, Debug)]
pub(in crate::live_session) struct VanillaBlockMiningMeta {
    pub(in crate::live_session) hardness: f32,
    pub(in crate::live_session) preferred_tool: Option<HarvestTool>,
    pub(in crate::live_session) harvest_mask: u64,
    pub(in crate::live_session) diggable: bool,
    /// The row's `material` column: the block's resolved `minecraft:` tag
    /// classes, semicolon-separated (`leaves;mineable/hoe`), exactly as
    /// `assets/blocks_1211.json` states them. Empty for a block with no row.
    pub(in crate::live_session) material: &'static str,
}

impl VanillaBlockMiningMeta {
    /// The row's tag classes as separate names.
    pub(in crate::live_session) fn material_tags(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.material
            .split(';')
            .filter(|tag| !tag.is_empty() && *tag != "default")
    }

    pub(in crate::live_session) fn has_material_tag(&self, tag: &str) -> bool {
        self.material_tags().any(|value| value == tag)
    }
}

pub(in crate::live_session) fn vanilla_mining_material_tool(material: &str) -> Option<HarvestTool> {
    if material == "incorrect_for_wooden_tool" || material.contains("mineable/pickaxe") {
        Some(HarvestTool::Pickaxe)
    } else if material.contains("mineable/axe") {
        Some(HarvestTool::Axe)
    } else if material.contains("mineable/shovel") {
        Some(HarvestTool::Shovel)
    } else if material.contains("mineable/hoe") {
        Some(HarvestTool::Hoe)
    } else {
        None
    }
}

/// Rows [`VANILLA_BLOCK_MINING_ROWS`] carried that this parser could not read,
/// counted once when the table is built.
///
/// The rows are generated, so a rejection means the pinned string and the
/// parser disagree; the count is mirrored into a warning and stays observable
/// instead of the row vanishing from the table.
pub(in crate::live_session) static VANILLA_BLOCK_MINING_REJECTED_ROWS: AtomicUsize =
    AtomicUsize::new(0);

/// How many pinned block rows were rejected while building the table.
///
/// Zero for a healthy pin; a non-zero value is a generator/parser mismatch that
/// [`vanilla_block_mining_table`] also logs.
pub fn vanilla_block_mining_rejected_rows() -> usize {
    VANILLA_BLOCK_MINING_REJECTED_ROWS.load(Ordering::Relaxed)
}

/// One `name|hardness|material|harvest-item-bitmask|diggable` row, or `None`
/// when a column is missing or unparseable.
pub(in crate::live_session) fn parse_vanilla_block_mining_row(
    row: &'static str,
) -> Option<(&'static str, VanillaBlockMiningMeta)> {
    let mut parts = row.split('|');
    let name = parts.next()?;
    let hardness = parts.next()?.parse::<f32>().ok()?;
    let material = parts.next()?;
    let harvest_mask = u64::from_str_radix(parts.next()?, 16).ok()?;
    let diggable = parts.next()? == "1";
    Some((
        name,
        VanillaBlockMiningMeta {
            hardness,
            preferred_tool: vanilla_mining_material_tool(material),
            harvest_mask,
            diggable,
            material,
        },
    ))
}

/// The generated rows indexed by block path, built once per process.
///
/// [`VANILLA_BLOCK_MINING_ROWS`] is the `assets/blocks_1211.json` columns as a
/// pinned string, so this index adds a single parse and no content of its own.
/// Every lookup is a `BTreeMap` search instead of a scan of all 1 060 rows,
/// which matters because the looking-at HUD resolves one per frame.
///
/// A row that fails [`parse_vanilla_block_mining_row`] is counted in
/// [`vanilla_block_mining_rejected_rows`] and logged (first few verbatim, then
/// a summary), so a broken pin is visible instead of silently shrinking the
/// table.
pub(in crate::live_session) fn vanilla_block_mining_table(
) -> &'static BTreeMap<&'static str, VanillaBlockMiningMeta> {
    /// Rows echoed verbatim before the summary line, so a broken pin does not
    /// flood the log.
    const MAX_LOGGED_MINING_ROW_REJECTS: usize = 5;

    static TABLE: OnceLock<BTreeMap<&'static str, VanillaBlockMiningMeta>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let rows = VANILLA_BLOCK_MINING_ROWS.split('\n');
        let mut table = BTreeMap::new();
        let mut seen = 0usize;
        let mut rejected = 0usize;
        for (index, row) in rows.enumerate() {
            seen += 1;
            match parse_vanilla_block_mining_row(row) {
                Some((name, meta)) => {
                    table.insert(name, meta);
                }
                None => {
                    rejected += 1;
                    if rejected <= MAX_LOGGED_MINING_ROW_REJECTS {
                        eprintln!(
                            "megu-client mining: pinned block row {index} failed to parse: {row:?}"
                        );
                    }
                }
            }
        }
        VANILLA_BLOCK_MINING_REJECTED_ROWS.store(rejected, Ordering::Relaxed);
        if rejected > 0 {
            eprintln!(
                "megu-client mining: {rejected} of {seen} pinned block rows rejected; \
                 {} blocks indexed",
                table.len()
            );
        }
        table
    })
}

/// Exact 1.21.1 hardness, preferred tool family, correct-tool item set,
/// diggability and tag classes for a vanilla block, all read from
/// [`VANILLA_BLOCK_MINING_ROWS`] (the generated `assets/blocks_1211.json`
/// columns); a block with no row is a modded or unknown id and answers the
/// conservative 1.5-second hand-mining fallback with **no** tool family.
///
/// The old keyword heuristic that guessed a family from name substrings is
/// gone: a modded block's `mineable/<tool>` membership is a block tag the
/// client only knows once the server's `update_tags` reaches `WorldState`
/// (the same tag-transport debt `surface_kind_by_name` documents), so until
/// then the honest answer is "no fact" rather than a substring guess.
pub(in crate::live_session) fn vanilla_block_mining_meta(block_id: &str) -> VanillaBlockMiningMeta {
    vanilla_block_mining_table()
        .get(canonical_block_path(block_id))
        .copied()
        .unwrap_or(VanillaBlockMiningMeta {
            hardness: 1.5,
            preferred_tool: None,
            harvest_mask: 0,
            diggable: true,
            material: "",
        })
}

pub(in crate::live_session) fn vanilla_tool_harvest_bit(item_id: i32) -> u64 {
    if (818..=847).contains(&item_id) {
        1u64 << (item_id - 818)
    } else if item_id == 983 {
        1u64 << 40
    } else {
        0
    }
}

pub(in crate::live_session) fn canonical_block_path(block_id: &str) -> &str {
    block_state_base_name(block_id)
        .rsplit(':')
        .next()
        .unwrap_or(block_id)
}

/// `(tool family, vanilla speed)` for a held tiered tool.
pub(in crate::live_session) fn mining_tool_facts(item_name: &str) -> (Option<HarvestTool>, f32) {
    let path = item_name.rsplit(':').next().unwrap_or(item_name);
    let kind = if path.ends_with("_pickaxe") {
        Some(HarvestTool::Pickaxe)
    } else if path.ends_with("_axe") {
        Some(HarvestTool::Axe)
    } else if path.ends_with("_shovel") {
        Some(HarvestTool::Shovel)
    } else if path.ends_with("_hoe") {
        Some(HarvestTool::Hoe)
    } else {
        None
    };
    let speed = if path.starts_with("netherite_") {
        9.0
    } else if path.starts_with("diamond_") {
        8.0
    } else if path.starts_with("iron_") {
        6.0
    } else if path.starts_with("stone_") {
        4.0
    } else if path.starts_with("golden_") {
        12.0
    } else if path.starts_with("wooden_") || path == "shears" {
        2.0
    } else {
        1.0
    };
    (
        kind,
        if kind.is_some() || path == "shears" {
            speed
        } else {
            1.0
        },
    )
}

/// `#minecraft:sword_efficient` membership, read from the block's `material`
/// tag column instead of a name list.
///
/// The pinned 1.21.1 tag resolves to exactly the blocks carrying one of the
/// four plant-family material classes `assets/blocks_1211.json` records
/// (`plant`, `leaves`, `gourd`, `vine_or_glow_lichen`) — every one of the
/// tag's 87 members, and no block outside it; the tag artifact itself is what
/// the unit test compares against. A block without a row is modded, and the
/// leaf naming convention is the only mods-generic signal there, matching how
/// `surface_kind_by_name` treats a modded climbable.
pub(in crate::live_session) fn sword_efficient_block(
    meta: &VanillaBlockMiningMeta,
    path: &str,
) -> bool {
    const SWORD_EFFICIENT_MATERIAL_CLASSES: [&str; 4] =
        ["plant", "leaves", "gourd", "vine_or_glow_lichen"];
    if meta.material.is_empty() {
        return path.ends_with("_leaves");
    }
    SWORD_EFFICIENT_MATERIAL_CLASSES
        .iter()
        .any(|class| meta.has_material_tag(class))
}

/// The `minecraft:tool` component half of vanilla `Player.getDestroySpeed`:
/// shears and swords carry block-specific rules, while tiered tools use their
/// material speed only against the block's preferred tool family.
///
/// The block classes those rules name are the row's material tags, not block
/// names: `coweb` is the shears-instant class the artifact spells for cobweb,
/// and `leaves`/`wool`/`vine_or_glow_lichen` are the other shears rules. A
/// block without a row keeps the leaf/wool naming convention mods share.
///
/// `#minecraft:sword_instantly_mines` (bamboo and its sapling) is the one tag
/// neither the material column nor any loaded registry carries; it stays a
/// two-name literal until an extractor emits that tag's membership.
pub(in crate::live_session) fn mining_item_destroy_speed(
    item_name: &str,
    meta: &VanillaBlockMiningMeta,
    path: &str,
    tool_kind: Option<HarvestTool>,
    tier_speed: f32,
    effective_tool: bool,
) -> f32 {
    let item = item_name.rsplit(':').next().unwrap_or(item_name);
    let required_tool = meta.preferred_tool;
    if item == "shears" {
        return if meta.has_material_tag("coweb") || path.ends_with("_leaves") {
            15.0
        } else if meta.has_material_tag("wool") || path.ends_with("_wool") {
            5.0
        } else if meta.has_material_tag("vine_or_glow_lichen") {
            2.0
        } else {
            1.0
        };
    }
    if item.ends_with("_sword") {
        return if meta.has_material_tag("coweb") {
            15.0
        } else if matches!(path, "bamboo" | "bamboo_sapling") {
            f32::MAX
        } else if sword_efficient_block(meta, path) {
            1.5
        } else {
            1.0
        };
    }
    if tool_kind.is_some() && required_tool.is_some() && effective_tool {
        tier_speed
    } else {
        1.0
    }
}

/// The looking-at HUD's harvest-tool hint for a block id.
///
/// Vanilla answers this from the block's `#minecraft:mineable/<tool>` tag
/// class, which `assets/blocks_1211.json` records per block and
/// [`vanilla_block_mining_meta`] resolves; a block with no row is modded and
/// reports no family rather than a guessed one. (That tag is what a mod's own
/// datapack carries, and the client has no `update_tags` ingestion yet — the
/// same tag-transport debt `surface_kind_by_name` names — so the HUD shows no
/// hint for it instead of a substring guess that would be wrong for
/// `andesite_lamp`-style names.)
pub(in crate::live_session) fn preferred_harvest_tool(block_id: &str) -> Option<HarvestTool> {
    vanilla_block_mining_meta(block_id).preferred_tool
}
