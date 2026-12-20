package net.minecraft.core;

import java.util.Locale;

/** Vanilla 1.21.1 Direction enum shim surface. */
public enum Direction {
    DOWN(0, 1, -1, "down", AxisDirection.NEGATIVE, Axis.Y, 0, -1, 0),
    UP(1, 0, -1, "up", AxisDirection.POSITIVE, Axis.Y, 0, 1, 0),
    NORTH(2, 3, 2, "north", AxisDirection.NEGATIVE, Axis.Z, 0, 0, -1),
    SOUTH(3, 2, 0, "south", AxisDirection.POSITIVE, Axis.Z, 0, 0, 1),
    WEST(4, 5, 1, "west", AxisDirection.NEGATIVE, Axis.X, -1, 0, 0),
    EAST(5, 4, 3, "east", AxisDirection.POSITIVE, Axis.X, 1, 0, 0);

    private static final Direction[] BY_3D = values();

    private final int data3d;
    private final int oppositeIndex;
    private final int data2d;
    private final String name;
    private final AxisDirection axisDirection;
    private final Axis axis;
    private final int stepX;
    private final int stepY;
    private final int stepZ;

    Direction(int data3d, int oppositeIndex, int data2d, String name,
              AxisDirection axisDirection, Axis axis, int stepX, int stepY, int stepZ) {
        this.data3d = data3d;
        this.oppositeIndex = oppositeIndex;
        this.data2d = data2d;
        this.name = name;
        this.axisDirection = axisDirection;
        this.axis = axis;
        this.stepX = stepX;
        this.stepY = stepY;
        this.stepZ = stepZ;
    }

    public int get3DDataValue() { return data3d; }
    public int get2DDataValue() { return data2d; }
    public Direction getOpposite() { return BY_3D[oppositeIndex]; }
    public Axis getAxis() { return axis; }
    public AxisDirection getAxisDirection() { return axisDirection; }
    public int getStepX() { return stepX; }
    public int getStepY() { return stepY; }
    public int getStepZ() { return stepZ; }
    public String getName() { return name; }

    public Direction getClockWise() {
        return switch (this) {
            case NORTH -> EAST;
            case EAST -> SOUTH;
            case SOUTH -> WEST;
            case WEST -> NORTH;
            default -> throw new IllegalStateException("Unable to get Y-rotated facing of " + this);
        };
    }

    public Direction getCounterClockWise() {
        return switch (this) {
            case NORTH -> WEST;
            case WEST -> SOUTH;
            case SOUTH -> EAST;
            case EAST -> NORTH;
            default -> throw new IllegalStateException("Unable to get CCW facing of " + this);
        };
    }

    public static Direction from3DDataValue(int index) {
        return BY_3D[Math.floorMod(index, BY_3D.length)];
    }

    public enum Axis {
        X, Y, Z;

        public boolean isVertical() { return this == Y; }
        public boolean isHorizontal() { return this == X || this == Z; }
        public String getName() { return name().toLowerCase(Locale.ROOT); }
    }

    public enum AxisDirection {
        POSITIVE(1),
        NEGATIVE(-1);

        private final int step;

        AxisDirection(int step) { this.step = step; }
        public int getStep() { return step; }
        public AxisDirection opposite() { return this == POSITIVE ? NEGATIVE : POSITIVE; }
    }
}
