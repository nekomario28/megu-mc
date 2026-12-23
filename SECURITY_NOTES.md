# Operator security and hardening

The game listener defaults to `127.0.0.1:25565`. Leave it on loopback for local play. A non-loopback bind for the game, RCON or built-in resource-pack HTTP listener requires `MEGU_ALLOW_PUBLIC_BIND=1`. This switch permits binding; it does not authenticate clients or open a firewall. Expose only the listener you intend to serve.

## Choose who authenticates players

- **Direct clients:** Enable `MEGU_ONLINE_MODE=1`. Login uses RSA key exchange and Mojang's `hasJoined` session verification; subsequent traffic uses AES-128-CFB8 encryption. The server also negotiates Zlib compression (default threshold: 256 bytes, controlled by `MEGU_COMPRESSION_THRESHOLD`). Compression is not an identity or confidentiality control.
- **Velocity proxy:** Enable Modern Forwarding on the proxy and set `MEGU_VELOCITY_FORWARDING=1` and a matching `MEGU_VELOCITY_SECRET` on the backend. Megu verifies the HMAC-SHA256 tag in constant time before trusting the forwarded name and UUID. Let the proxy authenticate clients and firewall the backend so only the proxy can reach it. Protect and rotate the shared secret.
- **Offline mode:** Names and UUIDs are not proof of identity. Duplicate logins are rejected, and `MEGU_ALLOWLIST` can restrict the names or UUIDs admitted, but neither prevents impersonation. Never expose an unauthenticated backend directly to the internet. Non-loopback offline mode without forwarding is refused unless the separate, insecure override `MEGU_ALLOW_INSECURE_OFFLINE_PUBLIC=1` is set; do not use that override for a public service.

## Connection and input limits

| Control | What the server enforces |
| --- | --- |
| Concurrent game connections | `MEGU_MAX_CONNECTIONS` defaults to 256 concurrent sockets on a `poll(2)` ingress reactor backed by a bounded worker pool (`MEGU_NET_WORKERS`, clamped to 4..32); `MEGU_MAX_CONN_PER_IP` defaults to 4 for non-loopback peers. An explicit per-IP limit also applies to loopback. Account for clients sharing a trusted proxy's IP. |
| Timeouts | `MEGU_LOGIN_TIMEOUT_SECS` defaults to 15 seconds for handshake, login and configuration together. In play, `MEGU_IDLE_TIMEOUT_SECS` defaults to 60 seconds without a complete packet. |
| Gameplay packet rate | A per-connection budget refills at 500 packets/s. Short bursts are tolerated; excess packets are dropped and sustained flooding causes a disconnect. |
| Framing and parsing | The play frame length is checked **before allocation** (wire maximum: 2 MiB minus one byte). Compressed packets must declare an allowed size; `inflate_exact` bounds the output and rejects length mismatches. NBT compound/list nesting is capped at 512. Ingress validation rejects malformed fields rather than relying on a panic; handler isolation is a backstop. |
| Custom `megu:*` payloads | `megu:claims_v1` and `megu:chunk_hash_sync_v1` (`CKH1`) are decoded fail-closed and bounded before allocation: 4096 claim entries per batch, 512 roster entries, 256 B strings; 1 MiB per `CKH1` frame, 4096 chunks per frame, 65 536 delta edits per chunk, 128 B epochs. A truncated, oversized, wrong-version or unknown-tag frame is rejected, never partially applied. `megu:voice_v1`'s `VCFG` frame is a fixed 32 B. |
| Installed content | ZIP/JAR inspection bounds archive and member sizes and expansion. Pack checks reject unsafe paths. These checks are not a sandbox for arbitrary mod code or shaders; install only content you trust. |

## Keep administration private

RCON is disabled unless both `MEGU_RCON_PORT` and a nonempty `MEGU_RCON_PASS` are configured. It binds to loopback by default. Password comparison is constant-time; failed authentication is counted per IP (`MEGU_RCON_MAX_FAILURES`, default 5), with a lockout starting at `MEGU_RCON_LOCKOUT_SECS` (default 30 seconds). **RCON is plaintext**, regardless of game encryption. Keep it on loopback or use an authenticated private tunnel; lockout cannot protect a password in transit.

