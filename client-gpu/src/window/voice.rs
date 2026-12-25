// SPDX-License-Identifier: LGPL-3.0-or-later
//! Proximity voice: relay resolution, connect retry/backoff and mic mute.

use super::*;

/// Stable audio-runtime channel key for one proximity-voice speaker.
///
/// `AudioRuntime::push_voice_pcm` mixes per `u64` sender id while `VCR1`
/// identifies a speaker by its 16-byte profile uuid, so the uuid folds down to
/// one key through FNV-1a: all sixteen bytes mix, and the key is deterministic
/// per speaker for the life of the process — never a counter that would hand one
/// player's stream to another after a reconnect. The mixer keys streams by this
/// hash alone, so a hostile server that mints uuids can still force a collision;
/// the consequence is two speakers sharing a mix channel, not a trust boundary.
pub(in crate::window) fn voice_sender_hash(uuid: &[u8; 16]) -> u64 {
    const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    uuid.iter().fold(FNV_OFFSET_BASIS, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(FNV_PRIME)
    })
}

/// Retry cadence after a failed `VCR1` connect (bind error) or a relay that
/// refused this session's secret.
///
/// Long enough that a broken relay costs one attempt per window instead of
/// spawning a capture child every frame, short enough that a transient failure
/// heals without a settings flip.
pub(in crate::window) const VOICE_RETRY_BACKOFF: Duration = Duration::from_secs(10);

/// Floor between two `Vcr1VoiceClient::connect` attempts, whatever asked for the
/// reconnect — the first attempt, a backoff retry or a re-keyed notice.
///
/// `connect` binds a UDP socket *and* forks the microphone backend, so a server
/// churning `VCFG` notices (or any caller loop) must not turn into one
/// fork+kill per frame.
pub(in crate::window) const VOICE_MIN_CONNECT_INTERVAL: Duration = Duration::from_secs(1);

/// Failed connect attempts against the same relay identity before the lane stops
/// retrying.
///
/// Neither a refused secret nor an unbindable relay address heals by retrying,
/// so after this many attempts the lane goes quiet until the server sends a
/// different notice or the player flips the setting, instead of re-forking the
/// microphone backend and re-toasting a failure every backoff window forever.
pub(in crate::window) const VOICE_MAX_FAILED_ATTEMPTS: u8 = 3;

impl GpuApp {
    /// Leave proximity voice: shut the `VCR1` client down and drop it.
    ///
    /// `Vcr1VoiceClient::shutdown` closes the session and swaps the capture
    /// source for the null backend, which reaps a `pw-cat`/`parec`/`arecord`
    /// child; dropping the client then releases the non-blocking UDP socket.
    /// Called for every path that leaves the lane — the setting flipped off, no
    /// live session, or a session that no longer offers a relay — so neither the
    /// socket nor the microphone subprocess can outlive the reason it existed.
    pub(in crate::window) fn shutdown_proximity_voice(&mut self) {
        self.voice_ptt_held = false;
        if let Some(mut client) = self.voice_client.take() {
            client.shutdown();
        }
    }

    /// Forget the recorded connect failure and its retry schedule, so the next
    /// frame attempts a session again.
    ///
    /// The failure tally survives: an elapsed backoff opens the gate for the
    /// *next* attempt, and that attempt still counts toward
    /// [`VOICE_MAX_FAILED_ATTEMPTS`]. Only [`Self::clear_voice_connect_failure`]
    /// — a new relay identity, a new session or a settings flip — starts the
    /// tally over.
    fn forget_voice_connect_failure(&mut self) {
        self.voice_connect_failed_port = None;
        self.voice_connect_failed_secret = None;
        self.voice_connect_retry_at = None;
    }

    /// [`Self::forget_voice_connect_failure`] plus the failure tally: the reason
    /// to retry changed, so the count starts over.
    pub(in crate::window) fn clear_voice_connect_failure(&mut self) {
        self.forget_voice_connect_failure();
        self.voice_failed_attempts = 0;
    }

    /// The three facts a `VCR1` `Auth` needs, or `None` until the session has
    /// them all: the server's `megu:voice_v1` notice, the resolved UDP relay
    /// address (honoring an explicit numeric `voice_relay_addr` override from
    /// `ClientSettings` when set, else the game host's peer IP + advertised
    /// UDP port), and this player's uuid. Owned copies, so a caller's
    /// `&mut self.live` borrow stays free.
    fn resolve_voice_relay(&self) -> Option<(VoiceConfigNotice, SocketAddr, [u8; 16])> {
        let live = self.live.as_ref()?;
        let notice = live.voice_config()?;
        let uuid = live.local_player_uuid_bytes()?;
        let override_addr = self.persisted_settings.voice_relay_addr.trim();
        let relay_addr = if !override_addr.is_empty() {
            override_addr
                .parse::<SocketAddr>()
                .ok()
                .or_else(|| live.server_peer_ip().map(|ip| SocketAddr::new(ip, notice.udp_port)))?
        } else {
            SocketAddr::new(live.server_peer_ip()?, notice.udp_port)
        };
        Some((notice, relay_addr, uuid))
    }

