package dev.megu.tools;

import java.lang.reflect.*;
import java.util.*;

/**
 * Pinned 1.21.1 map-colour facts: the {@code MapColor} palette, the brightness modifiers, the
 * shaded output of every {@code (id, brightness)} pair, and the map colour of all 26,684 block
 * states.
 *
 * <p>{@code MapItem.update} votes with {@code BlockState.getMapColor(level, pos)} and packs the
 * winner through {@code MapColor.getPackedId(Brightness)}; the client texture turns that byte
 * back into an RGBA quad through {@code MapColor.getColorFromPackedId(int)}. Every one of those
 * answers is read here from the game's own classes, so nothing in the table is a typed-in
 * literal.
 *
 * <p>{@code getMapColor} takes a level and a position, so the column is only a property of the
 * state if no block reads them. The probe therefore samples every state twice — once against
 * {@code EmptyBlockGetter.INSTANCE} and once against a synthetic getter that answers stone
 * everywhere — and fails unless both answers agree for all 26,684 states.
 *
 * <p>Row format:
 *
 * <pre>
 * MATERIAL  &lt;id&gt; TAB &lt;material colour&gt;
 * BRIGHTNESS &lt;name&gt; TAB &lt;packed slot&gt; TAB &lt;modifier&gt;
 * PACKED    &lt;packed byte&gt; TAB &lt;calculateRGBColor result&gt;
 * WATER     &lt;id&gt;
 * STATE     &lt;id&gt; TAB &lt;state text&gt;
 * </pre>
 *
 * <p>The anchors at the end are the guard: a swapped obfuscated field, a shifted brightness slot
 * or a reordered palette changes one of them, and the run fails instead of writing a plausible
 * table.
 */
