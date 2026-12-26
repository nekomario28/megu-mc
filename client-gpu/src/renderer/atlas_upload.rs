// SPDX-License-Identifier: LGPL-3.0-or-later
//! Block/entity/particle/destroy-stage/world-env texture uploads and the
//! block-atlas sprite table + animation clock that feed the packed
//! terrain face words.

use super::*;

impl GpuRenderer {
    /// Read an RGBA8 render target into tightly packed CPU pixels. Used by
    /// the F2 screenshot path after the current frame has been rendered.
    pub fn read_texture_rgba(
        &self,
        texture: &wgpu::Texture,
        width: u32,
        height: u32,
    ) -> Result<Vec<u8>, String> {
        self.read_texture_level_rgba(texture, 0, width, height)
    }

    /// Read one mip level of the uploaded block atlas into tightly packed
    /// RGBA8. Atlas inspection and the mip-content tests use it; rendering
    /// samples the texture directly and never reads it back.
    pub fn read_block_atlas_mip_rgba(&self, level: u32) -> Result<Vec<u8>, String> {
        let texture = &self.composite.atlas.texture;
        if level >= texture.mip_level_count() {
            return Err(format!(
                "mip level {level} is past the {} uploaded atlas levels",
                texture.mip_level_count()
            ));
        }
        self.read_texture_level_rgba(
            texture,
            level,
            (texture.width() >> level).max(1),
            (texture.height() >> level).max(1),
        )
    }

