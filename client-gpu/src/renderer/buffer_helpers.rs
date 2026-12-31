// SPDX-License-Identifier: LGPL-3.0-or-later
/// Generic `bytemuck::Pod` vertex upload — used by the decoded
/// `WaterVertex`/`LitTerrainVertex`/`StainedCasterVertex` streams
/// (`PackedVertex` uploads go through the compact staging path — it has
/// no `Pod` impl and serializes to three u32 words explicitly).
pub(super) fn typed_vertex_buffer<T: bytemuck::Pod>(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    verts: &[T],
) -> wgpu::Buffer {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: std::mem::size_of_val(verts).max(16) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    if !verts.is_empty() {
        queue.write_buffer(&buffer, 0, bytemuck::cast_slice(verts));
    }
    buffer
}
pub(super) fn index_buffer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    indices: &[u32],
) -> wgpu::Buffer {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: std::mem::size_of_val(indices).max(4) as u64,
        usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    if !indices.is_empty() {
        queue.write_buffer(&buffer, 0, bytemuck::cast_slice(indices));
    }
    buffer
}
