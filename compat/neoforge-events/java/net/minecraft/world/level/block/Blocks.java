package net.minecraft.world.level.block;

import net.minecraft.world.level.block.state.BlockBehaviour;

public final class Blocks {
    public static final Block AIR = new Block(BlockBehaviour.Properties.of(), 0);
    public static final Block STONE = new Block(BlockBehaviour.Properties.of(), 1);

    private Blocks() { }
}
