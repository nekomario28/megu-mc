#!/usr/bin/env python3
"""Fixture tests for tools/opt_wiring_audit.py.

Drives the real entry point against synthetic Rust trees to prove the gate
fails on the defect class it exists for: an optimization whose only remaining
call sites are test-only or commented out — dead code that still compiles.
"""

import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
AUDIT = ROOT / "tools/opt_wiring_audit.py"


def put(root, name, content):
    path = root / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")


def run(root, *args):
    return subprocess.run(
        [sys.executable, str(AUDIT), "--root", str(root), *args],
        text=True, capture_output=True, check=False, timeout=60,
    )


WINDOW = """\
fn drive(live: &mut Live, r: &mut R, u: &mut U) {
    live.apply_compute_strategy(r);
    u.render_into(1, 2, &mut v);
    r.sync_external_sections_from(live);
    r.set_entity_and_ber_meshes(vec![]);
    r.set_particle_billboards(&[]);
}
fn publish_upload_p95(active: &Active, live: &mut Live) {
    let mesh_p95_us = active.renderer.last_upload_frame_p95_us();
    if let Some(mesh_p95_us) = mesh_p95_us {
        live.world.mesh_cache.report_frame_time_p95_us(mesh_p95_us);
    }
}
"""

RENDERER = """\
use megu_client_mesh::compact_vertex::CompactVoxelVertex;

struct UploadStats {
    cpu_mesh_bytes_freed: u64,
}

struct GpuRenderer {
    cull_result: HashSet<SectionCoord>,
    cull_world_revision: u64,
    pipeline_cache: Option<wgpu::PipelineCache>,
}

impl GpuRenderer {
    fn cull_live_sections(&mut self, view_proj: &Mat4, camera: &Camera) {
        let _ = bfs_visible_sections(view_proj, camera, &mut self.bfs, &mut self.visible);
    }
    fn frame(&mut self, view_proj: &Mat4, camera: &Camera) {
        self.cull_live_sections(view_proj, camera);
    }
    fn shadow(&self, camera: &Camera) -> ShadowDecision {
        self.shadow_decision(&camera, self.cull_world_revision, 0)
    }
    fn opaque(&self, coords: &[SectionCoord], culled_sections: &HashSet<SectionCoord>) -> usize {
        let mut drawn = 0;
        for coord in coords {
            let culled = culled_sections.contains(coord);
            if culled {
                continue;
            }
            drawn += 1;
        }
        drawn
    }
    fn shaped(&self, skip: bool, culled_sections: &HashSet<SectionCoord>, coord: SectionCoord) -> Option<Draw> {
        if skip
            || culled_sections.contains(coord)
        {
            return None;
        }
        None
    }
    fn shaped_batches(&self, entries: &[Entry]) {
        for entry in entries {
            if entry.quad_count == 0 || self.cull_result.contains(&entry.coord) {
                continue;
            }
        }
    }
    fn translucent(&self, coord: &SectionCoord) -> Option<Draw> {
        if self.cull_result.contains(coord) {
            return None;
        }
        None
    }
    fn persist(&self) {
        self.save_pipeline_cache();
    }
    fn descriptor(&self, pipeline_cache: &wgpu::PipelineCache) -> Desc {
        Desc {
            cache: pipeline_cache.as_ref(),
        }
    }
}

fn negotiate(device: &wgpu::Device, required_features: wgpu::Features) -> Option<wgpu::PipelineCache> {
    if required_features.contains(wgpu::Features::PIPELINE_CACHE) {
        let store = crate::pipeline_cache_store::PipelineCacheStore::open(dir);
        let data = store.load(&key);
        if let Some(data) = data {
            let _ = device.create_pipeline_cache(&wgpu::PipelineCacheDescriptor { data: Some(data) });
        }
    }
    None
}

fn store_round_trip(store: &PipelineCacheStore, key: &Key, data: &[u8]) {
    let _ = store.save_atomic(key, data);
}

fn shutdown(renderer: &GpuRenderer) {
    renderer.save_pipeline_cache();
}

fn cull() {
    megu_core::simd_voxel::batch_aabb_frustum_cull_soa(a, b, c);
}
fn depth(p: bool, h: bool) -> u8 {
    let _ = select_depth_store_op(p, h);
    wgpu::StoreOp::Discard as u8
}
fn probe(f: wgpu::Features) -> bool {
    f.contains(wgpu::Features::SHADER_F16) && f.contains(wgpu::Features::SUBGROUP)
}
struct A {
    force_fallback_adapter: bool,
}
fn pick_shader(shader_f16: bool) -> u32 {
    let _ = lit_wgsl(shader_f16);
    0
}
"""

