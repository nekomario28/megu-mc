package net.megu.neoforge;

import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Comparator;
import java.util.HashMap;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.TreeMap;
import java.util.TreeSet;
import java.util.jar.Attributes;
import java.util.jar.Manifest;
import java.util.zip.ZipEntry;
import java.util.zip.ZipFile;
import org.objectweb.asm.AnnotationVisitor;
import org.objectweb.asm.ClassReader;
import org.objectweb.asm.ClassVisitor;
import org.objectweb.asm.ConstantDynamic;
import org.objectweb.asm.FieldVisitor;
import org.objectweb.asm.Handle;
import org.objectweb.asm.Label;
import org.objectweb.asm.MethodVisitor;
import org.objectweb.asm.Opcodes;
import org.objectweb.asm.Type;

/** Static, conservative 1.21.1 NeoForge server-compatibility gate. Never loads mod classes. */
public final class ShimCheck {
    private static final String MOD = "Lnet/neoforged/fml/common/Mod;";
    private static final String SUBSCRIBER = "Lnet/neoforged/fml/common/EventBusSubscriber;";
    private static final String ONLY_IN = "Lnet/neoforged/api/distmarker/OnlyIn;";
    private static final String MIXIN_ANNO = "Lorg/spongepowered/asm/mixin/Mixin;";
    private static final String INJECT_ANNO = "Lorg/spongepowered/asm/mixin/injection/Inject;";
    private static final Set<String> ALLOWED_MIXIN_AT = Set.of("HEAD", "RETURN", "TAIL");
    private static final Set<String> S1_MIXIN_HOOKS = Set.of(
        "net/minecraft/world/level/Level#setBlock",
        "net/minecraft/world/level/Level#getBlockState",
        "net/minecraft/world/level/Level#scheduleTick",
        "net/minecraft/world/entity/player/Player#sendSystemMessage",
        "net/minecraft/server/level/ServerPlayer#sendSystemMessage",
        "net/minecraft/world/level/block/entity/BlockEntity#setChanged",
        "net/minecraft/commands/CommandSourceStack#sendSuccess",
        "net/minecraft/world/item/ItemStack#grow",
        "net/minecraft/world/item/ItemStack#shrink",
        "net/neoforged/neoforge/energy/EnergyStorage#receiveEnergy",
        "net/neoforged/neoforge/energy/EnergyStorage#extractEnergy",
        "net/neoforged/neoforge/fluids/capability/templates/FluidTank#fill",
        "net/neoforged/neoforge/fluids/capability/templates/FluidTank#drain",
        "net/minecraft/world/entity/LivingEntity#heal",
        "net/minecraft/world/entity/LivingEntity#hurt",
        "net/minecraft/world/inventory/AbstractContainerMenu#broadcastChanges");
    private static final Set<String> REJECTED_INJECTIONS = Set.of(
        "Redirect", "Overwrite", "ModifyVariable", "ModifyArg", "ModifyConstant", "ModifyExpressionValue",
        "WrapOperation", "ModifyReturnValue", "WrapWithCondition");
    private static final String[] PREFIXES = {"net/minecraft/", "net/neoforged/", "com/mojang/brigadier/"};
    private static final String[] RUNTIME_STDLIB_PREFIXES = {
        "com/google/gson/",
        "com/google/common/",
        "it/unimi/dsi/fastutil/",
        "org/joml/",
        "org/apache/commons/lang3/",
        "com/mojang/serialization/",
        "com/mojang/datafixers/",
        "com/mojang/authlib/",
        "com/mojang/logging/",
        "com/mojang/math/",
    };
    private static boolean runtimeStdlibClass(String owner) {
        for (String prefix : RUNTIME_STDLIB_PREFIXES) if (owner.startsWith(prefix)) return true;
        return false;
    }
    private static final String S3_BRIDGE = "net/megu/neoforge/DirectBatchBridge";
    private static final String S4_NETWORK = "net/megu/neoforge/S4NetworkBridge";
    private static final String S4_CAPABILITY = "net/megu/neoforge/S4CapabilityBridge";
    private static final String S1_MIXIN_RUNTIME = "net/megu/neoforge/S1MixinRuntime";
    private static final String S1_MIXIN_TRANSFORMER = "net/megu/neoforge/S1MixinTransformer";
    private static final String S1_ACCESS_TRANSFORMER = "net/megu/neoforge/S1AccessTransformer";
    private static final String LEGACY_HOST = "net/megu/probe/Host";

    private static boolean auditedClass(String owner) {
        for (String prefix : PREFIXES) if (owner.startsWith(prefix)) return true;
        return owner.equals(S3_BRIDGE) || owner.startsWith(S3_BRIDGE + "$")
            || internalBridge(owner);
    }
    private static boolean internalBridge(String owner) {
        return owner.equals(LEGACY_HOST)
            || owner.equals(S4_NETWORK) || owner.startsWith(S4_NETWORK + "$")
            || owner.equals(S4_CAPABILITY) || owner.startsWith(S4_CAPABILITY + "$")
            || owner.equals(S1_MIXIN_RUNTIME) || owner.startsWith(S1_MIXIN_RUNTIME + "$")
            || owner.equals(S1_MIXIN_TRANSFORMER) || owner.startsWith(S1_MIXIN_TRANSFORMER + "$")
            || owner.equals(S1_ACCESS_TRANSFORMER) || owner.startsWith(S1_ACCESS_TRANSFORMER + "$");
    }
    private static final int MAX_CLASS_BYTES = 16 * 1024 * 1024;
    private static final int MAX_METADATA_BYTES = 1024 * 1024;

    private ShimCheck() { }

    public record Rejection(String code, String symbol, String detail) { }
    public record ModEntry(String modId, String className) { }
    public record Subscriber(String modId, String className, String bus) { }
    public record VerifiedJar(Path path, List<String> modIds, List<ModEntry> entries,
                              List<Subscriber> subscribers, List<Rejection> rejections,
                              List<S1MixinRuntime.Plan> mixinPlans,
                              List<S1AccessTransformer.Rule> accessTransformerRules) { }
    public record Discovery(List<VerifiedJar> jars) {
        public boolean compatible() {
            return jars.stream().allMatch(jar -> jar.rejections().isEmpty());
        }
        public List<S1MixinRuntime.Plan> mixinPlans() {
            List<S1MixinRuntime.Plan> all = new ArrayList<>();
            for (VerifiedJar jar : jars) all.addAll(jar.mixinPlans());
            return List.copyOf(all);
        }
        public List<S1AccessTransformer.Rule> accessTransformerRules() {
            List<S1AccessTransformer.Rule> all = new ArrayList<>();
            for (VerifiedJar jar : jars) all.addAll(jar.accessTransformerRules());
            return List.copyOf(all);
        }
        public String rejectionDetails() {
            List<String> details = new ArrayList<>();
            for (VerifiedJar jar : jars) {
                for (Rejection reason : jar.rejections()) {
                    details.add(jar.path() + " [" + reason.code() + "] " + reason.symbol()
                        + " (" + reason.detail() + ")");
                }
            }
            return String.join("; ", details);
        }
    }

    /** Audit the entire mod set before any application class is loaded. */
    public static Discovery verifyMods(List<Path> jars, Surface surface) {
        List<JarReport> reports = new ArrayList<>();
        for (Path jar : jars) {
            try {
                reports.add(scan(jar, surface));
            } catch (IOException error) {
                JarReport report = new JarReport(jar.toString());
                report.reject("INVALID_JAR", jar.toString(), error.getMessage());
                reports.add(report);
            }
        }
        checkInterModDependencies(reports);
        List<VerifiedJar> verified = new ArrayList<>();
        for (int i = 0; i < reports.size(); i++) {
            JarReport report = reports.get(i);
            List<ModEntry> entries = new ArrayList<>();
            List<Subscriber> subscribers = new ArrayList<>();
            for (ClassInfo info : report.classes.values()) {
                if (info.modId != null && !info.client && report.mods.containsKey(info.modId)) {
                    entries.add(new ModEntry(info.modId, info.name.replace('/', '.')));
                }
                if (info.subscriber && !info.client) {
                    String owner = info.subscriberModId.isEmpty() && report.mods.size() == 1
                        ? report.mods.keySet().iterator().next() : info.subscriberModId;
                    if (report.mods.containsKey(owner)) {
                        subscribers.add(new Subscriber(owner, info.name.replace('/', '.'), info.subscriberBus));
                    }
                }
            }
            verified.add(new VerifiedJar(jars.get(i), List.copyOf(report.mods.keySet()),
                List.copyOf(entries), List.copyOf(subscribers),
                report.reasons.stream().map(r -> new Rejection(r.code, r.symbol, r.detail)).toList(),
                List.copyOf(report.mixinPlans),
                List.copyOf(report.accessTransformerRules)));
        }
        return new Discovery(List.copyOf(verified));
    }

