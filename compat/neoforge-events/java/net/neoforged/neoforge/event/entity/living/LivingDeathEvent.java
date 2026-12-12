package net.neoforged.neoforge.event.entity.living;

import net.minecraft.world.entity.LivingEntity;
import net.neoforged.bus.api.ICancellableEvent;

/** Host-driven NeoForge 1.21.1 living death event facade. */
public class LivingDeathEvent extends LivingEvent implements ICancellableEvent {
    public LivingDeathEvent(LivingEntity entity) {
        super(entity);
    }
}
