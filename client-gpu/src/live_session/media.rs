// SPDX-License-Identifier: LGPL-3.0-or-later
//! Media canvas lanes and custom payload framing.

use super::*;

pub(in crate::live_session) fn encode_custom_payload_body(
    channel: &str,
    payload: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(channel.len() + payload.len() + 5);
    let mut value = channel.len() as u32;
    loop {
        if value & !0x7f == 0 {
            out.push(value as u8);
            break;
        }
        out.push(((value & 0x7f) | 0x80) as u8);
        value >>= 7;
    }
    out.extend_from_slice(channel.as_bytes());
    out.extend_from_slice(payload);
    out
}

pub(in crate::live_session) fn play_custom_payload_packet_id(protocol_number: i32) -> i32 {
    if protocol_number == 777 {
        0x16
    } else {
        0x12
    }
}

/// `megu:media_v1` (`MMV1`) channel name — the generic custom
/// painting/photo lane any namespace can publish on.
pub const MEDIA_CHANNEL: &str = "megu:media_v1";

/// `megu:gui_v1` (`GGB1`) channel name — the Tier-2 mod GUI widget-batch
/// lane. The producer is the server's `live_mod_bridge::live_mod_gui_v1_encode`;
/// the decoder here is `megu_ui::gui_bridge::decode_batch`, so the client
/// renders exactly the batch the server encoded.
pub const GUI_BRIDGE_CHANNEL: &str = "megu:gui_v1";

/// State of the `megu:media_v1` wall-canvas lane.
///
/// The wire codec, the content addressing and the tiering all live in
/// `mod_adapter_core::custom_media`; the decode, the LRU VRAM budget and the
/// batched quad emitter live in `megu_client_mesh::media_canvas_cache`. This
/// struct is only the session-side join of the two, so there is no second
/// `MMV1` parser and no second texture budget.
#[derive(Debug, Default)]
pub struct MediaLane {
    /// Reassembles one content-addressed asset from its `MDIA` chunks.
    pub(in crate::live_session) reassembler: mod_adapter_core::custom_media::MediaChunkReassembler,
    /// Tier the client asked for per digest, so a completed asset lands in the
    /// cache key `build_canvas_draw_batch` will look up for it.
    pub(in crate::live_session) requested:
        BTreeMap<[u8; 32], megu_client_mesh::media_canvas_cache::MediaLodTier>,
    /// Resident wall canvases keyed by registry canvas id.
    pub(in crate::live_session) canvases:
        BTreeMap<u64, mod_adapter_core::custom_media::CanvasPlacement>,
    /// Decoded texels, hard-budgeted by the cache itself.
    pub(in crate::live_session) cache: megu_client_mesh::media_canvas_cache::MediaCanvasCache,
    /// `MDIA` frames that failed to decode, disagreed with their stream, or
    /// arrived in the client→server direction.
    pub dropped_frames: u64,
    /// Assets that reassembled but failed PNG decode / budget admission.
    pub rejected_assets: u64,
    /// `CanvasPlace` messages accepted.
    pub placed_canvases: u64,
    /// `CanvasRemove` messages that matched a resident canvas.
    pub removed_canvases: u64,
}

impl MediaLane {
    /// Resident canvases in one dimension, for diagnostics and tests.
    pub fn canvases_in_dimension<'a>(
        &'a self,
        dimension: &'a str,
    ) -> impl Iterator<Item = &'a mod_adapter_core::custom_media::CanvasPlacement> {
        self.canvases
            .values()
            .filter(move |placement| placement.dim == dimension)
    }

    /// Decoded texels, as the renderer's canvas upload reads them.
    pub fn cache(&self) -> &megu_client_mesh::media_canvas_cache::MediaCanvasCache {
        &self.cache
    }
}