    public static void main(String[] args) {
        boolean json = false;
        Path surface = Path.of("compat/neoforge-events/shim-surface.json");
        List<Path> jars = new ArrayList<>();
        try {
            for (int i = 0; i < args.length; i++) {
                switch (args[i]) {
                    case "--json" -> json = true;
                    case "--surface" -> {
                        if (++i == args.length) throw new IOException("--surface requires a path");
                        surface = Path.of(args[i]);
                    }
                    default -> {
                        if (args[i].startsWith("--")) throw new IOException("Unknown option: " + args[i]);
                        jars.add(Path.of(args[i]));
                    }
                }
            }
            if (jars.isEmpty()) throw new IOException("Provide at least one mod .jar");
            Surface available = Surface.read(surface);
            List<JarReport> reports = new ArrayList<>();
            for (Path jar : jars) reports.add(scan(jar, available));
            checkInterModDependencies(reports);
            boolean compatible = reports.stream().allMatch(r -> r.reasons.isEmpty());
            Map<String, Object> output = new LinkedHashMap<>();
            output.put("status", compatible ? "COMPATIBLE" : "REJECTED");
            output.put("minecraft", "1.21.1");
            output.put("neoforge", "21.1.172");
            output.put("jars", reports.stream().map(JarReport::report).toList());
            if (json) System.out.println(Json.encode(output));
            else {
                System.out.println("NeoForge shimcheck: " + output.get("status"));
                for (JarReport report : reports) {
                    System.out.println(report.path + "  " + report.status() + "  symbols "
                        + report.supported.size() + "/" + report.referenced.size());
                    for (Reason reason : report.reasons) System.out.println("  " + reason.code + " " + reason.symbol + " " + reason.detail);
                }
            }
            System.exit(compatible ? 0 : 2);
        } catch (IOException | IllegalArgumentException error) {
            System.err.println("shimcheck: " + error.getMessage());
            System.exit(1);
        }
    }

    private static JarReport scan(Path path, Surface surface) throws IOException {
        if (!path.toString().endsWith(".jar")) throw new IOException("Expected a .jar: " + path);
        JarReport result = new JarReport(path.toString());
        try (ZipFile zip = new ZipFile(path.toFile())) {
            var entries = zip.stream().filter(e -> !e.isDirectory()).sorted(Comparator.comparing(ZipEntry::getName)).toList();
            Set<String> names = new HashSet<>();
            for (ZipEntry entry : entries) {
                if (!names.add(entry.getName())) result.reject("DUPLICATE_JAR_ENTRY", entry.getName(), "Repeated zip entry");
            }
            ZipEntry metadata = zip.getEntry("META-INF/neoforge.mods.toml");
            if (metadata == null) result.reject("MISSING_METADATA", "META-INF/neoforge.mods.toml", "Missing NeoForge metadata");
            else {
                try { result.metadata = Metadata.parse(read(zip, metadata, MAX_METADATA_BYTES)); }
                catch (IllegalArgumentException error) { result.reject("MALFORMED_METADATA", metadata.getName(), error.getMessage()); }
            }
            for (ZipEntry entry : entries) {
                if (!entry.getName().endsWith(".class")) continue;
                try {
                    byte[] bytes = read(zip, entry, MAX_CLASS_BYTES);
                    ClassInfo info = new ClassInfo();
                    new ClassReader(bytes).accept(new AuditVisitor(info), ClassReader.SKIP_FRAMES);
                    if (!entry.getName().equals(info.name + ".class")) {
                        result.reject("CLASS_PATH_MISMATCH", entry.getName(), info.name);
                    }
                    result.classes.put(info.name, info);
                } catch (IOException | RuntimeException error) {
                    result.reject("MALFORMED_CLASS", entry.getName(), error.getMessage());
                }
            }
            checkTransformations(zip, entries, result, surface);
            if (result.metadata != null) validateMetadata(result);
            Set<String> ownClasses = result.classes.keySet();
            for (ClassInfo info : result.classes.values()) {
                if (info.client) {
                    result.clientClasses.add(info.name);
                    continue;
                }
                for (String symbol : info.symbols) {
                    result.referenced.add(symbol);
                    if (surface.supports(symbol)) result.supported.add(symbol);
                    else if (surface.isUnbackedVanilla(symbol)) {
                        result.reject("UNBACKED_VANILLA_SYMBOL", symbol, "Unbacked vanilla/NeoForge signature referenced from " + info.name);
                    } else result.reject("UNSUPPORTED_SYMBOL", symbol, "Referenced from " + info.name);
                }
                for (String reference : info.ownReferences) {
                    if (ownClasses.contains(reference) && result.classes.get(reference).client) {
                        result.reject("SERVER_REFERENCES_CLIENT_CLASS", reference, "Referenced from " + info.name);
                    }
                }
            }
            result.unsupported.addAll(result.referenced);
            result.unsupported.removeAll(result.supported);
        }
        return result;
    }

    private static byte[] read(ZipFile zip, ZipEntry entry, int max) throws IOException {
        if (entry.getSize() > max) throw new IOException("Entry too large: " + entry.getName());
        try (InputStream stream = zip.getInputStream(entry)) {
            byte[] data = stream.readNBytes(max + 1);
            if (data.length > max) throw new IOException("Entry too large: " + entry.getName());
            return data;
        }
    }

    private static void validateMetadata(JarReport result) {
        Metadata meta = result.metadata;
        if (!"javafml".equals(meta.root.get("modLoader"))) {
            result.reject("UNSUPPORTED_MOD_LOADER", "modLoader", String.valueOf(meta.root.get("modLoader")));
        }
        validateVersion(result, "loaderVersion", meta.root.get("loaderVersion"), "4.0.39", "INVALID_LOADER_VERSION");
        if (meta.mods.isEmpty()) result.reject("MISSING_MOD", "[[mods]]", "No mod entries");
        Set<String> ids = new HashSet<>();
        if (meta.root.containsKey("clientSideOnly") && !(meta.root.get("clientSideOnly") instanceof Boolean)) {
            result.reject("INVALID_CLIENT_SIDE_ONLY", "clientSideOnly", "Expected boolean");
        }
        for (Map<String, Object> mod : meta.mods) {
            String id = string(mod, "modId");
            if (id == null || !id.matches("[a-z][a-z0-9_]{1,63}")) {
                result.reject("INVALID_MOD_ID", String.valueOf(id), "Invalid or missing modId");
                continue;
            }
            if (!ids.add(id)) result.reject("DUPLICATE_MOD_ID", id, "Duplicate [[mods]]");
            if (string(mod, "version") == null || string(mod, "version").isBlank()) {
                result.reject("MISSING_MOD_VERSION", id, "Missing version");
            }
            if (string(mod, "displayName") == null || string(mod, "displayName").isBlank()) {
                result.reject("MISSING_DISPLAY_NAME", id, "Missing displayName");
            }
            result.mods.put(id, string(mod, "version"));
            if (mod.containsKey("clientSideOnly") && !(mod.get("clientSideOnly") instanceof Boolean)) {
                result.reject("INVALID_CLIENT_SIDE_ONLY", id + ".clientSideOnly", "Expected boolean");
            }
            if (Boolean.TRUE.equals(mod.get("clientSideOnly"))) result.clientSideOnly = true;
        }
        if (Boolean.TRUE.equals(meta.root.get("clientSideOnly"))) result.clientSideOnly = true;
        if (result.clientSideOnly) result.reject("CLIENT_ONLY_MOD", result.path, "Mod declares clientSideOnly=true");
        for (var entry : meta.dependencies.entrySet()) {
            String owner = entry.getKey();
            if (!ids.contains(owner)) result.reject("UNKNOWN_DEPENDENCY_OWNER", owner, "No matching [[mods]]");
            for (Map<String, Object> dep : entry.getValue()) {
                String id = string(dep, "modId");
                String range = string(dep, "versionRange");
                Object mandatory = dep.get("mandatory");
                String type = string(dep, "type");
                if ((mandatory != null && !(mandatory instanceof Boolean))
                    || (dep.containsKey("type") && type == null)
                    || (type != null && !Set.of("required", "optional", "incompatible", "discouraged").contains(type))) {
                    result.reject("INVALID_DEPENDENCY", owner, "Invalid mandatory/type value for " + id);
                    continue;
                }
                boolean required = Boolean.TRUE.equals(mandatory) || "required".equals(type);
                if (mandatory == null && type == null) required = true;
                if (mandatory != null && type != null && Boolean.TRUE.equals(mandatory) != "required".equals(type)) {
                    result.reject("INVALID_DEPENDENCY", owner, "Contradictory mandatory/type for " + id);
                    continue;
                }
                if (type != null && (type.equals("incompatible") || type.equals("discouraged"))) {
                    result.reject("UNSUPPORTED_DEPENDENCY_TYPE", id, "S0 does not implement dependency type " + type);
                    continue;
                }
                if (id == null || range == null) {
                    result.reject("INVALID_DEPENDENCY", owner, "Missing modId or versionRange");
                    continue;
                }
                String side = string(dep, "side");
                if (side == null && !dep.containsKey("side")) side = "BOTH";
                if (side == null || !Set.of("BOTH", "CLIENT", "SERVER").contains(side.toUpperCase(java.util.Locale.ROOT))) {
                    result.reject("INVALID_DEPENDENCY", owner, "Invalid side for " + id);
                    continue;
                }
                result.dependencies.add(new Dependency(owner, id, range, required, side));
                if (required && !side.equalsIgnoreCase("CLIENT") && (id.equals("neoforge") || id.equals("minecraft"))) {
                    validateVersion(result, id, range, id.equals("neoforge") ? "21.1.172" : "1.21.1", "INCOMPATIBLE_DEPENDENCY");
                }
            }
        }
        for (ClassInfo info : result.classes.values()) {
            if (info.modId != null && !ids.contains(info.modId)) {
                result.reject("MOD_ANNOTATION_MISMATCH", info.name, "@Mod(" + info.modId + ") missing from TOML");
            }
            if (info.subscriber) {
                if (!Set.of("GAME", "MOD").contains(info.subscriberBus)) {
                    result.reject("INVALID_SUBSCRIBER_BUS", info.name, info.subscriberBus);
                }
                if (!info.subscriberModId.isEmpty() && !ids.contains(info.subscriberModId)) {
                    result.reject("UNKNOWN_SUBSCRIBER_MOD", info.name, info.subscriberModId);
                } else if (info.subscriberModId.isEmpty() && ids.size() != 1) {
                    result.reject("AMBIGUOUS_SUBSCRIBER_MOD", info.name, "Specify modid for multi-mod JAR");
                }
            }
        }
        for (String id : ids) {
            if (result.classes.values().stream().noneMatch(c -> id.equals(c.modId))) {
                result.reject("MISSING_MOD_ANNOTATION", id, "No @Mod class");
            }
        }
    }

