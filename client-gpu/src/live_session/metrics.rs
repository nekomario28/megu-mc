// SPDX-License-Identifier: LGPL-3.0-or-later
//! Kernel/autotuner selection, frame timing and compact debug HUD metrics.

use super::*;

/// Sections per poll the priority-0 lane may rebuild inline, nearest
/// first — bounded so digging/placing reflects this same frame while a
/// near-field burst still defers the rest to the normal lanes.
pub(in crate::live_session) const PRIORITY_ZERO_INLINE_MAX: usize = 2;

/// Degenerate frustum the priority-0 lane passes to the ordered rebuild:
/// `box_in_frustum` tests `nx·p + ny·p + nz·p + d >= 0`, so a single
/// zero-normal plane with `d = 1` passes every section box and the
/// queue key degenerates to pure camera distance.
pub(in crate::live_session) const ALL_INCLUSIVE_PLANES: [[f32; 4]; 1] = [[0.0, 0.0, 0.0, 1.0]];

/// `MeshJob::SectionMesh` submissions per poll. Bounded so a reconnect
/// or stream-in burst cannot flood the worker queue ahead of the inline
/// lane; unsent candidates retry next poll.
pub(in crate::live_session) const OFFTHREAD_SUBMIT_MAX: usize = 8;

/// Kernel challenger probe cadence: one poll in
/// [`KERNEL_PROBE_INTERVAL_POLLS`] dispatches under the alternate
/// [`ComputeKernelMode`], so [`KernelAutotuner::observe_sample`]
/// measures a real challenger timing instead of resampling the
/// incumbent's own clock forever — the 61-poll period is coprime with
/// the 60 Hz frame cadence and the 50 ms tick cadence so the probe
/// lands on a different pipeline phase each round.
pub(in crate::live_session) const KERNEL_PROBE_INTERVAL_POLLS: u64 = 61;

/// Whether the GPU paradigm benefits from GPU-driven indirect meshing draws.
///
/// Only tile-based (TBDR) parts must keep the fused single-pass path: their
/// depth lives in an on-tile buffer, so an extra pass costs a full tile
/// resolve. `LowPowerIntegratedWgpu` (Intel UHD, AMD Vega-class iGPUs) are
/// immediate-mode renderers with weak CPUs and no tile memory at all — they
/// are exactly the parts indirect submission helps most, because it collapses
/// thousands of per-section draw calls into one `multi_draw_indexed_indirect`
/// dispatch among uniform buckets. Treating them as single-pass-only threw
/// that away.
///
/// `prefer_single_pass_gpu` keeps its pass-count meaning for every plan; it
/// just no longer disables indirect draws, which is what this gate owns.
pub fn gpu_indirect_policy(paradigm: GpuComputeParadigm) -> bool {
    !matches!(paradigm, GpuComputeParadigm::TileBasedTbdr)
}

/// The [`UnifiedOptimizationPlan`] domain projections `client-gpu`
/// applies on startup and every settings/strategy push:
/// `chunk_mesh` (`DomainKind::Meshing` — `use_morton_layout` selects the
/// distance-ring + Z-order arena record ordering), `gpu_cull`
/// (`DomainKind::Lighting` — `prefer_single_pass_gpu` keeps the pass-count
/// hint while [`gpu_indirect_policy`] owns the indirect-draw gate), and
/// `shadow` (`DomainKind::ShadowRendering` — shadow scheduling hints).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClientDomainHints {
    /// `DomainKind::Meshing` projection — mesh/arena ordering hints.
    pub chunk_mesh: DomainSpecializationPlan,
    /// `DomainKind::Lighting` projection — visibility/occlusion dispatch.
    pub gpu_cull: DomainSpecializationPlan,
    /// `DomainKind::ShadowRendering` projection — shadow scheduling hints.
    pub shadow: DomainSpecializationPlan,
}

impl ClientDomainHints {
    /// Project the three client-gpu domains out of a unified plan.
    pub(in crate::live_session) fn for_plan(plan: &UnifiedOptimizationPlan) -> Self {
        Self {
            chunk_mesh: plan.for_domain(DomainKind::Meshing),
            gpu_cull: plan.for_domain(DomainKind::Lighting),
            shadow: plan.for_domain(DomainKind::ShadowRendering),
        }
    }
}

