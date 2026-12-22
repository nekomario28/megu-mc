package dev.megu.tools;

import java.lang.reflect.*;
import java.nio.file.*;
import java.util.*;

/**
 * Pinned 1.21.1 per-block and per-item behaviour facts, read from the live registries.
 *
 * <p>The server used to carry these as hand-written literal tables in Rust
 * ({@code RS_PUSH_*_BLOCKS}, the note-block instrument match, the container-size match,
 * the food/composter/fuel matches). Every one of them is the same class of debt: a copy of a
 * fact the jar already owns. This probe reads the owning object instead:
 *
 * <ul>
 *   <li>{@code pushReaction} — {@code BlockBehaviour.BlockStateBase.pushReaction}, the field
 *       {@code BlockStateBase.getPistonPushReaction()} returns. Vanilla sets it from
 *       {@code BlockBehaviour.Properties.pushReaction(...)}.</li>
 *   <li>{@code instrument} — {@code BlockStateBase.instrument}, the field
 *       {@code BlockStateBase.instrument()} returns, set by
 *       {@code BlockBehaviour.Properties.instrument(...)}. Blocks that never set one answer
 *       {@code HARP}.</li>
 *   <li>{@code blockEntityType} — the {@code BlockEntityType} whose {@code validBlocks} set
 *       lists the block, keyed by its registry id.</li>
 *   <li>{@code containerSlots} — {@code Container.getContainerSize()} on the block entity the
 *       type creates, or 0 when the block entity is not a {@code Container} or the block has
 *       no block entity.</li>
 *   <li>{@code friction} — {@code BlockBehaviour.getFriction()}, the value
 *       {@code BlockBehaviour.Properties.friction(...)} sets and {@code Entity.move} reads as
 *       the ground friction. Blocks that never set one answer the builder's own {@code 0.6F}.</li>
 *   <li>{@code redstoneComponent} — {@code BlockStateBase.isSignalSource()} (vanilla's own
 *       "this state emits a redstone signal") OR membership of a redstone device class, whose
 *       identity is the nearest common ancestor of the registered blocks each family must
 *       cover. See the {@code redstone components} section for the exact families.</li>
 *   <li>{@code suspiciousStewEffects} — {@code SuspiciousEffectHolder.getSuspiciousEffects()},
 *       the {@code SuspiciousStewEffects} component `crafting_special_suspiciousstew` copies
 *       into the stew, with each entry's {@code MobEffect} resolved to its registry key and
 *       its {@code duration} in game ticks. Asked of every registered block that implements
 *       the interface, so the flower set is the jar's.</li>
 *   <li>{@code walkPathLand} — {@code BlockStateBase.isPathfindable(PathComputationType.LAND)},
 *       the last predicate {@code WalkNodeEvaluator.getPathTypeFromState} consults (it answers
 *       {@code BLOCKED} when that predicate is false and {@code OPEN}/{@code WATER} when it is
 *       true). Read for all 26,684 states, then folded into the smallest rule that reproduces
 *       every state of the block: a constant, a boolean property the answer follows
 *       ({@code open} on doors, trapdoors and gates), or an integer property threshold
 *       ({@code layers < 5} on snow).</li>
 *   <li>{@code placementFacing} — {@code Block.getStateForPlacement(BlockPlaceContext)} for the
 *       block's own class, probed with a context whose horizontal direction is fixed and whose
 *       clicked face takes each of the six directions, and classified against how vanilla's
 *       formula relates {@code FACING} to those inputs. See the {@code placement facing}
 *       section for the vocabulary and the anchors.</li>
 *   <li>{@code canBeReplaced} — {@code BlockStateBase.canBeReplaced()}, the predicate a placement
 *       asks before it overrides a cell (the three airs, the fluids, both grasses, the ferns, the
 *       seagrasses, snow, fire, the vines, a glow lichen, a root, a sprout, {@code structure_void}
 *       and the light block). Read once, because the column is the same for every state of every
 *       block.</li>
 *   <li>{@code isFallingBlock} — membership of vanilla's falling-block class, the nearest common
 *       ancestor of the registered blocks that fall when unsupported (sand, red sand, gravel, the
 *       anvils, the concrete powders, the dragon egg). Suspicious sand and suspicious gravel are
 *       brushable blocks and do not fall, so they stay out.</li>
 *   <li>{@code isRedstoneConductor} — {@code BlockStateBase.isRedstoneConductor(BlockGetter,
 *       BlockPos)} against {@code EmptyBlockGetter.INSTANCE}: the full cube a signal travels
 *       through, which is why glass, tinted glass, glowstone, a sea lantern, ice, TNT, a piston, a
 *       beacon and an observer are not conductors.</li>
 *   <li>{@code isSolidRender} — {@code BlockStateBase.isSolidRender(BlockGetter, BlockPos)} against
 *       the same empty getter: the solid full-cube renderer, which glass, chain, lantern, ladder,
 *       hopper, cauldron, conduit, lily pad, bamboo and scaffolding are not.</li>
 *   <li>{@code isSuffocating} — {@code BlockStateBase.isSuffocating(BlockGetter, BlockPos)}: the
 *       block an entity suffocates inside and the planting/spawn surfaces the server's checks
 *       ask about.</li>
 *   <li>{@code fireOdds} — {@code FireBlock.getIgniteOdds(BlockState)} and
 *       {@code FireBlock.getBurnOdds(BlockState)} for the block's default state, i.e. the two
 *       numbers {@code FireBlock.setFlammable} installed for it. Asked of every block, so the
 *       flammable set (planks, logs, wool, leaves, carpets, TNT, hay, the dried kelp block,
 *       bookshelves, bamboo, the small plants) is the jar's.</li>
 *   <li>{@code nutrition}/{@code saturation} — the {@code FoodProperties} record the item's
 *       {@code DataComponents.FOOD} default carries.</li>
 *   <li>{@code composterChance} — {@code ComposterBlock.COMPOSTABLES}'s value for the item.</li>
 *   <li>{@code burnTicks} — {@code AbstractFurnaceBlockEntity.getFuel()}'s value for the item.</li>
 *   <li>{@code blocksMotion} — {@code BlockStateBase.blocksMotion()}, the predicate the collision
 *       and spawn paths read: {@code isSolid()} minus {@code COBWEB} and {@code BAMBOO_SAPLING},
 *       which are solid without stopping motion. Resolved by its answers, so the two exclusions are
 *       the anchors that identify it and it is not mistaken for {@code isSolid}.</li>
 *   <li>{@code shapeCheckBlock} — membership of {@code StructurePiece.SHAPE_CHECK_BLOCKS}, the
 *       eleven blocks a structure piece re-asks its shape for after placing. The set is neither a
 *       tag nor a suffix family (a cherry fence, a soul torch and a glass pane stay out), so the
 *       whole ordered list is pinned.</li>
 *   <li>{@code overridesUpdateShape} — whether the block's own class (or a class between it and
 *       {@code BlockBehaviour}) declares {@code BlockBehaviour.updateShape(BlockState, Direction,
 *       BlockState, LevelAccessor, BlockPos, BlockPos)} instead of inheriting it. A property of
 *       the class hierarchy, so it is answered by walking to the declaring class, not by naming
 *       blocks.</li>
 *   <li>{@code randomizableContainer} — whether the block's block entity implements
 *       {@code RandomizableContainer} (the interface that carries a loot table). Resolved as the
 *       one interface every loot-carrying container implements and no plain container does;
 *       {@code decorated_pot} is why it is the interface and not
 *       {@code RandomizableContainerBlockEntity}.</li>
 *   <li>{@code legacyIronGolemFloorBlocked} — {@code SpawnUtil.Strategy.LEGACY_IRON_GOLEM
 *       .canSpawnOn} negated, with the cell above fixed to {@code air} (the state the caller's
 *       spawn loop passes): vanilla's answer to "may a village summon put a golem on this block".
 *       The blacklist half (cobweb, cactus, a glass pane, conduit, ice, TNT, glowstone, a beacon,
 *       a sea lantern, frosted ice, tinted glass, glass, every stained glass and pane, every
 *       leaves block) and the solidity half are one predicate, so the column carries both.</li>
 * </ul>
 *
 * <p>Four registry-wide tables are emitted as their own row kinds, because they are not per-block
 * columns: {@code BC} — {@code BasaltColumnsFeature}'s ten cannot-place-on blocks in jar order;
 * {@code BR} — {@code BlackstoneReplacementStructureProcessor.INSTANCE}'s twenty-three
 * from-to block swaps; {@code BBC} — {@code BossEvent.BossBarColor}'s seven serialized names in
 * ordinal order; {@code CF} — {@code ChatFormatting}'s twenty-two serialized names in ordinal
 * order. The two name lists carry ordinals on the wire, so the order is the fact.
 *
 * <p>Everything is discovered by behaviour, not by obfuscated member name: the two state fields
 * are found by looking for a field whose enum type carries the constant
 * ({@code PUSH_ONLY} / {@code DIDGERIDOO}), the valid-block set is the one {@code Set} field
 * on {@code BlockEntityType}, the shape-check set is the one {@code Set} field on
 * {@code StructurePiece}, the basalt list is the one {@code List} field on
 * {@code BasaltColumnsFeature}, the blackstone map is the one {@code Map} field on
 * {@code BlackstoneReplacementStructureProcessor}, the two packet-name accessors are resolved by
 * the answers they give, {@code RandomizableContainer} is resolved by the interface sets of the
 * anchor containers' block entities, and the golem strategy is resolved by the anchors that only
 * the deprecated constant answers. Only the class names the mappings pin
 * ({@code dfy} = Block, {@code dtb$a} = BlockStateBase, {@code dqj} = BlockEntityType,
 * {@code bqk} = Container, {@code jz} = Registry, {@code lt} = BuiltInRegistries,
 * {@code cul} = Item, {@code kq} = DataComponents, {@code cpr} = FoodProperties,
 * {@code dhj} = ComposterBlock, {@code dpv} = AbstractFurnaceBlockEntity, {@code dcc} =
 * BlockGetter, {@code dcl} = EmptyBlockGetter, {@code ejv} = StructurePiece, {@code ebi} =
 * BasaltColumnsFeature, {@code ems} = BlackstoneReplacementStructureProcessor, {@code bqh$a} =
 * BossEvent.BossBarColor, {@code n} = ChatFormatting, {@code azk} = StringRepresentable,
 * {@code azh$a} = SpawnUtil.Strategy, {@code aqu} = ServerLevel) are spelled here, plus one
 * member name: {@code isSuffocating}, whose only same-signature neighbour
 * ({@code isViewBlocking}) answers identically for 1,058 of the 1,060 blocks, so no anchor set can
 * separate them — the pinned mappings' name is used and the two blocks that do separate them are
 * anchored instead.
 *
 * <p>Row format: {@code B TAB name TAB pushReaction TAB instrument TAB blockEntityType[-]
 * TAB containerSlots TAB friction TAB openSound[-] TAB closeSound[-] TAB redstoneComponent
 * TAB suspiciousStewEffects TAB walkPathLand TAB placementFacing TAB canBeReplaced TAB
 * isFallingBlock TAB isRedstoneConductor TAB isSolidRender TAB isSuffocating TAB fireOdds[-]
 * TAB blocksMotion TAB shapeCheckBlock TAB overridesUpdateShape TAB randomizableContainer TAB
 * legacyIronGolemFloorBlocked}, {@code I TAB protocolId TAB name TAB nutrition[-] TAB
 * saturation[-] TAB composterChance[-] TAB burnTicks[-]}, {@code BC TAB block} per basalt
 * cannot-place-on block, {@code BR TAB from TAB to} per blackstone replacement, {@code BBC TAB
 * name} per boss-bar colour and {@code CF TAB name} per chat formatting. Item rows are emitted in
 * {@code Item.getId} order, i.e. the protocol item registry order, so the extractor can check the
 * exported ids are dense.
 *
 * <p>{@code suspiciousStewEffects} is {@code -} for a block that is not a
 * {@code SuspiciousEffectHolder}, else {@code effect=duration} entries joined by {@code ;}.
 * {@code walkPathLand} is {@code =true}/{@code =false} for a block whose states all answer the
 * same, {@code <property>=<true|false>} for one whose states follow a boolean property and
 * {@code <property><<bound>} for one that follows an integer property below a bound.
 * {@code placementFacing} is one of {@code opposite_horizontal}, {@code horizontal},
 * {@code right_horizontal}, {@code left_horizontal}, {@code clicked_face}, {@code vertical_up},
 * {@code vertical_down}, {@code fixed_<direction>}, {@code probe_dependent} or {@code none}, and
 * {@code -} for a block whose default state carries no {@code facing} property.
 * {@code fireOdds} is {@code ignite,burn} for a block {@code FireBlock.bootStrap} made flammable
 * and {@code -} for one it did not.
 *
 * <p>The anchors at the end pin every column: a shifted field, a swapped enum, or a container
 * that resolved against the wrong block entity fails the run instead of writing a plausible
 * table.
 */
