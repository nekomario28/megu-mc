package net.minecraft.world;

import net.minecraft.network.chat.Component;
import net.minecraft.world.entity.player.Inventory;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.inventory.AbstractContainerMenu;

public interface MenuProvider {
    Component getDisplayName();

    AbstractContainerMenu createMenu(int containerId, Inventory playerInventory, Player player);

    default AbstractContainerMenu createMenu(int containerId, int unused, Player player) {
        return createMenu(containerId, player != null ? player.getInventory() : null, player);
    }
}
