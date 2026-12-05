# Seamless Portal — The End One-Way & Transition Presentation Plan

Date: 2026-11-30
Status: Design note / deferred presentation ideas (keep `VisualStylePreset::Vanilla` strictly vanilla-default).

## 1. Structural invariants (required for End Seamless Portal)

- **Vanilla obsidian spawn platform**: Entering an Overworld End Portal via Seamless Portal MUST land the player at the canonical vanilla End spawn `(100.5, 49.0, 0.5)` above the regenerated `5x5` obsidian platform at `y = 48` (clearing the `5x3x5` air headroom above, matching vanilla `EndPortalBlock` / `ServerLevel.makeObsidianPlatform`).
- **Structural one-way gate (`PortalDirection::OneWay`)**:
  - Unlike bidirectional Nether / custom dimension gates, an End entry gate has **no reciprocal return portal** on the End side.
  - Immediately upon crossing (`CommitTransfer` / `cross_portal_step`), the client removes/closes the active portal view (`RemoveGate`) and drops the entry-side portal plane so the player cannot turn around or step back through the entry gate.
  - Returning to the Overworld remains exclusively via the vanilla central End Exit Portal after defeating the Ender Dragon.

## 2. Deferred presentation & comfort ideas (opt-in / MeguNatural / Seamless Portal polish)

- **Motion-sickness-safe smooth gravity/orientation transition**:
  - Overworld End Portals are horizontal floor openings (player falls straight down `-Y`), whereas arrival on the End obsidian platform stands upright facing West (`yaw = 90°`).
  - Rather than a jarring 90° snap or disorienting full-spin roll, apply a short, comfort-safe eased orientation / gravity-alignment curve (damped pitch/horizon settle with optional reduced-motion toggle that falls back to instant upright settle) so falling into the horizontal rift transitions smoothly onto the obsidian platform without VR/FPS motion sickness.
- **Closing rift visual effect ("裂け目が閉じる演出")**:
  - Immediately after the player passes through the one-way gate into The End, render a brief closing spatial rift / shrinking tear effect above/behind the arrival point (e.g., 0.4–0.7s eased aperture collapse + subtle particle/audio tail) that visually communicates that the one-way passage has sealed shut behind the player.
  - Purely visual/opt-in — zero gameplay hitbox/collision side effects and strictly off in `VisualStylePreset::Vanilla`.
