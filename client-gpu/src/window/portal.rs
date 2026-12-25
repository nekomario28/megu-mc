// SPDX-License-Identifier: LGPL-3.0-or-later
//! Seamless portal channel: gate views, one-way arrival effects and the portal world view.

use super::*;

use megu_core::coords::CoordMap;

// ---------------------------------------------------------------------------
// Seamless portal world view (`megu:portal_seamless_v1` gate family)
// ---------------------------------------------------------------------------

/// Maximum simultaneously registered seamless gates — mirrors the
/// renderer's `MAX_SEAMLESS_PORTAL_GATES` staging cap; a ninth
/// `RegisterGate` evicts the oldest gate wholesale (spec + chunk cache).
pub(in crate::window) const MAX_PORTAL_WORLD_GATES: usize = 8;

/// Maximum destination chunk slices cached per gate — bounded so a
/// hostile stream cannot grow the view without limit.
pub(in crate::window) const MAX_GATE_PORTAL_CHUNKS: usize = 25;

/// Canonical The End obsidian-platform landing `(100.5, 49.0, 0.5)` — the
/// same coordinate `megu_proto::seamless_portal`'s
/// `resolve_portal_destination` pins for `PortalKind::End` entry. An
/// End-entry gate is structurally one-way: crossing it lands the player
/// on the platform and the gate closes with no reciprocal return gate.
pub(in crate::window) const END_PORTAL_PLATFORM_LANDING: [f64; 3] = [100.5, 49.0, 0.5];

/// `target_dim` id marking an End-entry seamless gate.
pub(in crate::window) const END_DIM_ID: &str = "minecraft:the_end";

/// `true` for an End-entry gate (`target_dim == "minecraft:the_end"`) —
/// the structural one-way contract: crossing removes the gate immediately
/// and lands on the obsidian platform, never registering a return gate.
pub(in crate::window) fn is_end_one_way_gate(spec: &SeamlessGateSpec) -> bool {
    spec.target_dim == END_DIM_ID
}

// ---------------------------------------------------------------------------
// Seamless Portals toggle seam (built-in module #6)
// ---------------------------------------------------------------------------

/// The single Seamless Portals opt-in seam.
///
/// `qol.seamless_portals` — the built-in module #6 row in the Mods screen —
/// is resolved here and nowhere else: the `megu:portal_seamless_v1` channel
/// ingest, the eased crossfade atmosphere, the loading-screen suppression
/// and the per-gate pass configs all ask this one function. While it answers
/// `false` (the shipped default) the client stages zero portal passes and
/// suppresses nothing, so a player who never opts in sees 1.21.1's own
/// hard-cut portal transition exactly.
///
/// Separating the module into a standalone mod means replacing this body
/// with that mod's own enable flag; no other call site has to change.
pub(in crate::window) fn seamless_portals_active(settings: &UiSettings) -> bool {
    settings.qol.seamless_portals
}