public class BlockBehaviourFactsOracle {
    static final String[] PUSH_CONSTANTS = {"NORMAL", "DESTROY", "BLOCK", "IGNORE", "PUSH_ONLY"};
    static final String[] INSTRUMENT_CONSTANTS = {
        "HARP", "BASEDRUM", "SNARE", "HAT", "BASS", "FLUTE", "BELL", "GUITAR", "CHIME",
        "XYLOPHONE", "IRON_XYLOPHONE", "COW_BELL", "DIDGERIDOO", "BIT", "BANJO", "PLING",
        "ZOMBIE", "SKELETON", "CREEPER", "DRAGON", "WITHER_SKELETON", "PIGLIN", "CUSTOM_HEAD"
    };
    static final int BLOCK_COUNT = 1060;
    static final int ITEM_COUNT = 1333;
    /** The namespace every block-name row carries; the probe answers bare ids. */
    static final String PREFIX = "minecraft:";
    /**
     * The registered blocks each redstone device family must cover. The family class is the
     * nearest common ancestor of these witnesses, so a witness list that stops describing the
     * family (a reshuffled hierarchy) resolves to a wider or narrower class and fails the counts
     * below instead of silently mislabelling blocks.
     */
    static final String[][] REDSTONE_DEVICE_FAMILIES = {
        {"bell", "bell"},
        {"big_dripleaf", "big_dripleaf"},
        {"copper_bulb", "copper_bulb", "waxed_copper_bulb"},
        {"command_block", "command_block", "repeating_command_block", "chain_command_block"},
        {"crafter", "crafter"},
        {"dispenser", "dispenser", "dropper"},
        {"door", "oak_door", "iron_door", "waxed_copper_door"},
        {"fence_gate", "oak_fence_gate", "crimson_fence_gate"},
        {"hopper", "hopper"},
        {"note_block", "note_block"},
        {"piston", "piston", "sticky_piston"},
        {"rail", "powered_rail", "activator_rail"},
        {"redstone_lamp", "redstone_lamp"},
        {"structure_block", "structure_block"},
        {"tnt", "tnt"},
        {"trapdoor", "oak_trapdoor", "iron_trapdoor", "waxed_copper_trapdoor"},
        {"tripwire", "tripwire"},
    };
    /**
     * Blocks the derived column must answer {@code true} for: every vanilla signal source, diode,
     * powered device and redstone terminal. The first group is what the retired hand-written Rust
     * list carried by name; the rest is the coverage that list only reached through block tags
     * (`#minecraft:doors`, `#minecraft:buttons`, ...) or missed entirely.
     */
    static final String[] REDSTONE_COMPONENT_ANCHORS = {
        "redstone_wire", "redstone_block", "redstone_torch", "redstone_wall_torch", "lever",
        "repeater", "comparator", "redstone_lamp", "observer", "hopper", "dispenser", "dropper",
        "daylight_detector", "piston", "sticky_piston", "tnt", "note_block", "tripwire_hook",
        "tripwire", "trapped_chest", "crafter", "lectern", "lightning_rod", "jukebox",
        "sculk_sensor", "calibrated_sculk_sensor", "bell", "powered_rail", "activator_rail",
        "detector_rail", "structure_block", "command_block", "repeating_command_block",
        "chain_command_block", "copper_bulb", "exposed_copper_bulb", "weathered_copper_bulb",
        "oxidized_copper_bulb", "waxed_copper_bulb", "waxed_exposed_copper_bulb",
        "waxed_weathered_copper_bulb", "waxed_oxidized_copper_bulb", "target", "oak_button",
        "stone_button", "polished_blackstone_button", "oak_pressure_plate",
        "stone_pressure_plate", "light_weighted_pressure_plate",
        "heavy_weighted_pressure_plate", "oak_door", "iron_door", "waxed_copper_door",
        "oak_trapdoor", "iron_trapdoor", "oak_fence_gate", "crimson_fence_gate", "big_dripleaf",
    };
    /**
     * Blocks the derived column must answer {@code false} for. The `hasAnalogOutputSignal` group
     * is the boundary that matters: those blocks let a comparator *read* them, but they are not
     * redstone devices — nothing about them reacts to or carries a signal — so a redstone pass
     * must not be woken by their placement. `stone`/`water`/`ice`/`sponge` override
     * `neighborChanged` for support and fluid upkeep, not for redstone.
     */
    static final String[] REDSTONE_NEUTRAL_ANCHORS = {
        "stone", "dirt", "oak_planks", "air", "water", "glass", "oak_log", "sand", "chest",
        "ender_chest", "barrel", "furnace", "brewing_stand", "cake", "composter", "cauldron",
        "beehive", "bee_nest", "shulker_box", "decorated_pot", "chiseled_bookshelf",
        "respawn_anchor", "end_portal_frame", "ice", "frosted_ice", "sponge", "cactus", "rail",
        "piston_head", "moving_piston", "crafting_table", "enchanting_table", "white_bed",
    };
    /** Whole-column and per-family counts; a widened family or hook fails these, not a reader. */
    static final int REDSTONE_COMPONENT_COUNT = 123;
    static final String[][] REDSTONE_FAMILY_COUNTS = {
        {"_button", "13"}, {"_door", "20"}, {"_fence_gate", "11"}, {"_trapdoor", "20"},
        {"_pressure_plate", "15"}, {"copper_bulb", "8"},
    };
    /**
     * Every flower's suspicious stew effect, as (block, effect id without the namespace, game
     * ticks). This is the retired hand-written Rust table's whole content, so an effect that
     * resolves against the wrong registry, a duration read from the wrong entry or a flower
     * that stops implementing {@code SuspiciousEffectHolder} fails the run.
     */
    static final String[][] STEW_ANCHORS = {
        {"poppy", "night_vision", "100"},
        {"blue_orchid", "saturation", "7"},
        {"allium", "fire_resistance", "80"},
        {"azure_bluet", "blindness", "160"},
        {"red_tulip", "weakness", "180"},
        {"orange_tulip", "weakness", "180"},
        {"white_tulip", "weakness", "180"},
        {"pink_tulip", "weakness", "180"},
        {"oxeye_daisy", "regeneration", "160"},
        {"cornflower", "jump_boost", "120"},
        {"lily_of_the_valley", "poison", "240"},
        {"wither_rose", "wither", "160"},
        {"torchflower", "night_vision", "100"},
        {"dandelion", "saturation", "7"},
    };
    /** One entry per flower: a multi-effect flower is not vanilla in the pinned version. */
    static final int STEW_FLOWER_COUNT = 14;
    /**
     * The blocks the folded {@code walkPathLand} rule is pinned by, through both sides of the
     * boundary the server's LAND dispatch cares about: the passable partial shapes (a
     * carpet, a bud, a comparator, a turtle egg, a climbing ladder), the solid shapes that
     * block a path (stone, a slab, stairs, a moving piston), the fluid cases, and the three
     * families whose answer is their {@code open} property plus snow's layer threshold.
     */
    static final String[][] LAND_RULE_ANCHORS = {
        {"air", "=true"}, {"stone", "=false"}, {"oak_planks", "=false"},
        {"amethyst_cluster", "=true"}, {"azalea", "=true"}, {"flowering_azalea", "=true"},
        {"comparator", "=true"}, {"daylight_detector", "=true"}, {"repeater", "=true"},
        {"large_amethyst_bud", "=true"}, {"medium_amethyst_bud", "=true"},
        {"small_amethyst_bud", "=true"}, {"moss_carpet", "=true"}, {"white_carpet", "=true"},
        {"pitcher_crop", "=true"}, {"sculk_shrieker", "=true"}, {"turtle_egg", "=true"},
        {"ladder", "=true"}, {"water", "=true"}, {"lava", "=true"},
        {"oak_slab", "=false"}, {"oak_stairs", "=false"}, {"stone", "=false"},
        {"moving_piston", "=false"}, {"piston_head", "=false"},
        {"oak_trapdoor", "open=true"}, {"oak_door", "open=true"},
        {"oak_fence_gate", "open=true"}, {"iron_trapdoor", "open=true"},
        {"iron_door", "open=true"}, {"snow", "layers<5"},
    };
    /**
     * Counts of the folded rules over the whole registry. The three are exhaustive in the
     * pinned version: every block answers one constant except the 20 doors, 20 trapdoors and
     * 11 fence gates ({@code open}) and snow ({@code layers < 5}), and a block whose states
     * need any other rule fails the run rather than being folded into a constant.
     */
    static final int LAND_CONSTANT_COUNT = 1008;
    static final int LAND_OPEN_COUNT = 51;
    static final int LAND_LAYERS_COUNT = 1;
    /**
     * The placement vocabulary, pinned by the blocks each answer belongs to. The first group is
     * the retired hand-written Rust list (a furnace-class horizontal block faces the player, so
     * {@code getHorizontalDirection().getOpposite()}); the rest are the neighbours that must NOT
     * be classified with it: an anvil rotates clockwise, stairs, doors and fence gates keep the
     * horizontal direction itself, a dispenser and a piston take the nearest looking direction,
     * a shulker box takes the clicked face, an observer takes the nearest direction unflipped,
     * and a hopper flips the clicked face unless it is the top face.
     */
    static final String[][] PLACEMENT_FACING_ANCHORS = {
        {"furnace", "opposite_horizontal"}, {"smoker", "opposite_horizontal"},
        {"blast_furnace", "opposite_horizontal"}, {"stonecutter", "opposite_horizontal"},
        {"loom", "opposite_horizontal"}, {"lectern", "opposite_horizontal"},
        {"carved_pumpkin", "opposite_horizontal"}, {"jack_o_lantern", "opposite_horizontal"},
        {"end_portal_frame", "opposite_horizontal"}, {"bee_nest", "opposite_horizontal"},
        {"beehive", "opposite_horizontal"}, {"chiseled_bookshelf", "opposite_horizontal"},
        {"big_dripleaf", "opposite_horizontal"}, {"small_dripleaf", "opposite_horizontal"},
        {"white_glazed_terracotta", "opposite_horizontal"},
        {"black_glazed_terracotta", "opposite_horizontal"},
        {"chest", "opposite_horizontal"}, {"trapped_chest", "opposite_horizontal"},
        {"ender_chest", "opposite_horizontal"}, {"oak_trapdoor", "opposite_horizontal"},
        {"repeater", "opposite_horizontal"}, {"comparator", "opposite_horizontal"},
        {"pink_petals", "opposite_horizontal"}, {"vault", "opposite_horizontal"},
        {"anvil", "right_horizontal"}, {"chipped_anvil", "right_horizontal"},
        {"damaged_anvil", "right_horizontal"},
        {"oak_stairs", "horizontal"}, {"oak_door", "horizontal"},
        {"oak_fence_gate", "horizontal"}, {"campfire", "horizontal"},
        {"grindstone", "horizontal"}, {"decorated_pot", "horizontal"},
        {"calibrated_sculk_sensor", "horizontal"},
        {"dispenser", "vertical_up"}, {"dropper", "vertical_up"}, {"piston", "vertical_up"},
        {"sticky_piston", "vertical_up"}, {"barrel", "vertical_up"},
        {"observer", "vertical_down"},
        {"shulker_box", "clicked_face"}, {"white_shulker_box", "clicked_face"},
        {"hopper", "probe_dependent"},
        {"piston_head", "fixed_north"}, {"moving_piston", "fixed_north"},
    };
    /**
     * How many blocks carry each answer. Every block whose default state has a
     * {@code facing} property is classified, so the counts sum to the block count with one and
     * a bucket that moves fails the run.
     */
    static final String[][] PLACEMENT_FACING_COUNTS = {
        {"opposite_horizontal", "57"}, {"horizontal", "92"}, {"right_horizontal", "3"},
        {"left_horizontal", "0"}, {"clicked_face", "23"}, {"vertical_up", "8"},
        {"vertical_down", "1"}, {"fixed_north", "5"}, {"probe_dependent", "1"},
        {"none", "92"},
    };
    /**
     * {@code BlockStateBase.canBeReplaced()} anchors, from both sides of the predicate: the cells
     * a placement may overwrite (air, the fluids, both grasses, a fern, a seagrass, fire, snow, a
     * vine, a glow lichen, the light block, {@code structure_void}, the roots and sprouts) and the
     * ones it may not (stone, glass, planks, sand, TNT, a ladder, a hopper). No other zero-arg
     * {@code boolean} on the state answers this set, so the accessor is discovered, not spelled.
     */
    static final String[] CAN_BE_REPLACED_ANCHORS = {
        "air:true", "cave_air:true", "void_air:true", "water:true", "lava:true",
        "short_grass:true", "tall_grass:true", "fern:true", "large_fern:true", "dead_bush:true",
        "seagrass:true", "tall_seagrass:true", "fire:true", "soul_fire:true", "snow:true",
        "vine:true", "glow_lichen:true", "light:true", "structure_void:true", "bubble_column:true",
        "warped_roots:true", "crimson_roots:true", "nether_sprouts:true", "hanging_roots:true",
        "stone:false", "glass:false", "oak_planks:false", "sand:false", "tnt:false",
        "ladder:false", "hopper:false", "chest:false",
    };
    /** Blocks whose default state may be replaced: the whole set, so a widened hook fails here. */
    static final int CAN_BE_REPLACED_COUNT = 24;
    /**
     * The registered blocks that fall when unsupported, used to resolve vanilla's falling-block
     * class as their nearest common ancestor. Suspicious sand and suspicious gravel are
     * {@code BrushableBlock}s, not falling blocks, and are deliberately not witnesses.
     */
    static final String[] FALLING_BLOCK_WITNESSES = {
        "sand", "red_sand", "gravel", "anvil", "chipped_anvil", "white_concrete_powder",
        "dragon_egg",
    };
    /**
     * Blocks the resolved falling class must NOT cover. Stone, dirt, glass and the brushable
     * blocks answer false; a class that reached {@code Block} or {@code BrushableBlock} would
     * swallow one of them.
     */
    static final String[] FALLING_NEUTRAL_ANCHORS = {
        "stone", "dirt", "glass", "oak_planks", "suspicious_sand", "suspicious_gravel",
    };
    /** The falling set: sand, red sand, gravel, three anvils, the dragon egg, 16 powders. */
    static final int FALLING_BLOCK_COUNT = 23;
    /**
     * {@code isRedstoneConductor(EmptyBlockGetter.INSTANCE, BlockPos.ZERO)} anchors: the full
     * cubes a signal crosses, and the full cubes it does not — glass and tinted glass (the retired
     * Rust list's reason for existing), glowstone, a sea lantern, ice, TNT, a piston, a beacon and
     * an observer. {@code isSolidRender} and {@code isSuffocating} answer differently on the
     * leaked cases (TNT, a beacon, ice), so this set identifies exactly the conductor.
     */
    static final String[] REDSTONE_CONDUCTOR_ANCHORS = {
        "stone:true", "oak_planks:true", "cobblestone:true", "sand:true", "gravel:true",
        "white_concrete_powder:true", "packed_ice:true", "barrier:true", "white_wool:true",
        "tnt:false", "glass:false", "tinted_glass:false", "glowstone:false", "sea_lantern:false",
        "ice:false", "beacon:false", "piston:false", "sticky_piston:false", "observer:false",
        "air:false", "water:false", "oak_leaves:false",
    };
    static final int REDSTONE_CONDUCTOR_COUNT = 371;
    /**
     * {@code isSolidRender(EmptyBlockGetter.INSTANCE, BlockPos.ZERO)} anchors: the opaque full
     * cubes on one side, and the transparent, shaped or hollow ones on the other (glass, chain, a
     * lantern, a ladder, a hopper, a cauldron, a conduit, a lily pad, bamboo, scaffolding, an
     * anvil, a beacon, ice, leaves). {@code canOcclude} answers {@code true} for a beacon and ice
     * and {@code false} for a sea lantern, so the set separates this column from it too.
     */
    static final String[] SOLID_RENDER_ANCHORS = {
        "stone:true", "oak_planks:true", "cobblestone:true", "sand:true", "gravel:true",
        "tnt:true", "glowstone:true", "sea_lantern:true", "observer:true",
        "white_concrete_powder:true", "packed_ice:true",
        "glass:false", "tinted_glass:false", "chain:false", "lantern:false", "ladder:false",
        "hopper:false", "cauldron:false", "conduit:false", "lily_pad:false", "bamboo:false",
        "scaffolding:false", "anvil:false", "beacon:false", "ice:false", "oak_leaves:false",
        "air:false", "water:false",
    };
    static final int SOLID_RENDER_COUNT = 363;
    /**
     * {@code isSuffocating(EmptyBlockGetter.INSTANCE, BlockPos.ZERO)} anchors. They are answered
     * by two same-signature methods, {@code isSuffocating} and {@code isViewBlocking}; the pair is
     * pinned by {@link #SUFFOCATING_PAIR_DIFFERENCES} and the column by the mappings' name for
     * {@code isSuffocating}.
     */
    static final String[] SUFFOCATING_ANCHORS = {
        "stone:true", "oak_planks:true", "cobblestone:true", "sand:true", "tnt:true",
        "glowstone:true", "sea_lantern:true", "ice:true", "beacon:true", "barrier:true",
        "farmland:true", "packed_ice:true",
        "air:false", "water:false", "lava:false", "glass:false", "tinted_glass:false",
        "snow:false", "chain:false", "hopper:false", "cauldron:false", "cobweb:false",
        "oak_leaves:false", "scaffolding:false", "sea_pickle:false", "powder_snow:false",
        "cactus:false", "piston_head:false", "moving_piston:false",
    };
    static final int SUFFOCATING_COUNT = 390;
    /**
     * The only blocks where {@code isSuffocating} and {@code isViewBlocking} disagree, which is how
     * this probe proves it resolved the suffocating half of that pair and not the fog half.
     */
    static final String[] SUFFOCATING_PAIR_DIFFERENCES = {"trial_spawner", "vault"};
    /**
     * {@code FireBlock.getIgniteOdds}/{@code getBurnOdds} anchors: TNT (15/100), oak planks
     * (5/20), wool (30/60), short grass (60/100 = instant) and stone (0/0, never flammable). The
     * two accessors are told apart by their answers, so a swapped pair fails the run.
     */
    static final String[] FIRE_IGNITE_ANCHORS = {
        "tnt:15", "oak_planks:5", "white_wool:30", "short_grass:60", "stone:0",
    };
    static final String[] FIRE_BURN_ANCHORS = {
        "tnt:100", "oak_planks:20", "white_wool:60", "short_grass:100", "stone:0",
    };
    /** Blocks {@code FireBlock.bootStrap} made flammable: 174, the jar's whole set. */
    static final int FIRE_ODDS_COUNT = 174;
    /**
     * The four state predicates are read off the default state and carried as one boolean per
     * block, which is exact for every block whose states agree. These are the ones that do not:
     * a slab's {@code type=double} half is a full cube, a piston's {@code extended} head counts,
     * and snow's layers change its render solidity. The consumers get the default-state answer, so
     * the divergence is pinned here instead of being silently folded.
     */
    static final int SLAB_FAMILY_COUNT = 60;
    static final int PISTON_FAMILY_COUNT = 2;
    static final String[] STATE_VARIANT_PISTONS = {"piston", "sticky_piston"};
    /**
     * {@code BlockStateBase.blocksMotion()} anchors. The predicate is {@code isSolid()} with two
     * exclusions (a cobweb and a bamboo sapling are solid but do not stop motion), so the two
     * excluded blocks are the anchors that separate it from {@code isSolid()} — which answers
     * {@code true} for all three — and everything else pins the solid side. {@code bamboo} and
     * {@code ladder} are the pair that separates it from {@code hasCollision}: a bamboo stalk has
     * a collision shape and blocks motion, a ladder has one and does not.
     */
    static final String[] BLOCKS_MOTION_ANCHORS = {
        "stone:true", "cobblestone:true", "grass_block:true", "dirt_path:true", "hopper:true",
        "oak_fence_gate:true", "cobblestone_wall:true", "oak_pressure_plate:true",
        "stone_pressure_plate:true", "oak_fence:true", "nether_brick_fence:true",
        "iron_bars:true", "glass:true", "chest:true", "oak_slab:true", "oak_sign:true",
        "sand:true", "obsidian:true", "tnt:true", "piston:true", "moving_piston:true",
        "piston_head:true", "mud:true", "soul_sand:true", "honey_block:true",
        "composter:true", "cauldron:true", "water_cauldron:true", "bamboo:true",
        "oak_door:true", "oak_trapdoor:true", "barrier:true",
        "air:false", "cave_air:false", "void_air:false", "water:false", "lava:false",
        "ladder:false", "lily_pad:false", "snow:false", "sea_pickle:false",
        "scaffolding:false", "azalea:false", "flowering_azalea:false", "white_carpet:false",
        "moss_carpet:false", "powder_snow:false", "redstone_wire:false", "tripwire:false",
        "vine:false", "glow_lichen:false", "torch:false", "soul_torch:false", "kelp:false",
        "tall_seagrass:false", "sugar_cane:false", "nether_portal:false",
        "structure_void:false", "cobweb:false", "bamboo_sapling:false",
        "small_dripleaf:false", "big_dripleaf:false", "light:false",
    };
    /** Blocks the collision-carrying predicate must answer {@code true} for: 834 of 1,060. */
    static final int BLOCKS_MOTION_COUNT = 834;
    /**
     * {@code StructurePiece.SHAPE_CHECK_BLOCKS}, in the jar's own iteration order: the eleven
     * blocks a structure piece re-asks its shape for after placing. The set is not a tag (a cherry
     * fence, a soul torch and a glass pane are the neighbours that must stay out), which is why
     * the whole ordered list is pinned rather than only its size.
     */
    static final String[] SHAPE_CHECK_BLOCKS = {
        "nether_brick_fence", "torch", "wall_torch", "oak_fence", "spruce_fence",
        "dark_oak_fence", "acacia_fence", "birch_fence", "jungle_fence", "ladder", "iron_bars",
    };
    /** The blocks that must NOT be shape-checked, one per neighbouring family. */
    static final String[] SHAPE_CHECK_EXCLUDED = {
        "cherry_fence", "soul_torch", "glass_pane", "crimson_fence", "mangrove_fence",
        "copper_bulb", "stone",
    };
    /**
     * {@code BlockBehaviour.updateShape}'s override anchors, resolved by walking each block's
     * runtime class for the six-parameter declaration: a block whose own class (or a class between
     * it and {@code BlockBehaviour}) declares it re-asks its shape, and a block that inherits the
     * base declaration does not. {@code mud} and {@code piston} are the two neighbours a
     * name-shaped guess gets wrong (neither overrides it), and {@code barrier} and {@code
     * note_block} are the two blocks that do override it for a reason that is not a shape.
     */
    static final String[] UPDATE_SHAPE_OVERRIDE_ANCHORS = {
        "azalea:true", "flowering_azalea:true", "oak_fence:true", "nether_brick_fence:true",
        "torch:true", "soul_torch:true", "water:true", "lava:true", "sand:true", "chest:true",
        "oak_stairs:true", "fire:true", "cactus:true", "iron_bars:true", "kelp:true",
        "vine:true", "glow_lichen:true", "oak_slab:true", "grass_block:true", "soul_sand:true",
        "oak_door:true", "oak_trapdoor:true", "oak_fence_gate:true", "wheat:true",
        "mud_brick_wall:true", "barrier:true", "note_block:true",
        "stone:false", "dirt:false", "air:false", "obsidian:false", "mud:false",
        "oak_planks:false", "oak_log:false", "bedrock:false", "cobblestone:false",
        "glass:false", "piston:false", "honey_block:false", "sponge:false", "slime_block:false",
    };
    /** Blocks that override {@code updateShape}: 654 of 1,060. */
    static final int UPDATE_SHAPE_OVERRIDE_COUNT = 654;
    /**
     * The blocks whose block entity carries a loot table, used to resolve
     * {@code RandomizableContainer} as the one interface every positive anchor implements and no
     * negative one does. {@code decorated_pot} is the anchor that matters: it implements the
     * interface without extending {@code RandomizableContainerBlockEntity}, so a probe that looked
     * for the base class would miss it, and {@code furnace}/{@code brewing_stand}/{@code
     * ender_chest} are the containers a comparator can read that carry no loot table.
     */
    static final String[] RANDOMIZABLE_CONTAINER_POSITIVE = {
        "chest", "trapped_chest", "barrel", "hopper", "dispenser", "dropper", "shulker_box",
        "white_shulker_box", "decorated_pot", "crafter",
    };
    static final String[] RANDOMIZABLE_CONTAINER_NEGATIVE = {
        "furnace", "blast_furnace", "smoker", "brewing_stand", "ender_chest", "jukebox",
        "chiseled_bookshelf", "beacon", "campfire", "lectern", "stone",
    };
    /** Blocks whose block entity carries a loot table: 17 shulkers, 8 others. */
    static final int RANDOMIZABLE_CONTAINER_COUNT = 25;
    /**
     * {@code SpawnUtil.Strategy.LEGACY_IRON_GOLEM.canSpawnOn}'s answer for every block, with the
     * cell above fixed to {@code air}'s default state — the state the caller's spawn loop passes
     * (it requires the cell the golem stands in to be air or liquid). {@code blocked} is the
     * negation of {@code canSpawnOn}, i.e. "vanilla refuses this block as a golem floor".
     *
     * <p>The blacklist half answers {@code blocked} for cobweb, cactus, a glass pane, conduit,
     * ice, TNT, glowstone, a beacon, a sea lantern, frosted ice, tinted glass, glass, every stained
     * glass and pane, and every leaves block; the solidity half makes every non-solid block
     * blocked as well, except powder snow, which vanilla allows. The two strategy constants the
     * interface carries are told apart by these anchors: only the deprecated blacklist one answers
     * them, the other reads the level and fails the probe.
     */
    static final String[] LEGACY_IRON_GOLEM_BLOCKED_ANCHORS = {
        "cobweb:true", "cactus:true", "glass_pane:true", "conduit:true", "ice:true", "tnt:true",
        "glowstone:true", "beacon:true", "sea_lantern:true", "frosted_ice:true",
        "tinted_glass:true", "glass:true", "white_stained_glass:true",
        "white_stained_glass_pane:true", "oak_leaves:true",
        "stone:false", "dirt_path:false", "hopper:false", "powder_snow:false",
        "oak_slab:false", "sand:false", "mud:false", "gravel:false", "oak_planks:false",
    };
    /** Blocks vanilla refuses as an iron golem floor: 277 of 1,060. */
    static final int LEGACY_IRON_GOLEM_BLOCKED_COUNT = 277;
    /**
     * {@code BasaltColumnsFeature}'s "never build a column on this" list, in the jar's order:
     * exactly the ten blocks the feature refuses to place its base on.
     */
    static final String[] BASALT_CANNOT_PLACE_ON = {
        "lava", "bedrock", "magma_block", "soul_sand", "nether_bricks", "nether_brick_fence",
        "nether_brick_stairs", "nether_wart", "chest", "spawner",
    };
    /** Neighbours of that list that must stay out of it: the list is not a tag. */
    static final String[] BASALT_PLACEABLE = {
        "stone", "netherrack", "obsidian", "cobblestone", "blackstone", "basalt",
    };
    /**
     * {@code BlackstoneReplacementStructureProcessor.INSTANCE}'s map, in the jar's iteration
     * order: the twenty-three block swaps a bastion remnant applies. Every cobblestone-family
     * block collapses onto its blackstone counterpart, iron bars become chains, and the four
     * anchors below are the pairs a name-shaped guess gets wrong.
     */
    static final String[][] BLACKSTONE_REPLACEMENTS = {
        {"cobblestone", "blackstone"},
        {"cobblestone_slab", "blackstone_slab"},
        {"cobblestone_stairs", "blackstone_stairs"},
        {"cobblestone_wall", "blackstone_wall"},
        {"mossy_cobblestone", "blackstone"},
        {"mossy_cobblestone_slab", "blackstone_slab"},
        {"mossy_cobblestone_stairs", "blackstone_stairs"},
        {"mossy_cobblestone_wall", "blackstone_wall"},
        {"stone", "polished_blackstone"},
        {"stone_slab", "polished_blackstone_slab"},
        {"stone_stairs", "polished_blackstone_stairs"},
        {"smooth_stone_slab", "polished_blackstone_slab"},
        {"stone_bricks", "polished_blackstone_bricks"},
        {"stone_brick_slab", "polished_blackstone_brick_slab"},
        {"stone_brick_stairs", "polished_blackstone_brick_stairs"},
        {"stone_brick_wall", "polished_blackstone_brick_wall"},
        {"mossy_stone_bricks", "polished_blackstone_bricks"},
        {"mossy_stone_brick_slab", "polished_blackstone_brick_slab"},
        {"mossy_stone_brick_stairs", "polished_blackstone_brick_stairs"},
        {"mossy_stone_brick_wall", "polished_blackstone_brick_wall"},
        {"chiseled_stone_bricks", "chiseled_polished_blackstone"},
        {"cracked_stone_bricks", "cracked_polished_blackstone_bricks"},
        {"iron_bars", "chain"},
    };
    /**
     * {@code BossEvent.BossBarColor}'s serialized names in ordinal order: the seven colours the
     * boss-bar packet carries. The order is the enum's, not alphabetical, because the packet
     * carries the ordinal.
     */
    static final String[] BOSS_BAR_COLORS = {
        "pink", "blue", "red", "green", "yellow", "purple", "white",
    };
    /**
     * {@code ChatFormatting}'s serialized names in ordinal order: the sixteen colours the chat
     * packet carries as ordinals 0..15, the five modifiers after them, and {@code reset} last.
     */
    static final String[] CHAT_FORMATTINGS = {
        "black", "dark_blue", "dark_green", "dark_aqua", "dark_red", "dark_purple", "gold", "gray",
        "dark_gray", "blue", "green", "aqua", "red", "light_purple", "yellow", "white",
        "obfuscated", "bold", "strikethrough", "underline", "italic", "reset",
    };

