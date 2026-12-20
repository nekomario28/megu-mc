package net.minecraft.nbt;

import java.util.Arrays;
import java.util.LinkedHashMap;
import java.util.Map;
import java.util.Set;
import java.util.UUID;

/** Vanilla 1.21.1 NBT CompoundTag shim surface. */
public class CompoundTag implements Tag {
    private final Map<String, Tag> tags = new LinkedHashMap<>();

    public CompoundTag() {}

    public Tag put(String key, Tag value) { return tags.put(key, value); }
    public void putByte(String key, byte value) { tags.put(key, new NumericTag(TAG_BYTE, value)); }
    public void putShort(String key, short value) { tags.put(key, new NumericTag(TAG_SHORT, value)); }
    public void putInt(String key, int value) { tags.put(key, new NumericTag(TAG_INT, value)); }
    public void putLong(String key, long value) { tags.put(key, new NumericTag(TAG_LONG, value)); }
    public void putFloat(String key, float value) { tags.put(key, new NumericTag(TAG_FLOAT, value)); }
    public void putDouble(String key, double value) { tags.put(key, new NumericTag(TAG_DOUBLE, value)); }
    public void putString(String key, String value) { tags.put(key, new StringValTag(value)); }
    public void putByteArray(String key, byte[] value) { tags.put(key, new ByteArrayValTag(value)); }
    public void putIntArray(String key, int[] value) { tags.put(key, new IntArrayValTag(value)); }
    public void putLongArray(String key, long[] value) { tags.put(key, new LongArrayValTag(value)); }
    public void putBoolean(String key, boolean value) { putByte(key, (byte) (value ? 1 : 0)); }

    public void putUUID(String key, UUID value) {
        long msb = value.getMostSignificantBits();
        long lsb = value.getLeastSignificantBits();
        putIntArray(key, new int[] {(int) (msb >> 32), (int) msb, (int) (lsb >> 32), (int) lsb});
    }

    public Tag get(String key) { return tags.get(key); }

    public byte getTagType(String key) {
        Tag t = tags.get(key);
        return t == null ? TAG_END : t.getId();
    }

    public boolean contains(String key) { return tags.containsKey(key); }

    public boolean contains(String key, int type) {
        byte id = getTagType(key);
        if (id == type) return true;
        if (type != TAG_ANY_NUMERIC) return false;
        return id == TAG_BYTE || id == TAG_SHORT || id == TAG_INT || id == TAG_LONG || id == TAG_FLOAT || id == TAG_DOUBLE;
    }

    public byte getByte(String key) {
        return tags.get(key) instanceof NumericTag n ? n.asByte() : 0;
    }

    public short getShort(String key) {
        return tags.get(key) instanceof NumericTag n ? n.asShort() : 0;
    }

    public int getInt(String key) {
        return tags.get(key) instanceof NumericTag n ? n.asInt() : 0;
    }

    public long getLong(String key) {
        return tags.get(key) instanceof NumericTag n ? n.asLong() : 0L;
    }

    public float getFloat(String key) {
        return tags.get(key) instanceof NumericTag n ? n.asFloat() : 0.0F;
    }

    public double getDouble(String key) {
        return tags.get(key) instanceof NumericTag n ? n.asDouble() : 0.0;
    }

    public String getString(String key) {
        return tags.get(key) instanceof StringValTag s ? s.value : "";
    }

    public byte[] getByteArray(String key) {
        return tags.get(key) instanceof ByteArrayValTag b ? b.value : new byte[0];
    }

    public int[] getIntArray(String key) {
        return tags.get(key) instanceof IntArrayValTag a ? a.value : new int[0];
    }

    public long[] getLongArray(String key) {
        return tags.get(key) instanceof LongArrayValTag a ? a.value : new long[0];
    }

    public CompoundTag getCompound(String key) {
        return tags.get(key) instanceof CompoundTag c ? c : new CompoundTag();
    }

    public ListTag getList(String key, int expectedType) {
        return tags.get(key) instanceof ListTag l ? l : new ListTag();
    }

    public boolean getBoolean(String key) { return getByte(key) != 0; }

    public boolean hasUUID(String key) {
        return tags.get(key) instanceof IntArrayValTag a && a.value.length == 4;
    }

