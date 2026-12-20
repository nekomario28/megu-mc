package net.minecraft.nbt;

import java.util.ArrayList;
import java.util.List;

/** Vanilla 1.21.1 NBT ListTag shim surface. */
public class ListTag implements Tag {
    private final List<Tag> list = new ArrayList<>();

    public ListTag() {}

    public int size() { return list.size(); }
    public boolean isEmpty() { return list.isEmpty(); }
    public Tag get(int index) { return list.get(index); }

    public CompoundTag getCompound(int index) {
        if (index >= 0 && index < list.size() && list.get(index) instanceof CompoundTag ct) {
            return ct;
        }
        return new CompoundTag();
    }

    public String getString(int index) {
        if (index >= 0 && index < list.size()) {
            return list.get(index).getAsString();
        }
        return "";
    }

    public int getInt(int index) {
        if (index >= 0 && index < list.size() && list.get(index) instanceof CompoundTag.NumericTag nt) {
            return nt.asInt();
        }
        return 0;
    }

    public double getDouble(int index) {
        if (index >= 0 && index < list.size() && list.get(index) instanceof CompoundTag.NumericTag nt) {
            return nt.asDouble();
        }
        return 0.0;
    }

    public float getFloat(int index) {
        if (index >= 0 && index < list.size() && list.get(index) instanceof CompoundTag.NumericTag nt) {
            return nt.asFloat();
        }
        return 0.0F;
    }

    public boolean add(Tag tag) { return list.add(tag); }
    public void add(int index, Tag tag) { list.add(index, tag); }
    public Tag remove(int index) { return list.remove(index); }
    public void clear() { list.clear(); }

    @Override public byte getId() { return TAG_LIST; }

    @Override
    public ListTag copy() {
        ListTag out = new ListTag();
        for (Tag t : list) out.add(t.copy());
        return out;
    }

    @Override public boolean equals(Object o) { return o instanceof ListTag other && list.equals(other.list); }
    @Override public int hashCode() { return list.hashCode(); }
    @Override public String toString() { return list.toString(); }
}
