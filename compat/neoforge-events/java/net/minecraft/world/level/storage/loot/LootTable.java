package net.minecraft.world.level.storage.loot;

import java.util.ArrayList;
import java.util.List;
import java.util.function.Consumer;
import net.minecraft.resources.ResourceLocation;
import net.minecraft.world.item.ItemStack;

public final class LootTable {
    public static final LootTable EMPTY = new LootTable(ResourceLocation.withDefaultNamespace("empty"), List.of());
    private final ResourceLocation id;
    private final List<LootPool> pools;

    public LootTable(List<LootPool> pools) {
        this(ResourceLocation.withDefaultNamespace("empty"), pools);
    }

    public LootTable(ResourceLocation id, List<LootPool> pools) {
        this.id = id;
        this.pools = pools == null ? List.of() : List.copyOf(pools);
    }

    public static LootTable of(LootPool... pools) {
        return new LootTable(pools == null ? List.of() : List.of(pools));
    }

    public ResourceLocation getLootTableId() { return id; }

    public List<ItemStack> getRandomItems(LootParams params) {
        List<ItemStack> out = new ArrayList<>();
        getRandomItems(params, out::add);
        return out;
    }

    public void getRandomItems(LootParams params, Consumer<ItemStack> output) {
        LootContext ctx = new LootContext(params);
        for (LootPool pool : pools) {
            pool.addRandomItems(output, ctx);
        }
    }
}
