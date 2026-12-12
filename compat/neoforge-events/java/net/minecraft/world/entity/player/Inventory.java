package net.minecraft.world.entity.player;

import java.util.Arrays;
import net.minecraft.world.Container;
import net.minecraft.world.item.ItemStack;

public class Inventory implements Container {
    public static final int INVENTORY_SIZE = 36;
    private final Player player;
    private final ItemStack[] items = new ItemStack[INVENTORY_SIZE];
    public int selected = 0;

    public Inventory(Player player) {
        this.player = player;
        Arrays.fill(items, ItemStack.EMPTY);
    }

    public Player getPlayer() { return player; }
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

    public ItemStack getSelected() {
        return getItem(selected);
    }

    public int getSelectedSlot() {
        return selected;
    }

    public int getFreeSlot() {
        for (int i = 0; i < items.length; i++) {
            if (items[i].isEmpty()) return i;
        }
        return -1;
    }

    public boolean add(ItemStack stack) {
        if (stack == null || stack.isEmpty()) return false;
        int free = getFreeSlot();
        if (free < 0) return false;
        items[free] = stack.copy();
        stack.setCount(0);
        return true;
    }
}
