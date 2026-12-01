#!/usr/bin/env python3
"""Turn what Extract.java read out of the vanilla 1.21.1 server into megu's data files,
after checking it against the data generator's own reports.

  build_vanilla_data.py [--potions-only | --sounds-only] <extract-dir> <datagen-reports-dir>
                        <repo-root> <jar-sha1>

Reads   <extract-dir>/{state_facts.tsv,state_shapes.tsv,biome_tree.json,biome_probe.tsv,biome_probe_ties.tsv,
        random_next_int.tsv,vanilla_vectors.tsv,item_facts.tsv,instrument_registry.tsv,
        item_attribute_modifiers.tsv,item_food_effects.tsv,item_tool.tsv,item_tool_rules.tsv,
        item_block_attack.tsv,item_equipment_slots.tsv,sound_events.tsv,
        game_event_frequencies.tsv,
        mob_effect_facts.tsv,potion_registry.tsv,potion_effects.tsv,game_version.tsv}   (Extract.java)
        <datagen-reports-dir>/{blocks.json,registries.json,biome_parameters/minecraft/*.json}  (vanilla --reports)
Writes  assets/block_states_1211.json        per-state light / flag / face / collision facts, our schema
        assets/item_facts_1211.json          per-item max count / max damage / enchantability, the
                                             instrument registry order, the gameplay components
                                             (`attribute_modifiers`, `food_effects`, `tools`,
                                             `block_attack`) and each wearable item's equipment
                                             slot (`equipment_slots`), cross-checked against the
                                             report
        assets/sound_facts_1211.json         the `minecraft:sound_event` registry in raw-id order
                                             and every `minecraft:game_event`'s sculk vibration
                                             frequency, cross-checked against the same report
        assets/potion_facts_1211.json        potion / mob-effect registry ids, potion effects and each
                                             effect's colour, category and instant flag, cross-checked
                                             against the same report
        tests/data/biome_probe_1211.tsv      points looked up through the game's tree
        tests/data/vanilla_vectors_1211.tsv  questions put to the game (xoroshiro draws, climate noise,
                                             biome lookups, aquifer helpers) and its answers
        tests/data/biome_probe_ties_1211.tsv tie-heavy points (range edges) for the scan order
        tests/data/random_next_int_1211.tsv  nextInt(bound) streams of the game's random classes

`--potions-only` writes assets/potion_facts_1211.json alone, from the four potion TSVs and the
report's registries.json, so the potion registries can be regenerated and re-checked without
re-running the block-state sweep and the world vectors. `--sounds-only` does the same for
assets/sound_facts_1211.json from `sound_events.tsv` and `game_event_frequencies.tsv`. Both are
re-check modes, not the normal path: `gen_vanilla_data.sh` runs without either and produces every
file above.

The biome search tree itself is written by `tools/biome_tree_from_jar.py` (the schema
`src/worldgen.rs` reads, with its own provenance block), so it is not duplicated here; this
script only cross-checks the tree it exports against the data generator's parameter list.

Every check below must pass or nothing is written.
"""
import json, struct, sys
from collections import Counter
from pathlib import Path

# `--potions-only` and `--sounds-only` are re-check modes: they write one artifact from that
# artifact's TSVs alone, so a lane can regenerate it without the block-state sweep.
_args = [a for a in sys.argv[1:] if a not in ("--potions-only", "--sounds-only")]
POTIONS_ONLY = "--potions-only" in sys.argv[1:]
SOUNDS_ONLY = "--sounds-only" in sys.argv[1:]
assert not (POTIONS_ONLY and SOUNDS_ONLY), "--potions-only and --sounds-only are alternatives"
ex, reports, root, jar_sha1 = Path(_args[0]), Path(_args[1]), Path(_args[2]), _args[3]

# ---- shared report helpers ------------------------------------------------------------------
# Every section cross-checks the game's own answer against the data generator's report, so the
# report reader lives here instead of inside one section.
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

# ---- potion and mob-effect facts ------------------------------------------------------------
# `minecraft:potion_contents` carries the potion registry id as a VarInt and every
# `MobEffectInstance` entry carries the effect registry id, so both tables are ordered by the game's
# own raw ids. Extract.java answers StatusEffect.getColor/isInstant/getCategory,
# Potion.baseName/getEffects and the StatusEffectInstance fields; the data generator's
# registries.json is the independent claim about the same two registries, so both counts and every
# id are checked against it. SharedConstants supplies the version strings, so neither the version
# nor the protocol number is transcribed here.
POTION_FACTS_SCHEMA = "megu.potion_facts.v1"
POTION_FACTS_ASSET = "assets/potion_facts_1211.json"
POTION_CATEGORIES = ("beneficial", "harmful", "neutral")