LIVE_SESSION = """\
fn drain() {
    let _job = MeshJob::SectionMesh {};
    let _res = MeshResult::SectionMesh {};
}
fn poll() {
    let _ = dispatch_kernel_mode();
    let _ = select_arm();
    let _ = prefetch_boost_map();
    push_tick();
}
fn arm(renderer: &mut Renderer, caps: Caps) {
    renderer.set_gpu_indirect_enabled(caps.indirect_execution);
}
"""

CACHE = """\
struct MeshCache {
    content_meshes: ContentMeshes,
    frame_p95_us: u32,
}

impl MeshCache {
    fn baked_mesh_fingerprint(&self, coord: SectionCoord, epoch: u64) -> [u32; 6] {
        baked_mesh_fingerprint_key(epoch, coord)
    }
    fn rebuild(&mut self, coord: SectionCoord, epoch: u64, baked: &mut Vec<(SectionCoord, u8)>) {
        let fp = self.baked_mesh_fingerprint(coord, epoch);
        let (payload, _hit) = self.content_meshes.get_or_build(fp, || payload_for(coord));
        baked.push((coord, payload.faces()));
    }
    fn report_frame_time_p95_us(&mut self, p95_us: u32) {
        self.frame_p95_us = p95_us;
    }
}
"""

MESH_POOL = """\
fn worker_mesh_fingerprint(input: &MeshInput, epoch: u64) -> u64 {
    hash_input(input, epoch)
}

fn run_lane(input: MeshInput, epoch: u64, dedupe: &mut HashMap<u64, MeshPayload>) -> MeshPayload {
    let fp = worker_mesh_fingerprint(&input, epoch);
    if let Some(entry) = dedupe.get(fp) {
        return entry.clone();
    }
    let payload = build(&input);
    dedupe.insert(fp, payload.clone());
    payload
}
"""

SUBWORLD_RENDER = """\
struct TerrainVertex {
    packed_normal: u32,
    packed_albedo: u32,
}
const _: () = assert!(
    std::mem::size_of::<TerrainVertex>() == 32,
    "TerrainVertex must stay 32 bytes"
);
fn pack_normal_octahedral(n: [f32; 3]) -> u32 { 0 }
fn unpack_normal_octahedral(p: u32) -> [f32; 3] { [0.0; 3] }
fn pack_albedo_unorm8x4(a: [f32; 3], f: u8) -> u32 { 0 }
fn unpack_albedo_unorm8x4(p: u32) -> [f32; 3] { [0.0; 3] }
const COMPOSITE_LIT_WGSL: &str = "";
fn lit_wgsl_f16() -> String { COMPOSITE_LIT_WGSL.replace("f32", "f16") }
fn lit_wgsl(shader_f16: bool) -> String {
    if shader_f16 {
        lit_wgsl_f16()
    } else {
        String::new()
    }
}
fn vertex() -> TerrainVertex {
    TerrainVertex {
        packed_normal: pack_normal_octahedral([0.0; 3]),
        packed_albedo: pack_albedo_unorm8x4([0.0; 3], 0),
    }
}
fn decode(v: &TerrainVertex) -> ([f32; 3], [f32; 3]) {
    (unpack_normal_octahedral(v.packed_normal), unpack_albedo_unorm8x4(v.packed_albedo))
}
"""

MESH = """\
fn pack_strips4(rows: &[u16], base: usize) -> u64 {
    base as u64
}
const CORNER_SAMPLES: [(usize, usize, usize); 4] = [(0, 2, 4), (1, 2, 5), (1, 3, 6), (0, 3, 7)];
const AO_LEVEL_OPEN: u8 = 0;
const AO_LEVEL_CLOSED: u8 = 4;
const fn ao_slot(level: u8) -> u8 {
    (AO_LEVEL_CLOSED - 1).saturating_sub(level)
}
fn shade_fields(s: u64) -> [u8; 4] {
    let ao0 = ao_slot(((s >> 8) & 7) as u8);
    let ao1 = ao_slot(((s >> 20) & 7) as u8);
    let ao2 = ao_slot(((s >> 32) & 7) as u8);
    let ao3 = ao_slot(((s >> 44) & 7) as u8);
    [ao0, ao1, ao2, ao3]
}
unsafe fn shade_fast(gate: u8, full: u8, centre_full: u8) -> u64 {
    let mut levels = [AO_LEVEL_OPEN; 4];
    for (corner, &(side_a, side_b, diagonal)) in CORNER_SAMPLES.iter().enumerate() {
        let open = ((gate >> side_a) | (gate >> side_b)) & 1 != 0;
        let diagonal = if open { diagonal } else { 0 };
        levels[corner] = ((full >> side_a) & 1)
            + ((full >> side_b) & 1)
            + ((full >> diagonal) & 1)
            + centre_full;
    }
    let mut level_fields = 0u64;
    for (corner, level) in levels.iter().enumerate() {
        level_fields |= u64::from(*level) << (12 * corner + 8);
    }
    level_fields
}
fn cell_shade(beyond: u8, full: u8) -> [u8; 4] {
    let gate = u8::from(crate::ambient_occlusion::gate_open(beyond != 0, 0));
    shade_fields(unsafe { shade_fast(gate, full, 0) })
}
fn fill_light_rows(
    block_light: &[u8; 4096],
    sky_light: &[u8; 4096],
    strategy: &megu_core::hw_adaptive_engine::ComputeStrategy,
) -> usize {
    megu_core::hw_adaptive_engine::max_nibble_arrays_adaptive(
        block_light,
        sky_light,
        strategy,
    )
    .len()
}
fn mesher(rows: &[u16], full: u8) -> u64 {
    pack_strips4(rows, 0) + u64::from(cell_shade(0, full)[0])
}
"""

