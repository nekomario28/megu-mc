package net.minecraft.world.effect;

import java.util.Objects;

public class MobEffectInstance {
    private final MobEffect effect;
    private int duration;
    private final int amplifier;
    private final boolean ambient;
    private final boolean visible;

    public MobEffectInstance(MobEffect effect, int duration) {
        this(effect, duration, 0, false, true);
    }

    public MobEffectInstance(MobEffect effect, int duration, int amplifier) {
        this(effect, duration, amplifier, false, true);
    }

    public MobEffectInstance(MobEffect effect, int duration, int amplifier, boolean ambient, boolean visible) {
        this.effect = Objects.requireNonNull(effect, "effect");
        this.duration = Math.max(0, duration);
        this.amplifier = Math.max(0, amplifier);
        this.ambient = ambient;
        this.visible = visible;
    }

    public MobEffect getEffect() { return effect; }
    public int getDuration() { return duration; }
    public int getAmplifier() { return amplifier; }
    public boolean isAmbient() { return ambient; }
    public boolean isVisible() { return visible; }
}
