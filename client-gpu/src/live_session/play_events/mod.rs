// SPDX-License-Identifier: LGPL-3.0-or-later
//! Exhaustive play-event dispatch and its themed handlers.

use super::*;

impl LiveSession {
    pub(in crate::live_session) fn apply_play(
        &mut self,
        event: PlayEvent,
        respawn_data_kept: Option<u8>,
    ) -> Result<(), String> {
        // World-side tracking (chunks, block/light updates, entities, block
        // entities, time/weather, break overlays) is owned by
        // `WorldState::apply_play_event`; session-side concerns stay below.
        if let Some(data_kept) = respawn_data_kept {
            self.world
                .apply_play_event_with_respawn_data(&event, data_kept)?;
        } else {
            self.world.apply_play_event(&event)?;
        }
        // The death tracker sees every play event: `player_combat_kill` /
        // `set_health(<=0)` mark death, `respawn`/`set_health(>0)` and the
        // next `login` clear it.
        self.death.apply(&event);
        // `game_event` id 11 with value 0 is vanilla's immediate
        // respawn: the moment death lands the client re-requests
        // `PERFORM_RESPAWN` — no death screen, no click.
        if self.death.is_dead() && !self.respawn_screen_enabled {
            self.request_respawn();
        }

        match event {
            PlayEvent::EntityEvent { eid, status, .. } => self.on_play_entity_event(eid, status),
            PlayEvent::TabList { .. } => self.on_play_tab_list(),
            PlayEvent::SetPlayerTeam { .. } => self.on_play_player_team(),
            PlayEvent::MapItemData { map_id, .. } => self.on_play_map_item_data(map_id),
            PlayEvent::PlayerCombatEnter => self.on_play_combat_state(),
            PlayEvent::PlayerCombatEnd { .. } => self.on_play_combat_state(),
            PlayEvent::DamageEvent { .. } => self.on_play_combat_state(),
            PlayEvent::JoinGame { entity_id, .. } => self.on_play_join_game(entity_id),
            PlayEvent::Respawn { .. } => self.on_play_respawn(respawn_data_kept),
            PlayEvent::Teleport(teleport) => self.on_play_teleport(teleport),
            PlayEvent::ChunkData(chunk) => self.on_play_chunk_data(chunk),
            PlayEvent::BlockUpdate { pos, state_id } => self.on_play_block_update(pos, state_id),
            PlayEvent::SectionBlocksUpdate(changes) => self.on_play_section_blocks_update(changes),
            PlayEvent::UpdateLight { cx, cz, .. } => self.on_play_update_light(cx, cz),
            PlayEvent::UnloadChunk { cx, cz } => self.on_play_unload_chunk(cx, cz),
            PlayEvent::GameEvent { event, value } => self.on_play_game_event(event, value),
            PlayEvent::BlockChangedAck(sequence) => self.on_play_block_changed_ack(sequence),
            PlayEvent::SetCenterChunk { cx, cz } => self.on_play_set_center_chunk(cx, cz),
            PlayEvent::SetChunkCacheRadius(_) => self.on_play_set_chunk_cache_radius(),
            PlayEvent::AddEntity {
                eid,
                entity_type,
                x,
                y,
                z,
                ..
            } => self.on_play_add_entity(eid, entity_type, x, y, z),
            PlayEvent::RemoveEntities { eids } => self.on_play_remove_entities(eids),
            PlayEvent::MoveEntityPos { eid, .. } => self.on_play_move_entity_pos(eid),
            PlayEvent::MoveEntityPosRot { eid, .. } => self.on_play_move_entity_pos_rot(eid),
            PlayEvent::MoveEntityRot { eid, .. } => self.on_play_move_entity_rot(eid),
            PlayEvent::TeleportEntity { eid, .. } => self.on_play_teleport_entity(eid),
            PlayEvent::SetEquipment { eid, entries } => self.on_play_set_equipment(eid, entries),
            PlayEvent::SetEntityData { eid, raw_entries } => {
                self.on_play_set_entity_data(eid, raw_entries)
            }
            PlayEvent::UpdateMobEffect {
                eid,
                effect_id,
                amplifier,
                duration,
                flags,
            } => self.on_play_update_mob_effect(eid, effect_id, amplifier, duration, flags),
            PlayEvent::RemoveMobEffect { eid, effect_id } => {
                self.on_play_remove_mob_effect(eid, effect_id)
            }
            PlayEvent::HurtAnimation { eid, yaw } => self.on_play_hurt_animation(eid, yaw),
            PlayEvent::SetPassengers {
                vehicle,
                passengers,
            } => self.on_play_set_passengers(vehicle, passengers),
            PlayEvent::MoveVehicle {
                x,
                y,
                z,
                yaw,
                pitch,
            } => self.on_play_move_vehicle(x, y, z, yaw, pitch),
            PlayEvent::TakeItemEntity {
                item_entity,
                player,
                ..
            } => self.on_play_take_item_entity(item_entity, player),
            PlayEvent::RecipeBookUpdate(update) => self.on_play_recipe_book_update(update),
            PlayEvent::OpenScreen {
                window_id,
                menu_type,
                title_nbt,
            } => self.on_play_open_screen(window_id, menu_type, title_nbt),
            PlayEvent::HorseScreenOpen {
                window_id,
                slots,
                entity_id,
            } => self.on_play_horse_screen_open(window_id, slots, entity_id),
            PlayEvent::ContainerClose { window_id: _ } => self.on_play_container_close(),
            PlayEvent::OpenSignEditor { pos, front_side } => {
                self.on_play_open_sign_editor(pos, front_side)
            }
            PlayEvent::OpenBook { hand } => self.on_play_open_book(hand),
            PlayEvent::ContainerSetContent {
                window_id,
                state_id,
                slot_count,
                raw_payload,
            } => self.on_play_container_set_content(window_id, state_id, slot_count, raw_payload),
            PlayEvent::ContainerSetSlot {
                window_id,
                state_id,
                slot,
                raw_item,
            } => self.on_play_container_set_slot(window_id, state_id, slot, raw_item),
            PlayEvent::ContainerSetData {
                window_id,
                property,
                value,
            } => self.on_play_container_set_data(window_id, property, value),
            PlayEvent::PlaceGhostRecipe { window_id, recipe } => {
                self.on_play_place_ghost_recipe(window_id, recipe)
            }
            PlayEvent::SetCarriedItem(slot) => self.on_play_set_carried_item(slot),
            PlayEvent::SetEntityMotion { eid, vx, vy, vz } => {
                self.on_play_set_entity_motion(eid, vx, vy, vz)
            }
            PlayEvent::SetHealth {
                health,
                food,
                saturation,
            } => self.on_play_set_health(health, food, saturation),
            PlayEvent::SetExperience { bar, level, .. } => self.on_play_set_experience(bar, level),
            PlayEvent::SystemChat { text, overlay } => self.on_play_system_chat(text, overlay),
            PlayEvent::SetActionBarText { nbt_bytes } => {
                self.on_play_set_action_bar_text(nbt_bytes)
            }
            PlayEvent::PlayerChat {
                sender,
                index,
                signature,
                text,
                ..
            } => self.on_play_player_chat(sender, index, signature, text),
            PlayEvent::DisguisedChat { text, .. } => self.on_play_disguised_chat(text),
            PlayEvent::CommandSuggestions {
                transaction_id,
                start,
                length,
                matches,
            } => self.on_play_command_suggestions(transaction_id, start, length, matches),
            PlayEvent::ChatCompletions { action, entries } => {
                self.on_play_chat_completions(action, entries)
            }
            PlayEvent::Cooldown { item, ticks } => self.on_play_cooldown(item, ticks),
            PlayEvent::DeleteChat {
                message_index,
                signature,
            } => self.on_play_delete_chat(message_index, signature),
            PlayEvent::ResetChat => self.on_play_reset_chat(),
            PlayEvent::UpdateAdvancements {
                reset,
                advancements,
                removed,
                progress,
            } => self.on_play_update_advancements(reset, advancements, removed, progress),
            PlayEvent::SelectAdvancementsTab { tab } => self.on_play_select_advancements_tab(tab),
            PlayEvent::SetTitle {
                fade_in,
                stay,
                fade_out,
            } => self.on_play_set_title(fade_in, stay, fade_out),
            PlayEvent::SetTitleText { nbt_bytes } => self.on_play_set_title_text(nbt_bytes),
            PlayEvent::SetSubtitleText { nbt_bytes } => self.on_play_set_subtitle_text(nbt_bytes),
            PlayEvent::ClearTitles => self.on_play_clear_titles(),
            PlayEvent::BossEvent {
                uuid,
                action,
                raw_payload,
            } => self.on_play_boss_event(uuid, action, raw_payload),
            PlayEvent::PlayerInfo { actions, entries } => {
                self.on_play_player_info(actions, entries)
            }
            PlayEvent::PlayerInfoRemove { uuids } => self.on_play_player_info_remove(uuids),
            PlayEvent::SetObjective {
                objective,
                mode,
                display_name_nbt,
                render_type,
                number_format_kind,
                ..
            } => self.on_play_set_objective(
                objective,
                mode,
                display_name_nbt,
                render_type,
                number_format_kind,
            ),
            PlayEvent::SetScore {
                owner,
                objective,
                value,
                ..
            } => self.on_play_set_score(owner, objective, value),
            PlayEvent::SetDisplayObjective { slot, objective } => {
                self.on_play_set_display_objective(slot, objective)
            }
            PlayEvent::ResetScore { owner, objective } => {
                self.on_play_reset_score(owner, objective)
            }
            PlayEvent::BlockDestruction { .. } => self.on_play_block_destruction(),
            PlayEvent::Explosion {
                x,
                y,
                z,
                power,
                records,
                knockback,
                block_interaction,
                small_particle_id,
                large_particle_id,
                sound_name,
                sound_id,
            } => self.on_play_explosion(
                x,
                y,
                z,
                power,
                records,
                knockback,
                block_interaction,
                small_particle_id,
                large_particle_id,
                sound_name,
                sound_id,
            ),
            PlayEvent::LevelEvent {
                event, pos, data, ..
            } => self.on_play_level_event(event, pos, data),
            PlayEvent::BlockEvent {
                pos,
                action,
                parameter,
                block_type,
            } => self.on_play_block_event(pos, action, parameter, block_type),
            PlayEvent::LevelParticles {
                particle_id,
                x,
                y,
                z,
                offset_x,
                offset_y,
                offset_z,
                max_speed,
                count,
                ..
            } => self.on_play_level_particles(
                particle_id,
                x,
                y,
                z,
                offset_x,
                offset_y,
                offset_z,
                max_speed,
                count,
            ),
            PlayEvent::PlayerCombatKill { .. } => self.on_play_player_combat_kill(),
            PlayEvent::Transfer { host, port } => self.on_play_transfer(host, port),
            PlayEvent::Ping(id) => self.on_play_ping(id),
            PlayEvent::CookieRequest(key) => self.on_play_cookie_request(key),
            PlayEvent::StoreCookie { key, payload } => self.on_play_store_cookie(key, payload),
            PlayEvent::PlayerAbilities {
                flags,
                flying_speed,
                walking_speed,
            } => self.on_play_player_abilities(flags, flying_speed, walking_speed),
            PlayEvent::ResourcePackPush {
                uuid, forced, url, ..
            } => self.on_play_resource_pack_push(uuid, forced, url),
            PlayEvent::ResourcePackPop { uuid } => self.on_play_resource_pack_pop(uuid),
            PlayEvent::Disconnect(reason) => self.on_play_disconnect(reason),
            PlayEvent::InitializeBorder { .. } => self.on_play_initialize_border(),
            PlayEvent::SetBorderCenter { .. } => self.on_play_set_border_center(),
            PlayEvent::SetBorderSize { .. } => self.on_play_set_border_size(),
            PlayEvent::SetBorderLerpSize { .. } => self.on_play_set_border_lerp_size(),
            PlayEvent::SetBorderWarningDistance { .. } => {
                self.on_play_set_border_warning_distance()
            }
            PlayEvent::SetBorderWarningDelay { .. } => self.on_play_set_border_warning_delay(),
            PlayEvent::SetDefaultSpawnPosition { .. } => self.on_play_set_default_spawn_position(),
            PlayEvent::AwardStats { .. } => self.on_play_award_stats(),
            PlayEvent::ChangeDifficulty { .. } => self.on_play_change_difficulty(),
            PlayEvent::PlayerLookAt {
                anchor,
                target,
                entity,
            } => self.on_play_player_look_at(anchor, target, entity),
            PlayEvent::TickingState { .. } => self.on_play_ticking_state(),
            PlayEvent::TickingStep { .. } => self.on_play_ticking_step(),
            PlayEvent::ServerData { .. } => self.on_play_server_data(),
            PlayEvent::ChunkBatchStart => self.on_play_chunk_batch_start(),
            PlayEvent::ChunkBatchFinished(_) => self.on_play_chunk_batch_finished(),
            PlayEvent::PongResponse { id } => self.on_play_pong_response(id),
            PlayEvent::KeepAlive(..) => {}
            // `WorldState::apply_play_event` owns `head_yaw_deg`; no extra session state.
            PlayEvent::RotateHead { .. } => {}
            PlayEvent::SetTime { .. } => {}
            PlayEvent::BlockEntityData { .. } => {}
            PlayEvent::Animate { eid, animation } => self.on_play_animate(eid, animation),
            PlayEvent::SetSimulationDistance(..) => {}
            // `WorldState::apply_play_event` owns `entity_links` (attach and detach on <= 0).
            PlayEvent::SetEntityLink { .. } => {}
            PlayEvent::UpdateAttributes { .. } => {}
            // `WorldState::apply_play_event` owns `camera_entity_id` per `handleSetCamera`.
            PlayEvent::SetCamera { .. } => {}
            PlayEvent::TagQuery { .. } => {}
            PlayEvent::SetProjectilePower { .. } => {}
            PlayEvent::CustomReportDetails(..) => {}
            PlayEvent::ServerLinks(..) => {}
            PlayEvent::MerchantOffers { window_id, .. } => self.on_play_merchant_offers(window_id),
            PlayEvent::ChunksBiomes { .. } => {}
            PlayEvent::AddExperienceOrb {
                eid,
                x,
                y,
                z,
                amount,
            } => self.on_play_add_experience_orb(eid, x, y, z, i32::from(amount)),
            PlayEvent::BundleDelimiter => {}
            PlayEvent::StartConfiguration => {}
            PlayEvent::UpdateTags { .. } => {}
            // Unknown/unmodeled wire IDs are already recorded via `S2cUnmodeled` in `client-app/src/protocol.rs`.
            PlayEvent::Other(..) => {}
        }
        Ok(())
    }

