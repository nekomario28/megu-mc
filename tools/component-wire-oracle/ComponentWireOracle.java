package dev.megu.tools;

import com.mojang.serialization.Codec;
import com.mojang.serialization.DataResult;
import io.netty.buffer.ByteBuf;
import io.netty.buffer.Unpooled;
import java.lang.reflect.Constructor;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.lang.reflect.Modifier;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Comparator;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;

/**
 * Pinned 1.21.1 data-component wire oracle.
 *
 * <p>Boots the real {@code SharedConstants.tryDetectVersion()} /
 * {@code Bootstrap.bootStrap()} pipeline out of the pinned server jar, walks
 * {@code BuiltInRegistries.DATA_COMPONENT_TYPE} in registry order and, for
 * every one of the 57 protocol-767 component ids, constructs a live vanilla
 * value, serializes it through the type's own {@code streamCodec()} into a real
 * {@code RegistryFriendlyByteBuf}, and round-trips the bytes back through
 * vanilla's decoder. The single-entry {@code DataComponentPatch.STREAM_CODEC}
 * framing is recorded beside each value.
 *
 * <p>Values are constructed two ways, both through vanilla's own codecs:
 *
 * <ul>
 *   <li>{@code snbt}: {@code DataComponentType.codec().parse(NbtOps.INSTANCE,
 *       tag)} — the data codec {@code /give ...[...]} and every datapack use,
 *       fed the SNBT literal in {@link #SEEDS};
 *   <li>{@code hex}: for the two components with no data codec
 *       ({@code creative_slot_lock}, {@code map_post_processing}) the value is
 *       decoded from a seed payload by the type's own stream codec.
 * </ul>
 *
 * <p>The emitted bytes are therefore a property of the pinned jar: this probe
 * never formats a component payload itself.
 *
 * <p>Row format:
 * {@code #COMPONENT <id> <name> <value hex> <patch hex> <seed kind> <seed>};
 * {@code #REJECT <id> <name> <hex>} rows record payloads vanilla's decoder
 * refuses, which is what makes a component payload self-delimiting.
 */
