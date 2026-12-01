#!/usr/bin/env python3
"""Turn what Extract.java read out of the vanilla 1.21.1 server into megu's data files,
after checking it against the data generator's own reports.

  build_vanilla_data.py <extract-dir> <datagen-reports-dir> <repo-root> <jar-sha1>

Reads   <extract-dir>/{state_facts.tsv,state_shapes.tsv,biome_tree.json,biome_probe.tsv,biome_probe_ties.tsv,
        random_next_int.tsv,vanilla_vectors.tsv,item_facts.tsv,instrument_registry.tsv}   (Extract.java)
        <datagen-reports-dir>/{blocks.json,registries.json,biome_parameters/minecraft/*.json}  (vanilla --reports)
Writes  assets/block_states_1211.json        per-state light / flag / face / collision facts, our schema
        assets/item_facts_1211.json          per-item max count / max damage / enchantability and the
                                             instrument registry order, cross-checked against the report
        tests/data/biome_probe_1211.tsv      points looked up through the game's tree
        tests/data/vanilla_vectors_1211.tsv  questions put to the game (xoroshiro draws, climate noise,
                                             biome lookups, aquifer helpers) and its answers
        tests/data/biome_probe_ties_1211.tsv tie-heavy points (range edges) for the scan order
        tests/data/random_next_int_1211.tsv  nextInt(bound) streams of the game's random classes

The biome search tree itself is written by `tools/biome_tree_from_jar.py` (the schema
`src/worldgen.rs` reads, with its own provenance block), so it is not duplicated here; this
script only cross-checks the tree it exports against the data generator's parameter list.

Every check below must pass or nothing is written.
"""
import json, struct, sys
from collections import Counter
from pathlib import Path

ex, reports, root, jar_sha1 = Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3]), sys.argv[4]

# ---- block states ---------------------------------------------------------------------------
rows = [l.rstrip("\n").split("\t") for l in (ex / "state_facts.tsv").read_text().splitlines()]
report = json.loads((reports / "blocks.json").read_text())
id_to_name = {}
for name, b in report.items():
    for s in b["states"]:
        id_to_name[s["id"]] = name
n = len(rows)
assert n == len(id_to_name), f"game has {n} block states, the data generator reports {len(id_to_name)}"
for r in rows:
    assert id_to_name[int(r[0])] == r[1], f"state {r[0]}: game says {r[1]}, report says {id_to_name[int(r[0])]}"
# run-length list of blocks, so a loader can confirm the numbering against its own block table
blocks, start = [], 0
for i in range(1, n + 1):
    if i == n or rows[i][1] != rows[start][1]:
        blocks.append([rows[start][1], start, i - start])
        start = i
assert len({b[0] for b in blocks}) == len(blocks), "a block's states are not contiguous"
assert len(blocks) == len(report)

col = lambda k: [int(r[k]) for r in rows]
# state_facts.tsv columns: id, block, luminance, opacity, flags, sides
# flags (Extract.java): 1 air, 2 replaceable, 4 liquid(), 8 solid, 16 holds a fluid
flags = col(4)
facts = {
    "format": 1,
    "minecraft": "1.21.1",
    "jar_sha1": jar_sha1,
    "generated_by": "tools/vanilla_data/gen_vanilla_data.sh",
    "about": "Per block state, as the vanilla 1.21.1 server answers it once its registries are "
             "bootstrapped. Indexed by state id; `blocks` is [name, first_state_id, state_count] "
             "and must agree with the block table. Not derived from any other implementation.",
    "flag_bits": {"air": 1, "replaceable": 2, "liquid": 4, "solid": 8, "fluid": 16},
    "flag_meaning": {
        "air": "BlockState.isAir()",
        "replaceable": "BlockState.isReplaceable()",
        "liquid": "BlockState.isLiquid() - water, lava, bubble column",
        "solid": "BlockState.isSolid() (the legacy solid flag)",
        "fluid": "the state holds a non-empty fluid (water, lava, waterlogging, kelp, seagrass)",
    },
    "side_order": ["down", "up", "north", "south", "west", "east"],
    "side_meaning": "bit d set: isSideSolid(EmptyBlockView, origin, side d, SideShapeType.FULL)",
    "blocks": blocks,
    "luminance": col(2),
    "light_block": col(3),
    "flags": flags,
    "full_sides": col(5),
}
assert max(facts["luminance"]) <= 15 and max(facts["light_block"]) <= 15

