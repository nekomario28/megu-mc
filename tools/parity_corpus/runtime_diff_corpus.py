# SPDX-License-Identifier: LGPL-3.0-or-later
"""Runtime-diff corpus: live behaviour contracts, JAR bytecode vs Megu source.

Where the other corpora pin *data* (recipes, biomes, atlases, NBT keys), this
one pins the state machines and thresholds that only exist as code: how far a
player may stand before a chunk stops random-ticking, when farmland dries out
or is trampled, which cauldrons fill in rain, how the music manager schedules
tracks, which post chains and blur passes the renderer runs, where the End
spawn platform materialises, and which loot survives an explosion.

Every number below is read from the pinned 1.21.1 JAR — `javap -c` output for
the bytecode facts, `data/` and `assets/` members for the data facts — and
compared against the Megu source that owns the behaviour. Nothing restates a
Megu constant as the oracle: the JAR is the only side allowed to say what
vanilla does.
"""

import json
import re

from . import megusrc, pins
from .corpus import Corpus, bad, contains_all, corpus, expect, ok
from .entity_save_corpus import entity_registrations

DAMAGE_TYPES = "net.minecraft.world.damagesource.DamageTypes"
DAMAGE_TYPE_TAGS = "data/minecraft/tags/damage_type/"
DAMAGE_TYPE_DATA = "data/minecraft/damage_type/"
TEAMS_COMMANDS = "src/teams_and_commands.rs"
DATAPACK = "src/datapack.rs"
DATAPACK_PARSERS = "server-files/src/datapack_parsers.rs"
WORLD_MECHANISMS = "src/world_mechanisms.rs"
LANDING = "src/landing.rs"
SOUND_ASSETS = "client-app/src/sound_assets.rs"
MENU_BLUR = "client-gpu/src/menu_blur.rs"
POST_CHAIN = "client-gpu/src/post_chain.rs"
WINDOW = "client-gpu/src/window.rs"
VANILLA_JAR_RS = "client-gpu/src/vanilla_jar.rs"
ENTITY_RIG = "client-port/src/entity_rig.rs"
BER_INSTANCING = "client-port/src/ber_instancing.rs"
FEATURE = "worldgen/src/feature.rs"
PLAY_PROTOCOL = "src/play_protocol.rs"
WORKSTATIONS = "src/workstations_and_mounts.rs"
CHEST_LOOT = "src/chest_loot.rs"

FARM_BLOCK = "net.minecraft.world.level.block.FarmBlock"
CAULDRON_BLOCK = "net.minecraft.world.level.block.CauldronBlock"
LAYERED_CAULDRON = "net.minecraft.world.level.block.LayeredCauldronBlock"
CHUNK_MAP = "net.minecraft.server.level.ChunkMap"
BLOCKS = "net.minecraft.world.level.block.Blocks"
FLUID_TAGS = "net.minecraft.tags.FluidTags"
BLOCK_TAGS = "net.minecraft.tags.BlockTags"
BLOCK_POS = "net.minecraft.core.BlockPos"
FLUID_STATE = "net.minecraft.world.level.material.FluidState"
BLOCK_STATE = "net.minecraft.world.level.block.state.BlockState"
LEVEL = "net.minecraft.world.level.Level"
SERVER_LEVEL = "net.minecraft.server.level.ServerLevel"
RANDOM_SOURCE = "net.minecraft.util.RandomSource"
GAME_RULES = "net.minecraft.world.level.GameRules"
PRECIPITATION = "net.minecraft.world.level.biome.Biome$Precipitation"
PISTON_MOVING = "net.minecraft.world.level.block.piston.PistonMovingBlockEntity"
END_PLATFORM = "net.minecraft.world.level.levelgen.feature.EndPlatformFeature"
EXPLOSION_CONDITION = (
    "net.minecraft.world.level.storage.loot.predicates.ExplosionCondition"
)
APPLY_EXPLOSION_DECAY = (
    "net.minecraft.world.level.storage.loot.functions.ApplyExplosionDecay"
)
MUSIC_MANAGER = "net.minecraft.client.sounds.MusicManager"
MUSICS = "net.minecraft.sounds.Musics"
SOUND_EVENTS = "net.minecraft.sounds.SoundEvents"

#: `DamageScaling` values the 1.21.1 `DamageType` codec accepts.
DAMAGE_SCALINGS = frozenset({"never", "always", "when_caused_by_living_non_player"})
#: `DamageEffects` values the codec accepts.
DAMAGE_EFFECTS = frozenset({"hurt", "thorns", "drowning", "burning", "poking", "freezing"})

#: Megu `DT_*` fallback tables -> the `damage_type` tag file each pins. The
#: pinned tables are the fallback half of `damage_type_flags`; the loaded-pack
#: half is `loaded_damage_type_tag_flags` over `DAMAGE_TYPE_TAG_ORDER`.
DT_TAG_FILES = {
    "DT_BYPASSES_ARMOR": "bypasses_armor",
    "DT_BYPASSES_INVULNERABILITY": "bypasses_invulnerability",
    "DT_BYPASSES_EFFECTS": "bypasses_effects",
    "DT_BYPASSES_RESISTANCE": "bypasses_resistance",
    "DT_BYPASSES_ENCHANTMENTS": "bypasses_enchantments",
    "DT_IS_FIRE": "is_fire",
    "DT_IS_EXPLOSION": "is_explosion",
    "DT_IS_PROJECTILE": "is_projectile",
    "DT_IS_FALL": "is_fall",
    # `DT_IS_MAGIC` is the `witch_resistant_to` table — `Witch.hurt`'s four
    # resists, not a magic-damage predicate.
    "DT_IS_MAGIC": "witch_resistant_to",
}

#: `avn` static fields -> the Megu `MusicTrack` const that models each one.
MUSIC_FIELD_TO_CONST = {
    "a": "MUSIC_MENU",
    "b": "MUSIC_CREATIVE",
    "c": "MUSIC_CREDITS",
    "d": "MUSIC_END_BOSS",
    "e": "MUSIC_END",
    "f": "MUSIC_UNDER_WATER",
    "g": "MUSIC_GAME",
}

#: `ENTITY_TEXTURE_DEFAULT_STEM` pairs whose vanilla texture does not live in
#: `textures/entity/<entity-id>/`: the trader llama reuses the llama sheets.
ENTITY_STEM_DIR_OVERRIDES = {
    ("trader_llama", "creamy"): "assets/minecraft/textures/entity/llama/creamy.png",
}


def method_insns(bytecode, mappings, named, header):
    """The instruction list of one `javap` method block, or []."""
    return bytecode.method_blocks(mappings.obf_class(named)).get(header, [])


def _ints_in_window(insns, around, radius=8):
    """Int constants pushed within `radius` instructions of index `around`."""
    out = []
    for ins in insns[max(0, around - radius):around + 1]:
        constant = ins.constant()
        if constant is not None and constant[0] == "int":
            out.append(constant[1])
    return out


def _calls(insns, needle):
    """Indices of instructions whose javap comment mentions `needle`."""
    return [i for i, ins in enumerate(insns) if needle in ins.comment]


def _has(insns, needle):
    return bool(_calls(insns, needle))


def _has_op(insns, opcode):
    return any(ins.opcode == opcode for ins in insns)


def _has_double(insns, value):
    return any(ins.comment == f"double {value}d" for ins in insns)


def _has_method(insns, name, desc, owner=None):
    """A `Method` ref by name+descriptor; `owner` pins the obf class when given.

    javap omits the owner on same-class calls (`Method a:(...)V`), which
    `method_ref` reports as an empty owner — both spellings match.
    """
    for ins in insns:
        ref = ins.method_ref()
        if ref is None or ref[1] != name or ref[2] != desc:
            continue
        if owner is None or ref[0] in ("", owner):
            return True
    return False