public final class ComponentWireOracle {
    /** One row per registry id: {@code <id, seed kind, seed>}. */
    private static final String[][] SEEDS = {
        {"0", "snbt", "{v:{megu:\"wire\",count:3}}"}, // custom_data
        {"1", "snbt", "{v:16}"}, // max_stack_size
        {"2", "snbt", "{v:1024}"}, // max_damage
        {"3", "snbt", "{v:7}"}, // damage
        {"4", "snbt", "{v:{}}"}, // unbreakable
        {"5", "snbt", "{v:\"Treasure\"}"}, // custom_name
        {"6", "snbt", "{v:\"Plain\"}"}, // item_name
        {"7", "snbt", "{v:[\"first\",\"second\"]}"}, // lore
        {"8", "snbt", "{v:\"rare\"}"}, // rarity
        {"9", "snbt", "{v:{levels:{},show_in_tooltip:1b}}"}, // enchantments
        {"10", "snbt", "{v:{predicates:[{blocks:[\"minecraft:stone\"]},"
                + "{blocks:[\"minecraft:dirt\"],nbt:{facing:\"north\"}}],show_in_tooltip:1b}}"}, // can_place_on
        {"11", "snbt", "{v:{predicates:[{blocks:[\"minecraft:furnace\"]},"
                + "{blocks:[\"minecraft:oak_log\"]}],show_in_tooltip:0b}}"}, // can_break
        {"12", "snbt", "{v:{modifiers:[{type:\"minecraft:generic.attack_damage\",id:\"megu:wire\","
                + "amount:2.5d,operation:\"add_value\",slot:\"mainhand\"}],show_in_tooltip:1b}}"}, // attribute_modifiers
        {"13", "snbt", "{v:42}"}, // custom_model_data
        {"14", "snbt", "{v:{}}"}, // hide_additional_tooltip
        {"15", "snbt", "{v:{}}"}, // hide_tooltip
        {"16", "snbt", "{v:3}"}, // repair_cost
        {"17", "hex", ""}, // creative_slot_lock: no data codec, unit stream codec
        {"18", "snbt", "{v:1b}"}, // enchantment_glint_override
        {"19", "snbt", "{v:{}}"}, // intangible_projectile
        {"20", "snbt", "{v:{nutrition:4,saturation:2.4f,can_always_eat:1b,eats_seconds:1.6f,"
                + "using_converts_to:{id:\"minecraft:honey_bottle\",count:1},"
                + "effects:[{effect:{id:\"minecraft:regeneration\",duration:100,amplifier:1,"
                + "ambient:0b,show_particles:1b,show_icon:1b},probability:0.75f}]}}"}, // food
        {"21", "snbt", "{v:{}}"}, // fire_resistant
        {"22", "snbt", "{v:{rules:[{blocks:[\"minecraft:stone\"],speed:8.0f,"
                + "correct_for_drops:1b}],default_mining_speed:1.0f,damage_per_block:2}}"}, // tool
        {"23", "snbt", "{v:{levels:{},show_in_tooltip:0b}}"}, // stored_enchantments
        {"24", "snbt", "{v:{rgb:16733695,show_in_tooltip:1b}}"}, // dyed_color
        {"25", "snbt", "{v:4603950}"}, // map_color
        {"26", "snbt", "{v:12}"}, // map_id
        {"27", "snbt", "{v:{\"megu:1\":{type:\"minecraft:mansion\",x:96,z:-96,rotation:0.5f}}}"}, // map_decorations
        {"28", "hex", "01"}, // map_post_processing: no data codec, id-mapped enum
        {"29", "snbt", "{v:[{id:\"minecraft:arrow\",count:2},"
                + "{id:\"minecraft:tipped_arrow\",count:1}]}"}, // charged_projectiles
        {"30", "snbt", "{v:[{id:\"minecraft:diamond\",count:1}]}"}, // bundle_contents
        {"31", "snbt", "{v:{potion:\"minecraft:swiftness\",custom_color:-13083194,"
                + "custom_effects:[{id:\"minecraft:saturation\",amplifier:1,duration:100}]}}"}, // potion_contents
        {"32", "snbt", "{v:[{id:\"minecraft:regeneration\",duration:160},"
                + "{id:\"minecraft:poison\",duration:80}]}"}, // suspicious_stew_effects
        {"33", "snbt", "{v:{pages:[{raw:\"page one\"},{raw:\"page two\"}]}}"}, // writable_book_content
        {"34", "snbt", "{v:{title:{raw:\"Wire\"},author:\"Megu\",pages:[{raw:\"one\"}],"
                + "generation:1,resolved:1b}}"}, // written_book_content
        {"35", "snbt", "{v:{material:\"minecraft:quartz\",pattern:\"minecraft:sentry\"}}"}, // trim
        {"36", "snbt", "{v:{\"minecraft:oak_log\":\"axis\"}}"}, // debug_stick_state
        {"37", "snbt", "{v:{id:\"minecraft:zombie\",CustomName:\"Bucket\"}}"}, // entity_data
        {"38", "snbt", "{v:{Health:4.0f,BucketVariant:\"minecraft:cod\"}}"}, // bucket_entity_data
        {"39", "snbt", "{v:{id:\"minecraft:chest\",CustomName:\"Loot\"}}"}, // block_entity_data
        {"40", "snbt", "{v:{sound_event:{sound_id:\"minecraft:item.goat_horn.sound.0\","
                + "range:256.0f},use_duration:7.0f,range:256.0f}}"}, // instrument
        {"41", "snbt", "{v:3}"}, // ominous_bottle_amplifier
        {"42", "snbt", "{v:{song:\"minecraft:cat\"}}"}, // jukebox_playable
        {"43", "snbt", "{v:[\"minecraft:stick\",\"minecraft:torch\"]}"}, // recipes
        {"44", "snbt", "{v:{target:{dimension:\"minecraft:overworld\",pos:[12,64,-5]},"
                + "tracked:1b}}"}, // lodestone_tracker
        {"45", "snbt", "{v:{shape:\"star\",colors:[11743532,3887386],fade_colors:[5320730],"
                + "has_trail:1b,has_twinkle:1b}}"}, // firework_explosion
        {"46", "snbt", "{v:{flight_duration:2b,explosions:[{shape:\"large_ball\","
                + "colors:[11743532]}]}}"}, // fireworks
        {"47", "snbt", "{v:{name:\"Megu\",id:[I;1,2,3,4],"
                + "properties:[{name:\"textures\",value:\"wire\"}]}}"}, // profile
        {"48", "snbt", "{v:\"minecraft:bell\"}"}, // note_block_sound
        {"49", "snbt", "{v:[{pattern:\"minecraft:base\",color:\"white\"},"
                + "{pattern:\"minecraft:stripe_bottom\",color:\"black\"}]}"}, // banner_patterns
        {"50", "snbt", "{v:\"red\"}"}, // base_color
        {"51", "snbt", "{v:[\"minecraft:brick\",\"minecraft:angler_pottery_sherd\"]}"}, // pot_decorations
        {"52", "snbt", "{v:[{slot:3,item:{id:\"minecraft:stone\",count:1}}]}"}, // container
        {"53", "snbt", "{v:{facing:\"north\"}}"}, // block_state
        {"54", "snbt", "{v:[{entity_data:{id:\"minecraft:bee\"},ticks_in_hive:3,"
                + "min_ticks_in_hive:600}]}"}, // bees
        {"55", "snbt", "{v:\"Megu\"}"}, // lock
        {"56", "snbt", "{v:{loot_table:\"minecraft:chests/simple_dungeon\",seed:7L}}"}, // container_loot
    };