# ---- collision shapes -----------------------------------------------------------------------
# One line per state: the state id, then one `minX,minY,minZ,maxX,maxY,maxZ` field per box of
# `getCollisionShape(EmptyBlockView, ORIGIN)`. The boxes repeat across the 26,684 states (a stone
# cube, a slab's two halves, a fence's four posts), so they are deduplicated into one `shapes`
# table and each state keeps the indices it uses. The registry reads exactly this pair; nothing
# else in the tree defines a collision box.
shape_rows = (ex / "state_shapes.tsv").read_text().splitlines()
assert len(shape_rows) == n, f"{len(shape_rows)} collision rows for {n} states"
shapes, shape_index = [], {}
collision_shapes = []
for i, line in enumerate(shape_rows):
    fields = line.split("\t")
    assert int(fields[0]) == i, f"collision row {i} is state {fields[0]}"
    indices = []
    for token in fields[1:]:
        box = tuple(float(v) for v in token.split(","))
        assert len(box) == 6, f"state {i}: box {token} is not six coordinates"
        low, high = box[:3], box[3:]
        for a, b in zip(low, high):
            assert a <= b, f"state {i}: box {token} has min > max"
        index = shape_index.get(box)
        if index is None:
            index = shape_index[box] = len(shapes)
            shapes.append(box)
        indices.append(index)
    collision_shapes.append(indices)
facts["shapes"] = [{"min": list(box[:3]), "max": list(box[3:])} for box in shapes]
facts["collision_shapes"] = collision_shapes
facts["about"] += (" `shapes` is the deduplicated collision-box table and `collision_shapes` "
                   "lists, per state, the indices it collides with, both from "
                   "getCollisionShape(EmptyBlockView, BlockPos.ORIGIN).getBoundingBoxes().")

# ---- item facts -----------------------------------------------------------------------------
# One row per raw item id: `id  name  max_count  max_damage  enchantability`, answered by the
# bootstrapped game (`Item.getMaxCount`, the default stack's `ItemStack.getMaxDamage` and
# `Item.getEnchantability`). The data generator's registries.json is the independent claim about
# the same registry, so the names, the count and every raw id are checked against it before the
# table is written. The instrument registry goes through the same check: `set_instrument` writes
# a `Holder<Instrument>`, whose wire id is that registry's raw id.
registries = json.loads((reports / "registries.json").read_text())

def report_entries(registry):
    record = registries.get(registry)
    assert isinstance(record, dict) and isinstance(record.get("entries"), dict), \
        f"registries.json has no {registry} entries"
    return record["entries"]

def read_registry_tsv(name, columns):
    rows = []
    for line in (ex / name).read_text().splitlines():
        fields = line.split("\t")
        assert len(fields) == columns, f"{name}: invalid row {line!r}"
        assert all(f.isdigit() for f in fields[0:1]), f"{name}: invalid id {line!r}"
        rows.append(fields)
    return rows

item_entries = report_entries("minecraft:item")
items = []
for fields in read_registry_tsv("item_facts.tsv", 5):
    raw_id, name, max_count, max_damage, enchantability = fields
    raw_id, max_count, max_damage, enchantability = map(
        int, (raw_id, max_count, max_damage, enchantability))
    assert raw_id == len(items), f"item {name}: raw id {raw_id} is out of order"
    assert name in item_entries, f"item {name} is not in the data generator's item registry"
    assert item_entries[name]["protocol_id"] == raw_id, \
        f"item {name}: game says {raw_id}, report says {item_entries[name]['protocol_id']}"
    assert 1 <= max_count <= 99, f"item {name}: max count {max_count}"
    assert 0 <= max_damage <= 0xFFFF, f"item {name}: max damage {max_damage}"
    assert 0 <= enchantability <= 100, f"item {name}: enchantability {enchantability}"
    items.append([raw_id, name, max_count, max_damage, enchantability])
assert len(items) == len(item_entries), \
    f"game has {len(items)} items, the data generator reports {len(item_entries)}"

instrument_entries = report_entries("minecraft:instrument")
instruments = []
for fields in read_registry_tsv("instrument_registry.tsv", 2):
    raw_id, name = int(fields[0]), fields[1]
    assert raw_id == len(instruments), f"instrument {name}: raw id {raw_id} is out of order"
    assert name in instrument_entries, \
        f"instrument {name} is not in the data generator's instrument registry"
    assert instrument_entries[name]["protocol_id"] == raw_id, \
        f"instrument {name}: game says {raw_id}, report says {instrument_entries[name]['protocol_id']}"
    instruments.append([raw_id, name])
assert len(instruments) == len(instrument_entries), \
    f"game has {len(instruments)} instruments, the data generator reports {len(instrument_entries)}"

