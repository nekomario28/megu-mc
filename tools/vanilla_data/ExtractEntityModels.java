// Extracts every Vanilla 1.21.1 entity model layer from the running client jar.
//
// Vanilla declares every entity model in one static method,
// `net.minecraft.client.model.geom.LayerDefinitions.createRoots()`. This tool
// resolves the obfuscated class/member names through the official ProGuard
// mappings, calls `createRoots()` through reflection (without touching OpenGL
// or GLFW), and dumps the complete `MeshDefinition` tree (PartPose, CubeList,
// CubeDefinition, MaterialDefinition) as deterministic, sorted JSON.
//
// Usage:
//   java -cp <client.jar>:<libraries> ExtractEntityModels <client.txt> <out.json>

import java.io.BufferedWriter;
import java.io.IOException;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.ArrayList;
import java.util.Collections;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.TreeMap;

public final class ExtractEntityModels {
    // yarn class name -> obf class name (dots, e.g. "net.minecraft...Foo" -> "abc")
    private static final Map<String, String> classMap = new HashMap<>();
    // yarn class name -> (yarn field/method name -> obf name)
    private static final Map<String, Map<String, String>> memberMap = new HashMap<>();

    private static void readMappings(Path path) throws IOException {
        String currentClass = null;
        for (String line : Files.readAllLines(path, StandardCharsets.UTF_8)) {
            if (line.isEmpty() || line.startsWith("#")) continue;
            if (!line.startsWith("    ")) {
                int arrow = line.indexOf(" -> ");
                if (arrow < 0) continue;
                String yarn = line.substring(0, arrow).trim();
                String rest = line.substring(arrow + 4).trim();
                if (rest.endsWith(":")) rest = rest.substring(0, rest.length() - 1);
                currentClass = yarn;
                classMap.put(yarn, rest.replace('/', '.'));
                continue;
            }
            if (currentClass == null) continue;
            String body = line.trim();
            int arrow = body.indexOf(" -> ");
            if (arrow < 0) continue;
            String left = body.substring(0, arrow).trim();
            String obf = body.substring(arrow + 4).trim();
            boolean isMethod = left.contains("(");
            String yarnName;
            if (isMethod) {
                int paren = left.indexOf('(');
                String before = left.substring(0, paren).trim();
                int space = before.lastIndexOf(' ');
                yarnName = before.substring(space + 1);
            } else {
                int space = left.lastIndexOf(' ');
                yarnName = left.substring(space + 1);
            }
            memberMap.computeIfAbsent(currentClass, k -> new HashMap<>()).put(yarnName, obf);
        }
    }

    private static Class<?> cls(String yarn) throws Exception {
        String obf = classMap.get(yarn);
        if (obf == null) throw new IllegalStateException("unmapped class " + yarn);
        return Class.forName(obf, false, ExtractEntityModels.class.getClassLoader());
    }

    private static String obfMember(String yarnClass, String yarnMember) {
        Map<String, String> members = memberMap.get(yarnClass);
        String obf = members == null ? null : members.get(yarnMember);
        if (obf == null) throw new IllegalStateException("unmapped member " + yarnClass + "." + yarnMember);
        return obf;
    }

    private static Object getField(Object obj, String yarnClass, String yarnField) throws Exception {
        Class<?> c = cls(yarnClass);
        Field f = c.getDeclaredField(obfMember(yarnClass, yarnField));
        f.setAccessible(true);
        return f.get(obj);
    }

    private static Object callYarn(Object obj, String yarnClass, String yarnMethod) throws Exception {
        Class<?> c = cls(yarnClass);
        Method m = c.getDeclaredMethod(obfMember(yarnClass, yarnMethod));
        m.setAccessible(true);
        return m.invoke(obj);
    }

    private static float vecX(Object v) throws Exception {
        return v.getClass().getField("x").getFloat(v);
    }

    private static float vecY(Object v) throws Exception {
        return v.getClass().getField("y").getFloat(v);
    }

    private static float vecZ(Object v) throws Exception {
        return v.getClass().getField("z").getFloat(v);
    }

    private static String num(float v) {
        if (!Float.isFinite(v)) throw new IllegalStateException("non-finite float in model definition");
        return Float.toString(v);
    }

    private static String str(String s) {
        StringBuilder sb = new StringBuilder(s.length() + 2);
        sb.append('"');
        for (int i = 0; i < s.length(); i++) {
            char ch = s.charAt(i);
            switch (ch) {
                case '"': sb.append("\\\""); break;
                case '\\': sb.append("\\\\"); break;
                case '\n': sb.append("\\n"); break;
                case '\r': sb.append("\\r"); break;
                case '\t': sb.append("\\t"); break;
                default:
                    if (ch < 0x20) sb.append(String.format("\\u%04x", (int) ch));
                    else sb.append(ch);
            }
        }
        sb.append('"');
        return sb.toString();
    }

