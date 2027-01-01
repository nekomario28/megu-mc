// SPDX-License-Identifier: LGPL-3.0-or-later
//! Atlas, sprite, and terrain-vertex pipelines plus the layouts they
//! bind, shared by the terrain, entity, and overlay passes.

use super::*;

/// GPU state for the composed pass: the fade/light-aware terrain pipeline,
/// the lit `TerrainVertex` pipelines (opaque + alpha), the instanced-part
/// pipeline, the dynamic-offset draw-uniform pool, and the shared
/// environment/lights uniforms. All pipelines share group layouts so one
/// pass binds every draw.
pub(super) struct CompositeGpu {
    pub(super) terrain_opaque_pipeline: wgpu::RenderPipeline,
    /// `terrain_opaque_pipeline`'s region-vertex variant for arena draws.
    pub(super) terrain_region_pipeline: wgpu::RenderPipeline,
    /// The same region module with its entry point rewritten to pull 8-byte
    /// [`RegionQuad8b`] records by `@builtin(vertex_index)`: no vertex buffer
    /// and no index buffer are bound, and the fragment stage is the region
    /// pipeline's untouched `terrain_fs`.
    pub(super) quad8b_region_pipeline: wgpu::RenderPipeline,
    /// Group 0 of the region pipelines: `{frame uniform, section uniform,
    /// quad8b records}`. Region arenas build every bind group from this
    /// layout, so both the indexed and the vertex-pulled lane bind one group.
    pub(super) region_layout: wgpu::BindGroupLayout,
    pub(super) terrain_alpha_pipeline: wgpu::RenderPipeline,
    /// Batched translucent terrain variant of `terrain_alpha_pipeline`: the
    /// shared `TranslucentArena` supplies the vertex and index streams, the
    /// group-3 metadata table supplies the per-section origin, chunk fade and
    /// biome tint, and one shared draw uniform supplies `view_proj`. Same
    /// vertex layout, alpha blend and `depth_write_enabled = false` /
    /// `LessEqual` depth contract, so the composite is bit-identical to the
    /// per-section lane it replaces.
    pub(super) terrain_alpha_batched_pipeline: wgpu::RenderPipeline,
    /// Group-0 frame-only binding the batched translucent pipeline uses (the
    /// per-section `SectionUniforms` slot is what the group-3 table replaces).
    pub(super) translucent_frame_bg: wgpu::BindGroup,
    /// Group-3 metadata-table layout the batched translucent arena binds at.
    pub(super) translucent_meta_layout: wgpu::BindGroupLayout,
    pub(super) lit_pipeline: wgpu::RenderPipeline,
    /// Packed baked-quad variant of `lit_pipeline` for shaped terrain: the
    /// vertex stage pulls six corners per 48-byte arena record, so the
    /// pipeline declares no vertex buffers and no index buffer. Depth-writing
    /// like the opaque/island lane, with vanilla `cutout`/`cutout_mipped`
    /// alpha testing from the record's sprite word.
    pub(super) shaped_packed_pipeline: wgpu::RenderPipeline,
    /// Alpha-blended counterpart sharing the shaped module's texture-alpha
    /// sampler so translucent shaped blocks keep partial cutout coverage.
    pub(super) shaped_packed_alpha_pipeline: wgpu::RenderPipeline,
    /// Group-3 storage layout the packed baked-quad arena binds at.
    pub(super) baked_quad_layout: wgpu::BindGroupLayout,
    pub(super) lit_alpha_pipeline: wgpu::RenderPipeline,
    pub(super) instanced_pipeline: wgpu::RenderPipeline,
    /// Instanced particle billboard state — `None` when the device's
    /// limits cannot run the two-stream draw (`set_particle_billboards`
    /// then keeps the CPU-staged quad path).
    pub(super) billboard: Option<ParticleBillboardGpu>,
    pub(super) lit_frame_bg: wgpu::BindGroup,
    pub(super) lit_frame_layout: wgpu::BindGroupLayout,
    /// Shadow-receiver bind group layout (`{receiver uniform, depth
    /// array, compare sampler}`), shared by [`ShadowGpu`] and pack
    /// `gbuffers_*` sub-world pipelines so a pack shader binding group 3
    /// accepts the live `shadow.receiver_bg`.
    pub(super) shadow_receiver_layout: wgpu::BindGroupLayout,
    /// Four-group lit pipeline layout (`lit_frame`/`draw`/`env`/
    /// `shadow_receiver`) pack `gbuffers_entities`/`gbuffers_subworld`
    /// pipelines build against: group 3 stays unbound on shadow-free
    /// frames and carries the live cascade receiver when active.
    pub(super) pack_lit_layout: wgpu::PipelineLayout,
    pub(super) env_layout: wgpu::BindGroupLayout,
    pub(super) draw_layout: wgpu::BindGroupLayout,
    pub(super) draw_bg: wgpu::BindGroup,
    pub(super) draw_ubo: wgpu::Buffer,
    pub(super) draw_capacity: u64,
    pub(super) frame_scratch: ComposedDrawScratch,
    /// Draw uniforms baked into the recorded opaque-terrain bundle; they
    /// persist at `draw_ubo` offsets `0..len` while the bundle is live so
    /// replays need no re-upload.
    pub(super) terrain_draw_scratch: Vec<CompositeDrawUniforms>,
    pub(super) env_ubo: wgpu::Buffer,
    pub(super) lights_ubo: wgpu::Buffer,
    pub(super) env_bg: wgpu::BindGroup,
    pub(super) atlas: AtlasGpu,
    /// Vanilla `LightTexture` on the GPU: the 16x16 `(block, sky)` table
    /// rebuilt from [`crate::lightmap::LightTextureParams`] and re-uploaded
    /// when `sky_darken`, gamma or the dimension ambient moves.
    pub(super) lightmap_texture: wgpu::Texture,
    pub(super) lightmap_view: wgpu::TextureView,
    /// Linear + clamped like Vanilla's `GL_LINEAR` light map sampler, so a
    /// quad's interpolated `UV2` blends between texels.
    pub(super) lightmap_sampler: wgpu::Sampler,
}

