package dev.megu.tools;

import java.io.ByteArrayOutputStream;
import java.io.DataOutputStream;
import java.lang.reflect.*;
import java.nio.file.*;
import java.util.*;

/**
 * Pinned 1.21.1 block-entity facts: the {@code BlockEntityType} registry order,
 * every valid block's states and the {@code getUpdateTag} bytes vanilla's chunk
 * packet would carry for a freshly created block entity at that state.
 *
 * <p>{@code ClientboundLevelChunkPacketData.BlockEntityInfo} writes, for every
 * block entity in the {@code LevelChunk}: packed section-local xz, y, the
 * {@code BLOCK_ENTITY_TYPE} registry id and {@code be.getUpdateTag(registries)}.
 * {@code getUpdateTag} defaults to an empty compound, which the packet encodes
 * as a single {@code TAG_End} byte; non-empty answers serialize through
 * {@code NbtIo.writeTag} (type byte + payload). This probe reproduces exactly
 * that: it instantiates each type's factory on every state of every valid
 * block and serializes the real tag, so data-component merges, custom
 * {@code saveAdditional} output and per-state variance are all captured rather
 * than re-implemented.
 *
 * <p>Row format: {@code <state text> TAB <type index> TAB <tag>}. {@code tag}
 * is {@code -} for the empty compound (wire {@code 0x00}), base64 of the full
 * {@code writeTag} bytes otherwise, and {@code !} when the factory refuses the
 * state — the Python wrapper records those rows under {@code refused} for
 * audit instead of emitting a state entry (vanilla has no auto-created block
 * entity there either, e.g. {@code moving_piston}).
 *
 * <p>{@code #TYPE} lines carry the registry order: {@code #TYPE <index> <name>}.
 * The trailing anchors pin the registry size and the ids every other lane
 * already hard-codes (sign=7, mob_spawner=9, beacon=14, skull=15, banner=19,
 * lectern=29, campfire=32, chiseled_bookshelf=38, brushable_block=39,
 * decorated_pot=40, crafter=41, trial_spawner=42, vault=43), plus behavioural
 * spot checks: a chest answers the empty tag and a sign's tag names
 * {@code front_text}.
 */
