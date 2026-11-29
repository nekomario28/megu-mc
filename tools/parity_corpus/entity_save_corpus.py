# SPDX-License-Identifier: LGPL-3.0-or-later
"""Entity/save corpus: EntityType dimensions, map decorations and colours, DataVersion.

None of these facts is a JSON member: vanilla declares them in code, so the
corpus reads them out of the pinned JAR's `EntityType.<clinit>`,
`MapDecorationTypes.<clinit>` and `MapColor`'s field list, resolved through the
pinned mappings and disassembled by `javap`.

`EntityType.<clinit>` is one straight-line registration per entity:

    ldc "allay"                        the id, kept on the stack for register()
    invokedynamic create               the factory
    getstatic MobCategory
    invokestatic Builder.of
    ldc 0.35f / ldc 0.6f
    invokevirtual Builder.sized(FF)    the dimensions
    ...
    invokestatic register
    putstatic <field>                  the end of the block

so a block's single string is its id and its `sized` floats are its width and
height. Anything else — two ids, no `sized`, two `sized` calls — is reported as
a divergence instead of being guessed at.

The id set is then cross-checked against the JAR's own `tags/entity_type/*.json`
and the decoration count against the `map_decorations` atlas, so a reader that
drifted cannot agree with itself.
"""

import json
from pathlib import Path

from . import megusrc, pins
from .bytecode import simple_type
from .corpus import Corpus, bad, corpus, expect, ok
from .texture_atlas_corpus import resolve_atlas

ENTITY_TYPE = "net.minecraft.world.entity.EntityType"
ENTITY_BUILDER = "net.minecraft.world.entity.EntityType$Builder"
MAP_DECORATION_TYPES = "net.minecraft.world.level.saveddata.maps.MapDecorationTypes"
MAP_DECORATION_TYPE = "net.minecraft.world.level.saveddata.maps.MapDecorationType"
MAP_COLOR = "net.minecraft.world.level.material.MapColor"
HOLDER = "net.minecraft.core.Holder"

ENTITY_TAGS = "data/minecraft/tags/entity_type/"
MAP_DECORATION_ATLAS = "assets/minecraft/atlases/map_decorations.json"
WORLD_ARTIFACT = "assets/vanilla_world_facts_1211.json"
MAP_COLOR_ARTIFACT = "assets/map_colors_1211.json"

#: Dimensions every entity registration states, quoted from the JAR's
#: `sized(width, height)` arguments. Three shapes: a tiny passenger, a full cube,
#: and the one entry whose height is five times its width.
DIMENSION_ANCHORS = {
    "allay": (0.35, 0.6),
    "area_effect_cloud": (6.0, 0.5),
    "armadillo": (0.7, 0.65),
}


def entity_registrations(bytecode, mappings):
    """`{id: (width, height)}` for every `EntityType.<clinit>` registration."""
    owner = mappings.obf_class(ENTITY_TYPE)
    builder = mappings.obf_class(ENTITY_BUILDER)
    sized_descriptor = f"(FF)L{builder};"
    rows = {}
    problems = []
    identifiers = []
    floats = []
    sized = []
    for instruction in bytecode.method_blocks(owner).get("static {}", []):
        constant = instruction.constant()
        if constant is not None:
            if constant[0] == "string":
                identifiers.append(constant[1])
            elif constant[0] == "float":
                floats.append(constant[1])
            continue
        ref = instruction.method_ref()
        if ref is not None:
            if ref[0] == builder and ref[2] == sized_descriptor and len(floats) >= 2:
                sized.append((floats[-2], floats[-1]))
            floats = []
            continue
        if instruction.opcode != "putstatic":
            continue
        field = instruction.field_ref()
        if field is None or field[1] != f"L{owner};":
            continue
        if len(identifiers) != 1:
            problems.append(f"registration with {len(identifiers)} ids: {identifiers[:3]}")
        elif not sized:
            problems.append(f"minecraft:{identifiers[0]} is registered without `sized`")
        elif len(sized) > 1:
            problems.append(f"minecraft:{identifiers[0]} calls `sized` {len(sized)} times")
        else:
            rows["minecraft:" + identifiers[0]] = sized[0]
        identifiers = []
        sized = []
    return rows, problems