    private static String string(Map<String, Object> properties, String key) {
        Object value = properties.get(key);
        return value instanceof String text ? text : null;
    }

    private static void validateVersion(JarReport report, String label, Object range, String current, String code) {
        if (!(range instanceof String text) || !VersionRange.valid(text)) {
            report.reject(code, label, "Invalid range " + range);
        } else if (!VersionRange.contains(text, current)) {
            report.reject(code, label, current + " outside " + text);
        }
    }

    private static void checkInterModDependencies(List<JarReport> reports) {
        Map<String, String> installed = new HashMap<>();
        Map<String, JarReport> owners = new TreeMap<>();
        Map<String, ClassInfo> allClasses = new HashMap<>();
        for (JarReport report : reports) {
            for (var entry : report.mods.entrySet()) {
                if (installed.putIfAbsent(entry.getKey(), entry.getValue()) != null) {
                    report.reject("DUPLICATE_MOD_ID", entry.getKey(), "Already declared by another JAR");
                }
                owners.putIfAbsent(entry.getKey(), report);
            }
            for (ClassInfo info : report.classes.values()) {
                if (allClasses.putIfAbsent(info.name, info) != null) {
                    report.reject("DUPLICATE_CLASS", info.name, "Already declared by another JAR");
                }
            }
        }
        Map<String, Set<String>> edges = new TreeMap<>();
        for (JarReport report : reports) {
            for (ClassInfo info : report.classes.values()) {
                if (info.client) continue;
                for (String ref : info.ownReferences) {
                    ClassInfo external = allClasses.get(ref);
                    if (external != null && external.client) {
                        report.reject("SERVER_REFERENCES_CLIENT_CLASS", ref, "Referenced from " + info.name);
                    }
                }
            }
            for (Dependency dep : report.dependencies) {
                if (dep.id.equals("neoforge") || dep.id.equals("minecraft") || !dep.required
                    || dep.side.equalsIgnoreCase("CLIENT")) continue;
                String version = installed.get(dep.id);
                if (version == null) report.reject("MISSING_DEPENDENCY", dep.id, "Required " + dep.range);
                else {
                    try {
                        if (!VersionRange.valid(dep.range) || !VersionRange.contains(dep.range, version)) {
                            report.reject("INCOMPATIBLE_DEPENDENCY", dep.id, version + " outside " + dep.range);
                        } else {
                            edges.computeIfAbsent(dep.owner, ignored -> new TreeSet<>()).add(dep.id);
                        }
                    } catch (IllegalArgumentException error) {
                        report.reject("INCOMPATIBLE_DEPENDENCY", dep.id, error.getMessage());
                    }
                }
            }
        }
        for (String owner : installed.keySet()) {
            findDependencyCycle(owner, edges, new TreeSet<>(), new ArrayList<>(), owners);
        }
    }

    private static void findDependencyCycle(String node, Map<String, Set<String>> edges, Set<String> visited,
                                            List<String> path, Map<String, JarReport> owners) {
        if (path.contains(node)) {
            List<String> cycle = new ArrayList<>(path.subList(path.indexOf(node), path.size()));
            cycle.add(node);
            String detail = String.join(" -> ", cycle);
            for (String id : cycle) owners.get(id).reject("CYCLIC_DEPENDENCY", id, detail);
            return;
        }
        if (!visited.add(node)) return;
        path.add(node);
        for (String next : edges.getOrDefault(node, Set.of())) {
            findDependencyCycle(next, edges, visited, path, owners);
        }
        path.remove(path.size() - 1);
    }

