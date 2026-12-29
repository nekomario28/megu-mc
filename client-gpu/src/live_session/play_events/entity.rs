// SPDX-License-Identifier: LGPL-3.0-or-later
//! Exhaustive play-event dispatch and its themed handlers.

use super::*;
use megu_client::protocol::EquipmentEntry;

impl LiveSession {
    pub(in crate::live_session) fn on_play_add_entity(
        &mut self,
        eid: i32,
        entity_type: i32,
        x: f64,
        y: f64,
        z: f64,
    ) {
        self.entity_positions.insert(eid, [x, y, z]);
        self.audio.update_entity_position(eid, [x, y, z]);
        if let Ok(type_id) = u16::try_from(entity_type) {
            if let Some(spec) = classify_entity_rig(type_id) {
                // OptiFine CEM: a registered `.jem`/`.jpm` model whose
                // file stem is the un-namespaced entity name overrides
                // the baked rig. Ignored when the pack has no match.
                let cem_name = spec.name.strip_prefix("minecraft:").unwrap_or(spec.name);
                let _ = self.world.animations.bind_entity(eid, cem_name);
                self.entity_rigs.insert(eid, spec);
            }
        }
        if !self.entity_rigs.contains_key(&eid) {
            self.note_unclassified_entity_spawn(eid, entity_type);
        }
        // `FireworkRocketEntity.tick()` at `life == 0` plays
        // `SoundEvents.FIREWORK_ROCKET_LAUNCH` (volume 3, pitch 1) once
        // per rocket, so the entity's own spawn is the trigger.
        if protocol_767_entity_name(entity_type) == Some("minecraft:firework_rocket") {
            self.emit_effect_sound(
                "minecraft:entity.firework_rocket.launch",
                8,
                3.0,
                1.0,
                [x as f32, y as f32, z as f32],
            );
        };
    }

    pub(in crate::live_session) fn on_play_remove_entities(&mut self, eids: Vec<i32>) {
        for eid in &eids {
            self.entity_positions.remove(eid);
            self.audio.remove_entity_position(*eid);
            self.experience_orb_values.remove(eid);
            self.entity_rigs.remove(eid);
            self.entity_equipment.retain(|(e, _), _| e != eid);
            self.entity_metadata.remove(eid);
            self.mob_effects.remove(eid);
        }
    }

    pub(in crate::live_session) fn on_play_move_entity_pos(&mut self, eid: i32) {
        if let Some(tracked) = self.world.entities.get(&eid) {
            self.entity_positions.insert(eid, tracked.pos);
            self.audio.update_entity_position(eid, tracked.pos);
        };
    }

    pub(in crate::live_session) fn on_play_move_entity_pos_rot(&mut self, eid: i32) {
        if let Some(tracked) = self.world.entities.get(&eid) {
            self.entity_positions.insert(eid, tracked.pos);
            self.audio.update_entity_position(eid, tracked.pos);
        };
    }

    pub(in crate::live_session) fn on_play_move_entity_rot(&mut self, eid: i32) {
        if let Some(tracked) = self.world.entities.get(&eid) {
            self.entity_positions.insert(eid, tracked.pos);
            self.audio.update_entity_position(eid, tracked.pos);
        };
    }

    pub(in crate::live_session) fn on_play_teleport_entity(&mut self, eid: i32) {
        if let Some(tracked) = self.world.entities.get(&eid) {
            self.entity_positions.insert(eid, tracked.pos);
            self.audio.update_entity_position(eid, tracked.pos);
        };
    }

    pub(in crate::live_session) fn on_play_set_equipment(
        &mut self,
        eid: i32,
        entries: Vec<EquipmentEntry>,
    ) {
        for entry in &entries {
            match decode_item_stack_components(&entry.item_wire) {
                Ok((stack, _)) => {
                    self.entity_equipment.insert((eid, entry.slot), stack);
                }
                Err(_) => {
                    self.entity_equipment.remove(&(eid, entry.slot));
                }
            }
        }
    }