def _has_field(insns, name, desc, owner=None):
    """A `Field` ref by name+descriptor; `owner` pins `Field owner.name:desc`."""
    for ins in insns:
        ref = ins.field_ref()
        if ref != (name, desc):
            continue
        if owner is None:
            return True
        if f"Field {owner}.{name}:{desc}" in ins.comment:
            return True
    return False


def tag_field_for(bytecode, owner, registered_name):
    """The obf static field a `*Tags.<clinit>` binds `registered_name` to.

    Tag clinits are `ldc "name" / invokestatic a(String)TagKey /
    putstatic Field <f>:Lawu;`, so the putstatic right after the string is
    the field the rest of the bytecode references.
    """
    pending = None
    for ins in bytecode.method_blocks(owner).get("static {}", []):
        constant = ins.constant()
        if constant is not None:
            if constant[0] == "string":
                pending = constant[1]
            continue
        if ins.opcode == "putstatic":
            if pending == registered_name:
                field = ins.field_ref()
                if field is not None:
                    return field[0]
            pending = None
    return None


def block_field_for(bytecode, owner, registered_name):
    """`Blocks.<clinit>` binds `ldc "name" ... putstatic Field <f>:Ldfy;`."""
    pending = None
    for ins in bytecode.method_blocks(owner).get("static {}", []):
        constant = ins.constant()
        if constant is not None:
            if constant[0] == "string":
                pending = constant[1]
            continue
        if ins.opcode == "putstatic":
            field = ins.field_ref()
            if (field is not None and field[1] == "Ldfy;"
                    and pending == registered_name):
                return field[0]
            pending = None
    return None


def damage_type_ids(bytecode, mappings):
    """The `DamageTypes.<clinit>` registry ids, in declaration order.

    Each registration is `ldc "<snake id>" / ResourceLocation.parse /
    ResourceKey.create / putstatic Field <f>:Lakq;` — the string in flight at
    the `putstatic` is the id.
    """
    owner = mappings.obf_class(DAMAGE_TYPES)
    ids = []
    pending = None
    for ins in bytecode.method_blocks(owner).get("static {}", []):
        constant = ins.constant()
        if constant is not None:
            if constant[0] == "string":
                pending = constant[1]
            continue
        if ins.opcode != "putstatic":
            continue
        field = ins.field_ref()
        if field is None or field[1] != "Lakq;":
            continue
        if pending is None or not re.fullmatch(r"[a-z][a-z0-9_]*", pending):
            raise ValueError(
                f"{DAMAGE_TYPES}: registration without an id: {pending!r}")
        ids.append(pending)
        pending = None
    return ids


def damage_type_tag_members(jar):
    """`{tag: {bare ids}}` for every `tags/damage_type/*.json`, `#` refs resolved.

    Tag `values` mix bare `"minecraft:id"` members with `"#minecraft:other"`
    nested-tag references; membership is computed transitively so
    `bypasses_shield` (which nests `bypasses_armor`) resolves to the union
    vanilla's tag manager produces.
    """
    raw = {}
    for name, document in jar.json_members(DAMAGE_TYPE_TAGS):
        tag = name[len(DAMAGE_TYPE_TAGS):-len(".json")]
        members = set()
        nested = []
        for value in document.get("values", []):
            if value.startswith("#"):
                nested.append(value[1:].split(":", 1)[-1])
            else:
                members.add(value.split(":", 1)[-1])
        raw[tag] = (members, nested)

    def resolve(tag, seen):
        if tag in seen or tag not in raw:
            return set()
        members, nested = raw[tag]
        out = set(members)
        for child in nested:
            out |= resolve(child, seen | {tag})
        return out

    return {tag: resolve(tag, frozenset()) for tag in raw}


def sound_event_names(bytecode, mappings):
    """`{avp field: registered sound name}` from `SoundEvents.<clinit>`.

    Each holder is `ldc "music.menu" / invokestatic b(String)Holder$Reference /
    putstatic Field <f>:Ljm$c;`.
    """
    owner = mappings.obf_class(SOUND_EVENTS)
    names = {}
    pending = None
    for ins in bytecode.method_blocks(owner).get("static {}", []):
        constant = ins.constant()
        if constant is not None:
            if constant[0] == "string":
                pending = constant[1]
            continue
        if ins.opcode == "putstatic":
            field = ins.field_ref()
            if (field is not None and field[1] == "Ljm$c;"
                    and pending is not None):
                names[field[0]] = pending
            pending = None
    return names


def music_tracks(bytecode, mappings):
    """`{avn field: (sound name, min_delay, max_delay, replace)}`.

    `Musics.<clinit>` builds each `Music` as `new avm / getstatic avp.<sound> /
    <min> <max> <replace> / invokespecial <init> / putstatic <field>:Lavm;`.
    Fields `f`/`g` go through the shared `a(jm)` helper instead, whose
    constants are read from that method.
    """
    owner = mappings.obf_class(MUSICS)
    sounds = sound_event_names(bytecode, mappings)

    helper = method_insns(bytecode, mappings, MUSICS, "public static avm a(jm<avo>)")
    helper_ints = [c[1] for ins in helper
                   if (c := ins.constant()) is not None and c[0] == "int"]
    if len(helper_ints) != 3:
        raise ValueError(f"{MUSICS}.a(jm): expected 3 ctor ints, got {helper_ints}")

    tracks = {}
    pending_sound = None
    pending_helper = False
    ints = []
    for ins in bytecode.method_blocks(owner).get("static {}", []):
        constant = ins.constant()
        if constant is not None and constant[0] == "int":
            ints.append(constant[1])
            continue
        if ins.opcode == "getstatic":
            ref = ins.field_ref()
            if ref is not None and ref[1] == "Ljm$c;" and ref[0] in sounds:
                pending_sound = sounds[ref[0]]
            continue
        if ins.opcode == "invokestatic" and "a:(Ljm;)Lavm;" in ins.comment:
            pending_helper = True
            continue
        if ins.opcode == "putstatic":
            ref = ins.field_ref()
            if (ref is not None and ref[1] == "Lavm;" and pending_sound is not None):
                args = list(helper_ints) if pending_helper else ints
                if len(args) != 3:
                    raise ValueError(
                        f"{MUSICS}: malformed Music ctor for {pending_sound}: {args}")
                tracks[ref[0]] = (pending_sound, args[0], args[1], bool(args[2]))
            pending_sound = None
            pending_helper = False
            ints = []
    return tracks


_MUSIC_CONST = re.compile(
    r"pub const (MUSIC_\w+): MusicTrack<'static> =\s*"
    r"MusicTrack::new\(\"([^\"]+)\",\s*(\d+),\s*(\d+),\s*(true|false)\)",
    re.DOTALL,
)


def megu_music_tracks(root):
    """`{const name: (sound, min, max, replace)}` from sound_assets.rs."""
    text = megusrc.source(SOUND_ASSETS, root)
    return {
        name: (sound, int(lo), int(hi), replace == "true")
        for name, sound, lo, hi, replace in _MUSIC_CONST.findall(text)
    }