public class MapColorsOracle {
    public static void main(String[] args) throws Exception {
        Class.forName("ab").getMethod("a").invoke(null);
        Class.forName("akt").getMethod("a").invoke(null);

        Class<?> mapColorType = Class.forName("epi");
        Class<?> brightnessType = Class.forName("epi$a");
        Class<?> getterType = Class.forName("dcc");
        Class<?> blockPosType = Class.forName("jd");
        Class<?> stateType = Class.forName("dtc");
        Class<?> baseType = Class.forName("dtb$a");
        Class<?> blockType = Class.forName("dfy");
        Object zero = blockPosType.getConstructor(int.class, int.class, int.class).newInstance(0, 0, 0);
        Object emptyGetter = Class.forName("dcl").getField("a").get(null);

        // `MapColor.MATERIAL_COLORS`: the single static `MapColor[]` of 64 slots.
        Field materials = null;
        for (Field f : mapColorType.getDeclaredFields()) {
            if (Modifier.isStatic(f.getModifiers()) && f.getType().isArray()
                    && f.getType().getComponentType() == mapColorType) {
                require(materials == null, "two static MapColor[] fields");
                materials = f;
            }
        }
        require(materials != null, "no MapColor.MATERIAL_COLORS array");
        materials.setAccessible(true);
        Object[] palette = (Object[]) materials.get(null);
        require(palette.length == 64, "material colour slots " + palette.length);

        // The two int fields are (id, colour). The id column is the one that is a permutation of
        // 0..61; identifying it by its values keeps this independent of obfuscated field names.
        List<Field> ints = new ArrayList<>();
        for (Field f : mapColorType.getDeclaredFields())
            if (!Modifier.isStatic(f.getModifiers()) && f.getType() == int.class) ints.add(f);
        require(ints.size() == 2, "MapColor int fields " + ints.size());
        for (Field f : ints) f.setAccessible(true);
        Field idField = null;
        Field colorField = null;
        for (Field candidate : ints) {
            Set<Integer> seen = new TreeSet<>();
            for (Object entry : palette) {
                if (entry == null) continue;
                seen.add((Integer) candidate.get(entry));
            }
            if (seen.size() == 62 && seen.contains(0) && seen.contains(61)
                    && seen.stream().max(Integer::compare).orElse(-1) == 61) {
                require(idField == null, "two MapColor id fields");
                idField = candidate;
            }
        }
        require(idField != null, "no MapColor id field");
        for (Field f : ints)
            if (f != idField) colorField = f;
        require(colorField != null, "no MapColor colour field");

        // `MapColor.Brightness`: constants carry (packed slot, modifier).
        Method packedId = null;
        Method calculate = null;
        for (Method m : mapColorType.getDeclaredMethods()) {
            if (m.getParameterCount() != 1 || m.getParameterTypes()[0] != brightnessType) continue;
            if (m.getReturnType() == int.class) {
                require(calculate == null, "two calculateRGBColor methods");
                calculate = m;
            } else if (m.getReturnType() == byte.class) {
                require(packedId == null, "two getPackedId methods");
                packedId = m;
            }
        }
        require(packedId != null, "no getPackedId(Brightness)");
        require(calculate != null, "no calculateRGBColor(Brightness)");
        Method packedColor = null;
        for (Method m : mapColorType.getDeclaredMethods())
            if (Modifier.isStatic(m.getModifiers()) && m.getParameterCount() == 1
                    && m.getParameterTypes()[0] == int.class && m.getReturnType() == int.class) {
                require(packedColor == null, "two getColorFromPackedId methods");
                packedColor = m;
            }
        require(packedColor != null, "no getColorFromPackedId(int)");

        List<Field> enumInts = new ArrayList<>();
        for (Field f : brightnessType.getDeclaredFields())
            if (!Modifier.isStatic(f.getModifiers()) && f.getType() == int.class) enumInts.add(f);
        require(enumInts.size() == 2, "Brightness int fields " + enumInts.size());
        for (Field f : enumInts) f.setAccessible(true);
        Field slotField = null;
        Field modifierField = null;
        for (Field candidate : enumInts) {
            boolean ok = true;
            for (Object constant : brightnessType.getEnumConstants())
                ok &= ((Integer) candidate.get(constant)) == ((Enum<?>) constant).ordinal();
            if (ok) {
                require(slotField == null, "two Brightness slot fields");
                slotField = candidate;
            }
        }
        require(slotField != null, "no Brightness slot field");
        for (Field f : enumInts)
            if (f != slotField) modifierField = f;
        require(modifierField != null, "no Brightness modifier field");

        // `MapColor.WATER`: the map loop's water-brightness branch compares against this field.
        Object water = mapColorType.getField("m").get(null);

        // `BlockStateBase.getMapColor(BlockGetter, BlockPos)`.
        Method mapColorOf = null;
        for (Method m : baseType.getMethods()) {
            Class<?>[] p = m.getParameterTypes();
            if (p.length == 2 && p[0] == getterType && p[1] == blockPosType
                    && m.getReturnType() == mapColorType) {
                require(mapColorOf == null, "two getMapColor methods");
                mapColorOf = m;
            }
        }
        require(mapColorOf != null, "no getMapColor(BlockGetter, BlockPos)");
        mapColorOf.setAccessible(true);
        Object normal = null;
        for (Object constant : brightnessType.getEnumConstants())
            if ("NORMAL".equals(constant.toString())) normal = constant;
        require(normal != null, "no NORMAL brightness");

        Map<String, Object> states = new TreeMap<>();
        for (Object state : (Iterable<?>) blockType.getField("q").get(null))
            states.put(state.toString(), state);
        require(states.size() == 26684, "state count " + states.size());

        List<String> rows = new ArrayList<>();
        int colors = 0;
        for (int i = 0; i < palette.length; i++) {
            Object entry = palette[i];
            if (entry == null) continue;
            colors++;
            rows.add("MATERIAL\t" + idField.get(entry) + "\t" + colorField.get(entry));
        }
        require(colors == 62, "material colours " + colors);
        for (Object constant : brightnessType.getEnumConstants())
            rows.add("BRIGHTNESS\t" + constant + "\t" + slotField.get(constant) + "\t"
                    + modifierField.get(constant));
        for (int packed = 0; packed < 256; packed++)
            rows.add("PACKED\t" + packed + "\t" + packedColor.invoke(null, packed));
        rows.add("WATER\t" + idField.get(water));

        // A second getter answers stone everywhere: any state whose map colour reads the level
        // would disagree, and then the column is not a fact about the state.
        Object stoneState = states.get("Block{minecraft:stone}");
        require(stoneState != null, "no stone");
        Object fluidStateType = Class.forName("epe");
        Object stoneFluid = stateType.getMethod("u").invoke(stoneState);
        Object stoneGetter = Proxy.newProxyInstance(getterType.getClassLoader(),
                new Class<?>[] {getterType}, (proxy, method, methodArgs) -> {
                    if (method.getName().equals("toString")) return "map-probe-getter";
                    if (method.getName().equals("hashCode")) return 0;
                    if (method.getName().equals("equals")) return proxy == methodArgs[0];
                    Class<?> r = method.getReturnType();
                    if (r == stateType) return stoneState;
                    if (r == fluidStateType) return stoneFluid;
                    if (r == int.class) return 0;
                    if (r == boolean.class) return false;
                    return null;
                });

        int dependent = 0;
        for (Map.Entry<String, Object> entry : states.entrySet()) {
            Object state = entry.getValue();
            Object a = mapColorOf.invoke(state, emptyGetter, zero);
            String text = entry.getKey();
            require(a != null, "no map colour for " + text);
            rows.add("STATE\t" + idField.get(a) + "\t" + text);
            Object b;
            try {
                b = mapColorOf.invoke(state, stoneGetter, zero);
            } catch (InvocationTargetException e) {
                throw new IllegalStateException("getMapColor needs the level for " + text, e.getCause());
            }
            if (a != b) dependent++;
        }
        require(dependent == 0, dependent + " states answer a position-dependent map colour");

        auditAnchors(states, mapColorOf, idField, water, normal, emptyGetter, zero);

        Path0.write(java.nio.file.Path.of(args[0]), rows);
        System.out.println(rows.size() + " native map-colour rows");
    }

