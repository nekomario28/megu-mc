// SPDX-License-Identifier: LGPL-3.0-or-later
//! Frame loop: advance/render ordering, live scene sync, staging hand-off and per-frame settings.

use super::*;

/// Immediate-neighbourhood dirty sections that may be staged in one frame.
/// A spawn burst or fast flight can mark the entire ±2-chunk column stack;
/// cap the urgent slots themselves so they cannot bypass the frame budget.
const MAX_URGENT_SECTIONS_PER_FRAME: usize = 48;

impl GpuApp {
    /// Rebuild the live entity + block-entity draw set: articulated rig
    /// meshes keyed by entity id + pose fingerprint (rebuilt only when
    /// the spec or pose actually changes), plus one canonical template
    /// per BER family placed at each tracked block-entity position.
    /// Throttled by the caller to the 20 Hz server cadence; an empty
    /// world costs only the two map scans and clears a stale upload
    /// exactly once.
    ///
    /// `eye`/`planes` are the frame's camera position and six frustum
    /// planes: entities go through vanilla's `EntityRenderDispatcher`
    /// predicate first (see [`entity_passes_render_gate`]) so the gate also
    /// keeps off-screen rigs out of the mesh cache, not just out of the
    /// draw list.
    ///
    /// `glint_enabled` is the video `enchantment_glint` opt-out: it removes the
    /// additive armor foil from the staged set, never the emissive eye layers
    /// (those are not glint).
    ///
    /// `entity_shadows` is the video `Entity Shadows` toggle
    /// (`Options.entityShadows`): vanilla's `renderShadow` block scan stages
    /// for every preset that is not `MeguNatural`, which keeps its invented
    /// contact shadows instead.
    #[allow(clippy::too_many_arguments)]
    fn refresh_live_entity_and_ber(
        live: &LiveSession,
        cache: &mut LiveEntityRenderCache,
        renderer: &mut GpuRenderer,
        visual: &VisualStyleSettings,
        appearance: Option<&RuntimeEntityAppearanceAtlas>,
        player_skins: Option<&crate::player_skins::PlayerSkinCache>,
        glint_enabled: bool,
        entity_shadows: bool,
        entity_distance_scaling: f64,
        eye: [f64; 3],
        planes: &[[f32; 4]],
        camera_basis: [[f32; 3]; 2],
        camera_detached: bool,
        dt: f32,
    ) {
        let local_render_eid = live.local_player_render_eid();
        cache.entity_meshes.retain(|eid, _| {
            live.entity_rig(*eid).is_some()
                || live.world.entities.contains_key(eid)
                || Some(*eid) == local_render_eid
        });
        cache.entity_visuals.retain(|eid, _| {
            live.world.entities.contains_key(eid) || Some(*eid) == local_render_eid
        });
        cache.entity_interpolation.retain(|eid, _| {
            live.world.entities.contains_key(eid) || Some(*eid) == local_render_eid
        });
        cache
            .dynamic_ber_meshes
            .retain(|pos, _| live.world.block_entities.contains_key(pos));
        cache
            .ber_animation_easing
            .retain(|pos, _| live.world.block_entities.contains_key(pos));
        cache
            .ber_vanilla_animations
            .retain(|pos, _| live.world.block_entities.contains_key(pos));
        // Pass 1 mutates the caches (new/pose-changed meshes only); pass
        // 2 then borrows them immutably to assemble the draw list — the
        // renderer consumes `&ExtrudedMesh` refs so no mesh is cloned.
        //
        // The four staging buffers below live on the cache to be reused: a
        // refresh runs at 20 Hz and a busy world stages hundreds of refs, so
        // reallocating them every refresh is pure churn. `take` hands them to
        // this call's locals (the staging helpers borrow `cache` mutably
        // alongside them) and they go back — cleared — at the end.
        let mut entity_refs: Vec<LiveEntityRef> = std::mem::take(&mut cache.entity_refs);
        entity_refs.clear();
        // Vanilla keeps the vehicle the local player rides drawn even when
        // its box misses the frustum (`hasIndirectPassenger`).
        let ridden = live.riding_vehicle_id();
        for (eid, spec, pos, tracked) in live.entity_render_entries() {
            if !entity_passes_camera_gate(live, eid, camera_detached) {
                continue;
            }
            if Some(eid) != ridden
                && !entity_passes_scaled_render_gate(
                    eye,
                    pos,
                    spec.width,
                    spec.height,
                    planes,
                    entity_distance_scaling,
                )
            {
                continue;
            }
            stage_live_entity(
                live,
                cache,
                &mut entity_refs,
                appearance,
                player_skins,
                eid,
                spec,
                pos,
                tracked,
                camera_basis,
                dt,
            );
        }
        // Never-invisible modded entities: `add_entity` classified only
        // ids inside the vanilla table, so a registry id outside it
        // (modded `> u16::MAX` or unmapped) owns no `entity_rigs` entry
        // and `entity_render_entries` skipped it above — resolve a
        // visible `GenericProxy` rig instead of dropping the entity.
        for (eid, spec, pos, tracked) in unrigged_entity_fallbacks(live) {
            if !entity_passes_camera_gate(live, eid, camera_detached) {
                continue;
            }
            if Some(eid) != ridden
                && !entity_passes_scaled_render_gate(
                    eye,
                    pos,
                    spec.width,
                    spec.height,
                    planes,
                    entity_distance_scaling,
                )
            {
                continue;
            }
            stage_live_entity(
                live,
                cache,
                &mut entity_refs,
                appearance,
                player_skins,
                eid,
                spec,
                pos,
                Some(tracked),
                camera_basis,
                dt,
            );
        }
        // Grounded contact shadows ride the same lit entity/BER list — each
        // quad samples world light at its centroid through the same
        // `sample_live_entity_light` closure the rigs use. The quads are a
        // Megu invention, so the `Megu Natural` style owns them — never the
        // vanilla `Entity Shadows` toggle that arms the sun/moon shadow map.
        // Only entities this refresh actually staged may ground a shadow.
        cache.staged_entity_ids.clear();
        cache.foil_entity_ids.clear();
        cache.held_item_meshes.clear();
        cache.translucent_shell_refs.clear();
        cache
            .staged_entity_ids
            .extend(entity_refs.iter().map(|(eid, ..)| *eid));
        // Vanilla glowing set, resolved against the draw set above: the
        // outline chain is armed only for an entity this pass actually
        // rendered, and an empty set means no outline work at all.
        live.glowing_entity_ids_into(
            cache.staged_entity_ids.iter().copied(),
            &mut cache.glowing_entity_ids,
        );
        stage_contact_shadow_quads(
            live,
            visual,
            &cache.staged_entity_ids,
            &mut cache.contact_shadow_quads,
        );
        // Vanilla's `EntityRenderDispatcher.renderShadow` (`gkh`) is the
        // stock entity shadow — the Video `Entity Shadows` toggle owns it on
        // every preset but `MeguNatural`, whose invented contact shadows
        // above are the style's own answer to the same slot.
        stage_vanilla_entity_shadow_quads(
            live,
            visual,
            entity_shadows,
            &cache.staged_entity_ids,
            eye,
            &mut cache.vanilla_shadow_quads,
        );
        let mut ber_refs: Vec<StaticBerRef> = std::mem::take(&mut cache.ber_refs);
        ber_refs.clear();
        let mut animated_ber_refs: Vec<AnimatedBerRef> =
            std::mem::take(&mut cache.animated_ber_refs);
        animated_ber_refs.clear();
        // Per-quad material tables live here for the refresh: a table is pushed
        // before any slice of it is borrowed, and `meshes` is assembled only
        // after every slot exists.
        let mut material_arena: Vec<Vec<crate::renderer::BerMaterialSlot>> =
            std::mem::take(&mut cache.material_arena);
        material_arena.clear();
        for (block_pos, be) in &live.world.block_entities {
            let be_visual = live.world.block_entity_visual_state(*block_pos);
            let be_snapshot = live.world.block_entity_visual_snapshot(*block_pos);
            let Some(kind) = classify_tracked_block_entity(be) else {
                continue;
            };
            if kind == VanillaBerExtendedKind::Chest && is_double_chest_left_partner(live, *block_pos) {
                continue;
            }
            let sign_hanging = kind == VanillaBerExtendedKind::Sign
                && tracked_be_id_tail(be).is_some_and(|id| id.contains("hanging_sign"));
            let be_uv =
                vanilla_ber_appearance_uv(appearance, kind, be_visual.as_ref(), sign_hanging);
            if let Some(visual) = be_visual {
                if let Some(state) = live_animated_ber_state(
                    live,
                    cache,
                    *block_pos,
                    be,
                    visual.clone(),
                    be_snapshot.as_ref(),
                ) {
                    let materials = vanilla_ber_material_slots(
                        appearance,
                        kind,
                        state,
                        Some(&visual),
                        sign_hanging,
                    )
                    .map(|slots| {
                        material_arena.push(slots);
                        material_arena.len() - 1
                    });
                    let sign_lines = match &visual {
                        megu_client::world::BlockEntityVisualState::Sign {
                            front_lines,
                            back_lines,
                            ..
                        } => Some((front_lines, back_lines)),
                        _ => None,
                    };
                    let text_hash = sign_lines
                        .map_or(0, |(front, back)| sign_text_content_hash(front, back));
                    let build_mesh = || {
                        if let (
                            Some((front, back)),
                            VanillaBerExtendedState::SignText {
                                wall,
                                hanging,
                                glowing,
                                facing_yaw,
                                dye,
                                ..
                            },
                        ) = (sign_lines, state)
                        {
                            let front_refs: [&str; 4] = std::array::from_fn(|i| front[i].as_str());
                            let back_refs: [&str; 4] = std::array::from_fn(|i| back[i].as_str());
                            build_sign_ber_mesh_with_glyphs(
                                wall,
                                hanging,
                                false,
                                glowing,
                                facing_yaw,
                                dye,
                                &front_refs,
                                &back_refs,
                            )
                        } else if let (
                            Some((front, back)),
                            VanillaBerExtendedState::HangingSign {
                                wall,
                                attached,
                                glowing,
                                facing_yaw,
                                dye,
                                ..
                            },
                        ) = (sign_lines, state)
                        {
                            let front_refs: [&str; 4] = std::array::from_fn(|i| front[i].as_str());
                            let back_refs: [&str; 4] = std::array::from_fn(|i| back[i].as_str());
                            build_sign_ber_mesh_with_glyphs(
                                wall,
                                true,
                                attached,
                                glowing,
                                facing_yaw,
                                dye,
                                &front_refs,
                                &back_refs,
                            )
                        } else {
                            build_extended_ber_mesh(state.kind(), state)
                        }
                    };
                    let mesh = cache
                        .dynamic_ber_meshes
                        .entry(*block_pos)
                        .or_insert_with(|| (state, text_hash, build_mesh()));
                    if mesh.0 != state || mesh.1 != text_hash {
                        *mesh = (state, text_hash, build_mesh());
                    }
                    animated_ber_refs.push((*block_pos, [1.0; 3], be_uv, materials));
                    continue;
                }
            }
            let default_state = default_extended_ber_state(kind);
            let materials =
                vanilla_ber_material_slots(appearance, kind, default_state, None, sign_hanging)
                    .map(|slots| {
                        material_arena.push(slots);
                        material_arena.len() - 1
                    });
            let slot = ber_kind_slot(kind);
            if cache.ber_meshes[slot].is_none() {
                cache.ber_meshes[slot] = Some(build_extended_ber_mesh(kind, default_state));
            }
            ber_refs.push((
                slot,
                [
                    block_pos[0] as f32,
                    block_pos[1] as f32,
                    block_pos[2] as f32,
                ],
                vanilla_ber_base_color_f32(kind),
                be_uv,
                materials,
            ));
        }
        let mut meshes: Vec<crate::renderer::TexturedEntityBerMesh<'_>> =
            Vec::with_capacity(entity_refs.len() + ber_refs.len() + animated_ber_refs.len());
        // Additive, lightmap-free entity overlays: `armorEntityGlint` foil on
        // the armor shells and the `eyes` layers the appearance facts flagged.
        // Neither may ride the lit stream above — the glint sheet is opaque
        // and both render types write additively without a light map.
        //
        // `RenderType.ENTITY_SHADOW` rides the same draw list on its own lane:
        // it is alpha-composited rather than additive, but it is equally
        // lightmap-free (vanilla feeds `getBrightness` into the vertex colour
        // itself) and equally untexturable by the lit stream, which has no
        // alpha lane — a shadow quad there was a solid dark square under every
        // mob instead of `misc/shadow.png`'s disc.
        let mut additive_overlays: Vec<crate::entity_overlay_pass::EntityAdditiveOverlay<'_>> =
            Vec::new();
        // `SlimeOuterLayer` (`gpa`) facts for the `entity_translucent` lit
        // lane — collected beside the loop because `cached`/`layers` hold
        // immutable borrows of `cache` for its whole body.
        let mut translucent_shell_refs: Vec<TranslucentShellRef> = Vec::new();
        for &(eid, origin, tint, light, overlay) in &entity_refs {
            if let Some(cached) = cache.entity_meshes.get(&eid) {
                let layers = cache.entity_visuals.get(&eid).map(|(_, layers)| layers);
                // `TropicalFishRenderer` dyes the whole model with the
                // variant's body `DyeColor`; multiply it into the same tint
                // slot the hurt flash uses so both still compose.
                let tint = layers
                    .and_then(|layers| layers.base_tint)
                    .map(|base| [base[0] * tint[0], base[1] * tint[1], base[2] * tint[2]])
                    .unwrap_or(tint);
                // One packed light for the model and for every lit layer over
                // it — Vanilla forwards the entity's single
                // `getPackedLightCoords` int to the model and each layer.
                meshes.push((
                    &cached.mesh,
                    origin,
                    tint,
                    layers.and_then(|layers| layers.base_uv),
                    Some(light),
                    None,
                ));
                if let Some(layers) = layers {
                    for overlay in crate::entity_overlay_pass::lit_overlays(layers) {
                        meshes.push((
                            lit_overlay_mesh(cached, overlay),
                            origin,
                            overlay.tint,
                            Some(overlay.uv),
                            Some(light),
                            None,
                        ));
                    }
                    // `gny`/`gog`: the charge texture scrolls at
                    // `(age * 0.01) % 1` on both axes where `age` is the
                    // creeper's own `tickCount + partial` — the
                    // interpolation sample's `first_seen` is the wire's
                    // closest stand-in (same clock the dropped-item spin
                    // uses), so each creeper's swirl phase follows its own
                    // spawn, not the session clock.
                    let swirl_age_ticks = cache
                        .entity_interpolation
                        .get(&eid)
                        .and_then(|sample| sample.first_seen)
                        .map_or(0.0, |first_seen| first_seen.elapsed().as_secs_f32() * 20.0);
                    let swirl_scroll = (swirl_age_ticks * 0.01).rem_euclid(1.0);
                    stage_additive_overlays(
                        layers,
                        cached,
                        origin,
                        glint_enabled,
                        swirl_scroll,
                        &mut additive_overlays,
                    );
                    // `gpa` re-renders the outer cube through
                    // `entity_translucent` with the entity's own packed
                    // light and the slime sheet's atlas window — the same
                    // facts the lit stream forwards to the inner model.
                    if !cached.translucent_shell.quads.is_empty() {
                        if let Some(uv) = layers.base_uv {
                            // The gel layer keeps the entity's own
                            // `ColorModulator` (its dye tint, white otherwise):
                            // the hurt overlay rides the vertex attribute on
                            // this lane, so the shell must not also carry the
                            // opaque lane's albedo projection.
                            let shell_tint = layers
                                .base_tint
                                .unwrap_or(NEUTRAL_ENTITY_TINT);
                            translucent_shell_refs.push((
                                eid,
                                origin,
                                shell_tint,
                                pack_vanilla_particle_light(light.0, light.1),
                                uv,
                                overlay,
                            ));
                        }
                    }
                }
                // `ItemEntityRenderer` on a foiled stack: the same item mesh is
                // drawn a second time through `RenderType.entityGlint`, once
                // per count layer — so each staged ref gets its own glint at its
                // own origin.
                if glint_enabled && cache.foil_entity_ids.contains(&eid) {
                    additive_overlays.push(crate::entity_overlay_pass::entity_glint_overlay(
                        &cached.mesh,
                        origin,
                    ));
                }
            }
        }
        cache.translucent_shell_refs = translucent_shell_refs;
        for (shadow_mesh, tint) in &cache.contact_shadow_quads {
            // `contact_shadow_quad_mesh` folded the shadow's alpha into an
            // achromatic albedo tint (`1 - a` on all three channels, since the
            // lit stream has no alpha lane). `RenderType.ENTITY_SHADOW` wants
            // the alpha itself: the quad's unit UVs span `misc/shadow.png`, so
            // the sheet supplies the radial shape and the strength scales it.
            let strength = 1.0 - (tint[0] + tint[1] + tint[2]) / 3.0;
            additive_overlays.push(crate::entity_overlay_pass::entity_shadow_overlay(
                shadow_mesh,
                [0.0, 0.0, 0.0, strength],
            ));
        }
        for (shadow_mesh, _) in &cache.vanilla_shadow_quads {
            // `renderShadowPart`'s cell darkness rides each quad's packed-RGB
            // `tint_index` word, which the shadow lane decodes per quad; the
            // mesh-level strength stays at full and the sheet shapes the rest.
            additive_overlays.push(crate::entity_overlay_pass::entity_shadow_overlay(
                shadow_mesh,
                [0.0, 0.0, 0.0, 1.0],
            ));
        }
        for (held_mesh, tint, light) in &cache.held_item_meshes {
            // World-space quads — the entity yaw and hand offset are baked
            // into the vertex positions, so the staging origin stays zero
            // and the entity's packed light rides the lit-mesh lane.
            meshes.push((held_mesh, [0.0, 0.0, 0.0], *tint, None, Some(*light), None));
        }
        for &(slot, origin, tint, uv, materials) in &ber_refs {
            if let Some(mesh) = cache.ber_meshes[slot].as_ref() {
                let materials = materials.map(|index| material_arena[index].as_slice());
                meshes.push((mesh, origin, tint, uv, None, materials));
            }
        }
        for &(pos, tint, uv, materials) in &animated_ber_refs {
            if let Some((_, _, mesh)) = cache.dynamic_ber_meshes.get(&pos) {
                let materials = materials.map(|index| material_arena[index].as_slice());
                meshes.push((
                    mesh,
                    [pos[0] as f32, pos[1] as f32, pos[2] as f32],
                    tint,
                    uv,
                    None,
                    materials,
                ));
            }
        }
        renderer.set_entity_additive_overlays(&additive_overlays);
        if meshes.is_empty() {
            if cache.staged {
                renderer.set_entity_and_ber_meshes_textured(Vec::new(), |x, y, z| {
                    sample_live_entity_light(live, x, y, z)
                });
                cache.staged = false;
            }
        } else {
            cache.staged = true;
            renderer.set_entity_and_ber_meshes_textured(meshes, |x, y, z| {
                sample_live_entity_light(live, x, y, z)
            });
        }
        // Hand the staging scratch back, cleared, so the next refresh reuses
        // these buffers. Every row above is consumed by now, so `meshes`
        // (which borrows slices of `material_arena`) no longer holds them.
        cache.entity_refs = entity_refs;
        cache.ber_refs = ber_refs;
        cache.animated_ber_refs = animated_ber_refs;
        cache.material_arena = material_arena;
    }