/// This frame's seamless-gate pass configs, one per *nested* destination
/// view.
///
/// Empty while [`seamless_portals_active`] is `false` — the renderer is
/// handed `&[]`, so no gate pass runs and vanilla's portal transition is
/// untouched. While it is `true`, [`plan_recursive_portal_views`] lays out
/// the bounded portal-in-portal chain the frame camera can actually see
/// through the gates sourced in `dim`
/// (`max_depth = `[`MAX_PORTAL_RECURSION_DEPTH`]), and each planned view
/// becomes one [`SeamlessPortalPassConfig`]:
///
/// * a view seen straight from the frame camera (`depth 1` in the plan) is
///   [`build_portal_camera_uniforms`] — destination camera plus the oblique
///   clip and stencil aperture in the frame camera's own frame;
/// * a deeper view is [`build_nested_portal_camera_uniforms`] against its
///   parent's [`SeamlessPortalPassConfig::camera`], so its `view_proj` and
///   aperture land in the *parent's* frame, which is exactly what the nested
///   composite needs. Its staged depth is the parent's `+ 1`, the renderer's
///   own chain-position convention (the plan counts levels from `1`, a staged
///   config from `0`).
///
/// The planner answers deepest-first; the renderer needs every parent staged
/// before the child nested inside it, so the plan is walked in reverse into a
/// slot table that records where each plan entry landed. That slot table is
/// what [`SeamlessPortalPassConfig::parent_index`] must name, because the
/// plan's own `parent_index` indexes the plan's own ordering. The result
/// keeps discovery order inside a level, and the two vectors are reserved at
/// the plan's length up front so a steady frame reallocates nothing.
pub(in crate::window) fn seamless_portal_pass_configs(
    settings: &UiSettings,
    portal_world: &PortalWorldView,
    dim: &str,
    camera: &Camera,
    aspect: f32,
    gate_target_dim: &dyn Fn(u64) -> Option<u32>,
) -> Vec<SeamlessPortalPassConfig> {
    if !seamless_portals_active(settings) {
        return Vec::new();
    }
    // `plan_recursive_portal_views` filters `source_dim` at each recursion
    // depth (the active dimension at depth 1, then each parent gate's
    // `target_dim` for nested views), so pass every registered gate (bounded
    // by `MAX_PORTAL_WORLD_GATES`).
    let gates: Vec<SeamlessGateSpec> = portal_world.specs().cloned().collect();
    if gates.is_empty() {
        return Vec::new();
    }
    let views = plan_recursive_portal_views(
        camera.position.map(f64::from),
        camera.forward_vector(),
        camera.up_vector(),
        dim,
        &gates,
        MAX_PORTAL_RECURSION_DEPTH,
    );
    if views.is_empty() {
        return Vec::new();
    }
    let mut configs: Vec<SeamlessPortalPassConfig> = Vec::with_capacity(views.len());
    let mut plan_slot: Vec<Option<usize>> = vec![None; views.len()];
    for (plan_index, view) in views.iter().enumerate().rev() {
        let Some(gate) = gates.iter().find(|gate| gate.gate_id == view.gate_id) else {
            continue;
        };
        // Deepest-first ordering guarantees a nested view's parent was
        // already staged in this walk whenever `plan_slot` holds it.
        let parent_index = view
            .parent_index
            .and_then(|index| plan_slot.get(index).copied().flatten());
        let config = match parent_index {
            Some(parent_index) => {
                let Some(parent) = configs.get(parent_index).copied() else {
                    continue;
                };
                build_nested_portal_camera_uniforms(
                    &parent.camera,
                    gate,
                    aspect,
                    parent.depth.saturating_add(1),
                    parent_index,
                )
            }
            None => build_portal_camera_uniforms(camera, gate, aspect),
        };
        let Some(mut config) = config else {
            continue;
        };
        // The destination view renders the gate's target dimension: tag it
        // so the composed pass can skip sub-world geometry owned by any
        // other dimension (mirrors included — they only draw in their own).
        // The PLK1 link is the authority for aeronautics dims; without one,
        // vanilla dimension names still resolve to their raw slots, while a
        // custom name has no numeric authority and stays `None` — the pass
        // then draws no network sub-worlds rather than guessing a slot.
        config.subworld_dim = gate_target_dim(config.gate_id).or_else(|| {
            let legacy = megu_proto::subworld_wire::legacy_dimension_id(&gate.target_dim);
            (legacy <= 2).then_some(legacy)
        });
        plan_slot[plan_index] = Some(configs.len());
        configs.push(config);
    }
    configs
}

/// One detected gate crossing: where the player lands in the target
/// dimension, the yaw the camera gains, and whether the crossing closed
/// a one-way End-entry gate.
#[derive(Clone, Debug, PartialEq)]
pub struct SeamlessGateCrossing {
    /// The gate that was crossed.
    pub gate_id: u64,
    /// Dimension the player emerges into (`SeamlessGateSpec::target_dim`).
    pub target_dim: String,
    /// Landing position in `target_dim` — the continuous
    /// `cross_portal_step` mapping, or [`END_PORTAL_PLATFORM_LANDING`]
    /// for a one-way End entry.
    pub position: [f64; 3],
    /// Yaw delta in degrees the camera gains crossing the gate.
    pub yaw_delta_deg: f32,
    /// `true` when the crossing closed a one-way End-entry gate — the
    /// gate is already removed from [`PortalWorldView`] when this is
    /// emitted, and no reciprocal return gate exists.
    pub one_way: bool,
}