    /// Drive the opt-in `VCR1` proximity-voice lane for one frame.
    ///
    /// Pure vanilla default OFF: with `proximity_voice_enabled` false this
    /// returns before a socket is bound, a capture child is spawned or a
    /// [`Vcr1VoiceClient`] exists, and a flip from on to off shuts the client
    /// down and drops it right here. When the setting is on, the client is
    /// created only once the server has sent a `megu:voice_v1` notice, the game
    /// peer's IP is known and the local uuid is resolved — the three facts a
    /// `VCR1` `Auth` needs, each transported rather than guessed.
    pub(in crate::window) fn tick_proximity_voice(&mut self) {
        let audio = self.ui.settings.audio.clone();
        if audio.proximity_voice_enabled != self.voice_enabled_applied {
            self.voice_enabled_applied = audio.proximity_voice_enabled;
            // A flip ends the current hold, forgets the failed attempt and
            // registers the channel again: the next attempt belongs to a new
            // setting state.
            self.voice_ptt_held = false;
            self.clear_voice_connect_failure();
            self.voice_channel_announced = false;
        }
        if !audio.proximity_voice_enabled || self.live.is_none() {
            self.shutdown_proximity_voice();
            return;
        }
        if !self.voice_channel_announced {
            // Announce the channel over the game connection. The relay's own
            // join burst carries the notice today, but the registration is what
            // puts this peer in the server's `megu:*` capability set — the same
            // channel-negotiation model claims, portals and distant LOD use. A
            // vanilla server ignores it, so the lane simply stays idle. `false`
            // means "not playing yet, or the worker queue is full": retry.
            self.voice_channel_announced = self
                .live
                .as_ref()
                .is_some_and(|live| live.advertise_voice_channel());
        }
        // A modal that opened without releasing gameplay controls (the chat
        // bar is the one that never calls `clear_gameplay_controls`) still
        // must not keep the microphone open.
        if self.has_gameplay_modal() {
            self.voice_ptt_held = false;
        }
        let relay = self.resolve_voice_relay();
        // A notice that moved (rotated secret, new relay port, changed earshot)
        // invalidates the live session: its `Auth` is bound to the old one, so
        // the client is rebuilt below from whatever the session holds now
        // instead of retrying a stale secret forever.
        if let (Some((notice, relay_addr, uuid)), Some(client)) = (relay, self.voice_client.as_ref()) {
            let config = *client.config();
            if config.relay_addr != relay_addr
                || config.secret != notice.secret
                || config.player_uuid != uuid
                || config.max_distance.to_bits() != notice.max_distance.to_bits()
                || config.whisper_distance.to_bits() != notice.whisper_distance.to_bits()
            {
                // The session is bound to the facts it was built from, so the
                // teardown is immediate; the reconnect that follows is still
                // paced by `VOICE_MIN_CONNECT_INTERVAL`, which is what keeps a
                // notice that churns from forking a capture child every frame.
                // The hold survives: this is a network event, not a key event.
                let ptt_held = self.voice_ptt_held;
                self.shutdown_proximity_voice();
                self.voice_ptt_held = ptt_held;
                self.clear_voice_connect_failure();
            }
        }
        if self.voice_client.is_some() {
            let mut session_state = VoiceConnectionState::Disconnected;
            if let Some(client) = self.voice_client.as_mut() {
                client.set_push_to_talk(audio.voice_push_to_talk);
                let frames = client.pump(
                    Instant::now(),
                    self.voice_ptt_held,
                    audio.voice_mic_muted,
                    audio.voice_whisper,
                );
                session_state = client.state();
                if session_state == VoiceConnectionState::Connected {
                    // The relay accepted this secret: the identity is good, so a
                    // later failure starts from a clean tally instead of
                    // inheriting an older run of bad attempts.
                    self.voice_failed_attempts = 0;
                }
                let max_distance = client.config().max_distance;
                if let Some(live) = self.live.as_mut() {
                    for frame in frames {
                        // Proximity audio pans on the speaker's live world
                        // position; a channel delivery has no world origin, and
                        // an off-screen speaker falls back to centered
                        // distance-attenuated playback rather than panning
                        // against a guessed origin.
                        let pos = if matches!(frame.group, VoiceGroupKind::Open) {
                            live.player_position_by_uuid(&frame.sender_uuid)
                        } else {
                            None
                        };
                        let pushed = live.push_voice_pcm(
                            voice_sender_hash(&frame.sender_uuid),
                            Arc::from(frame.samples),
                            pos,
                            frame.distance_sq,
                            max_distance,
                            frame.whispering,
                            // The `voice` bus gain and the master limiter are
                            // the audio runtime's, so the per-frame gain stays
                            // unity.
                            1.0,
                        );
                        if !pushed {
                            // A saturated audio command ring (or no mix thread)
                            // drops the frame instead of blocking the frame
                            // loop; the count keeps that observable.
                            self.voice_frames_dropped = self.voice_frames_dropped.saturating_add(1);
                        }
                    }
                }
            }
            if session_state == VoiceConnectionState::Rejected {
                // The relay refused this session's secret. The client would
                // otherwise keep its UDP socket and its capture child alive
                // while sending nothing, so the lane is torn down. A refusal
                // does not heal by retrying, so the attempt is counted and the
                // lane goes quiet once the cap is reached.
                self.shutdown_proximity_voice();
                self.voice_connect_failed_port = relay.map(|(notice, _, _)| notice.udp_port);
                self.voice_connect_failed_secret = relay.map(|(notice, _, _)| notice.secret);
                self.voice_failed_attempts = self.voice_failed_attempts.saturating_add(1);
                if self.voice_failed_attempts >= VOICE_MAX_FAILED_ATTEMPTS {
                    self.voice_connect_retry_at = None;
                    self.status_line(format!(
                        "Proximity voice: the relay keeps refusing this session's secret ({} attempts, port {})",
                        self.voice_failed_attempts,
                        self.voice_connect_failed_port.unwrap_or_default()
                    ));
                } else {
                    self.voice_connect_retry_at = Some(Instant::now() + VOICE_RETRY_BACKOFF);
                    self.status_line("Proximity voice: the relay refused this session's secret");
                }
            }
            return;
        }
        let Some((notice, relay_addr, uuid)) = relay else {
            return;
        };
        // One attempt per backoff window *per relay identity*: a persistent bind
        // failure or a refused secret is retried on `VOICE_RETRY_BACKOFF`
        // instead of opening a socket and spawning a capture child every frame.
        // A different port or a rotated secret is a new identity and is tried at
        // once; the same identity that already exhausted its rejections waits for
        // the server rather than toasting a refusal forever.
        let failed_here = self.voice_connect_failed_port == Some(notice.udp_port)
            && self.voice_connect_failed_secret == Some(notice.secret);
        if failed_here {
            match self.voice_connect_retry_at {
                Some(retry_at) if Instant::now() < retry_at => return,
                Some(_) => self.forget_voice_connect_failure(),
                None => return,
            }
        } else {
            self.clear_voice_connect_failure();
        }
        // `connect` forks the microphone backend and binds a socket, so even a
        // legitimate rebuild waits out the interval.
        if self
            .voice_last_connect_at
            .is_some_and(|at| at.elapsed() < VOICE_MIN_CONNECT_INTERVAL)
        {
            return;
        }
        self.voice_last_connect_at = Some(Instant::now());
        let mut config = VoiceClientConfig::from_notice(&notice, relay_addr, uuid);
        config.push_to_talk = audio.voice_push_to_talk;
        match Vcr1VoiceClient::connect(config) {
            Ok(client) => {
                // A bound socket is not an accepted secret — the relay answers
                // `AuthAck` or `Rejected` later — so the failure tally survives
                // until a session actually authenticates.
                self.voice_client = Some(client);
                self.forget_voice_connect_failure();
            }
            Err(error) => {
                self.voice_connect_failed_port = Some(notice.udp_port);
                self.voice_connect_failed_secret = Some(notice.secret);
                self.voice_failed_attempts = self.voice_failed_attempts.saturating_add(1);
                if self.voice_failed_attempts >= VOICE_MAX_FAILED_ATTEMPTS {
                    // A relay address that never binds is not going to heal on
                    // its own: stop re-forking the capture backend and wait for a
                    // different notice (or a flip) instead of toasting forever.
                    self.voice_connect_retry_at = None;
                    self.status_line(format!(
                        "Proximity voice relay {relay_addr} unavailable after {} attempts: {error}",
                        self.voice_failed_attempts
                    ));
                } else {
                    self.voice_connect_retry_at = Some(Instant::now() + VOICE_RETRY_BACKOFF);
                    self.status_line(format!(
                        "Proximity voice relay {relay_addr} unavailable: {error}",
                    ));
                }
            }
        }
    }

    /// `KEYBIND_VOICE_MUTE` — flip the microphone mute the Audio page's
    /// `Microphone` row owns.
    ///
    /// The UI field is the live truth the frame reads, so the change takes
    /// effect on the next [`Self::tick_proximity_voice`]; the `megu-client.toml`
    /// mirror is what survives a restart, exactly like a row click.
    pub(in crate::window) fn toggle_voice_mic_mute(&mut self) {
        let muted = !self.ui.settings.audio.voice_mic_muted;
        self.ui.settings.audio.voice_mic_muted = muted;
        self.persisted_settings.voice_mic_muted = muted;
        self.settings_save_guard.mark_dirty();
        if let Err(err) = self
            .settings_save_guard
            .flush_if_dirty(&self.persisted_settings, &self.settings_path)
        {
            self.status_line(format!("Voice mute save: {err}"));
        }
    }
}
