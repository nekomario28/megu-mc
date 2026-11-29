# SPDX-License-Identifier: LGPL-3.0-or-later
"""Loot/recipe corpus: every serializer vanilla ships and every block loot table.

Two data-driven registries decide what a 1.21.1 world can craft and what a
broken block yields, and both are `type`-string dispatch tables:

  recipe serializers   `data/minecraft/recipe/*.json` names one per file
  loot registry        `condition`, `function` and entry `type` names

The corpus reads the JAR's 1290 recipes and 982 block loot tables, folds every
type string they use, and requires each one to resolve in Megu's own registry —
parsed from the match arms in `src/chest_loot.rs` and the serializer contract in
`src/datapack.rs` / `src/play_protocol.rs`, never restated here.

A type the port does not answer is a silent drop, not a crash: `expand_entry`'s
`_ => true` arm expands an unknown entry into nothing. That is why the sweep
refuses to pass on "the types I know about all resolved" and instead compares
the *whole* unresolved set against a recorded list, so the debt cannot grow and
cannot be quietly forgotten.
"""

import collections

from . import megusrc, pins
from .corpus import Corpus, bad, contains_all, corpus, expect, ok

RECIPES = "data/minecraft/recipe/"
LOOT_BLOCKS = "data/minecraft/loot_table/blocks/"


def bare(name):
    """`minecraft:stonecutting` -> `stonecutting`; a bare name is unchanged."""
    return name.split(":")[-1] if isinstance(name, str) else ""


def resolvable(name, registry, prefixes):
    """Whether one type string resolves in a registry plus its prefix rules."""
    identifier = bare(name)
    return identifier in registry or any(identifier.startswith(prefix) for prefix in prefixes)


def walk_entries(table):
    """Every loot entry in one table, in pool order, children before parents."""
    rows = []
    for pool in table.get("pools", []) or []:
        for entry in pool.get("entries", []) or []:
            rows.extend(_entry_chain(entry))
    return rows


def _entry_chain(entry):
    if not isinstance(entry, dict):
        return []
    rows = [entry]
    for child in entry.get("children", []) or []:
        rows.extend(_entry_chain(child))
    return rows


def walk_conditions(payload):
    """Every `condition` string anywhere in a table, including function gates."""
    found = []
    if isinstance(payload, dict):
        condition = payload.get("condition")
        if isinstance(condition, str):
            found.append(condition)
        for value in payload.values():
            found.extend(walk_conditions(value))
    elif isinstance(payload, list):
        for value in payload:
            found.extend(walk_conditions(value))
    return found


def walk_functions(payload):
    """Every `function` string anywhere in a table, with its `formula` if any."""
    found = []
    if isinstance(payload, dict):
        function = payload.get("function")
        if isinstance(function, str):
            found.append((function, payload.get("formula")))
        for value in payload.values():
            found.extend(walk_functions(value))
    elif isinstance(payload, list):
        for value in payload:
            found.extend(walk_functions(value))
    return found


def items_of(table):
    """The item ids the table can hand out, deduplicated and sorted."""
    return sorted({entry.get("name") for entry in walk_entries(table)
                   if entry.get("type") == "minecraft:item" and entry.get("name")})


