# SPDX-License-Identifier: LGPL-3.0-or-later
"""Scoreboard/command corpus: display slots, objective criteria, NBT keys.

A scoreboard is a wire contract and a disk contract at once, and neither is a
JSON member. So every fact here is read from the pinned JAR's bytecode:

  DisplaySlot.<clinit>          the 19 serialised slot names, in declaration
                                order — which is also the protocol slot id
  ObjectiveCriteria             the bare criterion names `eyj.a(String)` accepts
  Stats.<clinit>                the 9 stat-type registry ids that back a
                                `minecraft.custom:...` criterion
  ObjectiveCriteria$RenderType   the two `RenderType` names an objective stores
  ScoreboardSaveData + Score + Scoreboard + SavedData + NbtUtils
                                the document's NBT keys

Each one is compared against the Megu source that owns it: `ANVIL_SCOREBOARD_SLOTS`
must equal the enum in order, `ScoreboardCriteria::parse` must accept exactly
vanilla's bare names, `STAT_CRITERIA_PREFIXES` must equal the stat-type
registrations, and the scoreboard codec's accessor keys must be vanilla's —
minus the two optional fields Megu documents as omitted on write, plus the two
`SavedData` envelope keys it writes itself.
"""

from . import megusrc, pins
from .corpus import Corpus, bad, corpus, expect, ok

DISPLAY_SLOT = "net.minecraft.world.scores.DisplaySlot"
OBJECTIVE_CRITERIA = "net.minecraft.world.scores.criteria.ObjectiveCriteria"
RENDER_TYPE = "net.minecraft.world.scores.criteria.ObjectiveCriteria$RenderType"
STATS = "net.minecraft.stats.Stats"
STAT_TYPE = "net.minecraft.stats.StatType"
SAVE_DATA = "net.minecraft.world.scores.ScoreboardSaveData"
SCORE = "net.minecraft.world.scores.Score"
SCOREBOARD = "net.minecraft.world.scores.Scoreboard"
SAVED_DATA_BASE = "net.minecraft.world.level.saveddata.SavedData"
NBT_UTILS = "net.minecraft.nbt.NbtUtils"

#: `SavedData.save` wraps the payload under `data` and stamps `DataVersion`.
ENVELOPE_KEYS = frozenset({"data", "DataVersion"})


def enum_wire_names(bytecode, owner):
    """An enum's serialised names, in declaration order.

    Each constant is built as `new / dup / ldc NAME / iconst ordinal /
    ldc SERIALISED / invokespecial <init>`, so the string in flight when the
    constructor is called is the serialised name — not the constant name above
    it, and not the `$VALUES` array that follows.
    """
    names = []
    pending = None
    for instruction in bytecode.method_blocks(owner).get("static {}", []):
        constant = instruction.constant()
        if constant is not None:
            if constant[0] == "string":
                pending = constant[1]
            continue
        ref = instruction.method_ref()
        if ref is None:
            continue
        # `javap` omits the owner on a self-call: `Method "<init>":(...)V`.
        if (ref[0] or owner) == owner and ref[1] == "<init>" and pending is not None:
            names.append(pending)
        pending = None
    return names


def stat_type_ids(bytecode, mappings):
    """The `Stats` stat-type registry ids, in registration order.

    `Stats.<clinit>` registers nine `StatType`s before the ~100 individual
    stats, and the registration's field type is the only way to tell them apart:
    a stat field is a `ResourceLocation`, a stat type is a `StatType`.
    """
    owner = mappings.obf_class(STATS)
    stat_type = mappings.obf_class(STAT_TYPE)
    fields = {name for raw, name in bytecode.declared_fields(owner)
              if raw.split("<", 1)[0] == stat_type}
    identifiers = []
    pending = None
    for instruction in bytecode.method_blocks(owner).get("static {}", []):
        constant = instruction.constant()
        if constant is not None:
            if constant[0] == "string":
                pending = constant[1]
            continue
        if instruction.opcode != "putstatic":
            continue
        field = instruction.field_ref()
        if field is None or field[0] not in fields or pending is None:
            continue
        identifiers.append(pending)
        pending = None
    return identifiers


def identifier_strings(bytecode, owner):
    """String constants that look like a document key (`[A-Za-z_][A-Za-z0-9_]*`)."""
    return {value for value in bytecode.string_constants(owner)
            if value and value.replace("_", "").isalnum() and value[0].isalpha()}