def registry_fields(bytecode, mappings):
    """`{role: declared field count}` for the registries whose size is a fact.

    `MapDecorationTypes` holds one `Holder<MapDecorationType>` per icon, so the
    count has to match the *generic argument* as well as the erasure: a
    `Holder<Something>` field is not a decoration.
    """
    decoration_owner = mappings.obf_class(MAP_DECORATION_TYPES)
    decoration_type = mappings.obf_class(MAP_DECORATION_TYPE)
    holder_owner = mappings.obf_class(HOLDER)
    color_owner = mappings.obf_class(MAP_COLOR)
    decorations = [name for kind, name in bytecode.declared_fields(decoration_owner)
                   if simple_type(kind) == holder_owner
                   and f"<{decoration_type}>" in kind]
    colors = [name for kind, name in bytecode.declared_fields(color_owner)
              if simple_type(kind) == color_owner]
    decoration_writes = [
        instruction for instruction in bytecode.method_blocks(decoration_owner).get("static {}", [])
        if instruction.opcode == "putstatic"
        and (instruction.field_ref() or (None, ""))[1] == f"L{holder_owner};"
    ]
    return {
        "decorations": len(decorations),
        "decoration_writes": len(decoration_writes),
        "colors": len(colors),
    }


def tag_members(payload):
    """The plain ids a tag `values` array names, skipping `#tag` references."""
    names = set()
    for value in payload.get("values", []) or []:
        identifier = value if isinstance(value, str) else (value or {}).get("id", "")
        if identifier and not identifier.startswith("#"):
            names.add(identifier)
    return names


def _artifact_dir(root):
    """The tree the generated artifacts live under, JAR-only runs use the repo."""
    return Path(root) if root is not None else megusrc.ROOT


