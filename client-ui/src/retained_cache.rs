// SPDX-License-Identifier: LGPL-3.0-or-later
#![forbid(unsafe_code)]

//! Zero-alloc retained UI tessellation cache.
//!
//! The window loop used to fingerprint one monolithic [`UiDrawList`]
//! per frame and re-tessellate *everything* whenever any pixel of UI
//! changed. [`UiRetainedCache`] replaces that with per-layer retained
//! geometry built directly on `megu-core`'s revision machinery:
//!
//! * [`UiLayerBus`](megu_core::rev::UiLayerBus) — one revision counter
//!   per [`UiLayer`]; the host bumps a layer only when that layer's
//!   draw list actually changed.
//! * [`RetainedLayerTracker`] — diffs the bus against the last bake;
//!   `poll` returning [`DirtyLayers::NONE`] means the frame does
//!   **zero** tessellation work.
//! * [`IncrementalDag`] — a 9-node graph (`7 layer inputs → composite →
//!   upload`). Dirty inputs poison the composite; the composite's
//!   [`recompute_with_cutoff`](megu_core::dep_graph::IncrementalDag::recompute_with_cutoff)
//!   rescues the upload node when the merged vertex stream comes out
//!   bit-identical, so even a content-identical re-bake costs no PCIe
//!   upload.
//!
//! Steady-state contract: every buffer is a retained `Vec` cleared and
//! refilled in place — idle frames perform 0 tessellations, 0 heap
//! allocations and 0 GPU buffer re-uploads.
//!
//! Everything an upload needs is a by-product of that one merge pass:
//!
//! * the **content digest** ([`MeshHasher`]) is folded into the copy loop, so
//!   the merged stream is never re-walked just to hash it;
//! * the **quad census** ([`UiQuadCensus`]) is emitted by the tessellator per
//!   layer and merely summed here, so the upload seam never classifies quads;
//! * the **raw `[f32; 8]` image** ([`raw_ui_vertex`]) of the batch is published
//!   through [`with_composite_upload`], so the GPU upload adopts it with
//!   `bytemuck::cast_slice` instead of copying vertex fields.

use megu_core::dep_graph::{IncrementalDag, NodeId};
use megu_core::rev::{DirtyLayers, RetainedLayerTracker, UiLayer, UiLayerBus};

use crate::draw::{
    tessellate_draw_list_full_census, GuiSpriteAtlas, ItemIconAtlas, UiDrawList, UiQuadCensus,
    UiVertex,
};

/// Number of retained layers — the 7 canonical [`UiLayer`]s.
pub const RETAINED_LAYER_COUNT: usize = UiLayer::COUNT;

/// Raw `[x, y, u, v, r, g, b, a]` image of one [`UiVertex`] — byte-for-byte the
/// 32-byte `UiQuadVertex` layout the UI pipeline reads, so an upload seam can
/// `bytemuck::cast_slice` a run of these straight into `queue.write_buffer`
/// with no field-by-field copy and no `unsafe`.
#[inline]
pub fn raw_ui_vertex(vertex: &UiVertex) -> [f32; 8] {
    [
        vertex.position[0],
        vertex.position[1],
        vertex.uv[0],
        vertex.uv[1],
        vertex.color[0],
        vertex.color[1],
        vertex.color[2],
        vertex.color[3],
    ]
}

/// Bit-exact identity of one vertex against a raw image word — the endpoint
/// fingerprint the upload handoff verifies before adopting a published image.
#[inline]
fn raw_vertex_bits(vertex: &UiVertex) -> [u32; 8] {
    raw_ui_vertex(vertex).map(f32::to_bits)
}

/// FNV-1a over the exact words the GPU upload would carry — vertices (f32 bits)
/// then indices — so [`IncrementalDag`]'s early-cutoff only ever rescues an
/// upload when the merged stream is truly identical.
///
/// The composite feeds it **inside** its merge walk, so the merged stream is
/// digested and copied in one pass rather than merged and then re-walked for a
/// digest.
#[derive(Clone, Copy)]
struct MeshHasher(u64);

