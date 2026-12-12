package net.minecraft.world.level.storage.loot;

import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.Map;
import java.util.NoSuchElementException;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.storage.loot.parameters.LootContextParam;
import net.minecraft.world.level.storage.loot.parameters.LootContextParamSet;

public final class LootParams {
    private final Level level;
    private final Map<LootContextParam<?>, Object> params;
    private final float luck;

    private LootParams(Level level, Map<LootContextParam<?>, Object> params, float luck) {
        this.level = level;
        this.params = Collections.unmodifiableMap(params);
        this.luck = luck;
    }

    public Level getLevel() { return level; }
    public float getLuck() { return luck; }
    public boolean hasParam(LootContextParam<?> param) { return params.containsKey(param); }

    @SuppressWarnings("unchecked")
    public <T> T getParameter(LootContextParam<T> param) {
        T val = (T) params.get(param);
        if (val == null) throw new NoSuchElementException(param.getName().toString());
        return val;
    }

    @SuppressWarnings("unchecked")
    public <T> T getOptionalParameter(LootContextParam<T> param) {
        return (T) params.get(param);
    }

    public static final class Builder {
        private final Level level;
        private final Map<LootContextParam<?>, Object> params = new LinkedHashMap<>();
        private float luck;

        public Builder(Level level) {
            this.level = level;
        }

        public <T> Builder withParameter(LootContextParam<T> param, T value) {
            params.put(param, value);
            return this;
        }

        public <T> Builder withOptionalParameter(LootContextParam<T> param, T value) {
            if (value == null) params.remove(param);
            else params.put(param, value);
            return this;
        }

        public Builder withLuck(float luck) {
            this.luck = luck;
            return this;
        }

        public LootParams create(LootContextParamSet paramSet) {
            if (paramSet != null) {
                for (LootContextParam<?> req : paramSet.getRequired()) {
                    if (!params.containsKey(req)) {
                        throw new IllegalArgumentException("Missing required loot param: " + req.getName());
                    }
                }
            }
            return new LootParams(level, new LinkedHashMap<>(params), luck);
        }
    }
}
