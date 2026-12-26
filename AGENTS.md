# Megu engineering and agent guidelines

These rules apply to contributors and coding agents working in this repository. For contributor workflow, DCO sign-off, licensing, and test stages, see [CONTRIBUTING.md](CONTRIBUTING.md) and [docs/development.md](docs/development.md).

## Data-driven vanilla parity

Vanilla visual and content facts must be data-driven; do not add hand-maintained hardcoded lookup tables. Repeating per-block, per-item, or per-entity literals is how parity regressions recur.

- Production code must not introduce hand-written tables or membership lists for vanilla blocks, items, entities, dyes, effect icons, sprite/texture paths, BER material slots, model families, state-property mappings, or per-state visual metadata.
- Prefer facts already extracted into `assets/`, datapacks, jar model/blockstate JSON, registries, colormaps, or `.mcmeta` metadata. If a fact is missing, extend the extractor/oracle pipeline (`tools/vanilla_data/`, `tools/*_oracle.py`, or a pinned extractor) and load the generated artifact with provenance.
- Algorithmic behavior may be ported as code when the formula itself is vanilla behavior (for example a documented interpolation or bit-packing rule), but the content tables it enumerates must come from data. A bytecode citation in a comment is not a substitute for a data path.
- Tests may pin small oracle values when they are generated or directly justified from vanilla evidence; those values must not become the production lookup table.
- Do not route around `tools/hardcode_guard_audit.py` or related ratchets. When a new hardcoded-content class appears, extend the guard and prove it fails on the bad shape before relying on it.
- Temporary exceptions require an explicit comment naming the structural reason and the missing extractor/oracle, and should be treated as debt rather than parity completion.

## Structural vanilla parity

Eliminate defect classes at the owning abstraction and assemble the vanilla design; do not merely patch visible symptoms.

- Every graphics or gameplay fix should identify the vanilla owner and the Megu owner for the behavior, then repair the smallest incorrect link between them rather than compensating downstream for missing or corrupted upstream facts.
- Before implementing or modifying any Vanilla 1.21.1 gameplay, protocol, physics, audio, UI, or rendering behavior, inspect the real Vanilla 1.21.1 source via `python3 tools/vanilla_ref.py java <Class> [Method]` (or `python3 tools/vanilla_ref.py search <pattern>`), confirming tricky draw-order or float/double edge cases with `python3 tools/vanilla_ref.py method <Class> <Method>` / `consts <Class>` rather than writing formulas or predicates from memory.
- Prefer transporting authoritative facts through the pipeline over recomputing them with parallel heuristics. Carry state properties, model attributes, material classes, light values, animation clocks, and interaction state explicitly through the owning wire/session/mesh/render seam.
- Silent approximate fallback is a defect. Resilience fallbacks must be observable in logs, metrics, or tests, and must never be the normal path when vanilla assets loaded successfully.
- The default render and gameplay path is pure Vanilla 1.21.1. Megu-enhanced visuals and extensions must be opt-in, isolated from vanilla state, and must not reshape vanilla models or behavior when disabled.
- Do not broaden a vanilla predicate beyond bytecode evidence, and do not narrow or remove verified vanilla behavior just because it looks unusual.
- Regression tests must exercise the production path rather than only an isolated helper, and where practical should fail against the old architecture.
- When audits and implementation disagree, re-read the vanilla reference before merging either side and record corrections in the audit trail.

## Build, multi-agent, and repository hygiene

- Avoid running concurrent `cargo` / `rustc` builds across parallel subagents or worktrees on the same machine, as parallel Rust compilations are memory-intensive. When delegating parallel work, have subagents write and statically check code (`rustfmt` parse checks and read-only Python audits) and serialize compilation/testing centrally (e.g. via `bash tools/cargo_memsafe.sh`).
- Run consolidated build and verification passes after integrating changes, fixing root causes before rebuilding rather than looping on partial patches.
- Never commit Mojang-derived artifacts (`*.jar`, mappings, generated `datapacks/vanilla/`, `assets/*_1211.*`, `config_packets.bin`) or personal/host-specific scratch files. Local `audit/*.md` notes are intentionally untracked.
- Do not push to remotes or publish tags unless explicitly requested.