impl MeshHasher {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    fn new() -> Self {
        Self(Self::OFFSET)
    }

    #[inline]
    fn mix(&mut self, word: u64) {
        self.0 = (self.0 ^ word).wrapping_mul(Self::PRIME);
    }

    #[inline]
    fn vertex(&mut self, vertex: &UiVertex) {
        self.mix(u64::from(vertex.position[0].to_bits()) << 32 | u64::from(vertex.position[1].to_bits()));
        self.mix(u64::from(vertex.uv[0].to_bits()) << 32 | u64::from(vertex.uv[1].to_bits()));
        for channel in vertex.color {
            self.mix(u64::from(channel.to_bits()));
        }
    }

    fn finish(self) -> u64 {
        self.0
    }
}

/// Raw byte image and quad census of one composite — what the upload seam needs
/// besides the borrowed slices [`UiRetainedCache::composite`] returns.
#[derive(Default)]
struct CompositeUpload {
    /// `[x, y, u, v, r, g, b, a]` of every merged vertex, in stream order.
    raw: Vec<[f32; 8]>,
    /// Census of the merged quads, summed per layer during the merge.
    census: UiQuadCensus,
    /// `(address, length)` of the merged vertex slice this image describes.
    vertices: (usize, usize),
    /// `(address, length)` of the merged index slice this image describes.
    indices: (usize, usize),
}

impl CompositeUpload {
    /// `true` when `(vertices, indices)` **are** the slices this image was built
    /// from: same addresses, same lengths, and — because an allocator may hand a
    /// freed buffer's addresses to an unrelated mesh — the same first, middle and
    /// last vertex bits.
    fn describes(&self, vertices: &[UiVertex], indices: &[u32]) -> bool {
        if self.vertices != (vertices.as_ptr() as usize, vertices.len())
            || self.indices != (indices.as_ptr() as usize, indices.len())
            || self.raw.len() != vertices.len()
        {
            return false;
        }
        let middle = vertices.len() / 2;
        [0, middle, vertices.len().saturating_sub(1)]
            .into_iter()
            .all(|index| match (vertices.get(index), self.raw.get(index)) {
                (Some(vertex), Some(raw)) => raw_vertex_bits(vertex) == raw.map(f32::to_bits),
                (None, None) => true,
                _ => false,
            })
    }
}

thread_local! {
    /// The last composite's upload payload on this thread — the UI bake and the
    /// GPU upload run on the same window thread, and the handoff is only ever
    /// adopted after the address + endpoint check in
    /// [`CompositeUpload::describes`].
    static UPLOAD_HANDOFF: std::cell::RefCell<Option<CompositeUpload>> =
        const { std::cell::RefCell::new(None) };
}

/// Hand `f` the raw byte image and quad census of the most recent composite
/// **iff** `vertices`/`indices` are exactly that composite's merged slices.
///
/// This is the seam the GPU upload takes. `client-gpu` receives only the two
/// borrowed slices from
/// [`UiRetainedCache::composite`](crate::retained_cache::UiRetainedCache::composite),
/// so the cache publishes what it already built: the `[f32; 8]` image (no
/// field-by-field vertex copy) and the quad census (no second walk to classify
/// the mesh). `None` means "not ours" — the caller must describe the mesh
/// itself.
pub fn with_composite_upload<R>(
    vertices: &[UiVertex],
    indices: &[u32],
    f: impl FnOnce(&[[f32; 8]], UiQuadCensus) -> R,
) -> Option<R> {
    UPLOAD_HANDOFF.with(|cell| {
        let handoff = cell.borrow();
        let handoff = handoff.as_ref()?;
        handoff
            .describes(vertices, indices)
            .then(|| f(&handoff.raw, handoff.census))
    })
}

/// `true` when this thread currently holds a published upload image — the
/// observable half of [`with_composite_upload`]'s adoption contract: a composite
/// publishes one, [`UiRetainedCache::reset`](crate::retained_cache::UiRetainedCache::reset)
/// drops it.
pub fn upload_handoff_present() -> bool {
    UPLOAD_HANDOFF.with(|cell| cell.borrow().is_some())
}

