package net.minecraft.world.level.material;

import net.minecraft.resources.ResourceLocation;

public final class Fluids {
    public static final Fluid EMPTY = new Fluid(ResourceLocation.fromNamespaceAndPath("minecraft", "empty"), 0);
    public static final FlowingFluid WATER = new FlowingFluid(ResourceLocation.fromNamespaceAndPath("minecraft", "water"), 1);
    public static final FlowingFluid FLOWING_WATER = new FlowingFluid(ResourceLocation.fromNamespaceAndPath("minecraft", "flowing_water"), 2);
    public static final FlowingFluid LAVA = new FlowingFluid(ResourceLocation.fromNamespaceAndPath("minecraft", "lava"), 3);
    public static final FlowingFluid FLOWING_LAVA = new FlowingFluid(ResourceLocation.fromNamespaceAndPath("minecraft", "flowing_lava"), 4);

    private static final Fluid[] BY_ID = {EMPTY, WATER, FLOWING_WATER, LAVA, FLOWING_LAVA};

    private Fluids() { }

    public static Fluid byId(int id) {
        if (id < 0 || id >= BY_ID.length) {
            throw new IllegalArgumentException("Unknown fluid id: " + id);
        }
        return BY_ID[id];
    }

    public static int idOf(Fluid fluid) {
        return fluid == null ? 0 : fluid.numericId();
    }
}