    /** Payloads vanilla's decoder must refuse, so a component cannot be shorter. */
    private static final String[][] REJECTS = {
        {"19", ""}, // intangible_projectile is the empty compound, never zero bytes
        {"1", ""}, // max_stack_size always writes its VarInt
        {"0", ""}, // custom_data is always a compound
        {"43", "0a00"}, // recipes roots at TAG_List, not TAG_Compound
    };

    /** Registry names and ids other lanes already spell. */
    private static final String[][] PINNED = {
        {"minecraft:custom_data", "0"},
        {"minecraft:max_stack_size", "1"},
        {"minecraft:intangible_projectile", "19"},
        {"minecraft:food", "20"},
        {"minecraft:map_decorations", "27"},
        {"minecraft:trim", "35"},
        {"minecraft:profile", "47"},
        {"minecraft:container_loot", "56"},
    };

    public static void main(String[] args) throws Exception {
        Class.forName("ab").getMethod("a").invoke(null); // SharedConstants.tryDetectVersion
        Class.forName("akt").getMethod("a").invoke(null); // Bootstrap.bootStrap

        require(args.length >= 3, "usage: ComponentWireOracle <vanilla data pack dir> <rows out>"
                + " <pinned payloads tsv>");
        Classes classes = new Classes(Path.of(args[0]));
        Object registry = classes.lt.getField("aq").get(null); // DATA_COMPONENT_TYPE
        List<Object> ordered = classes.registryOrder(registry);
        require(ordered.size() == 57, "data component type count " + ordered.size());
        require(SEEDS.length == 57, "seed count " + SEEDS.length);

        Map<String, Integer> idByName = new HashMap<>();
        List<String> rows = new ArrayList<>();
        List<String> failures = new ArrayList<>();
        for (int index = 0; index < ordered.size(); index++) {
            Object type = ordered.get(index);
            int id = (Integer) classes.getId.invoke(registry, type);
            require(id == index, "registry id gap at " + index);
            String name = classes.getKey.invoke(registry, type).toString();
            require(idByName.put(name, index) == null, "duplicate component " + name);
            String[] seed = SEEDS[index];
            require(Integer.parseInt(seed[0]) == index, "seed row " + index + " names id " + seed[0]);
            try {
                rows.add(componentRow(classes, type, id, name, seed));
            } catch (Exception failure) {
                failures.add(describe(failure));
            }
        }
        // Fail closed, but answer every broken row in one run instead of the first.
        if (!failures.isEmpty()) {
            throw new IllegalStateException(
                    failures.size() + " component rows failed:\n  " + String.join("\n  ", failures));
        }

        for (String[] reject : REJECTS) {
            int id = Integer.parseInt(reject[0]);
            Object type = ordered.get(id);
            String name = classes.getKey.invoke(registry, type).toString();
            boolean refused;
            try {
                classes.decodeValue(type, hexToBytes(reject[1]));
                refused = false;
            } catch (RuntimeException expected) {
                refused = true;
            }
            require(refused, name + " accepted the rejected payload " + reject[1]);
            rows.add(String.join("\t", "#REJECT", Integer.toString(id), name, reject[1]));
        }

        // The repo's own hand-written payloads (`proto/src/codec.rs`) run back
        // through vanilla's decoder: a payload vanilla rejects, or re-encodes
        // to different bytes, is a table that disagrees with this jar.
        for (String line : Files.readAllLines(Path.of(args[2]))) {
            if (line.isBlank()) continue;
            String[] fields = line.split("\t", -1);
            int id = Integer.parseInt(fields[0]);
            Object type = ordered.get(id);
            // The name comes from the jar's registry, never from the table text.
            String name = classes.getKey.invoke(registry, type).toString();
            try {
                Object value = classes.decodeValue(type, hexToBytes(fields[1]));
                byte[] canonical = classes.encodeValue(type, value);
                rows.add(String.join("\t", "#PINNED", Integer.toString(id), name, "1",
                        hex(canonical), Arrays.equals(canonical, hexToBytes(fields[1]))
                                ? "canonical" : "noncanonical"));
            } catch (RuntimeException rejected) {
                rows.add(String.join("\t", "#PINNED", Integer.toString(id), name, "0", "",
                        oneLine(describe(rejected))));
            }
        }

        auditAnchors(idByName, rows);
        Path output = Path.of(args[1]);
        Files.write(output, rows);
        System.out.println(rows.size() + " component wire rows, " + ordered.size() + " components");
    }

