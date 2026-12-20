package net.minecraft.core;

import net.minecraft.world.phys.Vec3;

/** Immutable integer block coordinates matching Vanilla 1.21.1 BlockPos core surface. */
public record BlockPos(int x, int y, int z) {
    public static final BlockPos ZERO = new BlockPos(0, 0, 0);

    public int getX() { return x; }
    public int getY() { return y; }
    public int getZ() { return z; }

    public BlockPos offset(int dx, int dy, int dz) {
        return (dx == 0 && dy == 0 && dz == 0) ? this : new BlockPos(x + dx, y + dy, z + dz);
    }

    public BlockPos relative(Direction dir) {
        return relative(dir, 1);
    }

    public BlockPos relative(Direction dir, int distance) {
        return distance == 0 ? this
            : new BlockPos(x + dir.getStepX() * distance, y + dir.getStepY() * distance, z + dir.getStepZ() * distance);
    }

    public BlockPos above() { return above(1); }
    public BlockPos above(int distance) { return relative(Direction.UP, distance); }
    public BlockPos below() { return below(1); }
    public BlockPos below(int distance) { return relative(Direction.DOWN, distance); }
    public BlockPos north() { return north(1); }
    public BlockPos north(int distance) { return relative(Direction.NORTH, distance); }
    public BlockPos south() { return south(1); }
    public BlockPos south(int distance) { return relative(Direction.SOUTH, distance); }
    public BlockPos west() { return west(1); }
    public BlockPos west(int distance) { return relative(Direction.WEST, distance); }
    public BlockPos east() { return east(1); }
    public BlockPos east(int distance) { return relative(Direction.EAST, distance); }

    public BlockPos immutable() { return this; }

    public Vec3 getCenter() {
        return Vec3.atCenterOf(this);
    }

    public long asLong() {
        return (((long) x & 0x3FFFFFFL) << 38) | (((long) z & 0x3FFFFFFL) << 12) | ((long) y & 0xFFFL);
    }

    public static BlockPos of(long packed) {
        int px = (int) (packed >> 38);
        int py = (int) ((packed << 52) >> 52);
        int pz = (int) ((packed << 26) >> 38);
        return new BlockPos(px, py, pz);
    }
}