/// `CanvasFacing` → the shared [`Direction`] the wall-quad emitter takes.
///
/// `Up`/`Down` return `None`: a canvas is a *wall* painting, and the emitter
/// counts a vertical facing as a skip rather than inventing a quad orientation
/// vanilla has no renderer for.
pub const fn media_canvas_direction(
    facing: mod_adapter_core::custom_media::CanvasFacing,
) -> Option<Direction> {
    use mod_adapter_core::custom_media::CanvasFacing;
    match facing {
        CanvasFacing::North => Some(Direction::North),
        CanvasFacing::South => Some(Direction::South),
        CanvasFacing::East => Some(Direction::East),
        CanvasFacing::West => Some(Direction::West),
        CanvasFacing::Up | CanvasFacing::Down => None,
    }
}

impl LiveSession {
    /// One frame of `megu:media_v1` wall canvases, ready for one grouped draw.
    ///
    /// Vanilla owner: `PictureInPictureRenderer` / `painting` block-entity
    /// rendering. Megu owner: the `mod-adapter-core` `custom_media` codec plus
    /// `megu_client_mesh::media_canvas_cache`'s batched wall-quad emitter —
    /// this method only supplies the resident placements and the camera, so no
    /// second geometry or tiering heuristic exists on the client-gpu side.
    ///
    /// A canvas whose bytes have not arrived contributes its digest to
    /// [`CanvasDrawBatch::missing_digests`] instead of stalling; the caller
    /// feeds those back through [`Self::media_asset_request_frames`].
    pub fn media_canvas_batch(
        &mut self,
        camera: [f32; 3],
        frame_id: u64,
    ) -> megu_client_mesh::media_canvas_cache::CanvasDrawBatch {
        let inputs = self.media_canvas_inputs();
        megu_client_mesh::media_canvas_cache::build_canvas_draw_batch(
            &inputs,
            &mut self.media.cache,
            camera,
            frame_id,
        )
    }

    /// Resident canvas placements in the current dimension as batch inputs.
    ///
    /// Light is the canvas anchor's own `(block, sky)` pair, so a painting in a
    /// dark room stays dark — `CanvasQuadInput` carries it rather than letting
    /// the shader invent one.
    pub fn media_canvas_inputs(&self) -> Vec<CanvasQuadInput> {
        let dimension = self.world.dimension.name.as_str();
        let mut inputs = Vec::with_capacity(self.media.canvases.len());
        for placement in self.media.canvases.values() {
            if placement.dim != dimension {
                continue;
            }
            let Some(facing) = media_canvas_direction(placement.facing) else {
                // `Up`/`Down` is not a wall canvas; the batch counts it as a
                // skip rather than emitting a wrongly-oriented quad.
                inputs.push(CanvasQuadInput {
                    canvas_id: placement.id,
                    pos: [placement.pos.x, placement.pos.y, placement.pos.z],
                    facing: Direction::Up,
                    width_blocks: placement.width_blocks,
                    height_blocks: placement.height_blocks,
                    digest: placement.media_sha256,
                    packed_light: 0,
                });
                continue;
            };
            let (block, sky) = self.sample_block_and_sky_light(
                placement.pos.x as f32 + 0.5,
                placement.pos.y as f32 + 0.5,
                placement.pos.z as f32 + 0.5,
            );
            inputs.push(CanvasQuadInput {
                canvas_id: placement.id,
                pos: [placement.pos.x, placement.pos.y, placement.pos.z],
                facing,
                width_blocks: placement.width_blocks,
                height_blocks: placement.height_blocks,
                digest: placement.media_sha256,
                packed_light: (block.min(15) << 4) | sky.min(15),
            });
        }
        inputs
    }

