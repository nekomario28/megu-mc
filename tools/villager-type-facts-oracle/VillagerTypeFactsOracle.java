package dev.megu.tools;

import java.lang.reflect.*;
import java.nio.file.*;
import java.util.*;

/**
 * Pinned 1.21.1 villager type facts: the {@code VILLAGER_TYPE} and
 * {@code VILLAGER_PROFESSION} registry order, {@code VillagerType.BY_BIOME} as
 * the jar holds it, and the default type {@code byBiome} falls back to.
 *
 * <p>{@code Villager.finalizeSpawn} sets {@code VillagerData(kind, ...)} from
 * {@code VillagerType.byBiome(Holder<Biome>)} at the spawn position, and
 * {@code DATA_VILLAGER_DATA} writes those three ids on the wire. Both ids are
 * registry ids, so the server needs the exact bootstrap order of both
 * registries: the same {@code a(String)} registration calls the static
 * initializers make ({@code cmp} registers desert, jungle, plains, savanna,
 * snow, swamp, taiga; {@code cmn} registers none, armorer, ..., weaponsmith).
 *
 * <p>This probe reads the jar's live objects instead of transcribing them: the
 * registries through {@code BuiltInRegistries}, and the biome map through the
 * one {@code Map} field on {@code VillagerType}, whose keys are
 * {@code ResourceKey<Biome>} and whose values are {@code VillagerType}
 * instances resolved back to their registry name. Every anchor below is an
 * assertion, not a comment: the obfuscated names it spells are the pinned
 * mappings' names, and the registry keys / spot values it checks mean a wrong
 * class, field or registry fails the run instead of producing a plausible
 * table.
 *
 * <p>Row format (tab separated):
 *
 * <pre>
 * #TYPE       &lt;registry id&gt; &lt;villager type id&gt;
 * #PROFESSION &lt;registry id&gt; &lt;villager profession id&gt;
 * #DEFAULT    &lt;villager type id byBiome falls back to&gt;
 * #BIOME      &lt;biome id&gt; &lt;villager type id&gt;
 * </pre>
 *
 * <p>Ids are {@code minecraft:}-namespaced registry names. The biome rows are
 * emitted in this JVM's {@code HashMap} order; the Python wrapper re-sorts them
 * by (villager type id, biome id) so the artifact is a pure function of the
 * jar.
 */
