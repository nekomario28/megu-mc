package dev.megu.tools;

import io.netty.buffer.ByteBuf;
import io.netty.buffer.Unpooled;
import java.io.InputStream;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Optional;
import java.util.Properties;
import java.util.TreeMap;

/**
 * Pinned 1.21.1 entity-metadata (`set_entity_data`) wire oracle.
 *
 * <p>Boots the real {@code SharedConstants.tryDetectVersion()} /
 * {@code Bootstrap.bootStrap()} pipeline out of the pinned server jar and
 * answers three questions from vanilla's own classes, never from a second
 * model of them:
 *
 * <ol>
 *   <li>{@code EntityDataSerializers}' {@code 0..=30} registration table: which
 *       wire id names which serializer, and that id 31 is absent.
 *   <li>For every serializer, whether a candidate payload is <em>exactly</em>
 *       what vanilla writes: the payload is decoded by the serializer's own
 *       {@code codec()} and re-encoded, and the row records both the
 *       re-encoded bytes and vanilla's rendering of the decoded value. A
 *       payload whose re-encoding differs is not canonical and the generator
 *       fails closed.
 *   <li>The registry-reference codecs, which are the one place a serializer's
 *       layout is an offset rather than a primitive: a real
 *       {@code Holder.Reference} is taken out of {@code BuiltInRegistries} and
 *       encoded, so the artifact carries the registry id -> bytes mapping a
 *       mismatch would break.
 * </ol>
 *
 * <p>Obfuscated names are not spelled here: the caller passes a properties file
 * resolved from Mojang's official 1.21.1 mappings, so a jar or mapping swap
 * fails closed instead of silently reading the wrong member.
 *
 * <p>Row format (tab separated, one row per line):
 * {@code #HEADER <minecraft> <protocol>};
 * {@code #SERIALIZER <id> <codec class>};
 * {@code #SERIALIZERS_COUNT <n>};
 * {@code #PAYLOAD <id> <label> <input hex> <canonical 0|1> <re-encoded hex> <decoded>};
 * {@code #REFUSE <id> <label> <hex> <error>};
 * {@code #HOLDER <registry> <id> <hex> <resource location>};
 * {@code #SHAPE <id> <probe label> <outcome>}.
 */
public final class EntityMetadataOracle {
    static final String[] VARIANT_REGISTRIES = {"cat_variant", "frog_variant"};

    /** Serializer ids whose layout is a {@code ByteBufCodecs.holder} offset. */
    static final int[] HOLDER_SERIALIZERS = {22, 23, 24, 26};

    static Properties names;
    static Class<?> registryType;
    static Method codec;
    static Method encode;
    static Method decode;
    static Method byId;
    static Method getId;
    static Method holderOfLocation;
    static Method valueOfLocation;
    static Method keySet;
    static java.lang.reflect.Constructor<?> bufCtor;
    static Object access;
    static Object serializers;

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
        require(args.length == 4, "usage: EntityMetadataOracle <names.properties> <vectors.tsv> "
                + "<entity-classes.tsv> <rows.tsv>");
        names = new Properties();
        try (InputStream in = Files.newInputStream(Path.of(args[0]))) {
            names.load(in);
        }
        Path vectors = Path.of(args[1]);
        Path entityClasses = Path.of(args[2]);
        Path rows = Path.of(args[3]);

        cls("shared_constants").getMethod(member("try_detect_version")).invoke(null);
        cls("bootstrap").getMethod(member("boot_strap")).invoke(null);

        registryType = cls("registry");
        String location = names.getProperty("class.resource_location");
        String accessName = names.getProperty("class.registry_access");
        Object root = cls("builtin_registries").getField(member("builtin_registry_root")).get(null);
        access = cls("registry_access").getMethod(member("from_registry_of_registries"), registryType)
                .invoke(null, root);
        bufCtor = cls("friendly_buf").getConstructor(ByteBuf.class, Class.forName(accessName));