    pub(in crate::live_session) fn on_play_set_entity_data(
        &mut self,
        eid: i32,
        raw_entries: Vec<u8>,
    ) {
        // Only an entry this packet actually carries may reconcile the
        // local prediction: `ClientboundSetEntityDataPacket` assigns by
        // index, so an unrelated health/air update must not re-apply a
        // stale shared-flags byte over a fresh `try_start_elytra`.
        let mut shared_flags = None;
        let meta = self.entity_metadata.entry(eid).or_default();
        for (index, _ty, value) in parse_entity_metadata(&raw_entries) {
            match (index, value) {
                (0, EntityMetaValue::Byte(flags)) => {
                    meta.flags = Some(flags);
                    shared_flags = Some(flags);
                }
                (1, EntityMetaValue::VarInt(air)) => meta.air = Some(air),
                (2, EntityMetaValue::OptionalText(Some(name)))
                | (2, EntityMetaValue::Text(name)) => {
                    meta.custom_name = Some(name);
                }
                (2, EntityMetaValue::OptionalText(None)) => {
                    meta.custom_name = None;
                }
                (3, EntityMetaValue::Bool(visible)) => {
                    meta.name_visible = Some(visible);
                }
                (6, EntityMetaValue::VarInt(pose)) => meta.pose = Some(pose),
                // `Entity.DATA_TICKS_FROZEN` — the `Int` counter behind
                // `getPercentFrozen()` / `isFullyFrozen()`.
                (meta_index::entity::TICKS_FROZEN, EntityMetaValue::VarInt(ticks)) => {
                    meta.ticks_frozen = Some(ticks)
                }
                (8, EntityMetaValue::Slot(bytes)) => {
                    meta.item_stack = decode_item_stack_components(&bytes)
                        .ok()
                        .map(|(stack, _)| stack);
                }
                (9, EntityMetaValue::Float(health)) => {
                    meta.living_health = Some(health);
                }
                (14, EntityMetaValue::Float(absorption)) => {
                    meta.absorption = Some(absorption);
                }
                (17, EntityMetaValue::VarInt(target)) => {
                    meta.guardian_attack_target = Some(target);
                }
                _ => {}
            }
        }
        // The local player's index-1 air supply drives the HUD
        // bubble row; index-14 extra hearts drive absorption.
        if Some(eid) == self.player_entity_id {
            if let Some(air) = self.entity_metadata.get(&eid).and_then(|m| m.air) {
                self.hud.air = air.clamp(0, 300) as u16;
            }
            if let Some(absorption) = self.entity_metadata.get(&eid).and_then(|m| m.absorption) {
                self.hud.absorption = absorption.max(0.0);
            }
            // Shared flag 7 (0x80) is `Entity.setSharedFlag(7)`, the
            // authoritative half of `LivingEntity.isFallFlying()`:
            // the server's entity data confirms the local
            // `try_start_elytra` prediction or drops a deployment it
            // rejected. The `!onGround()` half is applied by the next
            // physics step, which clears the flag on ground contact.
            if let Some(flags) = shared_flags {
                self.physics_state.elytra_flying = flags & 0x80 != 0;
            }
            // `Entity.tick`'s powder-snow counter is the local
            // player's own `ticksFrozen`; both frost channels
            // (`getPercentFrozen()` for the camera outline,
            // `isFullyFrozen()` for the frozen hearts) read this
            // single value.
            if let Some(ticks) = self
                .entity_metadata
                .get(&eid)
                .and_then(|meta| meta.ticks_frozen)
            {
                self.ticks_frozen = ticks.max(0);
            }
        }
        self.bump_hud_revision();
    }

    pub(in crate::live_session) fn on_play_update_mob_effect(
        &mut self,
        eid: i32,
        effect_id: i32,
        amplifier: i32,
        duration: i32,
        flags: u8,
    ) {
        let effects = self.mob_effects.entry(eid).or_default();
        if effects.len() < 32 || effects.contains_key(&effect_id) {
            // `MobEffectInstance.update` merges into the live
            // instance and keeps its `BlendState`; only a genuinely
            // new effect starts the ramp at `factor = 0`.
            let (blend_factor, blend_factor_previous) =
                effects.get(&effect_id).map_or((0.0, 0.0), |old| {
                    (old.blend_factor, old.blend_factor_previous)
                });
            effects.insert(
                effect_id,
                LiveMobEffect {
                    amplifier,
                    duration,
                    flags,
                    blend_factor,
                    blend_factor_previous,
                },
            );
        }
        if Some(eid) == self.player_entity_id {
            self.sync_hud_status_effects();
        };
    }

    pub(in crate::live_session) fn on_play_remove_mob_effect(&mut self, eid: i32, effect_id: i32) {
        if let Some(effects) = self.mob_effects.get_mut(&eid) {
            effects.remove(&effect_id);
        }
        if Some(eid) == self.player_entity_id {
            self.sync_hud_status_effects();
        };
    }

    pub(in crate::live_session) fn on_play_hurt_animation(&mut self, eid: i32, yaw: f32) {
        if Some(eid) == self.player_entity_id {
            self.hurt_flash_alpha = 1.0;
            self.local_hurt = Some(LocalHurtAnimation {
                yaw_deg: yaw,
                elapsed_secs: 0.0,
            });
        }
    }

