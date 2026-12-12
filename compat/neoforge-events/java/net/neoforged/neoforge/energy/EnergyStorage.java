package net.neoforged.neoforge.energy;

import net.megu.neoforge.S1MixinRuntime;

public class EnergyStorage implements IEnergyStorage {
    public int energy;
    public int capacity;
    public int maxReceive;
    public int maxExtract;

    public EnergyStorage(int capacity) {
        this(capacity, capacity, capacity, 0);
    }

    public EnergyStorage(int capacity, int maxTransfer) {
        this(capacity, maxTransfer, maxTransfer, 0);
    }

    public EnergyStorage(int capacity, int maxReceive, int maxExtract) {
        this(capacity, maxReceive, maxExtract, 0);
    }

    public EnergyStorage(int capacity, int maxReceive, int maxExtract, int energy) {
        this.capacity = Math.max(0, capacity);
        this.maxReceive = Math.max(0, maxReceive);
        this.maxExtract = Math.max(0, maxExtract);
        this.energy = Math.max(0, Math.min(this.capacity, energy));
    }

    @Override
    public int receiveEnergy(int toReceive, boolean simulate) {
        if (S1MixinRuntime.isActive()) {
            var ci = S1MixinRuntime.dispatchHead("net/neoforged/neoforge/energy/EnergyStorage", "receiveEnergy",
                this, new Object[] {toReceive, simulate});
            if (ci != null && ci.isCancelled()) return ci.getReturnValueI();
        }
        int accepted = 0;
        if (canReceive() && toReceive > 0) {
            accepted = Math.min(capacity - energy, Math.min(maxReceive, toReceive));
            if (!simulate) energy += accepted;
        }
        if (S1MixinRuntime.isActive()) {
            S1MixinRuntime.dispatchReturn("net/neoforged/neoforge/energy/EnergyStorage", "receiveEnergy",
                this, new Object[] {toReceive, simulate});
        }
        return accepted;
    }

    @Override
    public int extractEnergy(int toExtract, boolean simulate) {
        if (S1MixinRuntime.isActive()) {
            var ci = S1MixinRuntime.dispatchHead("net/neoforged/neoforge/energy/EnergyStorage", "extractEnergy",
                this, new Object[] {toExtract, simulate});
            if (ci != null && ci.isCancelled()) return ci.getReturnValueI();
        }
        int extracted = 0;
        if (canExtract() && toExtract > 0) {
            extracted = Math.min(energy, Math.min(maxExtract, toExtract));
            if (!simulate) energy -= extracted;
        }
        if (S1MixinRuntime.isActive()) {
            S1MixinRuntime.dispatchReturn("net/neoforged/neoforge/energy/EnergyStorage", "extractEnergy",
                this, new Object[] {toExtract, simulate});
        }
        return extracted;
    }

    @Override
    public int getEnergyStored() {
        return energy;
    }

    @Override
    public int getMaxEnergyStored() {
        return capacity;
    }

    @Override
    public boolean canExtract() {
        return maxExtract > 0;
    }

    @Override
    public boolean canReceive() {
        return maxReceive > 0;
    }
}
