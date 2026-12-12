package net.minecraft.world.item.crafting;

import java.util.Arrays;
import java.util.function.Predicate;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.level.ItemLike;

public final class Ingredient implements Predicate<ItemStack> {
    public static final Ingredient EMPTY = new Ingredient(new ItemStack[0]);
    private final ItemStack[] items;

    private Ingredient(ItemStack[] items) {
        this.items = items;
    }

    public static Ingredient of() { return EMPTY; }

    public static Ingredient of(ItemLike... items) {
        if (items == null || items.length == 0) return EMPTY;
        ItemStack[] stacks = new ItemStack[items.length];
        for (int i = 0; i < items.length; i++) {
            stacks[i] = new ItemStack(items[i]);
        }
        return new Ingredient(stacks);
    }

    public static Ingredient of(ItemStack... stacks) {
        if (stacks == null || stacks.length == 0) return EMPTY;
        ItemStack[] copy = new ItemStack[stacks.length];
        for (int i = 0; i < stacks.length; i++) {
            copy[i] = stacks[i] == null ? ItemStack.EMPTY : stacks[i].copy();
        }
        return new Ingredient(copy);
    }

    public ItemStack[] getItems() {
        return Arrays.copyOf(items, items.length);
    }

    public boolean isEmpty() { return items.length == 0; }

    @Override
    public boolean test(ItemStack stack) {
        if (stack == null) return false;
        if (items.length == 0) return stack.isEmpty();
        if (stack.isEmpty()) return false;
        for (ItemStack candidate : items) {
            if (!candidate.isEmpty() && candidate.getItem() == stack.getItem()) {
                return true;
            }
        }
        return false;
    }
}
