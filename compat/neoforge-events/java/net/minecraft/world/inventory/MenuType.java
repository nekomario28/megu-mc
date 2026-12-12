package net.minecraft.world.inventory;

import java.util.Objects;
import net.minecraft.world.entity.player.Inventory;
import net.minecraft.world.flag.FeatureFlagSet;

public class MenuType<T extends AbstractContainerMenu> {
    private final MenuSupplier<T> constructor;
    private final FeatureFlagSet requiredFeatures;

    public MenuType(MenuSupplier<T> constructor, FeatureFlagSet requiredFeatures) {
        this.constructor = Objects.requireNonNull(constructor, "constructor");
        this.requiredFeatures = Objects.requireNonNull(requiredFeatures, "requiredFeatures");
    }

    public T create(int containerId, Inventory playerInventory) {
        return constructor.create(containerId, playerInventory);
    }

    public FeatureFlagSet requiredFeatures() {
        return requiredFeatures;
    }

    @FunctionalInterface
    public interface MenuSupplier<T extends AbstractContainerMenu> {
        T create(int containerId, Inventory playerInventory);
    }
}
