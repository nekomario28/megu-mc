package net.minecraft.world.item.crafting;

import net.minecraft.resources.ResourceLocation;

public interface RecipeType<T extends Recipe<?>> {
    static <T extends Recipe<?>> RecipeType<T> simple(ResourceLocation name) {
        String id = name.toString();
        return new RecipeType<>() {
            @Override public String toString() { return id; }
        };
    }
}