/// Per-layer retained tessellation buffers. `clear()`-then-refill
/// keeps the warm capacity forever — the zero-alloc steady state.
#[derive(Default)]
struct LayerMesh {
    vertices: Vec<UiVertex>,
    indices: Vec<u32>,
    /// Quad census emitted by this layer's tessellation — summed by
    /// [`UiRetainedCache::composite`] so the upload seam never classifies the
    /// merged mesh a second time.
    census: UiQuadCensus,
    /// Vertex count at last tessellation — diagnostic for tests.
    len_at_bake: usize,
}

/// Lifetime stats proving the retained contract.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RetainedCacheStats {
    /// `begin_frame` calls that reported at least one dirty layer.
    pub dirty_frames: u64,
    /// `begin_frame` calls with `DirtyLayers::NONE` — pure idle frames.
    pub idle_frames: u64,
    /// Per-layer re-tessellations performed.
    pub tessellations: u64,
    /// Composite merges run.
    pub composites: u64,
    /// Frames where the composite digest matched the previous bake —
    /// the merged stream was identical, so no upload is needed even
    /// though a layer re-tessellated.
    pub uploads_rescued: u64,
}

/// The retained 7-layer UI tessellation cache — see module docs.
pub struct UiRetainedCache {
    /// Baked-revision tracker over the canonical bus.
    tracker: RetainedLayerTracker<8>,
    /// `layer[i]` (input) → `composite` → `upload` graph.
    dag: IncrementalDag,
    /// One input node per [`UiLayer::index`].
    layer_nodes: [NodeId; RETAINED_LAYER_COUNT],
    /// Merge node downstream of every layer input.
    composite_node: NodeId,
    /// Upload node downstream of `composite_node`; dirty ⇒ PCIe upload.
    upload_node: NodeId,
    /// Retained per-layer meshes.
    layers: [LayerMesh; RETAINED_LAYER_COUNT],
    /// Single merged batch the GPU uploads in one call.
    merged_vertices: Vec<UiVertex>,
    merged_indices: Vec<u32>,
    /// Scratch for `dirty_order_into` — retained, zero-alloc per frame.
    order_scratch: Vec<NodeId>,
    /// Dirty set drained by the in-flight `begin_frame`/`composite`
    /// pair (cleared at the next `begin_frame`).
    pending: DirtyLayers,
    /// Merged digest at last composite — `upload`'s settled digest.
    merged_digest: u64,
    /// Census summed from the layers during the last merge.
    merged_census: UiQuadCensus,
    /// `composite` already ran since `begin_frame` — guards the stats.
    composited: bool,
    stats: RetainedCacheStats,
}

impl Default for UiRetainedCache {
    fn default() -> Self {
        Self::new()
    }
}

impl UiRetainedCache {
    /// Fresh cache: every layer unbaked, first frame tessellates all.
    pub fn new() -> Self {
        let mut dag = IncrementalDag::with_capacity(RETAINED_LAYER_COUNT + 2);
        let layer_nodes: [NodeId; RETAINED_LAYER_COUNT] =
            std::array::from_fn(|_| dag.add_node(0));
        let composite_node = dag.add_node(0);
        let upload_node = dag.add_node(0);
        for &input in &layer_nodes {
            dag.add_edge(input, composite_node)
                .expect("fresh dag cannot cycle");
        }
        dag.add_edge(composite_node, upload_node)
            .expect("fresh dag cannot cycle");
        Self {
            tracker: RetainedLayerTracker::new(),
            dag,
            layer_nodes,
            composite_node,
            upload_node,
            layers: std::array::from_fn(|_| LayerMesh::default()),
            merged_vertices: Vec::new(),
            merged_indices: Vec::new(),
            order_scratch: Vec::new(),
            pending: DirtyLayers::NONE,
            merged_digest: 0,
            merged_census: UiQuadCensus::default(),
            composited: false,
            stats: RetainedCacheStats::default(),
        }
    }

