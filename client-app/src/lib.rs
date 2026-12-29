// SPDX-License-Identifier: LGPL-3.0-or-later
//! Standalone native Minecraft 1.21.1 (Protocol 767) client library combining
//! `megu-kernel` and `megu-client-mesh`.
//!
//! - Seamless resume, audio device recovery, and frame-boundary reload coordination.

pub mod audio_out;
pub mod audio_qol;
pub mod cli;
pub mod crash_reporter;
pub mod frame_pacer;
pub mod far_direct_lod;
pub mod friend_client;
pub mod friends_store;
pub mod hardware_profile;
pub mod integrated;
pub mod kinetic_sync;
pub mod level_event_sounds;
pub mod lod;
pub mod mod_assets_meta;
pub mod online_auth;
pub mod protocol;
pub mod recovery;
pub mod render;
pub mod render_graph;
pub mod replay;
pub mod resource_pack;
pub mod seamless_runtime;
pub mod server_list;
pub mod session;
pub mod settings;
pub mod shaderpack_runtime;
pub mod shaders;
pub mod shutdown;
pub mod sim;
pub mod sound_assets;
pub mod spatial_audio;
pub mod vanilla_fx_facts;
pub mod visual_facts;
pub mod voice_client;
pub mod world;
pub mod zip_entries;
pub mod zsh_command_bar;

pub use megu_core::crash_report;
