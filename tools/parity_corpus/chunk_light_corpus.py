# SPDX-License-Identifier: LGPL-3.0-or-later
"""Chunk/light corpus: the light window, its dimensions, and the biome colour facts.

Light is the seam where an off-by-one costs a whole section of sky: the server
sends `getSectionsCount() + 2` nibble arrays from `getMinLightSection()`, and a
port that anchors at `min_y` instead of `min_y - 16` shifts every array up one.
So the corpus pins the window arithmetic against the JAR's own `dimension_type`
JSON, then re-derives it through three documented tops (63 -> 9, 64 -> 10,
191 -> 17) that a `+ 2` or a `0`-based window cannot satisfy.

The biome half is the data the client colours the sky and fog with. Every biome
JSON in the JAR is read, its four effects colours are checked against
`BiomeVisual`'s required keys, and the `#is_end` tag is used to prove the one
invariant the numbers carry: only the End biomes paint a black sky, because only
the End has no skylight.
"""

import json
from pathlib import Path

from . import megusrc, pins
from .corpus import Corpus, bad, corpus, expect, ok

DIMENSION_TYPES = "data/minecraft/dimension_type/"
BIOMES = "data/minecraft/worldgen/biome/"
BIOME_TAGS = "data/minecraft/tags/worldgen/biome/"
WORLD_ARTIFACT = Path("assets/vanilla_world_facts_1211.json")
EFFECT_COLORS = ("sky_color", "fog_color", "water_color", "water_fog_color")
CLIMATE_KEYS = ("temperature", "downfall", "has_precipitation")
#: Dimension ids whose light window the corpus re-derives, with the engine's
#: light-section count (`getSectionsCount() + 2`).
EXPECTED_LIGHT_SECTIONS = {
    "overworld": 26,
    "overworld_caves": 26,
    "the_nether": 18,
    "the_end": 18,
}


def light_window(top, min_y=-64):
    """`LevelLightEngine`'s light-section window for a chunk reaching `top`.

    `getMinLightSection()` is `min_y - 16`, and light section `i` covers
    `[min_y - 16 + 16i, min_y - 16 + 16i + 16)`, so the sections a chunk needs
    are `0 .. ((top - (min_y - 16)) // 16) + 1`. With `min_y = -64` that is the
    familiar `((top + 80) / 16) + 1`.
    """
    return (top - (min_y - 16)) // 16 + 1