    /// Diff the bus against the last bake: returns the layers whose
    /// revision moved and poisons the DAG's composite/upload chain for
    /// each. `DirtyLayers::NONE` means the frame does **zero**
    /// tessellation and — unless the previous composite is still
    /// pending — zero GPU upload.
    ///
    /// Callers then feed each dirty layer's current [`UiDrawList`] to
    /// [`update_layer`](Self::update_layer) and finish with
    /// [`composite`](Self::composite).
    pub fn begin_frame(&mut self, bus: &UiLayerBus) -> DirtyLayers {
        let dirty = self.tracker.poll(bus);
        self.pending = dirty;
        self.composited = false;
        self.order_scratch.clear();
        if dirty.is_empty() {
            self.stats.idle_frames += 1;
        } else {
            self.stats.dirty_frames += 1;
            for index in dirty.iter() {
                // Index 7 is the bus's reserved headroom — no canonical
                // `UiLayer` lives there, so it maps to no input node.
                let Some(&input) = self.layer_nodes.get(index) else {
                    continue;
                };
                let rev = bus.rev(index);
                // Input commit: marks the input clean, poisons
                // composite + upload downstream.
                let _ = self.dag.mark_input_changed(input, rev.get());
            }
        }
        // Rebuild the topo-ordered work plan from the DAG's actual dirty
        // state, not from this frame's revision diff alone. A caller that
        // deferred the previous frame's composite still finds it owed here,
        // while a completed composite leaves no stale scratch entry that
        // would merge again on every idle frame.
        self.dag.dirty_order_into(&mut self.order_scratch);
        dirty
    }

    /// Re-tessellate `layer`'s draw list into the layer's *retained*
    /// buffers — capacity is reused, so steady-state rebuilds allocate
    /// nothing. Call once per layer in [`begin_frame`](Self::begin_frame)'s
    /// dirty set; calling for a clean layer is correct (idempotent) but
    /// wasted work.
    ///
    /// The layer's quad census ([`UiQuadCensus`]) is captured here, while the
    /// quads are emitted, so a composite only has to sum seven counters.
    pub fn update_layer(
        &mut self,
        layer: UiLayer,
        list: &UiDrawList,
        viewport_w: u32,
        viewport_h: u32,
        icons: &ItemIconAtlas,
        sprites: &GuiSpriteAtlas,
    ) {
        let mesh = &mut self.layers[layer.index()];
        tessellate_draw_list_full_census(
            list,
            viewport_w,
            viewport_h,
            icons,
            sprites,
            &mut mesh.vertices,
            &mut mesh.indices,
            &mut mesh.census,
        );
        mesh.len_at_bake = mesh.vertices.len();
        self.stats.tessellations += 1;
    }

    /// Merge the 7 retained layers into the single upload batch.
    ///
    /// Runs the DAG's composite node with the merged mesh's content
    /// digest: [`CutoffOutcome::EarlyCutoff`](megu_core::dep_graph::CutoffOutcome)
    /// (identical bytes) rescues the upload node —
    /// [`gpu_upload_needed`](Self::gpu_upload_needed) then reports `false` even
    /// though layers re-tessellated. When nothing was dirty this frame the merge
    /// is skipped entirely and the previous batch is returned.
    ///
    /// One pass, not two: the merge copies each layer's vertices and indices
    /// into the batch, re-bases the indices, folds them into the content digest
    /// and accumulates the quad census in the same walk, and writes the raw
    /// `[f32; 8]` image the upload seam adopts
    /// ([`with_composite_upload`]). The digest order is the one
    /// [`MeshHasher`] used to be fed by a second walk, so the early-cutoff
    /// decision is bit-identical.
    ///
    /// Returns `(vertices, indices)` — the buffers to upload iff
    /// `gpu_upload_needed()`.
    pub fn composite(&mut self) -> (&[UiVertex], &[u32]) {
        let merge_owed = self.order_scratch.contains(&self.composite_node);
        if !self.composited && merge_owed {
            self.merge_once();
            let outcome = self
                .dag
                .recompute_with_cutoff(self.composite_node, self.merged_digest);
            if outcome == megu_core::dep_graph::CutoffOutcome::EarlyCutoff {
                self.stats.uploads_rescued += 1;
            }
            self.stats.composites += 1;
            self.pending = DirtyLayers::NONE;
        }
        self.composited = true;
        (&self.merged_vertices, &self.merged_indices)
    }

