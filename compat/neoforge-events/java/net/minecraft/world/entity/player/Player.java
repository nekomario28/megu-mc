package net.minecraft.world.entity.player;

import net.megu.neoforge.MutationBuffer;
import net.megu.neoforge.S1MixinRuntime;
import net.minecraft.network.chat.Component;
import net.minecraft.world.entity.LivingEntity;

public class Player extends LivingEntity {
    private final int eid;
    private final Component name;
    private final Inventory inventory = new Inventory(this);

    public Player(int eid, String name) {
        this.eid = eid;
        this.name = Component.literal(name);
    }

    public int getEid() { return eid; }
    public Component getName() { return name; }
    public Inventory getInventory() { return inventory; }
    public void sendSystemMessage(Component message) {
        if (S1MixinRuntime.isActive()) {
            var ci = S1MixinRuntime.dispatchHead("net/minecraft/world/entity/player/Player",
                "sendSystemMessage", this, new Object[] {message});
            if (ci != null && ci.isCancelled()) return;
            var sci = S1MixinRuntime.dispatchHead("net/minecraft/server/level/ServerPlayer",
                "sendSystemMessage", this, new Object[] {message});
            if (sci != null && sci.isCancelled()) return;
        }
        MutationBuffer.append(new MutationBuffer.SendSystemMessage(eid, message.getString()));
        if (S1MixinRuntime.isActive()) {
            S1MixinRuntime.dispatchReturn("net/minecraft/world/entity/player/Player",
                "sendSystemMessage", this, new Object[] {message});
            S1MixinRuntime.dispatchReturn("net/minecraft/server/level/ServerPlayer",
                "sendSystemMessage", this, new Object[] {message});
        }
    }
}