    private static void writeVec3(StringBuilder sb, Object vec) throws Exception {
        sb.append('[').append(num(vecX(vec))).append(',').append(num(vecY(vec))).append(',').append(num(vecZ(vec))).append(']');
    }

    private static void writePose(StringBuilder sb, Object pose) throws Exception {
        String pp = "net.minecraft.client.model.geom.PartPose";
        float x = ((Number) getField(pose, pp, "x")).floatValue();
        float y = ((Number) getField(pose, pp, "y")).floatValue();
        float z = ((Number) getField(pose, pp, "z")).floatValue();
        float xRot = ((Number) getField(pose, pp, "xRot")).floatValue();
        float yRot = ((Number) getField(pose, pp, "yRot")).floatValue();
        float zRot = ((Number) getField(pose, pp, "zRot")).floatValue();
        sb.append('[')
            .append(num(x)).append(',')
            .append(num(y)).append(',')
            .append(num(z)).append(',')
            .append(num(xRot)).append(',')
            .append(num(yRot)).append(',')
            .append(num(zRot)).append(']');
    }

    private static int visibleFacesMask(Object visibleFaces) {
        int mask = 0;
        if (visibleFaces != null) {
            for (Object d : (Set<?>) visibleFaces) {
                int ordinal = ((Enum<?>) d).ordinal();
                if (ordinal >= 0 && ordinal < 6) mask |= 1 << ordinal;
            }
        }
        return mask;
    }

    private static void writeCube(StringBuilder sb, Object cube) throws Exception {
        String cd = "net.minecraft.client.model.geom.builders.CubeDefinition";
        Object grow = getField(cube, cd, "grow");
        String gd = "net.minecraft.client.model.geom.builders.CubeDeformation";
        float gx = ((Number) getField(grow, gd, "growX")).floatValue();
        float gy = ((Number) getField(grow, gd, "growY")).floatValue();
        float gz = ((Number) getField(grow, gd, "growZ")).floatValue();
        Object texCoord = getField(cube, cd, "texCoord");
        Object texScale = getField(cube, cd, "texScale");
        String uv = "net.minecraft.client.model.geom.builders.UVPair";
        // CubeDefinition.bake truncates texCoord toward zero for the ModelPart.Cube int origin.
        int u = (int) ((Number) getField(texCoord, uv, "u")).floatValue();
        int v = (int) ((Number) getField(texCoord, uv, "v")).floatValue();
        float su = ((Number) getField(texScale, uv, "u")).floatValue();
        float sv = ((Number) getField(texScale, uv, "v")).floatValue();
        boolean mirror = ((Boolean) getField(cube, cd, "mirror")).booleanValue();
        int mask = visibleFacesMask(getField(cube, cd, "visibleFaces"));

        sb.append("{\"u\":").append(u).append(",\"v\":").append(v).append(",\"orig\":");
        writeVec3(sb, getField(cube, cd, "origin"));
        sb.append(",\"dim\":");
        writeVec3(sb, getField(cube, cd, "dimensions"));
        sb.append(",\"grow\":[").append(num(gx)).append(',').append(num(gy)).append(',').append(num(gz)).append(']');
        sb.append(",\"mirror\":").append(mirror);
        sb.append(",\"tex_scale\":[").append(num(su)).append(',').append(num(sv)).append(']');
        sb.append(",\"visible_faces\":").append(mask).append('}');
    }

    private static void writePart(StringBuilder sb, Object part) throws Exception {
        String pd = "net.minecraft.client.model.geom.builders.PartDefinition";
        Object pose = getField(part, pd, "partPose");
        List<?> cubes = (List<?>) getField(part, pd, "cubes");
        Map<?, ?> children = (Map<?, ?>) getField(part, pd, "children");

        sb.append("{\"pose\":");
        writePose(sb, pose);
        sb.append(",\"cubes\":[");
        for (int i = 0; i < cubes.size(); i++) {
            if (i > 0) sb.append(',');
            writeCube(sb, cubes.get(i));
        }
        sb.append("],\"children\":{");
        TreeMap<String, Object> sorted = new TreeMap<>();
        for (Map.Entry<?, ?> entry : children.entrySet()) {
            sorted.put((String) entry.getKey(), entry.getValue());
        }
        boolean first = true;
        for (Map.Entry<String, Object> entry : sorted.entrySet()) {
            if (!first) sb.append(',');
            first = false;
            sb.append(str(entry.getKey())).append(':');
            writePart(sb, entry.getValue());
        }
        sb.append("}}");
    }