SIMD_FILE = """\
#[target_feature(enable = "avx2")]
unsafe fn kernel_avx2(x: &[f32]) -> f32 {
    x[0]
}

fn dispatch(x: &[f32]) -> f32 {
    if std::arch::is_x86_feature_detected!("avx2") {
        return unsafe { kernel_avx2(x) };
    }
    x[0]
}
"""

PLAY_PROTOCOL = """\
enum SpawnDescriptor {
    Typed { eid: i32 },
}
struct Tracked {
    spawn: SpawnDescriptor,
}
struct InterestChunkIndex;
impl InterestChunkIndex {
    fn new(_: &[Tracked]) -> Self {
        InterestChunkIndex
    }
}
struct SharedBroadcastFrame;
impl SharedBroadcastFrame {
    fn new(_: i64, _: Vec<u8>) -> Self {
        SharedBroadcastFrame
    }
}
mod stream_gen {
    pub fn request(_d: i32, _x: i32, _z: i32) -> u8 {
        0
    }
}
fn sync(ents: &[Tracked]) {
    let _d = SpawnDescriptor::Typed { eid: 1 };
    for e in ents {
        let _ = e.spawn.packets();
    }
    let _i = InterestChunkIndex::new(ents);
    let _f = SharedBroadcastFrame::new(1, vec![]);
    let _t = stream_gen::request(0, 0, 0);
}
impl SpawnDescriptor {
    fn packets(&self) -> u8 {
        0
    }
}
fn nbt_wire_skip(data: &[u8], p: &mut usize, depth: usize) -> bool {
    true
}
fn nbt_wire_value(data: &[u8], p: &mut usize, tag: u8, depth: usize) -> bool {
    true
}
fn live_scaled_tick_budget(base: usize, scale: f32) -> usize {
    base
}
fn live_server_budget_scale() -> f32 {
    1.0
}
fn wire_consumer(body: &[u8]) {
    let mut p = 0usize;
    let _ = nbt_wire_skip(body, &mut p, 0);
    let _ = nbt_wire_value(body, &mut p, 1, 0);
    let _ = megu_core::nbt_wire::skip_nbt_payload(
        1,
        body,
        megu_core::nbt_wire::NbtWireLimits::default(),
    );
    let _ = live_scaled_tick_budget(10, live_server_budget_scale());
}
"""

WORLDGEN = """\
#[target_feature(enable = "avx2")]
unsafe fn kernel_avx2(x: &[f32]) -> f32 {
    x[0]
}

fn dispatch(x: &[f32]) -> f32 {
    if std::arch::is_x86_feature_detected!("avx2") {
        return unsafe { kernel_avx2(x) };
    }
    x[0]
}

struct MeguTaskPool;
fn bg_task_pool() -> MeguTaskPool {
    MeguTaskPool
}
macro_rules! bg_scope {
    ($f:expr) => {{
        let _ = bg_task_pool();
        $f
    }};
}
fn prefetch_cols_with() {
    bg_scope!(|s| {
        let _ = s;
    });
}
"""

MAIN = """\
mod tick_workers {}
const MAP_SHARDS: usize = 64;
struct ShardedChunks<V> {
    shards: [u8; MAP_SHARDS],
}
impl<V> ShardedChunks<V> {
    fn new() -> Self {
        Self { shards: [0; MAP_SHARDS] }
    }
}
fn chunk_shard_of(key: u32) -> usize {
    (key as usize) & (MAP_SHARDS - 1)
}
struct HotSig {
    warm_radius: i32,
    centers: u32,
    forced: u32,
}
struct Region {
    sig: Option<HotSig>,
}
static HOT_REBUILDS: u64 = 0;
fn refresh_hot(r: &mut Region, warm_radius: i32, centers: u32, forced: u32) {
    if let Some(sig) = &r.sig {
        if sig.warm_radius == warm_radius
            && sig.centers == centers
            && sig.forced == forced
        {
            return;
        }
    }
    HOT_REBUILDS.wrapping_add(1);
}
fn world() -> ShardedChunks<u32> {
    ShardedChunks::new()
}
fn shard_read(k: u32) -> usize {
    chunk_shard_of(k)
}
fn prefetch_group() {
    let _ = worldgen::prefetch_terrain_with_cols();
}
fn tick() {
    let _ = tick_workers::mob_plans();
    refresh_hot(&mut Region { sig: None }, 5, 0, 0);
}
"""

