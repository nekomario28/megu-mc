package net.minecraft.util;

import java.util.Random;

/** Deterministic Minecraft 1.21.1 RandomSource shim surface. */
public interface RandomSource {
    static RandomSource create() {
        return create(0L);
    }

    static RandomSource create(long seed) {
        return new DeterministicRandomSource(seed);
    }

    RandomSource fork();
    void setSeed(long seed);
    int nextInt();
    int nextInt(int bound);

    default int nextIntBetweenInclusive(int min, int max) {
        return nextInt(max - min + 1) + min;
    }

    long nextLong();
    boolean nextBoolean();
    float nextFloat();
    double nextDouble();
    double nextGaussian();

    final class DeterministicRandomSource implements RandomSource {
        private final Random delegate;

        DeterministicRandomSource(long seed) {
            this.delegate = new Random(seed);
        }

        @Override public RandomSource fork() { return new DeterministicRandomSource(delegate.nextLong()); }
        @Override public void setSeed(long seed) { delegate.setSeed(seed); }
        @Override public int nextInt() { return delegate.nextInt(); }
        @Override public int nextInt(int bound) { return delegate.nextInt(bound); }
        @Override public long nextLong() { return delegate.nextLong(); }
        @Override public boolean nextBoolean() { return delegate.nextBoolean(); }
        @Override public float nextFloat() { return delegate.nextFloat(); }
        @Override public double nextDouble() { return delegate.nextDouble(); }
        @Override public double nextGaussian() { return delegate.nextGaussian(); }
    }
}