def build_potion_facts():
    version = dict(line.split("\t") for line in (ex / "game_version.tsv").read_text().splitlines())
    assert version["minecraft_version"] == version["game_version_name"], \
        f"the game reports two different version ids: {version}"
    protocol_version = int(version["protocol_version"])
    assert protocol_version > 0, f"protocol version {protocol_version}"

    effect_report = report_entries("minecraft:mob_effect")
    mob_effects = []
    for fields in read_registry_tsv("mob_effect_facts.tsv", 5):
        raw_id, name, color, instant, category = fields
        raw_id, color = int(raw_id), int(color)
        assert raw_id == len(mob_effects), f"mob effect {name}: raw id {raw_id} is out of order"
        assert name in effect_report, f"mob effect {name} is not in the data generator's registry"
        assert effect_report[name]["protocol_id"] == raw_id, \
            f"mob effect {name}: game says {raw_id}, report says {effect_report[name]['protocol_id']}"
        assert 0 <= color <= 0xFFFFFF, f"mob effect {name}: colour {color}"
        assert instant in ("0", "1"), f"mob effect {name}: instant flag {instant}"
        assert category in POTION_CATEGORIES, f"mob effect {name}: category {category}"
        mob_effects.append({
            "registry_id": raw_id,
            "id": name,
            "color": color,
            "is_instantenous": instant == "1",
            "category": category,
        })
    assert len(mob_effects) == len(effect_report), \
        f"game has {len(mob_effects)} mob effects, the data generator reports {len(effect_report)}"
    effect_names = {effect["registry_id"]: effect["id"] for effect in mob_effects}
    assert len(effect_names) == len(mob_effects), "duplicate mob effect registry id"

    effects_by_potion = {}
    for fields in read_registry_tsv("potion_effects.tsv", 7):
        potion_id, effect_id, duration, amplifier, ambient, visible, show_icon = map(int, fields)
        assert effect_id in effect_names, \
            f"potion {potion_id}: effect id {effect_id} is not a mob effect the game reports"
        assert duration >= 0 and amplifier >= 0, f"potion {potion_id}: negative effect field"
        assert all(flag in (0, 1) for flag in (ambient, visible, show_icon)), \
            f"potion {potion_id}: a boolean effect field is {ambient}/{visible}/{show_icon}"
        effects_by_potion.setdefault(potion_id, []).append({
            "effect_id": effect_names[effect_id],
            "effect_registry_id": effect_id,
            "duration_ticks": duration,
            "amplifier": amplifier,
            "ambient": ambient == 1,
            "visible": visible == 1,
            "show_icon": show_icon == 1,
        })

    potion_report = report_entries("minecraft:potion")
    potions = []
    for fields in read_registry_tsv("potion_registry.tsv", 4):
        raw_id, name, base_name, count = fields
        raw_id, count = int(raw_id), int(count)
        assert raw_id == len(potions), f"potion {name}: raw id {raw_id} is out of order"
        assert name in potion_report, f"potion {name} is not in the data generator's registry"
        assert potion_report[name]["protocol_id"] == raw_id, \
            f"potion {name}: game says {raw_id}, report says {potion_report[name]['protocol_id']}"
        if base_name:
            # The base name a long_/strong_ variant shares with its base potion is a potion registry
            # name, never a free string: a renamed or invented one fails here.
            assert "minecraft:" + base_name in potion_report, \
                f"potion {name}: base name {base_name!r} is not a potion registry name"
        effects = effects_by_potion.pop(raw_id, [])
        assert count == len(effects), \
            f"potion {name}: {len(effects)} effect rows for a declared count of {count}"
        potion = {"registry_id": raw_id, "id": name}
        # `Potion.baseName` is null for the base potions and set for the variants that share a name
        # with them, so the artifact carries the key only where the game holds a value.
        if base_name:
            potion["base_name"] = base_name
        potion["effects"] = effects
        potions.append(potion)
    assert not effects_by_potion, f"effect rows for unknown potions: {sorted(effects_by_potion)}"
    assert len(potions) == len(potion_report), \
        f"game has {len(potions)} potions, the data generator reports {len(potion_report)}"

    facts = {
        "schema": POTION_FACTS_SCHEMA,
        "format": 1,
        "minecraft_version": version["minecraft_version"],
        "protocol_version": protocol_version,
        "provenance": {
            "extractor": "tools/vanilla_data/Extract.java",
            "generated_by": "tools/vanilla_data/gen_vanilla_data.sh",
            "jar_sha1": jar_sha1,
            "minecraft": version["minecraft_version"],
        },
        "derivation": {
            "registries": "BuiltInRegistries.POTION and BuiltInRegistries.MOB_EFFECT in registry "
                          "raw-id order; every id and both counts are checked against the data "
                          "generator's registries.json before the artifact is written",
            "mob_effects": "StatusEffect.getColor(), StatusEffect.isInstant() and "
                           "StatusEffect.getCategory(), the last named by identity against "
                           "StatusEffectCategory.BENEFICIAL/HARMFUL/NEUTRAL",
            "potions": "Potion.getEffects() in list order, each StatusEffectInstance answering "
                       "getEffectType/getDuration/getAmplifier/isAmbient/shouldShowParticles/"
                       "shouldShowIcon; Potion.baseName is the shared-name field of the potion",
            "version": "SharedConstants.getGameVersion() and getProtocolVersion() of the same jar",
        },
        "about": "The 1.21.1 potion and mob-effect registries as the game answers them: the raw ids "
                 "Protocol 767 writes in `minecraft:potion_contents` and `MobEffectInstance`, each "
                 "potion's effects in the order Potion.getEffects() returns them, and each mob "
                 "effect's colour, category and instant flag. Not derived from any other "
                 "implementation.",
        "mob_effects": mob_effects,
        "potions": potions,
    }
    (root / "assets").mkdir(parents=True, exist_ok=True)
    (root / POTION_FACTS_ASSET).write_text(dump_compact(facts))

