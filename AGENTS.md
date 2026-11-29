# Megu agent rules

## Data-driven vanilla parity

User directive: vanilla visual/content facts must be data-driven; do not add hand-maintained hardcoded lookup tables. Repeating per-block/per-item/per-entity literals is how parity regressions recur.

- Production code must not introduce hand-written tables or membership lists for vanilla blocks, items, entities, dyes, effect icons, sprite/texture paths, BER material slots, model families, state-property mappings, or per-state visual metadata.
- Prefer facts already extracted into `assets/`, datapacks, jar model/blockstate JSON, registries, colormaps, or `.mcmeta` metadata. If the fact is missing, extend the extractor/oracle pipeline (`tools/vanilla_data/`, `tools/*_oracle.py`, or a new pinned extractor) and load the generated artifact with provenance.
- Algorithmic behavior may be ported as code when the formula itself is vanilla behavior (for example a documented interpolation or bit packing rule), but the content tables it enumerates must come from data. A bytecode citation in a comment is not a substitute for a data path.
- Tests may pin small oracle values when they are generated or directly justified from vanilla evidence; those values must not become the production lookup table.
- Do not route around `tools/hardcode_guard_audit.py` or related ratchets. When a new hardcoded-content class appears, extend the guard and prove the guard fails on the bad shape before relying on it.
- Exceptions need an explicit comment naming the structural reason and the missing extractor/oracle, and should be treated as debt rather than parity completion.

## Graphics branch environment

- Do not push unless explicitly requested.
- `audit/*.md` reports are intentionally untracked.
- Use `TMPDIR=/data/tmp` and Cargo target directories on `/data`; `/tmp` can be a small full tmpfs.
- Cargo/rustc parallelism is memory constrained; central `.cargo/config.toml` intentionally uses `jobs = 1`.
- Some environments require `env -u APPIMAGE` or the pinned Rust binaries because rustup can misread the launcher `APPIMAGE` value.