    /** One {@code #COMPONENT} row: build the value, encode it, and prove it stable. */
    private static String componentRow(Classes classes, Object type, int id, String name,
            String[] seed) throws Exception {
        Object value = seed[1].equals("snbt")
                ? classes.parseValue(type, seed[2])
                : classes.decodeValue(type, hexToBytes(seed[2]));

        byte[] valueBytes = classes.encodeValue(type, value);
        require(valueBytes.length <= 4096, name + " value is " + valueBytes.length + " bytes");
        byte[] again = classes.encodeValue(type, classes.decodeValue(type, valueBytes));
        require(Arrays.equals(valueBytes, again),
                name + " value is not byte-stable: " + hex(valueBytes) + " != " + hex(again));

        byte[] patch = classes.encodePatch(type, value);
        byte[] patchAgain = classes.encodePatchObject(classes.decodePatch(patch));
        require(Arrays.equals(patch, patchAgain),
                name + " patch is not byte-stable: " + hex(patch) + " != " + hex(patchAgain));
        // The patch must carry exactly this one component value.
        require(hex(patch).startsWith("0100" + varintHex(id) + hex(valueBytes)),
                name + " patch does not frame its own value: " + hex(patch));

        return String.join("\t", "#COMPONENT", Integer.toString(id), name, hex(valueBytes),
                hex(patch), seed[1], seed[2]);
    }