/// The off-thread `MeshJob::SectionMesh` submission cap the
/// [`DiscountedUcbAutotuner`] drain-profile `arm` applies for a poll —
/// the production consumption of `select_arm`: arm 0 is the
/// conservative profile (quarter-rate background drain, lightest
/// main-thread burst), arm 1 the balanced default
/// ([`OFFTHREAD_SUBMIT_MAX`]), arms 2 and 3 the aggressive and burst
/// profiles. Bounded at `4×` the steady cap so a runaway bandit can
/// never flood the worker queue ahead of the inline lane.
pub(in crate::live_session) const fn ducb_submit_cap(arm: usize) -> usize {
    match arm {
        0 => OFFTHREAD_SUBMIT_MAX / 4,
        1 => OFFTHREAD_SUBMIT_MAX,
        2 => OFFTHREAD_SUBMIT_MAX * 2,
        _ => OFFTHREAD_SUBMIT_MAX * 4,
    }
}

impl LiveSession {
    /// Authoritative server world clock (`set_time` time_of_day,
    /// reduced to the 0..24000 day cycle) — the renderer's
    /// `world_time_ticks` and the tactile/eclipse systems all key off it.
    pub fn world_time_ticks(&self) -> u64 {
        self.world.time_of_day.rem_euclid(24_000) as u64
    }

    /// Whole game ticks elapsed on the client-side `.mcmeta` animation
    /// clock (20 ticks per wall-clock second) — the value
    /// `GpuRenderer::tick_atlas_animations` consumes each frame.
    pub fn atlas_anim_tick(&self) -> u64 {
        (self.atlas_anim_clock * 20.0) as u64
    }

    /// Pick the kernel mode this poll dispatches under: the autotuner's
    /// `selected` on ordinary polls, the alternate mode once every
    /// [`KERNEL_PROBE_INTERVAL_POLLS`] polls. The challenger probe is
    /// what lets `observe_sample` enter its challenger-evaluation block
    /// at all — feeding it only `selected_mode()` kept every challenger
    /// statistic at zero samples forever. The dispatched mode is
    /// recorded in `executed_kernel_mode` so the frame-work feed in
    /// `record_frame_and_refresh_compact_debug_hud` credits the same arm the poll
    /// ran.
    pub(in crate::live_session) fn dispatch_kernel_mode(&mut self) -> ComputeKernelMode {
        self.kernel_probe_polls = self.kernel_probe_polls.wrapping_add(1);
        let mode = if self.kernel_probe_polls >= KERNEL_PROBE_INTERVAL_POLLS {
            self.kernel_probe_polls = 0;
            self.kernel_probe_count = self.kernel_probe_count.wrapping_add(1);
            match self.kernel_autotuner.selected_mode() {
                ComputeKernelMode::LutBatch => ComputeKernelMode::RecomputeSwar,
                ComputeKernelMode::RecomputeSwar => ComputeKernelMode::LutBatch,
            }
        } else {
            self.kernel_autotuner.selected_mode()
        };
        self.executed_kernel_mode = mode;
        mode
    }

    /// Pending [`SpeculativeChunkPrefetcher`] bets as
    /// `(chunk_x, chunk_z) -> camera-distance boost in blocks`, the
    /// consumption side of `prefetcher.entries()` the dirty-section
    /// drain applies: sections on the predicted movement heading read
    /// up to `PREFETCH_MAX_CHUNKS * PREFETCH_BOOST_BLOCKS_PER_RANK`
    /// blocks closer in the queue ordering, scaled by the entry's own
    /// priority rank. `CanceledStale` entries and duplicate bets resolve
    /// to the strongest surviving boost.
    pub(in crate::live_session) fn prefetch_boost_map(&self) -> BTreeMap<(i32, i32), f32> {
        let mut boosts: BTreeMap<(i32, i32), f32> = BTreeMap::new();
        for entry in self.prefetcher.entries() {
            if !matches!(entry.state, SpeculativeState::Pending) {
                continue;
            }
            let rank = entry.priority.min(PREFETCH_MAX_CHUNKS as u32) as usize;
            let boost = (PREFETCH_MAX_CHUNKS - rank) as f32 * PREFETCH_BOOST_BLOCKS_PER_RANK;
            boosts
                .entry((entry.cx, entry.cz))
                .and_modify(|b| *b = b.max(boost))
                .or_insert(boost);
        }
        for (&coord, &boost) in &self.prefetch_arrival_ring {
            boosts
                .entry(coord)
                .and_modify(|b| *b = b.max(boost))
                .or_insert(boost);
        }
        boosts
    }