    /// The single-pass merge behind [`composite`](Self::composite): layer bases,
    /// vertices, indices, digest, census and the raw upload image, each stream
    /// walked exactly once.
    fn merge_once(&mut self) {
        // Prefix sums first, so the index walk can re-base in place instead of
        // recomputing a running vertex count per layer.
        let mut bases = [0u32; RETAINED_LAYER_COUNT];
        let mut total_vertices = 0usize;
        let mut total_indices = 0usize;
        let mut base = 0u32;
        for (index, layer) in self.layers.iter().enumerate() {
            bases[index] = base;
            base += layer.vertices.len() as u32;
            total_vertices += layer.vertices.len();
            total_indices += layer.indices.len();
        }
        self.merged_vertices.clear();
        self.merged_indices.clear();
        let mut hasher = MeshHasher::new();
        // Steady state allocates nothing: the handoff buffer keeps its capacity
        // across composites, exactly like the merged streams.
        UPLOAD_HANDOFF.with(|cell| {
            let mut slot = cell.borrow_mut();
            let handoff = slot.get_or_insert_with(CompositeUpload::default);
            handoff.raw.clear();
            handoff.raw.reserve(total_vertices);
            hasher.mix(total_vertices as u64);
            self.merged_vertices.reserve(total_vertices);
            for layer in &self.layers {
                for vertex in &layer.vertices {
                    hasher.vertex(vertex);
                    self.merged_vertices.push(*vertex);
                    handoff.raw.push(raw_ui_vertex(vertex));
                }
            }
            hasher.mix(total_indices as u64);
            self.merged_indices.reserve(total_indices);
            let mut census = UiQuadCensus::default();
            for (index, layer) in self.layers.iter().enumerate() {
                let base = bases[index];
                for &index_value in &layer.indices {
                    let shifted = index_value + base;
                    hasher.mix(u64::from(shifted));
                    self.merged_indices.push(shifted);
                }
                // Quads, not vertices: the layer contributes `base / 4` quads
                // ahead of its own stream.
                census.absorb(&layer.census, base / 4);
            }
            self.merged_census = census;
            handoff.census = census;
            handoff.vertices = (
                self.merged_vertices.as_ptr() as usize,
                self.merged_vertices.len(),
            );
            handoff.indices = (
                self.merged_indices.as_ptr() as usize,
                self.merged_indices.len(),
            );
        });
        self.merged_digest = hasher.finish();
    }

    /// `true` when the merged batch differs from what the GPU was last
    /// told — the DAG's upload node is dirty. `false` on idle frames
    /// AND on identical re-bakes (early-cutoff rescue).
    pub fn gpu_upload_needed(&self) -> bool {
        self.dag.is_dirty(self.upload_node).unwrap_or(true)
    }

    /// Record the GPU upload as done — settles the upload node at the
    /// current merged digest.
    pub fn mark_uploaded(&mut self) {
        self.dag
            .recompute_with_cutoff(self.upload_node, self.merged_digest);
    }

    /// Drop every baked revision and buffer — the next `begin_frame`
    /// reports all layers dirty. For GUI-scale changes, atlas reloads
    /// and other events that invalidate every layer's geometry at once.
    pub fn reset(&mut self) {
        self.tracker.reset();
        for layer in &mut self.layers {
            layer.vertices.clear();
            layer.indices.clear();
            layer.census = UiQuadCensus::default();
            layer.len_at_bake = 0;
        }
        self.merged_census = UiQuadCensus::default();
        self.pending = DirtyLayers::NONE;
        self.composited = false;
        // The published upload image describes buffers that no longer hold that
        // geometry — drop it rather than leave it adoptable.
        UPLOAD_HANDOFF.with(|cell| *cell.borrow_mut() = None);
        // Force composite + upload dirty so the first frame uploads.
        let _ = self
            .dag
            .mark_input_changed(self.composite_node, self.merged_digest);
    }

