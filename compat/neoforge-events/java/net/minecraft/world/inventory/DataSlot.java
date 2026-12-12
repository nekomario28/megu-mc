package net.minecraft.world.inventory;

import net.minecraft.world.Container;

public abstract class DataSlot {
    public abstract int get();
    public abstract void set(int value);

    public static DataSlot standalone() {
        return new DataSlot() {
            private int value;
            @Override public int get() { return value; }
            @Override public void set(int value) { this.value = value; }
        };
    }

    public static DataSlot forContainer(Container container, int slot) {
        return new DataSlot() {
            @Override public int get() { return container.getItem(slot).getCount(); }
            @Override public void set(int value) { container.getItem(slot).setCount(value); }
        };
    }

    public static DataSlot forContainerData(int index, ContainerData data) {
        return new DataSlot() {
            @Override public int get() { return data.get(index); }
            @Override public void set(int value) { data.set(index, value); }
        };
    }
}