    private static void checkTransformations(ZipFile zip, List<? extends ZipEntry> entries,
                                             JarReport result, Surface surface) throws IOException {
        Set<String> configs = new TreeSet<>();
        Set<String> declaredTransformers = new TreeSet<>();
        Set<String> transformers = new TreeSet<>();
        if (result.metadata != null) {
            for (Map<String, Object> declaration : result.metadata.mixins) {
                String config = string(declaration, "config");
                if (config == null || config.isBlank()) result.reject("INVALID_MIXIN_DECLARATION", "[[mixins]]", "Missing config");
                else configs.add(config);
            }
            for (Map<String, Object> declaration : result.metadata.accessTransformers) {
                String file = string(declaration, "file");
                String path = file == null || file.isBlank() ? "[[accessTransformers]]" : file.trim();
                declaredTransformers.add(path);
                transformers.add(path);
            }
        }
        for (ZipEntry entry : entries) {
            String name = entry.getName().toLowerCase(Locale.ROOT);
            if (name.startsWith("meta-inf/") && name.endsWith(".cfg")
                    && name.substring(name.lastIndexOf('/') + 1).contains("accesstransformer")) {
                transformers.add(entry.getName());
            }
        }
        ZipEntry manifestEntry = zip.getEntry("META-INF/MANIFEST.MF");
        if (manifestEntry != null) {
            Manifest manifest = new Manifest(new ByteArrayInputStream(read(zip, manifestEntry, MAX_METADATA_BYTES)));
            String value = manifest.getMainAttributes().getValue("MixinConfigs");
            if (value != null) for (String config : value.split(",")) if (!config.isBlank()) configs.add(config.trim());
            manifestTransformers(zip, manifest.getMainAttributes(), transformers);
            for (Attributes section : manifest.getEntries().values()) manifestTransformers(zip, section, transformers);
        }
        for (String transformer : transformers) {
            if (!declaredTransformers.contains(transformer)) {
                result.reject("UNSUPPORTED_ACCESS_TRANSFORMER", transformer,
                    "Undeclared or manifest-only access transformer is unsupported");
                continue;
            }
            if (transformer.startsWith("/") || transformer.contains("..") || !transformer.endsWith(".cfg")) {
                result.reject("UNSUPPORTED_ACCESS_TRANSFORMER", transformer, "Invalid access transformer path");
                continue;
            }
            ZipEntry atEntry = zip.getEntry(transformer);
            if (atEntry == null) {
                result.reject("UNSUPPORTED_ACCESS_TRANSFORMER", transformer, "Declared access transformer not in JAR");
                continue;
            }
            try {
                String text = new String(read(zip, atEntry, MAX_METADATA_BYTES), StandardCharsets.UTF_8);
                List<S1AccessTransformer.Rule> parsed = S1AccessTransformer.parseConfig(text);
                if (parsed.isEmpty()) {
                    result.reject("UNSUPPORTED_ACCESS_TRANSFORMER", transformer, "Empty access transformer config");
                    continue;
                }
                String failure = validateAccessTransformerRules(parsed, result, surface);
                if (failure != null) {
                    result.reject("UNSUPPORTED_ACCESS_TRANSFORMER", transformer, failure);
                } else {
                    result.accessTransformerRules.addAll(parsed);
                }
            } catch (IllegalArgumentException error) {
                result.reject("UNSUPPORTED_ACCESS_TRANSFORMER", transformer, error.getMessage());
            }
        }
        for (ClassInfo info : result.classes.values()) {
            for (String injection : info.injections) {
                if (REJECTED_INJECTIONS.contains(injection)) {
                    result.reject("UNSUPPORTED_MIXIN_INJECTION", info.name + " @" + injection, "Unsupported S0 injection");
                }
            }
            for (String at : info.atValues) {
                if (!Set.of("HEAD", "RETURN", "TAIL").contains(at)) {
                    result.reject("UNSUPPORTED_MIXIN_AT", info.name + " @At(" + at + ")", "Unsupported injection point");
                }
            }
        }
        for (String config : configs) {
            if (config.startsWith("/") || config.contains("..") || !config.endsWith(".json")) {
                result.reject("INVALID_MIXIN_CONFIG", config, "Unsafe config path");
                continue;
            }
            ZipEntry entry = zip.getEntry(config);
            if (entry == null) {
                result.reject("MISSING_MIXIN_CONFIG", config, "Declared mixin config not in JAR");
                continue;
            }
            try {
                Map<String, Object> doc = Json.object(Json.parse(new String(read(zip, entry, MAX_METADATA_BYTES), StandardCharsets.UTF_8)));
                String pkg = doc.get("package") instanceof String value ? value : "";
                List<String> serverMixins = new ArrayList<>();
                boolean hasMissingClass = false;
                for (String section : List.of("mixins", "server", "client")) {
                    Object classes = doc.get(section);
                    if (classes == null) continue;
                    for (Object element : Json.array(classes)) {
                        if (!(element instanceof String name)) throw new IllegalArgumentException("Invalid mixin class");
                        String internal = (pkg.isBlank() ? name : pkg + "." + name).replace('.', '/');
                        if (!result.classes.containsKey(internal)) {
                            result.reject("MISSING_MIXIN_CLASS", internal, "Referenced by " + config);
                            hasMissingClass = true;
                        } else if (!"client".equals(section)) {
                            serverMixins.add(internal);
                        }
                    }
                }
                List<S1MixinRuntime.Plan> admitted = new ArrayList<>();
                String unsupportedReason = validateS1MixinConfig(serverMixins, hasMissingClass, result, admitted);
                if (unsupportedReason != null) {
                    result.reject("UNSUPPORTED_MIXIN_CONFIG", config, unsupportedReason);
                } else {
                    result.mixinPlans.addAll(admitted);
                }
            } catch (IllegalArgumentException error) {
                result.reject("INVALID_MIXIN_CONFIG", config, error.getMessage());
            }
        }
    }

    private static String validateS1MixinConfig(List<String> serverMixins, boolean hasMissingClass,
                                                JarReport result, List<S1MixinRuntime.Plan> outPlans) {
        if (hasMissingClass) return "Mixin config references missing class";
        if (serverMixins.isEmpty()) return "No S1-Mixin server/common classes declared";
        for (String internal : serverMixins) {
            ClassInfo info = result.classes.get(internal);
            if (info == null) return "Missing mixin class " + internal;
            for (String injection : info.injections) {
                if (REJECTED_INJECTIONS.contains(injection)) {
                    return "Unsupported injection @" + injection + " in " + internal;
                }
            }
            for (String at : info.atValues) {
                if (!ALLOWED_MIXIN_AT.contains(at)) {
                    return "Unsupported @At(" + at + ") in " + internal;
                }
            }
            if (info.mixinTargets.isEmpty()) {
                return "Mixin " + internal + " has no @Mixin target";
            }
            if (info.injectEntries.isEmpty()) {
                return "Mixin " + internal + " has no S1 @Inject(HEAD/RETURN/TAIL) methods";
            }
            for (String target : info.mixinTargets) {
                ClassInfo ownTarget = result.classes.get(target);
                for (InjectEntry inj : info.injectEntries) {
                    if (inj.targetMethods().isEmpty() || inj.atPoints().isEmpty()) {
                        return "Incomplete @Inject on " + internal + "#" + inj.injectorMethod();
                    }
                    for (String method : inj.targetMethods()) {
                        String key = target + "#" + method;
                        boolean supportedFacade = S1_MIXIN_HOOKS.contains(key);
                        boolean supportedOwnMod = ownTarget != null && ownTarget.declaredMethods.contains(method);
                        if (!supportedFacade && !supportedOwnMod) {
                            return "Mixin target " + key + " is not in S1-Mixin hookable surface";
                        }
                        for (String at : inj.atPoints()) {
                            if (!ALLOWED_MIXIN_AT.contains(at)) {
                                return "Unsupported @At(" + at + ") in " + internal;
                            }
                            outPlans.add(new S1MixinRuntime.Plan(
                                target, method, at, internal, inj.injectorMethod(), inj.injectorDesc(), inj.cancellable()));
                        }
                    }
                }
            }
        }
        return null;
    }

    private static String validateAccessTransformerRules(List<S1AccessTransformer.Rule> rules,
                                                         JarReport result, Surface surface) {
        for (S1AccessTransformer.Rule rule : rules) {
            String target = rule.targetInternal();
            ClassInfo ownTarget = result.classes.get(target);
            if (ownTarget != null) {
                boolean ok = rule.isMethod()
                    ? ownTarget.declaredMethodDescs.contains(rule.memberName() + rule.memberDesc())
                    : ownTarget.declaredFields.contains(rule.memberName());
                if (!ok) {
                    return "AT target member not found in mod class " + target + "#" + rule.memberName()
                        + (rule.isMethod() ? rule.memberDesc() : "");
                }
                continue;
            }
            boolean supportedFacade = rule.isMethod()
                ? surface.supports(target + "#" + rule.memberName() + rule.memberDesc())
                : surface.supportsFieldName(target, rule.memberName());
            if (!supportedFacade) {
                return "AT target " + target + "#" + rule.memberName()
                    + (rule.isMethod() ? rule.memberDesc() : "") + " is not in NF-10 supported surface";
            }
        }
        return null;
    }

    private static void manifestTransformers(ZipFile zip, Attributes attributes, Set<String> transformers) {
        attributes.forEach((key, value) -> {
            String name = key.toString().toLowerCase(Locale.ROOT).replace("-", "");
            if (!Set.of("accesstransformer", "accesstransformers", "fmlat").contains(name)) return;
            String files = value.toString().trim();
            if (files.matches("[,\\s]*")) transformers.add("META-INF/MANIFEST.MF#" + name);
            for (String file : files.split("fmlat".equals(name) ? "[,\\s]+" : ",")) {
                String path = file.trim();
                if (path.isEmpty()) continue;
                String metaInfPath = "META-INF/" + path;
                transformers.add(!path.contains("/") && zip.getEntry(metaInfPath) != null ? metaInfPath : path);
            }
        });
    }

    private record Dependency(String owner, String id, String range, boolean required, String side) { }
    private record Reason(String code, String symbol, String detail) implements Comparable<Reason> {
        @Override public int compareTo(Reason other) {
            int byCode = code.compareTo(other.code);
            if (byCode != 0) return byCode;
            int bySymbol = symbol.compareTo(other.symbol);
            return bySymbol != 0 ? bySymbol : detail.compareTo(other.detail);
        }
        Map<String, String> asMap() { return Map.of("code", code, "symbol", symbol, "detail", detail); }
    }

