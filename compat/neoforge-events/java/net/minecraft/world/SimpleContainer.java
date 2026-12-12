package net.minecraft.world;

import java.util.Arrays;
import net.minecraft.world.item.ItemStack;

public class SimpleContainer implements Container {
    private final ItemStack[] items;

    public SimpleContainer(int size) {
        this.items = new ItemStack[Math.max(0, size)];
        Arrays.fill(this.items, ItemStack.EMPTY);
    }

    public SimpleContainer(ItemStack... initial) {
        this.items = new ItemStack[initial == null ? 0 : initial.length];
        for (int i = 0; i < this.items.length; i++) {
            this.items[i] = initial[i] == null ? ItemStack.EMPTY : initial[i];
        }
    }

    @Override public int getContainerSize() { return items.length; }
    @Override public int getMaxStackSize() { return 64; }

    @Override public ItemStack getItem(int slot) {
        if (slot < 0 || slot >= items.length) return ItemStack.EMPTY;
        return items[slot];
    }

    @Override public void setItem(int slot, ItemStack stack) {
        if (slot < 0 || slot >= items.length) return;
        items[slot] = stack == null ? ItemStack.EMPTY : stack;
    }

    @Override public boolean canPlaceItem(int slot, ItemStack stack) {
        return slot >= 0 && slot < items.length;
    }

    public ItemStack removeItem(int slot, int amount) {
        if (slot < 0 || slot >= items.length || amount <= 0) return ItemStack.EMPTY;
        ItemStack existing = items[slot];
        if (existing.isEmpty()) return ItemStack.EMPTY;
        int taken = Math.min(existing.getCount(), amount);
        ItemStack result = existing.copyWithCount(taken);
        existing.shrink(taken);
        if (existing.isEmpty()) items[slot] = ItemStack.EMPTY;
        return result;
    }

    public void clearContent() {
        Arrays.fill(items, ItemStack.EMPTY);
    }

    public boolean isEmpty() {
        for (ItemStack s : items) if (!s.isEmpty()) return false;
        return true;
    }
}
