// Pin the two per-biome `SurfaceSystem` extensions on synthetic BlockColumns.
// No server and no chunk: `erodedBadlandsExtension` and `frozenOceanExtension` are
// private methods that take the column as a parameter, so the real class runs against a
// column this probe owns and every write it makes is recorded.
//
// The game's classes sit in the unnamed package, which a compiled source in a named
// package cannot reference, so the column is a `Proxy` over `BlockColumn` (`duv`) and
// every state is held as an `Object`.
package dev.megu.tools;

import com.google.gson.*;
import java.lang.reflect.*;
import java.nio.file.*;
import java.util.*;

public final class SurfaceExtensionOracle {
 static final int MIN_Y = -64;
 static final int HEIGHT = 384;

 static Class<?> cls(String n) throws Exception { return Class.forName(n); }

 static Object field(Class<?> c, String n) throws Exception {
  Field f = c.getDeclaredField(n);
  f.setAccessible(true);
  return f.get(null);
 }

 static Object get(Object o, String n) throws Exception {
  Field f = o.getClass().getDeclaredField(n);
  f.setAccessible(true);
  return f.get(o);
 }

 static Object state(String block) throws Exception {
  Object b = field(cls("dga"), block);
  return b.getClass().getMethod("o").invoke(b);
 }

 /** Vanilla's chunk-backed column ignores writes outside its level height accessor and
  * reads air there; this one does the same so the probe's column matches `dzq$1`. */
 static final class Col {
  final Object[] cells = new Object[HEIGHT];
  final Object air;
  final Map<Integer, Object> writes = new TreeMap<>();

  Col(Object air, Object stone, Object water, int stoneTop, int waterTop) {
   this.air = air;
   for (int i = 0; i < HEIGHT; i++) {
    int y = MIN_Y + i;
    cells[i] = y <= stoneTop ? stone : (y <= waterTop ? water : air);
   }
  }

  Object blockColumn() throws Exception {
   Class<?> duv = cls("duv");
   return Proxy.newProxyInstance(duv.getClassLoader(), new Class<?>[] {duv},
       (proxy, m, args) -> {
        if (m.getName().equals("a") && args != null && args.length == 1) {
         int y = (Integer) args[0];
         return y < MIN_Y || y >= MIN_Y + HEIGHT ? air : cells[y - MIN_Y];
        }
        if (m.getName().equals("a") && args != null && args.length == 2) {
         int y = (Integer) args[0];
         if (y >= MIN_Y && y < MIN_Y + HEIGHT) {
          cells[y - MIN_Y] = args[1];
          writes.put(y, args[1]);
         }
         return null;
        }
        if (m.getName().equals("toString")) return "ProbeColumn";
        return null;
       });
  }
 }

 public static void main(String[] args) throws Exception {
  cls("ab").getMethod("a").invoke(null);
  cls("akt").getMethod("a").invoke(null);
  Object builtin = field(cls("lt"), "aA");
  Object access = cls("ka").getMethod("a", cls("jz")).invoke(null, builtin);
  Object pack = cls("ats").getMethod("b").invoke(null);
  Object manager = cls("atx").getConstructor(cls("ass"), List.class)
      .newInstance(field(cls("ass"), "b"), List.of(pack));
  access = cls("akm").getMethod("a", cls("aue"), cls("ka"), List.class)
      .invoke(null, manager, access, field(cls("akm"), "a"));
  Object settingsKey = field(cls("dzd"), "c");
  Object settingsRegKey = settingsKey.getClass().getMethod("c").invoke(settingsKey);
  Object settingsReg = access.getClass().getMethod("d", cls("akq")).invoke(access, settingsRegKey);
  Object settings = settingsReg.getClass().getMethod("f", cls("akq")).invoke(settingsReg, settingsKey);
  Object noiseReg = access.getClass().getMethod("d", cls("akq")).invoke(access, field(cls("lu"), "aP"));
  Object noiseGetter = noiseReg.getClass().getMethod("q").invoke(noiseReg);
  Object randomState = cls("dzm").getMethod("a", cls("dzd"), cls("jn"), long.class)
      .invoke(null, settings, noiseGetter, 0L);
  Object biomeReg = access.getClass().getMethod("d", cls("akq")).invoke(access, field(cls("lu"), "aF"));
  Object system = randomState.getClass().getMethod("c").invoke(randomState);
  Object height = cls("dcy").getMethod("e", int.class, int.class).invoke(null, MIN_Y, HEIGHT);

  Object stone = get(system, "j");
  Object packedIce = field(cls("dzq"), "h");
  Object snow = field(cls("dzq"), "i");
  Object water = state("G");
  Object air = state("a");

  Method badlands = cls("dzq").getDeclaredMethod(
      "a", cls("duv"), int.class, int.class, int.class, cls("dcy"));
  badlands.setAccessible(true);
  Method frozen = cls("dzq").getDeclaredMethod(
      "a", int.class, cls("ddw"), cls("duv"), cls("jd$a"), int.class, int.class, int.class);
  frozen.setAccessible(true);

  JsonArray rows = new JsonArray();
  Fixture f = new Fixture(rows, stone, packedIce, snow, air, water, badlands, frozen,
      system, height, biomeReg);
  // The iceberg noise has a ~64-block period and the badlands pillar noise a much shorter
  // one; an 8-block sampling grid over 120 blocks covers several of both, so the fixture
  // carries hits and misses for every column family.
  for (int x = 0; x < 120; x += 8) {
   for (int z = 0; z < 120; z += 8) {
    int roof = 60 + Math.floorMod(x * 7 + z * 3, 21);
    int floor = 32 + Math.floorMod(x * 5 + z * 11, 17);
    // eroded badlands: dry stone below the roof, the extension raises pillars into air.
    f.badlands(x, z, roof, -1, roof + 1, roof - 8);
    // frozen ocean: a water column over the sea floor, icebergs above and inside it.
    f.frozen(x, z, "minecraft:frozen_ocean", floor, 63, 64, floor - 8);
    f.frozen(x, z, "minecraft:deep_frozen_ocean", floor, 63, 64, floor - 8);
    // dry frozen ocean: the surface is above the loop start, so the water arm never runs.
    f.frozen(x, z, "minecraft:frozen_ocean", 70 + (roof % 9), -1, 71, 40);
    // A warm biome: `shouldMeltFrozenOceanIcebergSlightly` answers true without the
    // frozen temperature modifier, which the two frozen biomes below sea level do not.
    f.frozen(x, z, "minecraft:plains", floor, 63, 64, floor - 8);
   }
  }
  JsonObject root = new JsonObject();
  root.addProperty("rows", rows.size());
  root.add("cases", rows);
  Files.writeString(Path.of(args[0]), root.toString());
  System.out.println("surface extension oracle: " + rows.size() + " rows");
 }

