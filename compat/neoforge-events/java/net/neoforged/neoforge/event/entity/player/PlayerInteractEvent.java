package net.neoforged.neoforge.event.entity.player;

import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.world.InteractionHand;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.level.Level;
import net.neoforged.bus.api.ICancellableEvent;

/** Host-driven NeoForge 1.21.1 player interaction event facade. */
public abstract class PlayerInteractEvent extends PlayerEvent {
    private final InteractionHand hand;
    private final BlockPos pos;
    private final Direction face;
    private final Level level;
    private final ItemStack stack;

    protected PlayerInteractEvent(Player player, InteractionHand hand, BlockPos pos,
                                  Direction face, Level level, ItemStack stack) {
        super(player);
        this.hand = hand;
        this.pos = pos;
        this.face = face;
        this.level = level;
        this.stack = stack;
    }

    public InteractionHand getHand() { return hand; }
    public BlockPos getPos() { return pos; }
    public Direction getFace() { return face; }
    public Level getLevel() { return level; }
    public ItemStack getItemStack() { return stack; }

    public static class RightClickBlock extends PlayerInteractEvent implements ICancellableEvent {
        public RightClickBlock(Player player, InteractionHand hand, BlockPos pos,
                               Direction face, Level level, ItemStack stack) {
            super(player, hand, pos, face, level, stack);
        }
    }
}
