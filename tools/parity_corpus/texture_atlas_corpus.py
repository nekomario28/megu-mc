# SPDX-License-Identifier: LGPL-3.0-or-later
"""Texture atlas corpus: every atlas source must resolve to a real PNG in the JAR.

An atlas is the one place where a mistyped sprite name is invisible until a
block renders as the missing-texture checkerboard. So this corpus walks all 14
`assets/minecraft/atlases/*.json`, resolves every source of all five kinds —
`single`, `directory`, `filter`, `unstitch`, `paletted_permutations` — and
requires **zero missing sprites**, plus a per-atlas sprite count so a walker
that silently matches nothing cannot report a vacuous success.

Beyond existence it checks the things the client's stitcher asserts and a pack
would fail on: duplicate sprite names inside one atlas, a referenced texture
that is not actually a PNG, a `unstitch` region that falls outside its sheet,
and a `paletted_permutations` palette whose pixels do not line up with the
palette key. All four are read from the PNG's IHDR through `Jar.png_size`.
"""

import re

from . import pins
from .corpus import Corpus, bad, corpus, expect, ok

ATLASES = "assets/minecraft/atlases/"


def _stem(resource):
    """`entity/bell/bell_body` -> the texture stem the JAR keys by."""
    return resource.removesuffix(".png")


def directory_entries(stems, source):
    """`(sprite names, texture stems)` for a `directory` source.

    A sprite name is the prefix plus the path below `source`, and the texture it
    draws is the enumerated stem: the two differ whenever `prefix` is not
    `source + "/"` (`gui.json` uses `""`, so its sprites lose their folder).
    """
    base = str(source.get("source", "")).rstrip("/")
    prefix = source.get("prefix")
    if prefix is None:
        prefix = base + "/"
    entries = [(prefix + stem[len(base) + 1:], stem) for stem in sorted(stems)
               if stem.startswith(base + "/")]
    return [name for name, _ in entries], [stem for _, stem in entries]


def directory_sprites(stems, source):
    """`(sprite names, missing)` for a `directory` source."""
    names, _textures = directory_entries(stems, source)
    return names, []


def _resolve(stems, source):
    """`(sprite names, missing resources, backing textures)` for one source."""
    kind = source.get("type")
    if kind == "directory":
        names, textures = directory_entries(stems, source)
        return names, [], textures
    if kind == "single":
        resource = _stem(str(source.get("resource", "")))
        return [resource], ([] if resource in stems else [resource]), [resource]
    if kind == "paletted_permutations":
        names = []
        missing = []
        textures = []
        for resource in source.get("textures", []) or []:
            resource = _stem(resource)
            names.append(resource)
            textures.append(resource)
            if resource not in stems:
                missing.append(resource)
        key = _stem(str(source.get("palette_key", "")))
        textures.append(key)
        if key not in stems:
            missing.append(key)
        for palette in (source.get("permutations", {}) or {}).values():
            palette = _stem(palette)
            textures.append(palette)
            if palette not in stems:
                missing.append(palette)
        return names, missing, textures
    if kind == "unstitch":
        resource = _stem(str(source.get("resource", "")))
        regions = source.get("regions", []) or []
        names = [_stem(str(region.get("sprite", ""))) for region in regions]
        return names, ([] if resource in stems else [resource]), [resource]
    if kind == "filter":
        pattern = str(source.get("pattern", ""))
        directory = source.get("directory")
        try:
            matcher = re.compile(pattern)
        except re.error:
            return [], [f"filter:{pattern}"], []
        matches = []
        for stem in sorted(stems):
            if directory and not stem.startswith(str(directory).rstrip("/") + "/"):
                continue
            if matcher.fullmatch(stem) or matcher.match(stem):
                matches.append(stem)
        return matches, [], matches
    return [], [f"unknown-source:{kind}"], []


def resolve_source(stems, source):
    """`(sprite names, missing resource names)` for one atlas source."""
    names, missing, _textures = _resolve(stems, source)
    return names, missing


def resolve_atlas(stems, sources):
    """`(sprite names, missing resources)` for one atlas's whole source list."""
    names = []
    missing = []
    for source in sources:
        produced, absent, _textures = _resolve(stems, source)
        names.extend(produced)
        missing.extend(absent)
    return names, missing


def atlas_textures(stems, sources):
    """Every texture stem one atlas's sources read, sprites and palettes alike."""
    textures = []
    for source in sources:
        _names, _missing, backing = _resolve(stems, source)
        textures.extend(backing)
    return textures


