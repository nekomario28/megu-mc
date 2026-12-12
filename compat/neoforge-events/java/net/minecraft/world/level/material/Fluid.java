package net.minecraft.world.level.material;

import java.util.Objects;
import net.minecraft.resources.ResourceLocation;

public class Fluid {
    private final ResourceLocation id;
    private final int numericId;

    public Fluid(ResourceLocation id, int numericId) {
        this.id = Objects.requireNonNull(id);
        this.numericId = numericId;
    }

    public ResourceLocation id() {
        return id;
    }

    public int numericId() {
        return numericId;
    }

    @Override
    public String toString() {
        return id.toString();
    }
}
