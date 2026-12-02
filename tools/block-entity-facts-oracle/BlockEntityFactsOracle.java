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
 * <p>The same construct also answers the save shape: {@code saveWithFullMetadata}
 * is what {@code ChunkAccess.getBlockEntityNbt} calls for every block entity it
 * stores (both concrete chunk classes invoke that getter; the proto chunk then
 * writes {@code keepPacked=false}), and for a type whose {@code getUpdateTag}
 * syncs nothing ({@code sculk_sensor}, {@code sculk_shrieker}, {@code
 * sculk_catalyst}, a bed, a chest) it is the only place the defaults that type's
 * {@code saveAdditional} spells out exist at all. That getter is resolved by
 * structure — the provider-taking save candidates are the final
 * {@code (provider) -> CompoundTag} methods besides {@code getUpdateTag}, and the
 * full record is the one whose keys cover every other candidate's — and the
 * {@code x}/{@code y}/{@code z}/{@code id}/{@code keepPacked} keys are stripped,
 * since the record's position, type id and packed flag belong to the caller.
 *
 * <p>Row format: {@code <state text> TAB <type index> TAB <tag> TAB <save>}.
 * {@code tag} is {@code -} for the empty compound (wire {@code 0x00}), base64 of
 * the full {@code writeTag} bytes otherwise, and {@code !} when the factory or
 * the getter refuses the state — the Python wrapper records those rows under
 * {@code refused} for audit instead of emitting a state entry (vanilla has no
 * auto-created block entity there either, e.g. {@code moving_piston}). {@code save}
 * is always base64 of the full-save payload, {@code CgA=} (the empty compound)
 * for a type that saves nothing but its identity and position.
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

        // Every other `(provider) -> CompoundTag` method on BlockEntity is a save
        // shape: `saveAdditional` alone, that plus the `id` `saveId` writes, and
        // the full metadata record. They are all `final` here (only getUpdateTag
        // is narrowed per type), so one probe entity resolves them for every row.
        List<Method> saveCandidates = new ArrayList<>();
        for (Method m : dqhType.getDeclaredMethods()) {
            if (m.getParameterCount() == 1 && m.getParameterTypes()[0] == joaType
                    && m.getReturnType() == ubType && !m.equals(updateTag)) {
                m.setAccessible(true);
                saveCandidates.add(m);
            }
        }
        require(saveCandidates.size() >= 3, "save getter candidates " + saveCandidates.size());
        // CompoundTag's key set, value getter and putter plus its no-arg
        // constructor: enough to copy the payload without the caller's keys.
        Method tagKeys = ubType.getMethod("e");
        Method tagGet = ubType.getMethod("c", String.class);
        Method tagPut = ubType.getMethod("a", String.class, uyType);
        Constructor<?> newTag = ubType.getConstructor();
        Method saveTag = null;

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
                        rows.add(state + "\t" + index + "\t!\t!");
                        continue;
                    }
                    if (be == null) {
                        rows.add(state + "\t" + index + "\t!\t!");
                        continue;
                    }
                    // The save shape is a property of BlockEntity, not of the
                    // state, so one constructed entity settles which getter it
                    // is for every row below.
                    if (saveTag == null) {
                        saveTag = resolveSaveTag(saveCandidates, be, provider, tagKeys, tagGet,
                                tagPut, newTag, writeTag);
                    }
                    Object tag;
                    Object saved;
                    try {
                        tag = updateTag.invoke(be, provider);
                        saved = stripPositional(saveTag.invoke(be, provider), tagKeys, tagGet,
                                tagPut, newTag.newInstance());
                    } catch (InvocationTargetException e) {
                        rows.add(state + "\t" + index + "\t!\t!");
                        continue;
                    }
                    rows.add(state + "\t" + index + "\t"
                            + ((boolean) isEmpty.invoke(tag) ? "-" : tagBase64(tag, writeTag))
                            + "\t" + tagBase64(saved, writeTag));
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
            if (f.length != 4 || f[0].startsWith("#")) continue;
            if (Integer.parseInt(f[1]) == chest && f[2].equals("-")) chestEmpty = true;
            if (Integer.parseInt(f[1]) == sign && !f[2].equals("-") && !f[2].equals("!")
                    && tagText(f[2]).contains("front_text")) {
                signFront = true;
            }
        }
        require(chestEmpty, "chest getUpdateTag is not empty");
        require(signFront, "sign getUpdateTag lacks front_text");

        // The M2 sculk set: the sensor, the shrieker and the catalyst sync
        // nothing, so the full-save column is the only place their saved
        // defaults exist. `/data/m2/native` carries `last_vibration_frequency`
        // and the idle listener on its 34 sensors, `warning_level` and the
        // listener on its 7 shriekers, and `cursors` on its 12 catalysts.
        String[][] savedFields = {
            {"minecraft:sculk_sensor", "last_vibration_frequency", "listener"},
            {"minecraft:sculk_shrieker", "warning_level", "listener"},
            {"minecraft:sculk_catalyst", "cursors"},
        };
        for (String[] anchor : savedFields) {
            int type = names.get(anchor[0]);
            boolean seen = false;
            for (String row : rows) {
                String[] f = row.split("\t", -1);
                if (f.length != 4 || f[0].startsWith("#")) continue;
                if (Integer.parseInt(f[1]) != type) continue;
                seen = true;
                require(f[2].equals("-"), anchor[0] + " getUpdateTag is not empty");
                String tag = tagText(f[3]);
                for (int i = 1; i < anchor.length; i++) {
                    require(tag.contains(anchor[i]),
                            anchor[0] + " full save lacks " + anchor[i]);
                }
            }
            require(seen, anchor[0] + " has no fact rows");
        }
        // A type that saves nothing but its identity and position reduces to the
        // empty compound once those are stripped, which is what proves the strip.
        int jukebox = names.get("minecraft:jukebox");
        boolean jukeboxEmpty = false;
        for (String row : rows) {
            String[] f = row.split("\t", -1);
            if (f.length != 4 || f[0].startsWith("#")) continue;
            if (Integer.parseInt(f[1]) != jukebox) continue;
            byte[] saved = Base64.getDecoder().decode(f[3]);
            if (saved.length == 2 && saved[0] == 10 && saved[1] == 0) jukeboxEmpty = true;
        }
        require(jukeboxEmpty, "jukebox full save is not the empty compound");
    }

    /**
     * The keys the chunk writer's caller owns: the record's position, its
     * {@code BlockEntityType} id and the {@code keepPacked} flag of a source
     * slot a freshly created entity was never copied from.
     */
    static final List<String> POSITIONAL = List.of("x", "y", "z", "id", "keepPacked");

    /**
     * The provider-taking save getters on {@code BlockEntity}, i.e. every
     * {@code (provider) -> CompoundTag} method besides {@code getUpdateTag}:
     * {@code saveAdditional} alone, that plus the {@code id} {@code saveId}
     * writes, and the full metadata record {@code ChunkSerializer} stores.
     *
     * <p>Which one is the chunk writer's is a structural property, not a name:
     * the full record is the candidate whose keys cover every other candidate's
     * ({@code saveAdditional} + {@code id} + {@code x}/{@code y}/{@code z}). The
     * candidates that qualify must agree byte for byte, and the winner must
     * carry that metadata, so a build whose set changed fails here instead of
     * emitting a plausible table.
     */
    static Method resolveSaveTag(List<Method> candidates, Object be, Object provider,
            Method tagKeys, Method tagGet, Method tagPut, Constructor<?> newTag, Method writeTag)
            throws Exception {
        Map<Method, Set<String>> keys = new LinkedHashMap<>();
        Map<Method, String> bytes = new LinkedHashMap<>();
        Set<String> union = new HashSet<>();
        for (Method m : candidates) {
            Object tag = m.invoke(be, provider);
            @SuppressWarnings("unchecked")
            Set<String> names = (Set<String>) tagKeys.invoke(tag);
            keys.put(m, new HashSet<>(names));
            union.addAll(names);
            bytes.put(m, tagBase64(
                    stripPositional(tag, tagKeys, tagGet, tagPut, newTag.newInstance()), writeTag));
        }
        List<Method> winners = new ArrayList<>();
        for (Map.Entry<Method, Set<String>> e : keys.entrySet()) {
            if (e.getValue().equals(union)) winners.add(e.getKey());
        }
        require(!winners.isEmpty(), "no save getter covers the others: " + union);
        winners.sort(Comparator.comparing(Method::getName));
        Method winner = winners.get(0);
        for (Method other : winners) {
            require(bytes.get(other).equals(bytes.get(winner)),
                    "two full-metadata save getters disagree: " + other.getName()
                            + " vs " + winner.getName());
        }
        for (String key : List.of("x", "y", "z", "id")) {
            require(union.contains(key), "the full save getter lacks " + key);
        }
        return winner;
    }

    /** {@code tag} without the keys the caller owns, as a fresh compound. */
    static Object stripPositional(Object tag, Method tagKeys, Method tagGet, Method tagPut,
            Object stripped) throws Exception {
        @SuppressWarnings("unchecked")
        Set<String> names = (Set<String>) tagKeys.invoke(tag);
        for (String key : names) {
            if (!POSITIONAL.contains(key)) tagPut.invoke(stripped, key, tagGet.invoke(tag, key));
        }
        return stripped;
    }

    /** Base64 of the full {@code NbtIo.writeTag} bytes of one tag. */
    static String tagBase64(Object tag, Method writeTag) throws Exception {
        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
        writeTag.invoke(null, tag, new DataOutputStream(bytes));
        return Base64.getEncoder().encodeToString(bytes.toByteArray());
    }

    /** A tag's bytes as text, for the key-name anchors. */
    static String tagText(String base64) {
        return new String(Base64.getDecoder().decode(base64),
                java.nio.charset.StandardCharsets.ISO_8859_1);
    }

    static void require(boolean ok, String message) {
        if (!ok) throw new IllegalStateException("block entity facts anchor failed: " + message);
    }
}