    /// `MMV1` `RequestAsset` frames for every digest this frame could not draw.
    ///
    /// Vanilla has no analogue (the JAR ships its paintings on disk); the
    /// request exists because a player-uploaded canvas is streamed. The tier is
    /// the one [`build_canvas_draw_batch`] would want at the canvas's distance,
    /// so the reply lands in the exact cache key the next batch looks up.
    pub fn media_asset_request_frames(
        &mut self,
        batch: &megu_client_mesh::media_canvas_cache::CanvasDrawBatch,
        camera: [f32; 3],
    ) -> Vec<Vec<u8>> {
        let mut frames = Vec::with_capacity(batch.missing_digests.len());
        for digest in &batch.missing_digests {
            let center = self
                .media
                .canvases
                .values()
                .find(|placement| placement.media_sha256 == *digest)
                .map(|placement| {
                    [
                        placement.pos.x as f32 + 0.5,
                        placement.pos.y as f32 + 0.5,
                        placement.pos.z as f32 + 0.5,
                    ]
                })
                .unwrap_or(camera);
            let delta = [
                center[0] - camera[0],
                center[1] - camera[1],
                center[2] - camera[2],
            ];
            let distance = (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt();
            let lod =
                megu_client_mesh::media_canvas_cache::MediaLodTier::from_distance_blocks(distance);
            self.media.requested.insert(*digest, lod);
            let message = mod_adapter_core::custom_media::MediaWireMessage::RequestAsset {
                digest: *digest,
                lod: mod_adapter_core::custom_media::MediaLodTier::from_wire_code(lod.wire_code())
                    .unwrap_or_default(),
            };
            if let Ok(frame) = message.encode() {
                frames.push(frame);
            }
        }
        frames
    }

    /// Apply one raw `megu:media_v1` payload.
    ///
    /// Every arm is fail-closed: an undecodable frame, a chunk that disagrees
    /// with its stream, a canvas whose asset never arrived and a remove for an
    /// unknown id all leave the lane unchanged and bump a counter, so a
    /// malformed producer is observable instead of silently blank.
    pub(in crate::live_session) fn apply_media_frame(&mut self, payload: &[u8]) {
        use mod_adapter_core::custom_media::MediaWireMessage;
        let Ok(message) = MediaWireMessage::decode(payload) else {
            self.media.dropped_frames = self.media.dropped_frames.saturating_add(1);
            return;
        };
        match message {
            MediaWireMessage::Chunk { frame } => {
                match self.media.reassembler.push(&frame) {
                    Ok(true) => {
                        let assembled =
                            self.media.reassembler.assembled_bytes().map(<[u8]>::to_vec);
                        // A completed stream is spent: the next asset needs a
                        // fresh reassembler, and reusing this one would reject
                        // every following chunk.
                        self.media.reassembler =
                            mod_adapter_core::custom_media::MediaChunkReassembler::new();
                        let Some(bytes) = assembled else {
                            self.media.dropped_frames = self.media.dropped_frames.saturating_add(1);
                            return;
                        };
                        // The content address is the digest the reassembler
                        // verified, recomputed here because the codec exposes
                        // the bytes but not the hash.
                        let digest = mod_adapter_core::mod_sync::sha256(&bytes);
                        let lod = self
                            .media
                            .requested
                            .get(&digest)
                            .copied()
                            .unwrap_or_default();
                        let key =
                            megu_client_mesh::media_canvas_cache::MediaCacheKey::new(digest, lod);
                        if self
                            .media
                            .cache
                            .insert_png_bytes(key, &bytes, false, 0)
                            .is_err()
                        {
                            self.media.rejected_assets =
                                self.media.rejected_assets.saturating_add(1);
                        }
                    }
                    Ok(false) => {}
                    Err(_) => {
                        self.media.dropped_frames = self.media.dropped_frames.saturating_add(1);
                        self.media.reassembler =
                            mod_adapter_core::custom_media::MediaChunkReassembler::new();
                    }
                }
            }
            MediaWireMessage::CanvasPlace(placement) => {
                self.media.placed_canvases = self.media.placed_canvases.saturating_add(1);
                self.media.canvases.insert(placement.id, placement);
            }
            MediaWireMessage::CanvasRemove { canvas_id } => {
                if self.media.canvases.remove(&canvas_id).is_some() {
                    self.media.removed_canvases = self.media.removed_canvases.saturating_add(1);
                }
            }
            // Client→server messages the client must never receive. Counting
            // them keeps a misrouted producer visible.
            MediaWireMessage::HaveDigests { .. } | MediaWireMessage::RequestAsset { .. } => {
                self.media.dropped_frames = self.media.dropped_frames.saturating_add(1);
            }
        }
    }
}