    /** Registry ids other lanes pin, plus the wire witness every lane shares. */
    private static void auditAnchors(Map<String, Integer> idByName, List<String> rows) {
        for (String[] pinned : PINNED) {
            require(Integer.valueOf(pinned[1]).equals(idByName.get(pinned[0])),
                    pinned[0] + " registry id " + idByName.get(pinned[0]) + " != " + pinned[1]);
        }
        boolean witness = false;
        for (String row : rows) {
            String[] fields = row.split("\t", -1);
            if (!fields[0].equals("#COMPONENT") || !fields[1].equals("19")) continue;
            require(fields[3].equals("0a00"), "intangible_projectile wire value " + fields[3]);
            require(fields[4].equals("0100130a00"), "intangible_projectile patch " + fields[4]);
            witness = true;
        }
        require(witness, "no intangible_projectile row");
    }

    /** The obfuscated 1.21.1 names this probe needs, resolved once. */
    private static final class Classes {
        final Class<?> lt = load("lt"); // BuiltInRegistries
        final Class<?> registryType = load("jz"); // Registry
        final Class<?> kaType = load("ka"); // RegistryAccess
        final Class<?> kpType = load("kp"); // DataComponentType
        final Class<?> wkType = load("wk"); // RegistryFriendlyByteBuf
        final Class<?> yxType = load("yx"); // StreamCodec
        final Class<?> nbtOpsType = load("up"); // NbtOps
        final Class<?> tagParserType = load("uz"); // TagParser
        final Class<?> compoundType = load("ub"); // CompoundTag
        final Class<?> registryOpsType = load("akp"); // RegistryOps
        final Class<?> providerType = load("jo$a"); // HolderLookup.Provider
        final Method componentLiteral = load("wz").getMethod("b", String.class); // Component.literal
        final Object packSourceBuiltIn = load("atq").getField("c").get(null); // PackSource.BUILT_IN
        final Object packTypeServerData = load("ass").getField("b").get(null); // PackType.SERVER_DATA
        final Object synchronizedRegistries;
        final Method registryDataLoad;
        final Class<?> patchType = load("kn"); // DataComponentPatch
        final Method getId;
        final Method getKey;
        final Method registryEntries;
        final Method streamCodec;
        final Method dataCodec;
        final Method streamEncode;
        final Method streamDecode;
        final Method codecParse;
        final Method parseTag;
        final Method compoundGet;
        final Constructor<?> bufCtor;
        final Constructor<?> patchBuilderCtor;
        final Method patchSet;
        final Method patchBuild;
        final Object patchStreamCodec;
        final Object ops;
        final Object access;