    public UUID getUUID(String key) {
        int[] a = getIntArray(key);
        if (a.length != 4) return new UUID(0L, 0L);
        long msb = ((long) a[0] << 32) | (a[1] & 0xFFFFFFFFL);
        long lsb = ((long) a[2] << 32) | (a[3] & 0xFFFFFFFFL);
        return new UUID(msb, lsb);
    }

    public void remove(String key) { tags.remove(key); }
    public boolean isEmpty() { return tags.isEmpty(); }
    public int size() { return tags.size(); }
    public Set<String> getAllKeys() { return tags.keySet(); }

    public CompoundTag merge(CompoundTag other) {
        for (Map.Entry<String, Tag> e : other.tags.entrySet()) {
            Tag v = e.getValue();
            if (v instanceof CompoundTag c && tags.get(e.getKey()) instanceof CompoundTag existing) {
                existing.merge(c);
            } else {
                tags.put(e.getKey(), v.copy());
            }
        }
        return this;
    }

    @Override public byte getId() { return TAG_COMPOUND; }

    @Override
    public CompoundTag copy() {
        CompoundTag out = new CompoundTag();
        for (Map.Entry<String, Tag> e : tags.entrySet()) {
            out.tags.put(e.getKey(), e.getValue().copy());
        }
        return out;
    }

    @Override public boolean equals(Object o) { return o instanceof CompoundTag other && tags.equals(other.tags); }
    @Override public int hashCode() { return tags.hashCode(); }
    @Override public String toString() { return tags.toString(); }

    static final class NumericTag implements Tag {
        private final byte id;
        private final Number value;
        NumericTag(byte id, Number value) { this.id = id; this.value = value; }
        byte asByte() { return value.byteValue(); }
        short asShort() { return value.shortValue(); }
        int asInt() { return value.intValue(); }
        long asLong() { return value.longValue(); }
        float asFloat() { return value.floatValue(); }
        double asDouble() { return value.doubleValue(); }
        @Override public byte getId() { return id; }
        @Override public Tag copy() { return this; }
        @Override public boolean equals(Object o) { return o instanceof NumericTag n && id == n.id && value.equals(n.value); }
        @Override public int hashCode() { return 31 * id + value.hashCode(); }
        @Override public String toString() { return value.toString(); }
    }

    private static final class StringValTag implements Tag {
        final String value;
        StringValTag(String value) { this.value = value == null ? "" : value; }
        @Override public byte getId() { return TAG_STRING; }
        @Override public Tag copy() { return this; }
        @Override public String getAsString() { return value; }
        @Override public boolean equals(Object o) { return o instanceof StringValTag s && value.equals(s.value); }
        @Override public int hashCode() { return value.hashCode(); }
        @Override public String toString() { return value; }
    }

    private static final class ByteArrayValTag implements Tag {
        final byte[] value;
        ByteArrayValTag(byte[] value) { this.value = value == null ? new byte[0] : value.clone(); }
        @Override public byte getId() { return TAG_BYTE_ARRAY; }
        @Override public Tag copy() { return new ByteArrayValTag(value); }
        @Override public boolean equals(Object o) { return o instanceof ByteArrayValTag b && Arrays.equals(value, b.value); }
        @Override public int hashCode() { return Arrays.hashCode(value); }
        @Override public String toString() { return Arrays.toString(value); }
    }

    private static final class IntArrayValTag implements Tag {
        final int[] value;
        IntArrayValTag(int[] value) { this.value = value == null ? new int[0] : value.clone(); }
        @Override public byte getId() { return TAG_INT_ARRAY; }
        @Override public Tag copy() { return new IntArrayValTag(value); }
        @Override public boolean equals(Object o) { return o instanceof IntArrayValTag a && Arrays.equals(value, a.value); }
        @Override public int hashCode() { return Arrays.hashCode(value); }
        @Override public String toString() { return Arrays.toString(value); }
    }

    private static final class LongArrayValTag implements Tag {
        final long[] value;
        LongArrayValTag(long[] value) { this.value = value == null ? new long[0] : value.clone(); }
        @Override public byte getId() { return TAG_LONG_ARRAY; }
        @Override public Tag copy() { return new LongArrayValTag(value); }
        @Override public boolean equals(Object o) { return o instanceof LongArrayValTag a && Arrays.equals(value, a.value); }
        @Override public int hashCode() { return Arrays.hashCode(value); }
        @Override public String toString() { return Arrays.toString(value); }
    }
}