    private static void bootstrap() throws Exception {
        // LayerDefinitions transitively initialises render types / items / blocks
        // (EnderDragonRenderer -> RenderType -> Items -> Blocks -> SoundEvents),
        // whose registry lookups require the normal game bootstrap. It touches no
        // window, GL context or asset files.
        String sc = "net.minecraft.SharedConstants";
        Class<?> scClass = Class.forName(classMap.get(sc), true, ExtractEntityModels.class.getClassLoader());
        Method detect = scClass.getDeclaredMethod(obfMember(sc, "tryDetectVersion"));
        detect.setAccessible(true);
        detect.invoke(null);

        String bs = "net.minecraft.server.Bootstrap";
        Class<?> c = Class.forName(classMap.get(bs), true, ExtractEntityModels.class.getClassLoader());
        Method m = c.getDeclaredMethod(obfMember(bs, "bootStrap"));
        m.setAccessible(true);
        m.invoke(null);
    }

    @SuppressWarnings("unchecked")
    private static Map<Object, Object> createRoots() throws Exception {
        bootstrap();
        String ld = "net.minecraft.client.model.geom.LayerDefinitions";
        Class<?> c = Class.forName(classMap.get(ld), true, ExtractEntityModels.class.getClassLoader());
        Method m = c.getDeclaredMethod(obfMember(ld, "createRoots"));
        m.setAccessible(true);
        return (Map<Object, Object>) m.invoke(null);
    }

    private static List<String> layerKeys(Map<Object, Object> roots) throws Exception {
        List<String> keys = new ArrayList<>();
        for (Object key : roots.keySet()) {
            Object model = getField(key, "net.minecraft.client.model.geom.ModelLayerLocation", "model");
            String layer = (String) getField(key, "net.minecraft.client.model.geom.ModelLayerLocation", "layer");
            keys.add(model.toString() + "#" + layer);
        }
        Collections.sort(keys);
        return keys;
    }

    private static Object findRoot(Map<Object, Object> roots, String wanted) throws Exception {
        for (Map.Entry<Object, Object> e : roots.entrySet()) {
            Object model = getField(e.getKey(), "net.minecraft.client.model.geom.ModelLayerLocation", "model");
            String layer = (String) getField(e.getKey(), "net.minecraft.client.model.geom.ModelLayerLocation", "layer");
            if ((model.toString() + "#" + layer).equals(wanted)) return e.getValue();
        }
        return null;
    }

    public static void main(String[] args) throws Exception {
        if (args.length != 2) {
            System.err.println("usage: ExtractEntityModels <client-mappings.txt> <out.json>");
            System.exit(2);
        }
        readMappings(Paths.get(args[0]));
        Map<Object, Object> roots = createRoots();
        List<String> keys = layerKeys(roots);

        String modelLoc = "net.minecraft.client.model.geom.ModelLayerLocation";
        String layerDef = "net.minecraft.client.model.geom.builders.LayerDefinition";
        String meshDef = "net.minecraft.client.model.geom.builders.MeshDefinition";
        String matDef = "net.minecraft.client.model.geom.builders.MaterialDefinition";

        StringBuilder sb = new StringBuilder(4 * 1024 * 1024);
        sb.append("{\n  \"version\": \"1.21.1\",\n  \"layers\": {\n");
        boolean firstLayer = true;
        for (String key : keys) {
            Object definition = findRoot(roots, key);
            Object mesh = getField(definition, layerDef, "mesh");
            Object material = getField(definition, layerDef, "material");
            int texW = ((Number) getField(material, matDef, "xTexSize")).intValue();
            int texH = ((Number) getField(material, matDef, "yTexSize")).intValue();
            Object root = getField(mesh, meshDef, "root");
            if (!firstLayer) sb.append(",\n");
            firstLayer = false;
            sb.append("    ").append(str(key)).append(": {\"tex_w\":").append(texW)
              .append(",\"tex_h\":").append(texH).append(",\"root\":");
            writePart(sb, root);
            sb.append('}');
        }
        sb.append("\n  }\n}\n");

        Path out = Paths.get(args[1]);
        if (out.getParent() != null) Files.createDirectories(out.getParent());
        try (BufferedWriter w = Files.newBufferedWriter(out, StandardCharsets.UTF_8)) {
            w.write(sb.toString());
        }
        System.out.println("extracted " + keys.size() + " model layers -> " + out);
    }
}
