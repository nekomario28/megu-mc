package dev.megu.tools;

import java.lang.reflect.*;
import java.util.*;

/**
 * Pinned 1.21.1 per-block sound-group facts, read from the live registries.
 *
 * <p>Vanilla owns the block sound groups in code: every {@code BlockBehaviour
 * .Properties} carries a {@code SoundType} ({@code BlockSoundGroup}, obf
 * {@code dnm}) and {@code BlockState.getSoundGroup()} answers it. The group is
 * five {@code SoundEvent}s plus a volume and a pitch. This probe reads the
 * owning object instead of a hand-written name list:
 *
 * <ul>
 *   <li>{@code volume}/{@code pitch} — the group's two public final float
 *       fields, the same values the volume/pitch accessors return.</li>
 *   <li>{@code break}/{@code place}/{@code step}/{@code hit}/{@code fall} — the
 *       five private {@code SoundEvent} fields in declaration order, which is
 *       the constructor order {@code (volume, pitch, break, step, place, hit,
 *       fall)}. Each {@code SoundEvent}'s id accessor is emitted without its
 *       {@code minecraft:} namespace.</li>
 * </ul>
 *
 * <p>Everything is discovered by shape, not by obfuscated member name: the two
 * floats are the group's only {@code float} fields, the five events are its
 * only {@code SoundEvent}-typed fields in declaration order, and the state
 * accessor is the zero-arity method on {@code BlockState} whose return type is
 * the group class. Only the class names the mappings pin ({@code dfy} = Block,
 * {@code dtc} = BlockState, {@code dnm} = BlockSoundGroup, {@code avo} =
 * SoundEvent, {@code akr} = ResourceLocation) are spelled here, and the anchors
 * at the end prove each column against known vanilla answers.
 *
 * <p>Row format: {@code G TAB index TAB volume TAB pitch TAB break TAB place
 * TAB step TAB hit TAB fall} for each distinct group signature, then
 * {@code B TAB blockName TAB groupIndex} for every block in
 * {@code assets/blocks_1211.json} order. Blocks that share a group share a row,
 * so the artifact carries a few dozen groups and 1060 indices rather than 1060
 * copies of the same five names.
 */
public class BlockSoundFactsOracle {
    static final int BLOCK_COUNT = 1060;

