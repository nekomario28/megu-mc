package net.minecraft.world.phys;

import net.minecraft.core.BlockPos;

/** Immutable 3D vector matching Minecraft 1.21.1 Vec3 core surface. */
public class Vec3 {
    public static final Vec3 ZERO = new Vec3(0.0, 0.0, 0.0);

    public final double x;
    public final double y;
    public final double z;

    public Vec3(double x, double y, double z) {
        this.x = x;
        this.y = y;
        this.z = z;
    }

    public static Vec3 atCenterOf(BlockPos pos) {
        return new Vec3(pos.x() + 0.5, pos.y() + 0.5, pos.z() + 0.5);
    }

    public static Vec3 atLowerCornerOf(BlockPos pos) {
        return new Vec3(pos.x(), pos.y(), pos.z());
    }

    public static Vec3 atBottomCenterOf(BlockPos pos) {
        return new Vec3(pos.x() + 0.5, pos.y(), pos.z() + 0.5);
    }

    public double x() { return x; }
    public double y() { return y; }
    public double z() { return z; }

    public Vec3 add(double dx, double dy, double dz) {
        return new Vec3(this.x + dx, this.y + dy, this.z + dz);
    }

    public Vec3 add(Vec3 other) {
        return add(other.x, other.y, other.z);
    }

    public Vec3 subtract(double dx, double dy, double dz) {
        return add(-dx, -dy, -dz);
    }

    public Vec3 subtract(Vec3 other) {
        return subtract(other.x, other.y, other.z);
    }

    public Vec3 scale(double factor) {
        return multiply(factor, factor, factor);
    }

    public Vec3 multiply(double mx, double my, double mz) {
        return new Vec3(this.x * mx, this.y * my, this.z * mz);
    }

    public Vec3 multiply(Vec3 other) {
        return multiply(other.x, other.y, other.z);
    }

    public double lengthSqr() {
        return this.x * this.x + this.y * this.y + this.z * this.z;
    }

    public double length() {
        return Math.sqrt(lengthSqr());
    }

    public Vec3 normalize() {
        double len = length();
        return len < 1.0E-4 ? ZERO : new Vec3(this.x / len, this.y / len, this.z / len);
    }

    public double dot(Vec3 other) {
        return this.x * other.x + this.y * other.y + this.z * other.z;
    }

    public Vec3 cross(Vec3 other) {
        return new Vec3(
            this.y * other.z - this.z * other.y,
            this.z * other.x - this.x * other.z,
            this.x * other.y - this.y * other.x
        );
    }

    public double distanceToSqr(double ox, double oy, double oz) {
        double dx = ox - this.x;
        double dy = oy - this.y;
        double dz = oz - this.z;
        return dx * dx + dy * dy + dz * dz;
    }

    public double distanceToSqr(Vec3 other) {
        return distanceToSqr(other.x, other.y, other.z);
    }

    public double distanceTo(Vec3 other) {
        return Math.sqrt(distanceToSqr(other));
    }

    @Override
    public boolean equals(Object obj) {
        if (this == obj) return true;
        if (!(obj instanceof Vec3 other)) return false;
        return Double.compare(other.x, this.x) == 0
            && Double.compare(other.y, this.y) == 0
            && Double.compare(other.z, this.z) == 0;
    }

    @Override
    public int hashCode() {
        long bits = Double.doubleToLongBits(this.x);
        int res = (int) (bits ^ (bits >>> 32));
        bits = Double.doubleToLongBits(this.y);
        res = 31 * res + (int) (bits ^ (bits >>> 32));
        bits = Double.doubleToLongBits(this.z);
        return 31 * res + (int) (bits ^ (bits >>> 32));
    }

    @Override
    public String toString() {
        return "(" + this.x + ", " + this.y + ", " + this.z + ")";
    }
}