    public static void main(String[] args) throws Exception {
        Class.forName("ab").getMethod("a").invoke(null);   // SharedConstants.tryDetectVersion
        Class.forName("akt").getMethod("a").invoke(null);  // Bootstrap.bootStrap

        Class<?> blockClass = Class.forName("dfy");
        Class<?> stateBase = Class.forName("dtb$a");
        Class<?> stateClass = Class.forName("dtc");
        Class<?> betClass = Class.forName("dqj");
        Class<?> containerClass = Class.forName("bqk");
        Class<?> posClass = Class.forName("jd");
        Class<?> registryClass = Class.forName("jz");
        Method registryKey = registryClass.getMethod("b", Object.class);
        Class<?> builtin = Class.forName("lt");
        Class<?> itemClass = Class.forName("cul");

        Field pushField = enumField(stateBase, "PUSH_ONLY");
        Field instrumentField = enumField(stateBase, "DIDGERIDOO");
        Method getBlock = zeroArity(stateBase, blockClass);
        Method defaultState = zeroArity(blockClass, stateClass);
        require(defaultState != null, "Block.defaultBlockState");

        // ---- blocks: one row per block, in Block.BLOCK_STATE_REGISTRY id order ----
        Object stateRegistry = blockClass.getField("q").get(null);
        LinkedHashMap<String, Object> states = new LinkedHashMap<>();
        LinkedHashMap<String, Object> blocksByName = new LinkedHashMap<>();
        IdentityHashMap<Object, String> blocks = new IdentityHashMap<>();
        for (Object state : (Iterable<?>) stateRegistry) {
            String text = state.toString();
            require(text.startsWith("Block{minecraft:"), "state text " + text);
            String name = text.substring("Block{minecraft:".length(), text.indexOf('}', 6));
            Object block = getBlock.invoke(state);
            blocks.putIfAbsent(block, name);
            blocksByName.putIfAbsent(name, block);
            Object previous = states.putIfAbsent(name, state);
            if (previous != null) {
                require(pushField.get(previous).toString().equals(pushField.get(state).toString()),
                        "pushReaction differs between states of " + name);
                require(instrumentField.get(previous).toString()
                                .equals(instrumentField.get(state).toString()),
                        "instrument differs between states of " + name);
            }
        }
        require(states.size() == BLOCK_COUNT, "block count " + states.size());
        require(blocks.size() == BLOCK_COUNT, "block identity count " + blocks.size());
        // The two state columns come off `BlockStateBase`; friction is a block-level fact, so
        // the accessor is resolved against the block objects and answered per block.
        FRICTION_ACCESSOR = frictionAccessor(blockClass, blocksByName);

        // ---- powerable open/close sounds ----
        // `DoorBlock.neighborChanged`/`TrapDoorBlock`/`FenceGateBlock` play their family's
        // `BlockSetType`/`WoodType` sound on an OPEN flip. The sound names live on the jar's
        // type objects; the accessors are discovered by the event name a reference instance
        // answers, never by obfuscated member name.
        Class<?> soundEventClass = Class.forName("avo");
        Class<?> doorClass = Class.forName("die");
        Class<?> trapdoorClass = Class.forName("dom");
        Class<?> gateClass = Class.forName("dix");
        Class<?> buttonClass = Class.forName("dgi");
        Class<?> plateClass = Class.forName("dfm");
        Class<?> chestClass = Class.forName("dhb");
        Class<?> enderChestClass = Class.forName("dip");
        Class<?> barrelClass = Class.forName("dfe");
        Class<?> shulkerBoxClass = Class.forName("dmy");
        Class<?> blockSetType = Class.forName("dtr");
        Class<?> woodType = Class.forName("dup");
        Class<?> soundEventsClass = Class.forName("avp");
        Object tntPrimed = soundEventsClass.getField("zy").get(null);
        Field doorTypeField = uniqueField(doorClass, blockSetType);
        Field trapdoorTypeField = uniqueField(trapdoorClass, blockSetType);
        Field gateTypeField = uniqueField(gateClass, woodType);
        Field buttonTypeField = uniqueField(buttonClass, blockSetType);
        Field plateTypeField = uniqueField(plateClass, blockSetType);
        Object soundRegistry = null;
        for (Field field : builtin.getDeclaredFields()) {
            if (!registryClass.isAssignableFrom(field.getType()))
                continue;
            field.setAccessible(true);
            Object registry = field.get(null);
            Object key = registryKey.invoke(registry, tntPrimed);
            if ("minecraft:entity.tnt.primed".equals(String.valueOf(key))) {
                soundRegistry = registry;
                break;
            }
        }
        require(soundRegistry != null, "SOUND_EVENT registry");
        SOUND_REGISTRY = soundRegistry;
        SOUND_KEY = registryKey;
        Object oakSetType = doorTypeField.get(blocksByName.get("oak_door"));
        Object oakWoodType = gateTypeField.get(blocksByName.get("oak_fence_gate"));
        Method doorOpen = soundAccessor(blockSetType, soundEventClass, oakSetType,
                "block.wooden_door.open");
        Method doorClose = soundAccessor(blockSetType, soundEventClass, oakSetType,
                "block.wooden_door.close");
        Method trapdoorOpen = soundAccessor(blockSetType, soundEventClass, oakSetType,
                "block.wooden_trapdoor.open");
        Method trapdoorClose = soundAccessor(blockSetType, soundEventClass, oakSetType,
                "block.wooden_trapdoor.close");
        Method gateOpen = soundAccessor(woodType, soundEventClass, oakWoodType,
                "block.fence_gate.open");
        Method gateClose = soundAccessor(woodType, soundEventClass, oakWoodType,
                "block.fence_gate.close");
        Method buttonClickOn = soundAccessor(blockSetType, soundEventClass, oakSetType,
                "block.wooden_button.click_on");
        Method buttonClickOff = soundAccessor(blockSetType, soundEventClass, oakSetType,
                "block.wooden_button.click_off");
        Method plateClickOn = soundAccessor(blockSetType, soundEventClass, oakSetType,
                "block.wooden_pressure_plate.click_on");
        Method plateClickOff = soundAccessor(blockSetType, soundEventClass, oakSetType,
                "block.wooden_pressure_plate.click_off");
        String[] chestSoundPair = new String[]{
                soundFromEvents(soundEventsClass, soundEventClass, "block.chest.open"),
                soundFromEvents(soundEventsClass, soundEventClass, "block.chest.close")};
        String[] enderChestSoundPair = new String[]{
                soundFromEvents(soundEventsClass, soundEventClass, "block.ender_chest.open"),
                soundFromEvents(soundEventsClass, soundEventClass, "block.ender_chest.close")};
        String[] barrelSoundPair = new String[]{
                soundFromEvents(soundEventsClass, soundEventClass, "block.barrel.open"),
                soundFromEvents(soundEventsClass, soundEventClass, "block.barrel.close")};
        String[] shulkerBoxSoundPair = new String[]{
                soundFromEvents(soundEventsClass, soundEventClass, "block.shulker_box.open"),
                soundFromEvents(soundEventsClass, soundEventClass, "block.shulker_box.close")};
        Map<String, String[]> powerableSounds = new HashMap<>();
        for (Map.Entry<String, Object> entry : blocksByName.entrySet()) {
            String name = entry.getKey();
            Object block = entry.getValue();
            if (doorClass.isInstance(block)) {
                Object type = doorTypeField.get(block);
                powerableSounds.put(name, new String[]{
                        soundName(doorOpen.invoke(type)), soundName(doorClose.invoke(type))});
            } else if (trapdoorClass.isInstance(block)) {
                Object type = trapdoorTypeField.get(block);
                powerableSounds.put(name, new String[]{
                        soundName(trapdoorOpen.invoke(type)), soundName(trapdoorClose.invoke(type))});
            } else if (gateClass.isInstance(block)) {
                Object type = gateTypeField.get(block);
                powerableSounds.put(name, new String[]{
                        soundName(gateOpen.invoke(type)), soundName(gateClose.invoke(type))});
            } else if (buttonClass.isInstance(block)) {
                Object type = buttonTypeField.get(block);
                powerableSounds.put(name, new String[]{
                        soundName(buttonClickOn.invoke(type)), soundName(buttonClickOff.invoke(type))});
            } else if (plateClass.isInstance(block)) {
                Object type = plateTypeField.get(block);
                powerableSounds.put(name, new String[]{
                        soundName(plateClickOn.invoke(type)), soundName(plateClickOff.invoke(type))});
            } else if (chestClass.isInstance(block)) {
                powerableSounds.put(name, chestSoundPair);
            } else if (enderChestClass.isInstance(block)) {
                powerableSounds.put(name, enderChestSoundPair);
            } else if (barrelClass.isInstance(block)) {
                powerableSounds.put(name, barrelSoundPair);
            } else if (shulkerBoxClass.isInstance(block)) {
                powerableSounds.put(name, shulkerBoxSoundPair);
            }
        }

        // ---- redstone components ----
        // "Does this block participate in redstone" is behaviour on the block class, not a block
        // tag: `BlockStateBase.isSignalSource()` answers for every block that emits a signal
        // (`redstone_wire`, the torches, diode gates, lever/buttons/plates, the sensors, targets,
        // detector rails, the tripwire hook, lightning rod, jukebox, lectern, trapped chest, ...),
        // and the blocks that *react* to a signal are the members of the device classes below.
        // Both halves are read from the jar: the hook by the answers it gives on anchor blocks (the
        // same way `friction` is resolved), each device family by the nearest common ancestor of
        // its witness blocks, so a shifted field or a reshuffled hierarchy fails the anchors
        // instead of writing a plausible column. `hasAnalogOutputSignal` is deliberately not part
        // of the predicate: a chest, a barrel or a furnace lets a comparator read it but is not a
        // redstone device, and waking a redstone pass around every container edit is not vanilla.
        Method signalSource = signalSourceHook(stateBase, blocksByName, defaultState);
        List<Class<?>> deviceFamilies = redstoneDeviceFamilies(blocksByName, blockClass);
        Set<String> redstoneComponents = new LinkedHashSet<>();
        for (Map.Entry<String, Object> entry : blocksByName.entrySet()) {
            Object block = entry.getValue();
            if ((boolean) signalSource.invoke(defaultState.invoke(block))
                    || memberOf(deviceFamilies, block))
                redstoneComponents.add(entry.getKey());
        }

        installPlacementProbe(blockClass, stateBase, stateClass, builtin);
        // ---- suspicious stew effects ----
        // `FlowerBlock.getSuspiciousEffects()` answers the `SuspiciousStewEffects` component the
        // `crafting_special_suspiciousstew` recipe copies into the stew. The list belongs to the
        // block (`SuspiciousEffectHolder`), so the probe asks every registered block that
        // implements the interface and resolves each entry's `MobEffect` through the mob-effect
        // registry instead of spelling the flower set.
        Class<?> holderInterface = Class.forName("dob");
        Method holderEffects = holderInterface.getMethod("b");
        Method effectsList = Class.forName("cxw").getMethod("a");
        Method entryEffect = Class.forName("cxw$a").getMethod("b");
        Method entryDuration = Class.forName("cxw$a").getMethod("c");
        Method holderValue = Class.forName("jm").getMethod("a");
        Object effectRegistry = builtin.getField("d").get(null);
        Map<String, List<String[]>> stewEffects = new HashMap<>();
        for (Map.Entry<String, Object> entry : blocksByName.entrySet()) {
            Object block = entry.getValue();
            if (!holderInterface.isInstance(block))
                continue;
            List<String[]> entries = new ArrayList<>();
            for (Object item : (List<?>) effectsList.invoke(holderEffects.invoke(block))) {
                Object key = registryKey.invoke(effectRegistry, holderValue.invoke(entryEffect.invoke(item)));
                require(key != null, entry.getKey() + ": stew effect without a registry key");
                String effect = key.toString();
                require(effect.startsWith("minecraft:"), "stew effect id " + effect);
                entries.add(new String[]{effect.substring("minecraft:".length()),
                        String.valueOf(entryDuration.invoke(item))});
            }
            require(!entries.isEmpty(),
                    entry.getKey() + " is a SuspiciousEffectHolder with no effects");
            stewEffects.put(entry.getKey(), entries);
        }

        // ---- walkPathLand ----
        // `BlockStateBase.isPathfindable(PathComputationType.LAND)` is the predicate
        // `WalkNodeEvaluator.getPathTypeFromState` (`eqa.b(dcc, jd)`) asks last: after the
        // trapdoor/fire/door/rail/leaf/fence classes it answers `BLOCKED` when the predicate is
        // false and `OPEN`/`WATER` when it is true. Reading it for all 26,684 states and folding
        // each block's answers into one rule keeps the server from carrying a per-state copy of a
        // boolean, and fails the run if a block needs a rule this vocabulary cannot express.
        Class<?> computationType = Class.forName("ept");
        Object landType = computationType.getField("a").get(null);
        Method isPathfindable = stateBase.getMethod("a", computationType);
        LinkedHashMap<String, List<Object>> statesByBlock = new LinkedHashMap<>();
        for (Object state : (Iterable<?>) stateRegistry) {
            String text = state.toString();
            statesByBlock.computeIfAbsent(
                    text.substring("Block{minecraft:".length(), text.indexOf('}', 6)),
                    name -> new ArrayList<>()).add(state);
        }
        Map<String, String> landRules = new HashMap<>();
        int landConstants = 0;
        int landOpen = 0;
        int landLayers = 0;
        for (Map.Entry<String, List<Object>> entry : statesByBlock.entrySet()) {
            String rule = landRule(entry.getKey(), entry.getValue(), isPathfindable, landType);
            if (rule.startsWith("=")) {
                landConstants++;
            } else if (rule.contains("=")) {
                landOpen++;
            } else {
                landLayers++;
            }
            landRules.put(entry.getKey(), rule);
        }

        // ---- placementFacing ----
        // `Block.getStateForPlacement(BlockPlaceContext)` is the owner of the placement facing;
        // the retired Rust table approximated it with a block-name list. The probe fixes the
        // context's horizontal direction and walks the clicked face over all six directions,
        // then classifies how the returned FACING relates to those inputs. See
        // `placementFacing` for the vocabulary and the context reconstruction.
        Map<String, String> placementFacing = new HashMap<>();
        Map<String, Integer> placementFacingCounts = new HashMap<>();
        for (Map.Entry<String, Object> entry : blocksByName.entrySet()) {
            Object facingProperty = directionPropertyNamed(states.get(entry.getKey()), "facing");
            if (facingProperty == null)
                continue;
            String kind = placementFacing(entry.getValue(), facingProperty);
            placementFacing.put(entry.getKey(), kind);
            placementFacingCounts.merge(kind, 1, Integer::sum);
        }

        // ---- state predicates, the falling class and the fire odds ----
        // The surviving hard-coded Rust block tables copied these six facts. Each is read from the
        // object that owns it: the four predicates are the default state's own answers against
        // `EmptyBlockGetter.INSTANCE` (so the probe needs no world), the falling set is membership
        // of the jar's falling-block class, and the fire odds are `FireBlock`'s own tables for the
        // default state. `fire` is looked up in the registry, so the fire class is never spelled.
        LinkedHashMap<String, Object> defaultStates = new LinkedHashMap<>();
        for (Map.Entry<String, Object> entry : blocksByName.entrySet())
            defaultStates.put(entry.getKey(), defaultState.invoke(entry.getValue()));
        installStatePredicates(stateBase, posClass, defaultStates);
        Class<?> fallingClass = fallingBlockClass(blocksByName, blockClass);
        Object fireBlock = blocksByName.get("fire");
        require(fireBlock != null, "no registered fire block");
        Method[] fireOdds = fireOddsAccessors(fireBlock, defaultStates, stateClass);
        Map<String, Boolean> canBeReplaced = new HashMap<>();
        Map<String, Boolean> falling = new HashMap<>();
        Map<String, Boolean> redstoneConductors = new HashMap<>();
        Map<String, Boolean> solidRender = new HashMap<>();
        Map<String, Boolean> suffocating = new HashMap<>();
        Map<String, int[]> igniteAndBurn = new HashMap<>();
        for (Map.Entry<String, Object> entry : defaultStates.entrySet()) {
            String name = entry.getKey();
            Object state = entry.getValue();
            canBeReplaced.put(name, (boolean) CAN_BE_REPLACED.invoke(state));
            falling.put(name, fallingClass.isInstance(blocksByName.get(name)));
            redstoneConductors.put(name, predicateValue(IS_REDSTONE_CONDUCTOR, state));
            solidRender.put(name, predicateValue(IS_SOLID_RENDER, state));
            suffocating.put(name, predicateValue(IS_SUFFOCATING, state));
            igniteAndBurn.put(name, new int[]{
                    (int) fireOdds[0].invoke(fireBlock, state),
                    (int) fireOdds[1].invoke(fireBlock, state)});
        }

        // ---- blocksMotion, the shape-check set and the updateShape override ----
        // The three remaining per-block predicates. `blocksMotion` is the last state boolean the
        // collision and spawn paths read, resolved by its answers (a cobweb and a bamboo sapling
        // are solid without blocking motion, which is what separates it from `isSolid`). The
        // shape-check set belongs to `StructurePiece`, and the override question is a property of
        // each block's own class, resolved by walking the hierarchy for the sixth-parameter
        // declaration instead of by naming blocks.
        Method blocksMotionHook = anchoredStateHook(stateBase, new Class<?>[0], defaultStates,
                BLOCKS_MOTION_ANCHORS, "blocksMotion");
        Map<String, Boolean> blocksMotion = new HashMap<>();
        for (Map.Entry<String, Object> entry : defaultStates.entrySet())
            blocksMotion.put(entry.getKey(), (boolean) blocksMotionHook.invoke(entry.getValue()));
        Field shapeCheckField = uniqueField(Class.forName("ejv"), Set.class);
        shapeCheckField.setAccessible(true);
        require(Modifier.isStatic(shapeCheckField.getModifiers()),
                "StructurePiece's shape-check set is not static");
        LinkedHashSet<String> shapeCheck = new LinkedHashSet<>();
        for (Object block : (Set<?>) shapeCheckField.get(null)) {
            String name = blocks.get(block);
            require(name != null, "the shape-check set lists an unregistered block");
            shapeCheck.add(name);
        }
        Method updateShapeHook = null;
        Class<?> behaviour = stateBase.getEnclosingClass();
        require(behaviour != null && behaviour != Object.class,
                "BlockStateBase has no enclosing BlockBehaviour");
        for (Method method : behaviour.getDeclaredMethods()) {
            Class<?>[] parameters = method.getParameterTypes();
            if (method.getReturnType() == stateClass && parameters.length == 6
                    && parameters[0] == stateClass && parameters[1] == Class.forName("ji")
                    && parameters[2] == stateClass && parameters[3] == Class.forName("dcx")
                    && parameters[4] == posClass && parameters[5] == posClass) {
                require(updateShapeHook == null,
                        "more than one updateShape-shaped method on BlockBehaviour");
                updateShapeHook = method;
            }
        }
        require(updateShapeHook != null, "BlockBehaviour.updateShape");
        Class<?>[] updateShapeParameters = updateShapeHook.getParameterTypes();
        Map<String, Boolean> updateShapeOverrides = new HashMap<>();
        for (Map.Entry<String, Object> entry : blocksByName.entrySet()) {
            boolean overridden = false;
            for (Class<?> owner = entry.getValue().getClass();
                    owner != null && owner != Object.class; owner = owner.getSuperclass()) {
                try {
                    owner.getDeclaredMethod(updateShapeHook.getName(), updateShapeParameters);
                    overridden = owner != behaviour;
                    break;
                } catch (NoSuchMethodException absent) {
                    continue;
                }
            }
            updateShapeOverrides.put(entry.getKey(), overridden);
        }

        // ---- block entity types: valid-block sets, their registry ids, container size ----
        Object betRegistry = builtin.getField("j").get(null);
        Method create = betClass.getMethod("a", posClass, stateClass);
        Object zero = posClass.getConstructor(int.class, int.class, int.class)
                .newInstance(0, 0, 0);
        Field validField = null;
        for (Field field : betClass.getDeclaredFields()) {
            if (Set.class.isAssignableFrom(field.getType())) {
                require(validField == null, "more than one Set field on BlockEntityType");
                validField = field;
            }
        }
        require(validField != null, "BlockEntityType.validBlocks");
        validField.setAccessible(true);
        // `Container.getContainerSize` is `bqk.b` (mappings `Container.getContainerSize -> b`);
        // the interface's other zero-arity int method is the inherited `getMaxStackSize`
        // (`al_`), which answers a different question. Both are declared on the interface, so
        // the name is pinned here and the anchors below prove it is the size: a swapped pair
        // would make every container report 99.
        int intAccessors = 0;
        for (Method method : containerClass.getDeclaredMethods())
            if (method.getParameterCount() == 0 && method.getReturnType() == int.class)
                intAccessors++;
        require(intAccessors == 2, "Container zero-arity int accessors " + intAccessors);
        Method containerSize = containerClass.getDeclaredMethod("b");
        Map<String, String> blockEntityType = new HashMap<>();
        Map<String, Integer> containerSlots = new HashMap<>();
        Map<String, Set<Class<?>>> entityInterfaces = new HashMap<>();
        Map<String, Class<?>> entityClasses = new HashMap<>();
        int typeCount = 0;
        for (Object type : (Iterable<?>) betRegistry) {
            typeCount++;
            Object key = registryKey.invoke(betRegistry, type);
            require(key != null, "block entity type without a registry key");
            String typeId = key.toString();
            @SuppressWarnings("unchecked")
            Set<Object> valid = (Set<Object>) validField.get(type);
            require(valid != null && !valid.isEmpty(), typeId + " has no valid blocks");
            Object sample = null;
            int slots = 0;
            Set<Class<?>> interfaces = null;
            Class<?> entityClass = null;
            for (Object block : valid) {
                String name = blocks.get(block);
                require(name != null, typeId + " lists an unregistered block");
                require(blockEntityType.put(name, typeId) == null,
                        name + " is listed by two block entity types");
                if (sample == null) {
                    sample = block;
                    Object state = defaultState.invoke(block);
                    Object entity = create.invoke(type, zero, state);
                    require(entity != null, typeId + " created no block entity for " + name);
                    if (containerClass.isInstance(entity))
                        slots = (int) containerSize.invoke(entity);
                    interfaces = new LinkedHashSet<>();
                    for (Class<?> owner = entity.getClass(); owner != null && owner != Object.class;
                            owner = owner.getSuperclass())
                        interfaces.addAll(Arrays.asList(owner.getInterfaces()));
                    entityClass = entity.getClass();
                }
                containerSlots.put(name, slots);
                entityInterfaces.put(name, interfaces);
                entityClasses.put(name, entityClass);
            }
        }
        require(typeCount > 40, "block entity type count " + typeCount);
        // `RandomizableContainer` is an interface, so the probe resolves it as the one interface
        // every loot-carrying container's block entity implements and no other container does.
        // `decorated_pot` is why it cannot be `RandomizableContainerBlockEntity`: a pot carries a
        // loot table without extending that base class.
        require(entityInterfaces.containsKey(RANDOMIZABLE_CONTAINER_POSITIVE[0]),
                RANDOMIZABLE_CONTAINER_POSITIVE[0] + " has no block entity");
        Set<Class<?>> randomizableCandidates =
                new LinkedHashSet<>(entityInterfaces.get(RANDOMIZABLE_CONTAINER_POSITIVE[0]));
        for (String name : RANDOMIZABLE_CONTAINER_POSITIVE) {
            require(entityInterfaces.containsKey(name), name + " has no block entity");
            randomizableCandidates.retainAll(entityInterfaces.get(name));
        }
        for (String name : RANDOMIZABLE_CONTAINER_NEGATIVE)
            randomizableCandidates.removeAll(
                    entityInterfaces.getOrDefault(name, Collections.emptySet()));
        require(randomizableCandidates.size() == 1,
                "randomizable-container candidates " + randomizableCandidates);
        Class<?> randomizableContainer = randomizableCandidates.iterator().next();
        Map<String, Boolean> randomizable = new HashMap<>();
        for (String name : blocksByName.keySet())
            randomizable.put(name,
                    randomizableContainer.isAssignableFrom(entityClasses.getOrDefault(name,
                            Object.class)));

        // ---- the iron golem spawn floor ----
        // `SpawnUtil.Strategy.LEGACY_IRON_GOLEM.canSpawnOn` is the predicate a village summon asks
        // before it places a golem. The interface carries two constants; the deprecated blacklist
        // one answers these anchors and the other one reads the level, so the anchors separate
        // them instead of the declaration order. The cell above is fixed to `air`'s default state,
        // which is what the caller's spawn loop passes (the golem stands in an air cell).
        Class<?> strategyClass = Class.forName("azh$a");
        Class<?> levelClass = Class.forName("aqu");
        Method canSpawnOn = strategyClass.getMethod("canSpawnOn", levelClass, posClass, stateClass,
                posClass, stateClass);
        Map<String, Boolean> legacyIronGolemBlocked = null;
        Object golemStrategy = null;
        int strategyMatches = 0;
        for (Field field : strategyClass.getFields()) {
            if (!Modifier.isStatic(field.getModifiers()) || field.getType() != strategyClass)
                continue;
            Object strategy = field.get(null);
            Map<String, Boolean> blocked = new LinkedHashMap<>();
            boolean answers = true;
            for (Map.Entry<String, Object> entry : defaultStates.entrySet()) {
                boolean allowed;
                try {
                    allowed = (boolean) canSpawnOn.invoke(strategy, null, zero, entry.getValue(),
                            zero, defaultStates.get("air"));
                } catch (InvocationTargetException needsALevel) {
                    answers = false;
                    break;
                }
                blocked.put(entry.getKey(), !allowed);
            }
            if (!answers || !matchesAnchors(blocked, LEGACY_IRON_GOLEM_BLOCKED_ANCHORS))
                continue;
            strategyMatches++;
            legacyIronGolemBlocked = blocked;
            golemStrategy = strategy;
        }
        require(strategyMatches == 1, "strategy constants answering the golem anchors "
                + strategyMatches);
        require(legacyIronGolemBlocked != null, "no strategy answers the golem anchors");
        // The column is read off the default state, so the probe proves the predicate does not
        // depend on any other property: every state of every block answers what its default state
        // answered, which is what lets a consumer carry one boolean per block.
        List<String> golemVariants = new ArrayList<>();
        for (Map.Entry<String, List<Object>> entry : statesByBlock.entrySet()) {
            boolean expected = legacyIronGolemBlocked.get(entry.getKey());
            for (Object state : entry.getValue()) {
                boolean blocked = !(boolean) canSpawnOn.invoke(golemStrategy, null, zero, state,
                        zero, defaultStates.get("air"));
                if (blocked != expected) {
                    golemVariants.add(entry.getKey());
                    break;
                }
            }
        }
        require(golemVariants.isEmpty(), "golem floor varies between states: " + golemVariants);

        // ---- items: food, composter chance, furnace fuel, in protocol id order ----
        Object itemRegistry = builtin.getField("g").get(null);
        Method itemId = itemClass.getMethod("a", itemClass);
        Method components = itemClass.getMethod("p");
        Class<?> componentsClass = components.getReturnType();
        Method componentGet = componentsClass.getMethod("a", Class.forName("kq").getField("v")
                .getType());
        Object foodType = Class.forName("kq").getField("v").get(null);
        Class<?> foodClass = Class.forName("cpr");
        Method nutrition = foodClass.getMethod("b");
        Method saturation = foodClass.getMethod("c");

        Class.forName("dhj").getMethod("b").invoke(null); // ComposterBlock.bootStrap
        @SuppressWarnings("unchecked")
        Map<Object, Float> compostables =
                (Map<Object, Float>) Class.forName("dhj").getField("f").get(null);
        require(!compostables.isEmpty(), "ComposterBlock.COMPOSTABLES is empty");
        @SuppressWarnings("unchecked")
        Map<Object, Integer> fuel =
                (Map<Object, Integer>) Class.forName("dpv").getMethod("g").invoke(null);
        require(!fuel.isEmpty(), "AbstractFurnaceBlockEntity.getFuel is empty");

        IdentityHashMap<Object, Object> compostByItem = new IdentityHashMap<>();
        for (Map.Entry<Object, Float> entry : compostables.entrySet())
            compostByItem.put(entry.getKey(), entry.getValue());
        IdentityHashMap<Object, Object> fuelByItem = new IdentityHashMap<>();
        for (Map.Entry<Object, Integer> entry : fuel.entrySet())
            fuelByItem.put(entry.getKey(), entry.getValue());

        String[] items = new String[ITEM_COUNT];
        for (Object item : (Iterable<?>) itemRegistry) {
            int id = (int) itemId.invoke(null, item);
            require(id >= 0 && id < ITEM_COUNT, "item id " + id);
            require(items[id] == null, "duplicate item id " + id);
            Object key = registryKey.invoke(itemRegistry, item);
            require(key != null, "item without a registry key");
            String name = key.toString().substring("minecraft:".length());
            items[id] = name;
            Object food = componentGet.invoke(components.invoke(item), foodType);
            Integer nut = null;
            Float sat = null;
            if (food != null) {
                nut = (Integer) nutrition.invoke(food);
                sat = (Float) saturation.invoke(food);
            }
            Float compost = (Float) compostByItem.get(item);
            Integer burn = (Integer) fuelByItem.get(item);
            itemFacts.put(name, new Object[]{nut, sat, compost, burn});
        }
        for (int id = 0; id < ITEM_COUNT; id++)
            require(items[id] != null, "item id " + id + " is missing");

        // ---- the four registry-wide tables ----
        // These are whole-table facts rather than per-block columns: the blocks a basalt column
        // refuses, the block swaps a bastion applies, and the two ordered name lists the boss-bar
        // and chat packets carry as ordinals. Each is read from the object that owns it.
        Class<?> basaltClass = Class.forName("ebi");
        Field cannotPlaceOnField = null;
        for (Field field : basaltClass.getDeclaredFields()) {
            if (!List.class.isAssignableFrom(field.getType()))
                continue;
            require(cannotPlaceOnField == null, "more than one List field on BasaltColumnsFeature");
            cannotPlaceOnField = field;
        }
        require(cannotPlaceOnField != null, "BasaltColumnsFeature's cannot-place-on list");
        cannotPlaceOnField.setAccessible(true);
        LinkedHashSet<String> basaltCannotPlaceOn = new LinkedHashSet<>();
        for (Object block : (List<?>) cannotPlaceOnField.get(null)) {
            String name = blocks.get(block);
            require(name != null, "the basalt list names an unregistered block");
            basaltCannotPlaceOn.add(name);
        }

        Class<?> blackstoneClass = Class.forName("ems");
        Field blackstoneInstance = null;
        for (Field field : blackstoneClass.getFields())
            if (Modifier.isStatic(field.getModifiers()) && field.getType() == blackstoneClass)
                blackstoneInstance = field;
        require(blackstoneInstance != null, "BlackstoneReplacementStructureProcessor.INSTANCE");
        Field replacementMapField = null;
        for (Field field : blackstoneClass.getDeclaredFields()) {
            if (!Map.class.isAssignableFrom(field.getType()))
                continue;
            require(replacementMapField == null,
                    "more than one Map field on BlackstoneReplacementStructureProcessor");
            replacementMapField = field;
        }
        require(replacementMapField != null, "the blackstone replacement map");
        replacementMapField.setAccessible(true);
        @SuppressWarnings("unchecked")
        Map<Object, Object> replacements =
                (Map<Object, Object>) replacementMapField.get(blackstoneInstance.get(null));
        LinkedHashMap<String, String> blackstoneReplacements = new LinkedHashMap<>();
        for (Map.Entry<Object, Object> entry : replacements.entrySet()) {
            String from = blocks.get(entry.getKey());
            String to = blocks.get(entry.getValue());
            require(from != null && to != null, "a blackstone replacement names no block");
            require(blackstoneReplacements.put(from, to) == null,
                    from + " is replaced twice");
        }

        // The two ordered name lists are enums, so the order is `values()`'s ordinal order and
        // the accessor is discovered by the answers it gives, never by name.
        Class<?> bossBarColor = Class.forName("bqh$a");
        Method bossBarName = anchoredStringAccessor(bossBarColor, BOSS_BAR_COLORS, "bossBarColor");
        List<String> bossBarColors = new ArrayList<>();
        for (Object constant : bossBarColor.getEnumConstants())
            bossBarColors.add(String.valueOf(bossBarName.invoke(constant)));

        Class<?> formatting = Class.forName("n");
        Method serializedName = Class.forName("azk").getMethod("c");
        require(Class.forName("azk").isAssignableFrom(formatting),
                "ChatFormatting does not implement StringRepresentable");
        List<String> chatFormattings = new ArrayList<>();
        for (Object constant : formatting.getEnumConstants())
            chatFormattings.add(String.valueOf(serializedName.invoke(constant)));

        // ---- anchors ----
        require(push(states, "stone").equals("NORMAL"), "stone push");
        require(push(states, "torch").equals("DESTROY"), "torch push");
        require(push(states, "piston_head").equals("BLOCK"), "piston_head push");
        require(push(states, "white_glazed_terracotta").equals("PUSH_ONLY"), "glazed push");
        require(push(states, "bedrock").equals("BLOCK") || push(states, "bedrock").equals("NORMAL"),
                "bedrock push " + push(states, "bedrock"));
        require(instrument(states, "air").equals("HARP"), "air instrument");
        require(instrument(states, "stone").equals("BASEDRUM"), "stone instrument");
        require(instrument(states, "oak_planks").equals("BASS"), "oak_planks instrument");
        require(instrument(states, "sand").equals("SNARE"), "sand instrument");
        require(instrument(states, "glass").equals("HAT"), "glass instrument");
        require(instrument(states, "white_wool").equals("GUITAR"), "wool instrument");
        require(instrument(states, "gold_block").equals("BELL"), "gold instrument");
        require(instrument(states, "clay").equals("FLUTE"), "clay instrument");
        require(instrument(states, "packed_ice").equals("CHIME"), "packed_ice instrument");
        require(instrument(states, "bone_block").equals("XYLOPHONE"), "bone instrument");
        require(instrument(states, "iron_block").equals("IRON_XYLOPHONE"), "iron instrument");
        require(instrument(states, "soul_sand").equals("COW_BELL"), "soul_sand instrument");
        require(instrument(states, "pumpkin").equals("DIDGERIDOO"), "pumpkin instrument");
        require(instrument(states, "emerald_block").equals("BIT"), "emerald instrument");
        require(instrument(states, "hay_block").equals("BANJO"), "hay instrument");
        require(instrument(states, "glowstone").equals("PLING"), "glowstone instrument");
        require(instrument(states, "zombie_head").equals("ZOMBIE"), "zombie_head instrument");
        require(instrument(states, "player_head").equals("CUSTOM_HEAD"), "player_head instrument");
        // `Properties.friction(...)`: exactly five blocks leave the builder's `0.6F` default —
        // ice, packed ice and frosted ice at `0.98F`, blue ice at `0.989F`, slime at `0.8F`.
        // Soul sand and honey set the *speed* factor instead, so they stay at `0.6F` here and
        // are the anchors that separate this column from `getSpeedFactor`/`getJumpFactor`.
        int frictionOverrides = 0;
        for (String name : states.keySet())
            if (friction(blocksByName, name) != 0.6f)
                frictionOverrides++;
        require(frictionOverrides == 5, "friction overrides " + frictionOverrides);
        require(friction(blocksByName, "ice") == 0.98f, "ice friction");
        require(friction(blocksByName, "packed_ice") == 0.98f, "packed_ice friction");
        require(friction(blocksByName, "frosted_ice") == 0.98f, "frosted_ice friction");
        require(friction(blocksByName, "blue_ice") == 0.989f, "blue_ice friction");
        require(friction(blocksByName, "slime_block") == 0.8f, "slime_block friction");
        require(friction(blocksByName, "stone") == 0.6f, "stone friction");
        require(friction(blocksByName, "soul_sand") == 0.6f, "soul_sand friction");
        require(friction(blocksByName, "honey_block") == 0.6f, "honey_block friction");
        require("minecraft:chest".equals(blockEntityType.get("chest")), "chest type");
        require("minecraft:hopper".equals(blockEntityType.get("hopper")), "hopper type");
        require("minecraft:campfire".equals(blockEntityType.get("soul_campfire")),
                "soul_campfire type " + blockEntityType.get("soul_campfire"));
        require(containerSlots.get("chest") == 27, "chest slots " + containerSlots.get("chest"));
        require(containerSlots.get("hopper") == 5, "hopper slots");
        require(containerSlots.get("furnace") == 3, "furnace slots");
        require(containerSlots.get("brewing_stand") == 5, "brewing_stand slots");
        require(containerSlots.get("dispenser") == 9, "dispenser slots");
        require(containerSlots.get("barrel") == 27, "barrel slots");
        require(containerSlots.get("shulker_box") == 27, "shulker slots");
        require(containerSlots.get("crafter") == 9, "crafter slots");
        require(containerSlots.get("decorated_pot") == 1, "decorated_pot slots");
        require(containerSlots.get("jukebox") == 1, "jukebox slots");
        require(containerSlots.get("chiseled_bookshelf") == 6,
                "chiseled_bookshelf slots " + containerSlots.get("chiseled_bookshelf"));
        // A beacon, a campfire and a lectern have a block entity and one or four item slots,
        // but their block entity is not a `Container`: the column answers the interface, not
        // "has a slot", which is exactly the question the server's container paths ask.
        require(containerSlots.get("beacon") == 0, "beacon slots " + containerSlots.get("beacon"));
        require(containerSlots.get("campfire") == 0, "campfire slots");
        require(containerSlots.get("lectern") == 0, "lectern slots");
        require(!containerSlots.containsKey("stone"), "stone has no container");
        Object[] apple = itemFacts.get("apple");
        require(apple[0] != null && (int) apple[0] == 4, "apple nutrition " + apple[0]);
        require(Math.abs((float) apple[1] - 2.4f) < 1e-4, "apple saturation " + apple[1]);
        require(Math.abs((float) apple[2] - 0.65f) < 1e-4, "apple composter " + apple[2]);
        Object[] beef = itemFacts.get("cooked_beef");
        require((int) beef[0] == 8 && Math.abs((float) beef[1] - 12.8f) < 1e-4, "cooked_beef food");
        require(itemFacts.get("stone")[0] == null, "stone is not food");
        // The fuel map holds one entry per literal `add(...)` call: the calls that add a whole
        // item tag resolve against the tag bindings, which `Bootstrap.bootStrap` has not
        // installed yet, so only the singles are present. The server resolves the tag half from
        // the loaded item tags; these anchors pin that split, and a probe that bound tags first
        // would fail them instead of silently widening the column.
        require(fuel.size() == 41, "fuel singles " + fuel.size());
        require((int) itemFacts.get("stick")[3] == 100, "stick burn " + itemFacts.get("stick")[3]);
        require((int) itemFacts.get("coal")[3] == 1600, "coal burn");
        require((int) itemFacts.get("lava_bucket")[3] == 20000, "lava_bucket burn");
        require((int) itemFacts.get("dried_kelp_block")[3] == 4001, "dried_kelp_block burn");
        require(itemFacts.get("oak_planks")[3] == null, "tag members stay out of the singles map");
        require(itemFacts.get("white_wool")[3] == null, "wool is a tag member");
        require(itemFacts.get("crimson_planks")[3] == null, "crimson_planks is never fuel");
        // Powerable & container open/close/click sounds: family counts pin the `instanceof`
        // split and anchors pin the per-family BlockSetType/WoodType/container resolution.
        long doors = powerableSounds.keySet().stream().filter(n -> n.endsWith("_door")).count();
        long trapdoors = powerableSounds.keySet().stream().filter(n -> n.endsWith("_trapdoor")).count();
        long gates = powerableSounds.keySet().stream().filter(n -> n.endsWith("_fence_gate")).count();
        long buttons = powerableSounds.keySet().stream().filter(n -> n.endsWith("_button")).count();
        long plates = powerableSounds.keySet().stream().filter(n -> n.endsWith("_pressure_plate")).count();
        long shulkers = powerableSounds.keySet().stream().filter(n -> n.endsWith("shulker_box")).count();
        require(doors == 20, "door count " + doors);
        require(trapdoors == 20, "trapdoor count " + trapdoors);
        require(gates == 11, "fence gate count " + gates);
        require(buttons == 13, "button count " + buttons);
        require(plates == 15, "pressure plate count " + plates);
        require(shulkers == 17, "shulker box count " + shulkers);
        require("block.wooden_door.open".equals(powerableSounds.get("oak_door")[0]), "oak_door open");
        require("block.wooden_door.close".equals(powerableSounds.get("oak_door")[1]), "oak_door close");
        require("block.iron_door.open".equals(powerableSounds.get("iron_door")[0]), "iron_door open");
        require("block.iron_door.close".equals(powerableSounds.get("iron_door")[1]), "iron_door close");
        require("block.copper_door.open".equals(powerableSounds.get("copper_door")[0]), "copper_door open");
        require("block.wooden_trapdoor.open".equals(powerableSounds.get("oak_trapdoor")[0]),
                "oak_trapdoor open");
        require("block.iron_trapdoor.close".equals(powerableSounds.get("iron_trapdoor")[1]),
                "iron_trapdoor close");
        require("block.fence_gate.open".equals(powerableSounds.get("oak_fence_gate")[0]),
                "oak_fence_gate open");
        require("block.fence_gate.close".equals(powerableSounds.get("oak_fence_gate")[1]),
                "oak_fence_gate close");
        require("block.cherry_wood_fence_gate.open".equals(powerableSounds.get("cherry_fence_gate")[0]),
                "cherry_fence_gate open " + powerableSounds.get("cherry_fence_gate")[0]);
        require("block.wooden_button.click_on".equals(powerableSounds.get("oak_button")[0]),
                "oak_button click_on");
        require("block.wooden_button.click_off".equals(powerableSounds.get("oak_button")[1]),
                "oak_button click_off");
        require("block.stone_button.click_on".equals(powerableSounds.get("stone_button")[0]),
                "stone_button click_on");
        require("block.bamboo_wood_button.click_on".equals(powerableSounds.get("bamboo_button")[0]),
                "bamboo_button click_on " + powerableSounds.get("bamboo_button")[0]);
        require("block.wooden_pressure_plate.click_on".equals(powerableSounds.get("oak_pressure_plate")[0]),
                "oak_pressure_plate click_on");
        require("block.stone_pressure_plate.click_off".equals(powerableSounds.get("stone_pressure_plate")[1]),
                "stone_pressure_plate click_off");
        require("block.metal_pressure_plate.click_on".equals(powerableSounds.get("heavy_weighted_pressure_plate")[0]),
                "heavy_weighted_pressure_plate click_on " + powerableSounds.get("heavy_weighted_pressure_plate")[0]);
        require("block.chest.open".equals(powerableSounds.get("chest")[0]), "chest open");
        require("block.chest.close".equals(powerableSounds.get("trapped_chest")[1]), "trapped_chest close");
        require("block.ender_chest.open".equals(powerableSounds.get("ender_chest")[0]), "ender_chest open");
        require("block.barrel.open".equals(powerableSounds.get("barrel")[0]), "barrel open");
        require("block.shulker_box.close".equals(powerableSounds.get("shulker_box")[1]), "shulker_box close");
        require(!powerableSounds.containsKey("stone"), "stone has no powerable sound");
        // Redstone components: the predicate is pinned from both sides, so neither a widened hook
        // (a conductor that answers `isSignalSource`) nor a family resolved to a generic base
        // (`DirectionalBlock` for doors) can pass.
        for (String name : REDSTONE_COMPONENT_ANCHORS)
            require(redstoneComponents.contains(name), name + " must be a redstone component");
        for (String name : REDSTONE_NEUTRAL_ANCHORS)
            require(!redstoneComponents.contains(name), name + " must not be a redstone component");
        require(redstoneComponents.size() == REDSTONE_COMPONENT_COUNT,
                "redstone components " + redstoneComponents.size()
                        + ", expected " + REDSTONE_COMPONENT_COUNT);
        for (String[] family : REDSTONE_FAMILY_COUNTS) {
            int expected = Integer.parseInt(family[1]);
            long found = redstoneComponents.stream().filter(n -> n.endsWith(family[0])).count();
            require(found == expected, family[0] + " redstone components " + found
                    + ", expected " + expected);
        }
        // Suspicious stew effects: every flower's single entry, through the registry key and the
        // recorded duration, so a swapped pair or a stray duration fails here.
        require(stewEffects.size() == STEW_FLOWER_COUNT,
                "suspicious stew flowers " + stewEffects.size() + ", expected " + STEW_FLOWER_COUNT);
        for (String[] anchor : STEW_ANCHORS) {
            List<String[]> entries = stewEffects.get(anchor[0]);
            require(entries != null, anchor[0] + " carries no suspicious stew effect");
            require(entries.size() == 1, anchor[0] + " carries " + entries.size() + " stew effects");
            require(entries.get(0)[0].equals(anchor[1]) && entries.get(0)[1].equals(anchor[2]),
                    anchor[0] + " stew effect " + entries.get(0)[0] + "/" + entries.get(0)[1]
                            + ", expected " + anchor[1] + "/" + anchor[2]);
        }
        require(stewEffects.get("stone") == null, "stone is not a SuspiciousEffectHolder");
        // LAND path types: the folded rules are pinned from both sides of the predicate, and the
        // three-rule vocabulary is pinned by its counts, so a block whose states follow some
        // other property cannot be folded into a constant silently.
        for (String[] anchor : LAND_RULE_ANCHORS) {
            require(anchor[1].equals(landRules.get(anchor[0])),
                    anchor[0] + " walkPathLand " + landRules.get(anchor[0])
                            + ", expected " + anchor[1]);
        }
        require(landConstants == LAND_CONSTANT_COUNT, "constant LAND rules " + landConstants
                + ", expected " + LAND_CONSTANT_COUNT);
        require(landOpen == LAND_OPEN_COUNT, "property LAND rules " + landOpen
                + ", expected " + LAND_OPEN_COUNT);
        require(landLayers == LAND_LAYERS_COUNT, "threshold LAND rules " + landLayers
                + ", expected " + LAND_LAYERS_COUNT);
        // Placement facing: the token each block's own class computes, and the size of every
        // bucket, so a formula that shifts between answers fails instead of writing a plausible
        // token.
        for (String[] anchor : PLACEMENT_FACING_ANCHORS) {
            require(anchor[1].equals(placementFacing.get(anchor[0])),
                    anchor[0] + " placementFacing " + placementFacing.get(anchor[0])
                            + ", expected " + anchor[1]);
        }
        int facingRows = 0;
        for (String[] family : PLACEMENT_FACING_COUNTS) {
            int expected = Integer.parseInt(family[1]);
            int found = placementFacingCounts.getOrDefault(family[0], 0);
            require(found == expected, family[0] + " placementFacing rows " + found
                    + ", expected " + expected);
            facingRows += expected;
        }
        require(facingRows == 282, "blocks with a facing property " + facingRows);
        // The four state predicates, the falling set and the fire odds: each column is pinned from
        // both sides (the false answers are exactly what the retired Rust lists got wrong) and its
        // whole membership is counted, so a widened or narrowed predicate fails here.
        require(trues(canBeReplaced) == CAN_BE_REPLACED_COUNT,
                "canBeReplaced blocks " + trues(canBeReplaced));
        require(trues(falling) == FALLING_BLOCK_COUNT, "falling blocks " + trues(falling));
        require(trues(redstoneConductors) == REDSTONE_CONDUCTOR_COUNT,
                "redstone conductors " + trues(redstoneConductors));
        require(trues(solidRender) == SOLID_RENDER_COUNT,
                "solid render blocks " + trues(solidRender));
        require(trues(suffocating) == SUFFOCATING_COUNT,
                "suffocating blocks " + trues(suffocating));
        int flammable = 0;
        for (int[] odds : igniteAndBurn.values())
            if (odds[0] != 0 || odds[1] != 0)
                flammable++;
        require(flammable == FIRE_ODDS_COUNT, "flammable blocks " + flammable);
        require(Arrays.equals(new int[]{15, 100}, igniteAndBurn.get("tnt")), "tnt fire odds");
        require(Arrays.equals(new int[]{5, 20}, igniteAndBurn.get("oak_planks")),
                "oak_planks fire odds");
        require(Arrays.equals(new int[]{0, 0}, igniteAndBurn.get("stone")), "stone fire odds");
        require(Arrays.equals(new int[]{30, 60}, igniteAndBurn.get("white_wool")),
                "white_wool fire odds");
        require(Arrays.equals(new int[]{60, 100}, igniteAndBurn.get("short_grass")),
                "short_grass fire odds");
        require(Arrays.equals(new int[]{5, 5}, igniteAndBurn.get("coal_block")),
                "coal_block fire odds");
        require(Arrays.equals(new int[]{60, 20}, igniteAndBurn.get("hay_block")),
                "hay_block fire odds");
        require(Arrays.equals(new int[]{30, 60}, igniteAndBurn.get("dried_kelp_block")),
                "dried_kelp_block fire odds");
        require(Arrays.equals(new int[]{30, 20}, igniteAndBurn.get("bookshelf")),
                "bookshelf fire odds");
        require(Arrays.equals(new int[]{60, 60}, igniteAndBurn.get("bamboo")), "bamboo fire odds");
        require(Arrays.equals(new int[]{5, 20}, igniteAndBurn.get("composter")),
                "composter fire odds");
        require(Arrays.equals(new int[]{5, 20}, igniteAndBurn.get("beehive")), "beehive fire odds");
        require(Arrays.equals(new int[]{0, 0}, igniteAndBurn.get("crimson_planks")),
                "crimson_planks is never flammable");
        require(canBeReplaced.get("air") && !canBeReplaced.get("stone"), "canBeReplaced boundary");
        require(falling.get("sand") && !falling.get("suspicious_sand"),
                "suspicious sand is a brushable block, not a falling one");
        require(redstoneConductors.get("packed_ice") && !redstoneConductors.get("glowstone"),
                "redstone conductor boundary");
        require(solidRender.get("sea_lantern") && !solidRender.get("chain"),
                "solid render boundary");
        require(suffocating.get("barrier") && !suffocating.get("cobweb"), "suffocating boundary");
        // One boolean per block is exact only where a block's states agree. A slab's `type=double`
        // half and a piston's `extended` head change the three shape predicates, and snow's layers
        // change its render solidity, so those families are the whole divergence set: a consumer
        // that needs the per-state answer knows exactly where it must ask the state instead.
        long slabs = blocksByName.keySet().stream().filter(n -> n.endsWith("_slab")).count();
        require(slabs == SLAB_FAMILY_COUNT, "slab blocks " + slabs);
        require(varyingBlockNames(statesByBlock, CAN_BE_REPLACED).isEmpty(),
                "canBeReplaced must not depend on the state");
        List<List<String>> shapeVariants = new ArrayList<>();
        List<String> conductorVariants = varyingBlockNames(statesByBlock, IS_REDSTONE_CONDUCTOR);
        List<String> solidVariants = varyingBlockNames(statesByBlock, IS_SOLID_RENDER);
        List<String> suffocatingVariants = varyingBlockNames(statesByBlock, IS_SUFFOCATING);
        shapeVariants.add(conductorVariants);
        shapeVariants.add(solidVariants);
        shapeVariants.add(suffocatingVariants);
        require(conductorVariants.size() == SLAB_FAMILY_COUNT,
                "redstone conductor variants " + conductorVariants.size());
        require(solidVariants.size() == SLAB_FAMILY_COUNT + STATE_VARIANT_PISTONS.length + 1,
                "solid render variants " + solidVariants.size());
        require(suffocatingVariants.size() == SLAB_FAMILY_COUNT + STATE_VARIANT_PISTONS.length,
                "suffocating variants " + suffocatingVariants.size());
        require(solidVariants.contains("snow"), "snow is the only layer-shaped render variant");
        for (List<String> variants : shapeVariants)
            for (String name : variants)
                require(name.endsWith("_slab")
                                || name.equals("snow")
                                || Arrays.asList(STATE_VARIANT_PISTONS).contains(name),
                        name + " varies between its own states");
        // The five columns added with extractor_version 8. `blocksMotion` is pinned from both
        // sides plus its whole membership and its state-invariance; the shape-check set is pinned
        // as the exact ordered list (it is neither a tag nor a suffix family); the override column
        // is pinned per family and counted; the loot-table column is pinned as the exact
        // membership its interface resolves to; and the golem floor is pinned by the anchors that
        // separate the two strategy constants.
        require(trues(blocksMotion) == BLOCKS_MOTION_COUNT,
                "blocksMotion blocks " + trues(blocksMotion));
        require(varyingBlockNames(statesByBlock, blocksMotionHook).isEmpty(),
                "blocksMotion must not depend on the state");
        require(matchesAnchors(blocksMotion, BLOCKS_MOTION_ANCHORS), "blocksMotion anchors");
        require(!blocksMotion.get("cobweb") && !blocksMotion.get("bamboo_sapling")
                        && blocksMotion.get("bamboo"),
                "blocksMotion is isSolid minus cobweb and bamboo sapling");
        require(shapeCheck.equals(new LinkedHashSet<>(Arrays.asList(SHAPE_CHECK_BLOCKS))),
                "StructurePiece.SHAPE_CHECK_BLOCKS " + shapeCheck);
        for (String name : SHAPE_CHECK_EXCLUDED)
            require(!shapeCheck.contains(name), name + " must not be shape-checked");
        require(matchesAnchors(updateShapeOverrides, UPDATE_SHAPE_OVERRIDE_ANCHORS),
                "overridesUpdateShape anchors");
        require(trues(updateShapeOverrides) == UPDATE_SHAPE_OVERRIDE_COUNT,
                "updateShape overrides " + trues(updateShapeOverrides));
        require(trues(randomizable) == RANDOMIZABLE_CONTAINER_COUNT,
                "randomizable containers " + trues(randomizable));
        for (String name : RANDOMIZABLE_CONTAINER_POSITIVE)
            require(randomizable.get(name), name + " carries a loot table");
        for (String name : RANDOMIZABLE_CONTAINER_NEGATIVE)
            require(!randomizable.get(name), name + " carries no loot table");
        require(matchesAnchors(legacyIronGolemBlocked, LEGACY_IRON_GOLEM_BLOCKED_ANCHORS),
                "legacyIronGolemFloorBlocked anchors");
        require(trues(legacyIronGolemBlocked) == LEGACY_IRON_GOLEM_BLOCKED_COUNT,
                "golem-blocked blocks " + trues(legacyIronGolemBlocked));
        require(basaltCannotPlaceOn.equals(new LinkedHashSet<>(Arrays.asList(BASALT_CANNOT_PLACE_ON))),
                "BasaltColumnsFeature cannot-place-on " + basaltCannotPlaceOn);
        for (String name : BASALT_PLACEABLE)
            require(!basaltCannotPlaceOn.contains(name), name + " must be placeable on");
        List<String> expectedReplacements = new ArrayList<>();
        for (String[] pair : BLACKSTONE_REPLACEMENTS)
            expectedReplacements.add(pair[0] + "=" + pair[1]);
        List<String> foundReplacements = new ArrayList<>();
        for (Map.Entry<String, String> entry : blackstoneReplacements.entrySet())
            foundReplacements.add(entry.getKey() + "=" + entry.getValue());
        Collections.sort(expectedReplacements);
        List<String> sortedFound = new ArrayList<>(foundReplacements);
        Collections.sort(sortedFound);
        require(sortedFound.equals(expectedReplacements),
                "blackstone replacements " + foundReplacements);
        require(blackstoneReplacements.get("cobblestone").equals("blackstone")
                        && blackstoneReplacements.get("iron_bars").equals("chain")
                        && blackstoneReplacements.get("smooth_stone_slab")
                                .equals("polished_blackstone_slab")
                        && blackstoneReplacements.get("cracked_stone_bricks")
                                .equals("cracked_polished_blackstone_bricks"),
                "blackstone replacement anchors");
        require(bossBarColors.equals(Arrays.asList(BOSS_BAR_COLORS)),
                "BossBarColor names " + bossBarColors);
        require(chatFormattings.equals(Arrays.asList(CHAT_FORMATTINGS)),
                "ChatFormatting names " + chatFormattings);

        List<String> rows = new ArrayList<>();
        for (Map.Entry<String, Object> entry : states.entrySet()) {
            String name = entry.getKey();
            rows.add("B\t" + name + "\t" + push(states, name) + "\t" + instrument(states, name)
                    + "\t" + blockEntityType.getOrDefault(name, "-")
                    + "\t" + containerSlots.getOrDefault(name, 0)
                    + "\t" + friction(blocksByName, name)
                    + "\t" + dash(powerableSounds.get(name) == null ? null : powerableSounds.get(name)[0])
                    + "\t" + dash(powerableSounds.get(name) == null ? null : powerableSounds.get(name)[1])
                    + "\t" + (redstoneComponents.contains(name) ? "true" : "false")
                    + "\t" + stewEffectsText(stewEffects.get(name))
                    + "\t" + landRules.get(name)
                    + "\t" + placementFacing.getOrDefault(name, "-")
                    + "\t" + flag(canBeReplaced.get(name))
                    + "\t" + flag(falling.get(name))
                    + "\t" + flag(redstoneConductors.get(name))
                    + "\t" + flag(solidRender.get(name))
                    + "\t" + flag(suffocating.get(name))
                    + "\t" + fireOddsText(igniteAndBurn.get(name))
                    + "\t" + flag(blocksMotion.get(name))
                    + "\t" + flag(shapeCheck.contains(name))
                    + "\t" + flag(updateShapeOverrides.get(name))
                    + "\t" + flag(randomizable.get(name))
                    + "\t" + flag(legacyIronGolemBlocked.get(name)));
        }
        for (int id = 0; id < ITEM_COUNT; id++) {
            Object[] f = itemFacts.get(items[id]);
            rows.add("I\t" + id + "\t" + items[id] + "\t" + dash(f[0]) + "\t" + dash(f[1])
                    + "\t" + dash(f[2]) + "\t" + dash(f[3]));
        }
        for (String name : basaltCannotPlaceOn)
            rows.add("BC\t" + PREFIX + name);
        // The replacement map is vanilla's own `HashMap`, so its iteration order is identity-hash
        // order and would move between runs. The pairs are a set, so they are emitted sorted by
        // source block: the artifact must be a function of the jar, not of a hash seed.
        List<String> replacementSources = new ArrayList<>(blackstoneReplacements.keySet());
        Collections.sort(replacementSources);
        for (String from : replacementSources)
            rows.add("BR\t" + PREFIX + from + "\t" + PREFIX + blackstoneReplacements.get(from));
        for (String color : bossBarColors)
            rows.add("BBC\t" + color);
        for (String formattingName : chatFormattings)
            rows.add("CF\t" + formattingName);
        Path output = Path.of(args[0]);
        Files.write(output, rows);
        System.out.println(states.size() + " block and " + ITEM_COUNT + " item fact rows, "
                + basaltCannotPlaceOn.size() + " basalt, " + blackstoneReplacements.size()
                + " blackstone, " + bossBarColors.size() + " boss bar and "
                + chatFormattings.size() + " formatting rows");
    }

