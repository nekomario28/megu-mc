package net.neoforged.neoforge.event.entity.player;

import net.minecraft.world.entity.player.Player;
import net.neoforged.bus.api.Event;

public abstract class PlayerEvent extends Event {
    private final Player player;

    public PlayerEvent(Player player) { this.player = player; }
    public Player getEntity() { return player; }

    public static class PlayerLoggedInEvent extends PlayerEvent {
        public PlayerLoggedInEvent(Player player) { super(player); }
    }

    public static class PlayerLoggedOutEvent extends PlayerEvent {
        public PlayerLoggedOutEvent(Player player) { super(player); }
    }

    /**
     * Host-driven post-respawn observer: the player has already been released at
     * the point the {@code Respawn} seam resolved.
     *
     * <p>It is not cancellable upstream and it cannot move the player, so a mod
     * that needs to move or refuse a respawn belongs on
     * {@link PlayerSetSpawnEvent} (which decides the point) instead of here.
     */
    public static class PlayerRespawnEvent extends PlayerEvent {
        private final boolean endConquered;

        public PlayerRespawnEvent(Player player, boolean endConquered) {
            super(player);
            this.endConquered = endConquered;
        }

        /** True when the respawn came from the player conquering the End. */
        public boolean isEndConquered() { return endConquered; }
    }
}