public class BlockEntityFactsOracle {
    public static void main(String[] args) throws Exception {
        Class.forName("ab").getMethod("a").invoke(null);
        Class.forName("akt").getMethod("a").invoke(null);
        Class<?> lt = Class.forName("lt");          // BuiltInRegistries
        Class<?> registryType = Class.forName("jz"); // Registry
        Class<?> dqjType = Class.forName("dqj");     // BlockEntityType
        Class<?> dqhType = Class.forName("dqh");     // BlockEntity
        Class<?> joaType = Class.forName("jo$a");    // HolderLookup.Provider
        Class<?> kaType = Class.forName("ka");       // RegistryAccess
        Class<?> dfyType = Class.forName("dfy");     // Block
        Class<?> dtcType = Class.forName("dtc");     // BlockState
        Class<?> jdType = Class.forName("jd");       // BlockPos
        Class<?> ubType = Class.forName("ub");       // CompoundTag
        Class<?> uyType = Class.forName("uy");       // Tag
        Class<?> uoType = Class.forName("uo");       // NbtIo

        Object registry = lt.getField("j").get(null); // BLOCK_ENTITY_TYPE
        // RegistryAccess over the built-in registry-of-registries: the provider
        // argument every getUpdateTag signature takes.
        Field writableField = lt.getDeclaredField("aD"); // WRITABLE_REGISTRY
        writableField.setAccessible(true);
        Object writable = writableField.get(null);
        Method accessOf = null;
        for (Method m : kaType.getDeclaredMethods()) {
            if (Modifier.isStatic(m.getModifiers()) && m.getParameterCount() == 1
                    && m.getParameterTypes()[0] == registryType) {
                require(accessOf == null, "two RegistryAccess factories");
                accessOf = m;
            }
        }
        require(accessOf != null, "no RegistryAccess.fromRegistryOfRegistries");
        accessOf.setAccessible(true);
        Object provider = accessOf.invoke(null, writable);
        require(joaType.isInstance(provider), "provider is not a HolderLookup.Provider");

        Method isEmpty = ubType.getMethod("g");
        // uo has three static (Tag, DataOutput) writers: `a` is writeTag
        // (type byte + payload, no name — what FriendlyByteBuf.a(ub) calls for
        // the chunk packet), `b`/`c` are the named-tag variants.
        Method writeTag = null;
        for (Method m : uoType.getDeclaredMethods()) {
            if (Modifier.isStatic(m.getModifiers()) && m.getName().equals("a")
                    && m.getParameterCount() == 2
                    && m.getParameterTypes()[0] == uyType
                    && m.getParameterTypes()[1] == java.io.DataOutput.class) {
                require(writeTag == null, "two NbtIo.writeTag(Tag, DataOutput)");
                writeTag = m;
            }
        }
        require(writeTag != null, "no NbtIo.writeTag(Tag, DataOutput)");
        writeTag.setAccessible(true);

        // getUpdateTag(HolderLookup.Provider): the one `a` overload on BlockEntity
        // taking the provider and answering a CompoundTag.
        Method updateTag = null;
        for (Method m : dqhType.getDeclaredMethods()) {
            if (m.getName().equals("a") && m.getParameterCount() == 1
                    && m.getParameterTypes()[0] == joaType
                    && m.getReturnType() == ubType) {
                require(updateTag == null, "two getUpdateTag methods");
                updateTag = m;
            }
        }
        require(updateTag != null, "no BlockEntity.getUpdateTag(provider)");
        updateTag.setAccessible(true);

        // dqj.a(BlockPos, BlockState) is the type's entity factory.
        Method create = dqjType.getMethod("a", jdType, dtcType);
        Object pos = jdType.getConstructor(int.class, int.class, int.class)
                .newInstance(0, 0, 0);

        // The type's valid-block set is its only Set<dfy> field.
        Field validBlocksField = null;
        for (Field f : dqjType.getDeclaredFields()) {
            if (Set.class.isAssignableFrom(f.getType())) {
                require(validBlocksField == null, "two Set fields on BlockEntityType");
                validBlocksField = f;
            }
        }
        require(validBlocksField != null, "no validBlocks set on BlockEntityType");
        validBlocksField.setAccessible(true);

        // Every BlockState, bucketed by its block, for the valid-block lookup.
        Field statesField = dfyType.getField("q"); // StateDefinition
        Map<Object, List<Object>> statesByBlock = new HashMap<>();
        Method getBlock = null;
        for (Method m : dtcType.getMethods()) {
            if (m.getName().equals("b") && m.getParameterCount() == 0
                    && m.getReturnType() == dfyType) {
                require(getBlock == null, "two BlockState.getBlock");
                getBlock = m;
            }
        }
        require(getBlock != null, "no BlockState.getBlock");
        for (Object state : (Iterable<?>) statesField.get(null)) {
            statesByBlock.computeIfAbsent(getBlock.invoke(state), k -> new ArrayList<>())
                    .add(state);
        }

        Method getId = registryType.getMethod("a", Object.class); // Registry.getId(T)
        Method getKey = registryType.getMethod("b", Object.class); // Registry.getKey(T)

        // Registry order is the wire id: iterate the entry set, never a sorted copy.
        @SuppressWarnings("unchecked")
        Set<Map.Entry<Object, Object>> entries =
                (Set<Map.Entry<Object, Object>>) registryType.getMethod("h").invoke(registry);
        List<Object> ordered = new ArrayList<>();
        for (Map.Entry<Object, Object> e : entries) ordered.add(e.getValue());
        Map<Object, Integer> wireIds = new HashMap<>();
        for (Object t : ordered) wireIds.put(t, (Integer) getId.invoke(registry, t));
        ordered.sort(Comparator.comparingInt(wireIds::get));
        require(ordered.size() == 44, "block entity type count " + ordered.size());

        Map<String, Integer> names = new HashMap<>();
        List<String> rows = new ArrayList<>();
        int index = 0;
        for (Object type : ordered) {
            int id = (Integer) getId.invoke(registry, type);
            require(id == index, "registry id gap at " + index);
            Object key = getKey.invoke(registry, type); // ResourceLocation
            String name = key.toString();
            require(names.put(name, index) == null, "duplicate type " + name);
            rows.add("#TYPE\t" + index + "\t" + name);
            @SuppressWarnings("unchecked")
            Set<Object> blocks = (Set<Object>) validBlocksField.get(type);
            require(!blocks.isEmpty(), name + " has no valid blocks");
            for (Object block : blocks) {
                List<Object> states = statesByBlock.get(block);
                require(states != null && !states.isEmpty(),
                        name + " valid block has no states: " + block);
                for (Object state : states) {
                    Object be;
                    try {
                        be = create.invoke(type, pos, state);
                    } catch (InvocationTargetException e) {
                        rows.add(state + "\t" + index + "\t!");
                        continue;
                    }
                    if (be == null) {
                        rows.add(state + "\t" + index + "\t!");
                        continue;
                    }
                    Object tag;
                    try {
                        tag = updateTag.invoke(be, provider);
                    } catch (InvocationTargetException e) {
                        rows.add(state + "\t" + index + "\t!");
                        continue;
                    }
                    if ((boolean) isEmpty.invoke(tag)) {
                        rows.add(state + "\t" + index + "\t-");
                        continue;
                    }
                    ByteArrayOutputStream bytes = new ByteArrayOutputStream();
                    writeTag.invoke(null, tag, new DataOutputStream(bytes));
                    rows.add(state + "\t" + index + "\t"
                            + Base64.getEncoder().encodeToString(bytes.toByteArray()));
                }
            }
            index++;
        }
        auditAnchors(names, rows);
        Path output = Path.of(args[0]);
        Files.write(output, rows);
        System.out.println(rows.size() + " block-entity fact rows, " + index + " types");
    }

