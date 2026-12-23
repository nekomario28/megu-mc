# Installer end-to-end validation

[tools/installer_e2e.py](../tools/installer_e2e.py) drives a **prebuilt**
`megu-installer` binary through real installs into sandboxed fake trees and
then checks the installed result against the same strict contracts the
installer's own Rust validators enforce.

It exists because unit tests pin the validators but nothing drove the shipped
binary end to end — the beta.3 release proved gaps slip through when the
install path and the installed result are never checked together (missing
facts artifacts, staging gaps). This harness closes that loop **without
building anything**: it never invokes cargo, rustc, java, or a downloader.

It complements [tests/release_bundle_test.py](../tests/release_bundle_test.py):
that suite proves the release *tarball* carries the right members; this
harness proves the installer *produces* the right installed tree from them.
Two further harnesses cover what the installer cannot: the
[zero-setup singleplayer gate](#zero-setup-singleplayer-gate) proves a fresh
install needs no generated runtime data, and the
[OS install scripts](#zero-bloat-os-install-scripts) prove the one-line
installs on each platform leave nothing behind.

## Inputs — environment variables

Every input is optional. Absent inputs skip **observably** (a printed SKIP
with the reason), never silently; a provided-but-invalid input is a failure.

| Variable | Meaning |
| :--- | :--- |
| `MEGU_E2E_INSTALLER` | Path to a prebuilt `megu-installer` binary. **Unset → the whole run prints SKIP and exits 0.** |
| `MEGU_E2E_RUNTIME_DIR` | Runtime artifact tree root containing `assets/*_1211.*`, `config_packets.bin`, and `datapacks/vanilla/` — e.g. a generated checkout root, or any installed `.minecraft` / server dir. Required for the runtime-seeded scenarios; validated up front before any install runs. |
| `MEGU_E2E_CLIENT_BIN` | Optional real client binary staged instead of the synthetic in-sandbox payload. |
| `MEGU_E2E_SERVER_BIN` | Optional real server binary likewise. |
| `MEGU_E2E_BOOTSTRAP_JAR` | Optional real bootstrapper jar likewise. |

Without the `*_BIN`/`*_JAR` overrides the harness synthesizes small payload
files inside the sandbox, so payload staging is still exercised.

## Scenarios

| Scenario | What it proves |
| :--- | :--- |
| `client` | Full client install into a seeded fake `.minecraft` (runtime data + launcher profiles + version dir), then every post-install contract. |
| `client-no-runtime-data` | `--no-runtime-data` install: version JSON, profiles, staged binaries — and **no** runtime payload copied. |
| `client-missing-runtime` | Installer must **refuse** a fresh install with no runtime data and no consent flag, naming the runtime-data contract, and must not write the version directory. |
| `client-partial-runtime` | Installer must refuse a half-installed runtime tree ("incomplete"), same no-write check. |
| `server` | Dedicated-server install: `run.sh`/`run.bat`/`README-SERVER.txt`/`start.*` wrappers, `server.properties` starter semantics, standard folders, staged binaries, EULA handling. |
| `portable` | Portable bundle: staged `megu-installer`, `megu`, `megu-client-gpu`, `megu-bootstrapper.jar`, `README.txt`; no profiles, no runtime data. |
| `prism` | Prism `instances/Megu-<mc>` install: `instance.cfg` (InstanceType/name/WrapperCommand), `mmc-pack.json`, bootstrap library + patch components, version JSON + profiles inside the instance `.minecraft`. |

The runtime-seeded scenarios (`client`, `server`, `prism`,
`client-partial-runtime`) SKIP with a printed reason when
`MEGU_E2E_RUNTIME_DIR` is unset; `client-no-runtime-data`, `portable`, and
the two refusal scenarios still run.

## What "valid" means

Post-install, each scenario re-checks the tree against the installer's
contracts:

- **Runtime payload**: every `RUNTIME_REQUIRED` artifact present at the right
  path — strict JSON validators (provenance header keys, pinned digests,
  schema shapes) and binary asset checks, ported from the Rust validators.
- **Datapack**: `datapacks/vanilla/structure-provenance.json` manifest —
  every listed member exists on disk with the recorded sha256, and no
  unmanifested file sits under the jar-member prefixes.
- **Version JSON**: parses, carries `id`/`inheritsFrom`/`type`/`mainClass`,
  the bootstrap library coordinate, and — when a client bin was pinned —
  `arguments.jvm` entries whose recorded `clientBin` path exists and whose
  `clientSha256` matches the staged binary's real digest.
- **Profiles**: both `launcher_profiles.json` and
  `launcher_profiles_microsoft_store.json` parse, carry the `megu-<mc>`
  entry with `type=custom`, and every binary the entry references exists.
- **Install report**: the `--json` report parses and names the expected
  target.

Any violation is a FAIL with the concrete path/reason — the harness fails
closed and never silently passes.

## Usage

```sh
# Hermetic self-test: synthetic runtime tree + fake installer, no real jars,
# no network, no cargo. This is the CI gate (tools/run_fast_gates.py and
# tests/verify.sh both run it).
python3 tools/installer_e2e.py --self-test

# Live run against prebuilt artifacts (central verification path).
MEGU_E2E_INSTALLER=/path/to/megu-installer \
MEGU_E2E_RUNTIME_DIR=/path/to/runtime-tree \
    python3 tools/installer_e2e.py

# Inspect a failing sandbox afterwards.
MEGU_E2E_INSTALLER=... MEGU_E2E_RUNTIME_DIR=... \
    python3 tools/installer_e2e.py --keep --sandbox /tmp/megu-e2e-sandbox

# Same live run against the published `v0.1.0-beta.19` assets. Fetch the
# bundle yourself (the harness never downloads): `megu-windows-x64.zip`,
# `megu-linux-x64.tar.gz`, `megu-linux-arm64.tar.gz` or
# `megu-macos-universal.tar.gz`, each verified against `SHA256SUMS.txt`.
MEGU_E2E_INSTALLER=./megu-installer \
MEGU_E2E_CLIENT_BIN=./megu-client-gpu \
MEGU_E2E_RUNTIME_DIR=/path/to/runtime-tree \
    python3 tools/installer_e2e.py

# Run a subset.
python3 tools/installer_e2e.py --only client,server
```

Exit status: `0` when every executed scenario passes or skips with a printed
reason; `1` on any FAIL (a provided-but-invalid input is a failure, never a
skip); `2` on usage errors. Each installer invocation runs with a sandboxed
`HOME`/`TMPDIR`, `MEGU_NO_AUTO_FETCH=1`, `MEGU_HEADLESS=1`, and a 180 s
timeout; the installer binary's own auto-fetch and network paths are never
exercised.

## Self-test coverage

`--self-test` proves the harness itself before it is trusted:

- the ported runtime/datapack validators accept a clean synthetic tree and
  reject every sabotage class (missing file, truncated/zeroed/extended
  binary, wrong digest, bad JSON, deleted/extra/hash-drifted datapack
  member, traversal member path, wrong jar pin);
- a fake `megu-installer` (a Python script emitted by the harness) runs all
  seven scenarios green;
- eight sabotage modes (`MEGU_FAKE_SABOTAGE`) — omitted version JSON, bad
  client pin, bad profile, dropped runtime asset, corrupted blocks JSON,
  omitted datapack member, corrupted member bytes, skipped runtime install —
  each produce the expected FAIL, proving the post-install checks actually
  bite;
- a live run without `MEGU_E2E_INSTALLER` exits 0 with the SKIP line.

## Zero-setup singleplayer gate

[tests/zero_setup_singleplayer_test.py](../tests/zero_setup_singleplayer_test.py)
proves the claim the installer's default `client --no-runtime-data` install
rests on: a clean machine plus the player's own vanilla `1.21.1.jar` and the
pinned MIT `assets/blocks_1211.json` is enough to boot, join, stream chunks,
save, and reload a singleplayer world — with no `config_packets.bin`, no
`datapacks/vanilla/`, and no `assets/block_states_1211.json`.

Inputs — all three, or none:

| Variable | Meaning |
| :--- | :--- |
| `MEGU_ZERO_SETUP_BIN` | Prebuilt `megu` server binary. **Unset (with the other two) → the run prints SKIP and exits 0.** |
| `MEGU_ZERO_SETUP_JAR` | Vanilla 1.21.1 server jar (bundler output). |
| `MEGU_ZERO_SETUP_BLOCKS_JSON` | Generated `assets/blocks_1211.json`. |

A partial set is a `FAIL:` naming the missing inputs and exits 1, never a
skip. Like the installer harness it consumes prebuilt inputs only — no
cargo, no rustc, no java, no downloader. The spawned server receives
`MEGU_VANILLA_JAR`, `MEGU_VERSION_DIR` and `MEGU_WORLD_DIR` pointing into a
throwaway sandbox whose only asset is `assets/blocks_1211.json`; the
sandbox refuses to start if it finds `config_packets.bin`, `datapacks/`, or
`assets/block_states_1211.json` in it.

The live run is a two-boot session over Protocol 767:

| Check | What it proves |
| :--- | :--- |
| `boot-1/configuration-stream` | a `select_known_packs` offer, `finish_configuration`, at least 10 `registry_data` packets, and an `update_tags` packet arrive without a capture file. |
| `boot-1/join-game` | the `0x2b` login names `minecraft:overworld` with a non-zero view distance. |
| `boot-1/chunk-stream` | at least 25 `level_chunk_with_light` packets arrive with a `chunk_batch_finished` ack. |
| `boot-1/zero-setup-synthesis` | the server printed its own synthesised block-state facts, synthesised configuration stream, jar datapack load, and jar worldgen markers, so the run measured synthesis rather than a leftover artifact. |
| `boot-1/save-artifacts` | clean exit 0 after SIGTERM, no fatal stderr, and `world_overlay.bin` + `world_snapshot_manifest.bin` written. |
| `boot-2/loaded-not-fresh` | the second boot takes no fresh-world spawn decision, and its save publishes a new snapshot generation (newer mtime, different bytes). |
| `sandbox-tree/after-boot-1`, `after-boot-2` | the sandbox still holds none of the forbidden generated artifacts after either boot. |

`--self-test` covers the harness itself with no server binary: varint and
frame codecs (plain, compressed, corrupted), the join-game / chunk-envelope /
registry body decoders, NBT bounds, sandbox cleanliness plus sabotage and
symlink rejection, the blocks-JSON contract, skip and partial-input
behaviour, and the child environment.

```sh
# Hermetic harness self-test (fixture-sized, no artifacts needed).
python3 tests/zero_setup_singleplayer_test.py --self-test

# Live two-boot proof against prebuilt inputs (central verification path).
MEGU_ZERO_SETUP_BIN=/path/to/megu \
MEGU_ZERO_SETUP_JAR=/path/to/server.jar \
MEGU_ZERO_SETUP_BLOCKS_JSON=/path/to/assets/blocks_1211.json \
    python3 tests/zero_setup_singleplayer_test.py

# Keep the sandbox to inspect a failure.
MEGU_ZERO_SETUP_BIN=... MEGU_ZERO_SETUP_JAR=... \
MEGU_ZERO_SETUP_BLOCKS_JSON=... \
    python3 tests/zero_setup_singleplayer_test.py --keep --sandbox /tmp/megu-zero-setup
```

Exit status: `0` when every executed check passes or the run skips with a
printed reason; `1` on any FAIL; `2` on usage errors. It is the 84th entry
in [tools/run_fast_gates.py](../tools/run_fast_gates.py) (110 unconditional
gates plus the conditional `live_playability_e2e_test.py`, so a full run reports
`111/111 passed`).

## Windows path and JDK handling

[tools/native_launcher_qa.py](../tools/native_launcher_qa.py) is the sibling
harness that runs the *shipped* installer on each native CI host — fresh
`client` install, in-place atomic upgrade, `prism` install+upgrade, and a
cross-OS executable/PE-header sanity pass over the staged `bin/*` payload —
still with prebuilt inputs only. Two Windows-only traps are why it and the
release workflow pin behaviour explicitly instead of trusting a happy path:

- **Canonical-path comparison.** The `-Dmegu.clientBin` pin recorded in the
  version JSON is compared against the staged copy with `os.path.samefile`, so
  a `\\?\C:\...` long-path spelling and the plain `C:\...` spelling of the same
  file compare equal. Where `samefile` raises (a path that no longer exists, a
  filesystem without stable identity) it falls back to comparing
  `os.path.realpath` on both sides. A plain string compare would report a
  false `clientBin ... is not the staged copy` whenever the two spellings
  differ, which is exactly the Windows shape.
- **JDK 21 for the bootstrapper jar.** The release workflow's
  "Stage bootstrapper jar for launcher QA" step reads `javac -version`,
  converts the candidate `JAVA_HOME` directory through `cygpath -u` **before**
  prepending it to `PATH` (a verbatim `C:\...` prepend splits `PATH` at the
  drive-letter colon and silently resolves the runner's default JDK 17), and
  then re-checks `javac` on `PATH` rather than the directory it just picked.
  Only a `javac` that really reports 21+ builds the published bytecode shape;
  otherwise `--write-synthetic-jar` stages synthetic bootstrapper bytes with a
  warning, so a 17-only runner degrades observably instead of failing
  `--release 21` and killing the release build. Both halves are pinned twice:
  [tests/release_workflow_test.py](../tests/release_workflow_test.py) asserts
  the `cygpath -u` ordering in the shell text, and executes the extracted step
  against fake JDKs (17-only → synthetic jar, reachable 21 → real jar, a 21
  directory the `PATH` conversion loses → synthetic jar plus warning).

## Zero-bloat OS install scripts

[tools/install_windows.ps1](../tools/install_windows.ps1),
[tools/install_macos.sh](../tools/install_macos.sh) and
[tools/install_linux.sh](../tools/install_linux.sh) download a universal
bundle, verify it against `SHA256SUMS.txt`, and register `Megu (1.21.1)` in
the Official Minecraft Launcher (or Prism Launcher). What they deliberately
do **not** create is the contract their tests enforce:

| Platform | Bundle | What the script leaves behind |
| :--- | :--- | :--- |
| Windows x86_64 | `megu-windows-x64.zip` | the launcher version only — no Desktop or Start Menu shortcut, no `%LOCALAPPDATA%\megu` copy, no PATH edit |
| macOS (Apple Silicon + Intel) | `megu-macos-universal.tar.gz` | the launcher profile only — no `/Applications` copy, no Dock or Desktop item, no shell-profile edit |
| Linux x86_64 / ARM64 | `megu-linux-x64.tar.gz` / `megu-linux-arm64.tar.gz` | the launcher profile only; `--binaries-only`, `server --dir`, and `portable` stage CLI binaries under `~/.local` by explicit request |

The bundle, the bootstrapper jar, and the expansion staging all live in a
temporary directory removed on exit. Launcher binaries in `~/.minecraft/bin`
are replaced by a staged copy plus a rename (`mv -f`, or its Windows
equivalent) rather than written in place, so upgrading while the previous
client is still running cannot hit `ETXTBSY` and cannot leave a
half-written binary.

All three default to `client --no-runtime-data`: a fresh machine has no 1.21.1
runtime data, so the install stays multiplayer-only until the user passes
`--accept-eula --download-vanilla-server` (or
`--vanilla-server-jar`/`--vanilla-client-jar`) themselves. Every run also
prunes the pre-beta.12 layouts so an upgrade never leaves a second
installation: `%LOCALAPPDATA%\megu` plus the dead User PATH entry on Windows,
and `~/.local/share/megu/megu-v*` bundles plus the `~/.local/bin` symlinks on
Linux. Unrelated files and symlinks pointing elsewhere are left untouched.

Linux picks `linux-x64` for `x86_64`/`amd64` and `linux-arm64` for
`aarch64`/`arm64`; a musl host is refused with a message pointing at
`MEGU_TARGET` (`linux-x86_64-musl` or `linux-arm64-musl`, published as opt-in
extra lanes), and any other architecture lists the supported targets instead
of guessing. Overrides: `MEGU_VERSION`, `MEGU_GITHUB_REPO`,
`MEGU_RELEASE_BASE_URL`; the Windows script takes `-Version`, `-Prism`,
`-MinecraftDir`, and `-Uninstall`.

These claims are pinned by [tests/install_linux_test.py](../tests/install_linux_test.py),
[tests/install_macos_test.py](../tests/install_macos_test.py) and
[tests/install_windows_test.py](../tests/install_windows_test.py), which
assert the atomic replace helper is the only writer, that a bare invocation
leaves no `~/.local` clutter, that legacy cleanup runs only after a
successful install and only over the documented layout, and that no shortcut
or PATH mutation exists outside the uninstall path.