    private static final class JarReport {
        final String path;
        final Map<String, ClassInfo> classes = new TreeMap<>();
        final Map<String, String> mods = new TreeMap<>();
        final List<Dependency> dependencies = new ArrayList<>();
        final TreeSet<String> referenced = new TreeSet<>();
        final TreeSet<String> supported = new TreeSet<>();
        final TreeSet<String> unsupported = new TreeSet<>();
        final TreeSet<String> clientClasses = new TreeSet<>();
        final TreeSet<Reason> reasons = new TreeSet<>();
        final List<S1MixinRuntime.Plan> mixinPlans = new ArrayList<>();
        final List<S1AccessTransformer.Rule> accessTransformerRules = new ArrayList<>();
        Metadata metadata;
        boolean clientSideOnly;
        JarReport(String path) { this.path = path; }
        void reject(String code, String symbol, String detail) { reasons.add(new Reason(code, symbol, detail)); }
        String status() { return reasons.isEmpty() ? "COMPATIBLE" : "REJECTED"; }
        Map<String, Object> report() {
            Map<String, Object> item = new LinkedHashMap<>();
            item.put("jar", path);
            item.put("status", status());
            item.put("modIds", mods.keySet());
            item.put("clientSideOnly", clientSideOnly);
            item.put("clientClasses", clientClasses);
            item.put("coverage", Map.of("supported", supported.size(), "total", referenced.size(),
                "unsupported", unsupported.size(), "percent", referenced.isEmpty() ? 100 : 100.0 * supported.size() / referenced.size()));
            item.put("supportedSymbols", supported);
            item.put("unsupportedSymbols", unsupported);
            item.put("annotations", classes.values().stream().filter(info -> !info.annotations.isEmpty()).map(info -> {
                Map<String, Object> entry = new LinkedHashMap<>();
                entry.put("class", info.name);
                entry.put("annotations", info.annotations);
                if (info.modId != null) entry.put("modId", info.modId);
                if (info.subscriber) {
                    entry.put("eventBusSubscriber", Map.of("bus", info.subscriberBus, "dist", info.subscriberDist));
                }
                return entry;
            }).toList());
            item.put("unsupportedMixins", reasons.stream().filter(r -> r.code.contains("MIXIN")).map(Reason::asMap).toList());
            item.put("unsupportedAccessTransformers", reasons.stream().filter(r -> r.code.contains("ACCESS_TRANSFORMER")).map(Reason::asMap).toList());
            item.put("reasons", reasons.stream().map(Reason::asMap).toList());
            return item;
        }
    }

    private record InjectEntry(String injectorMethod, String injectorDesc,
                               List<String> targetMethods, List<String> atPoints, boolean cancellable) { }

    private static final class ClassInfo {
        String name;
        String modId;
        final Set<String> modDist = new TreeSet<>();
        boolean modDistExplicit;
        boolean client;
        boolean onlyInClient;
        boolean subscriber;
        String subscriberModId = "";
        String subscriberBus = "GAME";
        final Set<String> subscriberDist = new TreeSet<>();
        final Set<String> symbols = new TreeSet<>();
        final Set<String> ownReferences = new TreeSet<>();
        final Set<String> injections = new TreeSet<>();
        final Set<String> atValues = new TreeSet<>();
        final Set<String> annotations = new TreeSet<>();
        final Set<String> mixinTargets = new TreeSet<>();
        final Set<String> declaredMethods = new TreeSet<>();
        final Set<String> declaredMethodDescs = new TreeSet<>();
        final Set<String> declaredFields = new TreeSet<>();
        final List<InjectEntry> injectEntries = new ArrayList<>();
        void ref(String owner) {
            if (owner == null) return;
            if (owner.startsWith("[")) {
                descriptor(owner);
                return;
            }
            if (auditedClass(owner)) symbols.add(owner);
            else ownReferences.add(owner);
        }
        void member(String owner, String name, String desc, boolean method) {
            ref(owner);
            if (auditedClass(owner)) {
                symbols.add(owner + "#" + name + (method ? desc : ":" + desc));
            }
            descriptor(desc);
        }
        void descriptor(String desc) {
            if (desc == null) return;
            try { type(Type.getType(desc)); }
            catch (IllegalArgumentException ignored) { /* A generic signature is handled separately. */ }
        }
        void type(Type value) {
            switch (value.getSort()) {
                case Type.ARRAY -> type(value.getElementType());
                case Type.OBJECT -> ref(value.getInternalName());
                case Type.METHOD -> {
                    for (Type arg : value.getArgumentTypes()) type(arg);
                    type(value.getReturnType());
                }
                default -> { }
            }
        }
        void constant(Object value) {
            if (value instanceof Type type) type(type);
            if (value instanceof Handle handle) member(handle.getOwner(), handle.getName(), handle.getDesc(),
                handle.getTag() != Opcodes.H_GETFIELD && handle.getTag() != Opcodes.H_GETSTATIC
                    && handle.getTag() != Opcodes.H_PUTFIELD && handle.getTag() != Opcodes.H_PUTSTATIC);
            if (value instanceof ConstantDynamic dynamic) {
                descriptor(dynamic.getDescriptor());
                constant(dynamic.getBootstrapMethod());
                for (int i = 0; i < dynamic.getBootstrapMethodArgumentCount(); i++) constant(dynamic.getBootstrapMethodArgument(i));
            }
        }
    }