if POTIONS_ONLY:
    build_potion_facts()
    print(f"wrote {POTION_FACTS_ASSET}")
    raise SystemExit(0)

# ---- sound events and sculk vibration frequencies -------------------------------------------
# Two tables that used to live in Rust as hand-written lists: the `minecraft:sound_event`
# registry, whose raw id is the zero-based ordinal Protocol 767 writes as a `Holder` (`id + 1`),
# and the per-`GameEvent` frequency `VibrationSystem.getGameEventFrequency` answers. Extract.java
# reads both from the bootstrapped game - the sound registry in registration order, the
# frequencies out of the map settled in `Vibrations`' static initializer - and this block checks
# every id and every event name against the data generator's registries.json before writing.
SOUND_FACTS_ASSET = "assets/sound_facts_1211.json"
SOUND_FACTS_FORMAT = 1
# `VibrationSystem` frequencies run 1..15; 0 is the map's default ("no vibration"), so a written
# row is never 0 and the loudest resonance the game has is the upper bound.
GAME_EVENT_MAX_FREQUENCY = 15


def bare_name(name, what):
    """`minecraft:path` -> `path`, refusing another namespace or an empty path.

    Both artifacts key their facts by the bare path: `sound_name_for_id` answers
    `entity.player.levelup` and `rs_sculk_frequency` is called with `step`, so the registry's own
    `minecraft:` prefix is the one spelling that never reaches a lookup.
    """
    prefix = "minecraft:"
    assert name.startswith(prefix), f"{what} {name} is not in the minecraft namespace"
    body = name[len(prefix):]
    assert body and ":" not in body, f"{what} {name}"
    return body