item_facts = {
    "format": 1,
    "minecraft": "1.21.1",
    "jar_sha1": jar_sha1,
    "extractor": "tools/vanilla_data/Extract.java",
    "generated_by": "tools/vanilla_data/gen_vanilla_data.sh",
    "about": "Per item, as the vanilla 1.21.1 server answers it once its registries are "
             "bootstrapped: the raw registry id, the registry name, Item.getMaxCount(), the "
             "default stack's getMaxDamage() and Item.getEnchantability(). `instruments` is the "
             "instrument registry in raw-id order, the ids `Holder<Instrument>` is written with. "
             "Not derived from any other implementation.",
    "items": items,
    "instruments": instruments,
}

# ---- biome trees ----------------------------------------------------------------------------
tree = json.loads((ex / "biome_tree.json").read_text())

def leaves(node, out):
    if node["_type"] == "leaf":
        out.append((node["biome"], tuple((p["min"], p["max"]) for p in node["parameters"])))
    else:
        for c in node["subTree"]:
            leaves(c, out)
    return out

def q(v):
    # Climate.quantizeCoord: (long)(float * 10000.0F), in float arithmetic
    f = struct.unpack("f", struct.pack("f", v))[0]
    return int(struct.unpack("f", struct.pack("f", f * 10000.0))[0])

def rng(v):
    return (q(v[0]), q(v[1])) if isinstance(v, list) else (q(v), q(v))

order = ["temperature", "humidity", "continentalness", "erosion", "depth", "weirdness", "offset"]
for dim in ("overworld", "nether"):
    flat = []
    for e in json.loads((reports / "biome_parameters" / "minecraft" / f"{dim}.json").read_text())["biomes"]:
        flat.append((e["biome"], tuple(rng(e["parameters"][k]) for k in order)))
    got = leaves(tree[dim], [])
    assert Counter(flat) == Counter(got), f"{dim}: the game's tree leaves differ from the data generator's parameter list"
    print(f"{dim}: {len(got)} leaves match the data generator's parameter list")

def check_bounds(node):
    # every branch encloses its children, as the game's builder guarantees
    if node["_type"] == "leaf":
        return
    for c in node["subTree"]:
        for i in range(7):
            assert node["parameters"][i]["min"] <= c["parameters"][i]["min"]
            assert node["parameters"][i]["max"] >= c["parameters"][i]["max"]
        check_bounds(c)
for dim in tree:
    check_bounds(tree[dim])

# ---- write ----------------------------------------------------------------------------------
def dump_compact(obj):
    # arrays of numbers on one line each; everything else on its own lines
    out = ["{"]
    items = list(obj.items())
    for i, (k, v) in enumerate(items):
        comma = "," if i + 1 < len(items) else ""
        if isinstance(v, list) and v and isinstance(v[0], (int, list, dict)):
            body = "[\n" + ",\n".join(json.dumps(x, separators=(",", ":")) for x in v) + "\n]" if isinstance(v[0], (list, dict)) \
                else json.dumps(v, separators=(",", ":"))
            out.append(f"{json.dumps(k)}:{body}{comma}")
        else:
            out.append(f"{json.dumps(k)}:{json.dumps(v)}{comma}")
    out.append("}")
    return "\n".join(out) + "\n"

(root / "assets").mkdir(exist_ok=True)
(root / "assets" / "block_states_1211.json").write_text(dump_compact(facts))
item_body = (json.dumps(item_facts, separators=(",", ":")) + "\n")
(root / "assets" / "item_facts_1211.json").write_text(item_body)
(root / "tests" / "data").mkdir(parents=True, exist_ok=True)
(root / "tests" / "data" / "biome_probe_1211.tsv").write_text((ex / "biome_probe.tsv").read_text())
(root / "tests" / "data" / "vanilla_vectors_1211.tsv").write_text((ex / "vanilla_vectors.tsv").read_text())
# Small reference vectors for the differential tests (numbers only, read from the running game).
(root / "tests" / "data" / "biome_probe_ties_1211.tsv").write_text((ex / "biome_probe_ties.tsv").read_text())
(root / "tests" / "data" / "random_next_int_1211.tsv").write_text((ex / "random_next_int.tsv").read_text())
print("wrote assets/block_states_1211.json, assets/item_facts_1211.json, "
      "tests/data/biome_probe_1211.tsv, tests/data/vanilla_vectors_1211.tsv, "
      "tests/data/biome_probe_ties_1211.tsv, tests/data/random_next_int_1211.tsv")
