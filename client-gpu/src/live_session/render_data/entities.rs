// SPDX-License-Identifier: LGPL-3.0-or-later
//! Per-frame render data: entity entries, shadows, lights, clouds and effects.

use super::*;

/// Cap on contact-shadow quads collected per call — the same 64-entry
/// budget the dynamic-light UBO uses, bounded against pathological
/// entity counts.
pub const MAX_CONTACT_SHADOW_QUADS: usize = 64;

/// Maximum drop (blocks) the floor probe below an entity searches — an
/// entity with no collision surface inside this range is airborne past
/// the shadow's usefulness and emits no quad.
pub(in crate::live_session) const CONTACT_SHADOW_PROBE_DEPTH: f64 = 4.0;

/// Height above the floor (blocks) at which the contact shadow has
/// fully faded; entities airborne beyond this emit no quad.
pub(in crate::live_session) const CONTACT_SHADOW_FADE_BLOCKS: f32 = 2.5;

/// One soft, flat contact-shadow quad a mob/creature rig casts onto the
/// solid floor beneath it — the lit-entity staging feed that keeps mobs
/// visually grounded indoors, under cloud shade and when the cascade
/// shadow pass is Off/Feather. `positions` winds counter-clockwise seen
/// from above in the `[0,1,0]` normal plane; `rgba` is a near-black
/// shadow tint whose alpha fades linearly with `height_above_floor`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntityContactShadowQuad {
    /// Tracked entity id the shadow belongs to.
    pub entity_id: i32,
    /// World-space quad corners, all at `floor_top + 0.015`.
    pub positions: [[f32; 3]; 4],
    /// Face normal — always `[0.0, 1.0, 0.0]`.
    pub normal: [f32; 3],
    /// Shadow tint `[r, g, b, a]`; alpha `0.30` at ground level, fading
    /// to `0` at [`CONTACT_SHADOW_FADE_BLOCKS`] height.
    pub rgba: [f32; 4],
    /// Vertical distance (blocks) between the entity's feet and the
    /// shadow plane — `0` when standing, `<= 2.5` while hopping.
    pub height_above_floor: f32,
}

/// One world-space quad from the vanilla
/// `EntityRenderDispatcher.renderShadow` block scan — the lit-entity
/// staging feed that gives every preset the stock entity shadow when the
/// Video `Entity Shadows` toggle (`Options.entityShadows`) is on. The quad
/// carries its darkness in `tint_index`'s packed-RGB lane; UVs stay in
/// vanilla's entity-centred shadow space for provenance even though the
/// staged stream is untextured.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntityShadowQuad {
    /// Tracked entity id the shadow quad belongs to.
    pub entity_id: i32,
    /// World-space top-face quad (`positions`/`normal`/`uv`/`tint_index`).
    pub quad: ExtrudedQuad,
}

/// Hard ceiling on shadow quads one refresh may emit — vanilla has no cap,
/// but a `MAX_SHADOW_RADIUS` (32) scan on a pathological frame must not
/// flood the dynamic-geometry ring (`MAX_DYNAMIC_QUADS` is 16384).
pub(in crate::live_session) const MAX_ENTITY_SHADOW_QUADS: usize = 8192;

/// Per-entity scan-cell ceiling inside [`LiveSession::entity_shadow_quads`]:
/// a radius-32 entity scans ~140k cells; real radii stay far below.
pub(in crate::live_session) const MAX_ENTITY_SHADOW_CELLS: usize = 4096;

/// Vanilla `EntityRenderer.shadowRadius` for one staged entity, from
/// `entity_shadow_radii` in `assets/vanilla_world_facts_1211.json`.
///
/// The artifact follows each `EntityRenderers.register` provider's constructor
/// chain to the `EntityRenderer.shadowRadius` store it performs, with every
/// float scaled by the arithmetic the subclass applies (`GiantEntityRenderer`
/// stores `0.5F * 6.0F`, `BoatEntityRenderer` `0.8F`), so the answer is the
/// field vanilla holds — never a guess. A `0.0` radius is a fact (the renderer
/// casts no shadow); an entity the artifact does not name — modded types and
/// `GenericProxy` rigs — has no vanilla renderer and emits no shadow, and a
/// missing artifact is reported once by [`crate::world_facts`] rather than
/// silently approximated here.
pub(in crate::live_session) fn vanilla_entity_shadow_radius(entity: &str) -> Option<f32> {
    crate::world_facts::active()?.entity_shadow_radius(entity)
}