def entity_ids(root):
    """`(declared_count, [ids])` from `ENTITY_IDS` or `canonical_entity_type_order` + world facts."""
    text = megusrc.source(ENTITY_RIG, root)
    match = re.search(
        r"const ENTITY_IDS: \[&(?:'static )?str; (\d+)\] = \[(.*?)\];", text, re.DOTALL
    )
    if match:
        return int(match.group(1)), megusrc.quoted(match.group(2))
    if (
        re.search(r"\bfn\s+canonical_entity_type_order\b", text)
        and "assets/vanilla_world_facts_1211.json" in text
    ):
        size_match = re.search(
            r"const FALLBACK_ENTITY_SIZES: \[\(f32, f32\); (\d+)\]", text
        )
        if not size_match:
            raise megusrc.ContractError(
                f"{ENTITY_RIG}: no `const FALLBACK_ENTITY_SIZES` array"
            )
        facts_text = megusrc.source("assets/vanilla_world_facts_1211.json", root)
        try:
            doc = json.loads(facts_text)
        except json.JSONDecodeError as error:
            raise megusrc.ContractError(
                f"assets/vanilla_world_facts_1211.json: invalid JSON: {error}"
            ) from error
        listed = doc.get("entity_types")
        if not isinstance(listed, list):
            raise megusrc.ContractError(
                "assets/vanilla_world_facts_1211.json: missing `entity_types` array"
            )
        ids = [
            row["id"]
            for row in listed
            if isinstance(row, dict) and isinstance(row.get("id"), str)
        ]
        return int(size_match.group(1)), ids
    raise megusrc.ContractError(
        f"{ENTITY_RIG}: no `const ENTITY_IDS` array or `canonical_entity_type_order`"
    )


def _const_block(text, name):
    """The `const NAME ... = [ ... ];` / `= &[ ... ];` body text."""
    match = re.search(re.escape(name) + r"[^=]*=\s*&?\[(.*?)\];", text, re.DOTALL)
    if not match:
        raise megusrc.ContractError(f"const {name}: no array literal")
    return match.group(1)


def _pairs(text):
    return re.findall(r'\(\s*"([^"]+)",\s*"([^"]+)"\s*\)', text)


