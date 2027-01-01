# SPDX-License-Identifier: LGPL-3.0-or-later
"""Generic Mod Compatibility & Structural Parity Differential Engine.

Exercises completely unknown, arbitrary-namespace synthetic Mod JARs (Fabric,
NeoForge, Forge, Jar-in-Jar, 2-Mod namespace collisions, and malicious/corrupt
JARs) through Megu's real production crates with a 3-valued MATCH/DIFF/UNKNOWN
Coverage Ledger (T0..T3 compatible with `tools/megu_cli/ledger.py`), root-cause
clustering, and 12-mutant verification.
"""
