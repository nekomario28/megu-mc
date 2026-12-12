package net.neoforged.neoforge.event.entity;

import net.minecraft.world.entity.Entity;
import net.minecraft.world.level.Level;
import net.neoforged.bus.api.Event;
import net.neoforged.bus.api.ICancellableEvent;

/** Host-driven NeoForge 1.21.1 entity join-level event facade. */
public class EntityJoinLevelEvent extends Event implements ICancellableEvent {
    private final Entity entity;
    private final Level level;
    private final boolean loadedFromDisk;

    public EntityJoinLevelEvent(Entity entity, Level level, boolean loadedFromDisk) {
        this.entity = entity;
        this.level = level;
        this.loadedFromDisk = loadedFromDisk;
    }

    public Entity getEntity() { return entity; }
    public Level getLevel() { return level; }
    public boolean loadedFromDisk() { return loadedFromDisk; }
}