    private static final class AuditVisitor extends ClassVisitor {
        final ClassInfo info;
        AuditVisitor(ClassInfo info) { super(Opcodes.ASM9); this.info = info; }
        @Override public void visit(int version, int access, String name, String signature, String parent, String[] interfaces) {
            info.name = name;
            info.ref(parent);
            if (interfaces != null) for (String iface : interfaces) info.ref(iface);
            signature(signature);
        }
        void signature(String signature) {
            if (signature == null) return;
            class SignatureAudit extends org.objectweb.asm.signature.SignatureVisitor {
                private String owner;
                SignatureAudit() { super(Opcodes.ASM9); }
                @Override public void visitClassType(String name) {
                    owner = name;
                    info.ref(owner);
                }
                @Override public void visitInnerClassType(String name) {
                    owner += "$" + name;
                    info.ref(owner);
                }
                @Override public org.objectweb.asm.signature.SignatureVisitor visitTypeArgument(char wildcard) {
                    return new SignatureAudit();
                }
            }
            try {
                new org.objectweb.asm.signature.SignatureReader(signature).accept(new SignatureAudit());
            } catch (IllegalArgumentException ignored) { /* Malformed generics cannot confer support. */ }
        }
        AnnotationVisitor annotation(String desc) { return annotation(desc, false); }
        AnnotationVisitor annotation(String desc, boolean classLevel) {
            info.descriptor(desc);
            if (desc.contains("/spongepowered/asm/mixin/")) {
                String simple = desc.substring(desc.lastIndexOf('/') + 1, desc.length() - 1);
                info.injections.add(simple);
            }
            return new AnnotationVisitor(Opcodes.ASM9) {
                @Override public void visit(String key, Object value) {
                    info.constant(value);
                    if (MOD.equals(desc) && "value".equals(key) && value instanceof String id) info.modId = id;
                    if (SUBSCRIBER.equals(desc) && "modid".equals(key) && value instanceof String id) info.subscriberModId = id;
                    if (desc.endsWith("/At;") && "value".equals(key) && value instanceof String at) info.atValues.add(at);
                    if (MIXIN_ANNO.equals(desc) && "value".equals(key) && value instanceof Type t && t.getSort() == Type.OBJECT) {
                        info.mixinTargets.add(t.getInternalName());
                    }
                    if (MIXIN_ANNO.equals(desc) && "targets".equals(key) && value instanceof String targetName && !targetName.isBlank()) {
                        info.mixinTargets.add(targetName.trim().replace('.', '/'));
                    }
                }
                @Override public void visitEnum(String key, String enumDesc, String value) {
                    info.descriptor(enumDesc);
                    if (SUBSCRIBER.equals(desc) && "value".equals(key) && enumDesc.endsWith("/Dist;")) info.subscriberDist.add(value);
                    if (MOD.equals(desc) && "dist".equals(key) && enumDesc.endsWith("/Dist;")) info.modDist.add(value);
                    if (SUBSCRIBER.equals(desc) && enumDesc.endsWith("/EventBusSubscriber$Bus;")) info.subscriberBus = value;
                    if (classLevel && ONLY_IN.equals(desc) && "CLIENT".equals(value)) info.onlyInClient = true;
                }
                @Override public AnnotationVisitor visitArray(String key) {
                    if (MOD.equals(desc) && "dist".equals(key)) info.modDistExplicit = true;
                    return new AnnotationVisitor(Opcodes.ASM9) {
                        @Override public void visit(String ignored, Object value) {
                            info.constant(value);
                            if (MIXIN_ANNO.equals(desc) && "value".equals(key) && value instanceof Type t && t.getSort() == Type.OBJECT) {
                                info.mixinTargets.add(t.getInternalName());
                            }
                            if (MIXIN_ANNO.equals(desc) && "targets".equals(key) && value instanceof String targetName && !targetName.isBlank()) {
                                info.mixinTargets.add(targetName.trim().replace('.', '/'));
                            }
                        }
                        @Override public AnnotationVisitor visitAnnotation(String ignored, String nested) {
                            return annotation(nested);
                        }
                        @Override public AnnotationVisitor visitArray(String ignored) { return this; }
                        @Override public void visitEnum(String ignored, String enumDesc, String value) {
                            info.descriptor(enumDesc);
                            if (SUBSCRIBER.equals(desc) && "value".equals(key) && enumDesc.endsWith("/Dist;")) {
                                info.subscriberDist.add(value);
                            }
                            if (MOD.equals(desc) && "dist".equals(key) && enumDesc.endsWith("/Dist;")) {
                                info.modDist.add(value);
                            }
                        }
                    };
                }
                @Override public AnnotationVisitor visitAnnotation(String key, String nested) { return annotation(nested); }
            };
        }
        @Override public AnnotationVisitor visitAnnotation(String desc, boolean visible) {
            if (SUBSCRIBER.equals(desc)) info.subscriber = true;
            if (MOD.equals(desc) || SUBSCRIBER.equals(desc) || ONLY_IN.equals(desc) || desc.contains("/spongepowered/asm/mixin/")) {
                info.annotations.add(desc.substring(1, desc.length() - 1));
            }
            return annotation(desc, true);
        }
        @Override public void visitEnd() {
            info.client = info.onlyInClient
                || (info.subscriber && info.subscriberDist.contains("CLIENT")
                    && !info.subscriberDist.contains("DEDICATED_SERVER"))
                || (info.modId != null && info.modDistExplicit && !info.modDist.contains("DEDICATED_SERVER"));
        }
        @Override public FieldVisitor visitField(int access, String name, String desc, String signature, Object value) {
            info.declaredFields.add(name);
            info.descriptor(desc);
            signature(signature);
            info.constant(value);
            return new FieldVisitor(Opcodes.ASM9) {
                @Override public AnnotationVisitor visitAnnotation(String desc, boolean visible) { return annotation(desc); }
            };
        }
        @Override public MethodVisitor visitMethod(int access, String name, String desc, String signature, String[] exceptions) {
            info.declaredMethods.add(name);
            info.declaredMethodDescs.add(name + desc);
            info.descriptor(desc);
            signature(signature);
            if (exceptions != null) for (String exception : exceptions) info.ref(exception);
            return new MethodVisitor(Opcodes.ASM9) {
                @Override public AnnotationVisitor visitAnnotation(String annoDesc, boolean visible) {
                    if (INJECT_ANNO.equals(annoDesc)) {
                        return injectAnnotation(name, desc);
                    }
                    return annotation(annoDesc);
                }
                @Override public AnnotationVisitor visitParameterAnnotation(int parameter, String desc, boolean visible) { return annotation(desc); }
                @Override public void visitTypeInsn(int opcode, String type) { info.ref(type); }
                @Override public void visitFieldInsn(int opcode, String owner, String name, String desc) { info.member(owner, name, desc, false); }
                @Override public void visitMethodInsn(int opcode, String owner, String name, String desc, boolean itf) { info.member(owner, name, desc, true); }
                @Override public void visitInvokeDynamicInsn(String name, String desc, Handle bootstrap, Object... args) {
                    info.descriptor(desc);
                    info.constant(bootstrap);
                    for (Object arg : args) info.constant(arg);
                }
                @Override public void visitLdcInsn(Object value) { info.constant(value); }
                @Override public void visitMultiANewArrayInsn(String desc, int dims) { info.descriptor(desc); }
                @Override public void visitTryCatchBlock(Label start, Label end, Label handler, String type) { info.ref(type); }
                @Override public void visitLocalVariable(String name, String desc, String signature, Label start, Label end, int index) {
                    info.descriptor(desc);
                    signature(signature);
                }
                @Override public AnnotationVisitor visitInsnAnnotation(int ref, org.objectweb.asm.TypePath path, String desc, boolean visible) {
                    return annotation(desc);
                }
            };
        }
        private AnnotationVisitor injectAnnotation(String injectorMethod, String injectorDesc) {
            info.descriptor(INJECT_ANNO);
            info.injections.add("Inject");
            List<String> targetMethods = new ArrayList<>();
            List<String> atPoints = new ArrayList<>();
            boolean[] cancellable = new boolean[1];
            return new AnnotationVisitor(Opcodes.ASM9) {
                @Override public void visit(String key, Object value) {
                    info.constant(value);
                    if ("method".equals(key) && value instanceof String m) targetMethods.add(stripDesc(m));
                    if ("cancellable".equals(key) && value instanceof Boolean b) cancellable[0] = b;
                }
                @Override public AnnotationVisitor visitAnnotation(String key, String nested) {
                    return captureAt(nested, atPoints);
                }
                @Override public AnnotationVisitor visitArray(String key) {
                    return new AnnotationVisitor(Opcodes.ASM9) {
                        @Override public void visit(String ignored, Object value) {
                            info.constant(value);
                            if ("method".equals(key) && value instanceof String m) targetMethods.add(stripDesc(m));
                        }
                        @Override public AnnotationVisitor visitAnnotation(String ignored, String nested) {
                            return captureAt(nested, atPoints);
                        }
                    };
                }
                @Override public void visitEnd() {
                    info.injectEntries.add(new InjectEntry(injectorMethod, injectorDesc,
                        List.copyOf(targetMethods), List.copyOf(atPoints), cancellable[0]));
                }
            };
        }
        private AnnotationVisitor captureAt(String nested, List<String> atPoints) {
            AnnotationVisitor delegate = annotation(nested);
            if (!nested.endsWith("/At;")) return delegate;
            return new AnnotationVisitor(Opcodes.ASM9, delegate) {
                @Override public void visit(String key, Object value) {
                    super.visit(key, value);
                    if ("value".equals(key) && value instanceof String at) atPoints.add(at);
                }
            };
        }
        private static String stripDesc(String raw) {
            int paren = raw.indexOf('(');
            return paren >= 0 ? raw.substring(0, paren) : raw;
        }
    }

