package net.minecraft.core.registries;

import net.minecraft.core.Registry;
import net.minecraft.resources.ResourceKey;
import net.minecraft.resources.ResourceLocation;
import net.minecraft.world.item.Item;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.entity.BlockEntityType;

/**
 * The vanilla 1.21.1 registry keys this adapter services. {@code BLOCK} and
 * {@code ITEM} are the only ones with a Megu runtime ID space (the S2 wire);
 * every other key publishes registrations by name, which is what a dedicated
 * server needs to keep a mod's content addressable across a restart.
 *
 * <p>Keys must stay identical to {@code net.megu.neoforge.RegistryRoster}'s
 * entries — that roster is the canonical registration order and the value-type
 * table {@code RegisterEvent} validates registrations against.
 */
public final class Registries {
    public static final ResourceKey<Registry<Block>> BLOCK =
        ResourceKey.createRegistryKey(ResourceLocation.withDefaultNamespace("block"));
    public static final ResourceKey<Registry<Item>> ITEM =
        ResourceKey.createRegistryKey(ResourceLocation.withDefaultNamespace("item"));
    public static final ResourceKey<Registry<Level>> DIMENSION =
        ResourceKey.createRegistryKey(ResourceLocation.withDefaultNamespace("dimension"));
    public static final ResourceKey<Registry<BlockEntityType<?>>> BLOCK_ENTITY_TYPE =
        ResourceKey.createRegistryKey(ResourceLocation.withDefaultNamespace("block_entity_type"));
    public static final ResourceKey<Registry<Object>> ENTITY_TYPE =
        ResourceKey.createRegistryKey(ResourceLocation.withDefaultNamespace("entity_type"));
    public static final ResourceKey<Registry<Object>> FLUID =
        ResourceKey.createRegistryKey(ResourceLocation.withDefaultNamespace("fluid"));
    public static final ResourceKey<Registry<Object>> MENU =
        ResourceKey.createRegistryKey(ResourceLocation.withDefaultNamespace("menu"));
    public static final ResourceKey<Registry<Object>> SOUND_EVENT =
        ResourceKey.createRegistryKey(ResourceLocation.withDefaultNamespace("sound_event"));
    public static final ResourceKey<Registry<Object>> PARTICLE_TYPE =
        ResourceKey.createRegistryKey(ResourceLocation.withDefaultNamespace("particle_type"));
    public static final ResourceKey<Registry<Object>> RECIPE_TYPE =
        ResourceKey.createRegistryKey(ResourceLocation.withDefaultNamespace("recipe_type"));
    public static final ResourceKey<Registry<Object>> RECIPE_SERIALIZER =
        ResourceKey.createRegistryKey(ResourceLocation.withDefaultNamespace("recipe_serializer"));
    public static final ResourceKey<Registry<Object>> CREATIVE_MODE_TAB =
        ResourceKey.createRegistryKey(ResourceLocation.withDefaultNamespace("creative_mode_tab"));
    public static final ResourceKey<Registry<Object>> DATA_COMPONENT_TYPE =
        ResourceKey.createRegistryKey(ResourceLocation.withDefaultNamespace("data_component_type"));
    public static final ResourceKey<Registry<Object>> MOB_EFFECT =
        ResourceKey.createRegistryKey(ResourceLocation.withDefaultNamespace("mob_effect"));
    public static final ResourceKey<Registry<Object>> POTION =
        ResourceKey.createRegistryKey(ResourceLocation.withDefaultNamespace("potion"));

    private Registries() { }
}