    pub(in crate::live_session) fn on_play_entity_event(&mut self, eid: i32, status: i8) {
        let is_local = Some(eid) == self.player_entity_id;
        if is_local && (24..=28).contains(&status) {
            self.permission_level = (status - 24) as u8;
            return;
        }
        if status == FIREWORK_EXPLODE_STATUS {
            self.spawn_firework_explosion(eid);
            return;
        }
        let Some(fx) = megu_client::vanilla_fx_facts::vanilla_fx_facts()
            .and_then(|facts| facts.entity_event(status))
        else {
            return;
        };
        if fx.overlay == "totem_activate" && is_local {
            self.screen_effects.display_item_activation();
        }
        let entity_pos = self
            .world
            .entities
            .get(&eid)
            .map(|entity| entity.pos)
            .or_else(|| is_local.then(|| self.pose.map(|pose| pose.feet)).flatten());
        if let Some(sound) = fx.sound.as_deref() {
            let full = if sound.contains(':') {
                sound.to_owned()
            } else {
                format!("minecraft:{sound}")
            };
            if is_local {
                self.emit_global_effect_sound(
                    &full,
                    megu_client::audio_out::SOUND_CATEGORY_PLAYERS,
                    1.0,
                    1.0,
                );
            } else if let Some(pos) = entity_pos {
                self.emit_effect_sound(
                    &full,
                    megu_client::audio_out::SOUND_CATEGORY_NEUTRAL,
                    1.0,
                    1.0,
                    pos.map(|axis| axis as f32),
                );
            }
        }
        if let (Some(particle), Some(pos)) = (fx.particle.as_deref(), entity_pos) {
            if fx.particle_count > 0 {
                self.spawn_fx_particle_burst(
                    particle,
                    pos,
                    fx.particle_count,
                    fx.spread,
                    VanillaParticlePayload::None,
                    None,
                );
            }
        }
    }