@corpus
class ScoreboardCommandCorpus(Corpus):
    name = "scoreboard_cmd"
    title = "DisplaySlot names, objective criteria, scoreboard NBT keys"
    needs = ("jar", "mappings")

    def run(self, context):
        bytecode = context.bytecode()
        mappings = context.mappings()
        checks = []
        checks.extend(self._display_slots(bytecode, mappings, context.root))
        checks.extend(self._criteria(bytecode, mappings, context.root))
        checks.extend(self._document(bytecode, mappings, context.root))
        return checks

    def _display_slots(self, bytecode, mappings, root):
        owner = mappings.obf_class(DISPLAY_SLOT)
        wire = enum_wire_names(bytecode, owner)
        try:
            declared, count = megusrc.display_slots(root)
        except megusrc.ContractError as error:
            return [bad("display-slots", str(error))]
        checks = [expect("display-slot-count", (len(wire), count, len(declared)),
                         (pins.DISPLAY_SLOT_COUNT, pins.DISPLAY_SLOT_COUNT,
                          pins.DISPLAY_SLOT_COUNT),
                         "jar enum constants, Megu's declared count and its array length")]
        if wire != declared:
            mismatch = [f"{index}: jar {got!r} != megu {want!r}"
                        for index, (got, want) in enumerate(zip(wire, declared))
                        if got != want]
            extra = wire[len(declared):] + declared[len(wire):]
            return checks + [bad("display-slots",
                                 f"{len(mismatch)} slot(s) differ in order: "
                                 + "; ".join(mismatch[:6])
                                 + (f"; length differs by {extra}" if extra else ""))]
        checks.append(ok("display-slots",
                         "19 wire names in declaration order, identical to "
                         "ANVIL_SCOREBOARD_SLOTS"))
        return checks

    def _criteria(self, bytecode, mappings, root):
        checks = []
        jar_core = identifier_strings(bytecode, mappings.obf_class(OBJECTIVE_CRITERIA))
        try:
            megu_core = set(megusrc.criteria_core(root))
        except megusrc.ContractError as error:
            return [bad("criteria-core", str(error))]
        checks.append(expect("criteria-core-count", len(jar_core), pins.CRITERIA_CORE_COUNT,
                             "the bare `ObjectiveCriteria` names"))
        missing = sorted(megu_core - jar_core)
        extra = sorted(jar_core - megu_core)
        if missing or extra:
            checks.append(bad("criteria-core",
                              f"names only Megu accepts: {missing}; "
                              f"names only vanilla accepts: {extra}"))
        else:
            checks.append(ok("criteria-core",
                             f"{len(jar_core)} bare names, identical to "
                             f"ScoreboardCriteria::parse: {', '.join(sorted(jar_core))}"))
        jar_stats = stat_type_ids(bytecode, mappings)
        try:
            megu_prefixes = {prefix.split(".", 1)[1] if prefix.startswith("minecraft.")
                             else prefix
                             for prefix in megusrc.criteria_prefixes(root)}
        except megusrc.ContractError as error:
            return checks + [bad("criteria-stat-prefixes", str(error))]
        checks.append(expect("criteria-stat-prefix-count", (len(jar_stats), len(megu_prefixes)),
                             (pins.STAT_PREFIX_COUNT, pins.STAT_PREFIX_COUNT),
                             "Stats stat-type registrations vs STAT_CRITERIA_PREFIXES"))
        if sorted(jar_stats) != sorted(megu_prefixes):
            checks.append(bad("criteria-stat-prefixes",
                              f"jar stat types {sorted(jar_stats)} != "
                              f"Megu prefixes {sorted(megu_prefixes)}"))
        else:
            checks.append(ok("criteria-stat-prefixes",
                             f"{len(jar_stats)} stat registries, identical to "
                             f"STAT_CRITERIA_PREFIXES: {', '.join(sorted(jar_stats))}"))
        jar_render = set(enum_wire_names(bytecode, mappings.obf_class(RENDER_TYPE)))
        try:
            megu_render = set(megusrc.scoreboard_render_types(root))
        except megusrc.ContractError as error:
            return checks + [bad("objective-render-types", str(error))]
        stray = sorted(megu_render - jar_render)
        if stray:
            checks.append(bad("objective-render-types",
                              f"RenderType names the jar does not carry: {stray}"))
        else:
            checks.append(ok("objective-render-types",
                             f"{sorted(megu_render)} resolve in {sorted(jar_render)}"))
        return checks

    def _document(self, bytecode, mappings, root):
        checks = []
        jar_keys = set()
        for named in (SAVE_DATA, SCORE, SCOREBOARD):
            jar_keys |= identifier_strings(bytecode, mappings.obf_class(named))
        try:
            megu_keys = set(megusrc.scoreboard_keys(root))
        except megusrc.ContractError as error:
            return [bad("save-data-keys", str(error))]
        invented = sorted(megu_keys - ENVELOPE_KEYS - jar_keys)
        ignored = sorted(jar_keys - megu_keys)
        unexpected = sorted(set(ignored) - pins.SCOREBOARD_KEYS_OMITTED)
        if invented:
            checks.append(bad("save-data-keys",
                              f"{len(invented)} key(s) Megu writes that the jar's scoreboard "
                              f"codec never names: {', '.join(invented)}"))
        elif unexpected:
            checks.append(bad("save-data-keys",
                              f"{len(unexpected)} key(s) the jar names that Megu never touches: "
                              f"{', '.join(unexpected)}"))
        else:
            checks.append(ok("save-data-keys",
                             f"{len(megu_keys - ENVELOPE_KEYS)} document keys, all vanilla; "
                             f"{len(jar_keys)} jar keys, all written"
                             + (f"; omitted as documented: {ignored}" if ignored else "")))
        envelope = set()
        for named in (SAVED_DATA_BASE, NBT_UTILS):
            envelope |= identifier_strings(bytecode, mappings.obf_class(named))
        absent = sorted(ENVELOPE_KEYS - envelope)
        missing = sorted(ENVELOPE_KEYS - megu_keys)
        if absent:
            checks.append(bad("save-data-envelope",
                              f"envelope key(s) the jar does not carry: {absent}"))
        elif missing:
            checks.append(bad("save-data-envelope",
                              f"Megu never writes the envelope key(s): {missing}"))
        else:
            checks.append(ok("save-data-envelope",
                             f"{sorted(ENVELOPE_KEYS)} present in SavedData/NbtUtils and in "
                             f"Megu's root compound"))
        return checks


__all__ = ["ENVELOPE_KEYS", "ScoreboardCommandCorpus", "enum_wire_names", "stat_type_ids"]