    static final Map<String, Object[]> itemFacts = new HashMap<>();

    /**
     * Resolves the four state predicates once. {@code canBeReplaced} is the zero-arg
     * {@code boolean} that carries the replaceable-cell answers; the other three are the
     * {@code (BlockGetter, BlockPos)} booleans, read against {@code EmptyBlockGetter.INSTANCE} so
     * a probe never needs a world. Three of the four are discovered by their answers alone;
     * {@code isSuffocating} is pinned by name because its only same-signature neighbour
     * ({@code isViewBlocking}) is indistinguishable on all but two blocks.
     */
    static void installStatePredicates(Class<?> stateBase, Class<?> posClass,
            Map<String, Object> defaultStates) throws Exception {
        Class<?> blockGetter = Class.forName("dcc");
        EMPTY_GETTER = Class.forName("dcl").getField("a").get(null);
        require(blockGetter.isInstance(EMPTY_GETTER), "EmptyBlockGetter is not a BlockGetter");
        ZERO_POS = posClass.getConstructor(int.class, int.class, int.class).newInstance(0, 0, 0);
        CAN_BE_REPLACED = anchoredStateHook(stateBase, new Class<?>[0], defaultStates,
                CAN_BE_REPLACED_ANCHORS, "canBeReplaced");
        IS_REDSTONE_CONDUCTOR = anchoredStateHook(stateBase,
                new Class<?>[]{blockGetter, posClass}, defaultStates, REDSTONE_CONDUCTOR_ANCHORS,
                "isRedstoneConductor");
        IS_SOLID_RENDER = anchoredStateHook(stateBase, new Class<?>[]{blockGetter, posClass},
                defaultStates, SOLID_RENDER_ANCHORS, "isSolidRender");
        IS_SUFFOCATING = suffocatingHook(stateBase, blockGetter, posClass, defaultStates);
    }

