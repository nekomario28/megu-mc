package net.minecraft.world.level.block.entity;

import net.megu.neoforge.S1MixinRuntime;
import net.minecraft.world.level.Level;

/** Base type for the bridge's activation-scoped block entity views. */
public abstract class BlockEntity {
    private boolean dirty;

    protected BlockEntity() { }

    public abstract Level getLevel();

    public void setChanged() {
        if (S1MixinRuntime.isActive()) {
            var ci = S1MixinRuntime.dispatchHead("net/minecraft/world/level/block/entity/BlockEntity",
                "setChanged", this, new Object[0]);
            if (ci != null && ci.isCancelled()) return;
        }
        checkActivation();
        dirty = true;
        if (S1MixinRuntime.isActive()) {
            S1MixinRuntime.dispatchReturn("net/minecraft/world/level/block/entity/BlockEntity",
                "setChanged", this, new Object[0]);
        }
    }

    protected final boolean isDirty() {
        checkActivation();
        return dirty;
    }

    protected void checkActivation() {
        throw new IllegalStateException("Block entity has no active bridge view");
    }
}