CONNECTION_LIMITS = """\
struct ZlibCompressScratch;
struct ZlibDecompressScratch;
impl ZlibCompressScratch {
    fn compress_at(&mut self) {}
}
impl ZlibDecompressScratch {
    fn inflate_exact(&mut self) {}
}
fn with_zlib_scratch() {}
fn with_zlib_inflate() {}
fn encode() {
    let mut c = ZlibCompressScratch;
    c.compress_at();
    with_zlib_scratch();
}
fn decode() {
    let mut d = ZlibDecompressScratch;
    d.inflate_exact();
    with_zlib_inflate();
}
"""

LIVE_MOD_BRIDGE = """\
use std::sync::atomic::{AtomicU32, Ordering};
static LIVE_SERVER_BUDGET_SCALE: AtomicU32 = AtomicU32::new(0);
fn live_server_budget_scale() -> f32 {
    1.0
}
fn live_observe_server_tick_mspt(_mspt: f64) {
    LIVE_SERVER_BUDGET_SCALE.store(1.0f32.to_bits(), Ordering::Relaxed);
}
struct Factory;
impl Factory {
    fn step_tick(&mut self, _tick: u64, _steps: usize, _us: Option<u64>) {}
}
struct Rt {
    factory: Factory,
}
fn live_create_tick_body(rt: &mut Rt, tick: u64) {
    rt.factory.step_tick(tick, 1_024, None);
}
"""

NBT_SKIP_CALLER = """\
fn skip_payload(id: u8, remaining: &[u8]) -> usize {
    megu_core::nbt_wire::skip_nbt_payload(id, remaining, megu_core::nbt_wire::NbtWireLimits::default())
        .unwrap_or(0)
}
"""

INFLATE_CALLER = """\
fn inflate_member(payload: &[u8]) -> usize {
    megu_core::zip_archive::inflate_raw_rfc1951_with_consumed(payload, 8)
        .map(|(out, n)| out.len() + n)
        .unwrap_or(0)
}
"""

REGION_SCHEDULER = """\
struct RegionScheduler {
    awake: std::collections::BTreeSet<u32>,
    sleeping: std::collections::BTreeMap<u32, u64>,
}
struct WorkerPool;
impl WorkerPool {
    fn new() -> Self {
        WorkerPool
    }
}
impl RegionScheduler {
    fn refresh_region_sleep(&mut self, _key: u32) {}
    fn advance_active_parallel_for(
        &mut self,
        _keys: &std::collections::BTreeSet<u32>,
        _tick: u64,
        _budget: u32,
        _threads: usize,
    ) -> u32 {
        0
    }
    fn step(&mut self) {
        self.refresh_region_sleep(0);
        let keys = self.awake.clone();
        let _ = self.advance_active_parallel_for(&keys, 0, 0, 1);
        let _ = WorkerPool::new();
        let _ = self.sleeping.len();
    }
}
"""

FACTORY = """\
struct RegionScheduler;
impl RegionScheduler {
    fn advance_active_parallel_for(
        &mut self,
        _keys: u32,
        _tick: u64,
        _budget: u32,
        _threads: usize,
    ) -> u32 {
        0
    }
}
struct CreateFactory {
    scheduler: RegionScheduler,
    idle_export_skips: u64,
}
impl CreateFactory {
    fn step_tick_parallel(&mut self, tick: u64) -> u32 {
        let _ = self
            .scheduler
            .advance_active_parallel_for(0, tick, 0, 1);
        self.idle_export_skips += 1;
        0
    }
    fn step_tick(&mut self, tick: u64) -> u32 {
        self.step_tick_parallel(tick)
    }
}
"""

VISIBILITY = """\
struct VisBits;
impl VisBits {
    fn set_word(&mut self, _idx: usize, _word: u64) {}
}
fn compute_section_visibility(_bits: &VisBits) -> u64 {
    0
}
fn closed_cell_mask(states: &[u16; 64]) -> u64 {
    let mut bits = VisBits;
    bits.set_word(0, megu_core::simd_voxel::build_non_air_bitmask_64(states));
    compute_section_visibility(&bits)
}
"""