    public static final class Surface {
        private final Map<String, Set<String>> methods = new TreeMap<>();
        private final Map<String, Set<String>> fields = new TreeMap<>();
        private final Map<String, Set<String>> unbackedMethods = new TreeMap<>();
        private final Map<String, Set<String>> unbackedFields = new TreeMap<>();
        private final Map<String, String> superClasses = new TreeMap<>();
        private final Map<String, Set<String>> interfaces = new TreeMap<>();
        static Surface read(Path path) throws IOException {
            return parse(Files.readString(path, StandardCharsets.UTF_8));
        }
        public static Surface readFromResource() throws IOException {
            try (InputStream stream = ShimCheck.class.getResourceAsStream("shim-surface.json")) {
                if (stream == null) throw new IOException("Bundled NeoForge shim-surface.json missing");
                return parse(new String(stream.readAllBytes(), StandardCharsets.UTF_8));
            }
        }
        private static Surface parse(String json) throws IOException {
            Map<String, Object> data;
            try { data = Json.object(Json.parse(json)); }
            catch (IllegalArgumentException error) { throw new IOException("Invalid surface: " + error.getMessage(), error); }
            Surface surface = new Surface();
            Object schema = data.get("schema");
            if (!"megu-neoforge-s0".equals(schema) && !"megu-neoforge-generated-v1".equals(schema)) {
                throw new IOException("Unsupported surface schema");
            }
            Map<String, Object> classes = Json.object(data.get("classes"));
            for (var entry : classes.entrySet()) {
                Map<String, Object> members = Json.object(entry.getValue());
                String backing = members.get("backing") instanceof String text ? text : "backed_core";
                boolean validOwner = auditedClass(entry.getKey())
                    || ("bytecode_verified_pure".equals(backing) && runtimeStdlibClass(entry.getKey()))
                    || ("signature_only_unbacked".equals(backing) && runtimeStdlibClass(entry.getKey()));
                if (!validOwner || internalBridge(entry.getKey())) {
                    throw new IOException("Invalid surface class: " + entry.getKey());
                }
                if (!"backed_core".equals(backing)
                    && !"generated_pure".equals(backing)
                    && !"bytecode_verified_pure".equals(backing)
                    && !"generated_delegating".equals(backing)
                    && !"signature_only_unbacked".equals(backing)) {
                    throw new IOException("Invalid surface backing for " + entry.getKey() + ": " + backing);
                }
                if (members.get("super") instanceof String superName && !superName.isEmpty()) {
                    surface.superClasses.put(entry.getKey(), superName);
                }
                if (members.containsKey("interfaces")) {
                    surface.interfaces.put(entry.getKey(), parseMembers(members, "interfaces"));
                }
                Set<String> parsedMethods = parseMembers(members, "methods");
                Set<String> parsedFields = parseMembers(members, "fields");
                if ("signature_only_unbacked".equals(backing)) {
                    surface.unbackedMethods.put(entry.getKey(), parsedMethods);
                    surface.unbackedFields.put(entry.getKey(), parsedFields);
                } else {
                    surface.methods.put(entry.getKey(), parsedMethods);
                    surface.fields.put(entry.getKey(), parsedFields);
                }
            }
            return surface;
        }
        private static Set<String> parseMembers(Map<String, Object> members, String key) {
            Set<String> result = new TreeSet<>();
            for (Object member : Json.array(members.getOrDefault(key, List.of()))) {
                if (!(member instanceof String text) || text.isEmpty() || text.contains("*")) {
                    throw new IllegalArgumentException("Invalid surface " + key + " entry");
                }
                if (!result.add(text)) throw new IllegalArgumentException("Duplicate surface member " + text);
            }
            return result;
        }
        boolean supports(String symbol) {
            int separator = symbol.indexOf('#');
            if (separator < 0) return methods.containsKey(symbol);
            String owner = symbol.substring(0, separator);
            String member = symbol.substring(separator + 1);
            int fieldSep = member.indexOf(':');
            return fieldSep >= 0 ? fields.getOrDefault(owner, Set.of()).contains(member)
                : methods.getOrDefault(owner, Set.of()).contains(member);
        }
        boolean isUnbackedVanilla(String symbol) {
            int separator = symbol.indexOf('#');
            if (separator < 0) return unbackedMethods.containsKey(symbol);
            String owner = symbol.substring(0, separator);
            String member = symbol.substring(separator + 1);
            int fieldSep = member.indexOf(':');
            return fieldSep >= 0 ? unbackedFields.getOrDefault(owner, Set.of()).contains(member)
                : unbackedMethods.getOrDefault(owner, Set.of()).contains(member);
        }
        boolean supportsFieldName(String owner, String fieldName) {
            String prefix = fieldName + ":";
            return fields.getOrDefault(owner, Set.of()).stream().anyMatch(f -> f.startsWith(prefix));
        }
        String superClassOf(String owner) {
            return superClasses.get(owner);
        }
        Set<String> interfacesOf(String owner) {
            return interfaces.getOrDefault(owner, Set.of());
        }
    }

    /** Strict subset of TOML sufficient for the FML metadata contract. Rejects malformed syntax. */
    private static final class Metadata {
        final Map<String, Object> root = new LinkedHashMap<>();
        final List<Map<String, Object>> mods = new ArrayList<>();
        final Map<String, List<Map<String, Object>>> dependencies = new TreeMap<>();
        final List<Map<String, Object>> mixins = new ArrayList<>();
        final List<Map<String, Object>> accessTransformers = new ArrayList<>();
        static Metadata parse(byte[] bytes) {
            Metadata meta = new Metadata();
            String source = new String(bytes, StandardCharsets.UTF_8);
            Map<String, Object> current = meta.root;
            boolean multiline = false;
            int lineNumber = 0;
            for (String line : source.split("\\R", -1)) {
                lineNumber++;
                String trimmed = line.trim();
                if (multiline) {
                    if (trimmed.contains("\"\"\"")) multiline = false;
                    continue;
                }
                if (trimmed.isEmpty() || trimmed.startsWith("#")) continue;
                if (trimmed.startsWith("[[") && trimmed.endsWith("]]")) {
                    String section = trimmed.substring(2, trimmed.length() - 2).trim();
                    current = new LinkedHashMap<>();
                    if (section.equals("mods")) meta.mods.add(current);
                    else if (section.startsWith("dependencies.")) {
                        String owner = unquoteKeySegment(section.substring(13));
                        if (owner == null || !owner.matches("[a-zA-Z0-9_]+")) {
                            throw new IllegalArgumentException("Unknown array table at line " + lineNumber + ": " + section);
                        }
                        meta.dependencies.computeIfAbsent(owner, ignored -> new ArrayList<>()).add(current);
                    } else if (section.equals("mixins")) meta.mixins.add(current);
                    else if (section.equals("accessTransformers")) meta.accessTransformers.add(current);
                    else throw new IllegalArgumentException("Unknown array table at line " + lineNumber + ": " + section);
                    continue;
                }
                if (trimmed.startsWith("[") && trimmed.endsWith("]")) {
                    // Other FML metadata sections may exist; keep parsing them for valid syntax.
                    String section = trimmed.substring(1, trimmed.length() - 1).trim();
                    if (!section.matches("[A-Za-z0-9_-]+(\\.[A-Za-z0-9_-]+)*")) {
                        throw new IllegalArgumentException("Invalid table at line " + lineNumber + ": " + section);
                    }
                    current = new LinkedHashMap<>();
                    continue;
                }
                int equals = trimmed.indexOf('=');
                if (equals <= 0) throw new IllegalArgumentException("Invalid key/value at line " + lineNumber);
                String key = trimmed.substring(0, equals).trim();
                if (!key.matches("[A-Za-z0-9_-]+")) throw new IllegalArgumentException("Invalid key at line " + lineNumber);
                String value = trimmed.substring(equals + 1).trim();
                if (value.startsWith("\"\"\"")) {
                    int close = value.indexOf("\"\"\"", 3);
                    if (close < 0) {
                        multiline = true;
                        value = "\"\"";
                    } else value = "\"" + value.substring(3, close) + "\"";
                }
                int comment = commentStart(value);
                if (comment >= 0) value = value.substring(0, comment).trim();
                if (current.putIfAbsent(key, tomlScalar(value, lineNumber)) != null) {
                    throw new IllegalArgumentException("Duplicate key at line " + lineNumber + ": " + key);
                }
            }
            if (multiline) throw new IllegalArgumentException("Unterminated multiline string");
            return meta;
        }
        private static int commentStart(String value) {
            boolean quoted = false;
            boolean escaped = false;
            for (int i = 0; i < value.length(); i++) {
                char c = value.charAt(i);
                if (c == '"' && !escaped) quoted = !quoted;
                if (c == '#' && !quoted) return i;
                escaped = c == '\\' && !escaped;
                if (c != '\\') escaped = false;
            }
            return -1;
        }
        /** A TOML key segment may be quoted: `dependencies."create"` ≡ `dependencies.create`. */
        private static String unquoteKeySegment(String segment) {
            if (segment.length() >= 2 && segment.startsWith("\"") && segment.endsWith("\"")) {
                try { return (String) Json.parse(segment); }
                catch (IllegalArgumentException | ClassCastException error) { return null; }
            }
            if (segment.length() >= 2 && segment.startsWith("'") && segment.endsWith("'")) {
                return segment.substring(1, segment.length() - 1);
            }
            return segment;
        }
        private static Object tomlScalar(String raw, int line) {
            if (raw.equals("true")) return true;
            if (raw.equals("false")) return false;
            if (raw.matches("[+-]?[0-9]+")) return raw;
            if (raw.length() >= 2 && raw.startsWith("\"") && raw.endsWith("\"")) {
                try { return Json.parse(raw); }
                catch (IllegalArgumentException error) { throw new IllegalArgumentException("Invalid string at line " + line); }
            }
            if (raw.length() >= 2 && raw.startsWith("'") && raw.endsWith("'")) return raw.substring(1, raw.length() - 1);
            if (raw.startsWith("[")) {
                try { return Json.array(Json.parse(raw)); }
                catch (IllegalArgumentException error) { throw new IllegalArgumentException("Invalid array at line " + line); }
            }
            throw new IllegalArgumentException("Unsupported TOML value at line " + line + ": " + raw);
        }
    }

