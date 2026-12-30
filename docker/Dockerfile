# syntax=docker/dockerfile:1
#
# Clean multi-stage image for the megu Alpha release.
#
# The builder compiles the release binary on the pinned Rust toolchain; the
# runtime carries only the binary, the licence texts, the public-facing tools
# and the entrypoint. The image ships no Mojang data: no server jar, no
# config_packets.bin, no datapacks/vanilla tree, no generated *_1211* asset
# file. Every generated table the server reads is loaded at runtime from the
# /data volume, regenerated from the operator's own 1.21.1 server.jar
# (tools/vanilla_data/gen_vanilla_data.sh - see docs/release-checklist.md), so
# no *_1211* input is needed at compile time.
#
# A stripped public export builds this image as-is: no generated or
# Mojang-derived file is part of the build context.

FROM rust:1.98.0-bookworm AS builder
WORKDIR /build

# Everything `cargo build --release --locked` (including `--features mod-suite`
# and the companion CLI crates) resolves, and nothing more.
ARG CARGO_FEATURES="mod-suite,create-offload"
COPY Cargo.toml Cargo.lock build.rs ./
COPY src ./src
COPY core/Cargo.toml core/
COPY core/src core/src
COPY command/Cargo.toml command/
COPY command/src command/src
COPY proto/Cargo.toml proto/
COPY proto/src proto/src
COPY worldgen/Cargo.toml worldgen/build.rs worldgen/
COPY worldgen/src worldgen/src
COPY redstone/Cargo.toml redstone/build.rs redstone/
COPY redstone/src redstone/src
COPY sim/Cargo.toml sim/build.rs sim/
COPY sim/src sim/src
COPY server-net/Cargo.toml server-net/
COPY server-net/src server-net/src
COPY state-store/Cargo.toml state-store/
COPY state-store/src state-store/src
COPY server-files/Cargo.toml server-files/
COPY server-files/src server-files/src
COPY wasm-mod-runtime/Cargo.toml wasm-mod-runtime/
COPY wasm-mod-runtime/src wasm-mod-runtime/src
COPY mod-adapter-core/Cargo.toml mod-adapter-core/
COPY mod-adapter-core/src mod-adapter-core/src
COPY mod-offload/Cargo.toml mod-offload/
COPY mod-offload/src mod-offload/src
COPY mod-bridge/Cargo.toml mod-bridge/
COPY mod-bridge/src mod-bridge/src
COPY create-adapter/Cargo.toml create-adapter/
COPY create-adapter/src create-adapter/src
COPY client-app/Cargo.toml client-app/
COPY client-app/src client-app/src
COPY client-kernel/Cargo.toml client-kernel/
COPY client-kernel/include client-kernel/include
COPY client-kernel/src client-kernel/src
COPY client-port/Cargo.toml client-port/
COPY client-port/include client-port/include
COPY client-port/src client-port/src
COPY client-ui/Cargo.toml client-ui/
COPY client-ui/src client-ui/src
COPY client-gpu/Cargo.toml client-gpu/build.rs client-gpu/
COPY client-gpu/src client-gpu/src
COPY sdk/megu-mod-sdk/Cargo.toml sdk/megu-mod-sdk/
COPY sdk/megu-mod-sdk/src sdk/megu-mod-sdk/src

# Compile-time oracle/shim inputs embedded by include_str! in the crates
# above. These are source facts, not Mojang runtime data; copy exactly the
# files the compile embeds so the builder cannot silently depend on the
# rest of the repository checkout.
COPY compat/neoforge-events/shim-surface.json compat/neoforge-events/
COPY compat/fabric-probe/shim-surface.json compat/fabric-probe/
COPY tools/vanilla_data/gen_vanilla_data.py tools/vanilla_data/version_pack.py \
    tools/vanilla_data/capture_config_packets.py tools/vanilla_data/build_vanilla_data.py \
    tools/vanilla_data/verify_pack.py tools/vanilla_data/Extract.java \
    tools/vanilla_data/export_block_registry_assets.py tools/vanilla_data/
COPY tools/vanilla_java.py tools/vanilla_structure_assets.py \
    tools/vanilla_graphics_facts.py tools/vanilla_world_facts.py \
    tools/biome_tree_from_jar.py tools/block_predicate_oracle.py \
    tools/block_state_facts_from_jar.py tools/block_behaviour_facts.py \
    tools/block_entity_facts_from_jar.py tools/villager_type_facts.py \
    tools/structure_transform_oracle.py tools/
