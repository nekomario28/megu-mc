package net.minecraft.world.item.crafting;

import java.util.ArrayList;
import java.util.Collection;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import net.minecraft.resources.ResourceLocation;
import net.minecraft.world.level.Level;

public class RecipeManager {
    private final Map<ResourceLocation, RecipeHolder<?>> byName = new LinkedHashMap<>();

    public void addRecipe(RecipeHolder<?> holder) {
        if (holder != null && holder.id() != null && holder.value() != null) {
            byName.put(holder.id(), holder);
        }
    }

    public Optional<RecipeHolder<?>> byKey(ResourceLocation id) {
        return Optional.ofNullable(byName.get(id));
    }

    public Collection<RecipeHolder<?>> getRecipes() {
        return Collections.unmodifiableCollection(byName.values());
    }

    @SuppressWarnings("unchecked")
    public <I extends RecipeInput, T extends Recipe<I>> List<RecipeHolder<T>> getAllRecipesFor(RecipeType<T> type) {
        List<RecipeHolder<T>> matches = new ArrayList<>();
        for (RecipeHolder<?> holder : byName.values()) {
            if (holder.value().getType() == type) {
                matches.add((RecipeHolder<T>) holder);
            }
        }
        return matches;
    }

    @SuppressWarnings("unchecked")
    public <I extends RecipeInput, T extends Recipe<I>> Optional<RecipeHolder<T>> getRecipeFor(
            RecipeType<T> type, I input, Level level) {
        for (RecipeHolder<?> holder : byName.values()) {
            if (holder.value().getType() == type) {
                T recipe = (T) holder.value();
                if (recipe.matches(input, level)) {
                    return Optional.of((RecipeHolder<T>) holder);
                }
            }
        }
        return Optional.empty();
    }
}