/// One registered gate plus its bounded destination chunk cache.
pub(in crate::window) struct PortalGateView {
    spec: SeamlessGateSpec,
    /// `(cx, cz)` → opaque destination chunk slice.
    chunks: CoordMap<(i32, i32), PortalChunkPayload>,
    /// Insertion order for [`MAX_GATE_PORTAL_CHUNKS`] FIFO eviction.
    chunk_order: VecDeque<(i32, i32)>,
}

impl PortalGateView {
    fn new(spec: SeamlessGateSpec) -> Self {
        Self {
            spec,
            chunks: CoordMap::default(),
            chunk_order: VecDeque::new(),
        }
    }
}

/// Client-side multi-dimension view behind the registered seamless
/// gates: the active [`SeamlessGateSpec`] registry plus each gate's
/// bounded destination chunk cache. Fed by the `MSP1` channel packets
/// (`RegisterGate`/`RemoveGate`/`PortalChunkSlice`), queried per frame
/// for portal pass configs, and walked for gate crossings.
#[derive(Default)]
pub struct PortalWorldView {
    gates: CoordMap<u64, PortalGateView>,
    /// Registration order driving the [`MAX_PORTAL_WORLD_GATES`] cap.
    gate_order: VecDeque<u64>,
    /// Most recent crossing [`Self::detect_crossing`] resolved.
    last_crossing: Option<SeamlessGateCrossing>,
}

impl PortalWorldView {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register or replace a gate spec. Re-registering an existing
    /// `gate_id` keeps its eviction slot; a new gate past
    /// [`MAX_PORTAL_WORLD_GATES`] evicts the oldest gate — spec and its
    /// whole chunk cache together.
    pub fn register_gate(&mut self, spec: SeamlessGateSpec) {
        if !self.gates.contains_key(&spec.gate_id) {
            if self.gates.len() >= MAX_PORTAL_WORLD_GATES {
                if let Some(oldest) = self.gate_order.pop_front() {
                    self.gates.remove(&oldest);
                }
            }
            self.gate_order.push_back(spec.gate_id);
        }
        self.gates.insert(spec.gate_id, PortalGateView::new(spec));
    }

    /// Drop a gate and its chunk cache; `false` when the id was unknown.
    pub fn remove_gate(&mut self, gate_id: u64) -> bool {
        let removed = self.gates.remove(&gate_id).is_some();
        if removed {
            self.gate_order.retain(|&id| id != gate_id);
        }
        removed
    }

    /// Drop every gate and chunk — dimension transfers and session
    /// resets invalidate the whole view at once.
    pub fn clear(&mut self) {
        self.gates.clear();
        self.gate_order.clear();
        self.last_crossing = None;
    }

    /// Store one destination chunk slice for `gate_id`. Slices for
    /// unknown gates, or naming a dimension other than the gate's
    /// `target_dim`, are dropped — they can race a `RemoveGate`. The
    /// per-gate cache holds at most [`MAX_GATE_PORTAL_CHUNKS`] slices
    /// with FIFO eviction; re-sending an existing `(cx, cz)` replaces
    /// the payload in place.
    pub fn insert_chunk_slice(
        &mut self,
        gate_id: u64,
        dim_id: &str,
        cx: i32,
        cz: i32,
        payload: PortalChunkPayload,
    ) {
        let Some(gate) = self.gates.get_mut(&gate_id) else {
            return;
        };
        if dim_id != gate.spec.target_dim {
            return;
        }
        let key = (cx, cz);
        if let Some(slot) = gate.chunks.get_mut(&key) {
            *slot = payload;
            return;
        }
        if gate.chunks.len() >= MAX_GATE_PORTAL_CHUNKS {
            if let Some(oldest) = gate.chunk_order.pop_front() {
                gate.chunks.remove(&oldest);
            }
        }
        gate.chunk_order.push_back(key);
        gate.chunks.insert(key, payload);
    }