pub(super) struct AtlasGpu {
    /// The atlas texture. Animated sprites re-upload their active frame into
    /// this texture every tick, so it stays reachable after the upload.
    pub(super) texture: wgpu::Texture,
    pub(super) view: wgpu::TextureView,
    pub(super) sampler: wgpu::Sampler,
    /// `SpriteFrame` table: 32 bytes per sprite — `rect` is the sampling
    /// window currently bound for the sprite, `anim` the `(next v0,
    /// blend)` pair. Animated sprites keep a constant frame-cell `rect`
    /// (their pixels move instead), so the `anim` aux stays zeroed.
    pub(super) rects: wgpu::Buffer,
    pub(super) state_sprites: wgpu::Buffer,
    /// CPU copy of the state→sprite table for explicit shaped-terrain
    /// fallback quads (the GPU storage buffer remains the packed path's copy).
    pub(super) state_sprite_indices: Vec<u32>,
    /// Per-state vanilla `ItemBlockRenderTypes` answer `RenderType.cutoutMipped()`
    /// — one entry per state id, filled from the same flags word that sets
    /// [`FACE_CUTOUT_MIPPED`] on the packed face table. Shaped terrain reads it
    /// for the baked-model faces the greedy stream does not carry, so leaves
    /// alpha-test at vanilla's `0.5` on every terrain path.
    pub(super) state_cutout_mipped: Vec<bool>,
    pub(super) sprite_indices: HashMap<String, u32>,
    /// Whole-strip tile rect per sprite index — the base each animated
    /// frame window is cut from.
    pub(super) tiles: Vec<AtlasTileRect>,
    /// Sprites carrying a playback table, with the frame pixels they
    /// re-upload.
    pub(super) animated: Vec<AnimatedSprite>,
    /// The `.mcmeta` clock value last written into `rects`, so steady
    /// frames cost one compare and no buffer writes.
    pub(super) anim_tick: Option<u64>,
    /// Vanilla `TextureAtlasSprite.uvShrinkRatio()`: `4 / max(atlasW, atlasH)`.
    /// Zero when no atlas is uploaded, which disables the bake-time UV inset.
    pub(super) uv_shrink: f32,
    /// Dense `texture_id -> sprite index` memo for this sprite table. Owned by
    /// the atlas itself, so a replacement atlas can never be answered from
    /// slots resolved against the previous one: the asset bundle that assigns
    /// the ids is the one that re-packs and re-uploads the atlas, so ids and
    /// slots are replaced together.
    ///
    /// The slots are only valid while `sprite_indices` holds still: it is
    /// written exactly once, when this struct is built, and every later writer
    /// (`set_block_state_face_sprites`, `set_atlas_animations`) only reads it.
    /// An in-place insertion here would leave filled slots stale with no signal.
    pub(super) sprite_cache: SpriteIndexCache,
}