    public static void main(String[] args) throws Exception {
        Class.forName("ab").getMethod("a").invoke(null);   // SharedConstants.tryDetectVersion
        Class.forName("akt").getMethod("a").invoke(null);  // Bootstrap.bootStrap

        Class<?> blockClass = Class.forName("dfy");
        Class<?> stateClass = Class.forName("dtc");
        Class<?> groupClass = Class.forName("dnm");
        Class<?> eventClass = Class.forName("avo");

        // `BlockState.getSoundGroup` — the zero-arity method on the state class
        // whose return type is the group class.
        Method getGroup = null;
        for (Method method : stateClass.getMethods()) {
            if (method.getParameterCount() == 0 && method.getReturnType() == groupClass) {
                require(getGroup == null, "more than one zero-arity group accessor on BlockState");
                getGroup = method;
            }
        }
        require(getGroup != null, "BlockState.getSoundGroup");

        // `BlockState.getBlock` / `Block.defaultBlockState`, resolved by shape.
        Method getBlock = null;
        for (Method method : stateClass.getMethods()) {
            if (method.getParameterCount() == 0 && method.getReturnType() == blockClass) {
                require(getBlock == null, "more than one zero-arity Block accessor on BlockState");
                getBlock = method;
            }
        }
        require(getBlock != null, "BlockState.getBlock");
        Method defaultState = null;
        for (Method method : blockClass.getMethods()) {
            if (method.getParameterCount() == 0 && method.getReturnType() == stateClass) {
                require(defaultState == null, "more than one defaultBlockState on Block");
                defaultState = method;
            }
        }
        require(defaultState != null, "Block.defaultBlockState");

        // Group shape, read from declared fields in class-file order (the
        // constructor assigns them in order, so declaration order is the
        // (volume, pitch, break, step, place, hit, fall) order): exactly two
        // instance float fields and exactly five instance SoundEvent fields.
        // Static fields are excluded: the class's SoundType constants are
        // dnm-typed, but a stray static float or event must not shift a column.
        List<Field> floatFields = new ArrayList<>();
        List<Field> events = new ArrayList<>();
        for (Field field : groupClass.getDeclaredFields()) {
            if (Modifier.isStatic(field.getModifiers())) continue;
            if (field.getType() == float.class) {
                field.setAccessible(true);
                floatFields.add(field);
            } else if (field.getType() == eventClass) {
                field.setAccessible(true);
                events.add(field);
            }
        }
        require(floatFields.size() == 2, "group float fields " + floatFields.size());
        require(events.size() == 5, "group SoundEvent fields " + events.size());
        Method eventId = null;
        for (Method method : eventClass.getMethods()) {
            if (method.getParameterCount() == 0
                    && method.getReturnType().getName().equals("akr")) {
                require(eventId == null, "more than one SoundEvent id accessor");
                eventId = method;
            }
        }
        require(eventId != null, "SoundEvent.getId");

        // ---- blocks: one row per block, in Block.BLOCK_STATE_REGISTRY order ----
        Object stateRegistry = blockClass.getField("q").get(null);
        LinkedHashMap<String, Object> blocksByName = new LinkedHashMap<>();
        List<String> order = new ArrayList<>();
        for (Object state : (Iterable<?>) stateRegistry) {
            String text = state.toString();
            require(text.startsWith("Block{minecraft:"), "state text " + text);
            String name = text.substring("Block{minecraft:".length(), text.indexOf('}', 6));
            Object block = getBlock.invoke(state);
            if (blocksByName.putIfAbsent(name, block) == null) {
                order.add(name);
            }
        }
        require(order.size() == BLOCK_COUNT, "block count " + order.size());

        // Resolve each block's group once via its default state; all states of a
        // block share the same SoundType instance in vanilla.
        List<float[]> scalars = new ArrayList<>();       // {volume, pitch}
        List<String[]> sounds = new ArrayList<>();       // {break, place, step, hit, fall}
        List<String> groupSig = new ArrayList<>();       // dedup signature per block
        for (String name : order) {
            Object state = defaultState.invoke(blocksByName.get(name));
            Object group = getGroup.invoke(state);
            float volume = floatFields.get(0).getFloat(group);
            float pitch = floatFields.get(1).getFloat(group);
            String[] row = new String[5];
            // Declaration order is break, step, place, hit, fall; emit the
            // semantic order break, place, step, hit, fall.
            int[] semantic = {0, 2, 1, 3, 4};
            for (int i = 0; i < 5; i++) {
                Object event = events.get(semantic[i]).get(group);
                String text = eventId.invoke(event).toString();
                require(text.startsWith("minecraft:"), name + " sound id " + text);
                row[i] = text.substring("minecraft:".length());
            }
            scalars.add(new float[]{volume, pitch});
            sounds.add(row);
            groupSig.add(volume + "|" + pitch + "|" + String.join("|", row));
        }

        // Deduplicate groups by signature, preserving first-seen order.
        Map<String, Integer> groupIndex = new LinkedHashMap<>();
        List<Integer> blockGroup = new ArrayList<>();
        for (String sig : groupSig) {
            Integer idx = groupIndex.get(sig);
            if (idx == null) {
                idx = groupIndex.size();
                groupIndex.put(sig, idx);
            }
            blockGroup.add(idx);
        }
        List<String> groupSigs = new ArrayList<>(groupIndex.keySet());

        // ---- anchors ----
        require(soundOf(order, sounds, "stone", 0).equals("block.stone.break"), "stone break");
        require(soundOf(order, sounds, "stone", 1).equals("block.stone.place"), "stone place");
        require(soundOf(order, sounds, "stone", 2).equals("block.stone.step"), "stone step");
        require(soundOf(order, sounds, "stone", 3).equals("block.stone.hit"), "stone hit");
        require(soundOf(order, sounds, "stone", 4).equals("block.stone.fall"), "stone fall");
        require(soundOf(order, sounds, "oak_planks", 0).equals("block.wood.break"), "oak_planks break");
        require(soundOf(order, sounds, "sand", 0).equals("block.sand.break"), "sand break");
        require(soundOf(order, sounds, "gravel", 0).equals("block.gravel.break"), "gravel break");
        require(soundOf(order, sounds, "glass", 0).equals("block.glass.break"), "glass break");
        require(soundOf(order, sounds, "white_wool", 0).equals("block.wool.break"), "white_wool break");
        require(soundOf(order, sounds, "slime_block", 0).equals("block.slime_block.break"), "slime break");
        require(soundOf(order, sounds, "honey_block", 0).equals("block.honey_block.break"), "honey break");
        require(soundOf(order, sounds, "netherrack", 0).equals("block.netherrack.break"), "netherrack break");
        require(soundOf(order, sounds, "soul_sand", 0).equals("block.soul_sand.break"), "soul_sand break");
        require(soundOf(order, sounds, "ice", 0).equals("block.glass.break"), "ice break");
        require(soundOf(order, sounds, "packed_ice", 0).equals("block.glass.break"), "packed_ice break");
        require(scalarOf(order, scalars, "stone", 0) == 1.0f, "stone volume");
        require(scalarOf(order, scalars, "stone", 1) == 1.0f, "stone pitch");
        require(groupSigs.size() > 10 && groupSigs.size() < 200,
                "group count " + groupSigs.size());

        List<String> rows = new ArrayList<>();
        for (int i = 0; i < groupSigs.size(); i++) {
            String sig = groupSigs.get(i);
            // Recover this group's volume/pitch/sounds from any member block.
            int member = groupSig.indexOf(sig);
            float[] sc = scalars.get(member);
            String[] row = sounds.get(member);
            rows.add("G\t" + i + "\t" + sc[0] + "\t" + sc[1]
                    + "\t" + row[0] + "\t" + row[1] + "\t" + row[2]
                    + "\t" + row[3] + "\t" + row[4]);
        }
        for (int i = 0; i < order.size(); i++) {
            rows.add("B\t" + order.get(i) + "\t" + blockGroup.get(i));
        }
        java.nio.file.Files.write(java.nio.file.Path.of(args[0]), rows);
        System.out.println(order.size() + " block and " + groupSigs.size() + " group fact rows");
    }

    /** The `idx`-th sound (0=break 1=place 2=step 3=hit 4=fall) of `block`'s group. */
    static String soundOf(List<String> order, List<String[]> sounds, String block, int idx) {
        int i = order.indexOf(block);
        require(i >= 0, "anchor block " + block);
        return sounds.get(i)[idx];
    }

    /** `scalar` 0 = volume, 1 = pitch of `block`'s group. */
    static float scalarOf(List<String> order, List<float[]> scalars, String block, int scalar) {
        int i = order.indexOf(block);
        require(i >= 0, "anchor block " + block);
        return scalars.get(i)[scalar];
    }

    static void require(boolean condition, String what) {
        if (!condition) throw new IllegalStateException("anchor failed: " + what);
    }
}
