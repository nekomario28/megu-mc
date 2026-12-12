package net.minecraft.world;

import java.util.Objects;
import net.minecraft.network.chat.Component;
import net.minecraft.world.entity.player.Inventory;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.inventory.AbstractContainerMenu;

public final class SimpleMenuProvider implements MenuProvider {
    @FunctionalInterface
    public interface MenuConstructor {
        AbstractContainerMenu createMenu(int containerId, Inventory playerInventory, Player player);
    }

    private final MenuConstructor menuConstructor;
    private final Component title;

    public SimpleMenuProvider(MenuConstructor menuConstructor, Component title) {
        this.menuConstructor = Objects.requireNonNull(menuConstructor, "menuConstructor");
        this.title = Objects.requireNonNull(title, "title");
    }

    @Override public Component getDisplayName() { return title; }

    @Override public AbstractContainerMenu createMenu(int containerId, Inventory playerInventory, Player player) {
        return menuConstructor.createMenu(containerId, playerInventory, player);
    }
}