        Field mapField = cls("serializers").getDeclaredField(member("serializers_map"));
        mapField.setAccessible(true);
        serializers = mapField.get(null);
        for (Method method : serializers.getClass().getMethods()) {
            if (method.getParameterCount() == 1 && method.getParameterTypes()[0] == int.class
                    && !method.getReturnType().isPrimitive()) {
                byId = method;
            }
        }
        codec = cls("serializer").getMethod(member("codec"));
        encode = cls("stream_codec").getMethod("encode", Object.class, Object.class);
        decode = cls("stream_codec").getMethod("decode", Object.class);
        getId = registryType.getMethod(member("get_id"), Object.class);
        keySet = registryType.getMethod(member("key_set"));
        holderOfLocation = null;
        valueOfLocation = null;
        for (Method method : registryType.getMethods()) {
            if (method.getParameterCount() != 1
                    || !method.getParameterTypes()[0].getName().equals(location)) {
                continue;
            }
            if (method.getName().equals(member("get_holder_by_location"))
                    && method.getReturnType() == Optional.class) {
                holderOfLocation = method;
            }
            if (method.getName().equals(member("get_value_by_location"))) {
                valueOfLocation = method;
            }
        }
        require(byId != null, "no serializer id lookup on the registration map");
        require(holderOfLocation != null && valueOfLocation != null,
                "no Registry.getHolder(ResourceLocation)/get(ResourceLocation)");
        require(keySet != null, "no Registry.keySet");

        List<String> out = new ArrayList<>();
        out.add(String.join("\t", "#HEADER", "1.21.1", "767"));

        // The official name of the `EntityDataSerializers` constant each id is
        // registered from, so a lane that names an id can be checked against the
        // jar's own field rather than against a comment.
        java.util.Map<Object, String> nameOf = new java.util.IdentityHashMap<>();
        for (Field field : cls("serializers").getDeclaredFields()) {
            if (!field.getType().equals(cls("serializer"))) continue;
            field.setAccessible(true);
            Object value = field.get(null);
            if (value != null) nameOf.put(value, field.getName());
        }

        int count = 0;
        for (int id = 0; id < 64; id++) {
            Object serializer = serializerAt(id);
            if (serializer == null) continue;
            count += 1;
            String name = nameOf.get(serializer);
            require(name != null, "serializer " + id + " is not a declared constant");
            out.add(String.join("\t", "#SERIALIZER", Integer.toString(id),
                    codec.invoke(serializer).getClass().getName(), name));
        }
        out.add(String.join("\t", "#SERIALIZERS_COUNT", Integer.toString(count)));
        require(count == 31, "protocol 767 registers " + count + " serializers, expected 31");
        require(serializerAt(31) == null, "serializer id 31 exists, so the table is not 0..=30");

        for (String registry : VARIANT_REGISTRIES) {
            Object handle = cls("builtin_registries").getField(member("registry_" + registry)).get(null);
            Object variantCodec = codec.invoke(serializerAt(registrySerializer(registry)));
            TreeMap<Integer, String> ordered = new TreeMap<>();
            for (Object key : ((java.util.Set<?>) keySet.invoke(handle)).toArray()) {
                Optional<?> holder = (Optional<?>) holderOfLocation.invoke(handle, key);
                if (holder.isEmpty()) continue;
                int id = (Integer) getId.invoke(handle, valueOfLocation.invoke(handle, key));
                ordered.put(id, String.join("\t", "#HOLDER", registry, Integer.toString(id),
                        hex(encodeValue(variantCodec, holder.get())),
                        key.toString()));
            }
            out.addAll(ordered.values());
        }

