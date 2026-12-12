package net.neoforged.neoforge.fluids;

import java.util.Objects;
import net.minecraft.world.level.material.Fluid;
import net.minecraft.world.level.material.Fluids;

public final class FluidStack {
    public static final FluidStack EMPTY = new FluidStack(Fluids.EMPTY, 0);

    private final Fluid fluid;
    private int amount;

    public FluidStack(Fluid fluid, int amount) {
        Objects.requireNonNull(fluid, "fluid");
        if (fluid == Fluids.EMPTY || amount <= 0) {
            this.fluid = Fluids.EMPTY;
            this.amount = 0;
        } else {
            this.fluid = fluid;
            this.amount = amount;
        }
    }

    public boolean isEmpty() {
        return this == EMPTY || fluid == Fluids.EMPTY || amount <= 0;
    }

    public Fluid getFluid() {
        return isEmpty() ? Fluids.EMPTY : fluid;
    }

    public int getAmount() {
        return isEmpty() ? 0 : amount;
    }

    public void setAmount(int amount) {
        if (this == EMPTY) {
            throw new IllegalStateException("Cannot modify FluidStack.EMPTY");
        }
        this.amount = Math.max(0, amount);
    }

    public void grow(int delta) {
        setAmount(this.amount + delta);
    }

    public void shrink(int delta) {
        setAmount(this.amount - delta);
    }

    public FluidStack copy() {
        return isEmpty() ? EMPTY : new FluidStack(fluid, amount);
    }

    public FluidStack copyWithAmount(int newAmount) {
        return isEmpty() || newAmount <= 0 ? EMPTY : new FluidStack(fluid, newAmount);
    }

    public FluidStack split(int take) {
        if (isEmpty() || take <= 0) return EMPTY;
        int moved = Math.min(take, amount);
        FluidStack out = new FluidStack(fluid, moved);
        shrink(moved);
        return out;
    }

    public boolean is(Fluid other) {
        return getFluid() == other;
    }

    public static boolean isSameFluid(FluidStack a, FluidStack b) {
        if (a == null || b == null) return false;
        return a.getFluid() == b.getFluid();
    }

    public static boolean matches(FluidStack a, FluidStack b) {
        if (a == b) return true;
        if (a == null || b == null) return false;
        return a.isEmpty() && b.isEmpty() || (a.getFluid() == b.getFluid() && a.getAmount() == b.getAmount());
    }

    @Override
    public String toString() {
        return getAmount() + " " + getFluid();
    }
}
