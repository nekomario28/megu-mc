package com.mojang.brigadier.builder;

import java.util.Objects;

public class LiteralArgumentBuilder<S> extends ArgumentBuilder<S, LiteralArgumentBuilder<S>> {
    private final String literal;

    protected LiteralArgumentBuilder(String literal) {
        this.literal = Objects.requireNonNull(literal);
    }

    public static <S> LiteralArgumentBuilder<S> literal(String literal) {
        return new LiteralArgumentBuilder<>(literal);
    }

    @Override
    protected LiteralArgumentBuilder<S> getThis() {
        return this;
    }

    public String getLiteral() {
        return literal;
    }
}