COPY tools/biome-tree/ExportBiomeTree.java tools/biome-tree/
COPY tools/block-predicate-oracle/BlockPredicateOracle.java tools/block-predicate-oracle/
COPY tools/block-state-facts-oracle/BlockStateFactsOracle.java tools/block-state-facts-oracle/
COPY tools/block-behaviour-facts-oracle/BlockBehaviourFactsOracle.java tools/block-behaviour-facts-oracle/
COPY tools/block-entity-facts-oracle/BlockEntityFactsOracle.java tools/block-entity-facts-oracle/
COPY tools/villager-type-facts-oracle/VillagerTypeFactsOracle.java tools/villager-type-facts-oracle/
COPY tools/structure-oracle/MineshaftSupportOracle.java tools/structure-oracle/NativeHarness.java \
    tools/structure-oracle/StructureTemplateOracle.java \
    tools/structure-oracle/StructureTransformOracle.java tools/structure-oracle/FeatureOrderOracle.java \
    tools/structure-oracle/

RUN if [ -n "$CARGO_FEATURES" ]; then \
      cargo build --release --locked --features "$CARGO_FEATURES"; \
    else \
      cargo build --release --locked; \
    fi \
    && cargo build --manifest-path server-files/Cargo.toml --release --locked --bin megu-init \
    && cargo build --manifest-path state-store/Cargo.toml --release --locked --bin megu-world-migrate \
    && cargo build --manifest-path mod-adapter-core/Cargo.toml --release --locked --bin megu-mod-check

FROM debian:bookworm-slim AS runtime

# python3 runs tools/mod_launcher.py (the MEGU_MODPACK pre-flight) and
# tools/vanilla_data/version_pack.py; ca-certificates keeps TLS fetches sane.
RUN apt-get update \
    && apt-get upgrade -y --no-install-recommends \
    && apt-get install -y --no-install-recommends python3 ca-certificates \
    && rm -rf /var/lib/apt/lists/*

# Non-root runtime user. /data is the server's working directory: it holds
# the world save, server.toml and the regenerated vanilla data, so it must be
# writable by this uid before the entrypoint runs.
RUN groupadd --gid 10001 megu \
    && useradd --uid 10001 --gid megu --no-create-home --shell /usr/sbin/nologin megu \
    && mkdir -p /data \
    && chown megu:megu /data

COPY --from=builder /build/target/release/megu /usr/local/bin/megu
COPY --from=builder /build/target/release/megu-init /usr/local/bin/megu-init
COPY --from=builder /build/target/release/megu-world-migrate /usr/local/bin/megu-world-migrate
COPY --from=builder /build/target/release/megu-mod-check /usr/local/bin/megu-mod-check

# The same payload the release bundle ships: licence texts plus the tools a
# public user needs (modpack pre-flight, vanilla-data regeneration).
COPY LICENSE docs/COPYING.GPL NOTICE LICENSING.md THIRD_PARTY.md /opt/megu/
COPY tools/mod_launcher.py /opt/megu/tools/mod_launcher.py
COPY tools/vanilla_data/gen_vanilla_data.sh tools/vanilla_data/version_pack.py /opt/megu/tools/vanilla_data/
COPY docker/entrypoint.sh /opt/megu/entrypoint.sh
RUN chmod 0755 /usr/local/bin/megu /usr/local/bin/megu-init \
        /usr/local/bin/megu-world-migrate /usr/local/bin/megu-mod-check \
        /opt/megu/entrypoint.sh \
        /opt/megu/tools/mod_launcher.py \
        /opt/megu/tools/vanilla_data/gen_vanilla_data.sh \
        /opt/megu/tools/vanilla_data/version_pack.py

USER megu
WORKDIR /data
EXPOSE 25565/tcp
HEALTHCHECK --interval=30s --timeout=5s --start-period=15s --retries=3 \
    CMD ["python3", "-c", "import socket; s = socket.create_connection(('127.0.0.1', 25565), timeout=3); s.close()"]
ENTRYPOINT ["/opt/megu/entrypoint.sh"]
