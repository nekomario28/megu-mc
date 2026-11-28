package net.neoforged.neoforge.common.extensions;

import java.util.Optional;
import net.minecraft.core.BlockPos;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.state.BlockState;

/**
 * The block-extension slot a respawn block answers: "may I host a respawn point,
 * and where does the player stand".
 *
 * <p>Upstream declares this as
 * {@code Optional<ServerPlayer.RespawnPosAngle> getRespawnPosition(BlockState, EntityType<?>, LevelReader, BlockPos, float)},
 * where an empty result means "this block cannot host a point here" and a present
 * one carries the position <em>and</em> the yaw the player faces. This adapter is
 * bounded to the vocabulary it can compile against today, so the method takes the
 * {@link Level} facade instead of a {@code LevelReader} and answers a
 * {@link BlockPos} without the yaw: the caller keeps the yaw it already has from
 * the stand-up search, which is the same split the spine's {@code RespawnPoint}
 * seam uses.
 *
 * <p>The empty default is the reference's own fail-open answer: a block that does
 * not override the method cannot host a point, so the vanilla bed and anchor
 * rules keep deciding and the spine never has to know which blocks are which.
 *
 * <p>Two host-side pieces are still outside this adapter and are tracked as its
 * integration points: {@code net/minecraft} needs {@code EntityType},
 * {@code LevelReader} and the {@code ServerPlayer.RespawnPosAngle} record before
 * the upstream signature can be declared verbatim, and {@code Block} needs to
 * implement this interface before a mod's override can be reached at all.
 */
public interface IBlockExtension {
    default Block self() { return (Block) this; }

    /**
     * The position a respawn at this block would put the player at, or empty when
     * this block cannot host one.
     *
     * @param state       the block state being used
     * @param level       the level the block is in
     * @param pos         the block position in that level
     * @param orientation the angle the entity had when the point was set
     */
    default Optional<BlockPos> getRespawnPosition(BlockState state, Level level, BlockPos pos, float orientation) {
        return Optional.empty();
    }
}