    /// Registered specs in registration order — the renderer's portal
    /// pass config staging walks this.
    pub fn specs(&self) -> impl Iterator<Item = &SeamlessGateSpec> {
        self.gate_order
            .iter()
            .filter_map(|id| self.gates.get(id))
            .map(|gate| &gate.spec)
    }

    /// `true` when `gate_id` is registered.
    pub fn contains_gate(&self, gate_id: u64) -> bool {
        self.gates.contains_key(&gate_id)
    }

    /// Number of registered gates.
    pub fn len(&self) -> usize {
        self.gates.len()
    }

    /// `true` when no gates are registered.
    pub fn is_empty(&self) -> bool {
        self.gates.is_empty()
    }

    /// Cached destination chunk count for `gate_id` (`0` for unknown
    /// gates) — bounded-cache telemetry for tests and debug overlays.
    pub fn chunk_count(&self, gate_id: u64) -> usize {
        self.gates.get(&gate_id).map_or(0, |gate| gate.chunks.len())
    }

    /// The most recent crossing [`Self::detect_crossing`] resolved.
    pub fn last_crossing(&self) -> Option<&SeamlessGateCrossing> {
        self.last_crossing.as_ref()
    }

    /// Resolve a walk-through of `gate_id` between consecutive eye
    /// positions. [`cross_portal_step`] supplies the continuous mapped
    /// landing and yaw; an End-entry gate ([`is_end_one_way_gate`])
    /// overrides the landing with [`END_PORTAL_PLATFORM_LANDING`] and is
    /// removed immediately — the one-way contract leaves zero reciprocal
    /// return gate. Returns `None` when the segment does not actually
    /// cross the gate plane inside the rectangle.
    pub fn on_cross_seamless_gate(
        &mut self,
        gate_id: u64,
        prev: [f64; 3],
        next: [f64; 3],
    ) -> Option<SeamlessGateCrossing> {
        let spec = self.gates.get(&gate_id)?.spec.clone();
        let (mapped, yaw_delta_deg) = cross_portal_step(prev, next, &spec)?;
        let one_way = is_end_one_way_gate(&spec);
        let position = if one_way {
            END_PORTAL_PLATFORM_LANDING
        } else {
            mapped
        };
        if one_way {
            self.remove_gate(gate_id);
        }
        Some(SeamlessGateCrossing {
            gate_id,
            target_dim: spec.target_dim,
            position,
            yaw_delta_deg,
            one_way,
        })
    }

    /// Detect a walk-through of any gate whose `source_dim` is `dim`
    /// between `prev`/`next` eye positions (block coords, consecutive
    /// frames). The first crossing resolves through
    /// [`Self::on_cross_seamless_gate`] — including the End one-way
    /// removal — and is recorded as [`Self::last_crossing`].
    pub fn detect_crossing(
        &mut self,
        dim: &str,
        prev: [f64; 3],
        next: [f64; 3],
    ) -> Option<SeamlessGateCrossing> {
        self.detect_crossing_with_gate(dim, prev, next)
            .map(|(crossing, _)| crossing)
    }