    /// Per-poll dirty-mesh rebuild budget: the base slice scaled by the
    /// adaptive strategy's foreground worker count — the meshing critical
    /// path — clamped so a many-core host cannot spike one poll. The live
    /// frame-budget governor can further cap it via
    /// [`Self::governor_rebuild_cap`].
    pub fn mesh_rebuild_budget(&self) -> usize {
        const BASE_POLL_MESH_BUDGET: usize = 24;
        const MAX_FOREGROUND_SCALE: u32 = 2;
        let base = BASE_POLL_MESH_BUDGET
            * self
                .compute_strategy
                .workers
                .foreground_threads
                .clamp(1, MAX_FOREGROUND_SCALE) as usize;
        // The anti-windup PID's live scale (1.0 until the P² P95
        // bootstraps, shrinking under sustained frame-time pressure)
        // throttles the foreground rebuild allowance.
        let scaled = (base as f64 * self.budget_scale).ceil() as usize;
        // The dispatched kernel mode is a real scheduling knob, not just
        // a label: `LutBatch` is the coalesced-batch profile — the full
        // scaled budget rebuilds inline this poll — while
        // `RecomputeSwar` is the low-latency streaming profile — a
        // bounded inline slice with the tail handed to the off-thread
        // lane, the same trade the recompute-vs-table choice makes in
        // the kernel itself.
        let scaled = match self.executed_kernel_mode {
            ComputeKernelMode::LutBatch => scaled,
            ComputeKernelMode::RecomputeSwar => (scaled / 4).max(1),
        };
        scaled.max(1).min(self.governor_rebuild_cap)
    }

    /// Push this session's connect-time [`ComputeStrategy`] into
    /// `renderer`: upload-budget preset, mesh-worker hint, the
    /// negotiated render-scale/shadow defaults, and the resolved
    /// [`UnifiedOptimizationPlan`] domain hints (`chunk_mesh`, `gpu_cull`,
    /// `shadow`). Returns the negotiated shadow quality.
    pub fn apply_compute_strategy(&mut self, renderer: &mut GpuRenderer) -> BuiltinShadowQuality {
        // Re-resolve the unified plan on every push (startup and
        // settings): the profile plus the autotuner's live kernel choice
        // project into the domain hints below.
        let profile = detect_universal_hardware_profile();
        self.unified_plan =
            build_unified_optimization_plan(&profile, Some(self.kernel_autotuner.selected_mode()));
        self.domain_hints = ClientDomainHints::for_plan(&self.unified_plan);
        // The universal profile's GPU paradigm drives the renderer's
        // depth-store policy (TBDR adapters drop the depth tile).
        renderer.set_gpu_paradigm(profile.gpu_paradigm);
        // gpu_cull domain (Lighting): the GPU-driven indirect arena path is
        // engaged wherever the adapter proves `INDIRECT_EXECUTION` and the
        // paradigm is not tile-based. TBDR adapters keep the fused
        // single-pass/depth-tile path (an extra pass costs a tile resolve),
        // while immediate-mode iGPUs — `LowPowerIntegratedWgpu` included —
        // get indirect draws, which is precisely where collapsing thousands
        // of per-section calls onto a weak CPU pays off.
        renderer.set_gpu_indirect_enabled(
            renderer.indirect_execution_supported() && gpu_indirect_policy(profile.gpu_paradigm),
        );
        // chunk_mesh domain (Meshing): `use_morton_layout` selects the
        // distance-ring + Z-order tie-break for arena record ordering.
        renderer.morton_order_enabled = self.domain_hints.chunk_mesh.use_morton_layout;
        // shadow domain (ShadowRendering): shadow maps stay lazy on
        // every plan — the dirty-only cache already minimizes pass
        // count, so the negotiated quality below is untouched.
        let negotiated = renderer.apply_compute_strategy(&self.compute_strategy);
        self.compute_strategy_apply_count += 1;
        negotiated
    }

    /// How many times the adaptive strategy has been pushed into a
    /// renderer via [`Self::apply_compute_strategy`].
    pub fn active_compute_strategy_applied(&self) -> u64 {
        self.compute_strategy_apply_count
    }

    /// The kernel mode the adaptive autotuner currently dispatches,
    /// seeded from `compute_strategy` and updated by frame-time feedback.
    pub fn active_kernel_mode(&self) -> ComputeKernelMode {
        self.kernel_autotuner.selected_mode()
    }

    /// The kernel mode the current/last poll actually dispatched under —
    /// `selected_mode()` on ordinary polls, the challenger mode on
    /// probe polls. Differs from [`Self::active_kernel_mode`] exactly
    /// when a challenger measurement is in flight.
    pub fn executed_kernel_mode(&self) -> ComputeKernelMode {
        self.executed_kernel_mode
    }

    /// Counted challenger-probe dispatches — how many polls have run
    /// under the alternate kernel mode for real measurement.
    pub fn kernel_probe_count(&self) -> u64 {
        self.kernel_probe_count
    }

    /// Autotuner state for diagnostics/tests.
    pub fn kernel_autotuner(&self) -> &KernelAutotuner {
        &self.kernel_autotuner
    }

    /// Counted `kernel_autotuner.observe_sample` feeds — frame-time and
    /// measured mesh-batch samples combined. `> 0` proves the feedback
    /// loop executes live.
    pub fn autotuner_samples(&self) -> u64 {
        self.autotuner_sample_count
    }

