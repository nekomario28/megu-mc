package net.minecraft.server.level;

import net.megu.neoforge.DirectBatchBridge;
import net.minecraft.core.BlockPos;
import net.minecraft.resources.ResourceKey;
import net.minecraft.world.item.crafting.RecipeManager;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.state.BlockState;

public class ServerLevel extends Level {
    private final Level delegate;

    public ServerLevel() {
        super();
        this.delegate = null;
    }

    public ServerLevel(int dimension) {
        super(dimension);
        this.delegate = null;
    }

    public ServerLevel(int dimension, DirectBatchBridge.TickContext tickContext) {
        super(dimension, tickContext);
        this.delegate = null;
    }

    public ServerLevel(Level delegate) {
        super();
        this.delegate = delegate;
    }

    @Override
    public RecipeManager getRecipeManager() {
        return delegate != null ? delegate.getRecipeManager() : super.getRecipeManager();
    }

    @Override
    public ResourceKey<Level> dimension() {
        return delegate != null ? delegate.dimension() : super.dimension();
    }

    @Override
    public BlockState getBlockState(BlockPos pos) {
        return delegate != null ? delegate.getBlockState(pos) : super.getBlockState(pos);
    }

    @Override
    public boolean setBlock(BlockPos pos, BlockState state, int flags) {
        return delegate != null ? delegate.setBlock(pos, state, flags) : super.setBlock(pos, state, flags);
    }
}
