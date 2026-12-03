# Portal mod coupling architecture

How one reusable portal/mount seam serves Create shafts, Aeronautics airships and
any future block-network or physics mod **without** putting a single mod's
vocabulary into the vanilla engine, and without making those mods link each
other.

The reusable code is [mod-offload/src/portal_link.rs](../mod-offload/src/portal_link.rs).
That file's module doc is the reference for the transform math; this page owns
the *boundary* — which tier each piece belongs to, and why.

## The three tiers

| tier | crate | owns | may depend on |
|---|---|---|---|
| engine | `core`, `proto`, `client-kernel`, `client-port` | vanilla world/protocol semantics, the `MSP1` seamless-transfer contract and its destination-camera math | engine only |
| platform | `mod-offload` | mod-agnostic reusable kernels: kinetic/fluid/logistics graphs, contraption pose math, and **`portal_link`** (gate links, straddling bodies, passenger eye crossings) | nothing (`mod-offload/Cargo.toml` declares no dependencies) |
| extras | `create-adapter`, future per-mod crates | one mod's content tables, registries, GUI, tuning and file formats | engine + platform |

The tier table the gate enforces is [tools/layers.json](../tools/layers.json);
`python3 tools/check_layers.py tiers` rejects any edge that points at a higher
tier, so "put it in the engine for now" is not available to a mod adapter.

## Why the portal math lives in `mod-offload`

- **The engine must not learn about portals-that-are-mod-content.** A vanilla
  Nether or End portal is engine semantics. A Create shaft passing through an
  Immersive-Portals-style gate, or an Aeronautics airship straddling two
  dimensions, is not: it is a *mod's* mechanic that happens to need the same
  spatial algebra. Putting it in `core`/`proto` would make the vanilla build
  carry, compile and test code for content it does not ship.
- **New math, not new content.** `portal_link` names no block, item, entity,
  dimension, texture or model. Dimensions are opaque `i32` ids the embedder
  assigns; a gate is a rectangle pair, a scale and a traversal policy. That is
  the whole reason several unrelated mods can share it — the same reason
  `kinetic_graph` and `fluid_network` are shareable.
- **Zero-cost when unused.** `mod-offload` is an optional root dependency behind
  `mod-suite`, and the crate itself has no `[dependencies]`, so a default
  vanilla build links none of this and the crate cannot acquire a transitive
  mod dependency without failing the tier gate.
- **Testable as math.** Every behaviour here is a function of numbers, so it can
  be pinned by unit tests in the crate instead of by a live game session. That
  is deliberately the only place these facts are pinned.

## What an adapter owns, and what it must not

An adapter (`create-adapter` today, a separate crate later) contributes the
*content-facing* half of each coupling:

- **Block-network coupling.** Which block faces carry a shaft, a cog, a pipe or a
  belt, what a rotation sense means for that block, and how a component time-slices
  are the adapter's facts. It asks
  `PortalLinkTable::resolve_portal_block_neighbor` / `coupled_block_pairs` for the
  geometry and hands the result to its own graph. The `axis_sign` on each edge is
  the only handedness datum it has to honour: a coupled gear train must invert a
  rotation sense on that edge or it will visibly counter-rotate across the gate.
- **Straddling bodies.** The hull data, the sub-world registry, the flight model
  and the client view owner are the adapter's. It asks
  `evaluate_body_crossing` which of the four outcomes holds and applies them: both
  half-space clips on the server for two-sided collision, the mirrored pose for the
  other dimension's copy, the `Crossed` pose as the authoritative switch.
- **Passenger cameras.** `PassengerEyeCrossing` answers only "did this eye cross a
  gate plane this tick, where does it come out". Committing that as a seamless
  transfer (`MSP1` `CommitTransfer`), keeping the mount attachment, and any
  accessibility easing on the arrival are the adapter's and the client's calls.

The rule that keeps this separable: **an adapter may consult the engine and the
platform contracts, but no adapter-level fact may flow back into them.** When an
adapter needs a number the platform cannot produce (a hull profile, a
per-block-axis rule, a mod's own dimension id), the number stays in the adapter.

## Conventions that make the seam unambiguous

These are the decisions a second implementer would otherwise get wrong, so they
are principles rather than details:

- **One mirror map, one rigid map.** Positions and ordinary vectors cross with the
  mirror-window map the client renders through (`L = B_target · F_n · B_sourceᵀ`,
  identical to `proto`'s `gate_point_to_destination` in
  [proto/src/seamless_portal.rs](../proto/src/seamless_portal.rs)), so the body
  the server moves and the geometry the client draws stay depth-consistent. A body
  is never mirrored, so orientation and angular velocity cross with the proper
  rotation that agrees with `L` on up and forward. Everything else — the
  handedness sign, the `-1` on the two lateral faces — follows from that pair
  rather than from per-call special cases.
- **A crossing is `+n → -n` on the frame it concerns.** Both directions of travel
  use the same predicate, which is what makes the block-step resolver, the eye
  helper and the body evaluator agree. A body that just arrived sits on the
  arrival frame's *front* side moving away, so the geometry — not a per-body flag —
  is what stops a fresh transfer from immediately reversing.
- **Fail closed, never round.** A non-axis-aligned face image answers `None`
  instead of snapping to the nearest axis, and a frame that is not finite, unit,
  orthogonal and right-handed is rejected rather than repaired. A silently
  rounded gate joins two unrelated components; a silently repaired frame renders
  a window that is subtly wrong — both are unrecoverable at the caller.
- **The frame decides the aperture, the body decides the fit.** `aperture_fit`
  compares the body's *own* projected footprint with the half extents, so
  "oversized" does not depend on where the body happens to sit. The `excess_*`
  values are the exact overflow, which is what a frame-collision response needs.

## Separating further

A future standalone crate, or a WASM mod, takes exactly one dependency — on the
platform tier — and adds `PortalGateLink` records to its own `PortalLinkTable`.
Nothing in `mod-offload` needs to change for that, and no engine change is
required to add one: a new mod's cost to the vanilla build is a new crate in the
`extras` tier. Persistent links are the `PLK1` frame in the same module, so a
server saves and reloads them without a mod-specific side channel.

`mod-offload` must stay inert for this to keep working. What does **not** belong
in it: a mod's namespace, block or entity names, vanilla content tables, GUI or
sound definitions, or any heuristic that is really "how mod X tunes its vehicles".
Those belong next to the mod, under the same no-hardcoded-content rules that
[AGENTS.md](../AGENTS.md) applies to the rest of the tree — see
[mod-author-guide.md](mod-author-guide.md) and
[rust-native-mods.md](rust-native-mods.md) for the mod-facing side of the same
boundary.