/// Dense `texture_id -> atlas sprite index` memo for the shaped-terrain upload.
///
/// `BakedModelQuad::texture_id` is assigned per sprite by the model catalog, so
/// one slot per id answers every section of the scene. A slot is written once
/// per `(id, interned allocation)` with the same answer [`sprite_index_of`]
/// gives: an atlas index, or `None` for a baked texture the atlas does not carry
/// (which keeps the `NO_FACE_SPRITE` fallback). Quads with `texture_id == 0` were
/// built without a catalog table and always take the name lookup.
#[derive(Debug, Default)]
pub(super) struct SpriteIndexCache {
    pub(super) slots: Vec<SpriteSlot>,
}

/// One cached answer for an interned texture id.
#[derive(Debug)]
pub(super) enum SpriteSlot {
    /// No answer yet for this id in the current atlas.
    Unresolved,
    Resolved {
        /// The exact interned allocation the answer belongs to. Ids are only
        /// dense *within one catalog*, so a slot filled by one model stack must
        /// not answer an id another stack numbered: comparing the allocation
        /// keeps the memo a pure cache — a re-numbered id re-resolves instead of
        /// sampling the previous catalog's sprite.
        name: Arc<str>,
        index: Option<u32>,
    },
}

impl SpriteIndexCache {
    /// Atlas sprite index for one baked face's interned texture id, resolving
    /// the name only the first time this id is seen with this allocation.
    pub(in crate::renderer) fn resolve(
        &mut self,
        indices: &HashMap<String, u32>,
        texture_id: u32,
        name: &Arc<str>,
    ) -> Option<u32> {
        if texture_id == 0 {
            return sprite_index_of(indices, name);
        }
        let slot = texture_id as usize - 1;
        if self.slots.len() <= slot {
            self.slots.resize_with(slot + 1, || SpriteSlot::Unresolved);
        }
        if let SpriteSlot::Resolved {
            name: cached,
            index,
        } = &self.slots[slot]
        {
            if Arc::ptr_eq(cached, name) {
                return *index;
            }
        }
        let index = sprite_index_of(indices, name);
        self.slots[slot] = SpriteSlot::Resolved {
            name: Arc::clone(name),
            index,
        };
        index
    }
}

/// The sprite table one baked-face upload resolves against, paired with the
/// dense interned-id memo that indexes it. Built from an [`AtlasGpu`]'s split
/// field borrows so the cache is always used with the table it belongs to.
pub(super) struct SpriteLookup<'a> {
    pub(super) indices: &'a HashMap<String, u32>,
    pub(super) cache: &'a mut SpriteIndexCache,
}

impl SpriteLookup<'_> {
    pub(in crate::renderer) fn resolve(&mut self, texture_id: u32, name: &Arc<str>) -> Option<u32> {
        self.cache.resolve(self.indices, texture_id, name)
    }
}

/// One atlas sprite with a playback table — the unit
/// [`GpuRenderer::tick_atlas_animations`] re-uploads per tick.
///
/// This is vanilla `TextureAtlasSprite` + `SpriteContents.byMipLevel`: the
/// sprite occupies one frame cell in the atlas, its pixels are replaced when
/// the active frame changes, and `uploaded` is the
/// [`SpriteAnimation::upload_key_at`] key of what the texture currently
/// holds, so a `time = n` frame costs one write and `n - 1` compares.
pub(super) struct AnimatedSprite {
    /// Sprite index: the window lives at `rects[index]` in `SpriteFrame`
    /// units (byte offset `index * 32`).
    pub(super) index: u32,
    pub(super) animation: SpriteAnimation,
    /// The sprite's own pixels across the atlas mip chain, with the atlas
    /// origin each frame cell is cut from.
    pub(super) source: SpritePixelLevels,
    /// Upload key of the frame the texture currently holds.
    pub(super) uploaded: Option<(u32, u32, u32)>,
}

