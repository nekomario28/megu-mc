package dev.megu.tools;

import io.netty.buffer.ByteBuf;
import io.netty.buffer.Unpooled;
import java.io.InputStream;
import java.lang.reflect.Constructor;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Properties;

/**
 * Pinned 1.21.1 container-update wire oracle:
 * {@code ClientboundContainerSetContentPacket},
 * {@code ClientboundContainerSetSlotPacket} and
 * {@code ClientboundContainerSetDataPacket}, plus the
 * {@code ItemStack.OPTIONAL_STREAM_CODEC} every one of them carries.
 *
 * <p>These packets are where a slot list is rebuilt by hand, one emitter at a
 * time, and nothing in the body says whether a slot is empty or absent: both are
 * the same single zero byte, and a state id that is written as a fixed-width
 * int instead of a VarInt shifts every slot after it. The oracle therefore does
 * not model the layout — it encodes the packets with vanilla's own
 * {@code STREAM_CODEC} and records the bytes.
 *
 * <p>Classes and members are resolved from Mojang's official 1.21.1 mappings, so
 * a different jar or mapping file fails closed instead of reading a member that
 * happens to fit.
 *
 * <p>Row format (tab separated):
 * {@code #PACKET <kind> <label> <hex>}.
 */
public final class ContainerPacketOracle {
    static Properties names;
    static Object access;
    static Constructor<?> bufCtor;
    static Method codecEncode;
    static Class<?> stackType;
    static Constructor<?> stackOf;

    static Class<?> cls(String key) throws Exception {
        String name = names.getProperty("class." + key);
        if (name == null) throw new IllegalStateException("no class name for " + key);
        return Class.forName(name);
    }

    static String member(String key) {
        String name = names.getProperty(key);
        if (name == null) throw new IllegalStateException("no member name for " + key);
        return name;
    }

    static void require(boolean condition, String message) {
        if (!condition) throw new IllegalStateException(message);
    }

    public static void main(String[] args) throws Exception {
        require(args.length == 3,
                "usage: ContainerPacketOracle <names.properties> <cases.tsv> <rows.tsv>");
        names = new Properties();
        try (InputStream in = Files.newInputStream(Path.of(args[0]))) {
            names.load(in);
        }
        Path cases = Path.of(args[1]);
        Path rows = Path.of(args[2]);

        cls("shared_constants").getMethod(member("try_detect_version")).invoke(null);
        cls("bootstrap").getMethod(member("boot_strap")).invoke(null);
        access = cls("registry_access")
                .getMethod(member("from_registry_of_registries"), cls("registry"))
                .invoke(null, cls("builtin_registries")
                        .getField(member("builtin_registry_root")).get(null));
        bufCtor = cls("friendly_buf").getConstructor(ByteBuf.class, cls("registry_access"));
        codecEncode = cls("stream_codec").getMethod("encode", Object.class, Object.class);
        stackType = cls("item_stack");
        stackOf = requireStackConstructor();

        List<String> out = new ArrayList<>();
        // The registry id of every item the cases name, so a test can rebuild a
        // slot from the artifact without a second id table.
        Object itemsRegistry = cls("builtin_registries").getField(member("registry_items"))
                .get(null);
        Method getId = cls("registry").getMethod(member("get_id"), Object.class);
        java.util.TreeSet<String> itemNames = new java.util.TreeSet<>();
        for (String line : Files.readAllLines(cases)) {
            if (line.isBlank() || line.startsWith("#")) continue;
            for (String field : line.split("\t")) {
                for (String spec : field.split(",")) {
                    int colon = spec.indexOf(':');
                    if (colon <= 0) continue;
                    itemNames.add(spec.substring(0, colon));
                }
            }
        }
        for (String name : itemNames) {
            out.add(String.join("\t", "#ITEM", name,
                    String.valueOf(getId.invoke(itemsRegistry, item(name)))));
        }
        for (String line : Files.readAllLines(cases)) {
            if (line.isBlank() || line.startsWith("#")) continue;
            String[] fields = line.split("\t", -1);
            String kind = fields[0];
            String label = fields[1];
            Object packet = switch (kind) {
                case "slot" -> stack(fields[2]);
                case "set_content" -> setContent(fields);
                case "set_slot" -> setSlot(fields);
                case "set_data" -> setData(fields);
                default -> throw new IllegalStateException("unknown case kind " + kind);
            };
            String codecMember = switch (kind) {
                case "slot" -> member("codec_slot");
                default -> member("codec_" + kind);
            };
            Object codec = kind.equals("slot")
                    ? stackType.getField(codecMember).get(null)
                    : cls(kind).getField(codecMember).get(null);
            ByteBuf buf = (ByteBuf) bufCtor.newInstance(Unpooled.buffer(), access);
            codecEncode.invoke(codec, buf, packet);
            byte[] bytes = new byte[buf.readableBytes()];
            buf.readBytes(bytes);
            out.add(String.join("\t", "#PACKET", kind, label, hex(bytes)));
        }
        Files.write(rows, out);
        System.out.println(out.size() + " container wire rows");
    }