    /// [`Self::read_texture_rgba`] at an explicit mip level.
    fn read_texture_level_rgba(
        &self,
        texture: &wgpu::Texture,
        level: u32,
        width: u32,
        height: u32,
    ) -> Result<Vec<u8>, String> {
        if width == 0 || height == 0 {
            return Err("screenshot dimensions must be nonzero".into());
        }
        let row = width.checked_mul(4).ok_or("screenshot row overflow")?;
        let padded =
            row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let size = u64::from(padded)
            .checked_mul(u64::from(height))
            .ok_or("screenshot buffer overflow")?;
        let buffer = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("texture-readback"),
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("texture-readback"),
            });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: level,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        self.ctx.queue.submit([encoder.finish()]);
        let slice = buffer.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
        self.ctx
            .device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(std::time::Duration::from_secs(10)),
            })
            .map_err(|error| error.to_string())?;
        rx.recv_timeout(std::time::Duration::from_secs(10))
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?;
        let data = slice
            .get_mapped_range()
            .map_err(|error| error.to_string())?;
        let mut rgba = Vec::with_capacity(row as usize * height as usize);
        for y in 0..height as usize {
            let start = y * padded as usize;
            rgba.extend_from_slice(&data[start..start + row as usize]);
        }
        drop(data);
        buffer.unmap();
        Ok(rgba)
    }

    /// Device accessor for embedders.
    pub fn gpu(&self) -> &GpuDevice {
        &self.ctx
    }

    /// Sprite index for lit geometry's `atlas_index` and the
    /// state→sprite table. Resolves like `PackedAtlas::tile_rect`: exact
    /// name first, then the path part of a `namespace:path` id, then a
    /// `minecraft:`-prefixed guess.
    pub fn atlas_sprite_index(&self, name: &str) -> Option<u32> {
        sprite_index_of(&self.composite.atlas.sprite_indices, name)
    }

    /// Normalized `[u0, v0, u_scale, v_scale]` rect of one block-atlas sprite —
    /// the same window `atlas_rects` hands the shaders, so a caller that has to
    /// bake sprite UVs into a vertex stream (vanilla's entity flame billboards
    /// sample the cutout block sheet by explicit UV) can do it against the
    /// atlas that is actually uploaded.
    pub fn block_atlas_sprite_rect(&self, name: &str) -> Option<[f32; 4]> {
        let index = self.atlas_sprite_index(name)?;
        self.composite
            .atlas
            .tiles
            .get(index as usize)
            .map(|tile| [tile.u0, tile.v0, tile.u_scale, tile.v_scale])
    }

    /// Animated frame count of one block-atlas sprite (`1` for a static sheet,
    /// `None` when the atlas has no such sprite).
    pub fn block_atlas_sprite_frames(&self, name: &str) -> Option<usize> {
        let index = self.atlas_sprite_index(name)?;
        self.composite
            .atlas
            .animated
            .iter()
            .find(|entry| entry.index == index)
            .map_or(Some(1), |entry| Some(entry.animation.frames().len()))
    }

    /// Replace the GPU atlas and its sprite rectangle table atomically.
    /// The caller supplies consecutive mip levels built from `PackedAtlas`.
    pub fn upload_block_atlas(
        &mut self,
        atlas: &PackedAtlas,
        mips: &[AtlasMip],
    ) -> Result<(), String> {
        let limit = self.ctx.device.limits().max_texture_dimension_2d;
        if atlas.width == 0 || atlas.height == 0 || atlas.width > limit || atlas.height > limit {
            return Err(format!("atlas dimensions must be within 1..={limit}"));
        }
        let checked_len = |w: u32, h: u32| {
            usize::try_from(u64::from(w) * u64::from(h) * 4)
                .map_err(|_| "atlas byte length exceeds usize".to_string())
        };
        if atlas.rgba.len() != checked_len(atlas.width, atlas.height)? {
            return Err("atlas base RGBA byte length mismatch".into());
        }
        let mut expected_w = atlas.width;
        let mut expected_h = atlas.height;
        for (i, mip) in mips.iter().enumerate() {
            expected_w = (expected_w / 2).max(1);
            expected_h = (expected_h / 2).max(1);
            if mip.level != (i + 1) as u32
                || mip.width != expected_w
                || mip.height != expected_h
                || mip.rgba.len() != checked_len(expected_w, expected_h)?
            {
                return Err(format!("invalid atlas mip level {}", i + 1));
            }
            if expected_w == 1 && expected_h == 1 && i + 1 < mips.len() {
                return Err("atlas mip chain exceeds 1x1".into());
            }
        }
        let mut rects = Vec::<[f32; 4]>::new();
        let mut tiles = Vec::new();
        let mut sprite_indices = HashMap::new();
        for name in atlas.placements.keys() {
            let tile = atlas
                .tile_rect(name)
                .ok_or_else(|| format!("missing tile: {name}"))?;
            sprite_indices.insert(name.clone(), tiles.len() as u32);
            tiles.push(tile);
            // `SpriteFrame` slot: whole-strip rect plus a zeroed `anim`
            // aux — `set_atlas_animations` later narrows animated sprites
            // to their current frame window.
            rects.push([tile.u0, tile.v0, tile.u_scale, tile.v_scale]);
            rects.push([0.0; 4]);
        }
        if rects.is_empty() {
            return Err("atlas must contain at least one sprite".into());
        }
        if (rects.len() as u64) * 16 > self.ctx.device.limits().max_storage_buffer_binding_size {
            return Err("atlas rectangle table exceeds GPU storage buffer limit".into());
        }
        let device = &self.ctx.device;
        let texture = create_srgb_color_texture(
            device,
            "block-atlas",
            atlas.width,
            atlas.height,
            1 + mips.len() as u32,
        );
        for (level, (width, height, rgba)) in
            std::iter::once((atlas.width, atlas.height, atlas.rgba.as_slice()))
                .chain(mips.iter().map(|m| (m.width, m.height, m.rgba.as_slice())))
                .enumerate()
        {
            write_rgba8_subresource(
                &self.ctx.queue,
                wgpu::TexelCopyTextureInfo {
                    mip_level: level as u32,
                    ..texture.as_image_copy()
                },
                wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                rgba,
            );
        }
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = device.create_sampler(&block_atlas_sampler_for_mipmap_levels(self.mipmap_levels));
        let rects_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("block-atlas-rects"),
            size: (rects.len() * 16) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.ctx
            .queue
            .write_buffer(&rects_buffer, 0, bytemuck::cast_slice(&rects));
        // A replacement atlas may assign different indices to the same states.
        // Reset mappings until the caller installs a matching state table.
        let state_sprites = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("block-state-atlas-lookup"),
            size: 4,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.ctx
            .queue
            .write_buffer(&state_sprites, 0, bytemuck::bytes_of(&u32::MAX));
        let gpu_atlas = AtlasGpu {
            texture,
            view,
            sampler,
            rects: rects_buffer,
            state_sprites,
            state_sprite_indices: Vec::new(),
            state_cutout_mipped: Vec::new(),
            sprite_indices,
            tiles,
            animated: Vec::new(),
            anim_tick: None,
            uv_shrink: 4.0 / atlas.width.max(atlas.height) as f32,
            sprite_cache: SpriteIndexCache::default(),
        };
        let bind_group = gpu_atlas.bind_group(device, &self.composite);
        self.composite.atlas = gpu_atlas;
        self.composite.env_bg = bind_group;
        // The replacement atlas came with the `u32::MAX` state sentinel above,
        // so the fluid rows the previous table appended are gone with it.
        self.water_fluid_state_id = None;
        self.lava_fluid_state_id = None;
        // Terrain-sheet particles read this atlas, so the block-debris bind
        // group follows every atlas upload.
        self.particle_terrain_env_bg = visual_env_bind_group(
            &self.ctx.device,
            &self.composite,
            &self.composite.atlas.texture,
        );
        self.viewmodel_pass
            .set_block_atlas_view(&self.ctx.device, &self.composite.atlas.view);
        if let Some(offhand) = self.offhand_viewmodel_pass.as_mut() {
            offhand.set_block_atlas_view(&self.ctx.device, &self.composite.atlas.view);
        }
        self.atlas_epoch += 1;
        Ok(())
    }

    /// Bind one sprite to all six faces for callers without face materials.
    pub fn set_block_state_sprites(&mut self, assignments: &[(u32, &str)]) -> Result<(), String> {
        let faces: Vec<_> = assignments
            .iter()
            .map(|&(id, sprite)| (id, [Some(sprite); 6], 0))
            .collect();
        self.set_block_state_face_sprites(&faces)
    }

    /// Replace the packed terrain material table in Direction order.
    /// Missing sprites retain the palette fallback. `flags` carries the
    /// per-block state vanilla derives from the block class rather than the
    /// texture ([`FACE_TINT_GRASS_TOP`], [`FACE_CUTOUT_MIPPED`]).
    ///
    /// Two rows are appended past the last block state when the atlas carries
    /// vanilla's fluid sheets — one for water, one for lava — and their ids are
    /// kept in [`Self::water_fluid_state_id`] / [`Self::lava_fluid_state_id`].
    /// Vanilla resolves a fluid face's sprite from the *fluid*
    /// (`LiquidBlockRenderer.getBlockSprite(FluidState)`), never from the block
    /// occupying the cell, so `Layer::Fluid` quads carry a fluid row instead of
    /// the host block's state: a waterlogged seagrass cell otherwise samples
    /// `seagrass` out of this table and paints a block texture on the water
    /// surface. The sprites come from the uploaded atlas by name, so a resource
    /// pack that replaces `block/water_still` moves the row with it, and an
    /// atlas without the fluid sprites leaves both ids `None`.
    pub(crate) fn set_block_state_face_sprites(
        &mut self,
        assignments: &[(u32, [Option<&str>; 6], u8)],
    ) -> Result<(), String> {
        let sprite_indices = &self.composite.atlas.sprite_indices;
        let max_id = assignments.iter().map(|(id, _, _)| *id).max().unwrap_or(0);
        let block_states = (u64::from(max_id) + 1) * Direction::ALL.len() as u64;
        let mut states = vec![NO_FACE_SPRITE; block_states as usize];
        let mut cutout_mipped = vec![false; max_id as usize + 1];
        for &(id, sprites, flags) in assignments {
            cutout_mipped[id as usize] = flags & FACE_CUTOUT_MIPPED != 0;
            for (direction, sprite) in Direction::ALL.into_iter().zip(sprites) {
                let index = id as usize * Direction::ALL.len() + direction as usize;
                let sprite = match sprite {
                    Some(name) => sprite_index_of(sprite_indices, name)
                        .ok_or_else(|| format!("unknown atlas sprite: {name}"))?,
                    None => NO_FACE_SPRITE,
                };
                states[index] =
                    sprite | face_tint_mask(flags, direction) | face_cutout_mipped_mask(flags);
            }
        }
        // Vanilla's fluid sprites per face: `water_still`/`lava_still` on the
        // horizontal faces and the `*_flow` sheet on the sides
        // (`LiquidBlockRenderer.setupSprites`: `sprites[0]` is Up/Down,
        // `sprites[1]` every side). No tint and no alpha test: a fluid face is
        // `RenderType.translucent()` or `solid`, never `cutout_mipped`.
        //
        // The two name pairs are `Fluids.WATER`/`Fluids.LAVA`'s sheet names —
        // the same pair `live_session::render_data::fluid_face_sprites` spells
        // out for the per-state assignment path, and the same pair the packaged
        // `fluid_sprites` facts carry. They are asset *paths*, not a content
        // table: the sprite ids themselves still come from the uploaded atlas.
        //
        // The block scopes both closures so their borrows of `sprite_indices`,
        // `states` and `cutout_mipped` end before the table is installed.
        let (water_fluid_state_id, lava_fluid_state_id) = {
            let fluid_row = |still: &str, flow: &str| -> Option<[u32; 6]> {
                let still = sprite_index_of(sprite_indices, still)?;
                let flow = sprite_index_of(sprite_indices, flow)?;
                Some(Direction::ALL.map(|direction| match direction {
                    Direction::Up | Direction::Down => still,
                    _ => flow,
                }))
            };
            let mut next_state_id = max_id + 1;
            let mut append_fluid_row = |row: Option<[u32; 6]>| -> Option<u32> {
                let row = row?;
                let id = next_state_id;
                next_state_id += 1;
                states.extend_from_slice(&row);
                cutout_mipped.push(false);
                Some(id)
            };
            let water = append_fluid_row(fluid_row("block/water_still", "block/water_flow"));
            let lava = append_fluid_row(fluid_row("block/lava_still", "block/lava_flow"));
            (water, lava)
        };
        let bytes = (states.len() as u64) * size_of::<u32>() as u64;
        if bytes > self.ctx.device.limits().max_storage_buffer_binding_size {
            return Err("block state texture table exceeds GPU storage buffer limit".into());
        }
        let state_sprites = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("block-state-atlas-lookup"),
            size: bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.ctx
            .queue
            .write_buffer(&state_sprites, 0, bytemuck::cast_slice(&states));
        self.composite.atlas.state_sprite_indices = states;
        self.composite.atlas.state_cutout_mipped = cutout_mipped;
        self.composite.atlas.state_sprites = state_sprites;
        self.water_fluid_state_id = water_fluid_state_id;
        self.lava_fluid_state_id = lava_fluid_state_id;
        self.composite.env_bg = self
            .composite
            .atlas
            .bind_group(&self.ctx.device, &self.composite);
        self.atlas_epoch += 1;
        Ok(())
    }

    /// Register playback tables for the uploaded atlas and upload each
    /// animated sprite's frame at `tick`. Sprites with no table keep the
    /// static whole-sprite rect written at upload.
    ///
    /// `atlas`/`mips` are the same images `upload_block_atlas` installed:
    /// each animated sprite's own pixels are copied out of them once
    /// (vanilla `SpriteContents.byMipLevel`), which is what lets every later
    /// tick re-upload a frame without the whole atlas staying
    /// RAM-resident. Call again after `upload_block_atlas` — a new atlas
    /// resets the table. Returns the number of sprites that animate.
    pub fn set_atlas_animations(
        &mut self,
        animations: &BTreeMap<String, SpriteAnimation>,
        atlas: &PackedAtlas,
        mips: &[AtlasMip],
        tick: u64,
    ) -> usize {
        let mut animated = Vec::new();
        for (name, animation) in animations {
            let Some(index) = sprite_index_of(&self.composite.atlas.sprite_indices, name) else {
                continue;
            };
            // The table was resolved against the layer's decoded image. If a
            // higher-priority layer packed a different PNG under the same
            // name the cell geometry no longer addresses this sprite, so
            // leave it static instead of sampling a wrong window.
            let Some(source) = extract_sprite_levels(atlas, mips, name) else {
                continue;
            };
            if source.width != animation.sprite_width()
                || source.height != animation.sprite_height()
            {
                continue;
            }
            let tile = self.composite.atlas.tiles[index as usize];
            // One frame cell, not the whole sheet: the pixels below it are
            // about to be replaced by the active frame.
            let window = animation.uploaded_window(&tile);
            self.ctx.queue.write_buffer(
                &self.composite.atlas.rects,
                u64::from(index) * ATLAS_SPRITE_FRAME_BYTES,
                bytemuck::cast_slice(&[window, [0.0; 4]]),
            );
            animated.push(AnimatedSprite {
                index,
                animation: animation.clone(),
                source,
                uploaded: None,
            });
        }
        animated.sort_by_key(|entry| entry.index);
        self.composite.atlas.animated = animated;
        self.composite.atlas.anim_tick = Some(tick);
        self.upload_animated_frames(tick);
        self.composite.atlas.animated.len()
    }

    /// Advance every registered animation to `tick`: for each sprite whose
    /// [`SpriteAnimation::upload_key_at`] key changed, re-upload the active
    /// frame's pixels into the atlas at every mip level, exactly like
    /// vanilla `SpriteContents.upload`. Costs one compare per sprite while
    /// `tick` repeats the value already uploaded, so calling at render rate
    /// is free when the animation clock has not advanced.
    pub fn tick_atlas_animations(&mut self, tick: u64) {
        // `LightTexture.tick`: one flicker step per client tick. It rides
        // this hook because it is the renderer's only 20 Hz clock advance,
        // and it must run whether or not the atlas has animated sprites.
        if self.block_flicker_tick != Some(tick) {
            self.block_flicker_tick = Some(tick);
            self.block_flicker = crate::lightmap::block_flicker_step(self.block_flicker, tick);
        }
        if self.composite.atlas.anim_tick == Some(tick) {
            return;
        }
        self.composite.atlas.anim_tick = Some(tick);
        self.upload_animated_frames(tick);
    }

    /// Writes each animated sprite's `tick` frame into the atlas texture,
    /// skipping sprites whose upload key has not moved.
    ///
    /// Each mip level gets its own sub-rect copy (`(x >> L, y >> L, w >> L,
    /// h >> L)`), so distant animated faces average the *current* frame
    /// instead of a stale sheet. `interpolate: true` tables blend the current
    /// and next cells here, in pixels — vanilla
    /// `InterpolationData.uploadInterpolatedFrame` — which is why the
    /// `atlas_rects` aux can stay zeroed for animated sprites.
    fn upload_animated_frames(&mut self, tick: u64) {
        let atlas = &mut self.composite.atlas;
        if atlas.animated.is_empty() {
            return;
        }
        let mip_levels = atlas.texture.mip_level_count().saturating_sub(1);
        let mut blended = Vec::new();
        for entry in &mut atlas.animated {
            let key = entry.animation.upload_key_at(tick);
            if entry.uploaded == Some(key) {
                continue;
            }
            let origin = (entry.source.x, entry.source.y);
            let current = entry
                .animation
                .frame_upload_rects(origin, key.0, mip_levels);
            // A quantised zero weight is vanilla's "no interpolation this
            // tick" case (frame boundary), so the second fetch is skipped.
            let next = (key.2 > 0).then(|| {
                entry
                    .animation
                    .frame_upload_rects(origin, key.1, mip_levels)
            });
            for (level_index, rect) in current.iter().enumerate() {
                let Some(pixels) = entry.source.frame_pixels(rect) else {
                    continue;
                };
                let data = match next
                    .as_ref()
                    .and_then(|rects| rects.get(level_index))
                    .and_then(|rect| entry.source.frame_pixels(rect))
                {
                    Some(next_pixels) => {
                        blend_frame_pixels(
                            &pixels,
                            &next_pixels,
                            key.2 as f32 / 256.0,
                            &mut blended,
                        );
                        blended.as_slice()
                    }
                    None => pixels.as_slice(),
                };
                write_rgba8_subresource(
                    &self.ctx.queue,
                    wgpu::TexelCopyTextureInfo {
                        texture: &atlas.texture,
                        mip_level: rect.level,
                        origin: wgpu::Origin3d {
                            x: rect.dst_x,
                            y: rect.dst_y,
                            z: 0,
                        },
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::Extent3d {
                        width: rect.width,
                        height: rect.height,
                        depth_or_array_layers: 1,
                    },
                    data,
                );
            }
            entry.uploaded = Some(key);
        }
    }

    /// Upload the player's entity and block-entity texture atlas.
    pub fn upload_entity_texture_atlas(
        &mut self,
        atlas: &crate::vanilla_jar::VanillaEntityTextureAtlas,
    ) {
        if decoded_texture_is_valid(&self.ctx, atlas.width, atlas.height, &atlas.rgba) {
            self.entity_atlas_texture = upload_color_texture(
                &self.ctx,
                "entity-texture-atlas",
                atlas.width,
                atlas.height,
                &atlas.rgba,
            );
            self.entity_env_bg = visual_env_bind_group(
                &self.ctx.device,
                &self.composite,
                &self.entity_atlas_texture,
            );
            // The additive emissive lane samples the same atlas the lit
            // overlay stream used to, so a re-upload must rebind it too —
            // and the fx pass's lit beam/shell lanes sample it as well.
            self.entity_overlay_pass
                .set_entity_atlas(&self.ctx.device, &self.entity_atlas_texture);
            self.entity_fx_pass
                .set_entity_atlas(&self.ctx.device, &self.entity_atlas_texture);
            // The inventory paper doll resolves the player's skin, armor
            // sheets and trim sprites in this atlas, so its binding follows
            // every upload exactly like the two lanes above.
            self.inventory_paper_doll
                .set_entity_atlas(&self.ctx.device, &self.entity_atlas_texture);
        }
    }

    /// The uploaded particle atlas, for callers that expand their own
    /// textured billboards.
    pub fn particle_atlas(&self) -> Option<&VanillaParticleTextureAtlas> {
        self.particle_atlas_frames.as_ref()
    }

    /// The `.mcmeta` clock the block atlas pixels currently correspond to.
    /// Whole-sheet consumers (particles, GUI) resolve their frame window at
    /// this tick so they agree with the pixels
    /// [`Self::tick_atlas_animations`] uploaded.
    pub fn atlas_animation_tick(&self) -> u64 {
        self.composite.atlas.anim_tick.unwrap_or(0)
    }

    /// Upload the player's animated particle texture atlas.
    pub fn upload_particle_texture_atlas(&mut self, atlas: &VanillaParticleTextureAtlas) {
        if decoded_texture_is_valid(&self.ctx, atlas.width, atlas.height, &atlas.rgba) {
            self.particle_atlas_texture = upload_color_texture(
                &self.ctx,
                "particle-texture-atlas",
                atlas.width,
                atlas.height,
                &atlas.rgba,
            );
            self.particle_env_bg = visual_env_bind_group(
                &self.ctx.device,
                &self.composite,
                &self.particle_atlas_texture,
            );
            // The upload API borrows the asset bundle. Keep its frame lookup
            // independently of that bundle and let the GPU own the pixels.
            let mut frames = atlas.clone();
            frames.rgba = Vec::new();
            self.particle_atlas_frames = Some(frames);
        }
    }

    /// Upload all ten destroy-stage crack images and retain them for the
    /// translucent block-break overlay path.
    pub fn upload_destroy_stage_textures(&mut self, assets: &VanillaWorldAssets) {
        self.crack_overlay_pass
            .upload_destroy_stages(&self.ctx.device, &self.ctx.queue, assets);
        self.destroy_stage_textures.clear();
        self.destroy_stage_textures
            .reserve(assets.destroy_stages.len());
        for image in &assets.destroy_stages {
            if decoded_texture_is_valid(&self.ctx, image.width, image.height, &image.rgba) {
                self.destroy_stage_textures.push(upload_data_texture(
                    &self.ctx,
                    "destroy-stage-texture",
                    image.width,
                    image.height,
                    &image.rgba,
                ));
            } else {
                self.destroy_stage_textures.push(upload_data_texture(
                    &self.ctx,
                    "destroy-stage-transparent-fallback",
                    1,
                    1,
                    &[0; 4],
                ));
            }
        }
    }

    /// Upload the environment and full-screen overlay images. Missing
    /// categories keep their existing neutral/fallback GPU resources.
    pub fn upload_world_env_assets(&mut self, assets: &VanillaWorldAssets) {
        self.world_env_textures.clear();
        for key in VanillaEnvTexture::ALL {
            if let Some(image) = assets.env_textures.get(&key) {
                if decoded_texture_is_valid(&self.ctx, image.width, image.height, &image.rgba) {
                    self.world_env_textures.insert(
                        key,
                        upload_world_image(&self.ctx, "world-environment-texture", image),
                    );
                }
            }
        }
        self.world_overlay_textures.clear();
        for key in VanillaMiscOverlay::ALL {
            if let Some(image) = assets.misc_overlays.get(&key) {
                if decoded_texture_is_valid(&self.ctx, image.width, image.height, &image.rgba) {
                    self.world_overlay_textures.insert(
                        key,
                        upload_world_image(&self.ctx, "world-screen-overlay-texture", image),
                    );
                }
            }
        }
        // `misc/forcefield.png` is the world-border wall sheet: the 3-D border
        // lane samples it directly, so its view is created once here instead of
        // every frame a border is in range.
        self.forcefield_view = self
            .world_overlay_textures
            .get(&VanillaMiscOverlay::Forcefield)
            .map(|texture| texture.create_view(&wgpu::TextureViewDescriptor::default()));
        self.celestial_weather_pass = TexturedCelestialWeatherPass::new(
            &self.ctx.device,
            &self.ctx.queue,
            self.target_format,
            assets,
            self.ctx.pipeline_cache(),
        );
        self.textured_overlay_pass = TexturedGameplayOverlayPass::new(
            &self.ctx.device,
            &self.ctx.queue,
            self.target_format,
            assets,
            self.ctx.pipeline_cache(),
        );
        if let Some(glint) = assets
            .misc_overlays
            .get(&VanillaMiscOverlay::EnchantedGlintItem)
        {
            self.viewmodel_pass.upload_glint_texture(
                &self.ctx.device,
                &self.ctx.queue,
                glint.width,
                glint.height,
                &glint.rgba,
            );
            if let Some(pass) = &mut self.offhand_viewmodel_pass {
                pass.use_glint_from(&self.ctx.device, &self.viewmodel_pass);
            }
        }
        // `ARMOR_ENTITY_GLINT` samples the entity glint sheet standalone (it
        // is opaque, so it never joins the entity atlas). The lane keeps its
        // fallback binding and paints nothing until this upload lands.
        if let Some(glint) = assets
            .misc_overlays
            .get(&VanillaMiscOverlay::EnchantedGlintEntity)
        {
            self.entity_overlay_pass.upload_glint_texture(
                &self.ctx.device,
                &self.ctx.queue,
                glint.width,
                glint.height,
                &glint.rgba,
            );
        }
        self.upload_destroy_stage_textures(assets);
    }

    /// Upload `misc/shadow.png` for `RenderType.ENTITY_SHADOW`.
    ///
    /// The lane binds the sheet standalone (it carries
    /// `{"texture": {"clamp": true}}` and is never atlased), so this is the one
    /// upload that arms it. Until it lands the lane paints
    /// [`crate::vanilla_world_assets::procedural_entity_shadow_texture`]'s
    /// radial disc, and
    /// [`crate::entity_overlay_pass::EntityOverlayPass::shadow_texture_resident`]
    /// reports which of the two is on screen. A catalogue entry the jar or pack
    /// never supplied leaves the fallback in place rather than emptying the
    /// lane.
    pub fn set_entity_shadow_texture(&mut self, assets: &VanillaWorldAssets) {
        let Some(shadow) = assets.misc_overlays.get(&VanillaMiscOverlay::EntityShadow) else {
            return;
        };
        self.entity_overlay_pass.set_entity_shadow_texture(
            &self.ctx.device,
            &self.ctx.queue,
            shadow.width,
            shadow.height,
            &shadow.rgba,
        );
    }

    /// Number of resident visual asset textures, useful for F3 diagnostics.
    pub fn visual_texture_count(&self) -> usize {
        let _fallback_atlases = (
            self.entity_atlas_texture.size(),
            self.particle_atlas_texture.size(),
        );
        2 + self.destroy_stage_textures.len()
            + self.world_env_textures.len()
            + self.world_overlay_textures.len()
    }
}
