package net.minecraft.world.level.block.state;

import net.megu.neoforge.S4CapabilityBridge;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;

/** Protocol 767 block state identifier; a lightweight immutable facade. */
public record BlockState(int stateId) {
    public BlockState() { this(0); }

    public Block getBlock() {
        if (stateId == 0) return Blocks.AIR;
        if (stateId == 1) return Blocks.STONE;
        return S4CapabilityBridge.blockForState(stateId);
    }

    public boolean is(Block block) {
        return block != null && getBlock() == block;
    }
}
