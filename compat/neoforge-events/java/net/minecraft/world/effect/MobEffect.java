package net.minecraft.world.effect;

public class MobEffect {
    private final boolean beneficial;
    private final int color;

    public MobEffect() {
        this(true, 0xFFFFFF);
    }

    public MobEffect(boolean beneficial, int color) {
        this.beneficial = beneficial;
        this.color = color;
    }

    public boolean isBeneficial() { return beneficial; }
    public int getColor() { return color; }
}
