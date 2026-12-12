package net.megu.neoforge;

import java.lang.reflect.Constructor;
import java.lang.reflect.InvocationTargetException;
import java.net.URL;
import java.net.URLClassLoader;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import net.minecraft.core.registries.Registries;
import net.minecraft.resources.ResourceLocation;
import com.mojang.brigadier.CommandDispatcher;
import net.minecraft.world.item.Item;
import net.minecraft.world.level.block.Block;
import net.neoforged.api.distmarker.Dist;
import net.neoforged.bus.api.BusBuilder;
import net.neoforged.bus.api.IEventBus;
import net.neoforged.fml.ModContainer;
import net.neoforged.neoforge.capabilities.RegisterCapabilitiesEvent;
import net.neoforged.neoforge.common.NeoForge;
import net.neoforged.neoforge.network.event.RegisterPayloadHandlersEvent;
import net.neoforged.neoforge.registries.RegisterEvent;

/** Static compatibility gate followed by the supported NeoForge event bootstrap. */
public final class Bootstrap {
    /** First free ID in the pinned 1.21.1 vanilla block-state table. */
    static final int FIRST_MOD_BLOCK_STATE_ID = 26_684;
    /** First free ID in the pinned 1.21.1 vanilla item table. */
    static final int FIRST_MOD_ITEM_ID = 1_333;

    static Object instance;
    private static URLClassLoader modLoader;
    private static final Map<String, Object> instances = new LinkedHashMap<>();
    private static final Map<String, IEventBus> modBuses = new LinkedHashMap<>();
    private static final Map<String, ModContainer> modContainers = new LinkedHashMap<>();
    private static final List<Class<?>> gameSubscribers = new ArrayList<>();
    private static String frozenRegistry;
    private static String registrationCensus;
    private static boolean initialized;

    private Bootstrap() { }

    public static synchronized Class<?> initialize(String directory) throws Exception {
        if (initialized) throw new IllegalStateException("NeoForge bootstrap already initialized");
        CommandDispatcher.clearRegisteredCommands();
        Path mods = Path.of(directory).resolve("mods");
        Files.createDirectories(mods);
        List<Path> jars;
        try (var paths = Files.list(mods)) {
            jars = paths.sorted(Comparator.comparing(path -> path.getFileName().toString())).toList();
        }
        for (Path jar : jars) {
            if (!Files.isRegularFile(jar) || !jar.getFileName().toString().endsWith(".jar")) {
                throw new IllegalStateException("ShimCheck rejected NeoForge mod: [INVALID_MOD_ENTRY] " + jar);
            }
        }
        if (jars.isEmpty()) {
            DirectBatchBridge.beginRegistration();
            finishRegistration();
            initialized = true;
            return net.megu.probe.Host.class;
        }

        ShimCheck.Discovery discovery;
        try {
            discovery = ShimCheck.verifyMods(jars, ShimCheck.Surface.readFromResource());
        } catch (Exception error) {
            throw new IllegalStateException("ShimCheck rejected NeoForge mod: [INVALID_SURFACE] "
                + error.getMessage(), error);
        }
        if (!discovery.compatible()) {
            throw new IllegalStateException("ShimCheck rejected NeoForge mod: " + discovery.rejectionDetails());
        }

        // The entire mod set has passed bytecode and metadata inspection before class loading.
        URL[] urls = jars.stream().map(path -> {
            try { return path.toUri().toURL(); }
            catch (java.net.MalformedURLException error) { throw new IllegalArgumentException(error); }
        }).toArray(URL[]::new);
        List<S1MixinRuntime.Plan> mixinPlans = discovery.mixinPlans();
        List<S1AccessTransformer.Rule> atRules = discovery.accessTransformerRules();
        modLoader = (mixinPlans.isEmpty() && atRules.isEmpty())
            ? new URLClassLoader(urls, Bootstrap.class.getClassLoader())
            : new S1MixinRuntime.S1MixinClassLoader(urls, Bootstrap.class.getClassLoader(), mixinPlans, atRules);
        try {
            if (!mixinPlans.isEmpty()) {
                S1MixinRuntime.registerPlans(mixinPlans, modLoader);
            }
            DirectBatchBridge.beginRegistration();
            for (ShimCheck.VerifiedJar jar : discovery.jars()) {
                for (String id : jar.modIds()) {
                    // Upstream FMLModContainer builds the mod bus live and hands
                    // it to the container before constructing the mod class, so
                    // an event a mod posts from its own constructor reaches the
                    // listeners that constructor registered.
                    IEventBus bus = BusBuilder.builder().build();
                    modBuses.put(id, bus);
                    modContainers.put(id, new ModContainer(id, bus));
                }
            }
            for (ShimCheck.VerifiedJar jar : discovery.jars()) {
                for (ShimCheck.ModEntry entry : jar.entries()) {
                    Class<?> type = Class.forName(entry.className(), false, modLoader);
                    Object mod = construct(type, entry.modId(), modBuses.get(entry.modId()),
                        modContainers.get(entry.modId()));
                    instances.putIfAbsent(entry.modId(), mod);
                    if (instance == null) instance = mod;
                }
            }
            for (ShimCheck.VerifiedJar jar : discovery.jars()) {
                for (ShimCheck.Subscriber subscriber : jar.subscribers()) {
                    Class<?> type = Class.forName(subscriber.className(), false, modLoader);
                    if (subscriber.bus().equals("GAME")) {
                        NeoForge.EVENT_BUS.register(type);
                        gameSubscribers.add(type);
                    } else {
                        modBuses.get(subscriber.modId()).register(type);
                    }
                }
            }
            finishRegistration();
            initialized = true;
        } catch (Exception | Error error) {
            try { close(); }
            catch (java.io.IOException cleanup) { error.addSuppressed(cleanup); }
            throw error;
        }
        return net.megu.probe.Host.class;
    }