    static Constructor<?> requireStackConstructor() throws Exception {
        // The canonical `(ItemLike, int)` shape, found by arity and by the
        // receiver being the item-interface type the jar declares, so a jar that
        // reorders the parameters fails instead of silently binding count to
        // the item.
        for (Constructor<?> ctor : stackType.getConstructors()) {
            Class<?>[] params = ctor.getParameterTypes();
            if (params.length != 2) continue;
            if (params[1] != int.class) continue;
            if (!params[0].isInterface()) continue;
            return ctor;
        }
        throw new IllegalStateException("ItemStack has no (ItemLike, int) constructor");
    }

    static Object item(String key) throws Exception {
        return cls("items").getField(member("item_" + key)).get(null);
    }

    static Object stack(String spec) throws Exception {
        if (spec.equals("empty")) return stackType.getField(member("stack_empty")).get(null);
        String[] parts = spec.split(":");
        require(parts.length == 2, "slot spec needs <item>:<count>: " + spec);
        return stackOf.newInstance(item(parts[0]), Integer.parseInt(parts[1]));
    }

    static List<Object> stacks(String spec) throws Exception {
        Object list = cls("non_null_list").getMethod(member("non_null_create")).invoke(null);
        if (spec.equals("-")) return unchecked(list);
        for (String entry : spec.split(",")) unchecked(list).add(stack(entry));
        return unchecked(list);
    }

    @SuppressWarnings("unchecked")
    static List<Object> unchecked(Object list) {
        return (List<Object>) list;
    }

    static Object packet(String kind, Object[] args) throws Exception {
        for (Constructor<?> ctor : cls(kind).getConstructors()) {
            Class<?>[] params = ctor.getParameterTypes();
            if (params.length != args.length) continue;
            boolean fits = true;
            for (int i = 0; i < params.length; i++) {
                if (args[i] == null) continue;
                if (!fits(params[i], args[i].getClass())) {
                    fits = false;
                    break;
                }
            }
            if (fits) return ctor.newInstance(args);
        }
        throw new IllegalStateException("no " + kind + " constructor takes " + args.length
                + " arguments");
    }

    static boolean fits(Class<?> param, Class<?> argument) {
        if (param.isAssignableFrom(argument)) return true;
        // The jar's record components are `int` for the window, state, slot,
        // property id and value; the boxed value is what reflection passes.
        return switch (param.getName()) {
            case "int" -> argument == Integer.class;
            case "short" -> argument == Short.class;
            case "byte" -> argument == Byte.class;
            default -> false;
        };
    }

    static Object setContent(String[] fields) throws Exception {
        // <kind> <label> <container> <state> <slots> <carried>
        return packet("set_content", new Object[] {
                Integer.parseInt(fields[2]), Integer.parseInt(fields[3]),
                stacks(fields[4]), stack(fields[5])});
    }

    static Object setSlot(String[] fields) throws Exception {
        // <kind> <label> <container> <state> <slot> <stack>
        return packet("set_slot", new Object[] {
                Integer.parseInt(fields[2]), Integer.parseInt(fields[3]),
                Integer.parseInt(fields[4]), stack(fields[5])});
    }

    static Object setData(String[] fields) throws Exception {
        // <kind> <label> <container> <id> <value>
        return packet("set_data", new Object[] {
                Integer.parseInt(fields[2]), Integer.parseInt(fields[3]),
                Integer.parseInt(fields[4])});
    }

    static String hex(byte[] bytes) {
        StringBuilder out = new StringBuilder();
        for (byte value : bytes) out.append(String.format("%02x", value));
        return out.toString();
    }
}