    /**
     * The one declared {@code boolean} on {@code BlockStateBase} with this signature that answers
     * every anchor. A second match fails the run instead of resolving to whichever method the
     * reflection order happened to visit first.
     */
    static Method anchoredStateHook(Class<?> owner, Class<?>[] parameters,
            Map<String, Object> defaultStates, String[] anchors, String what) throws Exception {
        Method found = null;
        for (Method method : owner.getDeclaredMethods()) {
            if (method.getReturnType() != boolean.class || !sameParameters(method, parameters))
                continue;
            method.setAccessible(true);
            if (!answersAnchors(method, defaultStates, anchors))
                continue;
            require(found == null, "ambiguous " + what + ": "
                    + (found == null ? "" : found.getName()) + " and " + method.getName());
            found = method;
        }
        require(found != null, "no state predicate answers the " + what + " anchors");
        return found;
    }

    /**
     * {@code BlockStateBase.isSuffocating}, the half of the {@code isSuffocating}/
     * {@code isViewBlocking} pair the game's suffocation and surface checks read.
     *
     * <p>The pair answers identically for 1,058 of the 1,060 blocks, so no anchor set separates
     * them; the pinned mappings' member name for {@code isSuffocating} is used instead, and the
     * guard is structural: exactly two declared methods must satisfy the anchors, the named one
     * must be in that pair, and the two must disagree on exactly the blocks in
     * {@link #SUFFOCATING_PAIR_DIFFERENCES}. A renamed or shifted accessor fails that last check
     * rather than writing a plausible column.
     */
    static Method suffocatingHook(Class<?> stateBase, Class<?> blockGetter, Class<?> posClass,
            Map<String, Object> defaultStates) throws Exception {
        List<Method> matched = new ArrayList<>();
        for (Method method : stateBase.getDeclaredMethods()) {
            if (method.getReturnType() != boolean.class
                    || !sameParameters(method, new Class<?>[]{blockGetter, posClass}))
                continue;
            method.setAccessible(true);
            if (answersAnchors(method, defaultStates, SUFFOCATING_ANCHORS))
                matched.add(method);
        }
        require(matched.size() == 2, "suffocating/view-blocking pair " + matched.size());
        Method pinned = stateBase.getDeclaredMethod("o", blockGetter, posClass);
        pinned.setAccessible(true);
        require(matched.contains(pinned), "the pinned isSuffocating name is not in the pair");
        Method neighbour = matched.get(0).equals(pinned) ? matched.get(1) : matched.get(0);
        neighbour.setAccessible(true);
        List<String> differ = new ArrayList<>();
        for (Map.Entry<String, Object> entry : defaultStates.entrySet())
            if (predicateValue(pinned, entry.getValue())
                    != predicateValue(neighbour, entry.getValue()))
                differ.add(entry.getKey());
        Collections.sort(differ);
        require(differ.equals(Arrays.asList(SUFFOCATING_PAIR_DIFFERENCES)),
                "isSuffocating/isViewBlocking differ on " + differ);
        return pinned;
    }