    private static void finishRegistration() {
        frozenRegistry = freezeRegistries();
        S4NetworkBridge.beginRegistration();
        S4CapabilityBridge.beginRegistration();
        var payloads = new RegisterPayloadHandlersEvent();
        var capabilities = new RegisterCapabilitiesEvent();
        for (IEventBus bus : modBuses.values()) bus.post(payloads);
        S4NetworkBridge.freezeRegistration();
        for (IEventBus bus : modBuses.values()) bus.post(capabilities);
        S4CapabilityBridge.freezeRegistration();
        NeoForge.EVENT_BUS.start();
        DirectBatchBridge.freezeRegistration();
    }

    /**
     * Close the registration phase for every serviced registry, in the
     * canonical order {@link RegistryRoster} declares.
     *
     * <p>Each registry's event finishes on every mod bus before the next
     * registry opens, so a later factory sees the earlier registry bound: item
     * factories resolve deferred blocks, potion factories resolve mob effects.
     * Only {@code BLOCK} and {@code ITEM} own a Megu runtime ID space, so only
     * they emit S2 records; every serviced registry contributes to the SR1
     * census, which carries the posting order and the registered names.
     */
    private static String freezeRegistries() {
        var wire = new StringBuilder("S2\n");
        var census = new StringBuilder("SR1\n");
        for (var entry : RegistryRoster.order()) {
            var key = entry.key();
            var event = new RegisterEvent(key);
            try {
                for (IEventBus bus : modBuses.values()) bus.post(event);
            } finally {
                event.closeRegistration();
            }
            var names = event.registeredNames().stream()
                .sorted(Comparator.comparing(ResourceLocation::getNamespace).thenComparing(ResourceLocation::getPath))
                .toList();
            census.append("R\t").append(key.location()).append('\n');
            for (ResourceLocation name : names) census.append("E\t").append(key.location()).append('\t').append(name).append('\n');
            if (key == Registries.BLOCK) {
                int id = FIRST_MOD_BLOCK_STATE_ID;
                for (ResourceLocation name : names) {
                    S4CapabilityBridge.bindBlock(id, name, (Block) event.registeredValue(name));
                    wire.append(key.location()).append('\t').append(id++).append('\t').append(name).append('\n');
                }
            } else if (key == Registries.ITEM) {
                int id = FIRST_MOD_ITEM_ID;
                for (ResourceLocation name : names) {
                    S4CapabilityBridge.bindItem(id, (Item) event.registeredValue(name));
                    wire.append(key.location()).append('\t').append(id++).append('\t').append(name).append('\n');
                }
            }
        }
        registrationCensus = census.append("end").toString();
        return wire.append("end").toString();
    }

    public static synchronized String frozenRegistryEncoded() {
        if (!initialized) throw new IllegalStateException("NeoForge registry is not frozen");
        return frozenRegistry;
    }

    /**
     * Frozen SR1 census: one {@code R} record per serviced registry in the
     * canonical registration order, then one {@code E} record per registered
     * name. The host decodes it with the same roster, so a divergent order or a
     * registry the host does not service fails closed at startup instead of
     * silently dropping registrations.
     */
    public static synchronized String registrationCensusEncoded() {
        if (!initialized) throw new IllegalStateException("NeoForge registry is not frozen");
        return registrationCensus;
    }