/// Sprite-index resolution shared by `atlas_sprite_index`,
/// `set_block_state_sprites`, `set_atlas_animations` and the shaped-terrain
/// sprite cache, mirroring `PackedAtlas::tile_rect`'s lookup: exact name, then
/// the path part of a `namespace:path` id, then a `minecraft:`-prefixed guess.
pub(super) fn sprite_index_of(indices: &HashMap<String, u32>, name: &str) -> Option<u32> {
    if let Some(&index) = indices.get(name) {
        return Some(index);
    }
    if let Some((_, path)) = name.split_once(':') {
        if let Some(&index) = indices.get(path) {
            return Some(index);
        }
    }
    if !name.contains(':') {
        return indices.get(&format!("minecraft:{name}")).copied();
    }
    None
}

impl AtlasGpu {
    pub(in crate::renderer) fn bind_group(&self, device: &wgpu::Device, composite: &CompositeGpu) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("composite-env-atlas-bind-group"),
            layout: &composite.env_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: composite.env_ubo.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: composite.lights_ubo.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&self.view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: self.rects.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: self.state_sprites.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::TextureView(&composite.lightmap_view),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: wgpu::BindingResource::Sampler(&composite.lightmap_sampler),
                },
            ],
        })
    }
}

pub(super) fn visual_env_bind_group(
    device: &wgpu::Device,
    composite: &CompositeGpu,
    texture: &wgpu::Texture,
) -> wgpu::BindGroup {
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let sampler = device.create_sampler(&pixel_art_sampler(wgpu::AddressMode::ClampToEdge));
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("composite-visual-texture-bind-group"),
        layout: &composite.env_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: composite.env_ubo.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: composite.lights_ubo.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: composite.atlas.rects.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: composite.atlas.state_sprites.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 6,
                resource: wgpu::BindingResource::TextureView(&composite.lightmap_view),
            },
            wgpu::BindGroupEntry {
                binding: 7,
                resource: wgpu::BindingResource::Sampler(&composite.lightmap_sampler),
            },
        ],
    })
}

/// Shadow resources exist only while a nonzero-cascade preset is active.
/// Depth layers and the comparison sampler have matching lifetimes, while
/// each cascade owns an independent uniform buffer to avoid queue write
/// aliasing between passes in the same command submission.
/// Vertex layout for [`StainedCasterVertex`] (`MEGU_STAINED_GLASS_SHADOW_COLOR_WGSL`).
pub(super) const STAINED_CASTER_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<StainedCasterVertex>() as u64,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &[
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x3,
            offset: 0,
            shader_location: 0,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Uint32,
            offset: 12,
            shader_location: 1,
        },
    ],
};

/// Vertex layout for [`WaterVertex`] (`MEGU_WATER_SURFACE_WGSL`).
pub(super) const WATER_VERTEX_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<WaterVertex>() as u64,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &[
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x3,
            offset: 0,
            shader_location: 0,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32,
            offset: 12,
            shader_location: 1,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Uint32,
            offset: 16,
            shader_location: 2,
        },
    ],
};

/// Vertex layout for [`LitTerrainVertex`] (`MEGU_TERRAIN_LIT_WGSL`).
pub(super) const LIT_TERRAIN_VERTEX_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<LitTerrainVertex>() as u64,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &[
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x3,
            offset: 0,
            shader_location: 0,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x3,
            offset: 12,
            shader_location: 1,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x3,
            offset: 24,
            shader_location: 2,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Uint32,
            offset: 36,
            shader_location: 3,
        },
    ],
};