    /** Named anchors for the palette, the water branch and the states the vote depends on. */
    static void auditAnchors(Map<String, Object> states, Method mapColorOf, Field idField,
                             Object water, Object normal, Object getter, Object zero) throws Exception {
        int waterId = (Integer) idField.get(water);
        require(waterId > 0 && waterId < 62, "water id " + waterId);
        Map<String, Integer> colour = new HashMap<>();
        for (Map.Entry<String, Object> entry : states.entrySet())
            colour.put(entry.getKey(), (Integer) idField.get(mapColorOf.invoke(entry.getValue(), getter, zero)));
        require(colour.get("Block{minecraft:air}") == 0, "air must be the NONE colour");
        require(colour.get("Block{minecraft:cave_air}") == 0, "cave_air must be the NONE colour");
        require(colour.get("Block{minecraft:stone}") > 0, "stone must have a colour");
        require(colour.get("Block{minecraft:dirt}") > 0, "dirt must have a colour");
        require(!colour.get("Block{minecraft:stone}").equals(colour.get("Block{minecraft:dirt}")),
                "stone and dirt must differ");
        // `MapItem.update`'s water branch fires when the winning colour is MapColor.WATER, so a
        // source water state has to answer exactly that colour.
        String source = null;
        for (String text : states.keySet())
            if (text.startsWith("Block{minecraft:water}[level=0") ) { source = text; break; }
        require(source != null, "no source water state");
        require(colour.get(source) == waterId, "water source colour " + colour.get(source) + " vs " + waterId);
        // The two ceiling-dimension bases come from `Blocks.DIRT` / `Blocks.STONE` default states.
        require(colour.get("Block{minecraft:snow_block}") > 0, "snow must have a colour");
    }

    /** `Files.write` with a platform-independent signature so the probe stays one source file. */
    static final class Path0 {
        static void write(java.nio.file.Path path, List<String> rows) throws Exception {
            java.nio.file.Files.write(path, rows);
        }
    }

    static void require(boolean ok, String message) {
        if (!ok) throw new IllegalStateException(message);
    }
}