@corpus
class LootRecipeCorpus(Corpus):
    name = "loot_recipe"
    title = "recipe serializers and block loot tables against Megu's registries"
    needs = ("jar",)

    def run(self, context):
        jar = context.jar()
        checks = []
        checks.extend(self._recipes(jar, context.root))
        checks.extend(self._pinned_tables(jar, context.root))
        checks.extend(self._sweep(jar, context.root))
        return checks

    # ---------------------------------------------------------------- recipes

    def _recipes(self, jar, root):
        members = [name for name in jar.members(RECIPES) if name.endswith(".json")]
        checks = [expect("recipe-count", len(members), pins.RECIPE_COUNT,
                         "data/minecraft/recipe holds the 1.21.1 base pack")]
        types = collections.Counter()
        problems = []
        for member in members:
            try:
                payload = jar.json(member)
            except Exception as error:  # noqa: BLE001 - an unreadable recipe is a divergence
                problems.append(f"{member}: {error}")
                continue
            kind = payload.get("type")
            if not isinstance(kind, str) or not kind:
                problems.append(f"{member}: no recipe `type`")
                continue
            types[kind] += 1
        checks.append(bad("recipe-types-readable", "; ".join(problems[:6])) if problems
                      else ok("recipe-types-readable", f"{len(members)} recipe files parse"))
        checks.append(expect("recipe-serializer-count", len(types), pins.RECIPE_SERIALIZER_COUNT,
                             "distinct serializer types across the base pack"))
        try:
            registry, prefixes = megusrc.recipe_serializers(root)
        except megusrc.ContractError as error:
            return checks + [bad("recipe-serializers-supported", str(error))]
        unsupported = sorted(kind for kind in types if not resolvable(kind, registry, prefixes))
        checks.append(bad("recipe-serializers-supported",
                          f"{len(unsupported)} serializer type(s) the port does not dispatch: "
                          + ", ".join(unsupported[:8])) if unsupported
                      else ok("recipe-serializers-supported",
                              f"all {len(types)} serializer types resolve across "
                              f"{len(registry)} declared names and "
                              f"{sorted(prefixes)} prefixes"))
        special = sorted({bare(kind) for kind in types if bare(kind).startswith("crafting_special_")})
        declared = sorted(name for name in registry if name.startswith("crafting_special_"))
        checks.append(expect("special-serializer-ids", len(special), pins.SPECIAL_SERIALIZER_COUNT,
                             "the 13 crafting_special_* ids the recipe registry registers"))
        checks.append(contains_all("special-serializers-declared", declared, special,
                                   "crafting_special_* serializer"))
        return checks

    # ------------------------------------------------------------ loot tables

    def _pinned_tables(self, jar, root):
        """Item-by-item expectations for the seven tables the gate pins.

        A registry check would pass on a table that resolves to the wrong drop,
        so each pinned table's item set, condition set and function set is
        compared against the vanilla evidence recorded in `pins.py`.
        """
        try:
            conditions, functions, entries = megusrc.loot_registry(root)
        except megusrc.ContractError as error:
            return [bad("pinned-loot-tables", str(error))]
        problems = []
        checked = 0
        for name, wanted in sorted(pins.PINNED_LOOT_TABLES.items()):
            member = f"{LOOT_BLOCKS}{name}.json"
            if not jar.has(member):
                problems.append(f"{name}: the JAR has no {member}")
                continue
            table = jar.json(member)
            checked += 1
            if table.get("type") != "minecraft:block":
                problems.append(f"{name}: table type {table.get('type')!r} is not minecraft:block")
            if table.get("random_sequence") != f"minecraft:blocks/{name}":
                problems.append(f"{name}: random_sequence {table.get('random_sequence')!r} "
                                f"is not minecraft:blocks/{name}")
            if items_of(table) != sorted(wanted["items"]):
                problems.append(f"{name}: items {items_of(table)} != {sorted(wanted['items'])}")
            found_conditions = sorted({bare(value) for value in walk_conditions(table)})
            if found_conditions != sorted(wanted["conditions"]):
                problems.append(f"{name}: conditions {found_conditions} "
                                f"!= {sorted(wanted['conditions'])}")
            found_functions = sorted({bare(value) for value, _ in walk_functions(table)})
            if found_functions != sorted(wanted["functions"]):
                problems.append(f"{name}: functions {found_functions} "
                                f"!= {sorted(wanted['functions'])}")
            for row in walk_entries(table):
                kind = row.get("type")
                if not resolvable(kind, entries, frozenset()):
                    problems.append(f"{name}: entry type {kind} is not in expand_entry")
            for value in walk_conditions(table):
                if not resolvable(value, conditions, frozenset()):
                    problems.append(f"{name}: condition {value} is not in condition_holds")
            for value, _formula in walk_functions(table):
                if not resolvable(value, functions, frozenset()):
                    problems.append(f"{name}: function {value} is not in apply_one_function")
        if problems:
            return [bad("pinned-loot-tables", "; ".join(problems[:8]))]
        return [ok("pinned-loot-tables",
                   f"{checked} tables: items, conditions, functions and every entry type "
                   f"resolve in {len(conditions)} conditions / {len(functions)} functions / "
                   f"{len(entries)} entry types")]

    def _sweep(self, jar, root):
        """Every block loot table in the JAR, not only the pinned seven."""
        members = [name for name in jar.members(LOOT_BLOCKS) if name.endswith(".json")]
        checks = [expect("block-loot-table-count", len(members), pins.BLOCK_LOOT_TABLE_COUNT,
                         "every block in the 1.21.1 registry ships a loot table")]
        try:
            conditions, functions, entries = megusrc.loot_registry(root)
        except megusrc.ContractError as error:
            return checks + [bad("loot-registry-sweep", str(error))]
        entry_types = set()
        condition_types = set()
        function_types = set()
        formulas = set()
        unreadable = []
        for member in members:
            try:
                table = jar.json(member)
            except Exception as error:  # noqa: BLE001
                unreadable.append(f"{member}: {error}")
                continue
            entry_types.update(row.get("type") for row in walk_entries(table))
            condition_types.update(walk_conditions(table))
            for value, formula in walk_functions(table):
                function_types.add(value)
                if formula:
                    formulas.add(bare(formula))
        if unreadable:
            checks.append(bad("loot-tables-readable", "; ".join(unreadable[:6])))
            return checks
        checks.append(ok("loot-tables-readable", f"{len(members)} tables parse"))
        unsupported_conditions = sorted(value for value in condition_types
                                       if not resolvable(value, conditions, frozenset()))
        unsupported_functions = sorted(value for value in function_types
                                      if not resolvable(value, functions, frozenset()))
        checks.append(bad("loot-conditions-supported",
                          f"{len(unsupported_conditions)} condition(s) not in condition_holds: "
                          + ", ".join(unsupported_conditions[:8])) if unsupported_conditions
                      else ok("loot-conditions-supported",
                              f"all {len(condition_types)} condition types in the {len(members)} "
                              f"block tables resolve in {len(conditions)} arms"))
        checks.append(bad("loot-functions-supported",
                          f"{len(unsupported_functions)} function(s) not in apply_one_function: "
                          + ", ".join(unsupported_functions[:8])) if unsupported_functions
                      else ok("loot-functions-supported",
                              f"all {len(function_types)} function types resolve in "
                              f"{len(functions)} arms"))
        checks.append(self._entry_types(entry_types, entries))
        wanted_formulas = sorted(pins.APPLY_BONUS_FORMULAS)
        checks.append(expect("apply-bonus-formulas", sorted(formulas), wanted_formulas,
                             "the only bonus formulas the block tables name"))
        return checks

    def _entry_types(self, entry_types, registry):
        """Entry-type coverage, with the recorded debt held to exactly itself.

        Fails in both directions: a new unresolved type is a new silent drop, and
        a recorded type that starts resolving means the entry in `pins.py` is
        stale and must be deleted rather than left to hide the next regression.
        """
        unsupported = {bare(kind) for kind in entry_types
                       if not resolvable(kind, registry, frozenset())}
        recorded = set(pins.UNSUPPORTED_LOOT_ENTRY_TYPES)
        new = sorted(unsupported - recorded)
        stale = sorted(recorded - unsupported)
        if new:
            return bad("loot-entry-types",
                       f"{len(new)} entry type(s) have no `expand_entry` arm and would drop "
                       f"nothing: {', '.join(new)}")
        if stale:
            return bad("loot-entry-types",
                       f"recorded gap(s) now resolve, delete them from pins.py: "
                       f"{', '.join(stale)}")
        note = ""
        if recorded:
            note = " (recorded gaps: " + ", ".join(
                f"{name} - {why}" for name, why in sorted(pins.UNSUPPORTED_LOOT_ENTRY_TYPES.items())
            ) + ")"
        return ok("loot-entry-types",
                  f"{len(entry_types)} entry types across the block tables, "
                  f"{len(registry)} arms{note}")


__all__ = ["LootRecipeCorpus", "bare", "items_of", "resolvable", "walk_conditions",
           "walk_entries", "walk_functions"]
