package net.neoforged.fml;

import net.neoforged.bus.api.IEventBus;

/**
 * Bounded stand-in for FML's abstract container. Upstream creates one per mod
 * before constructing the {@code @Mod} class and injects it into that
 * constructor. Only the members listed in {@code shim-surface.json} exist, so
 * every other FML container member fails the static check before any mod class
 * loads instead of linking late.
 */
public final class ModContainer {
    private final String modId;
    private final IEventBus eventBus;

    public ModContainer(String modId, IEventBus eventBus) {
        this.modId = modId;
        this.eventBus = eventBus;
    }

    public String getModId() { return modId; }

    /** FML 4.0.39 seeds the namespace from the mod ID, so both members agree. */
    public String getNamespace() { return modId; }

    public IEventBus getEventBus() { return eventBus; }
}