    /**
     * Vanilla's falling-block class, as the nearest common ancestor of the registered blocks that
     * fall when unsupported. Anchored on the false side too: a class that reached {@code Block} or
     * a brushable block would cover stone or suspicious sand and fail the run.
     */
    static Class<?> fallingBlockClass(Map<String, Object> blocksByName, Class<?> blockClass) {
        List<Class<?>> witnesses = new ArrayList<>();
        for (String name : FALLING_BLOCK_WITNESSES) {
            Object block = blocksByName.get(name);
            require(block != null, "no falling witness " + name);
            witnesses.add(block.getClass());
        }
        Class<?> falling = nearestCommonAncestor(witnesses);
        require(falling != blockClass, "the falling witnesses share no falling class");
        for (String name : FALLING_NEUTRAL_ANCHORS) {
            Object block = blocksByName.get(name);
            require(block != null, "no falling neutral anchor " + name);
            require(!falling.isInstance(block), name + " must not be a falling block");
        }
        return falling;
    }

    /**
     * {@code FireBlock.getIgniteOdds}/{@code getBurnOdds}, resolved by their answers: the class's
     * two {@code (BlockState) -> int} methods, told apart by TNT's 15 and 100. A third candidate
     * or a swapped pair fails the run.
     */
    static Method[] fireOddsAccessors(Object fireBlock, Map<String, Object> defaultStates,
            Class<?> stateClass) throws Exception {
        List<Method> candidates = new ArrayList<>();
        for (Method method : fireBlock.getClass().getDeclaredMethods()) {
            if (method.getReturnType() != int.class || method.getParameterCount() != 1
                    || method.getParameterTypes()[0] != stateClass)
                continue;
            method.setAccessible(true);
            candidates.add(method);
        }
        require(candidates.size() == 2, "fire-class state int accessors " + candidates.size());
        Method ignite = null;
        Method burn = null;
        for (Method method : candidates) {
            if (intAnswers(method, fireBlock, defaultStates, FIRE_IGNITE_ANCHORS))
                ignite = method;
            else if (intAnswers(method, fireBlock, defaultStates, FIRE_BURN_ANCHORS))
                burn = method;
        }
        require(ignite != null && burn != null && !ignite.equals(burn),
                "no fire odds pair answers the anchors");
        return new Method[]{ignite, burn};
    }

