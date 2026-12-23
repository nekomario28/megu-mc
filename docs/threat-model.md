# Trust boundaries / 脅威モデル

Scope: megu's Minecraft game listener, Velocity identity forwarding,
RCON, local mod/pack and `megu-modules.toml` ingestion, the custom
`megu:*` plugin channels, the opt-in `VCR1` proximity voice relay, and the
optional Cloudflare Pages report relay.
Untrusted inputs include network packets (TCP and the voice UDP socket),
player names, forwarded identity claims until verified, uploaded archives,
operator configuration files, and user-submitted diagnostics.

## Boundary inventory

| Boundary | Trusted component / secret | Validation at entry | Residual limit |
| --- | --- | --- | --- |
| Game client → server | Server configuration and locally enforced permissions. Offline-mode names are only client claims. | Packet framing and connection/login limits; `offline_public_bind_check` rejects non-loopback offline binds without online mode, forwarding, or the explicit `MEGU_ALLOW_INSECURE_OFFLINE_PUBLIC=1` override. Online mode uses the session check and encryption path. | Offline-mode identity is unauthenticated, including on loopback. A local process or a deliberately exposed offline listener can impersonate names. Restrict network access and prefer online mode or a trusted proxy. |
| Velocity proxy → game server | `MEGU_VELOCITY_SECRET` shared with a controlled proxy. | Modern `velocity:player_info` forwarding authenticates the forwarded UUID/name with HMAC-SHA256 before the server marks the session authenticated. | The proxy and its secret are part of the trusted computing base. Keep the backend listener private so clients cannot bypass the proxy; rotate the forwarding secret if exposed. |
| RCON client → admin command executor | Operator-managed `MEGU_RCON_PASS` and the RCON bind interface. | Password compared in constant time, per-IP failed-authentication lockout, RCON disabled unless port and password are configured. Default bind is loopback. | **RCON is plaintext.** Use loopback or a VPN/private authenticated tunnel. A network observer on an exposed link can read credentials and commands; lockout does not prevent that. |
| Mod JAR / ZIP pack → loader and router | Local operator chooses which third-party mods/packs to install. | Bounded JAR scanning and archive/member inspection; `pack_router` verifies ZIP structure and member CRC, rejects traversal, unsupported/encrypted archives, excessive expansion, suspicious executable members and hazardous pack content. | Inspection is a compatibility and input-safety gate, not a guarantee that arbitrary mod bytecode or shaders are harmless. Install only trusted mods and keep file-system permissions restrictive. |
| `megu-modules.toml` → opt-in module gates | The operator's write access to the server directory. | A deliberately small strict TOML subset: unknown keys, wrong types, missing fields and an unsupported `schema_version` are hard errors, re-read on boot and on reload. A missing file is the default-OFF config; a malformed one logs the reason and falls back to **all seven modules OFF**, so a typo cannot half-enable a module. | Whoever can write the server directory can switch any official module on, and an enabled module then runs with full server privileges. The file is a typo gate, not an authorization boundary. |
| Game client → `megu:claims_v1` / `megu:chunk_hash_sync_v1` / `megu:voice_v1` payloads | The session identity established at login (online mode, verified Velocity forwarding, or the offline-mode caveat above). | Binary payloads are count- and length-bounded **before** allocation — claims batches 4096 entries, roster 512 entries, strings 256 B; `CKH1` frames 1 MiB, 4096 chunks per frame, 65 536 delta edits per chunk, epoch 128 B; `VCFG` exactly 32 B — and every decoder is fail-closed: truncated, oversized, wrong-version or unknown-tag frames are rejected rather than partially applied. | Every logged-in client may send these frames, so the bounds stop memory blowup and partial application, not semantic abuse: a well-formed claim edit or hash flood still costs the ordinary per-connection packet budget. |
| UDP peer → `VCR1` proximity voice relay (embedded `MEGU_VOICE_PORT`, or the `megu-voice-relay` sidecar) | A per-session 16-byte secret drawn from the OS CSPRNG and published only over the game connection's `megu:voice_v1` `VCFG` frame. | Opt-in and inert by default: no socket is opened unless `MEGU_VOICE_PORT` is set, the bind defaults to `127.0.0.1`, and a non-loopback `MEGU_VOICE_BIND` is refused without `MEGU_ALLOW_PUBLIC_BIND=1`. Every datagram is capped at 1400 B before decode, `VoicePacket::Auth` compares the secret in constant time, and a per-sender window (1 s, 64 admitted `MicFrame`s) drops floods; malformed, unauthenticated and rate-limited drops are counted and logged when the relay closes. | `VCR1` is session-bound admission, **not** confidentiality: voice payloads are not encrypted past the secret, so an observer who learns the secret can decode audio, and a peer that learns it can inject audio until the session ends. The secret rides the game connection, so anything that can read that connection's `VCFG` frame can authenticate to the relay. |
| HTTP client → Cloudflare Pages `/api/report` | Pages secrets, GitHub fine-grained PAT, configured `CRASH_INDEX` KV, and Cloudflare's client-IP header. | 4 KiB JSON cap, schema/field limits and server-side redaction; Turnstile token mandatory for **crash, bug and idea** when `TURNSTILE_SECRET_KEY` is configured; missing secret returns 503 unless `ALLOW_DEV_UNVERIFIED_REPORTS='1'`. Five requests per IP per ten minutes; KV-backed `rl:` counters and isolate-local fallback; KV dedup for all kinds. | Rate limits and dedup are best-effort across concurrent isolates because KV is eventually consistent. An absent KV binding prevents issue dedup and returns 503 for otherwise valid reports. Never deploy the development override in production. |
| Client diagnostic/report form → Pages Function → GitHub Issue | User approval to submit, restricted `GITHUB_TOKEN` with `issues:write` on the target repository. | Client-side payload preparation plus the function's independent size, schema, redaction, Turnstile and rate-limit checks. Identical crash fingerprints, bug keys and normalized idea text reuse existing issue records when KV is available. | GitHub Issues can be public; redaction is pattern-based and may miss sensitive content. Review diagnostics before submission. Duplicate issue creation remains possible under concurrent KV races. PAT revocation/rotation is an operator-runbook task. |

