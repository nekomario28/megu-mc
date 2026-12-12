package net.minecraft.world.inventory;

import java.util.ArrayList;
import java.util.List;
import net.megu.neoforge.S1MixinRuntime;
import net.minecraft.world.Container;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.item.ItemStack;

public abstract class AbstractContainerMenu {
    public final int containerId;
    private final MenuType<?> menuType;
    public final List<Slot> slots = new ArrayList<>();
    private final List<DataSlot> dataSlots = new ArrayList<>();
    private ItemStack carried = ItemStack.EMPTY;

    protected AbstractContainerMenu(MenuType<?> menuType, int containerId) {
        this.menuType = menuType;
        this.containerId = containerId;
    }

    public MenuType<?> getType() { return menuType; }

    protected Slot addSlot(Slot slot) {
        slots.add(slot);
        return slot;
    }

    protected DataSlot addDataSlot(DataSlot slot) {
        dataSlots.add(slot);
        return slot;
    }

    protected void addDataSlots(ContainerData data) {
        for (int i = 0; i < data.getCount(); i++) {
            addDataSlot(DataSlot.forContainerData(i, data));
        }
    }

    protected void addStandardInventorySlots(Container container, int x, int y) {
        for (int row = 0; row < 3; row++) {
            for (int col = 0; col < 9; col++) {
                addSlot(new Slot(container, col + row * 9 + 9, x + col * 18, y + row * 18));
            }
        }
        for (int col = 0; col < 9; col++) {
            addSlot(new Slot(container, col, x + col * 18, y + 58));
        }
    }

    public void setData(int id, int value) {
        if (id >= 0 && id < dataSlots.size()) {
            dataSlots.get(id).set(value);
        }
    }

    public void broadcastChanges() {
        if (S1MixinRuntime.isActive()) {
            var ci = S1MixinRuntime.dispatchHead("net/minecraft/world/inventory/AbstractContainerMenu",
                "broadcastChanges", this, new Object[0]);
            if (ci != null && ci.isCancelled()) return;
        }
        if (S1MixinRuntime.isActive()) {
            S1MixinRuntime.dispatchReturn("net/minecraft/world/inventory/AbstractContainerMenu",
                "broadcastChanges", this, new Object[0]);
        }
    }

    public Slot getSlot(int index) { return slots.get(index); }

    public List<ItemStack> getItems() {
        List<ItemStack> out = new ArrayList<>(slots.size());
        for (Slot s : slots) out.add(s.getItem());
        return out;
    }

    public ItemStack getCarried() { return carried; }
    public void setCarried(ItemStack stack) { this.carried = stack == null ? ItemStack.EMPTY : stack; }

    public abstract boolean stillValid(Player player);
    public abstract ItemStack quickMoveStack(Player player, int index);
}