        Classes(Path dataPack) throws Exception {
            synchronizedRegistries = load("akm").getField("c").get(null); // SYNCHRONIZED_REGISTRIES
            registryDataLoad = load("akm").getMethod("a", load("aue"), kaType, List.class);
            getId = registryType.getMethod("a", Object.class);
            getKey = registryType.getMethod("b", Object.class);
            registryEntries = registryType.getMethod("h");
            streamCodec = kpType.getMethod("e");
            dataCodec = kpType.getMethod("b");
            streamEncode = yxType.getMethod("encode", Object.class, Object.class);
            streamDecode = yxType.getMethod("decode", Object.class);
            codecParse = Codec.class.getMethod("parse",
                    Class.forName("com.mojang.serialization.DynamicOps"), Object.class);
            parseTag = tagParserType.getMethod("a", String.class);
            compoundGet = compoundType.getMethod("c", String.class);
            bufCtor = wkType.getConstructor(ByteBuf.class, kaType);
            Object nbtOps = nbtOpsType.getField("a").get(null); // NbtOps.INSTANCE
            // Datapack registries (enchantment, trim_material, trim_pattern,
            // jukebox_song, banner_pattern, ...) are not in BuiltInRegistries:
            // vanilla loads them from the same pack the pinned jar ships, so
            // the oracle loads that pack instead of inventing holder values.
            access = dataPackRegistryAccess(dataPack);
            Method createOps = null;
            for (Method method : registryOpsType.getDeclaredMethods()) {
                if (Modifier.isStatic(method.getModifiers()) && method.getParameterCount() == 2
                        && method.getReturnType() == registryOpsType
                        && method.getParameterTypes()[1] == providerType) {
                    require(createOps == null, "two RegistryOps.create factories");
                    createOps = method;
                }
            }
            require(createOps != null, "no RegistryOps.create(DynamicOps, Provider)");
            createOps.setAccessible(true);
            // Data codecs resolve enchantments, attributes, items and so on
            // through the registry, exactly as a datapack parse does.
            ops = createOps.invoke(null, nbtOps, access);

            Class<?> builderType = load("kn$a"); // DataComponentPatch.Builder
            patchBuilderCtor = builderType.getDeclaredConstructor();
            patchBuilderCtor.setAccessible(true);
            Method set = null;
            Method build = null;
            for (Method method : builderType.getDeclaredMethods()) {
                method.setAccessible(true);
                if (method.getParameterCount() == 2) {
                    require(set == null, "two DataComponentPatch.Builder setters");
                    set = method;
                } else if (method.getParameterCount() == 0
                        && method.getReturnType() == patchType) {
                    require(build == null, "two DataComponentPatch.Builder builds");
                    build = method;
                }
            }
            require(set != null && build != null, "DataComponentPatch.Builder shape");
            patchSet = set;
            patchBuild = build;
            patchStreamCodec = patchType.getField("c").get(null); // STREAM_CODEC
        }

        private static Class<?> load(String name) {
            try {
                return Class.forName(name);
            } catch (ClassNotFoundException e) {
                throw new IllegalStateException("pinned jar lacks class " + name, e);
            }
        }

        Object dataPackRegistryAccess(Path dataPack) throws Exception {
            Object base = registryAccess();
            Object packLocation = packLocationInfoCtor().newInstance(
                    "megu-pinned-vanilla-data",
                    componentLiteral.invoke(null, "megu pinned vanilla data"),
                    packSourceBuiltIn,
                    java.util.Optional.empty());
            Object packResources = pathPackResourcesCtor().newInstance(packLocation, dataPack);
            Object resourceManager = multiPackCtor().newInstance(
                    packTypeServerData, List.of(packResources));
            Object frozen = registryDataLoad.invoke(null, resourceManager, base, synchronizedRegistries);
            java.util.stream.Stream<?> loadedEntries =
                    (java.util.stream.Stream<?>) frozen.getClass().getMethod("c").invoke(frozen);
            long loadedCount = loadedEntries.count();
            java.util.List<?> declared = (java.util.List<?>) synchronizedRegistries;
            require(frozen != null, "RegistryDataLoader.load answered nothing");
            // RegistryDataLoader answers the loaded *layer* only; the static
            // registries (data_component_type, attribute, ...) stay in the
            // built-in access, so one access has to answer both.
            return combinedRegistryAccess(base, frozen);
        }

