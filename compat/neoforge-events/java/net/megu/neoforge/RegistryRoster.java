package net.megu.neoforge;

import java.util.List;
import net.minecraft.core.Registry;
import net.minecraft.core.registries.Registries;
import net.minecraft.resources.ResourceKey;
import net.minecraft.world.item.Item;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.entity.BlockEntityType;

/**
 * The canonical vanilla 1.21.1 registration order the adapter services, plus
 * the value type {@code RegisterEvent} type-checks each registry's
 * registrations against.
 *
 * <p>Two ordering constraints come from vanilla's own bootstrap: {@code BLOCK}
 * precedes {@code ITEM} (an item factory resolves its deferred block —
 * {@code Items} initialises after {@code Blocks}) and {@code MOB_EFFECT}
 * precedes {@code POTION} ({@code Potion} entries reference {@code MobEffects}).
 * The remaining serviced registries are independent of one another, so they
 * keep the roster order this adapter publishes.
 *
 * <p>{@code Object.class} marks a registry whose value class is outside the
 * restricted surface: the adapter records those registrations by name, so a
 * listener can register one but no shim method can act on the value. That is a
 * deliberate bound of the bridge, not a fallback — a mod that touches the real
 * value class is rejected by {@code ShimCheck} before any class loads.
 */
public final class RegistryRoster {
    /** One serviced registry: its vanilla key, the value type, the roster slot. */
    public record Entry(ResourceKey<? extends Registry<?>> key, Class<?> valueType) { }

    private static final List<Entry> ORDER = List.of(
        new Entry(Registries.BLOCK, Block.class),
        new Entry(Registries.ITEM, Item.class),
        new Entry(Registries.BLOCK_ENTITY_TYPE, BlockEntityType.class),
        new Entry(Registries.ENTITY_TYPE, Object.class),
        new Entry(Registries.FLUID, Object.class),
        new Entry(Registries.MENU, Object.class),
        new Entry(Registries.SOUND_EVENT, Object.class),
        new Entry(Registries.PARTICLE_TYPE, Object.class),
        new Entry(Registries.RECIPE_TYPE, Object.class),
        new Entry(Registries.RECIPE_SERIALIZER, Object.class),
        new Entry(Registries.CREATIVE_MODE_TAB, Object.class),
        new Entry(Registries.DATA_COMPONENT_TYPE, Object.class),
        new Entry(Registries.MOB_EFFECT, Object.class),
        new Entry(Registries.POTION, Object.class));

    private RegistryRoster() { }

    /** Every serviced registry, in canonical vanilla registration order. */
    public static List<Entry> order() { return ORDER; }

    /** The value type {@code key} registrations must be an instance of, or null. */
    public static Class<?> valueType(ResourceKey<?> key) {
        for (Entry entry : ORDER) {
            if (entry.key() == key) return entry.valueType();
        }
        return null;
    }

    /** Whether {@code RegisterEvent} can service this registry key at all. */
    public static boolean supports(ResourceKey<?> key) { return valueType(key) != null; }
}