/// `MEGU_SHADOW_CUTOUT_DEPTH_WGSL` caster resources — lazily created the
/// first time a section carries `Layer::Cutout` quads, so worlds without
/// leaves/panes/glass pay zero.
pub(super) struct CutoutGpu {
    pub(super) pipeline: wgpu::RenderPipeline,
    /// `{atlas_tex, atlas_sampler, atlas_rects, atlas_states}` —
    /// group 3 of the cutout shader.
    pub(super) bind_group: wgpu::BindGroup,
    /// `GpuRenderer::atlas_epoch` at creation — rebuilt on atlas reload.
    pub(super) atlas_epoch: u64,
}

/// `MEGU_STAINED_GLASS_SHADOW_COLOR_WGSL` caster resources: pipeline,
/// per-cascade RGBA color targets (cleared white = full transmission)
/// and the staged caster vertex buffer.
pub(super) struct StainedGpu {
    pub(super) pipeline: wgpu::RenderPipeline,
    pub(super) color_view: Vec<wgpu::TextureView>,
    pub(super) vertices: wgpu::Buffer,
    pub(super) vertex_count: u32,
}

/// `MEGU_WATER_SURFACE_WGSL` pass: own uniform (`view_proj`, `time`,
/// `camera_pos`) and single-bindgroup pipeline layout.
pub(super) struct WaterGpu {
    pub(super) pipeline: wgpu::RenderPipeline,
    pub(super) uniform: wgpu::Buffer,
    pub(super) bind_group: wgpu::BindGroup,
}

/// `MEGU_TERRAIN_LIT_WGSL` receiver path for explicitly uploaded
/// decoded-vertex terrain (`LitTerrainVertex` stream with
/// sky/block light in `light_attr`).
pub(super) struct LitTerrainGpu {
    pub(super) pipeline: wgpu::RenderPipeline,
    pub(super) bind_group: wgpu::BindGroup,
    /// Index count of the frame's staged payload (`0` = nothing drawn). The
    /// vertices/indices themselves live in the renderer's grow-only
    /// `lit_terrain_vb`/`lit_terrain_ib`, so dropping this entry keeps their
    /// capacity for the next frame.
    pub(super) index_count: u32,
    /// `GpuRenderer::shadow_gpu_epoch` the group-0 bind group was built
    /// against — rebuilt when the shadow depth texture is recreated.
    pub(super) shadow_epoch: u64,
}

/// `MEGU_SPATIAL_SHARPEN_WGSL` upscale pass for `render_scale < 100%`:
/// 5-tap edge-adaptive sharpening of the world color target.
pub(super) struct SharpenGpu {
    pub(super) pipeline: wgpu::RenderPipeline,
    pub(super) bind_group_layout: wgpu::BindGroupLayout,
    pub(super) uniform: wgpu::Buffer,
}

pub(super) fn ui_quad_wgsl(target_format: wgpu::TextureFormat) -> String {
    // Vertex colors and color textures are authored in sRGB. Blend in
    // linear space on sRGB attachments, which encode the result on write.
    let source = megu_ui::draw::UI_QUAD_WGSL;
    let shader = if target_format.is_srgb() {
        source.replace(
            "out.color = in.color;",
            "out.color = vec4<f32>(srgb_to_linear_rgb(in.color.rgb), in.color.a);",
        )
    } else {
        // Preserve the legacy sRGB bytes on explicit non-sRGB targets.
        source.replacen(
            "return in.color * texel;",
            "return in.color * vec4<f32>(linear_to_srgb_rgb(texel.rgb), texel.a);",
            2,
        )
    };
    format!("{SRGB_DECODE_WGSL}{SRGB_ENCODE_WGSL}{shader}")
}