PNG_DECODE = """\
fn unpack_indexed_row(
    packed_words: &[u64],
    palette: &[u16; 16],
    idx16: &mut [u16],
) {
    megu_core::simd_voxel::unpack_palette_4bit_to_u16(packed_words, palette, idx16);
}
"""

PALETTED = """\
fn palette_words(values: &[u16], bits: u8) -> Vec<u64> {
    megu_core::bits::pack_from_u16(values, bits)
}
fn palette_indices(words: &[u64], bits: u8) -> Vec<u16> {
    let mut out = vec![0u16; 4096];
    megu_core::bits::unpack_to_u16(words, bits, 4096, &mut out);
    out
}
"""

LIGHTING = """\
fn patch_morton_key(x: u8, y: u8, z: u8) -> u32 {
    megu_core::morton::morton3_encode_u4(x, y, z)
}
fn empty_light_section() -> megu_core::bits::LightArray {
    megu_core::bits::LightArray::new_zero()
}
"""

ENTITY_SPATIAL = """\
fn occupancy_word(states: &[u16; 64]) -> u64 {
    megu_core::simd_voxel::build_non_air_bitmask_64(states)
}
fn chunk_order_key(cx: i16, cz: i16) -> u32 {
    megu_core::morton::morton2_encode_i16(cx, cz)
}
"""

SERVER_RELIABILITY = """\
fn crc32_ieee_parts(parts: &[&[u8]]) -> u32 {
    parts.iter().fold(0u32, |crc, part| {
        megu_core::hash::crc32_ieee_update(crc, part)
    })
}
fn write_frame(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(payload);
    let crc = crc32_ieee_parts(&[&out]);
    out.extend_from_slice(&crc.to_be_bytes());
    out
}
"""

MENUS_AND_ITEMS = """\
use std::sync::{Mutex, OnceLock};

struct DimBlockPos;
struct DueMachineQueue;
impl DueMachineQueue {
    fn drain_due_into(&mut self, _now: u64, _due: &mut Vec<DimBlockPos>) {}
    fn schedule_due(&mut self, _pos: DimBlockPos, _at: u64) {}
    fn wake(&mut self, _pos: DimBlockPos, _at: u64) {}
}

static FURNACE_DUE_QUEUE: OnceLock<Mutex<DueMachineQueue>> = OnceLock::new();
fn furnace_due_queue() -> &'static Mutex<DueMachineQueue> {
    FURNACE_DUE_QUEUE.get_or_init(|| Mutex::new(DueMachineQueue))
}
fn wake_furnace_at(_dim: u8, _x: i32, _y: i32, _z: i32) {
    furnace_due_queue()
        .lock()
        .unwrap()
        .wake(DimBlockPos, 0);
}
fn furnace_tick() {
    let mut due = Vec::new();
    furnace_due_queue()
        .lock()
        .unwrap()
        .drain_due_into(0, &mut due);
}
"""

COMBAT_AND_HEALTH = """\
fn deal_damage(damage: f32) -> bool {
    let Some(damage) = live_mod_entity_damage_pre(damage) else {
        return false;
    };
    damage > 0.0
}
"""


def make_root(root):
    put(root, "client-gpu/src/window.rs", WINDOW)
    put(root, "client-gpu/src/renderer.rs", RENDERER)
    put(root, "client-gpu/src/live_session.rs", LIVE_SESSION)
    put(root, "client-gpu/src/subworld_render.rs", SUBWORLD_RENDER)
    put(root, "client-port/src/mesh.rs", MESH)
    put(root, "client-port/src/cache.rs", CACHE)
    put(root, "client-gpu/src/mesh_pool.rs", MESH_POOL)
    put(root, "client-port/src/visibility.rs", VISIBILITY)
    put(root, "client-port/src/png_decode.rs", PNG_DECODE)
    put(root, "client-port/src/inflate.rs", INFLATE_CALLER)
    put(root, "core/src/simd_voxel.rs", SIMD_FILE)
    put(root, "worldgen/src/worldgen.rs", WORLDGEN)
    put(root, "worldgen/src/generation_math.rs", SIMD_FILE)
    put(root, "src/play_protocol.rs", PLAY_PROTOCOL)
    put(root, "src/main.rs", MAIN)
    put(root, "sim/src/world_overlay.rs", MAIN)
    put(root, "server-net/src/connection_limits.rs", CONNECTION_LIMITS)
    put(root, "src/live_mod_bridge.rs", LIVE_MOD_BRIDGE)
    put(root, "core/src/paletted.rs", PALETTED)
    put(root, "core/src/lighting.rs", LIGHTING)
    put(root, "src/entities/entity_spatial.rs", ENTITY_SPATIAL)
    put(root, "server-net/src/server_reliability.rs", SERVER_RELIABILITY)
    put(root, "src/gameplay/menus_and_items.rs", MENUS_AND_ITEMS)
    put(root, "src/entities/combat_and_health.rs", COMBAT_AND_HEALTH)
    put(root, "proto/src/wire.rs", NBT_SKIP_CALLER)
    put(root, "state-store/src/world_interop.rs", NBT_SKIP_CALLER)
    put(root, "mod-offload/src/region_scheduler.rs", REGION_SCHEDULER)
    put(root, "create-adapter/src/factory.rs", FACTORY)
    put(root, "client-kernel/src/gzip.rs", INFLATE_CALLER)
    put(root, "server-files/src/pack_loader.rs", INFLATE_CALLER)
    put(root, "state-store/src/anvil_inspect.rs", INFLATE_CALLER)


