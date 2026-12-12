package net.minecraft.world.level.storage.loot;

import java.util.ArrayList;
import java.util.List;
import java.util.function.Consumer;
import net.minecraft.world.item.ItemStack;

public final class LootPool {
    private final List<ItemStack> entries;

    public LootPool(List<ItemStack> entries) {
        this.entries = entries == null ? List.of() : List.copyOf(entries);
    }

    public static LootPool of(ItemStack... stacks) {
        List<ItemStack> list = new ArrayList<>();
        if (stacks != null) {
            for (ItemStack s : stacks) if (s != null && !s.isEmpty()) list.add(s.copy());
        }
        return new LootPool(list);
    }

    public void addRandomItems(Consumer<ItemStack> consumer, LootContext context) {
        for (ItemStack stack : entries) {
            if (!stack.isEmpty()) consumer.accept(stack.copy());
        }
    }
}