    static boolean intAnswers(Method method, Object receiver, Map<String, Object> defaultStates,
            String[] anchors) throws Exception {
        for (String anchor : anchors) {
            Object state = defaultStates.get(anchorName(anchor));
            require(state != null, "no block " + anchorName(anchor));
            if ((int) method.invoke(receiver, state) != Integer.parseInt(anchorValue(anchor)))
                return false;
        }
        return true;
    }

    static boolean answersAnchors(Method method, Map<String, Object> defaultStates, String[] anchors)
            throws Exception {
        for (String anchor : anchors) {
            Object state = defaultStates.get(anchorName(anchor));
            require(state != null, "no block " + anchorName(anchor));
            if (predicateValue(method, state) != Boolean.parseBoolean(anchorValue(anchor)))
                return false;
        }
        return true;
    }

    /** The block name before the first {@code :} of an anchor row. */
    static String anchorName(String anchor) {
        return anchor.substring(0, anchor.indexOf(':'));
    }

    /** The expected answer after the first {@code :} of an anchor row. */
    static String anchorValue(String anchor) {
        return anchor.substring(anchor.indexOf(':') + 1);
    }

    /**
     * Whether a finished column answers every {@code name:true}/{@code name:false} anchor, used
     * where the column is produced by a probe rather than by a discovered method (the golem
     * strategy constants, whose bodies are lambdas). A missing block fails the check.
     */
    static boolean matchesAnchors(Map<String, Boolean> column, String[] anchors) {
        for (String anchor : anchors) {
            Boolean value = column.get(anchorName(anchor));
            if (value == null || value != Boolean.parseBoolean(anchorValue(anchor)))
                return false;
        }
        return true;
    }

    /**
     * The zero-arg {@code String} accessor on an enum whose answers on the constants are exactly
     * {@code expected}, in ordinal order: how the two packet-name lists are read without spelling
     * a member name. A second accessor matching fails the run.
     */
    static Method anchoredStringAccessor(Class<?> owner, String[] expected, String what)
            throws Exception {
        require(owner.isEnum(), what + " is not an enum");
        require(owner.getEnumConstants().length == expected.length,
                what + " carries " + owner.getEnumConstants().length + " constants, expected "
                        + expected.length);
        Method found = null;
        for (Method method : owner.getDeclaredMethods()) {
            if (method.getParameterCount() != 0 || method.getReturnType() != String.class)
                continue;
            method.setAccessible(true);
            boolean matches = true;
            for (int i = 0; i < expected.length; i++)
                if (!expected[i].equals(method.invoke(owner.getEnumConstants()[i])))
                    matches = false;
            if (!matches)
                continue;
            require(found == null, "ambiguous " + what + " accessor: "
                    + (found == null ? "" : found.getName()) + " and " + method.getName());
            found = method;
        }
        require(found != null, "no String accessor answers the " + what + " names");
        return found;
    }

    /**
     * One state's answer to a predicate accessor. The three shape predicates take
     * {@code (BlockGetter, BlockPos)} and are asked against {@code EmptyBlockGetter.INSTANCE} at
     * the origin, the same cell vanilla's own state checks default to; {@code canBeReplaced} takes
     * nothing.
     */
    static boolean predicateValue(Method method, Object state) throws Exception {
        return (boolean) (method.getParameterCount() == 0
                ? method.invoke(state)
                : method.invoke(state, EMPTY_GETTER, ZERO_POS));
    }

    /** Every block with at least two states that disagree on {@code predicate}, sorted by name. */
    static List<String> varyingBlockNames(Map<String, List<Object>> statesByBlock, Method predicate)
            throws Exception {
        List<String> names = new ArrayList<>();
        for (Map.Entry<String, List<Object>> entry : statesByBlock.entrySet()) {
            boolean first = predicateValue(predicate, entry.getValue().get(0));
            for (Object state : entry.getValue()) {
                if (predicateValue(predicate, state) == first)
                    continue;
                names.add(entry.getKey());
                break;
            }
        }
        Collections.sort(names);
        return names;
    }

    static boolean sameParameters(Method method, Class<?>[] parameters) {
        if (method.getParameterCount() != parameters.length)
            return false;
        for (int i = 0; i < parameters.length; i++)
            if (method.getParameterTypes()[i] != parameters[i])
                return false;
        return true;
    }

    static int trues(Map<String, Boolean> column) {
        int count = 0;
        for (Boolean value : column.values())
            if (value)
                count++;
        return count;
    }

    static String flag(Boolean value) {
        require(value != null, "missing predicate answer");
        return value ? "true" : "false";
    }

    static String fireOddsText(int[] odds) {
        return odds[0] == 0 && odds[1] == 0 ? "-" : odds[0] + "," + odds[1];
    }

    static Method CAN_BE_REPLACED;
    static Method IS_REDSTONE_CONDUCTOR;
    static Method IS_SOLID_RENDER;
    static Method IS_SUFFOCATING;
    static Object EMPTY_GETTER;
    static Object ZERO_POS;

    /**
     * The rule that reproduces {@code BlockStateBase.isPathfindable(LAND)} for every state of one
     * block, as the row text: {@code =true}/{@code =false} when every state answers the same,
     * {@code <property>=<true|false>} when the answer is that boolean property (doors, trapdoors
     * and fence gates answer their {@code open} state), and {@code <property><<bound>} when the
     * answer is an integer property below a bound (snow answers {@code layers < 5}).
     *
     * <p>The property is discovered by matching, never by name, so a version that renames or adds
     * a property still resolves; a block whose states follow none of the three shapes fails the
     * run instead of being folded into a constant that is wrong for some of its states.
     */
    static String landRule(String name, List<Object> blockStates, Method isPathfindable,
            Object landType) throws Exception {
        boolean first = landAnswer(blockStates.get(0), isPathfindable, landType);
        boolean constant = true;
        for (Object state : blockStates)
            if (landAnswer(state, isPathfindable, landType) != first)
                constant = false;
        if (constant)
            return "=" + first;
        for (Object property : properties(blockStates.get(0))) {
            boolean matches = true;
            for (Object state : blockStates) {
                String text = propertyText(state, property);
                if (!"true".equals(text) && !"false".equals(text))
                    matches = false;
                else if (landAnswer(state, isPathfindable, landType) != text.equals("true"))
                    matches = false;
            }
            if (matches)
                return propertyName(property) + "=true";
        }
        int highest = 0;
        for (Object property : properties(blockStates.get(0)))
            for (Object state : blockStates) {
                String text = propertyText(state, property);
                if (text != null && text.matches("\\d{1,3}"))
                    highest = Math.max(highest, Integer.parseInt(text));
            }
        for (Object property : properties(blockStates.get(0))) {
            for (int below = 0; below <= highest + 1; below++) {
                boolean matches = true;
                for (Object state : blockStates) {
                    String text = propertyText(state, property);
                    if (text == null || !text.matches("\\d{1,3}")) {
                        matches = false;
                        break;
                    }
                    if (landAnswer(state, isPathfindable, landType)
                            != (Integer.parseInt(text) < below))
                        matches = false;
                }
                if (matches)
                    return propertyName(property) + "<" + below;
            }
        }
        throw new IllegalStateException(name
                + ": no rule reproduces isPathfindable(LAND) for all of its states");
    }

    static boolean landAnswer(Object state, Method isPathfindable, Object landType)
            throws Exception {
        return (boolean) isPathfindable.invoke(state, landType);
    }

    static List<Object> properties(Object state) throws Exception {
        return new ArrayList<>((Collection<?>) STATE_PROPERTIES.invoke(state));
    }

    static String propertyName(Object property) throws Exception {
        return (String) PROPERTY_NAME.invoke(property);
    }

    static String propertyText(Object state, Object property) throws Exception {
        if (!(boolean) STATE_HAS_PROPERTY.invoke(state, property))
            return null;
        return String.valueOf(STATE_PROPERTY_VALUE.invoke(state, property));
    }

    /**
     * The {@code DirectionProperty} named {@code name} on a state, or {@code null}.
     *
     * <p>Resolved through {@code StateHolder.getProperties()} and {@code Property.getName()}, so
     * the column covers exactly the blocks whose default state carries the property instead of a
     * block list, and every {@code facing} value is read through the property instance that state
     * actually holds.
     */
    static Object directionPropertyNamed(Object state, String name) throws Exception {
        for (Object property : properties(state)) {
            if (!name.equals(propertyName(property)))
                continue;
            Class<?> valueClass = (Class<?>) PROPERTY_VALUE_CLASS.invoke(property);
            require(DIRECTION_TYPE.isAssignableFrom(valueClass), "facing property of "
                    + state + " holds " + valueClass.getName());
            return property;
        }
        return null;
    }

    /**
     * How {@code Block.getStateForPlacement} relates the {@code facing} value it returns to the
     * placement context's inputs, probed over three horizontal directions and all six clicked
     * faces:
     *
     * <ul>
     *   <li>{@code opposite_horizontal} — the horizontal direction's opposite (a furnace, a
     *       lectern, glazed terracotta, a chest).</li>
     *   <li>{@code horizontal} — the horizontal direction itself (stairs, doors, fence gates,
     *       campfires, grindstone, a decorated pot).</li>
     *   <li>{@code right_horizontal}/{@code left_horizontal} — that direction rotated
     *       (an anvil rotates clockwise).</li>
     *   <li>{@code vertical_up}/{@code vertical_down} — the nearest looking direction, flipped or
     *       not (a dispenser, a piston, a barrel; an observer is not flipped).</li>
     *   <li>{@code clicked_face} — the clicked face (a shulker box).</li>
     *   <li>{@code fixed_<direction>} — one absolute direction whatever the context (a piston
     *       head, which is never placed by a player).</li>
     *   <li>{@code probe_dependent} — a formula the vocabulary does not name (a hopper flips the
     *       clicked face except on the top face, which is the horizontal direction).</li>
     *   <li>{@code none} — the block answered no placement state (or needs a world read the probe
     *       level cannot answer).</li>
     * </ul>
     */
    static String placementFacing(Object block, Object facingProperty) throws Exception {
        String[] answers = new String[PLACEMENT_BASES.length * PLACEMENT_FACES.length];
        for (int base = 0; base < PLACEMENT_BASES.length; base++) {
            for (int face = 0; face < PLACEMENT_FACES.length; face++) {
                Object placed;
                try {
                    placed = PLACE_STATE.invoke(block,
                            placementContext(PLACEMENT_BASES[base], PLACEMENT_FACES[face]));
                } catch (InvocationTargetException error) {
                    return "none";
                }
                answers[base * PLACEMENT_FACES.length + face] = placed == null ? "none"
                        : String.valueOf(STATE_PROPERTY_VALUE.invoke(placed, facingProperty));
            }
        }
        for (String answer : answers)
            if ("none".equals(answer))
                return "none";
        if (relation(answers, "opposite"))
            return "opposite_horizontal";
        if (relation(answers, "same"))
            return "horizontal";
        if (relation(answers, "clockwise"))
            return "right_horizontal";
        if (relation(answers, "counterclockwise"))
            return "left_horizontal";
        if (constantAnswer(answers, "up"))
            return "vertical_up";
        if (constantAnswer(answers, "down"))
            return "vertical_down";
        boolean clicked = true;
        for (int i = 0; i < answers.length; i++)
            if (!answers[i].equals(String.valueOf(PLACEMENT_FACES[i % PLACEMENT_FACES.length])))
                clicked = false;
        if (clicked)
            return "clicked_face";
        if (constantAnswer(answers, answers[0]))
            return "fixed_" + answers[0];
        return "probe_dependent";
    }

    /** Whether every (basis, clicked face) probe answers the basis moved as {@code kind} says. */
    static boolean relation(String[] answers, String kind) {
        for (int base = 0; base < PLACEMENT_BASES.length; base++) {
            Object direction = PLACEMENT_BASES[base];
            Object want = "opposite".equals(kind) ? rotate(direction, "opposite")
                    : "same".equals(kind) ? direction
                    : "clockwise".equals(kind) ? rotate(direction, "clockwise")
                    : rotate(direction, "counterclockwise");
            require(want != null, "placement base " + direction + " has no " + kind);
            for (int face = 0; face < PLACEMENT_FACES.length; face++) {
                if (!answers[base * PLACEMENT_FACES.length + face].equals(String.valueOf(want)))
                    return false;
            }
        }
        return true;
    }

    static boolean constantAnswer(String[] answers, String want) {
        for (String answer : answers)
            if (!answer.equals(want))
                return false;
        return true;
    }

    /**
     * One placement context: a {@code DirectionalPlaceContext} allocated without its constructor
     * and filled by field type, because the real constructor reads the clicked state out of a live
     * {@code Level} (`cyd.<init>` asks `level.getBlockState(pos).canBeReplaced(this)`), which a
     * registry probe must not start.
     *
     * <p>Every field is set from its declared type, so the mapping's field letters are never
     * spelled: the direction field carries the horizontal basis, the hit result carries the
     * clicked face at the block position, the item stack is `ItemStack.EMPTY`, the hand is the
     * main hand, the level is the air probe world below, and the two booleans stay false (the
     * clicked block is not replaced, so the placement target is the clicked position itself).
     */
    static Object placementContext(Object basis, Object face) throws Exception {
        Object context = PLACE_CONTEXT_ALLOCATE.invoke(PLACE_UNSAFE, PLACE_CONTEXT_TYPE);
        Object location = VEC3_CONSTRUCTOR.newInstance(0.5, 1.0, 0.5);
        Object hitResult = HIT_RESULT_CONSTRUCTOR.newInstance(location, face, PLACE_ZERO, false);
        for (Class<?> type = PLACE_CONTEXT_TYPE; type != null && type != Object.class;
                type = type.getSuperclass()) {
            for (Field field : type.getDeclaredFields()) {
                if (Modifier.isStatic(field.getModifiers()))
                    continue;
                field.setAccessible(true);
                Class<?> fieldType = field.getType();
                if (fieldType == DIRECTION_TYPE)
                    field.set(context, basis);
                else if (fieldType == BLOCK_POS_TYPE)
                    field.set(context, PLACE_ZERO);
                else if (fieldType == ITEM_STACK_TYPE)
                    field.set(context, PLACE_EMPTY_STACK);
                else if (fieldType == HIT_RESULT_TYPE)
                    field.set(context, hitResult);
                else if (fieldType == HAND_TYPE)
                    field.set(context, PLACE_MAIN_HAND);
                else if (fieldType == PLACE_LEVEL_TYPE)
                    field.set(context, PLACE_LEVEL);
                else if (fieldType == boolean.class)
                    field.setBoolean(context, false);
            }
        }
        return context;
    }

    /**
     * A {@code Level} that answers air and an empty fluid for every cell: a {@code ServerLevel}
     * allocated without its constructor, whose {@code dimensionType} is a
     * {@code DimensionType} with an empty build range (every `y` is outside it), so
     * {@code Level.getBlockState}/{@code getFluidState} answer {@code VOID_AIR}/{@code EMPTY}
     * before they reach a chunk source. A placement probe needs no world beyond that: the vanilla
     * formulas only ask whether the clicked cell is air.
     */
    static Object placementLevel() throws Exception {
        Class<?> dimensionType = Class.forName("dwy");
        Class<?> monsterSettings = Class.forName("dwy$a");
        Constructor<?> monsterConstructor = null;
        for (Constructor<?> candidate : monsterSettings.getDeclaredConstructors())
            if (candidate.getParameterCount() == 4)
                monsterConstructor = candidate;
        require(monsterConstructor != null, "DimensionType.MonsterSettings constructor");
        monsterConstructor.setAccessible(true);
        Object intProvider = Class.forName("bpt").getField("a").get(null);
        Object monster = monsterConstructor.newInstance(false, false, intProvider, 0);
        Object infiniburn = null;
        for (Field field : Class.forName("awe").getFields())
            if (field.getType() == Class.forName("awu") && infiniburn == null)
                infiniburn = field.get(null);
        require(infiniburn != null, "BlockTags TagKey for the probe dimension type");
        Constructor<?> dimensionConstructor = null;
        for (Constructor<?> candidate : dimensionType.getDeclaredConstructors())
            if (candidate.getParameterCount() == 15)
                dimensionConstructor = candidate;
        require(dimensionConstructor != null, "DimensionType constructor");
        dimensionConstructor.setAccessible(true);
        Object dimension = dimensionConstructor.newInstance(OptionalLong.empty(), false, false,
                false, false, 1.0, false, false, 16, 16, 16, infiniburn,
                RESOURCE_LOCATION_WITH_NAMESPACE.invoke(null, "overworld"), 0.0F, monster);
        Constructor<?> holderConstructor = null;
        for (Constructor<?> candidate : Class.forName("jm$a").getDeclaredConstructors())
            if (candidate.getParameterCount() == 1)
                holderConstructor = candidate;
        require(holderConstructor != null, "Holder.Direct constructor");
        holderConstructor.setAccessible(true);
        Object holder = holderConstructor.newInstance(dimension);
        Object level = PLACE_CONTEXT_ALLOCATE.invoke(PLACE_UNSAFE, Class.forName("aqu"));
        Field dimensionField = Class.forName("dcw").getDeclaredField("D");
        dimensionField.setAccessible(true);
        dimensionField.set(level, holder);
        return level;
    }