def check_status(root, check_id):
    result = run(root, "--json")
    assert result.returncode in (0, 1), result.stdout + result.stderr
    data = json.loads(result.stdout)
    return data["checks"][check_id]["ok"], result


class FixtureTests(unittest.TestCase):
    def test_fully_wired_fixture_passes(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_root(root)
            result = run(root)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            # Self-consistent count: the fixture covers every registered
            # invariant, and a new invariant lands only together with its
            # fixture, so the summary can never claim a stale total.
            self.assertRegex(
                result.stdout, r"opt_wiring_audit: (\d+)/\1 invariants wired")

    def test_call_moved_into_cfg_test_fails(self):
        """apply_compute_strategy surviving only under #[cfg(test)] must FAIL."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_root(root)
            put(root, "client-gpu/src/window.rs", """\
fn drive(live: &mut Live, r: &mut R, u: &mut U) {
    u.render_into(1, 2, &mut v);
    r.sync_external_sections_from(live);
    r.set_entity_and_ber_meshes(vec![]);
    r.set_particle_billboards(&[]);
}
#[cfg(test)]
mod tests {
    fn t(live: &mut Live, r: &mut R) {
        live.apply_compute_strategy(r);
    }
}
""")
            ok, _ = check_status(root, "opt-gpu-compute-strategy")
            self.assertFalse(ok)
            human = run(root)
            self.assertEqual(human.returncode, 1)
            self.assertIn("FAIL opt-gpu-compute-strategy", human.stdout)

    def test_commented_out_call_fails(self):
        """A commented-out pack_strips4 call must FAIL the meshing gate."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_root(root)
            put(root, "client-port/src/mesh.rs", """\
fn pack_strips4(rows: &[u16], base: usize) -> u64 {
    base as u64
}
fn mesher(rows: &[u16]) -> u64 {
    // pack_strips4(rows, 0)
    0
}
""")
            ok, result = check_status(root, "opt-pack-strips4-bitboard")
            self.assertFalse(ok)
            self.assertEqual(result.returncode, 1)

    def test_string_literal_call_does_not_count(self):
        """The call name inside a string literal must not satisfy the gate."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_root(root)
            put(root, "client-port/src/mesh.rs", """\
fn mesher(rows: &[u16]) -> u64 {
    let _doc = "pack_strips4(rows, 0)";
    0
}
""")
            ok, _ = check_status(root, "opt-pack-strips4-bitboard")
            self.assertFalse(ok)

    def test_unguarded_target_feature_call_fails(self):
        """A #[target_feature] kernel called without a runtime probe FAILs."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_root(root)
            unguarded = """\
#[target_feature(enable = "avx2")]
unsafe fn kernel_avx2(x: &[f32]) -> f32 {
    x[0]
}

fn dispatch(x: &[f32]) -> f32 {
    unsafe { kernel_avx2(x) }
}
"""
            put(root, "core/src/simd_voxel.rs", unguarded)
            ok, result = check_status(root, "opt-simd-guard-simd-voxel")
            self.assertFalse(ok)
            self.assertEqual(result.returncode, 1)

    def test_test_only_kernel_call_fails(self):
        """A kernel whose only caller is #[cfg(test)] is dead code — FAIL."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_root(root)
            test_only = """\
#[target_feature(enable = "avx2")]
unsafe fn kernel_avx2(x: &[f32]) -> f32 {
    x[0]
}

fn dispatch(x: &[f32]) -> f32 {
    x[0]
}

#[cfg(test)]
mod tests {
    fn t(x: &[f32]) -> f32 {
        unsafe { kernel_avx2(x) }
    }
}
"""
            put(root, "worldgen/src/worldgen.rs", test_only)
            ok, _ = check_status(root, "opt-simd-guard-worldgen")
            self.assertFalse(ok)

    def test_guarded_transitive_dispatch_passes(self):
        """Kernel <- unsafe helper <- detected dispatch is a legal shape."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_root(root)
            transitive = """\
#[target_feature(enable = "avx2")]
unsafe fn kernel_avx2(x: &[f32]) -> f32 {
    x[0]
}

unsafe fn helper(x: &[f32]) -> f32 {
    kernel_avx2(x)
}

fn dispatch(x: &[f32]) -> f32 {
    if std::arch::is_x86_feature_detected!("avx2") {
        return unsafe { helper(x) };
    }
    x[0]
}
"""
            put(root, "worldgen/src/generation_math.rs", transitive)
            ok, _ = check_status(root, "opt-simd-guard-generation-math")
            self.assertTrue(ok)

    def test_dispatch_kernel_mode_test_only_fails(self):
        """Challenger probing surviving only under #[cfg(test)] must FAIL."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_root(root)
            put(root, "client-gpu/src/live_session.rs", """\
fn drain() {
    let _job = MeshJob::SectionMesh {};
    let _res = MeshResult::SectionMesh {};
}
fn poll() {
    let _ = select_arm();
    let _ = prefetch_boost_map();
    push_tick();
}
#[cfg(test)]
mod tests {
    fn t() {
        let _ = dispatch_kernel_mode();
    }
}
""")
            ok, result = check_status(root, "opt-kernel-challenger-probe")
            self.assertFalse(ok)
            self.assertEqual(result.returncode, 1)

    def test_sharded_chunks_removed_fails(self):
        """Deleting the ShardedChunks wiring must FAIL the server gate."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_root(root)
            put(root, "sim/src/world_overlay.rs", "pub struct EmptyOverlay;")
            put(root, "src/main.rs", """\
mod tick_workers {}
struct HotSig {
    warm_radius: i32,
}
struct Region {
    sig: Option<HotSig>,
}
static HOT_REBUILDS: u64 = 0;
fn tick() {
    let _ = tick_workers::mob_plans();
    let _ = HOT_REBUILDS;
}
""")
            ok, _ = check_status(root, "opt-sharded-chunks")
            self.assertFalse(ok)
            ok, _ = check_status(root, "opt-refresh-hot-sig-skip")
            self.assertFalse(ok)

    def test_zlib_scratch_test_only_fails(self):
        """Zlib scratch pool calls only under #[cfg(test)] must FAIL."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_root(root)
            put(root, "server-net/src/connection_limits.rs", """\
struct ZlibCompressScratch;
struct ZlibDecompressScratch;
fn encode() {}
#[cfg(test)]
mod tests {
    fn t() {
        with_zlib_scratch();
        with_zlib_inflate();
    }
}
""")
            ok, result = check_status(root, "opt-zlib-scratch-pool")
            self.assertFalse(ok)
            self.assertEqual(result.returncode, 1)

    def test_nbt_skip_delegation_removed_fails(self):
        """Dropping the megu_core::nbt_wire delegation must FAIL."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_root(root)
            put(root, "src/play_protocol.rs", """\
enum SpawnDescriptor {
    Typed { eid: i32 },
}
struct Tracked {
    spawn: SpawnDescriptor,
}
struct InterestChunkIndex;
impl InterestChunkIndex {
    fn new(_: &[Tracked]) -> Self {
        InterestChunkIndex
    }
}
struct SharedBroadcastFrame;
impl SharedBroadcastFrame {
    fn new(_: i64, _: Vec<u8>) -> Self {
        SharedBroadcastFrame
    }
}
mod stream_gen {
    pub fn request(_d: i32, _x: i32, _z: i32) -> u8 {
        0
    }
}
fn sync(ents: &[Tracked]) {
    let _d = SpawnDescriptor::Typed { eid: 1 };
    for e in ents {
        let _ = e.spawn.packets();
    }
    let _i = InterestChunkIndex::new(ents);
    let _f = SharedBroadcastFrame::new(1, vec![]);
    let _t = stream_gen::request(0, 0, 0);
}
impl SpawnDescriptor {
    fn packets(&self) -> u8 {
        0
    }
}
fn nbt_wire_skip(data: &[u8], p: &mut usize, depth: usize) -> bool {
    true
}
fn nbt_wire_value(data: &[u8], p: &mut usize, tag: u8, depth: usize) -> bool {
    true
}
fn live_scaled_tick_budget(base: usize, scale: f32) -> usize {
    base
}
fn live_server_budget_scale() -> f32 {
    1.0
}
fn wire_consumer(body: &[u8]) {
    let mut p = 0usize;
    let _ = nbt_wire_skip(body, &mut p, 0);
    let _ = nbt_wire_value(body, &mut p, 1, 0);
    let _ = live_scaled_tick_budget(10, live_server_budget_scale());
}
""")
            ok, _ = check_status(root, "opt-nbt-wire-skip-play")
            self.assertFalse(ok)

    def test_furnace_due_queue_removed_fails(self):
        """Deleting furnace_due_queue must FAIL the Stage 2 furnace gate."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_root(root)
            put(
                root,
                "src/gameplay/menus_and_items.rs",
                MENUS_AND_ITEMS.replace("furnace_due_queue", "furnace_timer_heap"),
            )
            ok, result = check_status(root, "opt-stage2-furnace-due-queue")
            self.assertFalse(ok)
            self.assertEqual(result.returncode, 1)

    def test_occupancy_ramp_instead_of_vanilla_ao_fails(self):
        """A local occupancy-count AO ramp (the deleted AO_LUT shape) must FAIL.

        The invariant has to pin the vanilla `AmbientOcclusionFace` corner —
        two side samples, the gated diagonal and the centre sample over
        `ambient_occlusion`'s five levels — not merely "some AO lookup ran".
        """
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_root(root)
            put(root, "client-port/src/mesh.rs", """\
fn pack_strips4(rows: &[u16], base: usize) -> u64 {
    base as u64
}
const AO_LUT: [u16; 256] = [0; 256];
unsafe fn shade_fast(idx: usize) -> u16 {
    AO_LUT[idx]
}
fn shade_fields(s: u16) -> [u8; 4] {
    [(s >> 8) as u8, 0, 0, 0]
}
fn cube_shade(idx: usize) -> u64 {
    let levels = shade_fields(unsafe { shade_fast(idx) });
    u64::from(levels[0])
}
fn fill_light_rows(
    block_light: &[u8; 4096],
    sky_light: &[u8; 4096],
    strategy: &megu_core::hw_adaptive_engine::ComputeStrategy,
) -> usize {
    megu_core::hw_adaptive_engine::max_nibble_arrays_adaptive(
        block_light,
        sky_light,
        strategy,
    )
    .len()
}
fn mesher(rows: &[u16]) -> u64 {
    pack_strips4(rows, 0) + cube_shade(0)
}
""")
            ok, result = check_status(root, "opt-ao-vanilla-five-level-shading")
            self.assertFalse(ok)
            self.assertEqual(result.returncode, 1)
            detail = json.loads(result.stdout)["checks"][
                "opt-ao-vanilla-five-level-shading"]["detail"]
            for missing in ("gate_open", "CORNER_SAMPLES", "centre_full"):
                self.assertIn(missing, detail)

    def test_ao_level_computed_but_not_wired_to_the_wire_fails(self):
        """A five-level corner whose level never reaches `ao_slot` must FAIL.

        Computing the vanilla level and dropping it before the four-slot
        `AO_SHADE` quantization is the "result not consumed" defect this
        invariant closes.
        """
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_root(root)
            put(
                root,
                "client-port/src/mesh.rs",
                MESH.replace(
                    "ao_slot(((s >> 8) & 7) as u8)", "((s >> 8) & 7) as u8"
                ),
            )
            ok, result = check_status(root, "opt-ao-vanilla-five-level-shading")
            self.assertFalse(ok)
            self.assertEqual(result.returncode, 1)
            detail = json.loads(result.stdout)["checks"][
                "opt-ao-vanilla-five-level-shading"]["detail"]
            self.assertIn("ao_slot", detail)

    def test_compact_voxel_vertex_removed_fails(self):
        """Dropping CompactVoxelVertex/cpu_mesh_bytes_freed must FAIL Wave 6."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_root(root)
            put(
                root,
                "client-gpu/src/renderer.rs",
                RENDERER.replace("CompactVoxelVertex", "PackedVoxelVertex").replace(
                    "cpu_mesh_bytes_freed", "cpu_mesh_bytes_before"
                ),
            )
            ok, result = check_status(root, "opt-wave6-compact-vertex-ram-drop")
            self.assertFalse(ok)
            self.assertEqual(result.returncode, 1)


class RealRepoTests(unittest.TestCase):
    def test_real_repository_passes_100_percent(self):
        result = subprocess.run(
            [sys.executable, str(AUDIT)],
            text=True, capture_output=True, check=False, timeout=120,
            cwd=ROOT)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertRegex(
            result.stdout, r"opt_wiring_audit: (\d+)/\1 invariants wired")

    def test_json_report_covers_every_check(self):
        result = subprocess.run(
            [sys.executable, str(AUDIT), "--json"],
            text=True, capture_output=True, check=False, timeout=120,
            cwd=ROOT)
        self.assertEqual(result.returncode, 0, result.stderr)
        data = json.loads(result.stdout)
        self.assertEqual(data["failed"], 0)
        self.assertEqual(data["passed"], len(data["checks"]))
        for check_id, entry in data["checks"].items():
            with self.subTest(check=check_id):
                self.assertTrue(entry["ok"], entry["detail"])


if __name__ == "__main__":
    unittest.main()
