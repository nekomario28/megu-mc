package net.minecraft.network.chat;

import java.util.Objects;

public interface Component {
    String getString();

    default String text() {
        return getString();
    }

    static MutableComponent literal(String text) {
        return new MutableComponent(Objects.requireNonNull(text));
    }

    static MutableComponent translatable(String key) {
        return new MutableComponent(Objects.requireNonNull(key));
    }

    static MutableComponent translatable(String key, Object... args) {
        return new MutableComponent(Objects.requireNonNull(key));
    }

    static MutableComponent empty() {
        return new MutableComponent("");
    }
}