@corpus
class EntitySaveCorpus(Corpus):
    name = "entity_save"
    title = "EntityType dimensions, map decorations, map colours, DataVersion"
    needs = ("jar", "mappings")

    def run(self, context):
        jar = context.jar()
        bytecode = context.bytecode()
        checks = [self._data_version(jar, context.root)]
        rows, problems = entity_registrations(bytecode, context.mappings())
        checks.extend(self._entities(jar, rows, problems))
        checks.append(self._entity_tags(jar, rows))
        checks.extend(self._registries(jar, bytecode, context.mappings()))
        checks.append(self._artifact(jar, context.root, rows))
        return checks

    def _data_version(self, jar, root):
        version = jar.version()
        world_version = version.get("world_version")
        protocol = version.get("protocol_version")
        try:
            declared = megusrc.data_version(root)
        except megusrc.ContractError as error:
            return bad("data-version", str(error))
        problems = []
        if world_version != pins.DATA_VERSION:
            problems.append(f"jar world_version {world_version} != {pins.DATA_VERSION}")
        if protocol != pins.PROTOCOL_VERSION:
            problems.append(f"jar protocol_version {protocol} != {pins.PROTOCOL_VERSION}")
        if declared != world_version:
            problems.append(f"Megu META_V1_21_1.data_version {declared} != jar {world_version}")
        if problems:
            return bad("data-version", "; ".join(problems))
        return ok("data-version", f"{version.get('id')}: data {world_version}, protocol {protocol}, "
                                 f"Megu meta agrees")

    def _entities(self, jar, rows, problems):
        checks = []
        if problems:
            checks.append(bad("entity-type-registrations", "; ".join(problems[:6])))
        checks.append(expect("entity-type-count", len(rows), pins.ENTITY_TYPE_COUNT,
                             "every EntityType registered through Builder.sized"))
        anchors = {f"minecraft:{name}": rows.get(f"minecraft:{name}")
                   for name in DIMENSION_ANCHORS}
        wanted = {f"minecraft:{name}": value for name, value in DIMENSION_ANCHORS.items()}
        checks.append(expect("entity-dimension-anchors", anchors, wanted,
                             "sized(width, height) as compiled"))
        # Vanilla's marker family (`marker`, `interaction`, the display entities)
        # is genuinely dimensionless: `sized(0.0F, 0.0F)`. Anything negative, or
        # wider than the largest real hitbox, is a misread constant.
        bad_dimensions = sorted(name for name, (width, height) in rows.items()
                                if not (0 <= width <= 16 and 0 <= height <= 16))
        empty = sorted(name for name, (width, height) in rows.items()
                       if width == 0 or height == 0)
        if bad_dimensions:
            checks.append(bad("entity-dimensions-sane",
                              f"{len(bad_dimensions)} entities outside [0, 16]: "
                              + ", ".join(bad_dimensions[:6])))
        else:
            checks.append(ok("entity-dimensions-sane",
                             f"{len(rows)} entities, every width and height in [0, 16]; "
                             f"dimensionless: {len(empty)} ({', '.join(empty[:4])}"
                             f"{', ...' if len(empty) > 4 else ''})"))
        return checks

    def _entity_tags(self, jar, rows):
        """Every id the JAR's entity tags name must be a registration the reader saw."""
        members = [name for name in jar.members(ENTITY_TAGS) if name.endswith(".json")]
        if not members:
            return bad("entity-tag-ids", f"no {ENTITY_TAGS}*.json in the JAR")
        tagged = set()
        for member in members:
            tagged.update(tag_members(jar.json(member)))
        if not tagged:
            return bad("entity-tag-ids", f"{len(members)} entity tags name no plain ids")
        unknown = sorted(tagged - set(rows))
        if unknown:
            return bad("entity-tag-ids",
                       f"{len(unknown)} tag member(s) are not registrations the reader saw: "
                       + ", ".join(unknown[:8]))
        return ok("entity-tag-ids",
                  f"{len(members)} entity tags name {len(tagged)} ids, all registered")

    def _registries(self, jar, bytecode, mappings):
        checks = []
        counts = registry_fields(bytecode, mappings)
        checks.append(expect("map-decoration-count", counts["decorations"],
                             pins.MAP_DECORATION_COUNT,
                             "MapDecorationTypes holds one Holder<MapDecorationType> per icon"))
        checks.append(expect("map-decoration-writes", counts["decoration_writes"],
                             pins.MAP_DECORATION_COUNT,
                             "the same count in <clinit>, so no field is a non-registration"))
        checks.append(expect("map-color-count", counts["colors"], pins.MAP_COLOR_ENTRIES,
                             "MapColor's static instances; slots 62 and 63 carry no colour"))
        atlas = jar.json(MAP_DECORATION_ATLAS)
        sources = atlas.get("sources", []) or []
        directories = [source for source in sources if source.get("type") == "directory"]
        sprites, absent = resolve_atlas(jar.texture_stems(), sources)
        if not directories:
            checks.append(bad("map-decoration-atlas",
                              f"{MAP_DECORATION_ATLAS} has no directory source"))
        elif absent:
            checks.append(bad("map-decoration-atlas",
                              f"{MAP_DECORATION_ATLAS} names missing textures: {absent[:4]}"))
        elif len(sprites) != pins.MAP_DECORATION_COUNT:
            checks.append(bad("map-decoration-atlas",
                              f"{MAP_DECORATION_ATLAS} feeds {len(sprites)} sprites, expected "
                              f"{pins.MAP_DECORATION_COUNT} (one per registered decoration)"))
        else:
            checks.append(ok("map-decoration-atlas",
                             f"{MAP_DECORATION_ATLAS} feeds {len(sprites)} sprites, matching the "
                             f"{pins.MAP_DECORATION_COUNT} registrations"))
        return checks

    def _artifact(self, jar, root, rows):
        """Cross-check the generated artifacts when this checkout has them."""
        base = _artifact_dir(root)
        world = base / WORLD_ARTIFACT
        colors = base / MAP_COLOR_ARTIFACT
        problems = []
        checked = []
        if world.is_file():
            try:
                document = json.loads(world.read_text(encoding="utf-8"))
                entity_section = document["entity_types"]
                entries = (
                    entity_section.get("entries", entity_section)
                    if isinstance(entity_section, dict)
                    else entity_section
                )
                decorations_raw = document["map_decorations"]
                decorations = (
                    decorations_raw.get("entries", decorations_raw)
                    if isinstance(decorations_raw, dict)
                    else decorations_raw
                )
            except (OSError, KeyError, TypeError, ValueError) as error:
                problems.append(f"{WORLD_ARTIFACT}: {error}")
            else:
                count = len(entries) if isinstance(entries, (list, dict)) else -1
                if count != pins.ENTITY_TYPE_COUNT:
                    problems.append(f"{WORLD_ARTIFACT}: {count} entity rows, "
                                    f"expected {pins.ENTITY_TYPE_COUNT}")
                by_id = (
                    entries
                    if isinstance(entries, dict)
                    else {
                        row["id"]: row
                        for row in entries
                        if isinstance(row, dict) and isinstance(row.get("id"), str)
                    }
                    if isinstance(entries, list)
                    else {}
                )
                for identifier, value in sorted(by_id.items()):
                    want = rows.get(identifier)
                    if want is None:
                        problems.append(f"{WORLD_ARTIFACT}: {identifier} is not a JAR entity")
                        continue
                    got = ((value.get("width"), value.get("height"))
                           if isinstance(value, dict) else None)
                    if got != want:
                        problems.append(f"{WORLD_ARTIFACT}: {identifier} {got} != {want}")
                decorations_len = len(decorations) if isinstance(decorations, (list, dict)) else -1
                if decorations_len != pins.MAP_DECORATION_COUNT:
                    problems.append(f"{WORLD_ARTIFACT}: {decorations_len} map decorations, "
                                    f"expected {pins.MAP_DECORATION_COUNT}")
                checked.append(str(WORLD_ARTIFACT))
        if colors.is_file():
            try:
                document = json.loads(colors.read_text(encoding="utf-8"))
                slots = document.get("palette_slots")
                materials = document.get("material_rgb")
            except (OSError, ValueError) as error:
                problems.append(f"{MAP_COLOR_ARTIFACT}: {error}")
            else:
                if slots != pins.MAP_COLOR_SLOTS:
                    problems.append(f"{MAP_COLOR_ARTIFACT}: palette_slots {slots} != "
                                    f"{pins.MAP_COLOR_SLOTS}")
                if not isinstance(materials, list) or len(materials) != pins.MAP_COLOR_SLOTS:
                    problems.append(f"{MAP_COLOR_ARTIFACT}: material_rgb is not "
                                    f"{pins.MAP_COLOR_SLOTS} slots")
                else:
                    present = [value for value in materials if value is not None]
                    if len(present) != pins.MAP_COLOR_ENTRIES:
                        problems.append(f"{MAP_COLOR_ARTIFACT}: {len(present)} coloured slots, "
                                        f"expected {pins.MAP_COLOR_ENTRIES}")
                checked.append(str(MAP_COLOR_ARTIFACT))
        if problems:
            return bad("entity-save-artifact", "; ".join(problems[:8]))
        if not checked:
            return ok("entity-save-artifact",
                      f"{WORLD_ARTIFACT} and {MAP_COLOR_ARTIFACT} absent; JAR-only run")
        return ok("entity-save-artifact", f"verified {', '.join(checked)} against the JAR")


__all__ = ["DIMENSION_ANCHORS", "EntitySaveCorpus", "entity_registrations", "registry_fields"]