        for (String line : Files.readAllLines(vectors)) {
            if (line.isBlank() || line.startsWith("#")) continue;
            String[] fields = line.split("\t", -1);
            require(fields.length == 3, "vector row needs <id> <label> <hex>: " + line);
            int id = Integer.parseInt(fields[0]);
            String label = fields[1];
            byte[] payload = unhex(fields[2]);
            Object serializer = serializerAt(id);
            require(serializer != null, "vector names serializer " + id + ", which 767 lacks");
            Object codecObj = codec.invoke(serializer);
            Object value;
            try {
                value = decode.invoke(codecObj, buf(payload));
            } catch (Exception refused) {
                out.add(String.join("\t", "#REFUSE", Integer.toString(id), label, fields[2],
                        oneLine(rootCause(refused))));
                continue;
            }
            byte[] again = encodeValue(codecObj, value);
            out.add(String.join("\t", "#PAYLOAD", Integer.toString(id), label, fields[2],
                    java.util.Arrays.equals(again, payload) ? "1" : "0", hex(again),
                    oneLine(String.valueOf(value))));
        }

        // Shape witness for the two variant serializers whose registries only a
        // datapack layer fills: with an empty registry, wire 0 is the inline
        // direct branch and wire 1 is registry id 0. Which of the two reaches a
        // registry lookup is what distinguishes `holder` (id + 1) from
        // `holderRegistry` (bare id).
        for (int id : HOLDER_SERIALIZERS) {
            for (String payload : new String[] {"00", "01"}) {
                Object serializer = serializerAt(id);
                require(serializer != null, "no serializer " + id);
                String outcome;
                try {
                    Object value = decode.invoke(codec.invoke(serializer), buf(unhex(payload)));
                    outcome = "accepted:" + oneLine(String.valueOf(value));
                } catch (Exception refused) {
                    outcome = "refused:" + oneLine(rootCause(refused));
                }
                out.add(String.join("\t", "#SHAPE", Integer.toString(id), payload, outcome));
            }
        }

        inspectFieldTables(entityClasses, out);

