package net.minecraft.world.inventory;

public class SimpleContainerData implements ContainerData {
    private final int[] ints;

    public SimpleContainerData(int count) {
        this.ints = new int[Math.max(0, count)];
    }

    @Override public int get(int index) { return ints[index]; }
    @Override public void set(int index, int value) { ints[index] = value; }
    @Override public int getCount() { return ints.length; }
}