    /** Registry ids other lanes already pin, plus behavioural spot checks. */
    static void auditAnchors(Map<String, Integer> names, List<String> rows) {
        String[][] pinned = {
            {"minecraft:sign", "7"}, {"minecraft:hanging_sign", "8"},
            {"minecraft:mob_spawner", "9"}, {"minecraft:piston", "10"},
            {"minecraft:beacon", "14"}, {"minecraft:skull", "15"},
            {"minecraft:banner", "19"}, {"minecraft:lectern", "29"},
            {"minecraft:campfire", "32"}, {"minecraft:chiseled_bookshelf", "38"},
            {"minecraft:brushable_block", "39"}, {"minecraft:decorated_pot", "40"},
            {"minecraft:crafter", "41"}, {"minecraft:trial_spawner", "42"},
            {"minecraft:vault", "43"},
        };
        for (String[] p : pinned) {
            require(Objects.equals(names.get(p[0]), Integer.valueOf(p[1])),
                    p[0] + " registry id " + names.get(p[0]) + " != " + p[1]);
        }
        // A chest's getUpdateTag is the empty compound; a sign's names front_text.
        int chest = names.get("minecraft:chest");
        int sign = names.get("minecraft:sign");
        boolean chestEmpty = false, signFront = false;
        for (String row : rows) {
            String[] f = row.split("\t", -1);
            if (f.length != 3 || f[0].startsWith("#")) continue;
            if (Integer.parseInt(f[1]) == chest && f[2].equals("-")) chestEmpty = true;
            if (Integer.parseInt(f[1]) == sign && !f[2].equals("-") && !f[2].equals("!")) {
                byte[] tag = Base64.getDecoder().decode(f[2]);
                String s = new String(tag, java.nio.charset.StandardCharsets.ISO_8859_1);
                if (s.contains("front_text")) signFront = true;
            }
        }
        require(chestEmpty, "chest getUpdateTag is not empty");
        require(signFront, "sign getUpdateTag lacks front_text");
    }

    static void require(boolean ok, String message) {
        if (!ok) throw new IllegalStateException("block entity facts anchor failed: " + message);
    }
}