def build_sound_facts():
    sound_report = report_entries("minecraft:sound_event")
    game_event_report = report_entries("minecraft:game_event")

    sound_events = []
    for fields in read_registry_tsv("sound_events.tsv", 2):
        raw_id, name = int(fields[0]), fields[1]
        assert raw_id == len(sound_events), f"sound event {name}: raw id {raw_id} is out of order"
        assert name in sound_report, f"sound event {name} is not in the data generator's registry"
        assert sound_report[name]["protocol_id"] == raw_id, \
            f"sound event {name}: game says {raw_id}, report says {sound_report[name]['protocol_id']}"
        sound_events.append(bare_name(name, "sound event"))
    assert len(sound_events) == len(sound_report), \
        f"game has {len(sound_events)} sound events, the data generator reports {len(sound_report)}"
    assert len(set(sound_events)) == len(sound_events), "duplicate sound event name"

    frequencies = {}
    for line in (ex / "game_event_frequencies.tsv").read_text().splitlines():
        name, frequency = line.split("\t")
        frequency = int(frequency)
        assert name in game_event_report, \
            f"vibration frequency for {name}, which is not a game event the data generator reports"
        assert 1 <= frequency <= GAME_EVENT_MAX_FREQUENCY, \
            f"game event {name}: vibration frequency {frequency}"
        key = bare_name(name, "game event")
        assert key not in frequencies, f"game event {name}: two vibration frequencies"
        frequencies[key] = frequency
    assert frequencies, "no vibration frequencies"

    facts = {
        "format": SOUND_FACTS_FORMAT,
        "minecraft": "1.21.1",
        "jar_sha1": jar_sha1,
        "extractor": "tools/vanilla_data/Extract.java",
        "generated_by": "tools/vanilla_data/gen_vanilla_data.sh",
        "about": "The 1.21.1 `minecraft:sound_event` registry in raw-id order and every "
                 "`minecraft:game_event`'s sculk vibration frequency, as the vanilla server answers "
                 "them once its registries are bootstrapped. `sound_events[i]` is the event "
                 "`Registry.writeById` writes as holder `i + 1`, i.e. the ordinal a client decodes; "
                 "`game_event_frequencies` carries only the events `VibrationSystem` gives a "
                 "non-zero frequency, because an absent event is frequency 0, the map's default. "
                 "Names are the bare paths the lookups are called with - `ambient.cave` for a "
                 "sound event, `step` for a game event - so neither table carries the "
                 "`minecraft:` prefix. Not derived from any other implementation.",
        "derivation": {
            "sound_events": "BuiltInRegistries.SOUND_EVENT iterated in registry raw-id order after "
                            "`SoundEvents`' static initializer has run, every id and name checked "
                            "against the data generator's registries.json `minecraft:sound_event` "
                            "entries (protocol_id). The registry is static, so vanilla never sends "
                            "it in `registry_data` and this table is the only name source for a "
                            "holder-form sound packet",
            "game_event_frequencies": "VibrationSystem.VIBRATION_FREQUENCY_FOR_EVENT "
                                      "(`Vibrations.FREQUENCIES`): the map's own entries, each key "
                                      "being the GameEvent's registry key, so a frequency answers "
                                      "`VibrationSystem.getGameEventFrequency(ResourceKey)` "
                                      "exactly. An event absent from the table is frequency 0",
        },
        "sound_events": sound_events,
        "game_event_frequencies": frequencies,
    }
    (root / "assets").mkdir(parents=True, exist_ok=True)
    (root / SOUND_FACTS_ASSET).write_text(
        json.dumps(facts, separators=(",", ":")) + "\n")
    print(f"sound facts: {len(sound_events)} sound events, "
          f"{len(frequencies)} game-event vibration frequencies")


if SOUNDS_ONLY:
    build_sound_facts()
    print(f"wrote {SOUND_FACTS_ASSET}")
    raise SystemExit(0)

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

# ---- item component facts ---------------------------------------------------------------------
# The three item components that decide melee damage, swing rate, armour, food effects and mining
# speed - the facts four hand tables in the gameplay crates used to restate. Extract.java answers
# them from the bootstrapped game (`Item.getComponents()` for `FOOD`/`TOOL`, and the same
# component-then-item-override precedence `ItemStack.applyAttributeModifiers` uses for
# `ATTRIBUTE_MODIFIERS`); this block checks every row against the item table above and against the
# data generator's own registry reports, so a name that is not a registry entry, a row for an item
# the table does not carry, or a field outside the vanilla domain fails the build.
#
# Sections are keyed by the registry name the `items` rows carry, so a lookup is name-keyed the way
# every other fact in the artifact is. They are additive: a reader that predates them still parses
# `items` and `instruments` unchanged.
ATTRIBUTE_OPERATIONS = ("add_value", "add_multiplied_base", "add_multiplied_total")
# `AttributeModifierSlot` constants, lower-cased: the slot groups Protocol 767 `EquipmentSlotGroup`
# writes and `ItemAttrSlotGroup` names.
ATTRIBUTE_SLOTS = ("any", "mainhand", "offhand", "hand", "feet", "legs", "chest", "head", "armor",
                   "body")