        /**
         * A {@code RegistryAccess} that answers from the loaded datapack layer
         * first and the built-in layer second.
         *
         * <p>{@code RegistryDataLoader.load} answers only the layer it loaded;
         * the static registries ({@code data_component_type}, {@code attribute},
         * {@code item}, ...) stay in {@code BuiltInRegistries}. Every encoder
         * here needs both — a component id from the static half and a trim
         * material id from the datapack half — so one view has to answer both
         * instead of parsing into a layer that cannot name its own values.
         */
        private Object combinedRegistryAccess(Object base, Object loaded) {
            Class<?> accessType = kaType;
            Class<?> keyType = load("akq"); // ResourceKey
            return java.lang.reflect.Proxy.newProxyInstance(
                    accessType.getClassLoader(),
                    new Class<?>[] {accessType},
                    (proxy, method, methodArgs) -> {
                        boolean keyed = methodArgs != null && methodArgs.length == 1
                                && keyType.isInstance(methodArgs[0]);
                        if (keyed) {
                            try {
                                Object answer = method.invoke(loaded, methodArgs);
                                if (answer instanceof java.util.Optional<?> optional
                                        && optional.isEmpty()) {
                                    return method.invoke(base, methodArgs);
                                }
                                return answer;
                            } catch (java.lang.reflect.InvocationTargetException absentFromLayer) {
                                // `registryOrThrow` raises instead of answering
                                // empty; the built-in layer is the next owner.
                                return method.invoke(base, methodArgs);
                            }
                        }
                        if (method.getParameterCount() == 0 && method.getReturnType() == accessType) {
                            return proxy; // freeze() answers the same combined view
                        }
                        return method.invoke(base, methodArgs);
                    });
        }

        private Constructor<?> packLocationInfoCtor() throws Exception {
            Class<?> locationType = load("asp"); // PackLocationInfo
            for (Constructor<?> ctor : locationType.getDeclaredConstructors()) {
                if (ctor.getParameterCount() == 4
                        && ctor.getParameterTypes()[0] == String.class
                        && ctor.getParameterTypes()[3] == java.util.Optional.class) {
                    ctor.setAccessible(true);
                    return ctor;
                }
            }
            throw new IllegalStateException("no PackLocationInfo(String, Component, PackSource, Optional)");
        }

        private Constructor<?> pathPackResourcesCtor() throws Exception {
            Class<?> packType = load("ast"); // PathPackResources
            for (Constructor<?> ctor : packType.getDeclaredConstructors()) {
                if (ctor.getParameterCount() == 2 && ctor.getParameterTypes()[1] == Path.class) {
                    ctor.setAccessible(true);
                    return ctor;
                }
            }
            throw new IllegalStateException("no PathPackResources(PackLocationInfo, Path)");
        }

        private Constructor<?> multiPackCtor() throws Exception {
            Class<?> managerType = load("atx"); // MultiPackResourceManager
            Constructor<?> ctor = managerType.getDeclaredConstructor(load("ass"), List.class);
            ctor.setAccessible(true);
            return ctor;
        }

        Object registryAccess() throws Exception {
            Field writableField = lt.getDeclaredField("aD"); // WRITABLE_REGISTRY
            writableField.setAccessible(true);
            Object writable = writableField.get(null);
            Method accessOf = null;
            for (Method method : kaType.getDeclaredMethods()) {
                if (Modifier.isStatic(method.getModifiers()) && method.getParameterCount() == 1
                        && method.getParameterTypes()[0] == registryType) {
                    require(accessOf == null, "two RegistryAccess factories");
                    accessOf = method;
                }
            }
            require(accessOf != null, "no RegistryAccess.fromRegistryOfRegistries");
            accessOf.setAccessible(true);
            return accessOf.invoke(null, writable);
        }

        @SuppressWarnings("unchecked")
        List<Object> registryOrder(Object registry) throws Exception {
            Set<Map.Entry<Object, Object>> entries =
                    (Set<Map.Entry<Object, Object>>) registryEntries.invoke(registry);
            List<Object> ordered = new ArrayList<>();
            for (Map.Entry<Object, Object> entry : entries) ordered.add(entry.getValue());
            Map<Object, Integer> ids = new HashMap<>();
            for (Object entry : ordered) ids.put(entry, (Integer) getId.invoke(registry, entry));
            ordered.sort(Comparator.comparingInt(ids::get));
            return ordered;
        }

