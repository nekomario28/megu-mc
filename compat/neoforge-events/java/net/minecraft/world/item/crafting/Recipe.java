package net.minecraft.world.item.crafting;

import java.util.List;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.level.Level;

public interface Recipe<T extends RecipeInput> {
    boolean matches(T input, Level level);
    ItemStack assemble(T input);
    boolean canCraftInDimensions(int width, int height);
    ItemStack getResultItem();
    RecipeSerializer<?> getSerializer();
    RecipeType<?> getType();

    default List<Ingredient> getIngredients() {
        return List.of();
    }
}