    pub(in crate::live_session) fn on_play_tab_list(&mut self) {
        self.sync_hud_tab_list();
        self.bump_hud_revision();
    }

    pub(in crate::live_session) fn on_play_player_team(&mut self) {
        self.sync_hud_players();
        self.bump_hud_revision();
    }

    pub(in crate::live_session) fn on_play_map_item_data(&mut self, map_id: i32) {
        if self.held_map_id() == Some(map_id)
            || self
                .hud
                .held_map
                .as_ref()
                .is_some_and(|map| !self.world.maps.contains_key(&map.id))
        {
            self.sync_hud_map();
            self.bump_hud_revision();
        };
    }

    pub(in crate::live_session) fn on_play_combat_state(&mut self) {
        self.sync_hud_combat();
    }
}

mod combat;
mod entity;
mod inventory;
mod session;
mod vitals;
mod world;
pub(in crate::live_session) use combat::{
    demo_hint_line, GAME_EVENT_ARROW_HIT_PLAYER, GAME_EVENT_CHANGE_GAME_MODE, GAME_EVENT_DEMO,
    GAME_EVENT_ELDER_GUARDIAN_APPEARANCE, GAME_EVENT_ENABLE_RESPAWN_SCREEN,
    GAME_EVENT_NO_RESPAWN_BLOCK, GAME_EVENT_PUFFERFISH_STING, GAME_EVENT_WIN_GAME,
};