    /**
     * Reads the property machinery and the placement-probe context classes once. Everything is
     * discovered from the pinned mappings' class names plus behaviour (`StateHolder`'s own
     * accessors), and {@link #placementLevel()} supplies the world the context constructor would
     * otherwise demand.
     */
    static void installPlacementProbe(Class<?> blockClass, Class<?> stateBase, Class<?> stateClass,
            Object builtin) throws Exception {
        Class<?> stateHolder = Class.forName("dte");
        STATE_PROPERTIES = stateHolder.getMethod("B");
        STATE_HAS_PROPERTY = stateHolder.getMethod("b", Class.forName("duf"));
        STATE_PROPERTY_VALUE = stateHolder.getMethod("c", Class.forName("duf"));
        PROPERTY_NAME = Class.forName("duf").getMethod("f");
        PROPERTY_VALUE_CLASS = Class.forName("duf").getMethod("g");
        DIRECTION_TYPE = Class.forName("ji");
        PLACE_CONTEXT_TYPE = Class.forName("cye");
        BLOCK_POS_TYPE = Class.forName("jd");
        ITEM_STACK_TYPE = Class.forName("cuq");
        HIT_RESULT_TYPE = Class.forName("ewy");
        HAND_TYPE = Class.forName("bqq");
        Class<?> vec3 = Class.forName("exc");
        PLACE_LEVEL_TYPE = Class.forName("dcw");
        PLACE_STATE = blockClass.getMethod("a", Class.forName("cyd"));
        Class<?> unsafeClass = Class.forName("sun.misc.Unsafe");
        Field theUnsafe = unsafeClass.getDeclaredField("theUnsafe");
        theUnsafe.setAccessible(true);
        PLACE_UNSAFE = theUnsafe.get(null);
        PLACE_CONTEXT_ALLOCATE = unsafeClass.getMethod("allocateInstance", Class.class);
        VEC3_CONSTRUCTOR = vec3.getConstructor(double.class, double.class, double.class);
        HIT_RESULT_CONSTRUCTOR = HIT_RESULT_TYPE
                .getConstructor(vec3, DIRECTION_TYPE, BLOCK_POS_TYPE, boolean.class);
        RESOURCE_LOCATION_WITH_NAMESPACE = Class.forName("akr").getMethod("b", String.class);
        PLACE_ZERO = BLOCK_POS_TYPE.getConstructor(int.class, int.class, int.class)
                .newInstance(0, 0, 0);
        PLACE_EMPTY_STACK = ITEM_STACK_TYPE.getField("l").get(null);
        PLACE_MAIN_HAND = HAND_TYPE.getField("a").get(null);
        for (String name : PLACEMENT_DIRECTION_NAMES) {
            Object value = null;
            for (Object constant : DIRECTION_TYPE.getEnumConstants())
                if (name.equals(String.valueOf(constant)))
                    value = constant;
            require(value != null, "Direction." + name);
            PLACEMENT_DIRECTIONS.put(name, value);
        }
        PLACEMENT_BASES = new Object[]{PLACEMENT_DIRECTIONS.get("east"),
                PLACEMENT_DIRECTIONS.get("south"), PLACEMENT_DIRECTIONS.get("north")};
        PLACEMENT_FACES = new Object[]{PLACEMENT_DIRECTIONS.get("up"),
                PLACEMENT_DIRECTIONS.get("north"), PLACEMENT_DIRECTIONS.get("south"),
                PLACEMENT_DIRECTIONS.get("down"), PLACEMENT_DIRECTIONS.get("east"),
                PLACEMENT_DIRECTIONS.get("west")};
        PLACE_LEVEL = placementLevel();
        require(stateClass.isAssignableFrom(PLACE_STATE.getReturnType()),
                "Block.getStateForPlacement does not answer a BlockState");
    }

    static final String[] PLACEMENT_DIRECTION_NAMES = {
        "north", "south", "west", "east", "up", "down"
    };
    static final Map<String, Object> PLACEMENT_DIRECTIONS = new LinkedHashMap<>();
    static Object[] PLACEMENT_BASES;
    static Object[] PLACEMENT_FACES;
    static Method STATE_PROPERTIES;
    static Method STATE_HAS_PROPERTY;
    static Method STATE_PROPERTY_VALUE;
    static Method PROPERTY_NAME;
    static Method PROPERTY_VALUE_CLASS;
    static Method PLACE_STATE;
    static Method PLACE_CONTEXT_ALLOCATE;
    static Method RESOURCE_LOCATION_WITH_NAMESPACE;
    static Constructor<?> VEC3_CONSTRUCTOR;
    static Constructor<?> HIT_RESULT_CONSTRUCTOR;
    static Class<?> DIRECTION_TYPE;
    static Class<?> PLACE_CONTEXT_TYPE;
    static Class<?> BLOCK_POS_TYPE;
    static Class<?> ITEM_STACK_TYPE;
    static Class<?> HIT_RESULT_TYPE;
    static Class<?> HAND_TYPE;
    static Class<?> PLACE_LEVEL_TYPE;
    static Object PLACE_UNSAFE;
    static Object PLACE_ZERO;
    static Object PLACE_EMPTY_STACK;
    static Object PLACE_MAIN_HAND;
    static Object PLACE_LEVEL;

    /**
     * One of the six `Direction` constants moved as the classifier expects: the opposite, the
     * clockwise quarter turn, and the counter-clockwise quarter turn. Vertical directions are
     * their own axis, so only an opposite exists for them.
     */
    static Object rotate(Object direction, String kind) {
        String name = String.valueOf(direction);
        if ("opposite".equals(kind)) {
            switch (name) {
                case "north": return PLACEMENT_DIRECTIONS.get("south");
                case "south": return PLACEMENT_DIRECTIONS.get("north");
                case "east": return PLACEMENT_DIRECTIONS.get("west");
                case "west": return PLACEMENT_DIRECTIONS.get("east");
                case "up": return PLACEMENT_DIRECTIONS.get("down");
                default: return PLACEMENT_DIRECTIONS.get("up");
            }
        }
        if ("clockwise".equals(kind)) {
            switch (name) {
                case "north": return PLACEMENT_DIRECTIONS.get("east");
                case "east": return PLACEMENT_DIRECTIONS.get("south");
                case "south": return PLACEMENT_DIRECTIONS.get("west");
                case "west": return PLACEMENT_DIRECTIONS.get("north");
                default: return null;
            }
        }
        switch (name) {
            case "north": return PLACEMENT_DIRECTIONS.get("west");
            case "west": return PLACEMENT_DIRECTIONS.get("south");
            case "south": return PLACEMENT_DIRECTIONS.get("east");
            case "east": return PLACEMENT_DIRECTIONS.get("north");
            default: return null;
        }
    }

    static String stewEffectsText(List<String[]> entries) {
        if (entries == null)
            return "-";
        List<String> parts = new ArrayList<>();
        for (String[] entry : entries)
            parts.add(entry[0] + "=" + entry[1]);
        return String.join(";", parts);
    }

    /**
     * {@code BlockStateBase.isSignalSource()}, the hook vanilla's signal queries ask before they
     * read a signal out of a state. Resolved by the answers only a signal source gives:
     * {@code redstone_block}, {@code lever}, {@code redstone_torch}, {@code redstone_wire},
     * {@code oak_pressure_plate}, {@code trapped_chest}, {@code jukebox} and {@code lectern}
     * answer true while {@code stone}, {@code chest}, {@code oak_door} and {@code tnt} answer
     * false. The neighbouring state booleans (`isAir`, `isRandomlyTicking`, `canOcclude`, ...)
     * all fail that split, and a second hook passing it fails the run.
     */
    static Method signalSourceHook(Class<?> stateBase, Map<String, Object> blocksByName,
            Method defaultState) throws Exception {
        Method found = null;
        for (Method method : stateBase.getDeclaredMethods()) {
            if (method.getParameterCount() != 0 || method.getReturnType() != boolean.class)
                continue;
            method.setAccessible(true);
            if (!answersState(method, blocksByName, defaultState, "redstone_block", true)
                    || !answersState(method, blocksByName, defaultState, "lever", true)
                    || !answersState(method, blocksByName, defaultState, "redstone_torch", true)
                    || !answersState(method, blocksByName, defaultState, "redstone_wire", true)
                    || !answersState(method, blocksByName, defaultState, "oak_pressure_plate", true)
                    || !answersState(method, blocksByName, defaultState, "trapped_chest", true)
                    || !answersState(method, blocksByName, defaultState, "jukebox", true)
                    || !answersState(method, blocksByName, defaultState, "lectern", true)
                    || !answersState(method, blocksByName, defaultState, "stone", false)
                    || !answersState(method, blocksByName, defaultState, "chest", false)
                    || !answersState(method, blocksByName, defaultState, "oak_door", false)
                    || !answersState(method, blocksByName, defaultState, "tnt", false))
                continue;
            require(found == null, "ambiguous isSignalSource: "
                    + (found == null ? "" : found.getName()) + " and " + method.getName());
            found = method;
        }
        require(found != null, "no state hook answers the isSignalSource anchors");
        return found;
    }

    static boolean answersState(Method hook, Map<String, Object> blocksByName, Method defaultState,
            String name, boolean expected) throws Exception {
        Object block = blocksByName.get(name);
        require(block != null, "no block " + name);
        return (boolean) hook.invoke(defaultState.invoke(block)) == expected;
    }

    /** One device class per redstone family, from the witnesses in the table above. */
    static List<Class<?>> redstoneDeviceFamilies(Map<String, Object> blocksByName,
            Class<?> blockClass) {
        List<Class<?>> families = new ArrayList<>();
        for (String[] family : REDSTONE_DEVICE_FAMILIES) {
            List<Class<?>> witnesses = new ArrayList<>();
            for (int i = 1; i < family.length; i++) {
                Object block = blocksByName.get(family[i]);
                require(block != null, "no redstone witness " + family[i]);
                witnesses.add(block.getClass());
            }
            Class<?> device = nearestCommonAncestor(witnesses);
            require(device != blockClass, family[0] + " witnesses share no device class");
            families.add(device);
        }
        return families;
    }

    static boolean memberOf(List<Class<?>> families, Object block) {
        for (Class<?> family : families)
            if (family.isInstance(block))
                return true;
        return false;
    }

    /** The most specific class assignable from every witness. */
    static Class<?> nearestCommonAncestor(List<Class<?>> witnesses) {
        for (Class<?> candidate = witnesses.get(0); candidate != null;
                candidate = candidate.getSuperclass()) {
            boolean covers = true;
            for (Class<?> witness : witnesses)
                if (!candidate.isAssignableFrom(witness))
                    covers = false;
            if (covers)
                return candidate;
        }
        throw new IllegalStateException("no common ancestor");
    }

    /**
     * {@code BlockBehaviour.getFriction()}, found by its answers rather than by its obfuscated
     * name: the zero-arg {@code float} method on the block hierarchy that returns the builder
     * default {@code 0.6F} for every block except the five {@code Properties.friction(...)}
     * callers. The neighbouring builder floats — {@code getSpeedFactor} ({@code soul_sand}
     * {@code 0.4F}) and {@code getJumpFactor} ({@code honey_block} {@code 0.5F}) — fail their
     * non-default answers, and a second method passing the anchors fails the run.
     */
    static Method frictionAccessor(Class<?> blockClass, Map<String, Object> blocksByName)
            throws Exception {
        Method found = null;
        for (Method method : blockClass.getMethods()) {
            if (method.getParameterCount() != 0 || method.getReturnType() != float.class)
                continue;
            if (!answers(method, blocksByName, "stone", 0.6f)
                    || !answers(method, blocksByName, "ice", 0.98f)
                    || !answers(method, blocksByName, "blue_ice", 0.989f)
                    || !answers(method, blocksByName, "slime_block", 0.8f)
                    || !answers(method, blocksByName, "soul_sand", 0.6f)
                    || !answers(method, blocksByName, "honey_block", 0.6f))
                continue;
            require(found == null, "ambiguous Block.getFriction: "
                    + (found == null ? "" : found.getName()) + " and " + method.getName());
            found = method;
        }
        require(found != null, "no zero-arg float method answers the friction anchors");
        return found;
    }

    static boolean answers(Method method, Map<String, Object> blocksByName, String name,
            float expected) throws Exception {
        Object block = blocksByName.get(name);
        require(block != null, "no block " + name);
        return (float) method.invoke(block) == expected;
    }

    static float friction(Map<String, Object> blocksByName, String name) throws Exception {
        return (float) FRICTION_ACCESSOR.invoke(blocksByName.get(name));
    }

    static String push(Map<String, Object> states, String name) throws IllegalAccessException {
        return String.valueOf(pushOf(states.get(name)));
    }

    static String instrument(Map<String, Object> states, String name) throws IllegalAccessException {
        return String.valueOf(instrumentOf(states.get(name)));
    }

    static Object pushOf(Object state) throws IllegalAccessException {
        return PUSH_FIELD.get(state);
    }

    static Object instrumentOf(Object state) throws IllegalAccessException {
        return INSTRUMENT_FIELD.get(state);
    }

    static Field PUSH_FIELD;
    static Field INSTRUMENT_FIELD;
    static Method FRICTION_ACCESSOR;
    static Object SOUND_REGISTRY;
    static Method SOUND_KEY;

    /** The single declared field of {@code owner} assignable to {@code type}. */
    static Field uniqueField(Class<?> owner, Class<?> type) {
        Field found = null;
        for (Class<?> current = owner; current != null && current != Object.class;
                current = current.getSuperclass()) {
            for (Field field : current.getDeclaredFields()) {
                if (!field.getType().equals(type))
                    continue;
                require(found == null, "ambiguous " + owner.getName() + "." + type.getName()
                        + " field");
                field.setAccessible(true);
                found = field;
            }
        }
        require(found != null, owner.getName() + " has no " + type.getName() + " field");
        return found;
    }

    /** The bare id (no namespace) of a `SoundEvent` instance, via the live registry. */
    static String soundName(Object event) throws Exception {
        Object key = SOUND_KEY.invoke(SOUND_REGISTRY, event);
        require(key != null, "unregistered sound event");
        String name = key.toString();
        require(name.startsWith("minecraft:"), "sound id " + name);
        return name.substring("minecraft:".length());
    }

    /**
     * The zero-arity {@code SoundEvent} method on {@code owner} that answers
     * {@code expected} on {@code reference} — the `doorOpen`/`trapdoorOpen`/
     * `fenceGateOpen`-style accessor resolved by what it plays, not by name.
     * An ambiguous or missing answer fails the run.
     */
    static Method soundAccessor(Class<?> owner, Class<?> soundEventClass, Object reference,
            String expected) throws Exception {
        Method found = null;
        for (Method method : owner.getMethods()) {
            if (method.getParameterCount() != 0 || method.getReturnType() != soundEventClass)
                continue;
            if (!expected.equals(soundName(method.invoke(reference))))
                continue;
            require(found == null, "ambiguous accessor for " + expected);
            found = method;
        }
        require(found != null, "no SoundEvent accessor answering " + expected);
        return found;
    }

    /** Verify {@code expected} is declared on {@code SoundEvents} and registered. */
    static String soundFromEvents(Class<?> soundEventsClass, Class<?> soundEventClass,
            String expected) throws Exception {
        for (Field field : soundEventsClass.getFields()) {
            if (field.getType() != soundEventClass)
                continue;
            Object event = field.get(null);
            if (event != null && expected.equals(soundName(event)))
                return expected;
        }
        throw new IllegalStateException("no SoundEvents constant for " + expected);
    }

    static String dash(Object value) {
        return value == null ? "-" : value.toString();
    }

    static Field enumField(Class<?> owner, String constant) {
        Field found = null;
        for (Class<?> type = owner; type != null && type != Object.class; type = type.getSuperclass()) {
            for (Field field : type.getDeclaredFields()) {
                Class<?> fieldType = field.getType();
                if (!fieldType.isEnum())
                    continue;
                for (Object candidate : fieldType.getEnumConstants()) {
                    if (candidate.toString().equals(constant)) {
                        field.setAccessible(true);
                        if (constant.equals("PUSH_ONLY")) {
                            PUSH_FIELD = field;
                        } else {
                            INSTRUMENT_FIELD = field;
                        }
                        found = field;
                        break;
                    }
                }
                if (found != null)
                    break;
            }
            if (found != null)
                break;
        }
        require(found != null, "no enum field carrying " + constant);
        return found;
    }

    static Method zeroArity(Class<?> owner, Class<?> result) {
        Method found = null;
        for (Method method : owner.getMethods()) {
            if (method.getParameterCount() == 0 && method.getReturnType() == result) {
                require(found == null || found.equals(method), "ambiguous " + result.getName());
                found = method;
            }
        }
        return found;
    }

    static void require(boolean ok, String what) {
        if (!ok)
            throw new IllegalStateException(what);
    }
}