    /**
     * Frozen count of every post-bootstrap Java callback the host can reach:
     * game-bus listeners plus the S3/S4 registrations. Zero lets the host
     * skip JNI dispatch entirely, so Rust alone owns Tick, World and save.
     */
    public static synchronized int javaCallbacks() {
        if (!initialized) throw new IllegalStateException("NeoForge adapter is not initialized");
        long count = gameBusListeners()
            + DirectBatchBridge.callbackCount()
            + S4NetworkBridge.registeredChannelCount()
            + S4CapabilityBridge.registeredProviderCount()
            + S1MixinRuntime.activeHookCount();
        return (int) Math.min(count, Integer.MAX_VALUE);
    }

    private static long gameBusListeners() {
        // EventBus.listeners maps every registered target to its listener
        // list; register(Object), static subscribers and addListener all flow
        // through it, so the map size is the complete game-bus surface.
        try {
            var field = net.neoforged.bus.EventBus.class.getDeclaredField("listeners");
            field.setAccessible(true);
            var listeners = (Map<?, ?>) field.get(NeoForge.EVENT_BUS);
            long count = 0;
            for (Object value : listeners.values()) count += ((List<?>) value).size();
            return count;
        } catch (RuntimeException | ReflectiveOperationException | Error error) {
            // Fail conservative: an unreadable bus counts as fully subscribed,
            // so the host keeps JNI dispatch rather than dropping callbacks.
            return Integer.MAX_VALUE;
        }
    }

    /**
     * Mirrors FMLModContainer's constructor contract: exactly one public
     * constructor, whose parameters are distinct injectable types. Private and
     * package-private constructors are not candidates, exactly as
     * {@code Class.getConstructors()} selects upstream.
     */
    private static Object construct(Class<?> type, String modId, IEventBus modBus, ModContainer container) throws Exception {
        Constructor<?>[] constructors = type.getConstructors();
        if (constructors.length != 1) {
            throw new IllegalStateException("@Mod(" + modId + ") " + type.getName()
                + " requires exactly one public constructor: found " + constructors.length);
        }
        Constructor<?> constructor = constructors[0];
        Map<Class<?>, Object> injectable = Map.of(
            IEventBus.class, modBus,
            ModContainer.class, container,
            Dist.class, Dist.DEDICATED_SERVER);
        Class<?>[] parameters = constructor.getParameterTypes();
        Object[] arguments = new Object[parameters.length];
        Set<Class<?>> injected = new HashSet<>();
        for (int index = 0; index < parameters.length; index++) {
            Object argument = injectable.get(parameters[index]);
            if (argument == null) {
                throw new IllegalStateException("@Mod(" + modId + ") " + type.getName()
                    + " has an unsupported constructor parameter " + parameters[index].getName()
                    + "; supported parameters are IEventBus, ModContainer and Dist");
            }
            if (!injected.add(parameters[index])) {
                throw new IllegalStateException("@Mod(" + modId + ") " + type.getName()
                    + " repeats the constructor parameter " + parameters[index].getName());
            }
            arguments[index] = argument;
        }
        try {
            return constructor.newInstance(arguments);
        } catch (InvocationTargetException error) {
            throw new IllegalStateException("@Mod(" + modId + ") constructor failed: " + type.getName(), error.getCause());
        }
    }

    public static synchronized Map<String, Object> instances() { return Map.copyOf(instances); }
    public static synchronized IEventBus modBus(String modId) { return modBuses.get(modId); }
    public static synchronized ModContainer modContainer(String modId) { return modContainers.get(modId); }

    /** Release class-loader and event registrations for isolated runtimes/tests. */
    public static synchronized void close() throws java.io.IOException {
        initialized = false;
        frozenRegistry = null;
        registrationCensus = null;
        DirectBatchBridge.clearRegistration();
        CommandDispatcher.clearRegisteredCommands();
        S4NetworkBridge.clearRegistration();
        S4CapabilityBridge.clearRegistration();
        S1MixinRuntime.clear();
        for (Class<?> subscriber : gameSubscribers) NeoForge.EVENT_BUS.unregister(subscriber);
        gameSubscribers.clear();
        for (Object mod : instances.values()) NeoForge.EVENT_BUS.unregister(mod);
        instances.clear();
        modBuses.clear();
        modContainers.clear();
        instance = null;
        URLClassLoader loader = modLoader;
        modLoader = null;
        if (loader != null) loader.close();
    }

    public static Class<?> initializeServer() { return ServerHooks.class; }

    public static synchronized void resetForTesting() throws java.io.IOException { close(); }
}
