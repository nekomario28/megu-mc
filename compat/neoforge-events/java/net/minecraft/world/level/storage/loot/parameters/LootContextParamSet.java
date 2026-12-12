package net.minecraft.world.level.storage.loot.parameters;

import java.util.Collections;
import java.util.LinkedHashSet;
import java.util.Set;

public final class LootContextParamSet {
    public static final LootContextParamSet EMPTY = new LootContextParamSet(Set.of(), Set.of());
    private final Set<LootContextParam<?>> required;
    private final Set<LootContextParam<?>> allowed;

    public LootContextParamSet(Set<LootContextParam<?>> required, Set<LootContextParam<?>> optional) {
        this.required = Collections.unmodifiableSet(new LinkedHashSet<>(required));
        Set<LootContextParam<?>> all = new LinkedHashSet<>(required);
        all.addAll(optional);
        this.allowed = Collections.unmodifiableSet(all);
    }

    public Set<LootContextParam<?>> getRequired() { return required; }
    public Set<LootContextParam<?>> getAllowed() { return allowed; }
}
