package net.minecraft.world.level.storage.loot;

import net.minecraft.world.level.Level;
import net.minecraft.world.level.storage.loot.parameters.LootContextParam;

public final class LootContext {
    private final LootParams params;

    public LootContext(LootParams params) {
        this.params = params;
    }

    public Level getLevel() { return params.getLevel(); }
    public float getLuck() { return params.getLuck(); }
    public boolean hasParam(LootContextParam<?> param) { return params.hasParam(param); }
    public <T> T getParam(LootContextParam<T> param) { return params.getParameter(param); }
    public <T> T getParamOrNull(LootContextParam<T> param) { return params.getOptionalParameter(param); }
}
