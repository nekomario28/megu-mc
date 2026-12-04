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
    python3 tools/installer_e2e.py --keep --sandbox /data/tmp/e2e-sandbox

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
