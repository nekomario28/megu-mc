# SPDX-License-Identifier: LGPL-3.0-or-later
"""Megu's final parity gate: a differential corpus harness.

Every module here compares one focused slice of Megu's 1.21.1 facts and
behaviours against the real pinned vanilla JAR, which is the only oracle that
cannot drift: the JAR's own `data/`, `assets/` and bytecode are read live, and
Megu's side is read from its generated artifacts or from the source contract
that owns the fact.

Five corpora, one per seam that has historically regressed:

  chunk_light      light window arithmetic, biome count, biome fog/sky colours
  loot_recipe      every recipe serializer and block loot table vanilla ships
  entity_save      EntityType dimensions, map decorations, map colours, DataVersion
  scoreboard_cmd   DisplaySlot wire names, objective criteria, scoreboard NBT keys
  texture_atlas    every atlas source resolving to a real PNG in the JAR

The harness fails closed: a missing JAR is an error, not a pass, and a corpus
that executes zero checks is reported as a false green instead of a clean run.
"""

# Imported for their `@corpus` registration, after the framework: the registry
# is populated by importing the modules, so `--list` and `--all` see every
# corpus without the runner keeping a second list in sync.
from . import (  # noqa: F401
    chunk_light_corpus,
    entity_save_corpus,
    loot_recipe_corpus,
    scoreboard_cmd_corpus,
    texture_atlas_corpus,
)
from .bytecode import DEFAULT_MAPPINGS_ENV, Bytecode, Mappings, default_mappings
from .corpus import (
    Check,
    Corpus,
    CorpusContext,
    CorpusError,
    MissingInput,
    Outcome,
    Result,
    Verdict,
    corpora,
    corpus,
    evaluate,
)
from .jar import DEFAULT_JAR_ENV, Jar, JarError, default_jar

__all__ = [
    "DEFAULT_JAR_ENV",
    "DEFAULT_MAPPINGS_ENV",
    "Bytecode",
    "Check",
    "Corpus",
    "CorpusContext",
    "CorpusError",
    "Jar",
    "JarError",
    "Mappings",
    "MissingInput",
    "Outcome",
    "Result",
    "Verdict",
    "corpora",
    "corpus",
    "default_jar",
    "default_mappings",
    "evaluate",
]
