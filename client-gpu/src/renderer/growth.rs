// SPDX-License-Identifier: LGPL-3.0-or-later
//! Grow-only GPU buffer policy shared by the renderer's dynamic rings.
//!
//! Every per-frame ring follows one rule: keep the buffer while it fits, double
//! it when it does not, never shrink. That rule used to be copy-pasted into each
//! ring as a buffer field plus a capacity field plus a reallocation branch, and
//! the copies drifted in their floors and their `max(64)` guards. `GrowBuffer`
//! owns the policy once so a ring stores the buffer and asks for room in items.


use bytemuck::Pod;
use std::marker::PhantomData;
use std::ops::Deref;

/// Capacity, in items, a ring starts at when it has no previous capacity.
pub const RING_CAPACITY_FLOOR: usize = 256;

/// Smallest allocation, in bytes, `wgpu` accepts for a buffer.
const MIN_BUFFER_BYTES: usize = 64;

/// Next capacity for a grow-only ring: enough for `needed`, doubling the current
/// capacity so a ring that grows a little each frame stops reallocating.
pub fn grow_capacity(needed: usize, current: Option<usize>, floor: usize) -> usize {
    match current {
        Some(current) => needed.max(current.saturating_mul(2)),
        None => needed.max(floor),
    }
}

/// A buffer sized in whole `T` items, laid out as the GPU stream `T` describes.
pub fn typed_buffer<T: Pod>(
    device: &wgpu::Device,
    label: &str,
    usage: wgpu::BufferUsages,
    capacity: usize,
) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: (capacity * std::mem::size_of::<T>()).max(MIN_BUFFER_BYTES) as u64,
        usage,
        mapped_at_creation: false,
    })
}

/// A typed buffer that grows instead of being recreated at a guessed size.
///
/// The stored capacity is in items, so callers reason in the same unit as the
/// slice they upload; `Deref` keeps `&ring.buffer` usable as a `wgpu::Buffer`.
pub struct GrowBuffer<T: Pod> {
    buffer: wgpu::Buffer,
    capacity: usize,
    label: &'static str,
    usage: wgpu::BufferUsages,
    floor: usize,
    item: PhantomData<fn() -> T>,
}

impl<T: Pod> GrowBuffer<T> {
    /// Allocate a buffer that can hold `capacity` items and grows from `floor`.
    pub fn new(
        device: &wgpu::Device,
        label: &'static str,
        usage: wgpu::BufferUsages,
        capacity: usize,
        floor: usize,
    ) -> Self {
        Self {
            buffer: typed_buffer::<T>(device, label, usage, capacity),
            capacity,
            label,
            usage,
            floor,
            item: PhantomData,
        }
    }

    /// Items the current buffer holds.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// The underlying buffer, for binding and draw calls.
    pub fn buffer(&self) -> &wgpu::Buffer {
        &self.buffer
    }

    /// Grow to hold at least `needed` items. Returns whether it reallocated, so
    /// callers can report allocations apart from reuses.
    pub fn ensure(&mut self, device: &wgpu::Device, needed: usize) -> bool {
        if self.capacity >= needed {
            return false;
        }
        self.capacity = grow_capacity(needed, Some(self.capacity), self.floor);
        self.buffer = typed_buffer::<T>(device, self.label, self.usage, self.capacity);
        true
    }

    /// Write `items` to the start of the buffer. The caller guarantees they fit.
    pub fn upload(&self, queue: &wgpu::Queue, items: &[T]) {
        if items.is_empty() {
            return;
        }
        queue.write_buffer(&self.buffer, 0, bytemuck::cast_slice(items));
    }

    /// `ensure` then `upload`: the whole per-frame staging step.
    pub fn stage(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, items: &[T]) -> bool {
        let allocated = self.ensure(device, items.len());
        self.upload(queue, items);
        allocated
    }
}

impl<T: Pod> Deref for GrowBuffer<T> {
    type Target = wgpu::Buffer;

    fn deref(&self) -> &wgpu::Buffer {
        &self.buffer
    }
}

/// The vertex/index pair every quad ring stages together, sharing one
/// reallocation decision and one staged index count.
pub struct MeshBuffers<V: Pod> {
    /// Vertex stream.
    pub vertices: GrowBuffer<V>,
    /// Index stream.
    pub indices: GrowBuffer<u32>,
    /// Index count staged for the current frame (`0` = nothing drawn).
    pub index_count: u32,
}

impl<V: Pod> MeshBuffers<V> {
    /// Allocate a vertex/index pair that already holds the given capacities.
    pub fn new(
        device: &wgpu::Device,
        vertex_label: &'static str,
        index_label: &'static str,
        vertex_capacity: usize,
        index_capacity: usize,
    ) -> Self {
        Self {
            vertices: GrowBuffer::new(
                device,
                vertex_label,
                wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                vertex_capacity,
                vertex_capacity,
            ),
            indices: GrowBuffer::new(
                device,
                index_label,
                wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                index_capacity,
                index_capacity,
            ),
            index_count: 0,
        }
    }

    /// Stage one frame. Returns whether either stream reallocated.
    pub fn stage(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        vertices: &[V],
        indices: &[u32],
    ) -> bool {
        if indices.is_empty() {
            self.index_count = 0;
            return false;
        }
        let grew_vertices = self.vertices.ensure(device, vertices.len());
        let grew_indices = self.indices.ensure(device, indices.len());
        self.vertices.upload(queue, vertices);
        self.indices.upload(queue, indices);
        self.index_count = indices.len() as u32;
        grew_vertices || grew_indices
    }
}
