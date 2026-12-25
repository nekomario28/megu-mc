// SPDX-License-Identifier: LGPL-3.0-or-later

// ---------------------------------------------------------------------------
// Generic mod-block `on_use` dispatch — one table every modded workstation
// routes through instead of bespoke per-mod handlers.
// ---------------------------------------------------------------------------

/// What [`live_mod_block_on_use`] resolved for the clicked cell.
#[cfg(feature = "mod-suite")]
#[derive(Clone, Debug, PartialEq)]
pub enum LiveModUseOutcome {
    /// A `*cooking_pot` workstation took `held_item` into its input slots;
    /// `gui` is the ready-to-send `megu:gui_v1` widget batch.
    CookingPot { accepted: u32, gui: Vec<u8> },
    /// A `*cutting_board`-style workstation ran `held_item` under
    /// `held_tool` through the shared cutting-recipe table.
    Cutting(CuttingOutcome),
    /// The cell's generic capability endpoint accepted `held_item`
    /// through the shared bus.
    CapabilityFeed { accepted: u32 },
    /// A fluid endpoint exchanged `held_item` (a `*_bucket` or plain
    /// `bucket`) for `fluid_mb` of `fluid_id`.
    FluidExchange {
        /// mB moved into (`fill`) or out of (`drain`) the endpoint.
        fluid_mb: u64,
        /// Namespaced fluid id exchanged, when known.
        fluid_id: Option<String>,
    },
}

/// Resolve the canonical block name for any live state id — JAR plan
/// blocks first, then the vanilla/Create-aware registry table.
#[cfg(feature = "mod-suite")]
fn live_mod_block_name_of(st: u32) -> String {
    live_mod_name_for_state(st)
        .or_else(|| breg().map(|reg| reg.name_of(st).to_string()))
        .unwrap_or_else(|| "minecraft:air".to_string())
}

/// Right-click a live cooking pot at `(dim, x, y, z)` with `held_item`:
/// pushes the stack through the shared bus endpoint (the same
/// simulate-then-commit path Create ducts use, so the canonical pot
/// state — not a shadow copy — receives it), then returns the accepted
/// count plus the pot's `megu:gui_v1` widget batch for the caller to
/// push over [`LIVE_MOD_GUI_V1_CHANNEL`]. `None` when no live pot
/// occupies the cell.
#[cfg(feature = "mod-suite")]
fn live_mod_cooking_pot_use(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    held_item: &str,
) -> Option<(u32, Vec<u8>)> {
    let batch = {
        let suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
        if !suite.active {
            return None;
        }
        let adapter = suite.cooking_pots.get(&(dim, x, y, z))?;
        let guard = adapter.lock().unwrap_or_else(|e| e.into_inner());
        live_mod_gui_v1_cooking_pot_batch(guard.pot())
    };
    let accepted = live_cap_insert_item(dim, x, y, z, None, held_item, 1, &[], false);
    Some((accepted, batch))
}

/// Generic mod-block `on_use` dispatch — the single table every modded
/// workstation routes through instead of per-mod handlers. Consulted in
/// order: cooking-pot workstations (bus insert + `megu:gui_v1` batch),
/// cutting-board workstations (shared recipe arbitration), fluid
/// endpoints (`*_bucket` pour/drain), then any other capability endpoint
/// (generic item feed). `held_item`/`held_tool` are canonical `ns:path`
/// ids; an empty hand passes `""`. `seed` feeds the cutting recipe's
/// deterministic output roll. `None` means no mod handler claimed the
/// click — the caller falls through to vanilla placement/interact.
#[cfg(feature = "mod-suite")]
pub fn live_mod_block_on_use(
    dim: u32,
    x: i32,
    y: i32,
    z: i32,
    held_item: &str,
    held_tool: &str,
    seed: u64,
) -> Option<LiveModUseOutcome> {
    let dim = DimId::from_raw(dim);
    if !live_mod_suite()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .active
    {
        return None;
    }
    let block_id = live_mod_block_name_of(block_at_dim(dim, x, y, z));
    if block_id.ends_with("cooking_pot") {
        if let Some((accepted, gui)) = live_mod_cooking_pot_use(dim, x, y, z, held_item) {
            return Some(LiveModUseOutcome::CookingPot { accepted, gui });
        }
    }
    if block_id.ends_with("cutting_board") && !held_item.is_empty() {
        if let Some(outcome) = live_mod_cutting_board_use(held_item, held_tool, seed) {
            return Some(LiveModUseOutcome::Cutting(outcome));
        }
    }
    // Bucket interactions with fluid endpoints: a `ns:*_bucket` fills the
    // tank with its namesake fluid (`minecraft:water_bucket` -> `minecraft:water`);
    // a plain `minecraft:bucket` drains 1000 mB back out.
    if let Some(fluid_base) = held_item.strip_suffix("_bucket") {
        let namespaced = fluid_base.contains(':')
            && fluid_base.rsplit(':').next().is_some_and(|p| !p.is_empty());
        if namespaced {
            let accepted = live_cap_fill_fluid(dim, x, y, z, fluid_base, 1_000, &[], false);
            if accepted > 0 {
                return Some(LiveModUseOutcome::FluidExchange {
                    fluid_mb: accepted,
                    fluid_id: Some(fluid_base.to_string()),
                });
            }
        }
    } else if held_item == "minecraft:bucket" {
        if let Some(drained) = live_cap_drain_fluid(dim, x, y, z, 1_000, false) {
            return Some(LiveModUseOutcome::FluidExchange {
                fluid_mb: drained.amount_mb,
                fluid_id: Some(drained.fluid_id),
            });
        }
    }
    if !held_item.is_empty() {
        let accepted = live_cap_insert_item(dim, x, y, z, None, held_item, 1, &[], false);
        if accepted > 0 {
            return Some(LiveModUseOutcome::CapabilityFeed { accepted });
        }
    }
    None
}