## Deployment responsibilities and verification boundary

- **Game exposure:** leave the game listener on loopback for local use. For
  external clients, enable online mode or verified Velocity forwarding and
  enforce network restrictions. `MEGU_ALLOW_PUBLIC_BIND=1` opts into
  network binding; `MEGU_ALLOW_INSECURE_OFFLINE_PUBLIC=1` is a separate,
  explicitly dangerous override of the offline identity guard.
- **Control channels:** bind RCON to loopback or carry it through an access-
  controlled VPN. Keep passwords and the Velocity forwarding secret out of
  source control. Per-IP lockouts limit guessing but cannot encrypt traffic.
- **Voice relay:** leave `MEGU_VOICE_PORT` unset unless proximity voice is
  wanted; when it is, keep `MEGU_VOICE_BIND` on loopback and reach players
  through the relay sidecar or a tunnel. `MEGU_ALLOW_PUBLIC_BIND=1` only permits
  the bind — it authenticates nobody, and the UDP session secret is the whole
  admission story. A refused voice configuration logs
  `proximity voice (VCR1) disabled: <reason>` and boots with voice off.
- **Report relay:** grant the Pages token access only to the intended GitHub
  repository with `issues:write`, provision `CRASH_INDEX` and the production
  Turnstile secret, and rotate/revoke the PAT through the operator's secret
  management runbook. `website/site-config.js` already points
  `reportApiUrl` at `/api/report` and the form mounts a Turnstile widget and
  sends its token, but `turnstileSiteKey` is still empty there: with no site key
  the widget never renders, no token is produced, and the Function answers 503
  once `TURNSTILE_SECRET_KEY` is configured. Production submission therefore
  needs the site key (client) and the secret (Pages) together.
- **Evidence:** the website unit harness uses mocked Turnstile, KV and GitHub.
  These tests cover function behavior, not real edge KV consistency, proxy
  identity validation, internet deployment or mod execution isolation.

Security reporting follows [SECURITY.md](../SECURITY.md). See
[SECURITY_NOTES.md](../SECURITY_NOTES.md),
[AUDIT_WIRE.md](../evidence/foundation/audit-snapshots/AUDIT_WIRE.md), and
[operator-guide.md](operator-guide.md) for network controls and operator settings.