/// GPU state for the tessellated-quad UI overlay ([`UI_QUAD_WGSL`]):
/// screen-size uniform + static font atlas bound at group 0, grow-only
/// vertex/index buffers carrying `tessellate_draw_list` output.
pub(super) struct UiQuadGpu {
    pub(super) pipeline: wgpu::RenderPipeline,
    /// Vanilla crosshair invert-blend pipeline (`ONE_MINUS_DST_COLOR` /
    /// `ONE_MINUS_SRC_COLOR`) matching `Gui.renderCrosshair`.
    pub(super) invert_pipeline: wgpu::RenderPipeline,
    pub(super) bind_group: wgpu::BindGroup,
    pub(super) uniform: wgpu::Buffer,
    pub(super) _font_texture: wgpu::Texture,
    /// The packed item-icon atlas texture (`binding 3` in
    /// `UI_QUAD_WGSL`); starts as a 1×1 transparent placeholder and is
    /// replaced once by [`GpuRenderer::upload_item_icon_atlas`].
    pub(super) _icon_texture: wgpu::Texture,
    /// Kept so `upload_item_icon_atlas` can rebuild `bind_group` around
    /// the new texture; branding bind groups bind this view too (they
    /// never emit icon quads, so sampling it is harmless).
    pub(super) icon_view: wgpu::TextureView,
    /// A real packed [`megu_ui::draw::ItemIconAtlas`] replaced the 1×1
    /// placeholder above. Captured frames report it as
    /// [`CaptureFrameMeta::item_icon_atlas_bound`], so a frame that drew icon
    /// quads cannot claim provenance it does not have.
    pub(super) icon_atlas_bound: bool,
    /// The packed vanilla GUI-sprite atlas (`binding 5` in
    /// `UI_QUAD_WGSL`); starts as a 1×1 transparent placeholder and is
    /// replaced once by [`GpuRenderer::upload_gui_sprite_atlas`].
    pub(super) _sprite_texture: wgpu::Texture,
    /// View of the sprite atlas — like `icon_view`, shared by every
    /// bind group on this layout.
    pub(super) sprite_view: wgpu::TextureView,
    /// A real packed [`megu_ui::draw::GuiSpriteAtlas`] replaced the 1×1
    /// placeholder above — the provenance
    /// [`CaptureFrameMeta::gui_sprite_atlas_bound`] reports.
    pub(super) sprite_atlas_bound: bool,
    pub(super) font_view: wgpu::TextureView,
    pub(super) font_sampler: wgpu::Sampler,
    pub(super) vertices: wgpu::Buffer,
    pub(super) indices: wgpu::Buffer,
    pub(super) vertex_capacity: u64,
    pub(super) index_capacity: u64,
    pub(super) index_count: u32,
    /// Quad census of the uploaded mesh, classified by the `u` range that
    /// selects a texture in `UI_QUAD_WGSL`: `[-4,-3]` samples the GUI-sprite
    /// atlas, `[-2,-1]` the item-icon atlas, `>= -1` the font sheet/white
    /// tile. These come from the vertices [`GpuRenderer::update_ui_mesh_parts`]
    /// received, never from a configured flag, so an untextured mesh reports
    /// zero textured quads.
    pub(super) sprite_quads: u32,
    /// Item-icon-atlas quads in the uploaded mesh.
    pub(super) icon_quads: u32,
    /// Font-sheet/white-tile quads in the uploaded mesh (text, fills, borders).
    pub(super) solid_quads: u32,
    /// Biased sprite-atlas UV rect `[u_min - 4, v_min, u_max - 4, v_max]` for
    /// `hud/crosshair` populated when the GUI sprite atlas uploads.
    pub(super) crosshair_uv: Option<[f32; 4]>,
    /// Index slice `(start, end)` of the crosshair quad in the current UI mesh,
    /// drawn with `invert_pipeline` to match vanilla's inverted crosshair blend.
    pub(super) crosshair_index_range: Option<(u32, u32)>,
}

/// Pod mirror of `megu_ui::draw::UiVertex` (pixel-space position,
/// atlas uv, straight-alpha color): 32 bytes, bound at locations 0-2.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub(super) struct UiQuadVertex {
    pub(super) position: [f32; 2],
    pub(super) uv: [f32; 2],
    pub(super) color: [f32; 4],
}

pub(super) const UI_QUAD_VERTEX_ATTRS: [wgpu::VertexAttribute; 3] = [
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x2,
        offset: 0,
        shader_location: 0,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x2,
        offset: 8,
        shader_location: 1,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x4,
        offset: 16,
        shader_location: 2,
    },
];

pub(super) const UI_QUAD_VERTEX_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<UiQuadVertex>() as wgpu::BufferAddress,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &UI_QUAD_VERTEX_ATTRS,
};