@corpus
class TextureAtlasCorpus(Corpus):
    name = "texture_atlas"
    title = "every atlas source resolving to a real PNG, 0 missing sprites"
    needs = ("jar",)

    def run(self, context):
        jar = context.jar()
        stems = jar.texture_stems()
        members = [name for name in jar.members(ATLASES) if name.endswith(".json")]
        checks = [expect("atlas-count", len(members), pins.ATLAS_COUNT,
                         "assets/minecraft/atlases holds the 1.21.1 atlas set")]
        if not stems:
            checks.append(bad("atlas-texture-tree", "the JAR ships no textures at all"))
            return checks
        checks.append(ok("atlas-texture-tree", f"{len(stems)} texture stems in the JAR"))
        per_atlas = {}
        resolved = {}
        kinds = set()
        missing = []
        duplicates = []
        for member in members:
            identifier = member[len(ATLASES):-len(".json")]
            payload = jar.json(member)
            sources = payload.get("sources")
            if not isinstance(sources, list) or not sources:
                missing.append(f"{identifier}: no `sources` array")
                continue
            kinds.update(source.get("type") for source in sources)
            names, absent = resolve_atlas(stems, sources)
            per_atlas[identifier] = len(names)
            resolved[identifier] = atlas_textures(stems, sources)
            for absent_name in absent:
                missing.append(f"{identifier}: {absent_name}")
            seen = set()
            for name in names:
                if name in seen:
                    duplicates.append(f"{identifier}: {name}")
                seen.add(name)
        checks.append(self._kinds(kinds))
        checks.append(self._sprites(per_atlas, missing))
        if duplicates:
            checks.append(bad("atlas-duplicate-sprites",
                              f"{len(duplicates)} sprite name(s) claimed twice: "
                              + ", ".join(sorted(duplicates)[:8])))
        else:
            checks.append(ok("atlas-duplicate-sprites",
                             f"no atlas claims a sprite name twice across "
                             f"{sum(per_atlas.values())} sprites"))
        checks.extend(self._integrity(jar, members, resolved, stems))
        return checks

    def _kinds(self, kinds):
        unknown = sorted(kind for kind in kinds if kind not in pins.ATLAS_SOURCE_KINDS)
        if unknown:
            return bad("atlas-source-kinds",
                       f"source type(s) with no resolver: {', '.join(map(str, unknown))}")
        return ok("atlas-source-kinds",
                  f"kinds in use: {', '.join(sorted(str(kind) for kind in kinds))}")

    def _sprites(self, per_atlas, missing):
        problems = []
        if missing:
            problems.append(f"{len(missing)} unresolved sprite source(s): "
                            + "; ".join(sorted(missing)[:8]))
        for identifier, wanted in sorted(pins.ATLAS_SPRITES.items()):
            if identifier not in per_atlas:
                problems.append(f"{identifier}: atlas absent")
            elif per_atlas[identifier] != wanted:
                problems.append(f"{identifier}: {per_atlas[identifier]} sprites, expected {wanted}")
        total = sum(per_atlas.values())
        if total != pins.ATLAS_SPRITE_TOTAL:
            problems.append(f"{total} sprites total, expected {pins.ATLAS_SPRITE_TOTAL}")
        if problems:
            return bad("atlas-sprites", "; ".join(problems[:8]))
        return ok("atlas-sprites",
                  f"{total} sprites across {len(per_atlas)} atlases, 0 missing")

    def _integrity(self, jar, members, resolved, stems):
        """Every resolved texture is a real PNG; `unstitch` and palettes line up.

        The header check covers every texture a source reads, not only the
        explicitly referenced ones: a `directory` source names files by
        enumeration, so a member with a `.png` name that is not a PNG would
        otherwise resolve silently and be stitched as garbage. A texture that is
        absent altogether is left to `atlas-sprites`, which names it.

        The check is keyed by the texture path rather than the sprite name,
        because those differ for a source with a custom `prefix` (`gui.json`
        uses `""`, so its sprites are bare names).
        """
        problems = []
        sizes = {}
        for identifier, textures in sorted(resolved.items()):
            for texture in textures:
                if texture not in stems:
                    continue
                if texture not in sizes:
                    sizes[texture] = jar.png_size(texture)
                if sizes[texture] is None:
                    problems.append(f"{identifier}: {texture} is not a PNG")
        for member in members:
            identifier = member[len(ATLASES):-len(".json")]
            for source in jar.json(member).get("sources", []) or []:
                for problem in self._geometry(sizes, source):
                    problems.append(f"{identifier}: {problem}")
                for problem in self._palette(sizes, source):
                    problems.append(f"{identifier}: {problem}")
        if problems:
            return [bad("atlas-png-integrity", "; ".join(sorted(problems)[:8]))]
        return [ok("atlas-png-integrity",
                   f"{len(sizes)} distinct textures carry a valid IHDR; "
                   f"unstitch regions and palettes agree with their sheets")]

    @staticmethod
    def _geometry(sizes, source):
        """A `unstitch` region must fall inside the sheet it slices."""
        if source.get("type") != "unstitch":
            return []
        size = sizes.get(_stem(str(source.get("resource", ""))))
        if size is None:
            return []
        width, height = size
        problems = []
        for region in source.get("regions", []) or []:
            sprite = region.get("sprite", "?")
            x, y = region.get("x", 0), region.get("y", 0)
            w, h = region.get("width", 0), region.get("height", 0)
            if not (w > 0 and h > 0):
                problems.append(f"unstitch {sprite} has an empty region")
            elif x < 0 or y < 0 or x + w > width or y + h > height:
                problems.append(f"unstitch {sprite} ({x},{y},{w},{h}) escapes {width}x{height}")
        return problems

    @staticmethod
    def _palette(sizes, source):
        """A `paletted_permutations` palette must match the key's pixel grid."""
        if source.get("type") != "paletted_permutations":
            return []
        want = sizes.get(_stem(str(source.get("palette_key", ""))))
        if want is None:
            return []
        problems = []
        for name, palette in sorted((source.get("permutations", {}) or {}).items()):
            got = sizes.get(_stem(str(palette)))
            if got is not None and got != want:
                problems.append(f"palette {name} is {got}, key is {want}")
        return problems


__all__ = ["TextureAtlasCorpus", "atlas_textures", "directory_entries",
           "directory_sprites", "resolve_atlas", "resolve_source"]
