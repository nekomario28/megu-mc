package net.neoforged.neoforge.event.entity.player;

import net.minecraft.core.BlockPos;
import net.minecraft.resources.ResourceKey;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.level.Level;
import net.neoforged.bus.api.ICancellableEvent;

/**
 * Host-driven NeoForge spawn-point event: it fires when a player's respawn point
 * is set or reset, and cancelling it keeps the point the player already had.
 *
 * <p>This is the code half of the spine's {@code RespawnPoint} seam. The block
 * half is data — the {@code DataMap<RespawnBlockRole>} row saying which blocks
 * host a point and which stand-up order they use — so a modded bed, a datapack
 * anchor and a custom spawn block run the vanilla ordered search without a Java
 * class here. A {@code null} {@link #getNewSpawn()} is the reference's "reset the
 * point" case, exactly as upstream declares it.
 */
public class PlayerSetSpawnEvent extends PlayerEvent implements ICancellableEvent {
    private final ResourceKey<Level> spawnLevel;
    private final BlockPos newSpawn;
    private final boolean forced;

    public PlayerSetSpawnEvent(Player player, ResourceKey<Level> spawnLevel, BlockPos newSpawn, boolean forced) {
        super(player);
        this.spawnLevel = spawnLevel;
        this.newSpawn = newSpawn;
        this.forced = forced;
    }

    /** True when the point is being set by a command or a respawn anchor rather than by sleeping. */
    public boolean isForced() { return forced; }

    /** The new spawn position, or {@code null} when the point is being reset. */
    public BlockPos getNewSpawn() { return newSpawn; }

    public ResourceKey<Level> getSpawnLevel() { return spawnLevel; }
}
