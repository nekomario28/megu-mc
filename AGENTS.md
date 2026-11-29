# Megu agent rules

## Data-driven vanilla parity

User directive: vanilla visual/content facts must be data-driven; do not add hand-maintained hardcoded lookup tables. Repeating per-block/per-item/per-entity literals is how parity regressions recur.

- Production code must not introduce hand-written tables or membership lists for vanilla blocks, items, entities, dyes, effect icons, sprite/texture paths, BER material slots, model families, state-property mappings, or per-state visual metadata.
- Prefer facts already extracted into `assets/`, datapacks, jar model/blockstate JSON, registries, colormaps, or `.mcmeta` metadata. If the fact is missing, extend the extractor/oracle pipeline (`tools/vanilla_data/`, `tools/*_oracle.py`, or a new pinned extractor) and load the generated artifact with provenance.
- Algorithmic behavior may be ported as code when the formula itself is vanilla behavior (for example a documented interpolation or bit packing rule), but the content tables it enumerates must come from data. A bytecode citation in a comment is not a substitute for a data path.
- Tests may pin small oracle values when they are generated or directly justified from vanilla evidence; those values must not become the production lookup table.
- Do not route around `tools/hardcode_guard_audit.py` or related ratchets. When a new hardcoded-content class appears, extend the guard and prove the guard fails on the bad shape before relying on it.
- Exceptions need an explicit comment naming the structural reason and the missing extractor/oracle, and should be treated as debt rather than parity completion.

## Structural vanilla parity

User directive: eliminate defect classes at the owning abstraction and assemble the vanilla design; do not merely patch visible symptoms.

- Every graphics/content fix must name the vanilla owner and the Megu owner for the behavior, then repair the smallest incorrect link between them. Do not add a downstream cosmetic correction that compensates for missing or corrupted upstream facts.
- Prefer transporting authoritative facts through the pipeline over recomputing them with parallel heuristics. If a state property, model attribute, material class, light value, animation clock, or interaction state is needed downstream, carry it explicitly through the owning wire/session/mesh/render seam.
- Silent approximate fallback is a defect. A fallback may exist for resilience, but it must be observable in logs/metrics/tests, visually distinct only when unavoidable, and must never be the normal path for vanilla assets that loaded successfully.
- The default render path is vanilla. Invented/enhanced visuals are allowed only behind explicit opt-in settings, must be isolated from vanilla state, and must not reshape vanilla block/item/entity models when disabled.
- Do not broaden a vanilla predicate beyond bytecode evidence (for example family, material, render type, or shader threshold membership). Conversely, do not narrow or remove behavior verified as vanilla just because it looks unusual.
- Regression tests must prove the production path is the intended one, not merely that an isolated helper can produce a correct value. Where practical, tests should fail against the old architecture rather than only pinning final pixels or constants.
- When audits and implementation disagree, re-read the vanilla reference before merging either side. Record corrections in the audit trail instead of propagating stale assumptions.

## Graphics branch environment

- DELEGATED LANES MUST NEVER INVOKE CARGO AT ALL — no build/test/check/clippy/run, not even through the wrapper. Every lane executes on this one 30 GiB host; a single rustc peaks near 3 GiB, and lanes hitting their build phase concurrently have repeatedly triggered systemd-oomd kills of unrelated lanes. Lanes write code, review it statically (rustfmt parse is allowed — it compiles nothing), and hand off. ALL compilation and test execution happens centrally, serialized through `bash tools/cargo_memsafe.sh` (never bare cargo). Lane deliverables are commits of code+tests; the lane report states what central must verify instead of claiming test results.
- CENTRAL BUILD TIMING (user directive): central does NOT build per lane either. While any lane is still running, central only integrates statically — cherry-pick/merge, conflict resolution, rustfmt parse checks, static cross-file review. The batch build+test runs once, when no lanes are left running and the known problems are fixed at code level. Failures found in that batch are fixed structurally at the root (not patched over), and no rebuild happens until those fixes are complete; verification is a single consolidated pass per wave, not an iteration loop.
- Do not push unless explicitly requested.
- `audit/*.md` reports are intentionally untracked.
- Use `TMPDIR=/data/tmp` and Cargo target directories on `/data`; `/tmp` can be a small full tmpfs.
- Cargo/rustc parallelism is memory constrained; central `.cargo/config.toml` intentionally uses `jobs = 1`.
- Some environments require `env -u APPIMAGE` or the pinned Rust binaries because rustup can misread the launcher `APPIMAGE` value.
