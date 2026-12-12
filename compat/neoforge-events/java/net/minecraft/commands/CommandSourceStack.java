package net.minecraft.commands;

import java.util.Objects;
import java.util.function.Supplier;
import net.megu.neoforge.S1MixinRuntime;
import net.minecraft.network.chat.Component;
import net.minecraft.core.BlockPos;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.world.level.Level;

public class CommandSourceStack {
    private final ServerLevel level;
    private final ServerPlayer player;
    private final BlockPos position;

    public CommandSourceStack(Level level, ServerPlayer player) {
        this(level, player, new BlockPos(0, 0, 0));
    }

    public CommandSourceStack(Level level, ServerPlayer player, BlockPos position) {
        Objects.requireNonNull(level);
        this.level = level instanceof ServerLevel sl ? sl : new ServerLevel(level);
        this.player = Objects.requireNonNull(player);
        this.position = Objects.requireNonNull(position);
    }

    public ServerLevel getLevel() { return level; }
    public ServerPlayer getPlayer() { return player; }
    public BlockPos getPosition() { return position; }
    public void sendSuccess(Supplier<Component> messageSupplier, boolean broadcastToOperators) {
        sendSuccess(Objects.requireNonNull(messageSupplier).get(), broadcastToOperators);
    }

    public void sendSuccess(Component message, boolean broadcastToOperators) {
        if (S1MixinRuntime.isActive()) {
            var ci = S1MixinRuntime.dispatchHead("net/minecraft/commands/CommandSourceStack", "sendSuccess",
                this, new Object[] {message, broadcastToOperators});
            if (ci != null && ci.isCancelled()) return;
        }
        player.sendSystemMessage(message);
        if (S1MixinRuntime.isActive()) {
            S1MixinRuntime.dispatchReturn("net/minecraft/commands/CommandSourceStack", "sendSuccess",
                this, new Object[] {message, broadcastToOperators});
        }
    }
}