## Opt-in official modules (`megu-modules.toml`)

`megu-modules.toml` in the server directory switches the seven official modules (`container_protection`, `town_claims`, `delta_audit_rollback`, `role_permissions`, `homes_warps_economy`, `live_web_map`, `region_builder`). Every switch defaults to `false`, so a bare launch is pure Vanilla. The reader owns a deliberately small, strict TOML subset: unknown keys, wrong types, missing fields and an unsupported `schema_version` are hard errors. A missing file is the default-OFF config and a malformed one logs the reason and falls back to **all seven OFF**, so a typo can never half-enable a module; the enabled names appear in the boot log only once at least one is on. The file is re-read on reload, and writing it is an operator action — a typo gate, not an authorization boundary, since anyone who can write the server directory can enable any module.

## Opt-in proximity voice (`VCR1`)

The `VCR1` proximity voice relay is off by default and inert when off: with `MEGU_VOICE_PORT` unset (or `0`) no socket is opened, no tick work runs and no frame is sent. The same relay can run in-process (`MEGU_VOICE_PORT`) or as the `megu-voice-relay` sidecar.

- **Bind:** `MEGU_VOICE_BIND` defaults to `127.0.0.1`. A non-loopback bind is refused unless `MEGU_ALLOW_PUBLIC_BIND=1` is set — the same switch that permits it for the game, RCON and resource-pack listeners, and like those it authenticates nobody and opens no firewall. `MEGU_VOICE_MAX_DISTANCE` defaults to `48` (clamped `4..=256`) and `MEGU_VOICE_WHISPER_DISTANCE` to `16` (clamped to `[2, max_distance]`).
- **Admission:** each joined player gets a 16-byte secret drawn from the OS CSPRNG, published only over the authenticated game connection in the fixed 32-byte `VCFG` frame on `megu:voice_v1`. `VoicePacket::Auth` compares it in constant time, so the UDP side authenticates against the game session instead of a shared server-wide password. Any failure (missing entropy, malformed port, refused bind) logs `proximity voice (VCR1) disabled: <reason>` and boots with voice off.
- **Abuse limits:** every datagram is capped at 1400 B before decode, a per-sender sliding window (1 s, 64 admitted `MicFrame`s) drops floods, and malformed / unauthenticated / rate-limited drops are counted and logged when the relay closes.
- **No confidentiality:** audio is not encrypted past the session secret. `VCR1` binds a UDP peer to a game session; it does not hide voice from someone who reads the `VCFG` frame or observes the socket. Use a tunnel if the path itself must be private.
- **Client side:** voice is opt-in per client (Settings → Audio → Proximity Voice, plus the `V` push-to-talk hold and `N` mic-mute toggle). A machine with no capture backend — macOS and Windows in this release, or a Linux host whose `pw-cat`/`parec`/`arecord` probe fails — degrades to receive-only with one diagnostic line instead of breaking the session.

## Plan for recovery

- Run Megu under a supervisor. If the authoritative tick thread unwinds, `catch_unwind` lets the process report the panic and exit with code **70** so the supervisor can restart it, rather than leaving a listener serving a stalled world.
- Each world overlay is saved via a synced temporary file and atomic rename. The previous save is kept as `.bak`; `MEGU_BACKUP_INTERVAL_SECS` (default 600) controls rotation of the older `.bak.1` and `.bak.2` generations. Separate snapshots under `backups/` are opt-in via `MEGU_BACKUP_MAX_KEEP`. Keep an off-host copy and test restoration.
- The skin lookup cache is capped at 1,024 entries. Both hits and misses expire, so arbitrary player names cannot grow the cache indefinitely.
- The shared crash reporter redacts recognized user paths, IPv4 addresses and tokens. Server tick-crash reports use this reporter in `mod-suite` builds; the fallback report includes the panic detail verbatim. Review reports and console logs before sharing, even when redaction is enabled.

See the [full threat model](docs/threat-model.md) for trust boundaries and residual risks, and the [operator guide](docs/operator-guide.md) for configuration. To report a vulnerability privately, follow [SECURITY.md](SECURITY.md); do not post it in a public issue.