@corpus
class RuntimeDiffCorpus(Corpus):
    name = "runtime_diff"
    title = "Behaviour contracts: damage types, farm, ticks, music, blur, end, loot"
    needs = ("jar", "mappings")

    def run(self, context):
        bytecode = context.bytecode()
        mappings = context.mappings()
        jar = context.jar()
        root = context.root
        checks = []
        checks.extend(self._damage_types(bytecode, mappings, jar, root))
        checks.extend(self._farm(bytecode, mappings, root))
        checks.extend(self._random_tick(bytecode, mappings, root))
        checks.extend(self._cauldron(bytecode, mappings, root))
        checks.extend(self._music(bytecode, mappings, root))
        checks.extend(self._blur(bytecode, mappings, jar, root))
        checks.extend(self._end_platform(bytecode, mappings, jar, root))
        checks.extend(self._stonecutting(jar, root))
        checks.extend(self._entities(bytecode, mappings, jar, root))
        checks.extend(self._post_chains(jar, root))
        checks.extend(self._piston(bytecode, mappings, root))
        checks.extend(self._explosion_loot(bytecode, mappings, root))
        return checks

    # ------------------------------------------------------------------
    # damage_type registry + tags
    # ------------------------------------------------------------------

    def _damage_types(self, bytecode, mappings, jar, root):
        checks = []
        try:
            jar_ids = damage_type_ids(bytecode, mappings)
        except Exception as error:  # noqa: BLE001
            return [bad("damage-type-ids", f"DamageTypes.<clinit> unreadable: {error}")]

        data_ids = sorted(
            name[len(DAMAGE_TYPE_DATA):-len(".json")]
            for name in jar.members(DAMAGE_TYPE_DATA)
            if name.endswith(".json")
        )
        checks.append(expect("damage-type-count", len(jar_ids), len(data_ids),
                             "DamageTypes.<clinit> ids vs data/minecraft/damage_type/"))
        checks.append(contains_all("damage-type-ids-data", data_ids, jar_ids))
        if len(set(jar_ids)) != len(jar_ids):
            checks.append(bad("damage-type-ids-unique",
                              f"{len(jar_ids)} registrations, {len(set(jar_ids))} distinct"))
        else:
            checks.append(ok("damage-type-ids-unique", f"{len(jar_ids)} distinct ids"))

        try:
            megu_ids = set(megusrc.const_string_array(
                TEAMS_COMMANDS, "VANILLA_DAMAGE_TYPES", root))
        except megusrc.ContractError as error:
            megu_ids = None
            checks.append(bad("damage-type-ids-megu", str(error)))
        if megu_ids is not None:
            checks.append(contains_all("damage-type-ids-megu", megu_ids, jar_ids))

        # Codec floor: every shipped entry must satisfy the fields the
        # vanilla DamageType codec requires, and Megu's loader must carry the
        # same floors plus the JAR/packs read path.
        violations = []
        scalings = set()
        for name, document in jar.json_members(DAMAGE_TYPE_DATA):
            ident = name[len(DAMAGE_TYPE_DATA):-len(".json")]
            message_id = document.get("message_id")
            exhaustion = document.get("exhaustion")
            scaling = document.get("scaling")
            effects = document.get("effects")
            scalings.add(scaling)
            if not isinstance(message_id, str) or not message_id:
                violations.append(f"{ident}: bad message_id {message_id!r}")
            if not isinstance(exhaustion, (int, float)) or exhaustion != exhaustion:
                violations.append(f"{ident}: bad exhaustion {exhaustion!r}")
            if scaling not in DAMAGE_SCALINGS:
                violations.append(f"{ident}: bad scaling {scaling!r}")
            if effects is not None and effects not in DAMAGE_EFFECTS:
                violations.append(f"{ident}: bad effects {effects!r}")
        if violations:
            checks.append(bad("damage-type-json-codec", "; ".join(violations[:6])))
        else:
            checks.append(ok(
                "damage-type-json-codec",
                f"{len(data_ids)} entries valid; scalings={sorted(s for s in scalings if s)}"))

        try:
            usable = megusrc.block_body(DATAPACK_PARSERS, "fn dyn_damage_type_usable(", root)
            loader = megusrc.block_body(TEAMS_COMMANDS, "fn load_damage_type_facts(", root)
            dyn = megusrc.block_body(DATAPACK, "fn dyn_damage_type(", root)
            teams_text = megusrc.source(TEAMS_COMMANDS, root)
            problems = []
            for token in ('"never"', '"always"', '"when_caused_by_living_non_player"',
                          '"hurt"', '"thorns"', '"drowning"', '"burning"',
                          '"poking"', '"freezing"'):
                if token not in usable:
                    problems.append(f"dyn_damage_type_usable lacks {token}")
            for token in ("minecraft/damage_type/", "dyn_damage_type",
                          "dynamic_registries"):
                if token not in loader:
                    problems.append(f"load_damage_type_facts lacks {token}")
            if "VANILLA_DAMAGE_MESSAGE_IDS" in teams_text:
                problems.append("VANILLA_DAMAGE_MESSAGE_IDS table is back")
            if '"scaling"' not in dyn:
                problems.append("dyn_damage_type does not read `scaling`")
            checks.append(bad("damage-type-loader", "; ".join(problems)) if problems
                          else ok("damage-type-loader",
                                  "JAR + pack driven, codec floor intact"))
        except megusrc.ContractError as error:
            checks.append(bad("damage-type-loader", str(error)))

        # Tag fallback tables vs the JAR's own tag files (nested refs resolved).
        try:
            resolved = damage_type_tag_members(jar)
            problems = []
            for const_name, tag in DT_TAG_FILES.items():
                try:
                    megu_set = set(megusrc.const_string_array(
                        TEAMS_COMMANDS, const_name, root))
                except megusrc.ContractError as error:
                    problems.append(f"{const_name}: {error}")
                    continue
                jar_set = resolved.get(tag, set())
                if megu_set != jar_set:
                    problems.append(
                        f"{const_name}: megu-only={sorted(megu_set - jar_set)[:4]} "
                        f"jar-only={sorted(jar_set - megu_set)[:4]}"
                    )
            checks.append(bad("damage-type-tag-fallbacks", "; ".join(problems))
                          if problems
                          else ok("damage-type-tag-fallbacks",
                                  f"{len(DT_TAG_FILES)} tables match resolved tag files"))
            # `bypasses_shield` = `bypasses_armor` + the two falling-block extras.
            try:
                armor = set(megusrc.const_string_array(
                    TEAMS_COMMANDS, "DT_BYPASSES_ARMOR", root))
                extra = set(megusrc.const_string_array(
                    TEAMS_COMMANDS, "DT_BYPASSES_SHIELD_EXTRA", root))
                shield = resolved.get("bypasses_shield", set())
                checks.append(
                    ok("damage-type-tag-bypasses-shield", f"{len(shield)} members")
                    if armor | extra == shield
                    else bad("damage-type-tag-bypasses-shield",
                             f"armor|extra={sorted(armor | extra)} "
                             f"jar={sorted(shield)}")
                )
            except megusrc.ContractError as error:
                checks.append(bad("damage-type-tag-bypasses-shield", str(error)))
            try:
                order = megusrc.const_string_array(
                    DATAPACK_PARSERS, "DAMAGE_TYPE_TAG_ORDER", root)
                missing = [t for t in order if t not in resolved]
                checks.append(
                    bad("damage-type-tag-order",
                        f"order names absent from JAR: {missing}")
                    if missing
                    else ok("damage-type-tag-order",
                            f"{len(order)} tags, all shipped"))
            except megusrc.ContractError as error:
                checks.append(bad("damage-type-tag-order", str(error)))
        except Exception as error:  # noqa: BLE001
            checks.append(bad("damage-type-tag-fallbacks",
                              f"{type(error).__name__}: {error}"))
        return checks

    # ------------------------------------------------------------------
    # FarmBlock: hydration scan, moisture random tick, fall trample
    # ------------------------------------------------------------------

    def _farm(self, bytecode, mappings, root):
        checks = []
        pos = mappings.obf_class(BLOCK_POS)
        fluid_state = mappings.obf_class(FLUID_STATE)
        block_state = mappings.obf_class(BLOCK_STATE)
        level = mappings.obf_class(LEVEL)
        server_level = mappings.obf_class(SERVER_LEVEL)
        mappings.obf_class(RANDOM_SOURCE)
        game_rules = mappings.obf_class(GAME_RULES)
        water_tags = mappings.obf_class(FLUID_TAGS)
        block_tags = mappings.obf_class(BLOCK_TAGS)

        near_water = method_insns(bytecode, mappings, FARM_BLOCK,
                                  "private static boolean a(dcz, jd)")
        box_calls = _calls(near_water, f"Method {pos}.b:(III)L{pos};")
        bounds = []
        if len(box_calls) == 2:
            first = _ints_in_window(near_water, box_calls[0])
            second = _ints_in_window(near_water, box_calls[1])
            if len(first) >= 3 and len(second) >= 3:
                bounds = [first[-3:], second[-3:]]
        water_field = tag_field_for(bytecode, water_tags, "water")
        jar_scan = (
            bounds == [[-4, 0, -4], [4, 1, 4]]
            and _has_method(near_water, "c", f"(L{pos};L{pos};)Ljava/lang/Iterable;")
            and water_field is not None
            and _has_field(near_water, water_field, "Lawu;", water_tags)
            and _has_method(near_water, "a", "(Lawu;)Z", fluid_state)
        )
        try:
            megu_scan = megusrc.block_body(
                WORLD_MECHANISMS, "fn farmland_near_water(", root)
            megu_scan_ok = all(token in megu_scan for token in (
                "(-4..=4)", "(0..=1)", "(-4..=4)",
                '"minecraft:water"', '"minecraft:flowing_water"'))
        except megusrc.ContractError as error:
            megu_scan_ok = False
            checks.append(bad("farmblock-hydration-box", str(error)))
        checks.append(
            ok("farmblock-hydration-box",
               f"box {bounds}, water tag field {water_field}")
            if jar_scan and megu_scan_ok
            else bad("farmblock-hydration-box",
                     f"bounds={bounds} water_field={water_field} "
                     f"jar_scan={jar_scan} megu_ok={megu_scan_ok}")
        )

        # randomTick: moisture 7 on water/rain, moisture-1 otherwise,
        # turnToDirt when nothing crop-like is above.
        random_tick = method_insns(bytecode, mappings, FARM_BLOCK,
                                   "protected void b(dtc, aqu, jd, ayw)")
        crop_tag = tag_field_for(bytecode, block_tags, "maintains_farmland")
        # `a(dcc,jd)` is the crop-above probe: blockState(pos.above()).is(
        # BlockTags.MAINTAINS_FARMLAND).
        crop_probe = method_insns(bytecode, mappings, FARM_BLOCK,
                                  "private static boolean a(dcc, jd)")
        block_getter = mappings.obf_class("net.minecraft.world.level.BlockGetter")
        tick_facts = {
            "moisture_7": any(i.opcode == "bipush" and i.operand == "7"
                              for i in random_tick),
            "rain_check": _has_method(random_tick, "r", f"(L{pos};)Z",
                                      server_level),
            "near_water_call": _has_method(random_tick, "a", f"(Ldcz;L{pos};)Z"),
            "crop_probe_call": _has_method(random_tick, "a", f"(L{block_getter};L{pos};)Z"),
            "crop_tag": crop_tag is not None
                        and _has_field(crop_probe, crop_tag, "Lawu;", block_tags)
                        and _has(crop_probe, f"{block_getter}.a_:(L{pos};)L{block_state};"),
            "decrement": any(i.opcode == "isub" for i in random_tick),
            "turn_to_dirt": _has_method(
                random_tick, "a", f"(Lbsr;L{block_state};L{level};L{pos};)V"),
        }
        try:
            eval_body = megusrc.block_body(
                WORLD_MECHANISMS, "fn eval_farm_random_tick(", root)
            driver = megusrc.block_body(
                WORLD_MECHANISMS, "fn farmland_random_tick(", root)
            megu_tick = all(token in eval_body for token in (
                "Moisture(7)", "moisture - 1", "TurnToDirt",
                "near_water", "rain_above", "crop_above"))
            megu_tick = megu_tick and all(token in driver for token in (
                "farmland_near_water(", "precipitation_rain_at(",
                "maintains_farmland"))
        except megusrc.ContractError as error:
            megu_tick = False
            checks.append(bad("farmblock-random-tick", str(error)))
        checks.append(
            ok("farmblock-random-tick",
               f"facts={tick_facts} crop_tag={crop_tag}")
            if all(tick_facts.values()) and megu_tick
            else bad("farmblock-random-tick",
                     f"jar={tick_facts} megu_ok={megu_tick}")
        )

        # fallOn trample: `random < distance - 0.5`, living entity,
        # player-or-mobGriefing, width^2 * height > 0.512.
        fall_on = method_insns(bytecode, mappings, FARM_BLOCK,
                               "public void a(dcw, dtc, jd, bsr, float)")
        width_calls = sum(1 for ins in fall_on
                          if ins.method_ref() is not None
                          and ins.method_ref()[1] == "dj"
                          and ins.method_ref()[2] == "()F")
        trample_facts = {
            "threshold": _has(fall_on, "float 0.5f")
                         and _has_op(fall_on, "fcmpg")
                         and _has_op(fall_on, "ifge"),
            "living": _has(fall_on, "class btn"),
            "griefing": _has(fall_on, "class cmx")
                        and _has_field(fall_on, "c", "Ldcs$e;", game_rules),
            "volume": _has(fall_on, "float 0.512f") and width_calls >= 2,
            "turn_to_dirt": _has_method(
                fall_on, "a", f"(Lbsr;L{block_state};L{level};L{pos};)V"),
        }
        try:
            eligible = megusrc.block_body(LANDING, "pub fn eligible(", root)
            megu_trample = all(token in eligible for token in (
                "random < distance - 0.5", "living", "player || mob_griefing",
                "width * width * height > 0.512"))
        except megusrc.ContractError as error:
            megu_trample = False
            checks.append(bad("farmblock-trample", str(error)))
        checks.append(
            ok("farmblock-trample", f"facts={trample_facts}")
            if all(trample_facts.values()) and megu_trample
            else bad("farmblock-trample",
                     f"jar={trample_facts} megu_ok={megu_trample}")
        )
        return checks

    # ------------------------------------------------------------------
    # ChunkMap random-tick range
    # ------------------------------------------------------------------

    def _random_tick(self, bytecode, mappings, root):
        insns = method_insns(bytecode, mappings, CHUNK_MAP, "private boolean c(aqv, dcd)")
        facts = {
            "spectator": _has_method(insns, "R_", "()Z"),
            "distance": _has_method(insns, "a", "(Ldcd;Lbsr;)D"),
            "squared_16384": _has_double(insns, 16384.0),
            "bound": _has_op(insns, "dcmpg") and _has_op(insns, "ifge"),
        }
        try:
            body = megusrc.block_body(
                WORLD_MECHANISMS, "pub(crate) fn chunk_in_random_tick_range(", root)
            megu_ok = all(token in body for token in (
                "16384.0", "spectator", "cx * 16 + 8", "cz * 16 + 8",
                "dx * dx + dz * dz < 16384.0"))
        except megusrc.ContractError as error:
            return [bad("random-tick-range", str(error))]
        return [
            ok("random-tick-range",
               "euclideanDistanceSquared < 16384.0, spectators excluded")
            if all(facts.values()) and megu_ok
            else bad("random-tick-range", f"jar={facts} megu_ok={megu_ok}")
        ]

    # ------------------------------------------------------------------
    # Cauldron precipitation
    # ------------------------------------------------------------------

    def _cauldron(self, bytecode, mappings, root):
        checks = []
        blocks_owner = mappings.obf_class(BLOCKS)
        cauldron_owner = mappings.obf_class(CAULDRON_BLOCK)
        precip_owner = mappings.obf_class(PRECIPITATION)

        chance_fn = method_insns(bytecode, mappings, CAULDRON_BLOCK,
                                 "protected static boolean a(dcw, ddw$c)")
        # Branch order is RAIN (0.05f) then SNOW (0.1f); the ddw$c field refs
        # carry the enum constants in the same order.
        ddw_refs = [ins.field_ref()[0] for ins in chance_fn
                    if ins.field_ref() is not None
                    and ins.field_ref()[1] == f"L{precip_owner};"]
        floats = [c[1] for ins in chance_fn
                  if (c := ins.constant()) is not None and c[0] == "float"]
        chances = dict(zip(ddw_refs, floats)) if len(ddw_refs) == len(floats) == 2 else {}
        # ddw$c.b is RAIN (Blocks registers water_cauldron with it), .c SNOW.
        water_cauldron = block_field_for(bytecode, blocks_owner, "water_cauldron")
        powder_cauldron = block_field_for(
            bytecode, blocks_owner, "powder_snow_cauldron")

        layered = method_insns(bytecode, mappings, LAYERED_CAULDRON,
                               "public void a(dtc, dcw, jd, ddw$c)")
        level_facts = {
            "chance_call": _has_method(
                layered, "a", f"(Ldcw;L{precip_owner};)Z", cauldron_owner),
            "level_cap": any(i.opcode == "iconst_3" for i in layered),
            "precip_match": _has_field(layered, "j", f"L{precip_owner};")
                            and _has_op(layered, "if_acmpeq"),
            "cycle_level": _has_method(layered, "a", "(Lduf;)Ljava/lang/Object;"),
        }
        empty_fill = method_insns(bytecode, mappings, CAULDRON_BLOCK,
                                  "public void a(dtc, dcw, jd, ddw$c)")
        fill_map = {
            "rain_water": water_cauldron is not None
                          and _has_field(empty_fill, water_cauldron, "Ldfy;", blocks_owner),
            "snow_powder": powder_cauldron is not None
                           and _has_field(empty_fill, powder_cauldron, "Ldfy;", blocks_owner),
            "rain_branch": _has_field(empty_fill, "b", f"L{precip_owner};", precip_owner),
            "snow_branch": _has_field(empty_fill, "c", f"L{precip_owner};", precip_owner),
        }
        try:
            fill_body = megusrc.block_body(
                WORLD_MECHANISMS, "pub(crate) fn cauldron_weather_fill(", root)
            megu_fill = all(token in fill_body for token in (
                "CauldronPrecip::Rain => 0.05", "CauldronPrecip::Snow => 0.10",
                "l < 3", "Water(1)", "PowderSnow(1)", "Water(l + 1)",
                "PowderSnow(l + 1)"))
        except megusrc.ContractError as error:
            megu_fill = False
            checks.append(bad("cauldron-precipitation", str(error)))

        jar_chances_ok = chances.get("b") == 0.05 and chances.get("c") == 0.1
        checks.append(
            ok("cauldron-precipitation",
               f"RAIN={chances.get('b')} SNOW={chances.get('c')}; "
               f"level={level_facts} fill={fill_map}")
            if jar_chances_ok and all(level_facts.values())
            and all(fill_map.values()) and megu_fill
            else bad("cauldron-precipitation",
                     f"chances={chances} level={level_facts} fill={fill_map} "
                     f"megu_ok={megu_fill}")
        )
        return checks

    # ------------------------------------------------------------------
    # MusicManager
    # ------------------------------------------------------------------

    def _music(self, bytecode, mappings, root):
        checks = []
        try:
            tracks = music_tracks(bytecode, mappings)
        except Exception as error:  # noqa: BLE001
            return [bad("music-tracks", f"Musics.<clinit> unreadable: {error}")]

        try:
            megu = megu_music_tracks(root)
        except megusrc.ContractError as error:
            megu = {}
            checks.append(bad("music-tracks-megu", str(error)))

        for field, const_name in sorted(MUSIC_FIELD_TO_CONST.items()):
            jar_track = tracks.get(field)
            megu_track = megu.get(const_name)
            checks.append(
                ok(f"music-track-{const_name.lower()}", f"{jar_track}")
                if jar_track is not None and jar_track == megu_track
                else bad(f"music-track-{const_name.lower()}",
                         f"jar={jar_track} megu={megu_track}")
            )

        owner = mappings.obf_class(MUSIC_MANAGER)
        blocks = bytecode.method_blocks(owner)
        ctor = blocks.get("public gva(fgo)", [])
        stop = blocks.get("public void b()", [])
        start = blocks.get("public void a(avm)", [])
        tick = blocks.get("public void a()", [])
        facts = {
            "init_100": any(i.opcode == "bipush" and i.operand == "100"
                            for i in ctor)
                        and _has_field(ctor, "e", "I"),
            "stop_100": any(i.opcode == "bipush" and i.operand == "100"
                            for i in stop)
                         and _has_op(stop, "iadd")
                         and _has_field(stop, "e", "I"),
            "start_max": any(
                (c := i.constant()) is not None and c[0] == "int"
                and c[1] == 2147483647 for i in start),
            "tick_minmax": _has_method(tick, "b", "()I", "avm")
                           and _has_method(tick, "c", "()I", "avm")
                           and _has_method(tick, "a", "(Layw;II)I", "ayo")
                           and _has(tick, "Math.min"),
        }
        try:
            new_body = megusrc.block_body(
                SOUND_ASSETS, "pub fn new(seed: u64) -> Self", root)
            tick_body = megusrc.block_body(
                SOUND_ASSETS, "pub fn tick(&mut self, music: &MusicTrack", root)
            stop_body = megusrc.block_body(
                SOUND_ASSETS,
                "pub fn stop_playing(&mut self) -> Vec<MusicCommand>", root)
            ctx_body = megusrc.block_body(
                SOUND_ASSETS, "pub const fn context_music(", root)
            megu_ok = (
                "next_song_delay: 100" in new_body
                and "i32::MAX" in tick_body and "/ 2" in tick_body
                and "min(" in tick_body
                and "wrapping_add(100)" in stop_body
                and "12000" in ctx_body and "24000" in ctx_body
                and "false" in ctx_body
            )
        except megusrc.ContractError as error:
            megu_ok = False
            checks.append(bad("music-manager-timing", str(error)))
        checks.append(
            ok("music-manager-timing", f"facts={facts}")
            if all(facts.values()) and megu_ok
            else bad("music-manager-timing", f"jar={facts} megu_ok={megu_ok}")
        )
        return checks

    # ------------------------------------------------------------------
    # Menu blur + post chains
    # ------------------------------------------------------------------

    def _blur(self, bytecode, mappings, jar, root):
        checks = []
        document = jar.json("assets/minecraft/shaders/post/blur.json")
        passes = document.get("passes", [])
        jar_dirs = []
        inert_keys = set()
        for pas in passes:
            uniforms = pas.get("uniforms", [])
            blur_dir = next((u for u in uniforms if u.get("name") == "BlurDir"),
                            None)
            if blur_dir is None:
                jar_dirs.append(None)
                continue
            jar_dirs.append(tuple(blur_dir.get("values", [])))
            for key in blur_dir:
                if key not in ("name", "values"):
                    inert_keys.add(key)

        try:
            text = megusrc.source(MENU_BLUR, root)
        except megusrc.ContractError as error:
            return [bad("menu-blur-passes", str(error)),
                    bad("post-chain-uniform-parse", str(error))]
        match = re.search(
            r"MENU_BLUR_PASSES: \[\(f32, f32, f32\); 6\] = \[(.*?)\];",
            text, re.DOTALL)
        megu_passes = []
        if match:
            megu_passes = [tuple(float(v) for v in triple.split(","))
                           for triple in re.findall(r"\(([^)]*)\)",
                                                    match.group(1))]
        megu_dirs = [(x, y) for x, y, _m in megu_passes]
        megu_mults = [m for _x, _y, m in megu_passes]

        jar_ok = (
            len(passes) == 6
            and all(p.get("name") == "box_blur" for p in passes)
            and jar_dirs == [(1.0, 0.0), (0.0, 1.0)] * 3
            and inert_keys == {"RadiusMultiplier"}
        )
        megu_ok = megu_dirs == jar_dirs and megu_mults == [1.0] * 6
        checks.append(
            ok("menu-blur-passes",
               f"{len(passes)} passes, dirs={jar_dirs}, inert={sorted(inert_keys)}")
            if jar_ok and megu_ok
            else bad("menu-blur-passes",
                     f"jar_dirs={jar_dirs} inert={sorted(inert_keys)} "
                     f"megu_dirs={megu_dirs} megu_mults={megu_mults}")
        )

        # The chain parser must ignore the inert sibling keys exactly like
        # vanilla's PostChain.parseUniformNode (name + values only).
        try:
            parse_body = megusrc.block_body(
                POST_CHAIN, "fn parse(document: &str, index: usize", root)
            parse_ok = ('req_str(uniform_value, "name"' in parse_body
                        and 'uniform_value.get("values")' in parse_body
                        and 'get("RadiusMultiplier")' not in parse_body)
        except megusrc.ContractError as error:
            parse_ok = False
            checks.append(bad("post-chain-uniform-parse", str(error)))
        checks.append(
            ok("post-chain-uniform-parse",
               "name+values only; RadiusMultiplier inert")
            if parse_ok
            else bad("post-chain-uniform-parse",
                     "uniform parse reads more than name/values")
        )
        return checks

    def _post_chains(self, jar, root):
        checks = []
        members = [n for n in jar.members("assets/minecraft/shaders/post/")
                   if n.endswith(".json")]
        stems = sorted(n[len("assets/minecraft/shaders/post/"):-len(".json")]
                       for n in members)
        documents = {s: jar.json(f"assets/minecraft/shaders/post/{s}.json")
                     for s in stems}
        pass_names = {p.get("name") for doc in documents.values()
                      for p in doc.get("passes", []) if p.get("name")}

        # The five embedded fallbacks must be the JAR documents verbatim;
        # `transparency` is the one chain with no embedded copy.
        try:
            text = megusrc.source(POST_CHAIN, root)
        except megusrc.ContractError as error:
            return [bad("post-chain-embedded-verbatim", str(error)),
                    bad("post-chain-pass-kinds", str(error)),
                    bad("post-chain-loader", str(error))]
        embedded = {}
        for const_name, body in re.findall(
                r"pub const (VANILLA_\w+_POST_JSON): &str = r#\"(.*?)\"#;",
                text, re.DOTALL):
            stem = const_name[len("VANILLA_"):-len("_POST_JSON")].lower()
            try:
                embedded[stem] = json.loads(body)
            except json.JSONDecodeError:
                embedded[stem] = None
        uncovered = sorted(set(stems) - set(embedded))
        embedded_ok = (
            all(embedded.values())
            and all(embedded.get(stem) == documents.get(stem)
                    for stem in embedded)
            and uncovered == ["transparency"]
        )
        checks.append(
            ok("post-chain-embedded-verbatim",
               f"{len(embedded)} embedded docs identical; uncovered={uncovered}")
            if embedded_ok
            else bad("post-chain-embedded-verbatim",
                     f"embedded={sorted(embedded)} jar={stems} "
                     f"uncovered={uncovered}; a doc differs or a chain lacks one")
        )

        # Every pass program name the JAR chains use must be one the runtime
        # knows, except the transparency chain's first pass.
        try:
            kind_body = megusrc.block_body(
                POST_CHAIN, "fn for_pass_name(name: &str)", root)
            arms = set(re.findall(r'"([a-z_]+)"\s*=>\s*Some\(Self::', kind_body))
        except megusrc.ContractError as error:
            arms = set()
            checks.append(bad("post-chain-pass-kinds", str(error)))
        unsupported = sorted(pass_names - arms)
        checks.append(
            ok("post-chain-pass-kinds",
               f"{len(arms)} kinds; unsupported pass names={unsupported}")
            if arms and unsupported == ["transparency"]
            else bad("post-chain-pass-kinds",
                     f"arms={sorted(arms)} unsupported={unsupported}")
        )

        # The loader must be data-driven: prefix/suffix strip + stem rule.
        try:
            loader = megusrc.block_body(
                POST_CHAIN, "pub fn post_chain_specs_from_entries", root)
            loader_ok = all(token in loader for token in (
                'strip_prefix("assets/minecraft/shaders/post/")',
                'strip_suffix(".json")', "stem.contains('/')"))
        except megusrc.ContractError as error:
            loader_ok = False
            checks.append(bad("post-chain-loader", str(error)))
        checks.append(
            ok("post-chain-loader",
               f"{len(stems)} JAR chains discovered data-driven")
            if loader_ok
            else bad("post-chain-loader",
                     "entry scan does not match the JAR layout")
        )
        return checks

    # ------------------------------------------------------------------
    # End platform + piston + explosion loot
    # ------------------------------------------------------------------

    def _end_platform(self, bytecode, mappings, jar, root):
        checks = []
        owner = mappings.obf_class(END_PLATFORM)
        insns = bytecode.method_blocks(owner).get(
            "public static void a(ddl, jd, boolean)", [])
        blocks_owner = mappings.obf_class(BLOCKS)
        obsidian = block_field_for(bytecode, blocks_owner, "obsidian")
        air = block_field_for(bytecode, blocks_owner, "air")

        # Three nested loops: two -2..2 horizontal, one -1..2 vertical.
        bounds_ok = (
            sum(1 for i in insns if i.opcode == "bipush" and i.operand == "-2") >= 2
            and sum(1 for i in insns if i.opcode == "iconst_2") >= 2
            and sum(1 for i in insns if i.opcode == "iconst_m1") >= 1
            and sum(1 for i in insns if i.opcode == "if_icmpgt") >= 2
            and sum(1 for i in insns if i.opcode == "if_icmpge") >= 1
        )
        obs_field = obsidian is not None and _has_field(
            insns, obsidian, "Ldfy;", blocks_owner)
        air_field = air is not None and _has_field(
            insns, air, "Ldfy;", blocks_owner)
        # `dy == -1` selects obsidian: iconst_m1 feeds an if_icmpne.
        obs_at_bottom = any(
            insns[k].opcode == "iconst_m1"
            and k + 1 < len(insns) and insns[k + 1].opcode == "if_icmpne"
            for k in range(len(insns))
        )
        placed = jar.json(
            "data/minecraft/worldgen/placed_feature/end_platform.json")
        positions = [p.get("positions") for p in placed.get("placement", [])
                     if p.get("type") == "minecraft:fixed_placement"]
        placed_pos = positions[0][0] if positions and positions[0] else None

        try:
            gen_body = megusrc.block_body(FEATURE, "fn gen_end_platform(", root)
            spawn_body = megusrc.block_body(
                PLAY_PROTOCOL, "fn materialize_end_spawn(", root)
            win_text = megusrc.source(WINDOW, root)
            megu_gen = all(token in gen_body for token in (
                "-2i32..=2", "-1i32..3", "dy == -1",
                '"minecraft:obsidian"', '"minecraft:air"'))
            megu_spawn = ("100 + dx" in spawn_body and "48" in spawn_body
                          and "49..=51" in spawn_body)
            landing = re.search(
                r"END_PORTAL_PLATFORM_LANDING: \[f64; 3\] = \[([^\]]+)\]",
                win_text)
            megu_landing = bool(landing) and [
                float(v) for v in landing.group(1).split(",")] == [100.5, 49.0, 0.5]
        except megusrc.ContractError as error:
            megu_gen = megu_spawn = megu_landing = False
            checks.append(bad("end-platform", str(error)))

        jar_ok = (bounds_ok and obs_field and air_field and obs_at_bottom
                  and placed_pos == [100, 49, 0])
        checks.append(
            ok("end-platform",
               f"bounds ok, obsidian={obsidian} air={air} placed={placed_pos}, "
               f"megu gen/spawn/landing={megu_gen}/{megu_spawn}/{megu_landing}")
            if jar_ok and megu_gen and megu_spawn and megu_landing
            else bad("end-platform",
                     f"bounds={bounds_ok} obs={obs_field} air={air_field} "
                     f"bottom={obs_at_bottom} placed={placed_pos} "
                     f"megu={megu_gen}/{megu_spawn}/{megu_landing}")
        )
        return checks

    def _stonecutting(self, jar, root):
        checks = []
        typed = 0
        named = 0
        for name in jar.members("data/minecraft/recipe/"):
            if not name.endswith(".json"):
                continue
            if "stonecutting" in name.rsplit("/", 1)[-1]:
                named += 1
            if jar.json(name).get("type") == "minecraft:stonecutting":
                typed += 1
        checks.append(
            ok("stonecutting-recipe-count",
               f"{typed} typed, {named} name-matched")
            if typed == named and typed > 0
            else bad("stonecutting-recipe-count",
                     f"typed={typed} name-matched={named}")
        )
        try:
            dispatch = megusrc.source(DATAPACK, root)
            loader = megusrc.block_body(DATAPACK, "fn dp_stonecutting(", root)
            table = megusrc.block_body(
                WORKSTATIONS, "fn wm_stonecut_loaded_table(", root)
            ws_text = megusrc.source(WORKSTATIONS, root)
            problems = []
            if '"stonecutting" =>' not in dispatch \
                    or "registry.stonecutting" not in dispatch:
                problems.append("datapack dispatch lost the stonecutting arm")
            for token in ("dp_ingredients", "dp_result_item"):
                if token not in loader:
                    problems.append(f"dp_stonecutting lacks {token}")
            if "registry.stonecutting" not in table:
                problems.append(
                    "wm_stonecut_loaded_table does not read registry.stonecutting")
            if re.search(r"const\s+WM_STONECUT\s*:", ws_text):
                problems.append("hand-written WM_STONECUT table is back")
            checks.append(
                bad("stonecutting-data-driven", "; ".join(problems))
                if problems
                else ok("stonecutting-data-driven",
                        f"{typed} JAR recipes flow through the pack loader")
            )
        except megusrc.ContractError as error:
            checks.append(bad("stonecutting-data-driven", str(error)))
        return checks

    def _entities(self, bytecode, mappings, jar, root):
        checks = []
        try:
            rows, problems = entity_registrations(bytecode, mappings)
        except Exception as error:  # noqa: BLE001
            return [bad("entity-type-roster",
                        f"EntityType.<clinit> unreadable: {error}")]
        if problems:
            checks.append(bad("entity-type-roster", "; ".join(problems[:4])))
        try:
            declared, ids = entity_ids(root)
            id_set = set(ids)
            jar_set = set(rows)
            checks.append(
                ok("entity-type-roster",
                   f"declared={declared} megu={len(id_set)} "
                   f"jar={len(jar_set)} pin={pins.ENTITY_TYPE_COUNT}")
                if declared == len(id_set) == len(jar_set)
                == pins.ENTITY_TYPE_COUNT == len(rows)
                else bad("entity-type-roster",
                         f"declared={declared} megu={len(id_set)} "
                         f"jar={len(jar_set)} pin={pins.ENTITY_TYPE_COUNT}")
            )
            checks.append(
                ok("entity-type-ids-megu", f"{len(id_set)} ids identical")
                if id_set == jar_set
                else contains_all("entity-type-ids-megu", id_set, jar_set)
            )
        except megusrc.ContractError as error:
            checks.append(bad("entity-type-roster", str(error)))
            checks.append(bad("entity-type-ids-megu", str(error)))

        try:
            vt = megusrc.source(VANILLA_JAR_RS, root)
            texture_members = {f"assets/minecraft/textures/{stem}.png"
                               for stem in jar.texture_stems()}
            problems = []
            if "ENTITY_TEXTURE_PATHS" in vt:
                problems.append("ENTITY_TEXTURE_PATHS table is back")
            if "ENTITY_TEXTURE_ALIASES" in vt:
                problems.append("ENTITY_TEXTURE_ALIASES table is back")
            if "fn resolve_entity_texture_member" not in vt:
                problems.append("resolve_entity_texture_member is gone")
            if "fn state_gap_sheet_member" not in vt:
                problems.append("state_gap_sheet_member is gone")
            const_tok = lambda key: re.search(
                rf"""const\s+{key}\s*:\s*(?:&str|char)\s*=\s*(?:"([^"]+)"|'([^']+)')""",
                vt,
            )
            token_defs = {}
            for key in (
                "PAINTING_DEFAULT_VARIANT",
                "PLAYER_DEFAULT_SKIN",
                "FIREBALL_SHEET_ITEM",
                "EYE_OF_ENDER_SHEET_ITEM",
                "TROPICAL_FISH_DEFAULT_SHAPE",
                "MOOSHROOM_SHEET_DIRECTORY",
                "MOOSHROOM_DEFAULT_VARIANT",
            ):
                m = const_tok(key)
                if m is None:
                    problems.append(f"missing state-gap token {key}")
                else:
                    token_defs[key] = m.group(1) or m.group(2)
            state_gap_members = []
            if len(token_defs) == 7:
                state_gap_members = [
                    f"assets/minecraft/textures/painting/{token_defs['PAINTING_DEFAULT_VARIANT']}.png",
                    f"assets/minecraft/textures/entity/player/wide/{token_defs['PLAYER_DEFAULT_SKIN']}.png",
                    "assets/minecraft/textures/block/tnt_side.png",
                    "assets/minecraft/textures/item/splash_potion.png",
                    f"assets/minecraft/textures/item/{token_defs['FIREBALL_SHEET_ITEM']}.png",
                    f"assets/minecraft/textures/item/{token_defs['EYE_OF_ENDER_SHEET_ITEM']}.png",
                    f"assets/minecraft/textures/entity/fish/tropical_{token_defs['TROPICAL_FISH_DEFAULT_SHAPE']}.png",
                    f"assets/minecraft/textures/{token_defs['MOOSHROOM_SHEET_DIRECTORY']}/{token_defs['MOOSHROOM_DEFAULT_VARIANT']}_mooshroom.png",
                ]
                for path in state_gap_members:
                    if path not in texture_members and not jar.has(path):
                        problems.append(f"state-gap sheet {path} absent from JAR")
            stems = _pairs(_const_block(vt, "ENTITY_TEXTURE_DEFAULT_STEM"))
            for entity, stem in stems:
                member = ENTITY_STEM_DIR_OVERRIDES.get(
                    (entity, stem),
                    f"assets/minecraft/textures/entity/{entity}/{stem}.png")
                if not jar.has(member):
                    problems.append(
                        f"default stem {entity}/{stem} -> {member} absent")
            checks.append(
                bad("entity-texture-resolution", "; ".join(problems))
                if problems
                else ok("entity-texture-resolution",
                        f"{len(state_gap_members)} state-gap sheets + {len(stems)} "
                        "default stems verified in JAR")
            )
        except megusrc.ContractError as error:
            checks.append(bad("entity-texture-resolution", str(error)))
        return checks

    def _piston(self, bytecode, mappings, root):
        checks = []
        direction = mappings.obf_class("net.minecraft.core.Direction")
        progress = method_insns(bytecode, mappings, PISTON_MOVING,
                                "public float a(float)")
        travel = method_insns(bytecode, mappings, PISTON_MOVING,
                              "private float e(float)")
        # b/c/d(F) are the three axis projections: step getter j/k/l on the
        # facing direction, times e(a(F)).
        steps = []
        for header, step in (("public float b(float)", "j"),
                             ("public float c(float)", "k"),
                             ("public float d(float)", "l")):
            insns = method_insns(bytecode, mappings, PISTON_MOVING, header)
            steps.append(_has_method(insns, step, "()I", direction)
                         and _has_op(insns, "fmul"))
        facts = {
            "upper_clamp": any(i.opcode == "fconst_1" for i in progress)
                           and _has_op(progress, "fcmpl")
                           and _has_op(progress, "ifle"),
            "lerp": _has_method(progress, "i", "(FFF)F", "ayo"),
            "extending_branch": _has_field(travel, "f", "Z")
                                and sum(1 for i in travel
                                        if i.opcode == "fsub") == 2,
            "step_mul": all(steps)
                        and all(_has_method(
                            method_insns(bytecode, mappings, PISTON_MOVING, h),
                            "e", "(F)F") for h in
                            ("public float b(float)", "public float c(float)",
                             "public float d(float)")),
        }
        try:
            body = megusrc.block_body(
                BER_INSTANCING, "pub fn moving_piston_offset_blocks(", root)
            megu_ok = all(token in body for token in (
                "progress.min(1.0)", "p - 1.0", "1.0 - p",
                "step.map(|v| v * travel)"))
        except megusrc.ContractError as error:
            megu_ok = False
            checks.append(bad("piston-moving-progress", str(error)))
        checks.append(
            ok("piston-moving-progress", f"facts={facts}")
            if all(facts.values()) and megu_ok
            else bad("piston-moving-progress",
                     f"jar={facts} megu_ok={megu_ok}")
        )
        return checks

    def _explosion_loot(self, bytecode, mappings, root):
        checks = []
        condition = method_insns(bytecode, mappings, EXPLOSION_CONDITION,
                                 "public boolean a(err)")
        decay = method_insns(bytecode, mappings, APPLY_EXPLOSION_DECAY,
                             "public cuq a(cuq, err)")
        # `ifnull` jumps to a bare `iconst_1 / ireturn`: no radius -> survive.
        by_offset = {ins.offset: k for k, ins in enumerate(condition)}
        null_survive = False
        for _k, ins in enumerate(condition):
            if ins.opcode != "ifnull" or not ins.operand.isdigit():
                continue
            target = by_offset.get(int(ins.operand))
            if target is None:
                continue
            tail = condition[target:target + 3]
            if [t.opcode for t in tail[:2]] == ["iconst_1", "ireturn"]:
                null_survive = True
                break
        facts = {
            "radius_param": _has_field(condition, "j", "Leuk;")
                            or _has_field(decay, "j", "Leuk;"),
            "inverse": any(i.opcode == "fconst_1" for i in condition)
                      and any(i.opcode == "fdiv" for i in condition),
            "random": _has(condition, "ayw.i:()F"),
            "no_radius_true": null_survive,
            "per_item": _has_method(decay, "H", "()I")
                        and _has_method(decay, "e", "(I)V")
                        and _has_op(decay, "fdiv") and _has_op(decay, "iinc"),
        }
        try:
            survive = megusrc.block_body(CHEST_LOOT, "fn survives_explosion(",
                                         root)
            loot_text = megusrc.source(CHEST_LOOT, root)
            megu_ok = all(token in survive for token in (
                "ctx.explosion_radius", "None => true", "1.0 / radius",
                "next_f32() <="))
            megu_ok = megu_ok and '"survives_explosion" =>' in loot_text \
                and '"explosion_decay" =>' in loot_text \
                and "let threshold = 1.0 / radius;" in loot_text \
                and "for _ in 0..item.count" in loot_text
        except megusrc.ContractError as error:
            megu_ok = False
            checks.append(bad("explosion-loot", str(error)))
        checks.append(
            ok("explosion-loot", f"facts={facts}")
            if all(facts.values()) and megu_ok
            else bad("explosion-loot", f"jar={facts} megu_ok={megu_ok}")
        )
        return checks