    /// [`Self::detect_crossing`] plus the crossed gate's own spec.
    ///
    /// A one-way End crossing *removes* the gate as it resolves, so the
    /// source rectangle its closing rift seals only exists between the
    /// crossing and the removal — the spec is copied out here for consumers
    /// that need it afterwards (`ClosingRiftEffect::for_gate`).
    pub fn detect_crossing_with_gate(
        &mut self,
        dim: &str,
        prev: [f64; 3],
        next: [f64; 3],
    ) -> Option<(SeamlessGateCrossing, SeamlessGateSpec)> {
        let candidates: Vec<u64> = self
            .gate_order
            .iter()
            .copied()
            .filter(|id| {
                self.gates
                    .get(id)
                    .is_some_and(|gate| gate.spec.source_dim == dim)
            })
            .collect();
        for gate_id in candidates {
            let spec = self.gates.get(&gate_id).map(|gate| gate.spec.clone());
            if let Some(crossing) = self.on_cross_seamless_gate(gate_id, prev, next) {
                self.last_crossing = Some(crossing.clone());
                return spec.map(|spec| (crossing, spec));
            }
        }
        None
    }
}

impl GpuApp {
    /// Feed one raw `megu:portal_seamless_v1` (`MSP1`) channel payload
    /// into the Phase-1 seamless dimension transfer state machine.
    /// `false` for any other channel or a frame the fail-closed codec
    /// rejects — the caller keeps handling those as ordinary unknown
    /// channels. S2C variants drive standby-prefetch/commit bookkeeping;
    /// a `PrefetchAck` seen in-band is ignored (acks flow C2S only).
    ///
    /// While the Seamless Portals module is off ([`seamless_portals_active`])
    /// the whole family is `false` too: nothing is absorbed, so the vanilla
    /// transition is all that can happen.
    #[doc(hidden)]
    pub fn apply_seamless_portal_channel(&mut self, channel: &str, payload: &[u8]) -> bool {
        if channel != SEAMLESS_PORTAL_CHANNEL || !seamless_portals_active(&self.ui.settings) {
            return false;
        }
        let Ok(packet) = decode_seamless_portal_packet(payload) else {
            return false;
        };
        match packet {
            SeamlessPortalPacket::PrefetchHint(hint) => {
                self.seamless_portal.on_prefetch_hint(&hint);
            }
            SeamlessPortalPacket::PrefetchCancel { transfer_id } => {
                self.seamless_portal.on_prefetch_cancel(transfer_id);
            }
            SeamlessPortalPacket::CommitTransfer(commit) => {
                self.seamless_portal.on_commit_transfer(&commit);
                // A one-way End entry is the transfer that shut the gate
                // behind the player, so the arrival comfort settle and the
                // rift it seals ride this commit. The rift needs the source
                // rectangle, which only exists once this client watched the
                // crossing — that pending gate is consumed here, so a stale
                // rectangle can never seal a later transfer. The settle needs
                // no geometry and arms either way.
                if commit.target_dim_id == END_DIM_ID {
                    let gate = self.seamless_one_way_gate.take();
                    self.arm_seamless_one_way_arrival(gate);
                }
            }
            SeamlessPortalPacket::PrefetchAck { .. } => {}
            SeamlessPortalPacket::RegisterGate(spec) => {
                self.portal_world.register_gate(spec);
            }
            SeamlessPortalPacket::RemoveGate { gate_id } => {
                self.portal_world.remove_gate(gate_id);
            }
            SeamlessPortalPacket::PortalChunkSlice {
                gate_id,
                dim_id,
                cx,
                cz,
                chunk_payload,
            } => {
                self.portal_world
                    .insert_chunk_slice(gate_id, &dim_id, cx, cz, chunk_payload);
            }
        }
        true
    }

    /// `true` while the Phase-1 seamless transfer committed the live
    /// session's current dimension — a blocking "Loading Terrain" overlay
    /// (and the per-chunk arrival dissolve) must stay suppressed so the
    /// swap lands in one frame with zero black screen. Always `false` while
    /// the Seamless Portals module is off: vanilla's own loading screen is
    /// not something an opt-out client may suppress.
    #[doc(hidden)]
    pub fn seamless_loading_suppressed(&self) -> bool {
        if !seamless_portals_active(&self.ui.settings) {
            return false;
        }
        self.live.as_ref().is_some_and(|live| {
            self.seamless_portal
                .should_suppress_loading_screen(&live.world.dimension.name)
        })
    }