@corpus
class ChunkLightCorpus(Corpus):
    name = "chunk_light"
    title = "light window arithmetic, dimension sections, biome colours"
    needs = ("jar",)

    def run(self, context):
        jar = context.jar()
        checks = []
        checks.append(self._window_anchors())
        checks.append(self._window_shape())
        checks.extend(self._dimension_sections(jar))
        checks.append(self._megu_light_contract(context.root))
        checks.extend(self._biomes(jar))
        checks.append(self._biome_tags(jar))
        checks.append(self._artifact(jar, context.root))
        return checks

    def _window_anchors(self):
        measured = {top: light_window(top) for top in pins.LIGHT_WINDOW_ANCHORS}
        return expect("light-window-anchors", measured, dict(pins.LIGHT_WINDOW_ANCHORS),
                      "the documented vanilla window lengths for top 63/64/191")

    def _window_shape(self):
        problems = []
        for top in (pins.LIGHT_MIN_Y, -64, -49, 0, 63, 64, 191, 319):
            length = light_window(top)
            first = pins.LIGHT_MIN_Y
            last = first + 16 * (length - 1)
            if last > top:
                problems.append(f"top {top}: window ends at {last}, past the chunk top")
            if last + 16 <= top:
                problems.append(f"top {top}: window ends at {last}, before the chunk top")
            if length < 1:
                problems.append(f"top {top}: empty window")
        for top in range(-80, 320):
            if light_window(top + 16) != light_window(top) + 1:
                problems.append(f"top {top}: a 16-block rise did not add exactly one section")
                break
            if light_window(top + 1) < light_window(top):
                problems.append(f"top {top}: the window shrank as the chunk grew")
                break
        if problems:
            return bad("light-window-shape", "; ".join(problems[:4]))
        return ok("light-window-shape",
                  "contiguous from light_min_y, ends inside the top section, "
                  "monotone, +1 section per 16 blocks")

    def _dimension_sections(self, jar):
        checks = []
        members = [name for name in jar.members(DIMENSION_TYPES) if name.endswith(".json")]
        checks.append(expect("dimension-type-count", len(members), pins.DIMENSION_TYPE_COUNT,
                             "1.21.1 declares four dimension types"))
        rows = {}
        for member in members:
            identifier = member[len(DIMENSION_TYPES):-len(".json")]
            rows[identifier] = jar.json(member)
        checks.append(expect("dimension-type-ids", sorted(rows), sorted(EXPECTED_LIGHT_SECTIONS)))
        problems = []
        engine = {}
        for identifier, row in sorted(rows.items()):
            min_y = row.get("min_y")
            height = row.get("height")
            if not isinstance(min_y, int) or not isinstance(height, int):
                problems.append(f"{identifier}: min_y/height are not integers")
                continue
            sections = height // 16
            count = sections + 2
            top = min_y + height - 1
            window = light_window(top, min_y)
            engine[identifier] = count
            if window + 1 != count:
                problems.append(
                    f"{identifier}: window({top}) = {window} but the engine sends {count} "
                    f"(expected window + 1 for the section above the world)")
            if count != EXPECTED_LIGHT_SECTIONS[identifier]:
                problems.append(f"{identifier}: {count} light sections, expected "
                                f"{EXPECTED_LIGHT_SECTIONS[identifier]}")
            if row.get("has_skylight") is not True and row.get("has_skylight") is not False:
                problems.append(f"{identifier}: has_skylight is not a boolean")
        checks.append(bad("dimension-light-sections", "; ".join(problems)) if problems
                      else ok("dimension-light-sections",
                              ", ".join(f"{name}={count}" for name, count in sorted(engine.items()))
                              + "; window(max_y) + 1 == sections + 2"))
        return checks

    def _megu_light_contract(self, root):
        wanted = {
            "sections": "self.height() / 16",
            "light_sections": "(self.sections() + 2) as usize",
            "light_min_y": "self.min_y() - 16",
        }
        try:
            measured = megusrc.light_section_contract(root)
        except megusrc.ContractError as error:
            return bad("megu-light-sections", str(error))
        return expect("megu-light-sections", measured, wanted,
                      "DimId must keep LevelLightEngine's three arithmetic expressions")

    def _biomes(self, jar):
        checks = []
        members = [name for name in jar.members(BIOMES) if name.endswith(".json")]
        checks.append(expect("biome-count", len(members), pins.BIOME_COUNT,
                             "the 1.21.1 biome registry is 64 entries"))
        identities = [name[len(BIOMES):-len(".json")] for name in members]
        checks.append(expect("biome-ids-unique", len(set(identities)), pins.BIOME_COUNT,
                             "no biome file may shadow another"))
        problems = []
        effects = {}
        modifiers = set()
        for member, identity in zip(members, identities):
            row = jar.json(member)
            block = row.get("effects")
            if not isinstance(block, dict):
                problems.append(f"minecraft:{identity}: no effects object")
                continue
            effects[identity] = block
            colors = {}
            for key in EFFECT_COLORS:
                value = block.get(key)
                if not isinstance(value, int) or isinstance(value, bool):
                    problems.append(f"minecraft:{identity}: effects.{key} is not an integer")
                    continue
                if not 0 <= value <= 0xFFFFFF:
                    problems.append(f"minecraft:{identity}: effects.{key} = {value} is not 0xRRGGBB")
                colors[key] = value
            for key in CLIMATE_KEYS:
                if key not in row:
                    problems.append(f"minecraft:{identity}: no climate key {key}")
            modifiers.add(block.get("grass_color_modifier", "none"))
        stray = sorted(modifiers - pins.GRASS_COLOR_MODIFIERS)
        if stray:
            problems.append(f"grass_color_modifier outside GrassColorModifier: {stray}")
        checks.append(bad("biome-effects", "; ".join(problems[:8])) if problems
                      else ok("biome-effects",
                              f"{len(effects)} biomes, four effects colours each in 0xRRGGBB, "
                              f"climate triple present, modifiers {sorted(modifiers)}"))
        plains = {key: effects.get("plains", {}).get(key) for key in EFFECT_COLORS}
        checks.append(expect("biome-plains-colors", plains, dict(pins.PLAINS_COLORS),
                             "the plains effect colours every plains variant shares"))
        return checks

    def _biome_tags(self, jar):
        """`#is_end` is exactly the set of biomes that paint a black sky."""
        try:
            blocks = {
                tag: jar.json(BIOME_TAGS + tag + ".json").get("values", [])
                for tag in ("is_overworld", "is_nether", "is_end")
            }
        except (AttributeError, KeyError) as error:
            return bad("biome-dimension-tags", f"biome dimension tags unreadable: {error}")
        endif = {value.split(":")[-1] for value in blocks["is_end"]}
        nether = {value.split(":")[-1] for value in blocks["is_nether"]}
        if endif & nether:
            return bad("biome-dimension-tags", f"a biome is both End and Nether: {sorted(endif & nether)}")
        dimmed = set()
        for values in blocks.values():
            dimmed.update(value.split(":")[-1] for value in values)
        biomes = {name[len(BIOMES):-len(".json")] for name in jar.members(BIOMES)}
        unlisted = biomes - dimmed
        problems = []
        if len(unlisted) != 1:
            problems.append(f"expected one biome outside the three dimension tags "
                            f"(the_void), found {sorted(unlisted)}")
        black = set()
        for biome in sorted(biomes):
            sky = jar.json(BIOMES + biome + ".json")["effects"].get("sky_color")
            if sky == 0:
                black.add(biome)
        if black != endif:
            problems.append(f"black-sky biomes {sorted(black)} != #is_end {sorted(endif)}")
        if problems:
            return bad("biome-dimension-tags", "; ".join(problems))
        return ok("biome-dimension-tags",
                  f"#is_overworld={len(blocks['is_overworld'])} "
                  f"#is_nether={len(nether)} #is_end={len(endif)} "
                  f"unlisted={sorted(unlisted)}; black sky <=> #is_end")

    def _artifact(self, jar, root):
        """Cross-check the generated artifact when this checkout has one.

        `assets/**` is generated and gitignored, so its absence is normal and
        must not read as a pass: the check says which path it looked at and
        that the JAR was the only oracle this run.
        """
        base = Path(root) if root is not None else Path(__file__).resolve().parents[2]
        path = base / WORLD_ARTIFACT
        if not path.is_file():
            return ok("biome-artifact", f"{WORLD_ARTIFACT} absent; JAR-only run")
        try:
            payload = json.loads(path.read_text(encoding="utf-8"))
            section = payload["biome_visuals"]
            entries = section["entries"]
        except (OSError, KeyError, TypeError, json.JSONDecodeError) as error:
            return bad("biome-artifact", f"{WORLD_ARTIFACT} unreadable: {error}")
        problems = []
        if section.get("count") != len(entries):
            problems.append(f"count {section.get('count')} disagrees with {len(entries)} entries")
        jar_ids = {"minecraft:" + name[len(BIOMES):-len(".json")] for name in jar.members(BIOMES)}
        missing = sorted(jar_ids - set(entries))
        extra = sorted(set(entries) - jar_ids)
        if missing:
            problems.append(f"{len(missing)} biomes missing from the artifact: {missing[:6]}")
        if extra:
            problems.append(f"{len(extra)} artifact biomes are not in the JAR: {extra[:6]}")
        for identifier in sorted(jar_ids & set(entries)):
            block = jar.json(BIOMES + identifier.split(":")[1] + ".json")["effects"]
            entry = entries[identifier]
            for key in EFFECT_COLORS:
                if entry.get(key) != block.get(key):
                    problems.append(f"{identifier}: {key} artifact {entry.get(key)} "
                                    f"!= jar {block.get(key)}")
        if problems:
            return bad("biome-artifact", "; ".join(problems[:8]))
        return ok("biome-artifact", f"{len(entries)} biomes match the JAR's effects colours")


__all__ = ["ChunkLightCorpus", "light_window"]