def block_selector_ok(selector):
    """A rule's block selector: `#tag` (the form a datapack ingredient uses for a tag reference)
    or a block registry name. Tags are not expanded here - the datapack carries their membership."""
    body = selector[1:] if selector.startswith("#") else selector
    if not body.startswith("minecraft:") or len(body) == len("minecraft:"):
        return False
    return selector.count(":") == 1


def build_item_component_facts(item_names):
    """`item_names` maps raw item id -> registry name, from the checked item table above."""
    attribute_report = report_entries("minecraft:attribute")
    effect_report = report_entries("minecraft:mob_effect")
    block_report = report_entries("minecraft:block")

    modifiers_by_id = {}
    for fields in read_registry_tsv("item_attribute_modifiers.tsv", 6):
        raw_id, attribute, modifier_id, amount, operation, slot = fields
        raw_id = int(raw_id)
        assert raw_id in item_names, f"attribute modifier for unknown item id {raw_id}"
        assert attribute in attribute_report, \
            f"item {item_names[raw_id]}: {attribute} is not in the data generator's attribute registry"
        assert operation in ATTRIBUTE_OPERATIONS, \
            f"item {item_names[raw_id]}: operation {operation}"
        assert slot in ATTRIBUTE_SLOTS, f"item {item_names[raw_id]}: slot group {slot}"
        assert not modifier_id.startswith("#") and ":" in modifier_id, \
            f"item {item_names[raw_id]}: modifier id {modifier_id}"
        value = float(amount)
        assert value == value and abs(value) != float("inf"), \
            f"item {item_names[raw_id]}: modifier amount {amount}"
        modifiers_by_id.setdefault(raw_id, []).append({
            "attribute": attribute,
            "id": modifier_id,
            "amount": value,
            "operation": operation,
            "slot": slot,
        })

    effect_rows_by_id = {}
    for fields in read_registry_tsv("item_food_effects.tsv", 8):
        raw_id, effect, duration, amplifier, probability, ambient, visible, show_icon = fields
        raw_id, duration, amplifier = int(raw_id), int(duration), int(amplifier)
        assert raw_id in item_names, f"food effect for unknown item id {raw_id}"
        assert effect in effect_report, \
            f"item {item_names[raw_id]}: {effect} is not in the data generator's mob effect registry"
        assert duration >= 0 and amplifier >= 0, f"item {item_names[raw_id]}: negative food effect field"
        assert all(flag in ("0", "1") for flag in (ambient, visible, show_icon)), \
            f"item {item_names[raw_id]}: a boolean food effect field is {ambient}/{visible}/{show_icon}"
        chance = float(probability)
        assert 0.0 <= chance <= 1.0, f"item {item_names[raw_id]}: food effect probability {probability}"
        effect_rows_by_id.setdefault(raw_id, []).append({
            "effect_id": effect,
            "duration_ticks": duration,
            "amplifier": amplifier,
            "probability": chance,
            "ambient": ambient == "1",
            "show_particles": visible == "1",
            "show_icon": show_icon == "1",
        })

    tool_rows = {}
    for fields in read_registry_tsv("item_tool.tsv", 3):
        raw_id, default_speed, damage_per_block = int(fields[0]), float(fields[1]), int(fields[2])
        assert raw_id in item_names, f"tool facts for unknown item id {raw_id}"
        assert raw_id not in tool_rows, f"item {item_names[raw_id]}: two tool rows"
        assert default_speed >= 0.0 and damage_per_block >= 0, \
            f"item {item_names[raw_id]}: tool speed {default_speed} / damage {damage_per_block}"
        tool_rows[raw_id] = (default_speed, damage_per_block)

    rules_by_id = {}
    for fields in read_registry_tsv("item_tool_rules.tsv", 5):
        raw_id, index, blocks, speed, correct = int(fields[0]), int(fields[1]), fields[2], \
            fields[3], fields[4]
        assert raw_id in tool_rows, f"a tool rule for item id {raw_id}, which carries no tool component"
        assert index == len(rules_by_id.get(raw_id, [])), \
            f"item {item_names[raw_id]}: rule index {index} is out of order"
        selectors = blocks.split(",")
        for selector in selectors:
            assert block_selector_ok(selector), \
                f"item {item_names[raw_id]}: block selector {selector}"
            if not selector.startswith("#"):
                assert selector in block_report, \
                    f"item {item_names[raw_id]}: {selector} is not in the data generator's block registry"
        parsed_speed = None if speed == "-" else float(speed)
        assert parsed_speed is None or parsed_speed >= 0.0, \
            f"item {item_names[raw_id]}: rule speed {speed}"
        assert correct in ("-", "0", "1"), f"item {item_names[raw_id]}: correct for drops {correct}"
        rules_by_id.setdefault(raw_id, []).append({
            "blocks": selectors,
            "speed": parsed_speed,
            "correct_for_drops": None if correct == "-" else correct == "1",
        })

    attribute_modifiers = {item_names[raw_id]: modifiers_by_id[raw_id] for raw_id in sorted(modifiers_by_id)}
    food_effects = {item_names[raw_id]: effect_rows_by_id[raw_id] for raw_id in sorted(effect_rows_by_id)}
    tools = {}
    for raw_id in sorted(tool_rows):
        default_speed, damage_per_block = tool_rows[raw_id]
        tools[item_names[raw_id]] = {
            "default_mining_speed": default_speed,
            "damage_per_block": damage_per_block,
            "rules": rules_by_id.pop(raw_id, []),
        }
    assert not rules_by_id, f"tool rules for items with no tool row: {sorted(rules_by_id)}"
    return attribute_modifiers, food_effects, tools