    /// Arm the one-way End arrival effects: the comfort settle that carries
    /// the camera from the vertical fall onto the platform stance, and the
    /// closing spatial rift the shut gate leaves behind.
    ///
    /// `gate` is the one-way source gate when this client walked through it —
    /// [`ClosingRiftEffect::for_gate`] seals that rectangle. A
    /// `CommitTransfer` that arrives without a local crossing still arms the
    /// settle, because the arrival is a *camera* comfort and needs no
    /// geometry. Nothing is armed while [`seamless_portals_active`] is
    /// `false`: a vanilla client keeps 1.21.1's instant teleport and no rift.
    ///
    /// The pending one-way gate itself is owned by the caller that saw the
    /// crossing ([`Self::seamless_one_way_gate`]); this only builds the
    /// effects from it.
    #[doc(hidden)]
    pub fn arm_seamless_one_way_arrival(&mut self, gate: Option<SeamlessGateSpec>) {
        if !seamless_portals_active(&self.ui.settings) {
            return;
        }
        // `EndArrivalComfortCurve`'s accessibility half: under
        // `reduced_motion` it reports `progress() == 1.0` from construction,
        // i.e. vanilla's instant arrival. `UiSettings` has no reduced-motion
        // row yet (Settings → Accessibility carries subtitles only), so an
        // opted-in client gets the smooth curve; this is the single place
        // that row will be threaded through.
        let reduced_motion = false;
        self.end_arrival_comfort = Some(EndArrivalComfortCurve::from_vertical_fall(reduced_motion));
        if let Some(gate) = gate {
            self.closing_rift = ClosingRiftEffect::for_gate(&gate, true, CLOSING_RIFT_SECS);
        }
    }

    /// Advance the one-way End arrival settle and the closing rift by one
    /// frame, dropping each the frame it finishes.
    ///
    /// Off means off: while the Seamless Portals module is disabled both are
    /// cleared here, so a module that turns off mid-transition leaves no
    /// camera stance and no rift behind. A zero, negative or non-finite `dt`
    /// is ignored by both curves' own `advance`.
    #[doc(hidden)]
    pub fn advance_seamless_one_way_effects(&mut self, dt: f32) {
        if !seamless_portals_active(&self.ui.settings) {
            self.clear_seamless_one_way_effects();
            return;
        }
        if let Some(curve) = self.end_arrival_comfort.as_mut() {
            curve.advance(dt);
            if curve.is_finished() {
                self.end_arrival_comfort = None;
            }
        }
        if let Some(rift) = self.closing_rift.as_mut() {
            rift.advance(dt);
            if rift.is_finished() {
                self.closing_rift = None;
            }
        }
    }

    /// Drop every one-way End artefact — a module opt-out, a disconnect and
    /// leaving the world all invalidate the arrival and its rift.
    #[doc(hidden)]
    pub fn clear_seamless_one_way_effects(&mut self) {
        self.end_arrival_comfort = None;
        self.closing_rift = None;
        self.seamless_one_way_gate = None;
    }

    /// This frame's arrival-comfort camera stance, `None` when the settle is
    /// not armed or has just finished.
    ///
    /// The curve is an *absolute* stance: it eases from the vertical-fall
    /// entry onto the platform stance (`END_ARRIVAL_SETTLED_YAW_DEG`, pitch
    /// and roll `0`). The frame camera therefore takes the curve's own
    /// orientation rather than an added offset — a delta added to the live
    /// look would double-count the entry stance the curve already starts
    /// from. Once the curve finishes it is dropped and the frame camera falls
    /// straight back to the server's landing pose, which is that same
    /// platform stance; `self.camera` is never written, so look input keeps
    /// accumulating in the player camera throughout the settle.
    pub(in crate::window) fn end_arrival_camera_stance(&self) -> Option<(f32, f32, f32)> {
        self.end_arrival_comfort
            .filter(|curve| !curve.is_finished())
            .map(|curve| (curve.yaw_deg(), curve.pitch_deg(), curve.roll_rad()))
    }
}