 static final class Fixture {
  final JsonArray rows;
  final Object stone, packedIce, snow, air, water;
  final Method badlands, frozen;
  final Object system, height, biomeReg;

  Fixture(JsonArray rows, Object stone, Object packedIce, Object snow, Object air, Object water,
      Method badlands, Method frozen, Object system, Object height, Object biomeReg) {
   this.rows = rows;
   this.stone = stone;
   this.packedIce = packedIce;
   this.snow = snow;
   this.air = air;
   this.water = water;
   this.badlands = badlands;
   this.frozen = frozen;
   this.system = system;
   this.height = height;
   this.biomeReg = biomeReg;
  }

  void badlands(int x, int z, int stoneTop, int waterTop, int surface, int floor)
      throws Exception {
   Col col = new Col(air, stone, water, stoneTop, waterTop);
   badlands.invoke(system, col.blockColumn(), x, z, surface, height);
   row("badlands", "minecraft:eroded_badlands", x, z, stoneTop, waterTop, surface, floor, col);
  }

  void frozen(int x, int z, String biomeName, int stoneTop, int waterTop, int surface, int floor)
      throws Exception {
   Col col = new Col(air, stone, water, stoneTop, waterTop);
   Object holder = ((Optional<?>) biomeReg.getClass().getMethod("c", cls("akr"))
       .invoke(biomeReg, cls("akr").getMethod("b", String.class)
           .invoke(null, biomeName.substring(biomeName.indexOf(':') + 1))))
       .orElseThrow();
   Object biome = holder.getClass().getMethod("a").invoke(holder);
   frozen.invoke(system, floor, biome, col.blockColumn(),
       cls("jd$a").getConstructor().newInstance(), x, z, surface);
   row("frozen_ocean", biomeName, x, z, stoneTop, waterTop, surface, floor, col);
  }

  void row(String kind, String biomeName, int x, int z, int stoneTop, int waterTop,
      int surface, int floor, Col col) {
   JsonArray writes = new JsonArray();
   for (Map.Entry<Integer, Object> e : col.writes.entrySet()) {
    JsonArray w = new JsonArray();
    w.add(e.getKey());
    w.add(name(e.getValue()));
    writes.add(w);
   }
   JsonObject row = new JsonObject();
   row.addProperty("kind", kind);
   row.addProperty("biome", biomeName);
   row.addProperty("x", x);
   row.addProperty("z", z);
   row.addProperty("stone_top", stoneTop);
   row.addProperty("water_top", waterTop);
   row.addProperty("surface", surface);
   row.addProperty("floor", floor);
   row.add("writes", writes);
   rows.add(row);
  }

  String name(Object st) {
   if (st == stone) return "minecraft:stone";
   if (st == packedIce) return "minecraft:packed_ice";
   if (st == snow) return "minecraft:snow_block";
   return "other";
  }
 }
}