item_names = {row[0]: row[1] for row in items}
assert len(item_names) == len(items), "duplicate item raw id"
attribute_modifiers, food_effects, tools = build_item_component_facts(item_names)
print(f"item components: {len(attribute_modifiers)} items with attribute modifiers, "
      f"{len(food_effects)} with food effects, {len(tools)} with a tool spec")

# ---- item canAttackBlock overrides ------------------------------------------------------------
# `Item.canAttackBlock` is the block-break permission `ServerPlayerInteractionManager
# .canDestroyBlock` asks before a break. The base returns true; SwordItem/MaceItem/TridentItem
# return `!player.isCreative()` and DebugStickItem returns false for everyone. Extract.java reads
# the pair by calling the game's own method with a creative and an on-foot player, and writes a
# row only where the pair is not `true,true`. The artifact keeps the two answers as one predicate
# name so a reader never re-derives the override formula, and a pair vanilla does not produce fails
# the build instead of mapping onto a neighbour.
BLOCK_ATTACK_MODES = {
    (0, 1): "not_creative",
    (0, 0): "never",
}


def build_block_attack_facts(item_names):
    """`item_names` maps raw item id -> registry name, from the checked item table above."""
    block_attack = {}
    for fields in read_registry_tsv("item_block_attack.tsv", 3):
        raw_id, creative, survival = int(fields[0]), fields[1], fields[2]
        assert raw_id in item_names, f"canAttackBlock facts for unknown item id {raw_id}"
        assert creative in ("0", "1") and survival in ("0", "1"), \
            f"item {item_names[raw_id]}: canAttackBlock answers {creative}/{survival}"
        pair = (int(creative), int(survival))
        assert pair != (1, 1), \
            f"item {item_names[raw_id]}: the base arm must not be written"
        name = item_names[raw_id]
        assert name not in block_attack, f"item {name}: two canAttackBlock rows"
        block_attack[name] = BLOCK_ATTACK_MODES[pair]
    return block_attack


block_attack = build_block_attack_facts(item_names)
print(f"item block attack: {len(block_attack)} items whose canAttackBlock is not always true")

# ---- item equipment slots ---------------------------------------------------------------------
# `Item.getEquipmentSlot(ItemStack)` - in 1.21.1 the answer `Equipable.get(stack)` /
# `LivingEntity.getPreferredEquipmentSlot(stack)` fall back from - is `Equipment.fromStack(stack)
# .getSlotType()`, a property of the item (and of its `minecraft:equippable` component) alone. The
# hand table this replaces classified armour by its item name, so it could not answer the carpet's
# `body` slot, the shield's `offhand` or a `carved_pumpkin`'s `head`. Extract.java calls the game's
# own `fromStack` with each item's default stack, so no family, material or name list is restated
# here; the row's vocabulary is `EquipmentSlot.getName()`.
EQUIPMENT_SLOT_NAMES = ("head", "chest", "legs", "feet", "offhand", "body")