        Object parseValue(Object type, String snbt) throws Exception {
            Object root = parseTag.invoke(null, snbt);
            Object tag = compoundGet.invoke(root, "v");
            require(tag != null, "seed has no v member: " + snbt);
            Object codec = dataCodec.invoke(type);
            require(codec != null, "component has no data codec: " + snbt);
            DataResult<?> result = (DataResult<?>) codecParse.invoke(codec, ops, tag);
            return result.getOrThrow(message -> new IllegalStateException("seed " + snbt + ": " + message));
        }

        Object decodeValue(Object type, byte[] payload) throws Exception {
            Object buf = bufCtor.newInstance(Unpooled.wrappedBuffer(payload), access);
            try {
                return streamDecode.invoke(streamCodec.invoke(type), buf);
            } catch (java.lang.reflect.InvocationTargetException failure) {
                // An unwrapped decoder failure is what "vanilla refuses these
                // bytes" means, so callers see a RuntimeException, not a
                // reflective wrapper.
                throw asRuntime(failure.getCause());
            }
        }

        byte[] encodeValue(Object type, Object value) throws Exception {
            ByteBuf raw = Unpooled.buffer();
            Object buf = bufCtor.newInstance(raw, access);
            streamEncode.invoke(streamCodec.invoke(type), buf, value);
            return drain(raw);
        }

        byte[] encodePatch(Object type, Object value) throws Exception {
            Object builder = patchBuilderCtor.newInstance();
            patchSet.invoke(builder, type, value);
            return encodePatchObject(patchBuild.invoke(builder));
        }

        Object decodePatch(byte[] bytes) throws Exception {
            Object buf = bufCtor.newInstance(Unpooled.wrappedBuffer(bytes), access);
            return streamDecode.invoke(patchStreamCodec, buf);
        }

        byte[] encodePatchObject(Object patch) throws Exception {
            ByteBuf raw = Unpooled.buffer();
            Object buf = bufCtor.newInstance(raw, access);
            streamEncode.invoke(patchStreamCodec, buf, patch);
            return drain(raw);
        }

        private static byte[] drain(ByteBuf raw) {
            byte[] out = new byte[raw.readableBytes()];
            raw.getBytes(0, out);
            return out;
        }
    }

    static String oneLine(String text) {
        return text.replace('\t', ' ').replace('\n', ' ').replace('\r', ' ');
    }

    static RuntimeException asRuntime(Throwable failure) {
        return failure instanceof RuntimeException runtime ? runtime : new IllegalStateException(failure);
    }

    /** The message of the deepest cause, so a reflective failure names itself. */
    static String describe(Throwable failure) {
        Throwable deepest = failure;
        while (deepest.getCause() != null && deepest.getCause() != deepest) {
            deepest = deepest.getCause();
        }
        String message = deepest.getMessage();
        return deepest.getClass().getSimpleName() + ": " + (message == null ? "" : message);
    }

    static byte[] hexToBytes(String hex) {
        byte[] out = new byte[hex.length() / 2];
        for (int i = 0; i < out.length; i++) {
            out[i] = (byte) Integer.parseInt(hex.substring(i * 2, i * 2 + 2), 16);
        }
        return out;
    }

    static String hex(byte[] bytes) {
        StringBuilder sb = new StringBuilder(bytes.length * 2);
        for (byte b : bytes) sb.append(String.format("%02x", b));
        return sb.toString();
    }

    /** The VarInt spelling of a registry id, as the patch header writes it. */
    static String varintHex(int value) {
        StringBuilder sb = new StringBuilder();
        int rest = value;
        do {
            int bits = rest & 0x7f;
            rest >>>= 7;
            if (rest != 0) bits |= 0x80;
            sb.append(String.format("%02x", bits));
        } while (rest != 0);
        return sb.toString();
    }

    static void require(boolean ok, String message) {
        if (!ok) throw new IllegalStateException("component wire anchor failed: " + message);
    }

    private ComponentWireOracle() {}
}
