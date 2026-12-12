package net.minecraft.world.flag;

import java.util.Arrays;
import java.util.Collections;
import java.util.LinkedHashSet;
import java.util.Set;

public final class FeatureFlagSet {
    private final Set<FeatureFlag> flags;

    private FeatureFlagSet(Set<FeatureFlag> flags) {
        this.flags = Collections.unmodifiableSet(flags);
    }

    public static FeatureFlagSet of(FeatureFlag flag) {
        Set<FeatureFlag> set = new LinkedHashSet<>();
        if (flag != null) set.add(flag);
        return new FeatureFlagSet(set);
    }

    public static FeatureFlagSet of(FeatureFlag... flags) {
        Set<FeatureFlag> set = new LinkedHashSet<>();
        if (flags != null) {
            for (FeatureFlag f : flags) if (f != null) set.add(f);
        }
        return new FeatureFlagSet(set);
    }

    public boolean contains(FeatureFlag flag) { return flags.contains(flag); }
    public boolean isEmpty() { return flags.isEmpty(); }
}