    /// Streaming P² P95 of live frame WORK times (ms) — swapchain
    /// backpressure excluded — `None` until five valid samples bootstrap
    /// the five-marker estimate.
    pub fn p95_frame_ms(&self) -> Option<f64> {
        self.frame_p2_p95.estimate()
    }

    /// Streaming P² P99 of live frame WORK times (ms) — the 1%-low edge.
    pub fn p99_frame_ms(&self) -> Option<f64> {
        self.frame_p2_p99.estimate()
    }

    /// The anti-windup PID's current budget scale multiplying
    /// [`Self::mesh_rebuild_budget`] (`1.0` pre-bootstrap).
    pub fn frame_budget_scale(&self) -> f64 {
        self.budget_scale
    }

    /// The discounted-UCB drain-profile arm the current/last poll
    /// executed — `ducb.select_arm()` consumed live on the scheduling
    /// loop, then fed the timings that profile produced.
    pub fn ducb_selected_arm(&self) -> usize {
        self.ducb_arm_selected
    }

    /// Counted `ducb.observe` feeds — frame-time and mesh-batch samples.
    pub fn ducb_samples(&self) -> u64 {
        self.ducb_sample_count
    }

    /// The current [`UnifiedOptimizationPlan`] (refreshed by
    /// [`Self::apply_compute_strategy`]).
    pub fn unified_optimization_plan(&self) -> &UnifiedOptimizationPlan {
        &self.unified_plan
    }

    /// The `chunk_mesh`/`gpu_cull`/`shadow` domain projections applied
    /// to the renderer on the last strategy push.
    pub fn domain_hints(&self) -> &ClientDomainHints {
        &self.domain_hints
    }

    /// The local player's `(uuid, username)` — the identity the claims screen
    /// compares a synced owner id against to tell `OwnedBySelf` from
    /// `OwnedByOther`.
    ///
    /// The uuid is the one this session joined with (canonical hyphenated
    /// form, matching `ClaimsWireCell::owner_id`); the name comes from the
    /// server's player list once it names the local player, else the account
    /// name the session logged in with.
    pub fn local_player_identity(&self) -> (String, String) {
        let uuid = self.local_player_uuid.unwrap_or([0; 16]);
        let name = self
            .player_info
            .get(&uuid)
            .and_then(|entry| entry.name.clone())
            .unwrap_or_else(|| self.local_player_name.clone());
        (canonical_uuid(uuid), name)
    }

    /// IP of the game server this session is connected to.
    ///
    /// A [`megu_proto::voice_relay::VoiceConfigNotice`] carries only the relay's
    /// port because the relay shares the game host, so the caller forms
    /// `SocketAddr::new(ip, notice.udp_port)` from this and never from a guess.
    /// The worker reports the address it actually reached (the first resolved
    /// candidate, which is the one `TcpStream::connect` prefers) once, right
    /// after login; offline fixtures and pre-connect frames answer `None`.
    pub fn server_peer_ip(&self) -> Option<IpAddr> {
        self.server_peer_ip
    }

    /// The account uuid this session joined with, as the raw 16 wire bytes —
    /// the `player_uuid` a `VCR1` `Auth` binds the relay session to.
    pub fn local_player_uuid_bytes(&self) -> Option<[u8; 16]> {
        self.local_player_uuid
    }

    /// Live world position of a remote player, by uuid, for `VCR1` proximity
    /// panning.
    ///
    /// Vanilla binds a player entity to its profile by the uuid the server puts
    /// on `add_entity`, and the tab-list roster carries the same uuid, so a
    /// `PlayerSound` frame's `sender_uuid` resolves through the tracked entity
    /// table. Positions prefer the `entity_positions` mirror the audio listener
    /// already uses and fall back to the tracker's own accumulated `pos`.
    /// `None` means "not on screen" — the caller then lets
    /// `AudioRuntime::push_voice_pcm` fall back to centered, distance-attenuated
    /// playback instead of panning against a guessed origin.
    pub fn player_position_by_uuid(&self, uuid: &[u8; 16]) -> Option<[f32; 3]> {
        let eid = self
            .world
            .entities
            .iter()
            .find(|(_, entity)| {
                entity.uuid == *uuid && entity.entity_type == i32::from(PLAYER_ENTITY_TYPE_ID)
            })
            .map(|(eid, _)| *eid)?;
        let pos = self
            .entity_positions
            .get(&eid)
            .copied()
            .or_else(|| self.world.entities.get(&eid).map(|entity| entity.pos))?;
        Some([pos[0] as f32, pos[1] as f32, pos[2] as f32])
    }
}
