package net.minecraft.world.level.storage.loot.parameters;

import net.minecraft.core.BlockPos;
import net.minecraft.resources.ResourceLocation;
import net.minecraft.world.damagesource.DamageSource;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.level.block.state.BlockState;

public final class LootContextParams {
    public static final LootContextParam<Entity> THIS_ENTITY = create("this_entity");
    public static final LootContextParam<BlockPos> ORIGIN = create("origin");
    public static final LootContextParam<BlockState> BLOCK_STATE = create("block_state");
    public static final LootContextParam<ItemStack> TOOL = create("tool");
    public static final LootContextParam<DamageSource> DAMAGE_SOURCE = create("damage_source");

    private LootContextParams() { }

    private static <T> LootContextParam<T> create(String name) {
        return new LootContextParam<>(ResourceLocation.withDefaultNamespace(name));
    }
}
