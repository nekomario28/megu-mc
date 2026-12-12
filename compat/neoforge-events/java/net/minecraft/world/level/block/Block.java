package net.minecraft.world.level.block;

import net.megu.neoforge.S4CapabilityBridge;
import net.minecraft.world.level.block.state.BlockBehaviour;
import net.minecraft.world.level.block.state.BlockState;

public class Block extends BlockBehaviour {
    private final int fixedStateId;

    public Block(Properties properties) {
        super(properties);
        this.fixedStateId = -1;
    }

    Block(Properties properties, int fixedStateId) {
        super(properties);
        this.fixedStateId = fixedStateId;
    }

    public final BlockState defaultBlockState() {
        return new BlockState(fixedStateId >= 0 ? fixedStateId : S4CapabilityBridge.stateForBlock(this));
    }
}