public class VillagerTypeFactsOracle {
    public static void main(String[] args) throws Exception {
        Class.forName("ab").getMethod("a").invoke(null);  // SharedConstants
        Class.forName("akt").getMethod("a").invoke(null); // Bootstrap.bootStrap
        Class<?> lt = Class.forName("lt");                // BuiltInRegistries
        Class<?> jz = Class.forName("jz");                // Registry
        Class<?> cmp = Class.forName("cmp");              // VillagerType
        Class<?> akq = Class.forName("akq");               // ResourceKey

        Method getId = jz.getMethod("a", Object.class);  // Registry.getId(T)
        Method getKey = jz.getMethod("b", Object.class); // Registry.getKey(T) -> ResourceLocation
        Method entrySet = jz.getMethod("h");             // Registry.entrySet()
        Method registryKey = jz.getMethod("d");          // Registry.key()
        Method location = akq.getMethod("a");            // ResourceKey.location()
        Method keyRegistry = akq.getMethod("b");         // ResourceKey.registry()

        // `lt.w`/`lt.x` are the pinned mappings' VILLAGER_TYPE/VILLAGER_PROFESSION
        // fields; the registry key each registry reports is the anchor that the
        // letters still mean those two registries and not a neighbour.
        Object types = lt.getField("w").get(null);
        Object professions = lt.getField("x").get(null);
        require("minecraft:villager_type".equals(registryName(registryKey, location, types)),
                "BuiltInRegistries.w is not the villager_type registry");
        require("minecraft:villager_profession".equals(
                        registryName(registryKey, location, professions)),
                "BuiltInRegistries.x is not the villager_profession registry");

        List<String> typeOrder = registryOrder(types, getId, getKey, entrySet);
        List<String> professionOrder =
                registryOrder(professions, getId, getKey, entrySet);
        require(typeOrder.size() == 7, "villager type count " + typeOrder.size());
        require(professionOrder.size() == 15,
                "villager profession count " + professionOrder.size());

        // The bootstrap order these ids are: anchor it, because a shift would
        // silently renumber every villager on the wire.
        String[][] pinnedTypes = {
            {"minecraft:desert", "0"}, {"minecraft:jungle", "1"},
            {"minecraft:plains", "2"}, {"minecraft:savanna", "3"},
            {"minecraft:snow", "4"}, {"minecraft:swamp", "5"},
            {"minecraft:taiga", "6"},
        };
        String[][] pinnedProfessions = {
            {"minecraft:none", "0"}, {"minecraft:armorer", "1"},
            {"minecraft:butcher", "2"}, {"minecraft:cartographer", "3"},
            {"minecraft:cleric", "4"}, {"minecraft:farmer", "5"},
            {"minecraft:fisherman", "6"}, {"minecraft:fletcher", "7"},
            {"minecraft:leatherworker", "8"}, {"minecraft:librarian", "9"},
            {"minecraft:mason", "10"}, {"minecraft:nitwit", "11"},
            {"minecraft:shepherd", "12"}, {"minecraft:toolsmith", "13"},
            {"minecraft:weaponsmith", "14"},
        };
        auditOrder(typeOrder, pinnedTypes, "villager type");
        auditOrder(professionOrder, pinnedProfessions, "villager profession");

        // `VillagerType.BY_BIOME`: the one Map field on the class. Keys are
        // ResourceKey<Biome> (their registry key must say biome), values are the
        // VillagerType instances `byBiome` answers with.
        Field byBiome = null;
        for (Field field : cmp.getDeclaredFields()) {
            if (Map.class.isAssignableFrom(field.getType())) {
                require(byBiome == null, "two Map fields on VillagerType");
                byBiome = field;
            }
        }
        require(byBiome != null, "no BY_BIOME map on VillagerType");
        byBiome.setAccessible(true);
        @SuppressWarnings("unchecked")
        Map<Object, Object> map = (Map<Object, Object>) byBiome.get(null);
        require(map != null, "BY_BIOME is null");

        // `cmp.c` is `VillagerType.PLAINS`, the constant `byBiome`'s
        // `Optional.orElse` names. Assert what it resolves to instead of
        // trusting the letter.
        Object defaultType = cmp.getField("c").get(null);
        String defaultName = registryNameOf(types, getKey, defaultType);
        require("minecraft:plains".equals(defaultName),
                "VillagerType.c resolves to " + defaultName + ", not plains");

        Map<String, String> biomes = new TreeMap<>();
        for (Map.Entry<Object, Object> entry : map.entrySet()) {
            Object key = entry.getKey();
            require(akq.isInstance(key), "BY_BIOME key is not a ResourceKey");
            // ResourceKey.registry() already answers the namespaced registry id.
            require("minecraft:worldgen/biome".equals(String.valueOf(keyRegistry.invoke(key))),
                    "BY_BIOME key " + key + " is not a biome key");
            String biome = String.valueOf(location.invoke(key));
            String type = registryNameOf(types, getKey, entry.getValue());
            require(type != null, "BY_BIOME value for " + biome + " is not registered");
            require(biomes.put(biome, type) == null, "duplicate biome " + biome);
        }
        require(biomes.size() == 29, "BY_BIOME size " + biomes.size());

        // Behavioural spot checks: a wrong map (or a wrong registry pairing)
        // would still be 29 rows, so pin what vanilla answers for biomes in
        // different families, and that meadow is deliberately absent (it takes
        // the plains default).
        String[][] pinnedBiomes = {
            {"minecraft:badlands", "minecraft:desert"},
            {"minecraft:frozen_river", "minecraft:snow"},
            {"minecraft:mangrove_swamp", "minecraft:swamp"},
            {"minecraft:grove", "minecraft:snow"},
            {"minecraft:taiga", "minecraft:taiga"},
        };
        for (String[] pinned : pinnedBiomes) {
            require(pinned[1].equals(biomes.get(pinned[0])),
                    pinned[0] + " maps to " + biomes.get(pinned[0]) + ", not " + pinned[1]);
        }
        require(!biomes.containsKey("minecraft:meadow"),
                "meadow is not in BY_BIOME; it takes the plains default");

        List<String> rows = new ArrayList<>();
        for (int index = 0; index < typeOrder.size(); index++) {
            rows.add("#TYPE\t" + index + "\t" + typeOrder.get(index));
        }
        for (int index = 0; index < professionOrder.size(); index++) {
            rows.add("#PROFESSION\t" + index + "\t" + professionOrder.get(index));
        }
        rows.add("#DEFAULT\t" + defaultName);
        for (Map.Entry<String, String> entry : biomes.entrySet()) {
            rows.add("#BIOME\t" + entry.getKey() + "\t" + entry.getValue());
        }
        Path output = Path.of(args[0]);
        Files.write(output, rows);
        System.out.println(rows.size() + " villager type fact rows, "
                + typeOrder.size() + " types, " + professionOrder.size()
                + " professions, " + biomes.size() + " biomes");
    }

    /** Registry order sorted by id, asserting the ids are dense from 0. */
    static List<String> registryOrder(Object registry, Method getId, Method getKey,
                                      Method entrySet) throws Exception {
        @SuppressWarnings("unchecked")
        Set<Map.Entry<Object, Object>> entries =
                (Set<Map.Entry<Object, Object>>) entrySet.invoke(registry);
        List<Object> ordered = new ArrayList<>();
        for (Map.Entry<Object, Object> entry : entries) {
            ordered.add(entry.getValue());
        }
        Map<Object, Integer> ids = new HashMap<>();
        for (Object value : ordered) {
            ids.put(value, (Integer) getId.invoke(registry, value));
        }
        ordered.sort(Comparator.comparingInt(ids::get));
        List<String> names = new ArrayList<>();
        for (int index = 0; index < ordered.size(); index++) {
            Object value = ordered.get(index);
            require((Integer) getId.invoke(registry, value) == index,
                    "registry id gap at " + index);
            String name = registryNameOf(registry, getKey, value);
            require(name != null, "unregistered entry at " + index);
            names.add(name);
        }
        return names;
    }

    /** A registry entry's namespaced name, or null when it is not registered. */
    static String registryNameOf(Object registry, Method getKey, Object value)
            throws Exception {
        Object resource = getKey.invoke(registry, value);
        return resource == null ? null : String.valueOf(resource);
    }

    /** The namespaced name of a registry's own key (`Registry.key()`). */
    static String registryName(Method registryKey, Method location, Object registry)
            throws Exception {
        Object key = registryKey.invoke(registry);
        return key == null ? null : String.valueOf(location.invoke(key));
    }

    static void auditOrder(List<String> actual, String[][] pinned, String what) {
        require(actual.size() == pinned.length, what + " count " + actual.size());
        for (String[] entry : pinned) {
            require(entry[0].equals(actual.get(Integer.parseInt(entry[1]))),
                    what + " id " + entry[1] + " is " + actual.get(Integer.parseInt(entry[1]))
                            + ", not " + entry[0]);
        }
    }

    static void require(boolean ok, String message) {
        if (!ok) {
            throw new IllegalStateException("villager type facts anchor failed: " + message);
        }
    }
}