        Files.write(rows, out);
        System.out.println(out.size() + " entity metadata wire rows, " + count + " serializers");
    }

    /**
     * The `ClassTreeIdRegistry` index of every entity-data field each class
     * declares, read off the class's own static `EntityDataAccessor` fields.
     *
     * <p>This is the other half of `set_entity_data`: the index is what the
     * client's per-class table resolves a payload against, and it is a number
     * nothing on the wire carries. Vanilla allocates the ids in `defineId` order,
     * starting after the parent's last index, so loading the classes is enough to
     * reproduce them. A class that cannot initialise is a failure, not a gap:
     * a silently skipped class is an index nothing checks.
     */
    static void inspectFieldTables(Path entityClasses, List<String> out) throws Exception {
        Class<?> accessorType = cls("entity_data_accessor");
        Method accessorId = null;
        Method accessorSerializer = null;
        for (Method method : accessorType.getMethods()) {
            if (method.getParameterCount() != 0) continue;
            if (method.getReturnType() == int.class) accessorId = method;
            if (method.getReturnType().equals(cls("serializer"))) accessorSerializer = method;
        }
        require(accessorId != null && accessorSerializer != null,
                "an EntityDataAccessor exposes no (id, serializer) pair");
        Method serializedId = cls("serializers")
                .getMethod(member("get_serialized_id"), cls("serializer"));

        List<String[]> entries = new ArrayList<>();
        List<String> failures = new ArrayList<>();
        int classes = 0;
        int fields = 0;
        for (String line : Files.readAllLines(entityClasses)) {
            if (line.isBlank() || line.startsWith("#")) continue;
            String[] entry = line.split("\t", -1);
            require(entry.length == 2, "entity class row needs <obf> <official>: " + line);
            entries.add(entry);
        }
        // The superclass of every requested class must itself be requested: the
        // chain is how the artifact reconstructs a kind's whole index range, and
        // a link outside the set would make the flattening silently stop short.
        java.util.Set<String> requested = new java.util.HashSet<>();
        for (String[] entry : entries) requested.add(entry[0]);
        for (String[] entry : entries) {
            String obfClass = entry[0];
            classes += 1;
            try {
                Class<?> type = Class.forName(obfClass);
                List<String> chain = new ArrayList<>();
                Class<?> parent = type.getSuperclass();
                while (parent != null && !parent.equals(Object.class)) {
                    require(requested.contains(parent.getName()),
                            entry[1] + " extends " + parent.getName()
                                    + ", which is not an inspected class");
                    chain.add(0, parent.getName());
                    parent = parent.getSuperclass();
                }
                out.add(String.join("\t", "#CHAIN", obfClass, String.join(",", chain)));
                int declared = 0;
                for (Field field : type.getDeclaredFields()) {
                    if (!field.getType().equals(accessorType)) continue;
                    declared += 1;
                    field.setAccessible(true);
                    Object accessor = field.get(null);
                    if (accessor == null) continue;
                    fields += 1;
                    out.add(String.join("\t", "#FIELD", obfClass, field.getName(),
                            String.valueOf(accessorId.invoke(accessor)),
                            String.valueOf(serializedId.invoke(null,
                                    accessorSerializer.invoke(accessor)))));
                }
                // A class tree with no fields of its own is a fact, not a gap:
                // `Breeze` declares none in 1.21.1. Recording the count lets the
                // artifact say the class was inspected either way.
                out.add(String.join("\t", "#CLASS", obfClass, String.valueOf(declared)));
            } catch (Exception failure) {
                failures.add(entry[1] + ": " + oneLine(rootCause(failure)));
            }
        }
        if (!failures.isEmpty()) {
            throw new IllegalStateException(failures.size() + " entity classes failed to load:\n  "
                    + String.join("\n  ", failures));
        }
        require(classes > 0, "no entity classes were inspected");
        require(fields > 0, "no entity-data fields were found");
    }

    static Object serializerAt(int id) throws Exception {
        try {
            return byId.invoke(serializers, id);
        } catch (java.lang.reflect.InvocationTargetException absent) {
            if (absent.getCause() instanceof IllegalArgumentException) return null;
            throw absent;
        }
    }

    static int registrySerializer(String registry) {
        return registry.equals("cat_variant") ? 22 : 24;
    }

    static Object buf(byte[] payload) throws Exception {
        ByteBuf inner = Unpooled.buffer(payload.length);
        inner.writeBytes(payload);
        return bufCtor.newInstance(inner, access);
    }

    static byte[] encodeValue(Object codecObj, Object value) throws Exception {
        ByteBuf buf = (ByteBuf) bufCtor.newInstance(Unpooled.buffer(), access);
        encode.invoke(codecObj, buf, value);
        byte[] bytes = new byte[buf.readableBytes()];
        buf.readBytes(bytes);
        return bytes;
    }

    static String rootCause(Throwable failure) {
        Throwable cause = failure;
        while (cause.getCause() != null) cause = cause.getCause();
        return cause.getClass().getSimpleName() + ": " + cause.getMessage();
    }

    /**
     * One printable line: rows are tab separated and the artifact is UTF-8.
     *
     * <p>Identity hashes are dropped. A value whose class overrides no
     * {@code toString} renders as {@code ke@68a52965}, and that suffix changes
     * every run, which would make the artifact non-reproducible. The class name
     * that remains is translated to its official name by the generator.
     */
    static String oneLine(String text) {
        text = text.replaceAll("@[0-9a-f]{4,}", "");
        StringBuilder out = new StringBuilder();
        for (char c : text.toCharArray()) {
            if (c == '\t' || c == '\n' || c == '\r') out.append(' ');
            else if (c < 0x20 || c == 0x7f) out.append('.');
            else out.append(c);
        }
        String line = out.toString();
        return line.length() > 160 ? line.substring(0, 160) + "..." : line;
    }

    static byte[] unhex(String text) {
        require(text.length() % 2 == 0, "odd hex length: " + text);
        byte[] bytes = new byte[text.length() / 2];
        for (int i = 0; i < bytes.length; i++) {
            bytes[i] = (byte) Integer.parseInt(text.substring(i * 2, i * 2 + 2), 16);
        }
        return bytes;
    }

    static String hex(byte[] bytes) {
        StringBuilder out = new StringBuilder();
        for (byte b : bytes) out.append(String.format("%02x", b));
        return out.toString();
    }
}
