package net.minecraft.network.chat;

import java.util.Objects;

public class MutableComponent implements Component {
    private final StringBuilder text;

    public MutableComponent(String text) {
        this.text = new StringBuilder(Objects.requireNonNull(text));
    }

    @Override
    public String getString() {
        return text.toString();
    }

    public MutableComponent append(String suffix) {
        text.append(Objects.requireNonNull(suffix));
        return this;
    }

    public MutableComponent append(Component suffix) {
        text.append(Objects.requireNonNull(suffix).getString());
        return this;
    }

    @Override
    public String toString() {
        return getString();
    }

    @Override
    public boolean equals(Object other) {
        return other instanceof Component c && getString().equals(c.getString());
    }

    @Override
    public int hashCode() {
        return getString().hashCode();
    }
}
