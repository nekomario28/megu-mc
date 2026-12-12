package net.neoforged.neoforge.fluids.capability.templates;

import java.util.Objects;
import java.util.function.Predicate;
import net.megu.neoforge.S1MixinRuntime;
import net.neoforged.neoforge.fluids.FluidStack;
import net.neoforged.neoforge.fluids.IFluidTank;
import net.neoforged.neoforge.fluids.capability.IFluidHandler;

public class FluidTank implements IFluidHandler, IFluidTank {
    public Predicate<FluidStack> validator;
    public FluidStack fluid = FluidStack.EMPTY;
    public int capacity;

    public FluidTank(int capacity) {
        this(capacity, e -> true);
    }

    public FluidTank(int capacity, Predicate<FluidStack> validator) {
        this.capacity = Math.max(0, capacity);
        this.validator = Objects.requireNonNull(validator);
    }

    public FluidTank setCapacity(int capacity) {
        this.capacity = Math.max(0, capacity);
        return this;
    }

    public FluidTank setValidator(Predicate<FluidStack> validator) {
        this.validator = Objects.requireNonNull(validator);
        return this;
    }

    @Override
    public boolean isFluidValid(FluidStack stack) {
        return validator.test(stack);
    }

    @Override
    public int getCapacity() {
        return capacity;
    }

    @Override
    public FluidStack getFluid() {
        return fluid;
    }

    @Override
    public int getFluidAmount() {
        return fluid.getAmount();
    }

    @Override
    public int getTanks() {
        return 1;
    }

    @Override
    public FluidStack getFluidInTank(int tank) {
        return tank == 0 ? fluid : FluidStack.EMPTY;
    }

    @Override
    public int getTankCapacity(int tank) {
        return tank == 0 ? capacity : 0;
    }

    @Override
    public boolean isFluidValid(int tank, FluidStack stack) {
        return tank == 0 && isFluidValid(stack);
    }

    @Override
    public int fill(FluidStack resource, FluidAction action) {
        if (S1MixinRuntime.isActive()) {
            var ci = S1MixinRuntime.dispatchHead("net/neoforged/neoforge/fluids/capability/templates/FluidTank", "fill",
                this, new Object[] {resource, action});
            if (ci != null && ci.isCancelled()) return ci.getReturnValueI();
        }
        int filled = fillInternal(resource, action);
        if (S1MixinRuntime.isActive()) {
            S1MixinRuntime.dispatchReturn("net/neoforged/neoforge/fluids/capability/templates/FluidTank", "fill",
                this, new Object[] {resource, action});
        }
        return filled;
    }

    private int fillInternal(FluidStack resource, FluidAction action) {
        if (resource == null || resource.isEmpty() || !isFluidValid(resource)) {
            return 0;
        }
        if (action.simulate()) {
            if (fluid.isEmpty()) {
                return Math.min(capacity, resource.getAmount());
            }
            if (!FluidStack.isSameFluid(fluid, resource)) {
                return 0;
            }
            return Math.min(capacity - fluid.getAmount(), resource.getAmount());
        }
        if (fluid.isEmpty()) {
            fluid = resource.copyWithAmount(Math.min(capacity, resource.getAmount()));
            onContentsChanged();
            return fluid.getAmount();
        }
        if (!FluidStack.isSameFluid(fluid, resource)) {
            return 0;
        }
        int filled = capacity - fluid.getAmount();
        if (resource.getAmount() < filled) {
            fluid.grow(resource.getAmount());
            filled = resource.getAmount();
        } else {
            fluid.setAmount(capacity);
        }
        if (filled > 0) {
            onContentsChanged();
        }
        return filled;
    }

    @Override
    public FluidStack drain(FluidStack resource, FluidAction action) {
        if (resource == null || resource.isEmpty() || !FluidStack.isSameFluid(resource, fluid)) {
            return FluidStack.EMPTY;
        }
        return drain(resource.getAmount(), action);
    }

    @Override
    public FluidStack drain(int maxDrain, FluidAction action) {
        if (S1MixinRuntime.isActive()) {
            var ci = S1MixinRuntime.dispatchHead("net/neoforged/neoforge/fluids/capability/templates/FluidTank", "drain",
                this, new Object[] {maxDrain, action});
            if (ci != null && ci.isCancelled()) {
                return ci.getReturnValue() instanceof FluidStack override ? override : FluidStack.EMPTY;
            }
        }
        FluidStack out = drainInternal(maxDrain, action);
        if (S1MixinRuntime.isActive()) {
            S1MixinRuntime.dispatchReturn("net/neoforged/neoforge/fluids/capability/templates/FluidTank", "drain",
                this, new Object[] {maxDrain, action});
        }
        return out;
    }

    private FluidStack drainInternal(int maxDrain, FluidAction action) {
        if (maxDrain <= 0 || fluid.isEmpty()) {
            return FluidStack.EMPTY;
        }
        int drained = Math.min(fluid.getAmount(), maxDrain);
        FluidStack stack = fluid.copyWithAmount(drained);
        if (action.execute() && drained > 0) {
            fluid.shrink(drained);
            if (fluid.isEmpty()) {
                fluid = FluidStack.EMPTY;
            }
            onContentsChanged();
        }
        return stack;
    }

    protected void onContentsChanged() { }

    public void setFluid(FluidStack stack) {
        this.fluid = stack == null ? FluidStack.EMPTY : stack;
    }

    public boolean isEmpty() {
        return fluid.isEmpty();
    }

    public int getSpace() {
        return Math.max(0, capacity - fluid.getAmount());
    }
}
