package net.minecraft.world.flag;

public final class FeatureFlags {
    public static final FeatureFlag VANILLA = new FeatureFlag("vanilla");
    public static final FeatureFlagSet VANILLA_SET = FeatureFlagSet.of(VANILLA);

    private FeatureFlags() { }
}