def build_equipment_slots(item_names):
    """`item_names` maps raw item id -> registry name, from the checked item table above."""
    equipment_slots = {}
    for fields in read_registry_tsv("item_equipment_slots.tsv", 2):
        raw_id, slot = int(fields[0]), fields[1]
        assert raw_id in item_names, f"equipment slot for unknown item id {raw_id}"
        assert slot in EQUIPMENT_SLOT_NAMES, f"item {item_names[raw_id]}: equipment slot {slot}"
        name = item_names[raw_id]
        assert name not in equipment_slots, f"item {name}: two equipment slot rows"
        equipment_slots[name] = slot
    return equipment_slots


equipment_slots = build_equipment_slots(item_names)
print(f"item equipment slots: {len(equipment_slots)} wearable items")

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
             "`attribute_modifiers`, `food_effects`, `tools` and `block_attack` are the gameplay "
             "components, keyed by the same registry names the `items` rows carry. "
             "`equipment_slots` is the equipment slot of every wearable item, keyed the same way. "
             "Not derived from any other implementation.",
    "derivation": {
        "items": "Item.getMaxCount(), the default stack's ItemStack.getMaxDamage() and "
                 "Item.getEnchantability(), in registry raw-id order, every id and name checked "
                 "against the data generator's registries.json",
        "attribute_modifiers": "the same precedence ItemStack.applyAttributeModifiers reads: the "
                               "default stack's `minecraft:attribute_modifiers` component when it "
                               "carries an entry, otherwise Item.getAttributeModifiers() (the "
                               "armour path, where ArmorItem answers the material's "
                               "defence/toughness/knockback modifiers). `attribute` and `id` are "
                               "registry/Identifier names, `operation` is the EntityAttributeModifier "
                               "Operation name, `slot` is the AttributeModifierSlot constant "
                               "(lower-cased) and `amount` is the modifier's double value, i.e. a "
                               "float the game widened (attack speed -2.4 reads as "
                               "-2.4000000953674316)",
        "food_effects": "FoodProperties.effects() in list order; each entry is the "
                        "StatusEffectInstance (registry name, duration, amplifier, ambient, "
                        "show-particles, show-icon) and its probability. Single-precision fields "
                        "keep Float's own shortest round-tripping spelling",
        "tools": "Tool.defaultMiningSpeed(), Tool.damagePerBlock() and Tool.rules() in order. A "
                 "rule's `blocks` lists `#tag` for a tag reference (not expanded: the datapack "
                 "carries the tag's membership) or explicit block names; `speed` and "
                 "`correct_for_drops` are null where the rule carries none, which is how "
                 "Tool.getSpeed/isCorrectForDrops fall through to the default and to false",
        "block_attack": "Item.canAttackBlock as the item overrides it, read by calling the game's "
                        "own method with a creative and with an on-foot player: "
                        "`not_creative` is SwordItem/MaceItem/TridentItem's "
                        "`!player.isCreative()` and `never` is DebugStickItem's constant "
                        "false. An item absent from the section is the base `true` arm, so only "
                        "the restricting items are written",
        "equipment_slots": "Equipment.fromStack(defaultItemStack).getSlotType() and "
                           "EquipmentSlot.getName() - the answer `Equipable.get(stack)` / "
                           "`LivingEntity.getPreferredEquipmentSlot(stack)` return before falling "
                           "back to `mainhand`. Only items with a slot other than `mainhand` are "
                           "written, so an item absent from the section has no equipment slot. "
                           "Covers the armour pieces, elytra, carved pumpkin, skulls, shield, "
                           "wolf/horse armour and the carpet's `body` slot, all from the game's own "
                           "predicate rather than an item-name list",
    },
    "items": items,
    "instruments": instruments,
    "attribute_modifiers": attribute_modifiers,
    "food_effects": food_effects,
    "tools": tools,
    "block_attack": block_attack,
    # Additive: appended after the sections that predate it, so a reader that does not know
    # `equipment_slots` still parses every earlier section unchanged.
    "equipment_slots": equipment_slots,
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
build_potion_facts()
build_sound_facts()
print("wrote assets/block_states_1211.json, assets/item_facts_1211.json, "
      f"{SOUND_FACTS_ASSET}, assets/potion_facts_1211.json, "
      "tests/data/biome_probe_1211.tsv, tests/data/vanilla_vectors_1211.tsv, "
      "tests/data/biome_probe_ties_1211.tsv, tests/data/random_next_int_1211.tsv")