    /// Retained buffers for `layer` — test/diagnostic access.
    pub fn layer_mesh(&self, layer: UiLayer) -> (&[UiVertex], &[u32]) {
        let mesh = &self.layers[layer.index()];
        (&mesh.vertices, &mesh.indices)
    }

    /// Quad census of `layer`'s last bake — the per-layer half of
    /// [`merged_census`](Self::merged_census).
    pub fn layer_census(&self, layer: UiLayer) -> UiQuadCensus {
        self.layers[layer.index()].census
    }

    /// Quad census of the merged batch the last composite produced.
    pub fn merged_census(&self) -> UiQuadCensus {
        self.merged_census
    }

    /// Layers the in-flight frame still owes `update_layer` calls for.
    pub fn pending_dirty(&self) -> DirtyLayers {
        self.pending
    }

    /// Cache lifetime counters.
    pub fn stats(&self) -> RetainedCacheStats {
        self.stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draw::{UiColor, UiRect};

    fn list_with_rect(x: i32) -> UiDrawList {
        let mut list = UiDrawList::new();
        list.fill_rect(UiRect::new(x, 0, 10, 10), UiColor::rgb(255, 255, 255));
        list
    }

    fn empty_icons() -> ItemIconAtlas {
        ItemIconAtlas::default()
    }

    fn empty_sprites() -> GuiSpriteAtlas {
        GuiSpriteAtlas::default()
    }

    #[test]
    fn deferred_composite_survives_an_idle_begin_frame_once() {
        let bus = UiLayerBus::new();
        let mut cache = UiRetainedCache::new();
        let icons = empty_icons();
        let sprites = empty_sprites();
        let dirty = cache.begin_frame(&bus);
        assert!(!dirty.is_empty());
        for layer in UiLayer::ALL {
            cache.update_layer(
                layer,
                &list_with_rect(layer.index() as i32),
                100,
                100,
                &icons,
                &sprites,
            );
        }

        // The next poll has no new revision diff, but the first frame's
        // composite is still genuinely owed by the DAG and must remain
        // reachable exactly once.
        assert_eq!(cache.begin_frame(&bus), DirtyLayers::NONE);
        let before = cache.stats().composites;
        let (vertices, indices) = cache.composite();
        assert!(!vertices.is_empty() && !indices.is_empty());
        assert_eq!(cache.stats().composites, before + 1);
        cache.mark_uploaded();

        assert_eq!(cache.begin_frame(&bus), DirtyLayers::NONE);
        cache.composite();
        assert_eq!(cache.stats().composites, before + 1);
    }

    #[test]
    fn idle_frame_tessellates_nothing_and_needs_no_upload() {
        let mut bus = UiLayerBus::new();
        let mut cache = UiRetainedCache::new();
        let icons = empty_icons();
        let sprites = empty_sprites();
        // First frame: everything dirty (never baked).
        let dirty = cache.begin_frame(&bus);
        assert!(!dirty.is_empty());
        for layer in UiLayer::ALL {
            cache.update_layer(layer, &list_with_rect(layer.index() as i32), 100, 100, &icons, &sprites);
        }
        let (v, i) = cache.composite();
        assert!(!v.is_empty() && !i.is_empty());
        assert!(cache.gpu_upload_needed());
        cache.mark_uploaded();
        assert!(!cache.gpu_upload_needed());
        // Idle frames: nothing bumped → nothing tessellated, no upload.
        for _ in 0..60 {
            let dirty = cache.begin_frame(&bus);
            assert_eq!(dirty, DirtyLayers::NONE);
            cache.composite();
            assert!(!cache.gpu_upload_needed());
        }
        let stats = cache.stats();
        assert_eq!(stats.tessellations, 7);
        let _ = &mut bus;
    }

    #[test]
    fn single_layer_bump_retessellates_only_that_layer() {
        let bus_rev = |bus: &UiLayerBus, l: UiLayer| bus.rev(l.index());
        let mut bus = UiLayerBus::new();
        let mut cache = UiRetainedCache::new();
        let icons = empty_icons();
        let sprites = empty_sprites();
        for layer in UiLayer::ALL {
            cache.update_layer(layer, &list_with_rect(0), 10, 10, &icons, &sprites);
        }
        cache.begin_frame(&bus);
        for layer in UiLayer::ALL {
            cache.update_layer(layer, &list_with_rect(1), 10, 10, &icons, &sprites);
        }
        cache.composite();
        cache.mark_uploaded();
        let before = cache.stats().tessellations;
        // Bump ONLY DynamicHud.
        UiLayer::DynamicHud.bump(&mut bus);
        let dirty = cache.begin_frame(&bus);
        assert!(dirty.contains(UiLayer::DynamicHud.index()));
        assert!(!dirty.contains(UiLayer::StaticHud.index()));
        assert!(!dirty.contains(UiLayer::Screen.index()));
        assert!(!dirty.contains(UiLayer::Overlay.index()));
        assert!(!dirty.contains(UiLayer::ModHud.index()));
        cache.update_layer(
            UiLayer::DynamicHud,
            &list_with_rect(5),
            10,
            10,
            &icons,
            &sprites,
        );
        cache.composite();
        assert_eq!(cache.stats().tessellations, before + 1);
        let _ = bus_rev;
    }

    #[test]
    fn identical_rebake_rescues_the_upload() {
        let mut bus = UiLayerBus::new();
        let mut cache = UiRetainedCache::new();
        let icons = empty_icons();
        let sprites = empty_sprites();
        let list = list_with_rect(3);
        for layer in UiLayer::ALL {
            cache.update_layer(layer, &list, 10, 10, &icons, &sprites);
        }
        cache.begin_frame(&bus);
        for layer in UiLayer::ALL {
            cache.update_layer(layer, &list, 10, 10, &icons, &sprites);
        }
        cache.composite();
        cache.mark_uploaded();
        // Bump a layer but rebake identical geometry → EarlyCutoff
        // rescues the upload node: no PCIe traffic for a no-op dirty.
        UiLayer::Overlay.bump(&mut bus);
        cache.begin_frame(&bus);
        cache.update_layer(UiLayer::Overlay, &list, 10, 10, &icons, &sprites);
        cache.composite();
        assert!(!cache.gpu_upload_needed());
        assert_eq!(cache.stats().uploads_rescued, 1);
    }

    /// A sprite + icon + text list, so the census has to classify all three
    /// texture branches.
    fn mixed_list() -> UiDrawList {
        let mut list = list_with_rect(0);
        list.text(2, 2, 1, UiColor::rgb(255, 255, 255), "Ab");
        list.item_icon(UiRect::new(0, 20, 16, 16), "minecraft:stone");
        list.sprite(
            UiRect::new(0, 40, 16, 16),
            megu_core::ui_contract::SpriteId::Panel,
        );
        list
    }

    /// An atlas carrying one packed `Panel` sprite, so a `Sprite` command
    /// actually emits quads (an absent entry emits nothing, by contract).
    fn panel_sprites() -> GuiSpriteAtlas {
        use crate::draw::GuiSpriteEntry;
        GuiSpriteAtlas::from_packed(
            4,
            4,
            vec![0xff; 4 * 4 * 4],
            vec![(
                megu_core::ui_contract::SpriteId::Panel,
                GuiSpriteEntry {
                    uv_min: [0.0, 0.0],
                    uv_max: [1.0, 1.0],
                    width: 4,
                    height: 4,
                    nine_slice_border: [0; 4],
                },
            )],
        )
    }

    /// An atlas carrying one packed `minecraft:stone` icon, so an `ItemIcon`
    /// command emits an icon quad rather than falling back.
    fn stone_icons() -> ItemIconAtlas {
        let mut builder = crate::draw::ItemIconAtlasBuilder::new();
        assert!(builder.add("minecraft:stone", 16, 16, &[0xff; 16 * 16 * 4]));
        builder.finish()
    }

    /// The census the composite publishes is the census a walk over the merged
    /// mesh reports — same counts, same crosshair slice — so the upload seam can
    /// drop its own classification walk without changing a number.
    #[test]
    fn composite_census_matches_a_walk_over_the_merged_mesh() {
        let bus = UiLayerBus::new();
        let mut cache = UiRetainedCache::new();
        let icons = stone_icons();
        let sprites = panel_sprites();
        let list = mixed_list();
        for layer in UiLayer::ALL {
            cache.update_layer(layer, &list, 64, 64, &icons, &sprites);
        }
        cache.begin_frame(&bus);
        let (vertices, _indices) = cache.composite();
        let walked = crate::draw::census_ui_quads(vertices, None);
        let merged = cache.merged_census();
        assert_eq!(merged.sprite_quads, walked.sprite_quads);
        assert_eq!(merged.icon_quads, walked.icon_quads);
        assert_eq!(merged.solid_quads, walked.solid_quads);
        assert_eq!(merged.crosshair_index_range, walked.crosshair_index_range);
        assert!(
            merged.sprite_quads >= 7,
            "each of the seven layers contributes one sprite quad, got {}",
            merged.sprite_quads
        );
        assert!(merged.icon_quads >= 7, "and one icon quad each");
        assert!(merged.solid_quads >= 7, "and the text/fill quads");
        // The per-layer halves add up to the merged total.
        let summed: u32 = UiLayer::ALL
            .iter()
            .map(|&layer| cache.layer_census(layer).sprite_quads)
            .sum();
        assert_eq!(summed, merged.sprite_quads);
    }

    /// The published upload image is the merged batch: right length, right
    /// words, and adoptable only for the slices it describes.
    #[test]
    fn composite_publishes_the_raw_upload_image() {
        let bus = UiLayerBus::new();
        let mut cache = UiRetainedCache::new();
        let icons = empty_icons();
        let sprites = empty_sprites();
        let list = list_with_rect(7);
        for layer in UiLayer::ALL {
            cache.update_layer(layer, &list, 32, 32, &icons, &sprites);
        }
        cache.begin_frame(&bus);
        let mut other = Vec::new();
        other.push(UiVertex::default());
        let mut other_indices = Vec::new();
        other_indices.push(0u32);
        let adopted = {
            let (vertices, indices) = cache.composite();
            let adopted = with_composite_upload(vertices, indices, |raw, census| {
                assert_eq!(raw.len(), vertices.len(), "one raw word per vertex");
                for (vertex, raw) in vertices.iter().zip(raw.iter()) {
                    assert_eq!(raw_ui_vertex(vertex), *raw, "raw image is the vertex");
                }
                census
            })
            .expect("the composite's own slices must be adoptable");
            // A different (unrelated) slice is not adoptable: the seam falls back to
            // describing it itself instead of trusting a stale image.
            assert!(with_composite_upload(&other, &other_indices, |_, _| ()).is_none());
            // Nor are the merged vertices with an unrelated index slice.
            assert!(with_composite_upload(vertices, &other_indices, |_, _| ()).is_none());
            adopted
        };
        assert_eq!(adopted, cache.merged_census());
    }

    /// `reset()` clears the published census and drops the published upload
    /// image, so geometry that was thrown away can never be adopted afterwards.
    #[test]
    fn reset_clears_the_published_census_and_upload_image() {
        let bus = UiLayerBus::new();
        let mut cache = UiRetainedCache::new();
        let icons = empty_icons();
        let sprites = panel_sprites();
        let list = mixed_list();
        for layer in UiLayer::ALL {
            cache.update_layer(layer, &list, 16, 16, &icons, &sprites);
        }
        cache.begin_frame(&bus);
        cache.composite();
        assert!(!cache.merged_census().is_empty());
        assert!(upload_handoff_present(), "a composite publishes its image");
        cache.reset();
        assert!(cache.merged_census().is_empty());
        assert!(UiLayer::ALL
            .iter()
            .all(|&layer| cache.layer_census(layer).is_empty()));
        assert!(
            !upload_handoff_present(),
            "reset must drop the published image"
        );
    }
}