    /// Expand every live particle system (tactile sim, nature ambience,
    /// VFX1 particles, the session's vanilla packet-particle store) into
    /// camera-facing [`VanillaParticleQuad`]s in `scratch`, then stage them
    /// via [`GpuRenderer::set_particle_billboards`]. All systems empty ⇒ the
    /// ring is cleared exactly once and subsequent frames cost a few
    /// `is_empty` checks — zero wasted CPU when particles are off.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::window) fn stage_live_particles(
        live: &LiveSession,
        frame: &VfxFrameOutput,
        camera: &Camera,
        scratch: &mut Vec<VanillaParticleQuad>,
        staged: &mut bool,
        renderer: &mut GpuRenderer,
        ambient: &AmbientVfxDirector,
        aux_quads: &[VanillaParticleQuad],
    ) {
        scratch.clear();
        let (right, up) =
            VanillaParticleWorld::billboard_axes(camera.right_vector(), camera.up_vector());
        for particle in live.tactile_sim().particles() {
            push_tactile_particle(scratch, particle, right, up);
        }
        for particle in live.nature_ambience.particles() {
            push_nature_particle(scratch, particle, right, up);
        }
        for particle in ambient.particles() {
            push_ambient_vfx_particle(scratch, particle, right, up);
        }
        for particle in &frame.particles {
            push_vfx_particle(scratch, particle, right, up, camera.forward_vector());
        }
        // Packet particles sample their own sprite from the particle atlas,
        // so they stage through the textured expansion instead of the
        // whole-sheet basis the procedural `push_*` helpers use.
        let vanilla_base = scratch.len();
        stage_vanilla_particle_billboards(
            renderer.particle_atlas(),
            &live.vanilla_particles,
            camera.right_vector(),
            camera.up_vector(),
            live.atlas_anim_tick(),
            scratch,
        );
        // Vanilla `TerrainParticle.getLightColor`: block debris dims under
        // the world's own light instead of rendering fullbright.
        tint_terrain_particle_quads_with_world_light(
            live,
            &live.vanilla_particles,
            scratch,
            vanilla_base,
        );
        // Lightning bolts and end-crystal beams were expanded into particle
        // billboards by `stage_live_entity_aux_quads` this frame.
        scratch.extend_from_slice(aux_quads);
        if scratch.is_empty() {
            if *staged {
                renderer.set_particle_billboards(&[]);
                *staged = false;
            }
            return;
        }
        *staged = true;
        renderer.set_particle_billboards(scratch);
    }

    /// Use the same camera for rendering and mesh-priority culling.
    fn frustum_planes_for(
        camera: &Camera,
        size: Option<PhysicalSize<u32>>,
    ) -> Option<[[f32; 4]; 6]> {
        let size = size?;
        let aspect = size.width.max(1) as f32 / size.height.max(1) as f32;
        Some(crate::renderer::frustum_planes_from_view_proj(
            &camera.view_projection(aspect),
        ))
    }

    pub(in crate::window) fn poll_live_in_background(&mut self) {
        let camera = self.session_view_camera();
        let planes = Self::frustum_planes_for(&camera, self.active.as_ref().map(|a| a.size));
        if let Some(live) = &mut self.live {
            live.poll(camera.position, planes.as_ref().map_or(&[][..], |p| &p[..]));
        }
        // A throttled background frame still hears: the relay's inbound drain
        // and the audio runtime's mix are independent of the render loop, so
        // the lane keeps pumping at the background cadence instead of going
        // silent whenever the window is unfocused.
        self.tick_proximity_voice();
        self.update_spectator_view(0.05);
        self.sync_disconnected_screen();
    }

    pub(in crate::window) fn render_frame(&mut self) {
        let frame_begin = Instant::now();
        self.frame_start = frame_begin;
        let dt = frame_begin.duration_since(self.last_frame).as_secs_f32();
        self.last_frame = frame_begin;

        let trace_phases = super::gpu::perf_csv_path().is_some();
        let (rain_level, rain_wetness) = self.advance_frame(dt);
        let t_adv = trace_phases.then(Instant::now);
        let Some(viewport) = self.render_viewport() else {
            return;
        };
        let elapsed_secs = frame_begin
            .saturating_duration_since(self.ui_anim_epoch)
            .as_secs_f32();
        // `§k`: vanilla re-draws every obfuscated glyph with a fresh
        // `FontSet.getRandomGlyph` pick each frame, so the host publishes a
        // per-frame seed on the same animation clock the UI uses. Without it
        // the picker stays at its default seed and obfuscated text is frozen.
        megu_ui::draw::set_obfuscation_seed((elapsed_secs * 1000.0) as u64);

        self.update_scene_settings(elapsed_secs);
        self.sync_live_scene(rain_level, elapsed_secs);
        let t_sync = trace_phases.then(Instant::now);
        // The session's adaptive budgets consume the last completed frame's
        // WORK time — this frame's own work is only known after submit.
        let live_hud_metadata = self.sync_live_hud(dt, self.last_frame_work.as_secs_f32());
        let goggles_draw = self.build_block_inspector_overlay(viewport);
        // The frame camera is resolved before the live assets stage: the
        // entity/BER cull is vanilla's per-entity predicate against this
        // frame's frustum, so it needs the camera the frame will draw with,
        // not last frame's.
        let (render_camera, render_eye_f64) = self.prepare_frame_camera();
        self.stage_live_scene_assets(frame_begin, dt, &render_camera, viewport);
        let t_stage = trace_phases.then(Instant::now);

        self.sync_frame_hud();
        self.sync_entity_nametags(viewport, &render_camera);
        self.sync_held_map_overlay(viewport);
        let font_revision = crate::vanilla_font::font_revision();
        let screen_rebuilt = self.build_frame_ui(
            viewport,
            font_revision,
            live_hud_metadata.as_ref(),
            goggles_draw,
        );
        let mod_overlay_rebuilt = self.refresh_mod_overlay(viewport, font_revision);
        self.upload_retained_ui(viewport, font_revision, screen_rebuilt, mod_overlay_rebuilt);
        // The panel's preview well is published to the renderer *after*
        // `build_frame_ui`, which is where the creative screen re-reads this
        // frame's viewport and pointer: the doll therefore frames the same well
        // the panel is about to paint, never last frame's.
        self.sync_inventory_paper_doll(viewport);
        if let (Some(t_adv), Some(t_sync), Some(t_stage)) = (t_adv, t_sync, t_stage) {
            let t_ui = Instant::now();
            self.frame_phase_us = [
                t_adv.duration_since(frame_begin).as_micros() as u32,
                t_sync.duration_since(t_adv).as_micros() as u32,
                t_stage.duration_since(t_sync).as_micros() as u32,
                t_ui.duration_since(t_stage).as_micros() as u32,
                0,
            ];
        }

        self.submit_surface_frame(viewport, &render_camera, render_eye_f64, rain_wetness);
        // A post stage that failed on this frame (HDR, glowing outline, menu
        // blur) recorded its reason on the renderer; draining here publishes it
        // while the frame that refused it is still on screen.
        self.surface_renderer_notice();
        self.observe_frame_budget(frame_begin);
    }

    fn advance_frame(&mut self, dt: f32) -> (f32, f32) {
        if self.vanilla_runtime_assets.is_none() {
            self.load_gui_sprite_atlas();
        }
        self.refresh_player_skin_requests();

        // JIT late-latch: mouse deltas that arrived while the loop slept
        // apply once, right here at the top of the frame, so the camera
        // pose read below is the freshest input the OS delivered.
        let (mdx, mdy) = std::mem::take(&mut self.pending_mouse_delta);
        if (mdx != 0.0 || mdy != 0.0) && !self.has_gameplay_modal() {
            self.camera_controller.apply_mouse_look(
                &mut self.camera,
                mdx,
                mouse_pitch_delta(mdy, self.ui.settings.mouse_invert_y),
            );
        }

        let gameplay_modal_open = self.has_gameplay_modal();
        // Camera effects first: `poll_live_frame` derives the render camera
        // (FOV environment and `bobHurt` tilt ride it) before the movement
        // step below ticks the smoothing.
        self.advance_camera_effects(dt, gameplay_modal_open);
        let seamless_portal_frames = self.poll_live_frame(dt, gameplay_modal_open);
        self.update_spectator_view(dt);
        self.activate_pending_credits();
        // The credits painter lays its lines out in GUI units, so the
        // end-of-scroll test takes the same gui-scaled height; the framebuffer
        // height would end the scroll `guiScale` lines too late.
        let credits_height = self
            .active
            .as_ref()
            .and_then(|surface| {
                let (w, h) = (surface.size.width, surface.size.height);
                GuiSpace::from_physical(w as f32, h as f32, self.ui.effective_scale(h))
                    .map(|space| space.logical_size().1)
            })
            .unwrap_or(600);
        self.tick_end_credits_screen(dt, credits_height, self.keys.up);
        if self.credits_screen.is_none() {
            self.service_end_credits_ack();
        }
        // Live OOM guard (`ram_budget_mib`): ~2 Hz host-RAM resample that
        // sheds distant chunk columns early when the OS runs low — runs
        // even while occluded so a minimized client still protects
        // itself, and never pre-allocates anything.
        self.poll_host_ram_guard(dt * 1000.0);
        // Clear `portal_world` on dimension change *before* draining/applying
        // this frame's MSP1 payloads so newly synced `RegisterGate` packets
        // arriving on frame 1 are never wiped out afterward during render.
        if let Some(live) = self.live.as_ref() {
            let dim = live.world.dimension.name.as_str();
            if self.portal_world_dim.as_deref() != Some(dim) {
                self.portal_world.clear();
                self.portal_world_dim = Some(dim.to_string());
                self.portal_prev_eye = None;
            }
        }
        // Forward this frame's drained MSP1 payloads into the seamless
        // dimension-transfer state machine so live server prefetch hints
        // and commit transfers drive the zero-loading-screen crossfade.
        for bytes in seamless_portal_frames {
            self.apply_seamless_portal_channel(SEAMLESS_PORTAL_CHANNEL, &bytes);
        }
        // One-way End arrival: the settle and the rift armed above (this
        // frame's crossing, or this frame's `CommitTransfer`) advance on the
        // same frame delta, and each is dropped the frame it finishes. While
        // the module is off this clears both, so nothing survives an opt-out.
        self.advance_seamless_one_way_effects(dt);
        let rain_level = self.live.as_ref().map_or(0.0, |live| live.world.rain_level);
        let rain_wetness = self.rain_wetness.update(rain_level, dt);
        self.sync_disconnected_screen();
        self.sync_death_screen();
        self.sync_container_screen();
        self.sync_chat_completion_state(dt);
        self.sync_sign_editor();
        self.sync_open_book_events();
        // Opt-in QoL seams, each inert on a vanilla configuration: the Tier-2
        // mod GUI batch (nothing while no mod published one), the bounded
        // auto-reconnect countdown (disarmed while the toggle is off), the
        // toast TTL (no queue while toasts are off) and the inventory helpers
        // (no click while both gates are off).
        self.sync_gui_bridge_batch();
        self.tick_auto_reconnect(dt);
        self.tick_toasts(dt);
        self.run_inventory_helpers();

        self.advance_frame_movement(dt, gameplay_modal_open);
        // Interaction ticks run after the physics/look update so the
        // mining target is picked against the exact `RenderFramePose` this
        // frame renders with.
        self.tick_live_interactions(dt, gameplay_modal_open);
        self.sync_recipe_browser_side_state();
        // The book's craftable-only filter reads the inventory mirror that call
        // just refreshed, so the screen sync runs after it.
        self.sync_recipe_book_screen();
        (rain_level, rain_wetness)
    }

    /// Left/right held-button gameplay ticks against the frame pose. Runs
    /// after [`Self::advance_frame_movement`], so the crosshair pick and the
    /// rendered camera share one eye origin and look vector.
    pub(in crate::window) fn tick_live_interactions(&mut self, dt: f32, gameplay_modal_open: bool) {
        let gameplay_active = self.ui.screen == Screen::InGameHud && !gameplay_modal_open;
        if !gameplay_active {
            self.miss_time = 10_000;
        } else if !self.left_mouse_held {
            self.miss_time = 0;
        }
        if let Some(live) = &mut self.live {
            if gameplay_active {
                if self.left_mouse_held {
                    if self.miss_time == 0 && !live.is_using_item() {
                        let target = match live.crosshair_pick() {
                            Some(CrosshairPick::Block(hit)) => Some((hit.block_pos, hit.face as i8)),
                            _ => None,
                        };
                        live.tick_mining(dt, target);
                    }
                } else {
                    live.cancel_mining();
                }
                if self.right_mouse_held {
                    // Advances the use clock (eat/draw progress and the arm
                    // animation); the repeat cadence itself is the vanilla
                    // `rightClickDelay` gate below.
                    live.tick_item_use(dt);
                }
            } else {
                live.cancel_mining();
                live.release_item_use();
            }
        }
        self.advance_held_use_repeat(dt, gameplay_active);
    }

    fn poll_live_frame(&mut self, dt: f32, gameplay_modal_open: bool) -> Vec<Vec<u8>> {
        let camera = self.session_view_camera();
        let planes = Self::frustum_planes_for(&camera, self.active.as_ref().map(|a| a.size));
        if gameplay_modal_open {
            self.clear_gameplay_controls();
        }
        // Opt-in proximity voice runs before the session borrow below: its
        // lifecycle and pump own `self.voice_client`/`self.live` together, and
        // with the setting off it returns without touching either.
        self.tick_proximity_voice();

        let Some(live) = &mut self.live else {
            self.portal_prev_eye = None;
            return Vec::new();
        };
        live.poll(camera.position, planes.as_ref().map_or(&[][..], |p| &p[..]));
        if matches!(live.status, SessionStatus::Failed(_)) {
            return Vec::new();
        }
        if self.ui.screen == Screen::Statistics {
            let (rows, _) = super::ui_action::statistic_rows(live);
            self.ui.statistics.sync(rows);
        }
        // Vanilla `Screen.getBackgroundMusic`: the win/credits screen asks
        // `MusicManager` for `MUSIC_CREDITS`. The session owns the manager, so
        // the screen fact is published before the tick that consumes it — the
        // overlay opens and closes without a settings change.
        live.set_music_screen_hint(self.ui.end_credits.is_some());
        // A paused level is a stopped clock: hurt flash, status effects and
        // every other frame-clock overlay freeze with the arm swing.
        live.tick_gameplay_frame(if self.paused { 0.0 } else { dt });
        // Vanilla `Minecraft`'s `player == null` music branch: with no level
        // live — the title and connecting/loading screens — `MusicManager`
        // plays the menu track. A paused level keeps the level's own
        // situational music, which `tick_gameplay_frame` above already steps.
        if !matches!(live.status, SessionStatus::Playing) {
            live.tick_menu_music(dt);
        }
        // `megu:claims_v1` S2C messages: chunk batches and the GUI metadata.
        // The mirror lives on the host, not on the overlay, because the server
        // pushes deltas whether or not the player has the screen open.
        let claims_messages = live.drain_claims_s2c();
        if !claims_messages.is_empty() {
            let local_uuid = live.local_player_identity().0;
            let mut claims_changed = false;
            for message in &claims_messages {
                claims_changed |= self.claims_mirror.apply(message, &local_uuid);
            }
            if claims_changed {
                if let Some(claims) = self.ui.claims_ui.as_mut() {
                    self.claims_mirror.apply_to(claims);
                }
            }
        }
        // `megu:portal_seamless_v1` (`MSP1`) frames captured by the
        // session's custom-channel dispatch; applied below once the
        // `live` borrow ends.
        let seamless_portal_frames = live.drain_seamless_portal_frames();
        if let Some(pose) = live.camera_sync.take() {
            let eye_h = f64::from(live.eye_height());
            let eye = [pose.feet[0], pose.feet[1] + eye_h, pose.feet[2]];
            self.camera_eye_f64 = eye;
            self.camera.position = eye.map(|axis| axis as f32);
            self.camera_controller.set_pose_eye_precise(true);
            self.camera.yaw_deg = (pose.yaw + 180.0).rem_euclid(360.0);
            self.camera.pitch_deg =
                (-pose.pitch).clamp(-VANILLA_PITCH_LIMIT_DEG, VANILLA_PITCH_LIMIT_DEG);
        }
        // Phase-1 seamless transfer: the committed crossfade advances
        // on the monotonic frame delta (Instant — zero SystemTime),
        // and the state machine's "current" atmosphere stays pinned
        // to what the biome blender actually shows so the next
        // commit eases from real sky/fog colors, never stale defaults.
        self.seamless_portal.advance_ms(dt * 1000.0);
        let atmo = live.atmosphere_blender.current();
        self.seamless_portal
            .set_current_atmosphere(atmo.sky_horizon_rgb, atmo.fog_rgb);

        // Seamless gate walk-through: the eye delta since last frame is
        // tested against every gate registered for the live dimension.
        // A hit resolves through `PortalWorldView` — including the End
        // one-way removal — and lands in `last_crossing` for consumers.
        // The crossed gate's own spec comes back with it because a one-way
        // End crossing removes the gate as it resolves, and the closing rift
        // seals exactly that rectangle.
        {
            let eye = [
                f64::from(self.camera.position[0]),
                f64::from(self.camera.position[1]),
                f64::from(self.camera.position[2]),
            ];
            let crossing = match self.portal_prev_eye {
                Some(prev) if !self.portal_world.is_empty() => self
                    .portal_world
                    .detect_crossing_with_gate(live.world.dimension.name.as_str(), prev, eye),
                _ => None,
            };
            self.portal_prev_eye = Some(eye);
            if let Some((crossing, gate)) = crossing {
                if crossing.one_way {
                    // The transfer that lands the player on the platform
                    // arrives as its own `CommitTransfer`, which consumes this
                    // pending rectangle for the closing rift.
                    self.seamless_one_way_gate = Some(gate.clone());
                    self.arm_seamless_one_way_arrival(Some(gate));
                }
            }
        }

        seamless_portal_frames
    }

    pub(in crate::window) fn advance_frame_movement(&mut self, dt: f32, gameplay_modal_open: bool) {
        if self.live.is_none() && !self.paused {
            self.camera.apply_move(self.keys.move_input(), dt.min(0.1));
            self.camera_eye_f64 = self.camera.position.map(f64::from);
            self.camera_controller.set_pose_eye_precise(true);
        }
        // A paused level is a stopped clock: vanilla's `Minecraft.pauseGame`
        // stops the integrated server, so `LivingEntity.tick`, the physics
        // accumulator, `GameRenderer.tick` and the pose interpolation all stand
        // still. Nothing below may advance while `self.paused`, which is what
        // keeps the idle and menu-open camera from drifting or jittering.
        let dt = if self.paused { 0.0 } else { dt };
        let mut ticks_advanced = 0u32;
        if let Some(live) = &mut self.live {
            // Server `player_look_at` cinematics steer the actual camera
            // smoothly; the movement prediction below then inherits the new
            // yaw/pitch through the ordinary camera-control path.
            let pose_yaw = (self.camera.yaw_deg - 180.0).rem_euclid(360.0);
            let pose_pitch = -self.camera.pitch_deg;
            if let Some((yaw, pitch)) = live.poll_player_look_at(pose_yaw, pose_pitch, dt) {
                self.camera.yaw_deg = (yaw + 180.0).rem_euclid(360.0);
                self.camera.pitch_deg =
                    (-pitch).clamp(-VANILLA_PITCH_LIMIT_DEG, VANILLA_PITCH_LIMIT_DEG);
            }
            // This frame's look basis, after every camera/look update: the
            // physics step, the render camera, both crosshair raycasts, the
            // mining target, and the block outline all consume these values.
            let frame_yaw = (self.camera.yaw_deg - 180.0).rem_euclid(360.0);
            let frame_pitch = -self.camera.pitch_deg;
            let input = self.keys.move_input();
            // Dead players keep the death pose until the respawn teleport.
            let can_move = !gameplay_modal_open && !live.is_dead();
            if !live.is_dead() && live.game_mode != 3 {
                if let Some(movement) = live.step_local_player_physics(
                    dt,
                    if can_move { input.forward } else { 0.0 },
                    if can_move { input.strafe } else { 0.0 },
                    can_move && input.vertical > 0.0,
                    can_move && self.keys.down,
                    can_move && self.keys.sprint,
                    frame_yaw,
                    frame_pitch,
                ) {
                    ticks_advanced = movement.ticks_advanced;
                    // THE frame pose: interpolated feet + interpolated pose
                    // eye height + this frame's look basis.
                    let pose = RenderFramePose::new(
                        movement.pose.feet,
                        movement.eye_height,
                        movement.pose.yaw,
                        movement.pose.pitch,
                    );
                    self.camera_eye_f64 = pose.eye;
                    self.camera.position = pose.eye.map(|axis| axis as f32);
                    self.camera_controller.set_pose_eye_precise(true);
                    live.set_render_pose(pose);
                }
            } else {
                if can_move {
                    self.camera.apply_move(input, dt.min(0.1));
                    self.camera_eye_f64 = self.camera.position.map(f64::from);
                    self.camera_controller.set_pose_eye_precise(true);
                    live.send_movement(PlayerMovement {
                        pose: PlayerPose {
                            feet: [
                                self.camera.position[0] as f64,
                                (self.camera.position[1] - 1.62) as f64,
                                self.camera.position[2] as f64,
                            ],
                            yaw: frame_yaw,
                            pitch: frame_pitch,
                        },
                        strafe: if gameplay_modal_open {
                            0.0
                        } else {
                            input.strafe
                        },
                        forward: if gameplay_modal_open {
                            0.0
                        } else {
                            input.forward
                        },
                        jump: !gameplay_modal_open && input.vertical > 0.0,
                        sneak: !gameplay_modal_open && self.keys.down,
                    });
                }
                // Spectator/death: the camera itself is the eye, so the
                // same pose keeps the pick aligned with the view.
                let eye = self.camera.position;
                live.set_render_pose(RenderFramePose::new(
                    [
                        f64::from(eye[0]),
                        f64::from(eye[1]) - 1.62,
                        f64::from(eye[2]),
                    ],
                    1.62,
                    frame_yaw,
                    frame_pitch,
                ));
                // No physics step ran for this frame, so hand the entity-motion
                // and swing clocks back to `tick_gameplay_frame`.
                live.set_physics_clock_inactive();
            }
            self.ui.hud.hardcore = live.is_hardcore();
            if can_move {
                if let Some(vpos) = live.riding_vehicle_position() {
                    let yaw = (self.camera.yaw_deg - 180.0).rem_euclid(360.0);
                    let pitch = -self.camera.pitch_deg;
                    let delta = mount_move_delta(input, yaw, 6.0 * f64::from(dt.min(0.1)));
                    live.send_move_vehicle(
                        vpos[0] + delta[0],
                        vpos[1],
                        vpos[2] + delta[2],
                        yaw,
                        pitch,
                    );
                }
            }
            // 6-DOF subworld helm: while an SW6D snapshot binds the player
            // to a sub-world, the same movement keys steer it.
            let helm = live
                .player_subworld()
                .map(|id| subworld_helm_cmd(id, input, gameplay_modal_open));
            dispatch_subworld_helm(live, helm, &mut self.last_subworld_helm);
            if live.riding_vehicle_id().is_some() {
                // `move_vehicle` carries an absolute world pose. The
                // movement axes must never be sent in its XYZ fields.
                live.send_paddle_boat(
                    !gameplay_modal_open && self.keys.left,
                    !gameplay_modal_open && self.keys.right,
                );
            }
        }
        // `GameRenderer.tick` on the session's own 20 Hz clock. `self.paused`
        // already zeroed `dt`, so a paused level steps no tick here either and
        // both the smoothing and the `getFov(partialTick)` lerp hold exactly
        // where they were.
        //
        // `LocalPlayer.isSprinting()` — the gated sprint state, not the raw
        // key — is sampled *after* this frame's physics tick, which is what
        // `update_sprinting` just rewrote. Sampling it before the step cost a
        // whole tick of FOV lag on every sprint start and stop. A paused level
        // reports it as stopped because the state itself cannot advance.
        let sprinting = !self.paused && self.live.as_ref().is_some_and(|live| live.sprinting);
        match self
            .live
            .as_ref()
            .map(|live| (live.tick_phase(), ticks_advanced))
        {
            Some((tick_phase, ticks_advanced)) => {
                self.camera_controller.tick_on_session_clock(
                    dt,
                    tick_phase,
                    ticks_advanced,
                    sprinting,
                );
            }
            None => {
                self.camera_controller.tick(dt, sprinting);
            }
        }
    }

    fn render_viewport(&mut self) -> Option<[u32; 2]> {
        // Occluded (minimized / fully covered): zero GPU work. The live
        // session above still polls so the connection stays alive.
        if self.occluded && !occlusion_sleep_disabled() {
            return None;
        }

        // Zero extent means a minimized window (Windows reports `0x0`):
        // acquiring or presenting a zero-sized swapchain panics inside
        // DXGI `ResizeBuffers`/`vkCreateSwapchainKHR`, so the policy skips
        // all GPU work here — the live-session poll above stays alive.
        //
        // Re-read the live extent first so a restore whose `Resized` was
        // coalesced or swallowed by a compositor remap still recovers instead
        // of freezing on the collapsed size forever.
        let collapsed = self
            .active
            .as_ref()
            .is_some_and(|active| !extent_is_presentable(active.size));
        if collapsed {
            let size = self
                .active
                .as_ref()
                .map(|active| active.window.inner_size());
            if let Some(size) = size {
                self.reconfigure(size);
            }
        }

        let active = self.active.as_ref()?;
        if self.policy.skip_zero_extent_present && !extent_is_presentable(active.size) {
            return None;
        }

        Some([active.size.width.max(1), active.size.height.max(1)])
    }

    fn update_scene_settings(&mut self, elapsed_secs: f32) {
        let active = self
            .active
            .as_mut()
            .expect("visible frame has an active window");
        // Settings -> Video lighting toggles ride the shared shadow
        // uniform's `camera_forward.w` lane; refreshing every frame makes
        // each switch live on the same frame it flips.
        active.renderer.set_lighting_comfort_flags(
            self.ui.settings.video.comfort_exposure,
            self.ui.settings.video.indirect_light_bounce,
        );
        // `Options.accessibility.panorama_speed`: the title panorama's spin
        // rate read straight off the live options, so a slider drag is
        // visible on the next frame (`0.0` is vanilla's "does not spin").
        let (panorama_yaw, panorama_pitch) = vanilla_panorama_angles_with_speed(
            elapsed_secs,
            self.ui.settings.vanilla.panorama_scroll_speed as f32,
        );
        let panorama_active = if self.live.is_none() {
            menu_panorama_is_visible(self.ui.screen, active.renderer.has_title_panorama())
        } else {
            title_panorama_is_visible(self.ui.screen, active.renderer.has_title_panorama())
        };
        active.renderer.set_title_panorama_state(
            panorama_active,
            panorama_yaw,
            panorama_pitch,
            1.0,
        );
        self.ui.title_panorama_active = panorama_active;
        // SCR-BG-1 (`GameRenderer.processBlurEffect`): sync every frame so
        // entering Pause/Options enables menu blur immediately and returning to
        // `Screen::InGameHud` clears it on the exact same frame instead of
        // staying stuck blurred until the next `apply_settings()`.
        let (blur_active, blur_radius) = self.ui.menu_blur_state();
        active.renderer.set_menu_blur(blur_active, blur_radius);
    }

    fn sync_live_scene(&mut self, rain_level: f32, elapsed_secs: f32) {
        let (glint_speed, glint_strength) = self.glint_uniforms();
        let view_camera = self.session_view_camera();
        let Some(live) = &mut self.live else {
            // No session: never leave a stale first-person hand or LOD mesh on screen.
            if let Some(active) = self.active.as_mut() {
                active
                    .renderer
                    .set_first_person_viewmodel(FirstPersonViewmodel::default());
                active
                    .renderer
                    .set_offhand_viewmodel(FirstPersonViewmodel::default());
                if active.renderer.lod_index_count() > 0 {
                    active.renderer.stage_lod_mesh(&[], &[]);
                }
            }
            self.lod_last_camera_chunk = None;
            self.lod_full_detail_epoch_seen = 0;
            self.lod_column_meshes.clear();
            self.lod_mesh_pending = false;
            return;
        };
        let active = self
            .active
            .as_mut()
            .expect("visible frame has an active window");
        let camera_position = self.camera.position;
        active.renderer.set_player_position(camera_position);
        // Vanilla culls a destroy progress by its own camera-to-block
        // distance each frame, so the target set is rebuilt here.
        let block_break_targets = live.block_break_targets(camera_position.map(f64::from));
        active.renderer.set_block_break_targets(block_break_targets);
        let dimension_kind = live.dimension_kind();
        let world_time = live.world_time_ticks();
        let sun_dir = megu_client_mesh::builtin_shadow_wgsl::compute_sun_direction(world_time);
        let moon_phase = ((live.world.world_age.div_euclid(24_000)).rem_euclid(8)) as u8;
        // `Camera.getFluidInCamera()` samples the render camera, so a
        // third-person view that dips under water or into lava fogs like
        // vanilla instead of following the player's eye (audit CAM-9).
        let aspect = active.size.width.max(1) as f32 / active.size.height.max(1) as f32;
        let camera_fluid = live.camera_fluid_kind(&view_camera, aspect);
        active.renderer.set_world_env_frame(
            dimension_kind,
            rain_level,
            live.world.thunder_level,
            // `ClientLevel.getSkyFlashTime()` has no live source yet: the
            // session carries a decaying flash intensity, not the remaining
            // tick count `getSkyColor` reads (audit SKY-11).
            0,
            camera_fluid,
            live.season_ambience.snow_amount() > 0.5,
            moon_phase,
            sun_dir,
            elapsed_secs,
        );
        let (night_vision, darkness, darken_world) = live.light_effect_lanes();
        active
            .renderer
            .set_light_effect_state(night_vision, darkness, darken_world);
        // `FogRenderer.setupFog`'s `MobEffectFogFunction`s: Blindness and
        // Darkness remaining ticks plus the darkness `getBlendFactor` ramp
        // the session ticks at 20 Hz.
        let (blindness_ticks, darkness_ticks, darkness_blend) = live.fog_mob_effect_state();
        active
            .renderer
            .set_fog_mob_effects(blindness_ticks, darkness_ticks, darkness_blend);
        let closer_water_fog =
            biome_id_at_position(&live.world, view_camera.position.map(f64::from)).is_some_and(
                |bid| {
                    live.world.registry_has_tag(
                        "minecraft:worldgen/biome",
                        "minecraft:has_closer_water_fog",
                        bid as i32,
                    )
                },
            );
        let boss_world_fog = live
            .boss_bars
            .values()
            .any(|b| b.action != 1 && (b.flags & 0x02) != 0);
        active.renderer.set_fog_modifiers(
            live.water_vision(),
            closer_water_fog,
            live.is_spectator(),
            live.has_fire_resistance(),
            live.has_darkness_effect(),
            boss_world_fog,
        );
        // `ClientLevel.getSkyColor`/`FogRenderer.setupColor` read the biome
        // `SpecialEffects` at the camera: `biome_visuals` in
        // `assets/vanilla_world_facts_1211.json` carries the sky, fog and
        // water-fog colours the biome palette id at the camera selects.
        if let Some((sky, fog, water_fog)) =
            live_biome_atmosphere(live, view_camera.position.map(f64::from))
        {
            active
                .renderer
                .set_biome_sky_fog_colors(sky, fog, water_fog);
        }
        // The opt-in stellar sky's aurora gate reads the camera biome's
        // vanilla climate temperature — the same
        // `VANILLA_BIOME_CLIMATES_1_21_1` table the tint resolver installs.
        // `None` (no resident chunk) fails closed to warm/`0`.
        active
            .renderer
            .set_world_env_cold_biome(live_cold_biome_amount(
                live,
                Some(camera_position.map(f64::from)),
            ));
        // `ItemInHandRenderer`/`LevelRenderer` glint uniforms: vanilla reads
        // `Options.glintSpeed` / `Options.glintStrength` straight out of the
        // option instance, so both sliders are live here.
        active
            .renderer
            .set_glint_options(glint_speed, glint_strength);
        // `GameRenderer.renderLevel`'s hand gate: first person, not sleeping,
        // game mode not spectator, and `!options.hideGui`. The F1 source for
        // the last term is `hud.hud_hidden` — the same flag the HUD hides
        // behind, so the key can never hide one without the other. Screens and
        // the pause menu are *not* part of it — vanilla draws them over a
        // frame that still has the hand.
        // The hand bob is the session's interpolated `ItemInHandRenderer`
        // pair — the same frame's walk phase the camera bob reads, so the view
        // and the hand cannot drift apart.
        let view_bob = live.view_bob();
        let vm = live.first_person_viewmodel(
            first_person_hand_visible(
                self.camera_controller.mode == CameraMode::FirstPerson,
                live.is_sleeping(),
                live.game_mode,
                self.ui.hud.hud_hidden,
            ),
            view_bob.hand,
        );
        // The session keeps one swing/use clock for both hands; hand it
        // to the viewmodel of the hand that actually acted so the other
        // arm stays at rest. The offhand snapshot is built from the
        // un-gated values, then the main hand is masked below.
        let offhand_name = live.hud.offhand.clone();
        let swing_hand = live.local_swing_hand();
        let item_use_hand = live
            .active_item_use_hand()
            .unwrap_or(LiveSession::MAIN_HAND);
        let mut offhand_vm = offhand_first_person_viewmodel(
            &vm,
            offhand_name.clone(),
            swing_hand,
            item_use_hand,
        );
        let offhand_partial = live.tick_partial();
        offhand_vm.equip_progress = live.offhand_equip_progress(offhand_partial);
        let mut vm = vm;
        if !self.ui.settings.vanilla.view_bobbing {
            // `ItemInHandRenderer.tick` computes both bob axes only while
            // `Options.bobView` is on and leaves them at `0` otherwise; the
            // session keeps computing them for other consumers.
            vm.walk_bob_x = 0.0;
            vm.walk_bob_y = 0.0;
        }
        if swing_hand == LiveSession::OFF_HAND {
            vm.swing_progress = 0.0;
        }
        if item_use_hand == LiveSession::OFF_HAND {
            vm.using_kind = FirstPersonUseKind::None;
            vm.use_ticks = 0.0;
            vm.use_duration_ticks = 0.0;
        }
        let uv_rect = vm
            .held_item_name
            .as_deref()
            .and_then(|name| self.item_icon_atlas.uv(name));
        let held_slot = 36 + live.hud.selected_slot.min(8) as i32;
        // The Video `enchantment_glint` toggle gates the cost of the glint
        // shader lane; vanilla has no such switch, so the toggle keeps the
        // feature rather than changing what the glint looks like.
        let glint_on = self.ui.settings.video.enchantment_glint && !self.ui.hud.hud_hidden;
        let enchanted = glint_on
            && live
                .player_inventory
                .get(&held_slot)
                .is_some_and(crate::live_session::item_stack_has_foil);
        let (block_light, sky_light) = live.sample_block_and_sky_light(
            self.camera.position[0],
            self.camera.position[1],
            self.camera.position[2],
        );
        let light = (f32::from(block_light.max(sky_light)) / 15.0).clamp(0.2, 1.0);
        active.renderer.set_fog_view_distance_blocks(Some(
            f32::from(self.ui.settings.video.view_distance) * 16.0,
        ));
        let main_face_uvs = vm.held_item_name.as_deref().and_then(|name| {
            viewmodel_held_is_block(name)
                .then(|| staging::world_items::resolve_item_block_face_uvs(live, &active.renderer, name))
                .flatten()
                .map(GpuRenderer::held_face_uvs_from_directions)
        });
        active.renderer.set_viewmodel_face_uvs(true, main_face_uvs);
        active.renderer.set_viewmodel_extras(
            uv_rect,
            enchanted,
            [light, light, light],
            elapsed_secs,
        );
        // The scope overlay and the hand suppression are one predicate —
        // `Player.isScoping()` — so the square and the empty frame cannot
        // disagree about whether the player is looking through a spyglass.
        let spyglass_active = vm.visible && live.is_scoping();
        active
            .renderer
            .set_spyglass_alpha(if spyglass_active { 1.0 } else { 0.0 });
        // `Gui.renderCameraOverlays` needs the camera type and the spyglass
        // scope, which are window state rather than session state, so the
        // overlay is projected here once both are known, then scaled by
        // vanilla's `screenEffectScale` accessibility option.
        let mut overlay = live.gameplay_screen_overlay(
            self.camera_controller.mode == CameraMode::FirstPerson,
            spyglass_active,
        );
        let vanilla_opts = &self.ui.settings.vanilla;
        overlay.portal_alpha =
            megu_ui::hud_widgets::scaled_screen_effect_intensity(overlay.portal_alpha, vanilla_opts);
        overlay.freezing_alpha = megu_ui::hud_widgets::scaled_screen_effect_intensity(
            overlay.freezing_alpha,
            vanilla_opts,
        );
        overlay.vignette_alpha = megu_ui::hud_widgets::scaled_screen_effect_intensity(
            overlay.vignette_alpha,
            vanilla_opts,
        );
        overlay.confusion_alpha = megu_ui::hud_widgets::scaled_screen_effect_intensity(
            overlay.confusion_alpha,
            vanilla_opts,
        );
        active.renderer.set_gameplay_screen_overlay(overlay);
        active.renderer.set_first_person_viewmodel(vm);
        // Slot-45 (`OFF_HAND`) mirror of the main-hand extras: same icon
        // atlas UVs and the same glint rule, keyed to the offhand stack.
        let offhand_uv_rect = offhand_name
            .as_deref()
            .and_then(|name| self.item_icon_atlas.uv(name));
        let offhand_enchanted = glint_on
            && live
                .player_inventory
                .get(&45)
                .is_some_and(crate::live_session::item_stack_has_foil);
        let offhand_face_uvs = offhand_name.as_deref().and_then(|name| {
            viewmodel_held_is_block(name)
                .then(|| staging::world_items::resolve_item_block_face_uvs(live, &active.renderer, name))
                .flatten()
                .map(GpuRenderer::held_face_uvs_from_directions)
        });
        active.renderer.set_viewmodel_face_uvs(false, offhand_face_uvs);
        active
            .renderer
            .set_offhand_viewmodel_extras(offhand_uv_rect, offhand_enchanted);
        active.renderer.set_offhand_viewmodel(offhand_vm);
        // Unified world-space textured items: dropped item entities (`minecraft:item`),
        // item frames (regular items & blocks), and third-person held items.
        self.world_item_buffers.clear();
        self.entity_render_cache.textured_item_eids.clear();
        let daylight = crate::atmosphere::vanilla_daylight_weight(live.world.time_of_day.unsigned_abs());
        for (&eid, sample) in &self.entity_render_cache.entity_interpolation {
            let Some(tracked) = live.world.entities.get(&eid) else {
                continue;
            };
            let spec = live.entity_rig(eid).cloned().unwrap_or_else(|| {
                classify_entity_rig_or_fallback(
                    u32::try_from(tracked.entity_type).unwrap_or(u32::MAX),
                    entity_type_registry_name(tracked.entity_type),
                )
            });
            let origin = [sample.position[0] as f32, sample.position[1] as f32, sample.position[2] as f32];
            let light = entity_packed_light(live, eid, origin, live_entity_on_fire(live, eid));
            // 1. Dropped item entity (`minecraft:item`, type 58)
            if spec.entity_type_id == 58 {
                if let Some(stack) = live.entity_metadata.get(&eid).and_then(|m| m.item_stack.as_ref()) {
                    if stack.item_id > 0 {
                        let name = crate::recipe_ingest::item_name_for_id(stack.item_id as u32);
                        let is_block = viewmodel_held_is_block(&name);
                        let age = sample.first_seen.map_or(0.0, |t| t.elapsed().as_secs_f32() * 20.0);
                        let bob_off = dropped_item_bob_off(eid);
                        let ipose = megu_client_mesh::entity_rig::dropped_item_pose(
                            age,
                            live.tick_partial(),
                            bob_off,
                        );
                        let layers = megu_client_mesh::entity_rig::dropped_item_layer_count(stack.count);
                        let seed = megu_client_mesh::entity_rig::dropped_item_seed(stack.item_id);
                        let mut emitted = false;
                        for off in megu_client_mesh::entity_rig::dropped_item_layer_offsets(layers, seed) {
                            let pos = [origin[0] + off[0], origin[1] + ipose.lift_y + off[1], origin[2] + off[2]];
                            let xf = staging::world_items::dropped_item_transform(pos, ipose.spin_rad, is_block);
                            if staging::world_items::append_world_item_visual(
                                &mut self.world_item_buffers, live, &active.renderer, &self.item_icon_atlas,
                                &name, &xf, light, daylight,
                            ) {
                                emitted = true;
                            }
                        }
                        if emitted {
                            self.entity_render_cache.textured_item_eids.insert(eid);
                        }
                    }
                }
                continue;
            }
            // 2. Item frame regular items & blocks
            if spec.name == "minecraft:item_frame" || spec.name == "minecraft:glow_item_frame" {
                if let Some(visual) = live.world.entity_visual_state(eid) {
                    if let Some(frame) = visual.item_frame.filter(|f| f.map_id.is_none() && f.item_id > 0) {
                        let name = crate::recipe_ingest::item_name_for_id(frame.item_id as u32);
                        if crate::item_visuals_3d::builtin_entity_mesh(&name).is_none() {
                            if let Some(normal) = item_frame_direction_normal(tracked.spawn_data) {
                                let mut chain = crate::viewmodel_pass::HandTransformChain::new();
                                chain.push(crate::viewmodel_pass::HandTransformOp::Translate(item_frame_anchor(normal, origin)));
                                chain.push(crate::viewmodel_pass::HandTransformOp::RotateX(sample.pitch.to_radians()));
                                chain.push(crate::viewmodel_pass::HandTransformOp::RotateY((180.0 - sample.body_yaw).to_radians()));
                                chain.push(crate::viewmodel_pass::HandTransformOp::Translate([0.0, 0.0, if visual.invisible { 0.5 } else { 0.4375 }]));
                                chain.push(crate::viewmodel_pass::HandTransformOp::RotateZ(frame.rotation as f32 * std::f32::consts::FRAC_PI_4));
                                chain.push(crate::viewmodel_pass::HandTransformOp::Scale([0.5, 0.5, 0.5]));
                                let frame_light = if spec.name == "minecraft:glow_item_frame" { (15, 15) } else { light };
                                staging::world_items::append_world_item_visual(
                                    &mut self.world_item_buffers, live, &active.renderer, &self.item_icon_atlas,
                                    &name, &chain.compose(), frame_light, daylight,
                                );
                            }
                        }
                    }
                }
                continue;
            }
            // 3. Third-person held regular items & blocks (non-builtin/entity)
            if entity_passes_camera_gate(live, eid, self.camera_controller.mode != CameraMode::FirstPerson) {
                if let Some(stack) = live.entity_equipment_stack(eid, EQUIPMENT_SLOT_MAIN_HAND) {
                    if stack.item_id > 0 {
                        let name = crate::recipe_ingest::item_name_for_id(stack.item_id as u32);
                        if crate::item_visuals_3d::builtin_entity_mesh(&name).is_none() {
                            let orient = megu_client_mesh::entity_rig::entity_rig_orientation(sample.body_yaw);
                            let hand_local = [0.30, spec.height * 0.72, 0.16];
                            let hand_pos = [
                                origin[0] + orient[0][0] * hand_local[0] + orient[0][1] * hand_local[1] + orient[0][2] * hand_local[2],
                                origin[1] + orient[1][0] * hand_local[0] + orient[1][1] * hand_local[1] + orient[1][2] * hand_local[2],
                                origin[2] + orient[2][0] * hand_local[0] + orient[2][1] * hand_local[1] + orient[2][2] * hand_local[2],
                            ];
                            let is_block = viewmodel_held_is_block(&name);
                            let scale = if is_block { 0.34 } else { 0.55 };
                            let xf = crate::viewmodel_pass::HandTransform {
                                basis: [
                                    [orient[0][0] * scale, orient[0][1] * scale, orient[0][2] * scale],
                                    [orient[1][0] * scale, orient[1][1] * scale, orient[1][2] * scale],
                                    [orient[2][0] * scale, orient[2][1] * scale, orient[2][2] * scale],
                                ],
                                offset: hand_pos,
                            };
                            staging::world_items::append_world_item_visual(
                                &mut self.world_item_buffers, live, &active.renderer, &self.item_icon_atlas,
                                &name, &xf, light, daylight,
                            );
                        }
                    }
                }
            }
        }
        active.renderer.stage_world_item_batches(
            &self.world_item_buffers.item_icon_verts,
            &self.world_item_buffers.block_atlas_verts,
        );
        // Off-thread/priority-0 mesh payloads the session published
        // this poll ride the reconcile below — the renderer treats
        // them as authoritative until the world derives its own. The
        // revision-gated delta sync replaces the old full-map clone:
        // steady frames compare one u64 and apply nothing.
        active.renderer.sync_external_sections_from(live);
        let lod_force_rebuild = live.terrain_full_sync;
        if live.terrain_full_sync {
            // First sync / dimension change: full reconcile once.
            active.renderer.update_live_terrain(&live.world);
            live.terrain_full_sync = false;
            live.dirty_terrain_coords.clear();
            live.terrain_order_sweep = false;
            live.terrain_dirty = false;
        } else if live.terrain_dirty
            || !live.dirty_terrain_coords.is_empty()
            || live.terrain_order_sweep
        {
            // O(1) steady path: only the coords `LiveSession` marked
            // per play event plus, when the camera re-sorted the
            // translucent stream, a resident-order sweep. No
            // full-world mesh scan.
            //
            // The tracked set is *not* drained wholesale: a flight at
            // 64 chunks/tick, one `SectionBlocksUpdate` wave or a
            // dimension-scale light pass marks thousands of sections,
            // and staging every one of them synchronously was a
            // multi-hundred-millisecond frame. Each frame takes a
            // bounded nearest-first batch and leaves the remainder in
            // the session set for the next frame; the player's immediate
            // neighbourhood gets a separately capped, distance-sorted
            // urgent slice so breaking/placing blocks stays instant.
            let order_sweep = std::mem::take(&mut live.terrain_order_sweep);
            let mut deferred = std::mem::take(&mut live.dirty_terrain_coords);
            let player_chunk_x = (camera_position[0].floor() as i32).div_euclid(16);
            let player_chunk_y = (camera_position[1].floor() as i32).div_euclid(16);
            let player_chunk_z = (camera_position[2].floor() as i32).div_euclid(16);
            let distance_key = |coord: SectionCoord| {
                let dx = i64::from(coord.0) - i64::from(player_chunk_x);
                let dy = i64::from(coord.1) - i64::from(player_chunk_y);
                let dz = i64::from(coord.2) - i64::from(player_chunk_z);
                (dx * dx + dy * dy + dz * dz, dx.abs().max(dz.abs()), coord)
            };
            let is_urgent = |coord: &SectionCoord| {
                let dx = i64::from(coord.0) - i64::from(player_chunk_x);
                let dz = i64::from(coord.2) - i64::from(player_chunk_z);
                dx.abs() <= i64::from(IMMEDIATE_DIRTY_CHUNK_RADIUS)
                    && dz.abs() <= i64::from(IMMEDIATE_DIRTY_CHUNK_RADIUS)
            };
            let mut batch: Vec<SectionCoord> = Vec::new();
            // Urgent sections are still budgeted: nearest-first ordering keeps
            // the player's own section at the head of the batch so block
            // break/place feedback is immediate, while the remaining urgent
            // coords stay deferred for the next frame.
            let mut urgent: Vec<SectionCoord> = deferred
                .iter()
                .copied()
                .filter(|coord| is_urgent(coord))
                .collect();
            urgent.sort_by_key(|coord| distance_key(*coord));
            let urgent_limit = MAX_URGENT_SECTIONS_PER_FRAME.min(MAX_DIRTY_SECTIONS_PER_FRAME);
            for coord in urgent.into_iter().take(urgent_limit) {
                deferred.remove(&coord);
                batch.push(coord);
            }
            let budget = MAX_DIRTY_SECTIONS_PER_FRAME.saturating_sub(batch.len());
            if budget > 0 {
                let mut rest: Vec<SectionCoord> = deferred
                    .iter()
                    .copied()
                    .filter(|coord| !is_urgent(coord))
                    .collect();
                if rest.len() > budget {
                    rest.sort_by_key(|coord| distance_key(*coord));
                    rest.truncate(budget);
                }
                for coord in rest {
                    deferred.remove(&coord);
                    batch.push(coord);
                }
            }
            let dirty: BTreeSet<SectionCoord> = batch.into_iter().collect();
            active
                .renderer
                .update_live_terrain_tracked(&live.world, &dirty, order_sweep);
            live.dirty_terrain_coords = deferred;
            // Hold the flag while a backlog remains so the next frame
            // takes the next batch instead of waiting for a new event.
            live.terrain_dirty = !live.dirty_terrain_coords.is_empty();
        }
        // Post-bundle mesh replacement: the off-thread asset bundle attaches
        // the real block-model catalog the moment it lands, which marks every
        // world section dirty and lets the bounded per-poll drain re-derive
        // them over the next frames. Those sections are already GPU-resident
        // here with the procedural fallback geometry, so the digest-keyed
        // tracked path above would never look at them again — this keeps the
        // full reconcile running until that drain empties. It only spends the
        // scan on frames where the drain actually published a section, and it
        // is capped by `ASSET_BUNDLE_REMESH_FRAMES` so a pathological stream
        // cannot pin the full reconcile.
        if live.asset_bundle_remesh_frames > 0 && !lod_force_rebuild {
            live.asset_bundle_remesh_frames -= 1;
            let rebuilt = live.world.metrics.sections_rebuilt;
            let drained = live.world.mesh_cache.pending() == 0;
            if drained || rebuilt != live.asset_bundle_remesh_rebuilt {
                live.asset_bundle_remesh_rebuilt = rebuilt;
                live.asset_bundle_remesh_syncs += 1;
                active.renderer.update_live_terrain(&live.world);
            }
            if drained {
                live.asset_bundle_remesh_frames = 0;
            }
        }
        // Opt-in distant LOD mesh staging: `LodMode::Off` leaves `lod_manager`
        // as `None` (zero CPU/GPU work). When enabled the ring refreshes only
        // when the world resets, a column summary moved, the camera moved
        // `LOD_REFRESH_CAMERA_CHUNKS` columns, or a previous frame's re-mesh
        // batch is still draining — and even then it re-meshes at most
        // `LOD_COLUMN_MESH_BUDGET` columns, restaging the rest from the
        // per-column cache. A single chunk border therefore costs one
        // per-column decode instead of the whole ring.
        if let Some(lod) = self.lod_manager.as_mut() {
            let columns_changed = live.sync_lod_columns(lod);
            let full_detail_epoch = live.lod_full_detail_epoch();
            let palette_epoch = live.lod_palette_epoch();
            let combined_epoch =
                full_detail_epoch ^ palette_epoch.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let full_detail_changed = combined_epoch != self.lod_full_detail_epoch_seen;
            let cam_chunk = (
                (camera_position[0].floor() as i32).div_euclid(16),
                (camera_position[2].floor() as i32).div_euclid(16),
            );
            let camera_moved = self.lod_last_camera_chunk.is_none_or(|last| {
                (last.0 - cam_chunk.0).abs() >= LOD_REFRESH_CAMERA_CHUNKS
                    || (last.1 - cam_chunk.1).abs() >= LOD_REFRESH_CAMERA_CHUNKS
            });
            if lod_force_rebuild
                || columns_changed
                || full_detail_changed
                || camera_moved
                || self.lod_mesh_pending
            {
                if lod_force_rebuild {
                    // A world/dimension reset invalidates every cached
                    // column: the section index behind them is gone.
                    self.lod_column_meshes.clear();
                    self.lod_requested_columns.clear(Instant::now());
                }
                let loaded_full = live.active_full_detail_columns();
                // Strict horizon boundary: LOD never draws inside the player's
                // active full-detail chunk generation radius (clamped by the
                // server's synced chunk cache radius so horizon picks up right
                // at the real-chunk edge).
                let effective_full_radius = i32::from(self.ui.settings.video.view_distance).min(
                    live.world
                        .server_chunk_cache_radius
                        .map_or(i32::MAX, i32::from),
                );
                let draw_cols =
                    lod.active_horizon_lod_columns(cam_chunk, effective_full_radius, &loaded_full);
                // Columns the ring no longer draws (tier change, unload) give
                // their geometry back, so the cache tracks the live ring.
                let drawn: BTreeSet<(i32, i32)> =
                    draw_cols.iter().map(|col| (col.cx, col.cz)).collect();
                let cached_before = self.lod_column_meshes.len();
                self.lod_column_meshes
                    .retain(|coord, _| drawn.contains(coord));
                let dropped = cached_before.saturating_sub(self.lod_column_meshes.len());
                // Stale = no cached geometry, moved column/neighbor revision,
                // newly uploaded block atlas palette, or moved distance tier.
                let column_rev = |cx: i32, cz: i32| -> u64 {
                    let center = live.lod_column_content_revision(cx, cz);
                    let n_neg_x = live.lod_column_content_revision(cx - 1, cz);
                    let n_pos_x = live.lod_column_content_revision(cx + 1, cz);
                    let n_neg_z = live.lod_column_content_revision(cx, cz - 1);
                    let n_pos_z = live.lod_column_content_revision(cx, cz + 1);
                    center
                        ^ palette_epoch.wrapping_mul(0xBF58_476D_1CE4_E5B9)
                        ^ n_neg_x.rotate_left(7)
                        ^ n_pos_x.rotate_left(17)
                        ^ n_neg_z.rotate_left(29)
                        ^ n_pos_z.rotate_left(43)
                };
                let mut stale: Vec<((i32, i32), megu_client::lod::LodTier, u64)> = draw_cols
                    .iter()
                    .filter_map(|col| {
                        let revision = column_rev(col.cx, col.cz);
                        let fresh = self
                            .lod_column_meshes
                            .get(&(col.cx, col.cz))
                            .is_some_and(|entry| {
                                entry.revision == revision && entry.tier == col.tier
                            });
                        if fresh {
                            return None;
                        }
                        Some(((col.cx, col.cz), col.tier, revision))
                    })
                    .collect();
                // Nearest first: a border crossing adds columns at the far
                // edge, while fill-in near the camera reads first.
                stale.sort_by_key(|(coord, _, _)| {
                    (
                        (coord.0 - cam_chunk.0).abs().max((coord.1 - cam_chunk.1).abs()),
                        *coord,
                    )
                });
                let mesh_batch = stale.len().min(LOD_COLUMN_MESH_BUDGET);
                let min_y = live.world.dimension.min_y;
                for (coord, tier, revision) in stale.drain(..mesh_batch) {
                    let mut vertices = Vec::new();
                    let mut indices = Vec::new();
                    match tier {
                        megu_client::lod::LodTier::Fine => {
                            if let Some(cells) = lod.rich_fine_cells(coord.0, coord.1) {
                                let strips = lod.neighbor_border_strips(
                                    coord.0,
                                    coord.1,
                                    megu_client_mesh::LOD_FINE,
                                );
                                megu_client_mesh::lod::build_lod_column_mesh_rich(
                                    [coord.0, coord.1],
                                    min_y,
                                    megu_client_mesh::LOD_FINE,
                                    &cells,
                                    strips.as_neighbor_heights(),
                                    |sid, tint| live.lod_block_face_colors(sid, tint),
                                    &mut vertices,
                                    &mut indices,
                                );
                            }
                        }
                        megu_client::lod::LodTier::Coarse => {
                            if let Some(cells) = lod.rich_coarse_cells(coord.0, coord.1) {
                                let strips = lod.neighbor_border_strips(
                                    coord.0,
                                    coord.1,
                                    megu_client_mesh::LOD_COARSE,
                                );
                                megu_client_mesh::lod::build_lod_column_mesh_rich(
                                    [coord.0, coord.1],
                                    min_y,
                                    megu_client_mesh::LOD_COARSE,
                                    &cells,
                                    strips.as_neighbor_heights(),
                                    |sid, tint| live.lod_block_face_colors(sid, tint),
                                    &mut vertices,
                                    &mut indices,
                                );
                            }
                        }
                        megu_client::lod::LodTier::FullDetail
                        | megu_client::lod::LodTier::Culled => {}
                    }
                    self.lod_column_meshes.insert(
                        coord,
                        CachedLodColumn {
                            revision,
                            tier,
                            vertices,
                            indices,
                        },
                    );
                }
                self.lod_mesh_pending = !stale.is_empty();
                // Only mark dirty when the ring's geometry actually moved: a
                // column summary that no drawn column uses costs nothing.
                if mesh_batch > 0 || dropped > 0 || lod_force_rebuild {
                    self.lod_stage_dirty = true;
                }
                self.lod_last_camera_chunk = Some(cam_chunk);
                self.lod_full_detail_epoch_seen = combined_epoch;
            }
            const LOD_STAGE_MIN_INTERVAL: Duration = Duration::from_millis(150);
            if self.lod_stage_dirty
                && (lod_force_rebuild
                    || self.lod_last_stage.is_none()
                    || self
                        .lod_last_stage
                        .is_some_and(|t| t.elapsed() >= LOD_STAGE_MIN_INTERVAL))
            {
                self.lod_vertices_scratch.clear();
                self.lod_indices_scratch.clear();
                for entry in self.lod_column_meshes.values() {
                    let base = self.lod_vertices_scratch.len() as u32;
                    self.lod_vertices_scratch.extend_from_slice(&entry.vertices);
                    self.lod_indices_scratch
                        .extend(entry.indices.iter().map(|index| index + base));
                }
                active
                    .renderer
                    .stage_lod_mesh(&self.lod_vertices_scratch, &self.lod_indices_scratch);
                self.lod_stage_dirty = false;
                self.lod_last_stage = Some(Instant::now());
            }
            // Forward `megu:lod_v1` `REQ1` streamer: proactively request missing
            // horizon columns beyond `effective_full_radius` (nearest-first,
            // paced by a token bucket aligned with the server budget, with a
            // retry TTL for silently dropped requests) so Distant Horizon
            // populates ahead on new worlds.
            let effective_full_r = i32::from(self.ui.settings.video.view_distance).min(
                live.world
                    .server_chunk_cache_radius
                    .map_or(i32::MAX, i32::from),
            );
            let cfg = lod.config();
            let max_req_r = lod_requests::max_req_radius(cfg.coarse_lod_radius, effective_full_r);
            let now = Instant::now();
            self.lod_requested_columns
                .sweep(now, cam_chunk, max_req_r, |(cx, cz)| lod.contains(cx, cz));
            'lod_req: for ring in (effective_full_r + 1)..=max_req_r {
                let res = if ring <= cfg.fine_lod_radius {
                    megu_client_mesh::LOD_FINE as u8
                } else {
                    megu_client_mesh::LOD_COARSE as u8
                };
                for d in -ring..=ring {
                    if !self.lod_requested_columns.has_token(now) {
                        break 'lod_req;
                    }
                    for (cx, cz) in [
                        (cam_chunk.0 + d, cam_chunk.1 - ring),
                        (cam_chunk.0 + d, cam_chunk.1 + ring),
                        (cam_chunk.0 - ring, cam_chunk.1 + d),
                        (cam_chunk.0 + ring, cam_chunk.1 + d),
                    ] {
                        if lod.contains(cx, cz)
                            || !self.lod_requested_columns.try_send((cx, cz), now)
                        {
                            continue;
                        }
                        if !live.request_lod_column(cx, cz, res) {
                            break 'lod_req;
                        }
                    }
                }
            }
        } else if active.renderer.lod_index_count() > 0 {
            active.renderer.stage_lod_mesh(&[], &[]);
            self.lod_last_camera_chunk = None;
            self.lod_full_detail_epoch_seen = 0;
            self.lod_column_meshes.clear();
            self.lod_requested_columns.clear(Instant::now());
            self.lod_mesh_pending = false;
        }
    }

    fn stage_live_scene_assets(
        &mut self,
        frame_begin: Instant,
        dt: f32,
        camera: &Camera,
        viewport: [u32; 2],
    ) {
        let Some(live) = &mut self.live else {
            return;
        };
        // Entity-space aux clocks (the end-crystal beam phase) ride
        // vanilla's `partialTick` — the session's entity-motion
        // accumulator fraction, same clock `beacon_beam_yaw` uses.
        let aux_partial_tick = live.tick_partial();
        let active = self
            .active
            .as_mut()
            .expect("visible frame has an active window");
        // IR-5 ambient VFX: `VisualStylePreset::Vanilla` pins
        // `AmbientVfxPreset::Off` (zero particles); `MeguNatural` runs
        // `Natural`. The director ticks on the render clock and its
        // particles join the billboard stream in `stage_live_particles`.
        let ambient_preset = if matches!(
            self.ui.settings.visual.preset,
            VisualStylePreset::MeguNatural
        ) {
            AmbientVfxPreset::Natural
        } else {
            AmbientVfxPreset::Off
        };
        if self.ambient_vfx.preset() != ambient_preset {
            self.ambient_vfx.set_preset(ambient_preset);
        }
        self.ambient_vfx
            .set_camera(camera.position, camera.forward_vector());
        self.ambient_vfx.tick(dt);
        // W10 cross-system coupling: the live `SSN1` season state, rain
        // level and local chunk probes feed the ambient director's season
        // signal, the spatial-audio acoustic environment, and the
        // volumetric cave gate. Every lane sits behind its own opt-in —
        // `AmbientVfxPreset::Off`, `SpatialAudioPreset::Off` and the
        // `Vanilla` visual style keep their exact pre-wiring cost.
        let season_signal = ambient_season_signal(&live.season_ambience);
        if self.ambient_vfx.preset().is_active() {
            if self.ambient_season_sent != season_signal {
                self.ambient_vfx.set_season_signal(season_signal);
                self.ambient_season_sent = season_signal;
            }
            let world_tick = live.world_time_ticks();
            if world_tick != self.ambient_emit_tick {
                self.ambient_emit_tick = world_tick;
                emit_ambient_season_sites(&mut self.ambient_vfx, live, &season_signal, camera);
            }
        }
        if self.ui.settings.visual.spatial_audio_3d {
            sync_acoustic_environment_frame(
                live,
                camera.position,
                &mut self.acoustic_probes,
                &mut self.acoustic_probe_epoch,
                &mut self.acoustic_env_sent,
            );
        } else {
            // Preset off: drop the dedup cache so re-enabling resubmits the
            // current snapshot to the freshly built engines.
            self.acoustic_env_sent = None;
        }
        // Local sky-light enclosure drives the volumetric cave-mist gate —
        // and through the same dark frame, HDR auto-exposure — only while
        // `MeguNatural`'s post chain can consume it.
        let cave_amount = if matches!(
            self.ui.settings.visual.preset,
            VisualStylePreset::MeguNatural
        ) {
            cave_amount_probe(live, camera.position)
        } else {
            0.0
        };
        active.renderer.set_world_env_cave_amount(cave_amount);
        if live.asset_bundle_pending_upload {
            // Dropping the CPU pixel payloads is part of the upload:
            // after this call VRAM owns the sole copy of the atlas and
            // `live.pending_atlas_pixels` is `None` (`atlas_meta`
            // stays resident).
            live.upload_pending_atlas(&mut active.renderer);
        }
        if !self.item_icon_atlas_uploaded {
            // A rebuilt atlas arrives with its pixels; an opt-in flip
            // re-stages the vanilla bytes the window retains below.
            if let Some(atlas) = live.item_icon_atlas.take() {
                self.item_icon_atlas_vanilla_rgba = atlas.rgba.clone();
                self.item_icon_atlas = atlas;
            }
            if !self.item_icon_atlas_vanilla_rgba.is_empty() {
                let mut atlas = std::mem::take(&mut self.item_icon_atlas);
                atlas.rgba = self.item_icon_atlas_vanilla_rgba.clone();
                // `atlas_meta` stays resident, so the block-model stack is
                // available here to resolve each cube's per-face sprites.
                let models = live.atlas_meta.as_ref().map(|meta| &meta.model_stack);
                let staged =
                    stage_item_icon_atlas_pixels(&mut atlas, models, &self.ui.settings.visual);
                self.item_icon_atlas_3d_applied = self.ui.settings.visual.blocks_and_skins_3d;
                // One diagnostic per upload, never per frame: an opted-in
                // rewrite has to be visible in a report, like every other
                // substitution.
                if staged.replaced > 0 {
                    eprintln!(
                        "[{}] 3D Blocks & Skins: rebuilt {} item icons from jar model faces",
                        crate::CLIENT_GPU_NAME,
                        staged.replaced
                    );
                }
                // Same RAM/VRAM split as the block atlas: `rgba`
                // uploads once, the uv map stays CPU-side for
                // `UiCommand::ItemIcon` tessellation.
                active.renderer.upload_item_icon_atlas(&atlas);
                // Both first-person hands sample held-item sprites from
                // this same atlas through `set_viewmodel_extras` /
                // `set_offhand_viewmodel_extras` UV rects, so each hand
                // pass gets its own copy of the pixels — the vanilla
                // ones, so an opted-in inventory icon never repaints the
                // hand.
                active.renderer.upload_viewmodel_surface_texture(
                    atlas.width,
                    atlas.height,
                    &staged.hand_rgba,
                );
                active.renderer.upload_offhand_viewmodel_surface_texture(
                    atlas.width,
                    atlas.height,
                    &staged.hand_rgba,
                );
                self.item_icon_atlas = atlas;
                self.item_icon_atlas.rgba = Vec::new();
                self.item_icon_atlas_uploaded = true;
            }
        }
        // `.mcmeta` playback: one `SpriteFrame` rewrite per animated
        // sprite, and only when the client-side 20 Hz clock advanced
        // inside `poll` — steady frames cost one compare.
        active
            .renderer
            .tick_atlas_animations(live.atlas_anim_tick());
        // Moving contraptions and airships shade against the world
        // they currently occupy: sample the cached chunk light at
        // each sub-world anchor so cave transits darken and
        // torch-side or daylight flight brightens the staged mesh.
        // The reserved voxel-cloud sheet keeps its baked vertex
        // lighting — a world-light word would double-shade it.
        self.subworld_light_scratch.clear();
        self.subworld_light_scratch.extend(
            live.subworlds
                .entries()
                .filter(|entry| entry.id != CLOUD_SUBWORLD_ID)
                .map(|entry| {
                    let p = entry.transform.position;
                    let (block_light, sky_light) =
                        live.sample_block_and_sky_light(p[0], p[1], p[2]);
                    (entry.id, block_light, sky_light)
                }),
        );
        for &(id, block_light, sky_light) in &self.subworld_light_scratch {
            live.subworlds
                .set_subworld_light(id, block_light, sky_light);
        }
        active.renderer.sync_subworlds(&mut live.subworlds);
        // First live frame on this renderer (attach order or
        // surface/device re-creation): push the session's
        // connect-time `ComputeStrategy`. `apply_compute_strategy`
        // engages GPU indirect/Hi-Z/MDI only where the adapter
        // proves indirect+compute support and the unified plan
        // allows it; everything else fails closed to the
        // classic/bundle path.
        Self::ensure_live_compute_strategy(
            live,
            &mut self.live_strategy_pending,
            &mut active.renderer,
        );
        let aspect = viewport[0].max(1) as f32 / viewport[1].max(1) as f32;
        let planes =
            crate::renderer::frustum_planes_from_view_proj(&camera.view_projection(aspect));
        // `HumanoidArmorLayer.renderTrim`: trim palette permutations only
        // change when worn equipment changes, so keep atlas repacking on the
        // 20 Hz refresh cadence while entity pose/limb interpolation runs
        // every frame below (otherwise mobs stutter at 20 Hz and pop in late
        // on fast camera turns).
        if self
            .entity_render_cache
            .next_refresh
            .is_none_or(|t| frame_begin >= t)
        {
            self.entity_render_cache.next_refresh = Some(frame_begin + LIVE_ENTITY_REFRESH);
            if let Some(appearance) = self.entity_appearance.as_mut() {
                stage_refresh_armor_trims(
                    live,
                    appearance,
                    camera.position.map(f64::from),
                    &planes,
                    self.ui.settings.vanilla.entity_distance_scaling,
                    self.camera_controller.mode() != CameraMode::FirstPerson,
                );
                if appearance.take_dirty() {
                    active
                        .renderer
                        .upload_entity_texture_atlas(appearance.atlas());
                }
            }
        }
        Self::refresh_live_entity_and_ber(
            live,
            &mut self.entity_render_cache,
            &mut active.renderer,
            // The invented contact-shadow quads follow the `Megu
            // Natural` style, read live.
            &self.ui.settings.visual,
            self.entity_appearance.as_ref(),
            self.player_skin_cache.as_ref(),
            // The foil pass rides the same opt-out the first-person
            // glint does.
            self.ui.settings.video.enchantment_glint,
            // Vanilla's `Options.entityShadows` — the `renderShadow`
            // block scan's own gate.
            self.ui.settings.video.entity_shadows,
            // Vanilla's `Options.entityDistanceScaling` (`0.5..=5.0`).
            self.ui.settings.vanilla.entity_distance_scaling,
            camera.position.map(f64::from),
            &planes,
            // `EntityRenderDispatcher.cameraOrientation()`: the basis every
            // camera-facing billboard (the XP orb quad) is oriented in.
            [camera.right_vector(), camera.up_vector()],
            // `Camera.isDetached()` = `!cameraType.isFirstPerson()` —
            // the `gex.a` camera-entity/`LocalPlayer` render rules key
            // off it.
            self.camera_controller.mode() != CameraMode::FirstPerson,
            dt,
        );
        // Vanilla glowing outline (`Entity.isCurrentlyGlowing()`): the
        // `entity_outline` post chain is armed only while a glowing entity is
        // in the staged draw set, and the mask is this frame's projected
        // silhouette. Nothing glowing publishes count `0` and clears the mask,
        // which is vanilla's cost for a world with no glowing entity: the
        // chain, its offscreen round trip and its mask all stay idle.
        {
            let aspect = viewport[0].max(1) as f32 / viewport[1].max(1) as f32;
            let matrix = camera.view_projection(aspect);
            let mut triangles = std::mem::take(&mut self.entity_render_cache.outline_triangles);
            let glowing = glowing_outline_triangles(
                live,
                &self.entity_render_cache,
                &matrix,
                viewport,
                &mut triangles,
            );
            active.renderer.set_glowing_entity_count(glowing);
            active
                .renderer
                .stage_entity_outline_silhouette(viewport[0], viewport[1], &triangles);
            self.entity_render_cache.outline_triangles = triangles;
        }
        // Enhanced stained-glass colour transmission: the shadow-map colour
        // pass only runs while casters are staged, so `Vanilla` (or shadows
        // off) publishes the empty set and pays nothing at all. The caster list
        // itself is rebuilt on the 20 Hz scene cadence, not per frame.
        if stained_glass_transmission_enabled(
            self.ui.settings.visual.preset,
            self.user_shadow_quality,
        ) {
            if self
                .entity_render_cache
                .next_stained_refresh
                .is_none_or(|next| frame_begin >= next)
            {
                self.entity_render_cache.next_stained_refresh =
                    Some(frame_begin + LIVE_ENTITY_REFRESH);
                let mut casters = std::mem::take(&mut self.entity_render_cache.stained_casters);
                live.stained_glass_casters_into(&mut casters, MAX_STAINED_CASTER_VERTICES);
                self.entity_render_cache.stained_casters = casters;
            }
            active
                .renderer
                .upload_stained_glass_casters(&self.entity_render_cache.stained_casters);
        } else {
            self.entity_render_cache.stained_casters.clear();
            active.renderer.upload_stained_glass_casters(&[]);
        }
        // Burning-entity flame billboards face the camera, so they cannot ride
        // the 20 Hz pose refresh above: a stale basis lags a turning view.
        {
            let aspect = viewport[0].max(1) as f32 / viewport[1].max(1) as f32;
            let planes =
                crate::renderer::frustum_planes_from_view_proj(&camera.view_projection(aspect));
            stage_live_entity_flames(
                live,
                &mut self.entity_render_cache,
                &mut active.renderer,
                camera,
                camera.position.map(f64::from),
                &planes,
                self.camera_controller.mode() != CameraMode::FirstPerson,
            );
        }
        // `LightningBoltRenderer`'s seeded sheets, `EndCrystalRenderer`'s
        // beam and `GuardianRenderer`'s attack beam are entity-space quads;
        // the bolt rides the untextured `RenderType.lightning()` lane and
        // both beams ride the lit `entity_smooth_cutout` /
        // `entity_cutout_no_cull` lanes (`entity_fx_pass`), with the slime's
        // `entity_translucent` shell beside them (see
        // `stage_live_entity_aux_quads`). Per-frame like the flames — the
        // beam phases advance on the render clock.
        {
            let aspect = viewport[0].max(1) as f32 / viewport[1].max(1) as f32;
            let planes =
                crate::renderer::frustum_planes_from_view_proj(&camera.view_projection(aspect));
            self.entity_fx_lit_scratch.clear();
            stage_live_entity_aux_quads(
                live,
                camera.position.map(f64::from),
                &planes,
                aux_partial_tick,
                &mut self.entity_render_cache.entity_aux_quads,
                &mut self.entity_render_cache.entity_fx_quads,
                &mut self.entity_fx_lit_scratch,
                self.entity_appearance.as_ref(),
                self.camera_controller.mode() != CameraMode::FirstPerson,
            );
            stage_cached_translucent_shells(
                &self.entity_render_cache,
                &mut self.entity_fx_lit_scratch,
            );
            active.renderer.stage_entity_fx_lightning(
                &self.entity_render_cache.entity_fx_quads,
                camera.position,
            );
            active
                .renderer
                .stage_entity_fx_lit(&self.entity_fx_lit_scratch);
        }
        // `ItemInHandRenderer.renderMap` + `ItemFrameRenderer`'s map branch:
        // the held map's viewmodel surface and every framed map are per-frame
        // surfaces, because the renderer drains its staged batches every frame.
        // Staging them here — on the scene-frame path — is what keeps them on
        // screen; an unchanged map costs no upload (the renderer's texture cache
        // keys on the `Arc` snapshot's identity) and only the pose chain is
        // rebuilt, exactly like the hand it hangs from.
        stage_live_held_map(
            &self.ui,
            Some(&*live),
            &mut self.entity_render_cache,
            self.vanilla_runtime_assets.as_ref(),
            camera.position,
            &mut active.renderer,
        );
        // `setupGlintTexturing` scrolls on `Util.getMillis()`, so the matrix
        // is rewritten every frame while the geometry above is only restaged
        // at 20 Hz — a frozen clock would freeze the foil.
        active.renderer.set_entity_overlay_clock(
            self.frame_start
                .saturating_duration_since(self.ui_anim_epoch)
                .as_secs_f32(),
        );
        // First live frame on the windowed path: hand the sink to the
        // dedicated real-time `AudioMixThread` so gameplay code
        // submits `AudioCmd`s non-blocking (headless/test sessions
        // keep the synchronous `pump()` fallback).
        if !live.dedicated_audio_mix() {
            live.enable_dedicated_audio_mix();
        }
        // Upload admission finished above: drop the CPU mesh copies
        // of the sections VRAM now owns (keeps `packed_mesh_count()`
        // at the working-set bound, V2).
        live.release_uploaded_cpu_copies(&mut active.renderer);
        // Tactile weather/touch sim ticks on the render clock.
        let submerged = live.player_eye_submerged();
        live.step_tactile_frame(
            dt,
            live.world_time_ticks(),
            live.world.rain_level <= 0.0,
            submerged,
            15,
            0.0,
            live.world.rain_level > 0.0,
        );
    }

    fn prepare_frame_camera(&mut self) -> (Camera, [f64; 3]) {
        let (mut render_camera, mut render_eye_f64) = self.session_view_camera_precise();
        // Tactile micro-motion: transient turn-roll + landing dip from
        // the live session's camera sim. The state machine emits an
        // exact zero offset while the setting is off, so this never
        // perturbs the view when disabled.
        if let Some(live) = self.live.as_ref().filter(|_| self.spectator_view.is_none()) {
            let micro = live.latest_camera_micro_offset();
            render_camera.roll_rad += micro.roll_rad;
            render_eye_f64[1] -= f64::from(micro.landing_dip_blocks);
            render_camera.position[1] = render_eye_f64[1] as f32;
        }
        // One-way End arrival comfort: while the settle is armed the frame
        // camera takes the curve's stance, which eases the vertical-fall entry
        // onto the platform orientation and is dropped the frame it settles —
        // so a client that never enters the End (or never opts into Seamless
        // Portals) draws exactly the vanilla camera.
        if let Some((yaw_deg, pitch_deg, roll_rad)) = self.end_arrival_camera_stance() {
            render_camera.yaw_deg = yaw_deg.rem_euclid(360.0);
            render_camera.pitch_deg =
                pitch_deg.clamp(-VANILLA_PITCH_LIMIT_DEG, VANILLA_PITCH_LIMIT_DEG);
            render_camera.roll_rad = roll_rad;
        }
        // Environment audio hint: the tactile sim's underwater low-pass
        // doubles as the `submerged` flag on the mix thread's
        // `UpdateListener` command — real underwater acoustics on the
        // dedicated audio path, not just the synchronous mixer.
        if let Some(live) = &mut self.live {
            let submerged = live.latest_audio_hint().underwater_lowpass > 0.3;
            live.set_listener_submerged(submerged);
        }
        self.update_frame_debug_overlay(&render_camera);
        (render_camera, render_eye_f64)
    }
}
