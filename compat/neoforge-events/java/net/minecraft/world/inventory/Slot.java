package net.minecraft.world.inventory;

import net.minecraft.world.Container;
import net.minecraft.world.item.ItemStack;

public class Slot {
    public final Container container;
    public final int index;
    public final int x;
    public final int y;

    public Slot(Container container, int index, int x, int y) {
        this.container = container;
        this.index = index;
        this.x = x;
        this.y = y;
    }

    public ItemStack getItem() { return container.getItem(index); }
    public void set(ItemStack stack) { container.setItem(index, stack); }
    public boolean hasItem() { return !getItem().isEmpty(); }
    public boolean mayPlace(ItemStack stack) { return container.canPlaceItem(index, stack); }
    public int getMaxStackSize() { return container.getMaxStackSize(); }
    public void setChanged() { }
}