    private static final class VersionRange {
        static boolean valid(String range) {
            try { contains(range, "1.0"); return true; }
            catch (IllegalArgumentException error) { return false; }
        }
        static boolean contains(String range, String version) {
            Version candidate = Version.parse(version);
            if (!range.startsWith("[") && !range.startsWith("(")) return candidate.compareTo(Version.parse(range)) == 0;
            if (range.length() < 3 || !(range.endsWith("]") || range.endsWith(")"))) throw new IllegalArgumentException("Malformed range");
            if (range.startsWith("[") && range.endsWith("]") && !range.contains(",")) {
                return candidate.compareTo(Version.parse(range.substring(1, range.length() - 1))) == 0;
            }
            String[] parts = range.substring(1, range.length() - 1).split(",", -1);
            if (parts.length != 2) throw new IllegalArgumentException("Malformed range");
            if (!parts[0].isBlank()) {
                int lower = candidate.compareTo(Version.parse(parts[0].trim()));
                if (lower < 0 || (lower == 0 && range.charAt(0) == '(')) return false;
            }
            if (!parts[1].isBlank()) {
                int upper = candidate.compareTo(Version.parse(parts[1].trim()));
                if (upper > 0 || (upper == 0 && range.endsWith(")"))) return false;
            }
            return true;
        }

        /** Maven `N(.N)*(-qualifier)?`: qualifier segments are pre-release
         * identifiers, so `21-beta` orders before the `21` release. */
        private record Version(List<Integer> numbers, List<String> qualifier) implements Comparable<Version> {
            static Version parse(String value) {
                String core = value;
                List<String> qualifier = List.of();
                int dash = value.indexOf('-');
                if (dash >= 0) {
                    core = value.substring(0, dash);
                    String tail = value.substring(dash + 1);
                    if (!tail.matches("[0-9A-Za-z]+([._-][0-9A-Za-z]+)*")) {
                        throw new IllegalArgumentException("Unsupported version " + value);
                    }
                    qualifier = Arrays.asList(tail.split("[._-]"));
                }
                if (!core.matches("[0-9]+(\\.[0-9]+)*")) throw new IllegalArgumentException("Unsupported version " + value);
                return new Version(Arrays.stream(core.split("\\.")).map(Integer::parseInt).toList(), qualifier);
            }
            @Override public int compareTo(Version other) {
                for (int i = 0; i < Math.max(numbers.size(), other.numbers.size()); i++) {
                    int cmp = Integer.compare(i < numbers.size() ? numbers.get(i) : 0,
                                              i < other.numbers.size() ? other.numbers.get(i) : 0);
                    if (cmp != 0) return cmp;
                }
                // An unqualified release outranks every pre-release of the same numeric core.
                if (qualifier.isEmpty() != other.qualifier.isEmpty()) return qualifier.isEmpty() ? 1 : -1;
                for (int i = 0; i < Math.max(qualifier.size(), other.qualifier.size()); i++) {
                    if (i >= qualifier.size()) return -1;
                    if (i >= other.qualifier.size()) return 1;
                    String a = qualifier.get(i), b = other.qualifier.get(i);
                    boolean numericA = a.chars().allMatch(Character::isDigit);
                    boolean numericB = b.chars().allMatch(Character::isDigit);
                    int cmp;
                    if (numericA && numericB) {
                        cmp = a.length() != b.length() ? Integer.compare(a.length(), b.length()) : a.compareTo(b);
                    } else if (numericA != numericB) {
                        cmp = numericA ? -1 : 1;
                    } else {
                        cmp = a.compareToIgnoreCase(b);
                    }
                    if (cmp != 0) return cmp;
                }
                return 0;
            }
        }
    }

    /** Small duplicate-key rejecting JSON parser for the surface and Mixin config files. */
    private static final class Json {
        private final String text;
        private int index;
        private Json(String text) { this.text = text; }
        static Object parse(String text) {
            Json parser = new Json(text);
            Object value = parser.value();
            parser.space();
            if (parser.index != text.length()) throw new IllegalArgumentException("Trailing JSON content");
            return value;
        }
        @SuppressWarnings("unchecked")
        static Map<String, Object> object(Object value) {
            if (!(value instanceof Map<?, ?>)) throw new IllegalArgumentException("Expected JSON object");
            return (Map<String, Object>) value;
        }
        static List<?> array(Object value) {
            if (!(value instanceof List<?> values)) throw new IllegalArgumentException("Expected JSON array");
            return values;
        }
        private void space() { while (index < text.length() && Character.isWhitespace(text.charAt(index))) index++; }
        private boolean take(char c) { space(); if (index < text.length() && text.charAt(index) == c) { index++; return true; } return false; }
        private Object value() {
            space();
            if (index >= text.length()) throw new IllegalArgumentException("Unexpected end of JSON");
            char c = text.charAt(index);
            if (c == '"') return string();
            if (take('{')) {
                Map<String, Object> map = new LinkedHashMap<>();
                if (!take('}')) do {
                    String key = string();
                    if (!take(':')) throw new IllegalArgumentException("Expected colon");
                    Object val = value();
                    if (map.putIfAbsent(key, val) != null) throw new IllegalArgumentException("Duplicate JSON key " + key);
                    if (take('}')) return map;
                    if (!take(',')) throw new IllegalArgumentException("Expected comma");
                } while (true);
                return map;
            }
            if (take('[')) {
                List<Object> array = new ArrayList<>();
                if (!take(']')) do {
                    array.add(value());
                    if (take(']')) return array;
                    if (!take(',')) throw new IllegalArgumentException("Expected comma");
                } while (true);
                return array;
            }
            for (String keyword : List.of("true", "false", "null")) if (text.startsWith(keyword, index)) {
                index += keyword.length();
                return keyword.equals("null") ? "null" : Boolean.valueOf(keyword);
            }
            int start = index;
            while (index < text.length() && "0123456789+-.eE".indexOf(text.charAt(index)) >= 0) index++;
            if (start != index) {
                try { return Double.parseDouble(text.substring(start, index)); }
                catch (NumberFormatException ignored) { }
            }
            throw new IllegalArgumentException("Invalid JSON value at offset " + index);
        }
        private String string() {
            if (!take('"')) throw new IllegalArgumentException("Expected JSON string at offset " + index);
            StringBuilder out = new StringBuilder();
            while (index < text.length()) {
                char c = text.charAt(index++);
                if (c == '"') return out.toString();
                if (c == '\\') {
                    if (index == text.length()) break;
                    char escaped = text.charAt(index++);
                    switch (escaped) {
                        case '"', '\\', '/' -> out.append(escaped);
                        case 'b' -> out.append('\b');
                        case 'f' -> out.append('\f');
                        case 'n' -> out.append('\n');
                        case 'r' -> out.append('\r');
                        case 't' -> out.append('\t');
                        case 'u' -> {
                            if (index + 4 > text.length()) throw new IllegalArgumentException("Invalid unicode escape");
                            out.append((char) Integer.parseInt(text.substring(index, index + 4), 16));
                            index += 4;
                        }
                        default -> throw new IllegalArgumentException("Invalid JSON escape");
                    }
                } else {
                    if (c < 32) throw new IllegalArgumentException("JSON control character");
                    out.append(c);
                }
            }
            throw new IllegalArgumentException("Unterminated JSON string");
        }
        static String encode(Object value) {
            if (value == null) return "null";
            if (value instanceof Boolean || value instanceof Number) return value.toString();
            if (value instanceof String text) {
                StringBuilder out = new StringBuilder("\"");
                for (char c : text.toCharArray()) {
                    switch (c) {
                        case '"' -> out.append("\\\"");
                        case '\\' -> out.append("\\\\");
                        case '\n' -> out.append("\\n");
                        case '\r' -> out.append("\\r");
                        case '\t' -> out.append("\\t");
                        default -> { if (c < 32) out.append(String.format("\\u%04x", (int) c)); else out.append(c); }
                    }
                }
                return out.append('"').toString();
            }
            if (value instanceof Map<?, ?> map) {
                List<String> entries = new ArrayList<>();
                map.entrySet().stream().sorted(Comparator.comparing(e -> String.valueOf(e.getKey())))
                    .forEach(entry -> entries.add(encode(String.valueOf(entry.getKey())) + ":" + encode(entry.getValue())));
                return "{" + String.join(",", entries) + "}";
            }
            if (value instanceof Iterable<?> iterable) {
                List<String> items = new ArrayList<>();
                for (Object item : iterable) items.add(encode(item));
                return "[" + String.join(",", items) + "]";
            }
            throw new IllegalArgumentException("Cannot encode " + value.getClass());
        }
    }
}
