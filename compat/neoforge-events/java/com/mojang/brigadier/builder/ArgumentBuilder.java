package com.mojang.brigadier.builder;

import com.mojang.brigadier.Command;
import java.util.Objects;

public abstract class ArgumentBuilder<S, T extends ArgumentBuilder<S, T>> {
    private Command<S> command;

    protected abstract T getThis();

    public T executes(Command<S> command) {
        this.command = Objects.requireNonNull(command);
        return getThis();
    }

    public Command<S> getCommand() {
        return command;
    }
}