/// Vanilla `EntityRenderer.shadowStrength` (opacity) from
/// `entity_shadow_radii[].opacity` in `assets/vanilla_world_facts_1211.json`
/// (`0.75` for dropped items and XP orbs, `1.0` default).
pub(in crate::live_session) fn vanilla_entity_shadow_opacity(entity: &str) -> f32 {
    crate::world_facts::active()
        .and_then(|facts| facts.entity_shadow_opacity(entity))
        .unwrap_or(1.0)
}

/// Only ChatFormatting IDs 0–15 tint names; styles and RESET do not.
pub(in crate::live_session) fn vanilla_team_color(id: u32) -> Option<[u8; 3]> {
    const COLORS: [u32; 16] = [
        0x000000, 0x0000aa, 0x00aa00, 0x00aaaa, 0xaa0000, 0xaa00aa, 0xffaa00, 0xaaaaaa, 0x555555,
        0x5555ff, 0x55ff55, 0x55ffff, 0xff5555, 0xff55ff, 0xffff55, 0xffffff,
    ];
    let rgb = *COLORS.get(id as usize)?;
    Some([(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8])
}

impl LiveSession {
    /// This frame's grounded contact-shadow quads, one beneath each
    /// non-item mob/creature rig close enough to a collision surface —
    /// a soft dark quad at `floor_top + 0.015` sized `rig.width * 0.85`
    /// with the `[0, 1, 0]` normal, whose alpha fades linearly to zero
    /// at [`CONTACT_SHADOW_FADE_BLOCKS`] so jumping mobs shed their
    /// shadow smoothly and airborne entities (`> 2.5` blocks up or no
    /// floor inside the probe depth) emit nothing. It complements the
    /// sun/moon cascade pass so mobs stay grounded indoors, under
    /// clouds and on `Shadows: Off/Feather`. Empty while the
    /// `entity_shadows` gate is off — the Video tab `Shadows` toggle
    /// owns it at the call site, never World Effects.
    pub fn entity_contact_shadow_quads(&self) -> Vec<EntityContactShadowQuad> {
        let mut out = Vec::new();
        for (eid, rig, pos, _tracked) in self.entity_render_entries() {
            // Item drops, projectiles and vehicles/boats/frame hooks
            // stay shadow-free — only standing creature rigs ground.
            if matches!(
                rig.archetype,
                EntityRigArchetype::ProjectileOrItem | EntityRigArchetype::VehicleOrHanging
            ) {
                continue;
            }
            let half = rig.width * 0.85 * 0.5;
            if !half.is_finite() || half <= 0.0 || out.len() >= MAX_CONTACT_SHADOW_QUADS {
                continue;
            }
            // Probe for the highest collision surface under the feet:
            // the sweep spans a slim column from `PROBE_DEPTH` below up
            // to the soles so slabs, stairs and farmland report their
            // exact top instead of a full-block guess.
            let floor_top = self
                .world
                .collect_collision_aabbs(Aabb {
                    min: [
                        pos[0] - f64::from(half),
                        pos[1] - CONTACT_SHADOW_PROBE_DEPTH,
                        pos[2] - f64::from(half),
                    ],
                    max: [
                        pos[0] + f64::from(half),
                        pos[1] + 0.001,
                        pos[2] + f64::from(half),
                    ],
                })
                .iter()
                .map(|aabb| aabb.max[1])
                .fold(f64::NEG_INFINITY, f64::max);
            if !floor_top.is_finite() {
                continue;
            }
            let height = (pos[1] - floor_top).max(0.0) as f32;
            if height > CONTACT_SHADOW_FADE_BLOCKS {
                continue;
            }
            let alpha = 0.30 * (1.0 - height / CONTACT_SHADOW_FADE_BLOCKS);
            if alpha <= 0.001 {
                continue;
            }
            let (cx, y, cz) = (pos[0] as f32, (floor_top + 0.015) as f32, pos[2] as f32);
            out.push(EntityContactShadowQuad {
                entity_id: eid,
                positions: [
                    [cx - half, y, cz - half],
                    [cx + half, y, cz - half],
                    [cx + half, y, cz + half],
                    [cx - half, y, cz + half],
                ],
                normal: [0.0, 1.0, 0.0],
                rgba: [0.0, 0.0, 0.0, alpha],
                height_above_floor: height,
            });
        }
        out
    }

    /// `Level.getRawBrightness`-equivalent at one integer cell: the same
    /// `max(block, sky - skyDarken)` fold [`Self::screen_effect_input`]
    /// documents, sampled at the cell rather than the eye.
    pub(in crate::live_session) fn entity_shadow_raw_light(&self, x: i32, y: i32, z: i32) -> u8 {
        let (block_light, sky_light) =
            self.sample_block_and_sky_light(x as f32, y as f32, z as f32);
        let sky_darken = crate::lightmap::vanilla_sky_darken(
            self.world_time_ticks(),
            self.world.rain_level,
            self.world.thunder_level,
        );
        let sky_darken_level = ((1.0 - sky_darken).clamp(0.0, 1.0) * 11.0).round() as u8;
        block_light.max(sky_light.saturating_sub(sky_darken_level))
    }

    /// `BlockState.isFullCube` for the shadow scan: the collision shape is
    /// the unit block box. `push_collision_aabbs` returns the state's boxes
    /// in world space; union bounds equal to the cell means vanilla's gate
    /// passes (slabs, stairs, fences, snow layers and every partial shape
    /// fail it exactly like `isCollisionShapeFullBlock` does).
    pub(in crate::live_session) fn entity_shadow_cell_is_full_cube(
        &self,
        state: u32,
        x: i32,
        y: i32,
        z: i32,
        scratch: &mut Vec<Aabb>,
    ) -> bool {
        scratch.clear();
        self.world
            .blocks
            .push_collision_aabbs(state, x, y, z, scratch);
        if scratch.is_empty() {
            return false;
        }
        let (ox, oy, oz) = (f64::from(x), f64::from(y), f64::from(z));
        let (mut min, mut max) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for aabb in scratch.iter() {
            for axis in 0..3 {
                min[axis] = min[axis].min(aabb.min[axis]);
                max[axis] = max[axis].max(aabb.max[axis]);
            }
        }
        min == [ox, oy, oz] && max == [ox + 1.0, oy + 1.0, oz + 1.0]
    }

    /// This frame's vanilla entity-shadow quads — the
    /// `EntityRenderDispatcher.renderShadow` (`gkh`) block scan for every
    /// staged, visible, shadow-casting entity, for *every* visual preset:
    /// the gate is the Video `Entity Shadows` toggle
    /// (`Options.entityShadows`, enforced by the caller), not the
    /// `MeguNatural` style that owns the invented contact shadows.
    ///
    /// Per entity the port reproduces `render()`'s gate arithmetic
    /// (`(1 - dist²/256) * shadowOpacity > 0`, `shadowRadius > 0`,
    /// `!isInvisible`), `LivingEntityRenderer.getShadowRadius`'s
    /// `shadowRadius * entity.getScale()` (baby = `0.5`), the
    /// `min(radius, 32)` clamp, and the per-cell walk: the block *below*
    /// each scan cell must be non-invisible, `isFullCube`, have outline
    /// bounds and sit under `getMaxLocalRawBrightness > 3`; the quad alpha
    /// is `(opacity - 0.5·(entityY - scanY)) · 0.5 · lightmapBrightness`
    /// folded with the `shadow.png` disc coverage by
    /// [`megu_client_mesh::entity_aux_visuals`]. `camera` is the frame eye
    /// position vanilla measures `getSquaredDistanceToCamera` against, and
    /// `staged` is the entity set this refresh put on screen — an entity
    /// the render gate dropped must not leave a shadow behind.
    pub fn entity_shadow_quads(
        &self,
        camera: [f64; 3],
        staged: &std::collections::HashSet<i32>,
    ) -> Vec<EntityShadowQuad> {
        use megu_client_mesh::entity_aux_visuals::{entity_shadow_cell_quads, entity_shadow_scan};
        let mut out = Vec::new();
        let mut boxes: Vec<Aabb> = Vec::new();
        let ambient = crate::lightmap::dimension_ambient_light(self.dimension_kind());
        for (eid, rig, pos, _tracked) in self.entity_render_entries() {
            if out.len() >= MAX_ENTITY_SHADOW_QUADS || !staged.contains(&eid) {
                continue;
            }
            // `render()`: `!entity.isInvisible()` and `shadowRadius > 0`.
            if self
                .world
                .entity_visual_state(eid)
                .is_some_and(|visual| visual.invisible)
            {
                continue;
            }
            let Some(base_radius) = vanilla_entity_shadow_radius(rig.name) else {
                continue;
            };
            if base_radius <= 0.0 {
                continue;
            }
            // `LivingEntityRenderer.getShadowRadius` = field * getScale();
            // `getScale` reads the synced `generic.scale` attribute
            // (`LivingEntity.eb` -> `sanitizeScale`), never a hardcoded
            // baby constant.
            let scale = self
                .world
                .entity_attribute(eid, "minecraft:generic.scale")
                .map(|value| value as f32)
                .unwrap_or(1.0);
            let shadow_opacity = vanilla_entity_shadow_opacity(rig.name);
            let Some(scan) = entity_shadow_scan(pos, camera, base_radius * scale, shadow_opacity)
            else {
                continue;
            };
            let mut cells = 0usize;
            let mut column_cache = None;
            for sz in scan.min[2]..=scan.max[2] {
                for sx in scan.min[0]..=scan.max[0] {
                    for sy in scan.min[1]..=scan.max[1] {
                        if cells >= MAX_ENTITY_SHADOW_CELLS || out.len() >= MAX_ENTITY_SHADOW_QUADS
                        {
                            break;
                        }
                        cells += 1;
                        // `renderShadowPart`: `pos.down()` supplies the
                        // block state; `pos` (the scan cell) supplies the
                        // light query and the quad's Y.
                        let Some(state) = self.world.get_block_state_column_cached(
                            sx,
                            sy - 1,
                            sz,
                            &mut column_cache,
                        ) else {
                            continue;
                        };
                        if state == 0 {
                            continue;
                        }
                        let is_full_cube =
                            self.entity_shadow_cell_is_full_cube(state, sx, sy - 1, sz, &mut boxes);
                        if !is_full_cube {
                            continue;
                        }
                        let raw_light = self.entity_shadow_raw_light(sx, sy, sz);
                        if raw_light <= 3 {
                            continue;
                        }
                        let brightness = crate::lightmap::get_brightness(ambient, raw_light);
                        // `EntityRenderDispatcher.renderShadowPart`: the quad
                        // samples `shadow.png`, which is a **disc**, so a cell
                        // the circle only clips is subdivided on the boundary
                        // instead of taking the cell's mean alpha. Fully
                        // covered cells still emit exactly one quad, and the
                        // `MAX_ENTITY_SHADOW_QUADS` budget below still bounds
                        // the total.
                        for quad in entity_shadow_cell_quads(&scan, [sx, sy, sz], brightness) {
                            if out.len() >= MAX_ENTITY_SHADOW_QUADS {
                                break;
                            }
                            out.push(EntityShadowQuad {
                                entity_id: eid,
                                quad,
                            });
                        }
                    }
                }
            }
        }
        out
    }

    pub(in crate::live_session) fn team_label<'a>(
        &'a self,
        member: &str,
        label: &'a str,
    ) -> (Cow<'a, str>, Option<[u8; 3]>) {
        let Some(team) = self.world.team_for_member(member) else {
            return (Cow::Borrowed(label), None);
        };
        let prefix = nbt_text(&team.info.prefix_nbt).unwrap_or_default();
        let suffix = nbt_text(&team.info.suffix_nbt).unwrap_or_default();
        let color = u32::try_from(team.info.color)
            .ok()
            .and_then(vanilla_team_color);
        (Cow::Owned(format!("{prefix}{label}{suffix}")), color)
    }

    /// Resolve the team and display metadata for a remote, visible entity.
    ///
    /// The label stays borrowed whenever the entity carries no team prefix or
    /// suffix, so the per-frame nametag pass only allocates for the labels it
    /// actually paints.
    pub fn entity_nametag(
        &self,
        eid: i32,
        viewer: &str,
    ) -> Option<(Cow<'_, str>, Option<[u8; 3]>)> {
        if Some(eid) == self.player_entity_id || self.world.camera_entity_id == Some(eid) {
            return None;
        }
        let entity = self.world.entities.get(&eid)?;
        let meta = self.entity_metadata.get(&eid);
        let player = self
            .player_info
            .get(&entity.uuid)
            .and_then(|p| p.name.as_deref());
        let custom = meta
            .filter(|m| m.name_visible == Some(true))
            .and_then(|m| m.custom_name.as_deref());
        let label = player.or(custom)?;
        let uuid;
        let member = if let Some(player) = player {
            player
        } else {
            uuid = scoreboard_uuid(entity.uuid);
            &uuid
        };
        let invisible = meta
            .and_then(|m| m.flags)
            .is_some_and(|flags| flags & 0x20 != 0);
        if invisible
            && !self
                .world
                .team_allows_seeing_invisible_member(member, viewer)
        {
            return None;
        }
        self.world
            .team_shows_nametag(member, viewer)
            .then(|| self.team_label(member, label))
    }

    /// Vanilla 3-D name tags for the frame (`EntityRenderer.renderNameTag`).
    ///
    /// Vanilla owner: `EntityRenderer.shouldShowName` (`gki.b(T)`) plus
    /// `renderNameTag`'s own early-out — `distanceToSqr(entity) > 4096.0`
    /// (64 blocks squared) draws nothing — and the see-through/opaque pass split
    /// that `Entity.isDiscrete()` (the **sneaking** shared flag) selects. Megu
    /// owner: this function is the only place that decides *which* entities get
    /// a world-space plate; [`crate::renderer::nameplate_quads`] owns the
    /// geometry.
    ///
    /// `viewer` is the local player's scoreboard name (team prefix/suffix and
    /// `seeFriendlyInvisibles` resolution), and `camera` is the eye position the
    /// vanilla distance gate measures from.
    ///
    /// Differences from the retired 2-D HUD projection are deliberate: vanilla
    /// has one flat `4096.0` squared gate for every entity (no crouch-narrowed
    /// 32-block range), a crosshair-targeted entity shows its `CustomName` even
    /// when `CustomNameVisible` is off, and an invisible entity stays visible to
    /// a spectator viewer (`Entity.isInvisibleTo`).
    pub fn entity_nameplates(&self, viewer: &str, camera: [f64; 3]) -> Vec<EntityNameplate> {
        let mut out: Vec<EntityNameplate> = Vec::new();
        let spectator_viewer = self.no_physics();
        for (eid, entity) in &self.world.entities {
            if out.len() >= crate::renderer::MAX_ENTITY_NAMEPLATES {
                break;
            }
            if Some(*eid) == self.player_entity_id || self.world.camera_entity_id == Some(*eid) {
                continue;
            }
            let feet = self
                .entity_positions
                .get(eid)
                .copied()
                .unwrap_or(entity.pos);
            let distance_sq = feet
                .iter()
                .zip(camera)
                .map(|(a, b)| (a - b).powi(2))
                .sum::<f64>();
            let meta = self.entity_metadata.get(eid);
            // `LivingEntityRenderer.shouldShowName`: discrete (sneaking,
            // shared flag 1) uses 32 blocks, everything else 64; the check is
            // the strict `< limit*limit` bytecode predicate.
            let discrete = meta
                .and_then(|meta| meta.flags)
                .is_some_and(|flags| flags & 0x02 != 0);
            let limit = if discrete { 32.0_f64 } else { 64.0_f64 };
            if distance_sq >= limit * limit || distance_sq.is_nan() {
                continue;
            }
            let invisible = meta
                .and_then(|meta| meta.flags)
                .is_some_and(|flags| flags & 0x20 != 0);
            if invisible && !spectator_viewer {
                let player_name = self
                    .player_info
                    .get(&entity.uuid)
                    .and_then(|entry| entry.name.as_deref());
                let uuid;
                let member = match player_name {
                    Some(name) => name,
                    None => {
                        uuid = scoreboard_uuid(entity.uuid);
                        &uuid
                    }
                };
                if !self
                    .world
                    .team_allows_seeing_invisible_member(member, viewer)
                {
                    continue;
                }
            }
            let has_custom_name = meta
                .and_then(|meta| meta.custom_name.as_deref())
                .is_some_and(|name| !name.trim().is_empty());
            let custom_visible = meta.is_some_and(|meta| meta.name_visible == Some(true));
            let is_player = self
                .player_info
                .get(&entity.uuid)
                .is_some_and(|entry| entry.name.is_some());
            let crosshair = self.looking_at_entity == Some(*eid);
            // `shouldShowName`: a player always shows, a mob only when
            // `CustomNameVisible`, and any custom-named entity the crosshair
            // rests on.
            let should_show = is_player || custom_visible || (has_custom_name && crosshair);
            if !should_show {
                continue;
            }
            let Some((text, color)) = self.nameplate_label(*eid, viewer, crosshair) else {
                continue;
            };
            let height = self.entity_rigs.get(eid).map_or(1.8f32, |spec| spec.height);
            out.push(EntityNameplate {
                entity_id: *eid,
                text: text.into_owned(),
                anchor: [
                    feet[0],
                    feet[1] + f64::from(height) + crate::renderer::VANILLA_NAME_TAG_VERTICAL_OFFSET,
                    feet[2],
                ],
                // `Entity.isDiscrete()` == `isShiftKeyDown()` == shared flag 1.
                sneaking: meta
                    .and_then(|meta| meta.flags)
                    .is_some_and(|flags| flags & 0x02 != 0),
                text_color: color,
            });
        }
        out.sort_by_key(|a| a.entity_id);
        out
    }

    /// The label one plate paints, reusing [`Self::entity_nametag`] and adding
    /// vanilla's crosshair branch: a `CustomName` that is not
    /// `CustomNameVisible` still shows while the crosshair rests on the entity.
    pub(in crate::live_session) fn nameplate_label(
        &self,
        eid: i32,
        viewer: &str,
        crosshair: bool,
    ) -> Option<(Cow<'_, str>, Option<[u8; 3]>)> {
        if let Some(label) = self.entity_nametag(eid, viewer) {
            return Some(label);
        }
        if !crosshair {
            return None;
        }
        let entity = self.world.entities.get(&eid)?;
        let meta = self.entity_metadata.get(&eid)?;
        let name = meta.custom_name.as_deref()?.trim();
        if name.is_empty() {
            return None;
        }
        let uuid;
        let member = match self
            .player_info
            .get(&entity.uuid)
            .and_then(|entry| entry.name.as_deref())
        {
            Some(player) => player,
            None => {
                uuid = scoreboard_uuid(entity.uuid);
                &uuid
            }
        };
        self.world
            .team_shows_nametag(member, viewer)
            .then(|| self.team_label(member, name))
    }

    /// `Entity.getColor()`'s team half on the client: the scoreboard team's
    /// `ChatFormatting` colour, `None` when the entity has no team or the team
    /// is `ChatFormatting.RESET` (wire colour `-1`).
    pub(in crate::live_session) fn entity_team_color(&self, eid: i32) -> Option<[u8; 3]> {
        let entity = self.world.entities.get(&eid)?;
        let uuid;
        let member = match self
            .player_info
            .get(&entity.uuid)
            .and_then(|entry| entry.name.as_deref())
        {
            Some(name) => name,
            None => {
                // `Entity.getScoreboardName()` is `getStringUUID()` for every
                // non-player entity.
                uuid = scoreboard_uuid(entity.uuid);
                &uuid
            }
        };
        let team = self.world.team_for_member(member)?;
        vanilla_team_color(u32::try_from(team.info.color).ok()?)
    }

    /// Vanilla `Entity.isCurrentlyGlowing()` as the client evaluates it:
    /// `getSharedFlag(6)` (`DATA_SHARED_FLAGS_ID` bit `0x40`) or a scoreboard
    /// team whose colour is not `ChatFormatting.RESET`.
    pub fn is_entity_glowing(&self, eid: i32) -> bool {
        self.entity_metadata
            .get(&eid)
            .and_then(|meta| meta.flags)
            .is_some_and(|flags| flags & shared_flag::SHARED_GLOWING != 0)
            || self.entity_team_color(eid).is_some()
    }

    /// `Entity.getTeamColor()`: the colour the entity's outline is drawn in —
    /// white when the glow is not a team colour.
    pub fn entity_glow_color(&self, eid: i32) -> [u8; 3] {
        self.entity_team_color(eid).unwrap_or([u8::MAX; 3])
    }

    /// Collect the glowing entity ids the entity pass staged into `out`,
    /// sorted by id, returning how many were written.
    ///
    /// `staged` is the draw set the entity/BER pass accepted this refresh, so
    /// an off-screen or gate-rejected mob can never arm the outline chain.
    pub fn glowing_entity_ids_into(
        &self,
        staged: impl IntoIterator<Item = i32>,
        out: &mut Vec<i32>,
    ) -> usize {
        out.clear();
        for eid in staged {
            if self.is_entity_glowing(eid) {
                out.push(eid);
            }
        }
        out.sort_unstable();
        out.dedup();
        out.len()
    }
}