    pub(in crate::live_session) fn on_play_set_passengers(
        &mut self,
        vehicle: i32,
        passengers: Vec<i32>,
    ) {
        let local = self.player_entity_id;
        if passengers.iter().any(|id| Some(*id) == local) {
            self.bind_ride(Some(vehicle));
            let hp = self
                .entity_metadata
                .get(&vehicle)
                .and_then(|meta| meta.living_health)
                .filter(|v| v.is_finite() && *v > 0.0);
            self.hud.mount_health = hp.map(|h| (h, h.max(20.0)));
            self.hud.mount_jump_charge = Some(0.0);
            self.hud_revision = self.hud_revision.wrapping_add(1);
        } else if self.riding_vehicle == Some(vehicle) {
            self.bind_ride(None);
            self.hud.mount_health = None;
            self.hud.mount_jump_charge = None;
            self.hud_revision = self.hud_revision.wrapping_add(1);
        };
    }

    pub(in crate::live_session) fn on_play_move_vehicle(
        &mut self,
        x: f64,
        y: f64,
        z: f64,
        yaw: f32,
        pitch: f32,
    ) {
        if !x.is_finite()
            || !y.is_finite()
            || !z.is_finite()
            || !yaw.is_finite()
            || !pitch.is_finite()
        {
            return;
        }
        let Some(vehicle) = self.riding_vehicle else {
            return;
        };
        // `0x31` is the server refusing the mount's move and
        // re-stating the mount's authoritative transform. It moves the
        // mount, never the passenger directly: the seat owns the pose,
        // and a second writer is what made riding jitter.
        self.entity_positions.insert(vehicle, [x, y, z]);
        self.audio.update_entity_position(vehicle, [x, y, z]);
        let _ = self.world.apply_play_event(&PlayEvent::TeleportEntity {
            eid: vehicle,
            x,
            y,
            z,
            yaw,
            pitch,
            on_ground: true,
        });
        self.mount_corrections = self.mount_corrections.wrapping_add(1);
        eprintln!(
            "megu-client movement: mount {vehicle} snapped back to \
             [{x:.3}, {y:.3}, {z:.3}] (correction {})",
            self.mount_corrections
        );
    }

    pub(in crate::live_session) fn on_play_take_item_entity(
        &mut self,
        item_entity: i32,
        player: i32,
    ) {
        // Vanilla plays `entity.item.pickup` on the PLAYERS
        // source at the collecting player — the item position
        // is the closest tracked anchor this client keeps.
        let pos = self
            .entity_positions
            .get(&item_entity)
            .or_else(|| self.entity_positions.get(&player))
            .map(|p| [p[0] as f32, p[1] as f32, p[2] as f32])
            .unwrap_or([0.0; 3]);
        self.emit_effect_sound("minecraft:entity.item.pickup", 7, 0.2, 1.0, pos);
    }

    pub(in crate::live_session) fn on_play_add_experience_orb(
        &mut self,
        eid: i32,
        x: f64,
        y: f64,
        z: f64,
        amount: i32,
    ) {
        if x.is_finite() && y.is_finite() && z.is_finite() {
            self.set_entity_position(eid, [x, y, z]);
        }
        self.set_experience_orb_value(eid, amount);
        if let Some(spec) =
            classify_entity_rig(megu_client_mesh::entity_rig::EXPERIENCE_ORB_ENTITY_TYPE_ID)
        {
            self.entity_rigs.insert(eid, spec);
        }
    }

    pub(in crate::live_session) fn on_play_animate(&mut self, eid: i32, animation: u8) {
        // `WorldState` already owns arm-swing ticks (0/3). Vanilla
        // `ClientPacketListener.handleAnimate` emits tracking crit/enchanted-hit
        // particles for actions 4 and 5.
        let particle_name = match animation {
            4 => "minecraft:crit",
            5 => "minecraft:enchanted_hit",
            _ => return,
        };
        let Some(&pos) = self.entity_positions.get(&eid) else {
            return;
        };
        if !self.within_simulation_distance(pos[0], pos[2]) {
            return;
        }
        let Some(id) = protocol_table().registry_id("minecraft:particle_type", particle_name)
        else {
            return;
        };
        let Ok(protocol_id) = u8::try_from(id) else {
            return;
        };
        let seed = self.next_particle_seed(pos);
        self.vanilla_particles.spawn_protocol(
            protocol_id,
            [pos[0] as f32, pos[1] as f32, pos[2] as f32],
            [0.0; 3],
            seed,
            VanillaParticlePayload::None,
        );
    }
}
