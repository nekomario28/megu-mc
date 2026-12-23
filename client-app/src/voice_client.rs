// SPDX-License-Identifier: LGPL-3.0-or-later
//! Clean-room, zero-extra-dependency proximity-voice client core for the
//! `VCR1` UDP relay ([`megu_proto::voice_relay`]).
//!
//! The server side of voice chat already exists as a pure-`std` relay: a
//! client authenticates once with a per-session secret, streams opaque audio
//! frames upward, and receives one `PlayerSound` per recipient carrying the
//! exact squared sender distance (or a group-channel delivery). This module is
//! the matching client half, split the same way — a sans-IO decision core
//! ([`Vcr1VoiceClient::pump`]) over a thin non-blocking `UdpSocket`, plus two
//! pluggable edges so no test needs real hardware:
//!
//! * [`VoiceCodec`] — the audio frame codec. [`AdpcmVoiceCodec`] packs one
//!   20 ms / 960-sample mono frame into 488 bytes of IMA-ADPCM (4-bit,
//!   adaptive step), i.e. ~24.4 kB/s per speaker inside the relay's
//!   `MAX_OPUS_PAYLOAD_BYTES` (1363 B) budget. The relay treats the payload as
//!   opaque, so a clean-room codec needs no Opus encoder, no C library and no
//!   new crate.
//! * [`VoiceCaptureSource`] — 48 kHz mono microphone frames.
//!   [`SubprocessMicCapture`] streams from the platform's own capture tool
//!   (`pw-cat`, `parec`, `arecord`) the way [`crate::audio_out`] streams to
//!   `pw-cat`/`paplay`/`aplay`, and falls back to [`NullCapture`] with one
//!   diagnostic line instead of failing silently.
//!
//! Decoded frames are for
//! [`crate::audio_out::AudioRuntime::push_voice_pcm`], which mixes them on the
//! vanilla `Voice` source (bus 9) through the real-time mix thread — so the
//! player's `Voice` and `Master` sliders and the vanilla linear distance law
//! apply to live voice, not just to sounds admitted after the last slider drag.
//!
//! ## Wire behaviour owned here
//!
//! * `Auth` on connect, retried every `AUTH_RETRY_INTERVAL` up to
//!   `MAX_AUTH_ATTEMPTS` times while [`VoiceConnectionState::Authenticating`];
//!   silence beyond that fails the session closed as
//!   [`VoiceConnectionState::Rejected`] instead of retrying forever.
//! * `KeepAlive` every `KEEPALIVE_INTERVAL` once authenticated, with the
//!   nonce echoed back by `KeepAliveAck`.
//! * `MicFrame` only while authenticated and gated open by [`MicGate`] —
//!   push-to-talk or RMS voice activity with a [`MicGate::HANGOVER_FRAMES`]
//!   hangover, and never while muted.
//! * At most `MAX_DATAGRAMS_PER_PUMP` received datagrams and
//!   `MAX_MIC_FRAMES_PER_PUMP` captured frames per [`Vcr1VoiceClient::pump`],
//!   so a flood on either edge cannot stall the game loop. Malformed or
//!   out-of-sequence datagrams are counted and dropped.

use std::collections::{BTreeMap, VecDeque};
use std::io::Read;
use std::net::{SocketAddr, UdpSocket};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use megu_proto::voice_relay::{
    decode_packet, encode_packet, VoiceConfigNotice, VoiceGroupKind, VoicePacket,
    MAX_VOICE_DATAGRAM_BYTES,
};

/// Sample rate of every voice frame on both edges: microphone capture,
/// [`AdpcmVoiceCodec`], the `VCR1` payload and
/// [`crate::sound_assets::MIX_SAMPLE_RATE`]'s `Voice` bus all agree on 48 kHz, so a
/// decoded frame is mixed by direct sample copy with no resampling.
pub const VOICE_SAMPLE_RATE: u32 = 48_000;

/// Samples in one voice frame: 20 ms of mono audio. Matches the 20 ms packet
/// time every low-latency voice codec uses, and is small enough that a lost
/// datagram costs one syllabic fragment rather than a word.
pub const VOICE_FRAME_SAMPLES: usize = 960;

/// Magic prefix of a [`AdpcmVoiceCodec`] payload (`"MA1\0"`): the frame the
/// relay forwards verbatim, so a foreign payload sharing the port fails closed
/// on this check instead of being decoded as noise.
pub const VOICE_ADPCM_MAGIC: [u8; 4] = *b"MA1\0";

/// Bytes before the packed nibbles: `magic(4) + predictor(2, big-endian i16) +
/// step_index(1) + flags(1)`.
pub const VOICE_ADPCM_HEADER_BYTES: usize = 8;

/// Exact encoded length of one [`VOICE_FRAME_SAMPLES`] frame — the 8-byte header
/// plus two 4-bit samples per byte.
pub const VOICE_ADPCM_FRAME_BYTES: usize = VOICE_ADPCM_HEADER_BYTES + VOICE_FRAME_SAMPLES / 2;

/// Bytes per second one speaking client costs on the wire
/// (`VOICE_ADPCM_FRAME_BYTES` × 50 frames/s = 24 400 B/s).
pub const VOICE_ADPCM_BYTES_PER_SEC: usize =
    VOICE_ADPCM_FRAME_BYTES * (VOICE_SAMPLE_RATE as usize / VOICE_FRAME_SAMPLES);

/// [`AdpcmVoiceCodec`] flag bit: the frame was gated open by the microphone gate
/// (voice activity or push-to-talk). Informational for a peer's HUD; the decoder
/// accepts it either way.
pub const VOICE_ADPCM_FLAG_VAD_ACTIVE: u8 = 0x01;

/// Flag bits a decoder understands. Any other bit fails the frame closed, so a
/// future revision cannot be silently mis-decoded by an older client.
const VOICE_ADPCM_KNOWN_FLAGS: u8 = VOICE_ADPCM_FLAG_VAD_ACTIVE;

/// Highest valid IMA-ADPCM step-table index (`VOICE_ADPCM_STEP_TABLE` length
/// minus one). An encoded index above it is a corrupt frame, never clamped:
/// clamping would decode attacker-chosen gain into the mix.
const VOICE_ADPCM_MAX_STEP_INDEX: u8 = 88;

/// IMA-ADPCM step sizes: the adaptive quantization step for each of the 89 step
/// indices. This is the codec's own state table (the algorithm), not content
/// data — the same way an FFT twiddle factor is code.
const VOICE_ADPCM_STEP_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

/// Step-index adjustment per 4-bit nibble: the adaptation rule that makes the
/// step track the signal's short-term slope.
const VOICE_ADPCM_INDEX_TABLE: [i8; 16] = [
    -1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8,
];

/// Captured frames buffered per capture source before the oldest is dropped:
/// 8 × 20 ms = 160 ms of slack for a scheduler hiccup, and a hard bound so a
/// stalled consumer can never grow capture memory.
pub const MAX_CAPTURE_FRAMES: usize = 8;

/// `KeepAlive` period once authenticated. The relay only needs the binding
/// refreshed far below any NAT timeout; 5 s costs two 30-byte datagrams per 5 s.
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(5);

/// `Auth` retry period while [`VoiceConnectionState::Authenticating`] — plus
/// [`MAX_AUTH_ATTEMPTS`] total attempts before the session fails closed, so a
/// relay that never answers cannot make the client re-Auth forever.
const AUTH_RETRY_INTERVAL: Duration = Duration::from_secs(2);

/// `Auth` datagrams sent before a session is declared
/// [`VoiceConnectionState::Rejected`].
const MAX_AUTH_ATTEMPTS: u32 = 5;

/// Received datagrams handled per [`Vcr1VoiceClient::pump`].
const MAX_DATAGRAMS_PER_PUMP: usize = 64;

/// Captured frames encoded per [`Vcr1VoiceClient::pump`] — a whole 160 ms of
/// backlog is at most 8, so one pump can drain the queue without unbounded work
/// on a pathological catch-up.
const MAX_MIC_FRAMES_PER_PUMP: usize = MAX_CAPTURE_FRAMES;

/// Live remote speakers tracked at once. Beyond this the least-recently-heard
/// speaker is evicted, so a flood of forged `sender_uuid`s cannot grow client
/// state without bound.
pub const MAX_SPEAKERS: usize = 64;

/// A speaker that has been silent this long is forgotten — its stream stops
/// counting as an active speaker and its sequence state is dropped.
const SPEAKER_TIMEOUT: Duration = Duration::from_secs(10);

/// Receive buffer for one datagram. Larger than [`MAX_VOICE_DATAGRAM_BYTES`] so
/// an oversized datagram is rejected on its true length by `decode_packet`
/// rather than on a truncation artifact.
const RECV_BUF_BYTES: usize = MAX_VOICE_DATAGRAM_BYTES + 1;

// ---------------------------------------------------------------------------
// Audio codec
// ---------------------------------------------------------------------------

/// One frame codec for the `VCR1` payload. The relay never looks inside the
/// bytes, so a codec is free to be anything both ends agree on; the trait keeps
/// [`Vcr1VoiceClient`] independent of which one is installed.
pub trait VoiceCodec: Send + Sync {
    /// Backend label for diagnostics (`"adpcm"`).
    fn name(&self) -> &'static str;
    /// Encoded length of one frame, in bytes.
    fn encoded_len(&self) -> usize;
    /// Encode exactly [`VOICE_FRAME_SAMPLES`] normalized samples. `None` when the
    /// input is the wrong length.
    fn encode(&self, samples: &[f32], vad_active: bool) -> Option<Vec<u8>>;
    /// Decode one frame into exactly [`VOICE_FRAME_SAMPLES`] normalized samples,
    /// or `None` for anything that is not a frame this codec wrote.
    fn decode(&self, payload: &[u8]) -> Option<Vec<f32>>;
}

/// Clean-room IMA-ADPCM 4-bit mono at 48 kHz: 960 samples → 488 bytes.
///
/// Layout: `magic(4) + predictor(2 BE) + step_index(1) + flags(1)` then 480 bytes
/// of nibbles, high nibble first. The predictor seeds the decoder's running
/// sample value, the step index seeds its adaptive step; both are replayed
/// exactly by [`VoiceCodec::decode`], so the encoder's reconstruction and the
/// decoder's output are the same sequence of integers.
#[derive(Clone, Copy, Debug, Default)]
pub struct AdpcmVoiceCodec;

impl AdpcmVoiceCodec {
    /// The codec. A unit struct — constructing it allocates nothing, so it costs
    /// the same as a constant.
    pub const fn new() -> Self {
        Self
    }
}

impl VoiceCodec for AdpcmVoiceCodec {
    fn name(&self) -> &'static str {
        "adpcm"
    }

    fn encoded_len(&self) -> usize {
        VOICE_ADPCM_FRAME_BYTES
    }

    fn encode(&self, samples: &[f32], vad_active: bool) -> Option<Vec<u8>> {
        if samples.len() != VOICE_FRAME_SAMPLES {
            return None;
        }
        let mut out = vec![0u8; VOICE_ADPCM_FRAME_BYTES];
        out[..4].copy_from_slice(&VOICE_ADPCM_MAGIC);
        let mut predictor = quantize(samples[0]);
        // The frame opens with a step sized to the signal's first slope: from a
        // cold index 0 (step 7) a loud frame spends ~15 samples climbing the
        // table, which is an audible click once per 20 ms. The estimate removes
        // it and costs 128 comparisons.
        let mut step_index = estimate_step_index(samples);
        out[4..6].copy_from_slice(&predictor.to_be_bytes());
        out[6] = step_index;
        out[7] = if vad_active {
            VOICE_ADPCM_FLAG_VAD_ACTIVE
        } else {
            0
        };
        for (i, sample) in samples.iter().enumerate() {
            let nibble = encode_nibble(quantize(*sample), &mut predictor, &mut step_index);
            let at = VOICE_ADPCM_HEADER_BYTES + i / 2;
            if i % 2 == 0 {
                out[at] = nibble << 4;
            } else {
                out[at] |= nibble;
            }
        }
        Some(out)
    }

    fn decode(&self, payload: &[u8]) -> Option<Vec<f32>> {
        if payload.len() != VOICE_ADPCM_FRAME_BYTES {
            return None;
        }
        if payload[..4] != VOICE_ADPCM_MAGIC {
            return None;
        }
        let mut predictor = i16::from_be_bytes([payload[4], payload[5]]);
        let mut step_index = payload[6];
        if step_index > VOICE_ADPCM_MAX_STEP_INDEX {
            return None;
        }
        if payload[7] & !VOICE_ADPCM_KNOWN_FLAGS != 0 {
            return None;
        }
        let mut out = Vec::with_capacity(VOICE_FRAME_SAMPLES);
        for byte in &payload[VOICE_ADPCM_HEADER_BYTES..] {
            for nibble in [byte >> 4, byte & 0x0F] {
                let step = VOICE_ADPCM_STEP_TABLE[usize::from(step_index)];
                let delta = expand_nibble(nibble, step);
                let next = if nibble & 8 != 0 {
                    i32::from(predictor) - delta
                } else {
                    i32::from(predictor) + delta
                };
                predictor = clamp_sample(next);
                step_index = clamp_step_index(
                    i32::from(step_index) + i32::from(VOICE_ADPCM_INDEX_TABLE[usize::from(nibble)]),
                );
                out.push(dequantize(predictor));
            }
        }
        Some(out)
    }
}

/// Encode one sample against the running `(predictor, step_index)` state,
/// advancing it exactly as the decoder will.
fn encode_nibble(sample: i16, predictor: &mut i16, step_index: &mut u8) -> u8 {
    let step = VOICE_ADPCM_STEP_TABLE[usize::from(*step_index)];
    let diff = i32::from(sample) - i32::from(*predictor);
    let mut magnitude = diff.abs();
    let mut nibble = 0u8;
    if magnitude >= step {
        nibble |= 4;
        magnitude -= step;
    }
    let half = step >> 1;
    if magnitude >= half {
        nibble |= 2;
        magnitude -= half;
    }
    if magnitude >= (step >> 2) {
        nibble |= 1;
    }
    if diff < 0 {
        nibble |= 8;
    }
    let delta = expand_nibble(nibble, step);
    let next = if nibble & 8 != 0 {
        i32::from(*predictor) - delta
    } else {
        i32::from(*predictor) + delta
    };
    *predictor = clamp_sample(next);
    *step_index = clamp_step_index(
        i32::from(*step_index) + i32::from(VOICE_ADPCM_INDEX_TABLE[usize::from(nibble)]),
    );
    nibble
}

/// Reconstruction magnitude of one nibble at `step` — shared by the encoder and
/// the decoder so their state evolution cannot drift apart.
fn expand_nibble(nibble: u8, step: i32) -> i32 {
    let mut delta = step >> 3;
    if nibble & 1 != 0 {
        delta += step >> 2;
    }
    if nibble & 2 != 0 {
        delta += step >> 1;
    }
    if nibble & 4 != 0 {
        delta += step;
    }
    delta
}

/// Nearest step-table index to the frame's mean absolute first difference — the
/// smallest step that can track the opening slope.
fn estimate_step_index(samples: &[f32]) -> u8 {
    let window = samples.len().min(128);
    if window < 2 {
        return 0;
    }
    let mut sum = 0.0f64;
    for pair in samples[..window].windows(2) {
        let a = if pair[0].is_finite() {
            f64::from(pair[0])
        } else {
            0.0
        };
        let b = if pair[1].is_finite() {
            f64::from(pair[1])
        } else {
            0.0
        };
        sum += (b - a).abs();
    }
    let mean = (sum / (window - 1) as f64) * 32_767.0;
    let mut best_index = 0usize;
    let mut best_distance = f64::INFINITY;
    for (index, step) in VOICE_ADPCM_STEP_TABLE.iter().enumerate() {
        let distance = (f64::from(*step) - mean).abs();
        if distance < best_distance {
            best_distance = distance;
            best_index = index;
        }
    }
    best_index as u8
}

/// One normalized `-1..=1` sample to the codec's integer domain. Non-finite
/// input reads as silence.
fn quantize(sample: f32) -> i16 {
    if sample.is_finite() {
        (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i16
    } else {
        0
    }
}

/// One codec integer sample back to `-1..=1`. `i16::MIN / 32768` is exactly
/// `-1.0`, so the scale keeps both rails symmetric before the clamp catches the
/// `+1.00003` overshoot of `32767 / 32768`.
fn dequantize(sample: i16) -> f32 {
    (f32::from(sample) / 32_768.0).clamp(-1.0, 1.0)
}

fn clamp_sample(value: i32) -> i16 {
    value.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16
}

fn clamp_step_index(value: i32) -> u8 {
    value.clamp(0, i32::from(VOICE_ADPCM_MAX_STEP_INDEX)) as u8
}

/// RMS of one frame — the voice-activity metric (0.0 for silence).
pub fn frame_rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut sum = 0.0f64;
    for sample in samples {
        let s = if sample.is_finite() { *sample } else { 0.0 };
        sum += f64::from(s) * f64::from(s);
    }
    (sum / samples.len() as f64).sqrt() as f32
}

// ---------------------------------------------------------------------------
// Microphone capture
// ---------------------------------------------------------------------------

/// Where microphone frames come from. Implementations hand out whole
/// [`VOICE_FRAME_SAMPLES`] frames already normalized to `-1..=1`, so the client
/// never resamples or re-chunks.
pub trait VoiceCaptureSource: Send {
    /// Oldest buffered frame, or `None` when the source has nothing ready.
    fn try_next_frame(&mut self) -> Option<Vec<f32>>;
    /// Backend label for diagnostics (`"pw-cat"`, `"synthetic"`, `"null"`).
    fn label(&self) -> &'static str;
    /// Frames the source had to drop because the consumer fell behind.
    fn dropped_frames(&self) -> u64 {
        0
    }
}

/// Silent capture: the fail-closed source when no microphone backend is
/// available. Proximity voice then stays receive-only, which the client reports
/// through [`Vcr1VoiceClient::capture_label`].
#[derive(Clone, Copy, Debug, Default)]
pub struct NullCapture;

impl NullCapture {
    /// The silent source.
    pub const fn new() -> Self {
        Self
    }
}

impl VoiceCaptureSource for NullCapture {
    fn try_next_frame(&mut self) -> Option<Vec<f32>> {
        None
    }

    fn label(&self) -> &'static str {
        "null"
    }
}

/// Deterministic capture for tests, CI and hardware-less diagnostics: a
/// pre-filled queue of frames handed out in order.
///
/// [`SyntheticCapture::new`] builds a 440 Hz tone at a fixed amplitude, which is
/// how the voice activity gate, the encoder and the live loopback test are
/// exercised without a microphone.
#[derive(Clone, Debug)]
pub struct SyntheticCapture {
    frames: VecDeque<Vec<f32>>,
}

impl SyntheticCapture {
    /// `frames` frames of a 440 Hz tone at `amplitude` (clamped to `-1..=1`;
    /// non-finite reads as silence).
    pub fn new(amplitude: f32, frames: usize) -> Self {
        let amplitude = if amplitude.is_finite() {
            amplitude.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let mut queue = VecDeque::with_capacity(frames);
        for frame in 0..frames {
            let mut samples = Vec::with_capacity(VOICE_FRAME_SAMPLES);
            for index in 0..VOICE_FRAME_SAMPLES {
                let n = (frame * VOICE_FRAME_SAMPLES + index) as f32;
                let phase = std::f32::consts::TAU * 440.0 * n / VOICE_SAMPLE_RATE as f32;
                samples.push(amplitude * phase.sin());
            }
            queue.push_back(samples);
        }
        Self { frames: queue }
    }

    /// Hand out exactly `frames`, in order.
    pub fn from_frames(frames: Vec<Vec<f32>>) -> Self {
        Self {
            frames: frames.into(),
        }
    }
}

impl VoiceCaptureSource for SyntheticCapture {
    fn try_next_frame(&mut self) -> Option<Vec<f32>> {
        self.frames.pop_front()
    }

    fn label(&self) -> &'static str {
        "synthetic"
    }
}

/// Capture commands probed in order, mirroring [`crate::audio_out`]'s sink probe:
/// PipeWire first (the modern stack), then PulseAudio's `parec`, then ALSA's
/// `arecord`. All three write raw interleaved `s16le` mono 48 kHz to stdout,
/// which is exactly one [`VOICE_FRAME_SAMPLES`] frame per 1920 bytes.
const MIC_CAPTURE_CANDIDATES: [(&str, &[&str]); 3] = [
    (
        "pw-cat",
        &[
            "--record",
            "--format",
            "s16",
            "--rate",
            "48000",
            "--channels",
            "1",
            "-",
        ],
    ),
    ("parec", &["--format=s16le", "--rate=48000", "--channels=1"]),
    (
        "arecord",
        &[
            "-q", "-f", "S16_LE", "-r", "48000", "-c", "1", "-t", "raw", "-",
        ],
    ),
];

/// Bytes of the capture process's stderr kept for diagnostics — enough for a
/// `PipeWire`/`ALSA` error line without letting a looping warning grow memory.
const STDERR_TAIL_BYTES: usize = 2048;

/// How long a freshly spawned capture process is watched before it is trusted. A
/// missing device or daemon makes `pw-cat`/`parec`/`arecord` exit within a few
/// milliseconds, so this is the difference between a clear diagnostic and a
/// silent receive-only session.
const MIC_STARTUP_PROBE: Duration = Duration::from_millis(25);

/// Bounded frame queue between a capture process's reader thread and the game
/// loop. Full ⇒ the oldest frame is dropped (real-time beats backpressure) and
/// counted; `closed` ⇒ the reader exited and the queue drains to empty.
struct MicFrameQueue {
    inner: Mutex<MicFrameQueueInner>,
}

struct MicFrameQueueInner {
    frames: VecDeque<Vec<f32>>,
    dropped: u64,
    closed: bool,
}

impl MicFrameQueue {
    fn new() -> Self {
        Self {
            inner: Mutex::new(MicFrameQueueInner {
                frames: VecDeque::with_capacity(MAX_CAPTURE_FRAMES),
                dropped: 0,
                closed: false,
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, MicFrameQueueInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn push(&self, frame: Vec<f32>) {
        let mut guard = self.lock();
        if guard.closed {
            return;
        }
        while guard.frames.len() >= MAX_CAPTURE_FRAMES {
            guard.frames.pop_front();
            guard.dropped += 1;
        }
        guard.frames.push_back(frame);
    }

    fn pop(&self) -> Option<Vec<f32>> {
        self.lock().frames.pop_front()
    }

    fn close(&self) {
        self.lock().closed = true;
    }

    fn dropped(&self) -> u64 {
        self.lock().dropped
    }
}

/// Microphone capture from the platform's own capture tool, the zero-C-dep
/// counterpart of [`crate::audio_out`]'s `pw-cat`/`paplay`/`aplay` sinks: the
/// child writes raw `s16le` mono 48 kHz to its stdout, a dedicated reader thread
/// re-chunks that byte stream into [`VOICE_FRAME_SAMPLES`] frames, and a bounded
/// queue hands them to the game loop. `Drop` kills and reaps the child, so a
/// session that ends — or panics — never leaves a capture process behind.
pub struct SubprocessMicCapture {
    prog: &'static str,
    child: Child,
    queue: Arc<MicFrameQueue>,
    reader: Option<JoinHandle<()>>,
    stderr_tail: Arc<Mutex<String>>,
}

impl SubprocessMicCapture {
    /// Open the first working capture backend in [`MIC_CAPTURE_CANDIDATES`]
    /// order. `Err` carries every candidate's failure reason, so a caller can
    /// report a real diagnostic instead of a silent receive-only session.
    pub fn open_default() -> Result<Self, String> {
        let mut failures: Vec<String> = Vec::new();
        for (prog, args) in MIC_CAPTURE_CANDIDATES {
            if !crate::audio_out::path_has_executable(prog) {
                failures.push(format!("{prog}: not on PATH"));
                continue;
            }
            match Self::spawn(prog, args) {
                Ok(capture) => return Ok(capture),
                Err(reason) => failures.push(reason),
            }
        }
        Err(failures.join("; "))
    }

    fn spawn(prog: &'static str, args: &[&str]) -> Result<Self, String> {
        let mut child = Command::new(prog)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("{prog}: cannot start: {e}"))?;
        // Watch the first few milliseconds: a capture tool with no device or no
        // session daemon prints the reason to stderr and exits, and treating that
        // as success would silence proximity voice with no diagnostic.
        let deadline = Instant::now() + MIC_STARTUP_PROBE;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    let tail = read_stderr_tail(&mut child);
                    return Err(if tail.is_empty() {
                        format!("{prog}: exited at start ({status})")
                    } else {
                        format!("{prog}: exited at start ({status}): {tail}")
                    });
                }
                Ok(None) => {}
                Err(_) => break,
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(4));
        }
        let Some(mut stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{prog}: cannot open stdout"));
        };
        let queue = Arc::new(MicFrameQueue::new());
        let stderr_tail: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
        if let Some(mut stderr) = child.stderr.take() {
            let tail = Arc::clone(&stderr_tail);
            std::thread::Builder::new()
                .name("megu-voice-mic-err".to_string())
                .spawn(move || {
                    let mut buf = [0u8; 512];
                    while let Ok(n) = stderr.read(&mut buf) {
                        if n == 0 {
                            return;
                        }
                        if let Ok(mut t) = tail.lock() {
                            t.push_str(&String::from_utf8_lossy(&buf[..n]));
                            if t.len() > STDERR_TAIL_BYTES {
                                // Keep the newest bytes: a capture tool can
                                // repeat a long diagnostic forever, and the tail
                                // must stay bounded. The cut moves forward to a
                                // char boundary because a lossy decode can leave
                                // a multi-byte character straddling it.
                                let mut excess = t.len() - STDERR_TAIL_BYTES;
                                while !t.is_char_boundary(excess) {
                                    excess += 1;
                                }
                                t.drain(..excess);
                            }
                        }
                    }
                })
                .ok();
        }
        let reader = {
            let queue = Arc::clone(&queue);
            let frame_bytes = VOICE_FRAME_SAMPLES * 2;
            std::thread::Builder::new()
                .name("megu-voice-mic".to_string())
                .spawn(move || {
                    // Re-chunk the raw byte stream into whole frames: a read can
                    // split a frame anywhere, so the tail is carried forward.
                    let mut bytes = [0u8; VOICE_FRAME_SAMPLES * 2];
                    let mut filled = 0usize;
                    loop {
                        match stdout.read(&mut bytes[filled..]) {
                            Ok(0) => break,
                            Ok(n) => {
                                filled += n;
                                while filled >= frame_bytes {
                                    queue.push(capture_frame(&bytes[..frame_bytes]));
                                    bytes.copy_within(frame_bytes..filled, 0);
                                    filled -= frame_bytes;
                                }
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                            Err(_) => break,
                        }
                    }
                    queue.close();
                })
                .map_err(|e| {
                    let _ = child.kill();
                    let _ = child.wait();
                    format!("{prog}: cannot spawn reader thread: {e}")
                })?
        };
        Ok(Self {
            prog,
            child,
            queue,
            reader: Some(reader),
            stderr_tail,
        })
    }

    /// Backend label (`"pw-cat"`, `"parec"`, `"arecord"`).
    pub fn prog(&self) -> &'static str {
        self.prog
    }

    /// `true` while the capture process is still running.
    pub fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Last bytes the capture process printed to stderr (diagnostics).
    pub fn stderr_tail(&self) -> String {
        self.stderr_tail
            .lock()
            .map(|t| t.trim().to_string())
            .unwrap_or_else(|e| e.into_inner().trim().to_string())
    }
}

impl VoiceCaptureSource for SubprocessMicCapture {
    fn try_next_frame(&mut self) -> Option<Vec<f32>> {
        self.queue.pop()
    }

    fn label(&self) -> &'static str {
        self.prog
    }

    fn dropped_frames(&self) -> u64 {
        self.queue.dropped()
    }
}

impl Drop for SubprocessMicCapture {
    fn drop(&mut self) {
        // Closing the queue first keeps the reader from blocking a fresh push
        // while the child dies; killing the child unblocks any pending read.
        self.queue.close();
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

/// Drain whatever the capture process already printed, for an error message.
fn read_stderr_tail(child: &mut Child) -> String {
    let Some(mut stderr) = child.stderr.take() else {
        return String::new();
    };
    let mut buf = [0u8; 512];
    let mut out = String::new();
    while let Ok(n) = stderr.read(&mut buf) {
        if n == 0 {
            break;
        }
        out.push_str(&String::from_utf8_lossy(&buf[..n]));
        if out.len() >= 512 {
            break;
        }
    }
    out.trim().to_string()
}

/// One `s16le` capture frame to normalized samples.
fn capture_frame(bytes: &[u8]) -> Vec<f32> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| dequantize(i16::from_le_bytes(pair)))
        .collect()
}

/// The capture source to install when the caller has no preference:
/// [`SubprocessMicCapture`] when a backend opens, else [`NullCapture`] plus one
/// diagnostic line. Voice audio then still plays for everyone else — the session
/// is receive-only rather than silently broken.
pub fn open_default_capture() -> Box<dyn VoiceCaptureSource> {
    match SubprocessMicCapture::open_default() {
        Ok(capture) => Box::new(capture),
        Err(reason) => {
            eprintln!(
                "voice: no microphone capture backend ({reason}); proximity voice is receive-only"
            );
            Box::new(NullCapture::new())
        }
    }
}

// ---------------------------------------------------------------------------
// Microphone gate
// ---------------------------------------------------------------------------

/// The microphone gate: voice-activity hangover, push-to-talk and mute, in one
/// place so the transmit decision is testable without a socket, a device or a
/// clock.
///
/// Vanilla has no voice chat, so the gate is Megu's own policy — but it is a
/// fixed, documented rule rather than a heuristic: a frame whose RMS exceeds the
/// threshold opens the gate for itself plus [`Self::HANGOVER_FRAMES`] following
/// frames (300 ms), which is what keeps a speaker's inter-word pauses from
/// chopping the stream into fragments.
#[derive(Clone, Copy, Debug, Default)]
pub struct MicGate {
    hangover: u32,
    last_rms: f32,
    analysed: u64,
}

impl MicGate {
    /// Frames the gate stays open after the last frame above the threshold: 15
    /// frames × 20 ms = 300 ms, the classic voice-activity hangover.
    pub const HANGOVER_FRAMES: u32 = 15;

    /// A closed gate with no history.
    pub const fn new() -> Self {
        Self {
            hangover: 0,
            last_rms: 0.0,
            analysed: 0,
        }
    }

    /// Feed one frame's RMS against `threshold` and return whether voice activity
    /// is currently detected (this frame or still inside the hangover).
    /// Non-finite input reads as silence; a non-finite threshold as `0.0`, so
    /// silence can never open the gate.
    pub fn observe(&mut self, rms: f32, threshold: f32) -> bool {
        let rms = if rms.is_finite() { rms.max(0.0) } else { 0.0 };
        let threshold = if threshold.is_finite() {
            threshold.max(0.0)
        } else {
            0.0
        };
        self.last_rms = rms;
        self.analysed = self.analysed.saturating_add(1);
        if rms > threshold {
            self.hangover = Self::HANGOVER_FRAMES;
        } else {
            self.hangover = self.hangover.saturating_sub(1);
        }
        self.hangover > 0
    }

    /// Whether voice activity is currently detected.
    pub fn vad_active(&self) -> bool {
        self.hangover > 0
    }

    /// RMS of the most recently observed frame.
    pub fn last_rms(&self) -> f32 {
        self.last_rms
    }

    /// Frames observed so far.
    pub fn analysed_frames(&self) -> u64 {
        self.analysed
    }

    /// Whether audio for the current frame belongs on the wire: never while
    /// muted, otherwise push-to-talk when that mode is on and voice activity when
    /// it is off.
    pub fn is_open(&self, push_to_talk: bool, ptt_held: bool, mic_muted: bool) -> bool {
        if mic_muted {
            return false;
        }
        if push_to_talk {
            ptt_held
        } else {
            self.vad_active()
        }
    }
}

// ---------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------

/// Everything one voice session needs. Built from the server's
/// [`VoiceConfigNotice`] plus the player's own identity and preferences.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoiceClientConfig {
    /// The relay's `VCR1` UDP address.
    pub relay_addr: SocketAddr,
    /// This player's canonical identity — the `Auth` binding key.
    pub player_uuid: [u8; 16],
    /// Per-session 16-byte secret from the server's config notice.
    pub secret: [u8; 16],
    /// Normal-speech earshot in blocks (`> 0.0`, finite).
    pub max_distance: f32,
    /// Whisper earshot in blocks (`> 0.0`, finite, `<= max_distance`).
    pub whisper_distance: f32,
    /// `true` = transmit only while the push-to-talk key is held.
    pub push_to_talk: bool,
    /// Voice-activity RMS threshold when `push_to_talk` is off.
    pub vad_threshold: f32,
}

impl VoiceClientConfig {
    /// Default voice-activity threshold: −34 dBFS. Speech at conversational level
    /// sits well above it and a fan or keyboard does not.
    pub const DEFAULT_VAD_THRESHOLD: f32 = 0.02;

    /// Build a session from the server's [`VoiceConfigNotice`] and the address
    /// the relay listens on (the notice carries only the port, since the relay
    /// shares the game host).
    pub fn from_notice(
        notice: &VoiceConfigNotice,
        relay_addr: SocketAddr,
        player_uuid: [u8; 16],
    ) -> Self {
        Self {
            relay_addr,
            player_uuid,
            secret: notice.secret,
            max_distance: notice.max_distance,
            whisper_distance: notice.whisper_distance,
            push_to_talk: false,
            vad_threshold: Self::DEFAULT_VAD_THRESHOLD,
        }
    }

    /// Fail closed on a notice whose distances cannot describe an earshot, so a
    /// malformed server advertisement never turns into an always-audible or
    /// never-audible session.
    pub fn validated(&self) -> Result<(), String> {
        if !self.max_distance.is_finite() || self.max_distance <= 0.0 {
            return Err("voice max_distance must be positive and finite".to_string());
        }
        if !self.whisper_distance.is_finite()
            || self.whisper_distance <= 0.0
            || self.whisper_distance > self.max_distance
        {
            return Err("voice whisper_distance must be positive and <= max_distance".to_string());
        }
        if !self.vad_threshold.is_finite() {
            return Err("voice vad_threshold must be finite".to_string());
        }
        Ok(())
    }
}

/// Session phase of one [`Vcr1VoiceClient`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceConnectionState {
    /// No socket (never connected, or shut down).
    Disconnected,
    /// `Auth` sent, waiting for the relay's `AuthAck`.
    Authenticating,
    /// Authenticated: microphone frames flow and `PlayerSound`s arrive.
    Connected,
    /// The relay refused the secret, or the bounded `Auth` retries ran out.
    Rejected,
}

/// The channel a received `VCR1` `PlayerSound` travelled on.
///
/// `VoicePacket::PlayerSound` carries only a `group` boolean, so exactly two of
/// the relay's group kinds are reachable from the receive side: a group-channel
/// delivery (`true` → [`VoiceGroupKind::Normal`], the relay's default channel
/// semantics) and a proximity delivery (`false` → [`VoiceGroupKind::Open`],
/// audio heard through the world rather than through a channel).
/// [`VoiceGroupKind::Isolated`] is a *sender-side* configuration that by
/// construction delivers nothing to a non-member, so it never appears here.
pub fn voice_group_from_wire(group: bool) -> VoiceGroupKind {
    if group {
        VoiceGroupKind::Normal
    } else {
        VoiceGroupKind::Open
    }
}

/// One decoded remote voice frame, ready for
/// [`crate::audio_out::AudioRuntime::push_voice_pcm`].
#[derive(Clone, Debug, PartialEq)]
pub struct DecodedVoiceFrame {
    /// Speaker who produced the audio.
    pub sender_uuid: [u8; 16],
    /// Speaker-side sequence number (monotonic per speaker).
    pub seq: u64,
    /// Exact squared speaker→listener distance the relay measured; `0.0` for a
    /// group-channel delivery.
    pub distance_sq: f32,
    /// The frame was whispered (smaller audible radius).
    pub whispering: bool,
    /// Channel the frame travelled on — see [`voice_group_from_wire`].
    pub group: VoiceGroupKind,
    /// Exactly [`VOICE_FRAME_SAMPLES`] mono samples at [`VOICE_SAMPLE_RATE`].
    pub samples: Vec<f32>,
}

/// Per-speaker receive state: sequence watermark and last-heard time.
#[derive(Clone, Copy, Debug)]
struct SpeakerState {
    last_seq: u64,
    last_seen: Instant,
}

/// The `VCR1` proximity-voice client: a non-blocking `UdpSocket`, the codec, the
/// capture source and the speaker table, driven by explicit [`Self::pump`] calls.
///
/// Sans-IO in the sense that matters for testing and for the render thread: no
/// function here blocks — every socket operation is non-blocking, the capture
/// source hands out only what it already buffered, and the caller supplies the
/// clock (`now`) so the keep-alive/retry/VAD schedule is deterministic.
pub struct Vcr1VoiceClient {
    socket: UdpSocket,
    config: VoiceClientConfig,
    state: VoiceConnectionState,
    codec: AdpcmVoiceCodec,
    capture: Box<dyn VoiceCaptureSource>,
    speakers: BTreeMap<[u8; 16], SpeakerState>,
    gate: MicGate,
    tx_seq: u64,
    nonce: u64,
    last_keepalive: Instant,
    last_keepalive_ack: Option<u64>,
    last_auth: Instant,
    auth_attempts: u32,
    transmitting: bool,
    tx_frames: u64,
    rx_frames: u64,
    send_failures: u64,
    dropped_malformed: u64,
    dropped_stale: u64,
}

impl Vcr1VoiceClient {
    /// Connect with the platform's microphone backend (see
    /// [`open_default_capture`]).
    pub fn connect(config: VoiceClientConfig) -> Result<Self, String> {
        Self::connect_with_capture(config, open_default_capture())
    }

    /// Connect with an explicit capture source — the seam tests and hosts use.
    /// Binds a non-blocking `UdpSocket` in the relay's address family and sends
    /// the first `Auth`.
    pub fn connect_with_capture(
        config: VoiceClientConfig,
        capture: Box<dyn VoiceCaptureSource>,
    ) -> Result<Self, String> {
        config.validated()?;
        let bind_addr: SocketAddr = if config.relay_addr.is_ipv4() {
            SocketAddr::from(([0, 0, 0, 0], 0))
        } else {
            SocketAddr::from(([0u16; 8], 0))
        };
        let socket = UdpSocket::bind(bind_addr)
            .map_err(|e| format!("voice: cannot bind {bind_addr}: {e}"))?;
        socket
            .set_nonblocking(true)
            .map_err(|e| format!("voice: cannot set the socket non-blocking: {e}"))?;
        let now = Instant::now();
        let mut client = Self {
            socket,
            config,
            state: VoiceConnectionState::Authenticating,
            codec: AdpcmVoiceCodec::new(),
            capture,
            speakers: BTreeMap::new(),
            gate: MicGate::new(),
            tx_seq: 1,
            nonce: 1,
            last_keepalive: now,
            last_keepalive_ack: None,
            last_auth: now,
            auth_attempts: 0,
            transmitting: false,
            tx_frames: 0,
            rx_frames: 0,
            send_failures: 0,
            dropped_malformed: 0,
            dropped_stale: 0,
        };
        client.send_auth();
        Ok(client)
    }

    /// Session phase.
    pub fn state(&self) -> VoiceConnectionState {
        self.state
    }

    /// Session configuration in force.
    pub fn config(&self) -> &VoiceClientConfig {
        &self.config
    }

    /// The local UDP address this client is bound to.
    pub fn local_addr(&self) -> Option<SocketAddr> {
        self.socket.local_addr().ok()
    }

    /// `true` when the last [`Self::pump`] put microphone audio on the wire.
    pub fn is_transmitting(&self) -> bool {
        self.transmitting
    }

    /// Speakers whose frames arrived within [`SPEAKER_TIMEOUT`], as of the last
    /// [`Self::pump`] — the list a HUD shows as "talking".
    pub fn active_speakers(&self) -> Vec<[u8; 16]> {
        self.speakers.keys().copied().collect()
    }

    /// Microphone frames sent.
    pub fn tx_frames(&self) -> u64 {
        self.tx_frames
    }

    /// Remote frames decoded.
    pub fn rx_frames(&self) -> u64 {
        self.rx_frames
    }

    /// Datagrams rejected as malformed for this session (bad magic, bad tag,
    /// wrong payload length, unknown flags, foreign direction).
    pub fn dropped_malformed(&self) -> u64 {
        self.dropped_malformed
    }

    /// Frames dropped as duplicates or out of order for their speaker.
    pub fn dropped_stale(&self) -> u64 {
        self.dropped_stale
    }

    /// Outbound datagrams the socket refused.
    pub fn send_failures(&self) -> u64 {
        self.send_failures
    }

    /// Capture backend label (`"pw-cat"`, `"parec"`, `"arecord"`,
    /// `"synthetic"`, `"null"`).
    pub fn capture_label(&self) -> &'static str {
        self.capture.label()
    }

    /// Frames the capture source dropped because this client fell behind.
    pub fn dropped_capture_frames(&self) -> u64 {
        self.capture.dropped_frames()
    }

    /// RMS of the most recently analysed microphone frame (voice-activity
    /// diagnostic and HUD meter).
    pub fn last_vad_rms(&self) -> f32 {
        self.gate.last_rms()
    }

    /// Whether a `KeepAlive` has been answered.
    pub fn keepalive_acknowledged(&self) -> bool {
        self.last_keepalive_ack.is_some()
    }

    /// Flip the transmit mode mid-session (the settings toggle).
    pub fn set_push_to_talk(&mut self, push_to_talk: bool) {
        self.config.push_to_talk = push_to_talk;
    }

    /// Drive one session tick: keep-alive/auth scheduling, inbound drain,
    /// microphone gating and encode/send. Returns the remote frames that arrived,
    /// in datagram order.
    pub fn pump(
        &mut self,
        now: Instant,
        ptt_held: bool,
        mic_muted: bool,
        whispering: bool,
    ) -> Vec<DecodedVoiceFrame> {
        if self.state == VoiceConnectionState::Disconnected {
            return Vec::new();
        }
        self.service_control(now);
        let mut frames = Vec::new();
        self.drain_datagrams(now, &mut frames);
        self.capture_and_send(ptt_held, mic_muted, whispering);
        self.evict_stale_speakers(now);
        frames
    }

    /// Leave the session: the state drops to
    /// [`VoiceConnectionState::Disconnected`] and the capture source is dropped,
    /// which kills and reaps a capture child.
    pub fn shutdown(&mut self) {
        self.state = VoiceConnectionState::Disconnected;
        self.transmitting = false;
        self.speakers.clear();
        self.capture = Box::new(NullCapture::new());
    }

    /// Send the first or a retried `Auth`. Bounded by [`MAX_AUTH_ATTEMPTS`].
    fn send_auth(&mut self) {
        if self.auth_attempts >= MAX_AUTH_ATTEMPTS {
            self.state = VoiceConnectionState::Rejected;
            return;
        }
        self.auth_attempts += 1;
        self.last_auth = Instant::now();
        let packet = VoicePacket::Auth {
            player_uuid: self.config.player_uuid,
            secret: self.config.secret,
        };
        if !self.send(&packet) {
            self.send_failures += 1;
        }
    }

    /// `Auth` retry and `KeepAlive` scheduling for one tick.
    fn service_control(&mut self, now: Instant) {
        match self.state {
            VoiceConnectionState::Authenticating => {
                if now.saturating_duration_since(self.last_auth) < AUTH_RETRY_INTERVAL {
                    return;
                }
                if self.auth_attempts >= MAX_AUTH_ATTEMPTS {
                    // The bounded retries are spent with no `AuthAck`: fail
                    // closed instead of re-Authing forever.
                    self.state = VoiceConnectionState::Rejected;
                    return;
                }
                self.send_auth();
            }
            VoiceConnectionState::Connected => {
                if now.saturating_duration_since(self.last_keepalive) < KEEPALIVE_INTERVAL {
                    return;
                }
                self.last_keepalive = now;
                let nonce = self.nonce;
                self.nonce = self.nonce.wrapping_add(1);
                let packet = VoicePacket::KeepAlive {
                    player_uuid: self.config.player_uuid,
                    nonce,
                };
                if !self.send(&packet) {
                    self.send_failures += 1;
                }
            }
            VoiceConnectionState::Disconnected | VoiceConnectionState::Rejected => {}
        }
    }

    /// Encode and send buffered microphone frames, updating the gate first.
    fn capture_and_send(&mut self, ptt_held: bool, mic_muted: bool, whispering: bool) {
        let threshold = self.config.vad_threshold;
        let push_to_talk = self.config.push_to_talk;
        let connected = self.state == VoiceConnectionState::Connected;
        let mut sent_any = false;
        for _ in 0..MAX_MIC_FRAMES_PER_PUMP {
            let Some(frame) = self.capture.try_next_frame() else {
                break;
            };
            // The gate is observed for every frame in both transmit modes, so
            // flipping push-to-talk mid-session starts from the real VAD state
            // instead of a stale one.
            let vad_active = self.gate.observe(frame_rms(&frame), threshold);
            if !self.gate.is_open(push_to_talk, ptt_held, mic_muted) || !connected {
                continue;
            }
            let Some(payload) = self.codec.encode(&frame, vad_active) else {
                continue;
            };
            let packet = VoicePacket::MicFrame {
                player_uuid: self.config.player_uuid,
                seq: self.tx_seq,
                whispering,
                opus_payload: payload,
            };
            if self.send(&packet) {
                self.tx_seq = self.tx_seq.wrapping_add(1);
                self.tx_frames += 1;
                sent_any = true;
            } else {
                self.send_failures += 1;
            }
        }
        self.transmitting = sent_any;
    }

    /// Drain up to [`MAX_DATAGRAMS_PER_PUMP`] datagrams from the relay.
    fn drain_datagrams(&mut self, now: Instant, out: &mut Vec<DecodedVoiceFrame>) {
        // A stack scratch buffer, not reusable state: `recv_from` then borrows it
        // while `handle_datagram` borrows `self`, and 1.4 KB per pump is free.
        let mut buf = [0u8; RECV_BUF_BYTES];
        for _ in 0..MAX_DATAGRAMS_PER_PUMP {
            match self.socket.recv_from(&mut buf) {
                Ok((n, _src)) => self.handle_datagram(&buf[..n], now, out),
                // Nothing pending, interrupted, or a datagram the OS already
                // discarded: the session stays up either way.
                Err(_) => break,
            }
        }
    }

    /// Apply one received datagram. Every failure mode is a counted drop.
    fn handle_datagram(&mut self, datagram: &[u8], now: Instant, out: &mut Vec<DecodedVoiceFrame>) {
        let packet = match decode_packet(datagram) {
            Ok(packet) => packet,
            Err(_) => {
                self.dropped_malformed += 1;
                return;
            }
        };
        match packet {
            VoicePacket::AuthAck { ok } => {
                self.state = if ok {
                    // Reset the keep-alive clock so the first probe is a full
                    // interval after authentication.
                    self.last_keepalive = now;
                    VoiceConnectionState::Connected
                } else {
                    VoiceConnectionState::Rejected
                };
            }
            VoicePacket::KeepAliveAck { nonce } => {
                self.last_keepalive_ack = Some(nonce);
            }
            VoicePacket::PlayerSound {
                sender_uuid,
                seq,
                whispering,
                distance_sq,
                group,
                opus_payload,
            } => self.accept_player_sound(
                sender_uuid,
                seq,
                whispering,
                distance_sq,
                group,
                &opus_payload,
                now,
                out,
            ),
            // Client→relay types arriving from the relay are a protocol defect,
            // never audio.
            VoicePacket::Auth { .. }
            | VoicePacket::MicFrame { .. }
            | VoicePacket::KeepAlive { .. } => {
                self.dropped_malformed += 1;
            }
        }
    }

    /// Sequence-check, decode and record one `PlayerSound`.
    #[allow(clippy::too_many_arguments)]
    fn accept_player_sound(
        &mut self,
        sender_uuid: [u8; 16],
        seq: u64,
        whispering: bool,
        distance_sq: f32,
        group: bool,
        payload: &[u8],
        now: Instant,
        out: &mut Vec<DecodedVoiceFrame>,
    ) {
        // Duplicates (equal sequence) and frames that overtook a newer one are
        // dropped: voice is played as it arrives, so replaying an older frame
        // would only add jitter.
        let previous = self
            .speakers
            .get(&sender_uuid)
            .map(|known| known.last_seq);
        if let Some(last_seq) = previous {
            if seq <= last_seq {
                self.dropped_stale += 1;
                return;
            }
        }
        let Some(samples) = self.codec.decode(payload) else {
            self.dropped_malformed += 1;
            return;
        };
        self.note_speaker(sender_uuid, seq, now);
        self.rx_frames += 1;
        out.push(DecodedVoiceFrame {
            sender_uuid,
            seq,
            distance_sq: if distance_sq.is_finite() {
                distance_sq.max(0.0)
            } else {
                0.0
            },
            whispering,
            group: voice_group_from_wire(group),
            samples,
        });
    }

    /// Record a live speaker, evicting the least-recently-heard one when the
    /// table is full so forged sender ids cannot grow client state.
    fn note_speaker(&mut self, sender_uuid: [u8; 16], seq: u64, now: Instant) {
        if !self.speakers.contains_key(&sender_uuid) && self.speakers.len() >= MAX_SPEAKERS {
            let oldest = self
                .speakers
                .iter()
                .min_by_key(|(_, state)| state.last_seen)
                .map(|(uuid, _)| *uuid);
            if let Some(uuid) = oldest {
                self.speakers.remove(&uuid);
            }
        }
        self.speakers.insert(
            sender_uuid,
            SpeakerState {
                last_seq: seq,
                last_seen: now,
            },
        );
    }

    /// Forget speakers that have been silent for [`SPEAKER_TIMEOUT`].
    fn evict_stale_speakers(&mut self, now: Instant) {
        self.speakers
            .retain(|_, state| now.saturating_duration_since(state.last_seen) < SPEAKER_TIMEOUT);
    }

    /// One best-effort UDP send. `false` when encoding or the socket refused it —
    /// both are counted by the caller, never fatal.
    fn send(&self, packet: &VoicePacket) -> bool {
        match encode_packet(packet) {
            Ok(bytes) => self.socket.send_to(&bytes, self.config.relay_addr).is_ok(),
            Err(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use megu_proto::voice_relay::{
        UdpVoiceRelay, VoicePlayerState, VoiceRelayConfig, VoiceRelayState,
    };
    use std::net::UdpSocket;

    fn tone(amplitude: f32) -> Vec<f32> {
        (0..VOICE_FRAME_SAMPLES)
            .map(|i| {
                let phase = std::f32::consts::TAU * 440.0 * i as f32 / VOICE_SAMPLE_RATE as f32;
                amplitude * phase.sin()
            })
            .collect()
    }

    fn correlation(a: &[f32], b: &[f32]) -> f32 {
        let mut num = 0.0f64;
        let mut da = 0.0f64;
        let mut db = 0.0f64;
        for (x, y) in a.iter().zip(b.iter()) {
            num += f64::from(*x) * f64::from(*y);
            da += f64::from(*x) * f64::from(*x);
            db += f64::from(*y) * f64::from(*y);
        }
        let den = (da * db).sqrt();
        if den <= 0.0 {
            0.0
        } else {
            (num / den) as f32
        }
    }

    /// The codec must reconstruct a speech-shaped frame closely enough that the
    /// 4-bit path is usable voice, not a buzzer — and the frame must fit the
    /// relay's payload budget.
    #[test]
    fn adpcm_roundtrip_tracks_a_tone_closely() {
        let codec = AdpcmVoiceCodec::new();
        let input = tone(0.5);
        let payload = codec.encode(&input, true).expect("encode");
        assert_eq!(payload.len(), VOICE_ADPCM_FRAME_BYTES);
        assert_eq!(payload.len(), 488);
        assert!(
            payload.len() < megu_proto::voice_relay::MAX_OPUS_PAYLOAD_BYTES,
            "a frame must fit the relay payload budget"
        );
        assert_eq!(&payload[..4], VOICE_ADPCM_MAGIC.as_slice());
        assert_eq!(payload[7], VOICE_ADPCM_FLAG_VAD_ACTIVE);
        let decoded = codec.decode(&payload).expect("decode");
        assert_eq!(decoded.len(), VOICE_FRAME_SAMPLES);
        assert!(
            decoded.iter().all(|s| (-1.0..=1.0).contains(s)),
            "decoded samples stay normalized"
        );
        let corr = correlation(&input, &decoded);
        assert!(corr > 0.99, "waveform correlation {corr} must stay high");
        let worst = input
            .iter()
            .zip(decoded.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(worst < 0.05, "worst-case sample error {worst} too large");
        assert_eq!(
            VOICE_ADPCM_BYTES_PER_SEC, 24_400,
            "20 ms frames of 488 B are 24.4 kB/s"
        );
    }

    /// Silence must round-trip exactly: a quiet room has to cost nothing and
    /// produce no DC offset the mix would have to filter.
    #[test]
    fn adpcm_roundtrips_silence_bit_exactly() {
        let codec = AdpcmVoiceCodec::new();
        let input = vec![0.0f32; VOICE_FRAME_SAMPLES];
        let payload = codec.encode(&input, false).expect("encode");
        assert_eq!(payload[7], 0, "no VAD flag for a silent frame");
        let decoded = codec.decode(&payload).expect("decode");
        assert!(decoded.iter().all(|s| *s == 0.0), "silence stays silence");
    }

    /// Everything a hostile or foreign payload could be must fail closed: wrong
    /// magic, wrong length, an out-of-range step index, or unknown flags.
    #[test]
    fn adpcm_decoder_rejects_malformed_frames() {
        let codec = AdpcmVoiceCodec::new();
        let payload = codec.encode(&tone(0.4), true).expect("encode");

        let mut wrong_magic = payload.clone();
        wrong_magic[..4].copy_from_slice(b"MA2\0");
        assert_eq!(codec.decode(&wrong_magic), None);

        assert_eq!(codec.decode(&payload[..VOICE_ADPCM_FRAME_BYTES - 1]), None);
        let mut too_long = payload.clone();
        too_long.push(0);
        assert_eq!(codec.decode(&too_long), None);
        assert_eq!(codec.decode(b""), None);

        let mut bad_step = payload.clone();
        bad_step[6] = VOICE_ADPCM_MAX_STEP_INDEX + 1;
        assert_eq!(codec.decode(&bad_step), None);

        let mut bad_flags = payload.clone();
        bad_flags[7] = 0x02;
        assert_eq!(codec.decode(&bad_flags), None);

        // The encoder mirrors the decoder's strictness about frame length.
        assert_eq!(codec.encode(&tone(0.4)[..VOICE_FRAME_SAMPLES - 1], true), None);
    }

    /// Voice activity keeps the gate open for exactly the documented hangover, so
    /// inter-word pauses do not chop a sentence into fragments.
    #[test]
    fn vad_hangover_holds_the_gate_open_for_300_ms() {
        let mut gate = MicGate::new();
        assert!(gate.observe(0.5, 0.02), "a loud frame opens the gate");
        // 14 quiet frames are still inside the hangover …
        for frame in 1..MicGate::HANGOVER_FRAMES {
            assert!(
                gate.observe(0.0, 0.02),
                "frame {frame} of the hangover must stay open"
            );
        }
        // … the 15th closes it: 15 × 20 ms = 300 ms.
        assert!(!gate.observe(0.0, 0.02), "the hangover expires");
        assert!(!gate.vad_active());
        assert_eq!(gate.analysed_frames(), 16);
        // Non-finite input reads as silence rather than opening the gate.
        assert!(!gate.observe(f32::NAN, 0.02));
        assert_eq!(gate.last_rms(), 0.0);
    }

    /// Push-to-talk ignores voice activity entirely and mute always wins.
    #[test]
    fn push_to_talk_and_mute_gate_the_microphone() {
        let mut gate = MicGate::new();
        gate.observe(0.5, 0.02);
        assert!(gate.is_open(false, false, false), "VAD mode is open");
        assert!(!gate.is_open(true, false, false), "PTT not held is closed");
        assert!(gate.is_open(true, true, false), "PTT held is open");
        assert!(!gate.is_open(true, true, true), "mute always wins");
        assert!(!gate.is_open(false, false, true), "mute wins in VAD mode too");
    }

    /// A configuration whose distances cannot describe an earshot must be
    /// refused at connect time, not turned into a silent session.
    #[test]
    fn invalid_configs_fail_closed() {
        let base = VoiceClientConfig {
            relay_addr: SocketAddr::from(([127, 0, 0, 1], 9)),
            player_uuid: [0x11; 16],
            secret: [0x22; 16],
            max_distance: 48.0,
            whisper_distance: 16.0,
            push_to_talk: false,
            vad_threshold: 0.02,
        };
        assert!(base.validated().is_ok());
        for broken in [
            VoiceClientConfig {
                max_distance: 0.0,
                ..base
            },
            VoiceClientConfig {
                max_distance: f32::NAN,
                ..base
            },
            VoiceClientConfig {
                whisper_distance: 0.0,
                ..base
            },
            VoiceClientConfig {
                whisper_distance: 64.0,
                ..base
            },
            VoiceClientConfig {
                vad_threshold: f32::INFINITY,
                ..base
            },
        ] {
            assert!(broken.validated().is_err(), "{broken:?} must be refused");
            assert!(
                Vcr1VoiceClient::connect_with_capture(broken, Box::new(NullCapture::new())).is_err()
            );
        }
    }

    /// A missing microphone backend degrades to a receive-only session with a
    /// label the caller can report — never a silent failure.
    #[test]
    fn null_capture_labels_itself_and_yields_nothing() {
        let mut capture = NullCapture::new();
        assert_eq!(capture.label(), "null");
        assert_eq!(capture.try_next_frame(), None);
        assert_eq!(capture.dropped_frames(), 0);
    }

    /// The bounded capture queue drops the oldest frame and counts it, so a
    /// stalled game loop can never grow capture memory.
    #[test]
    fn capture_queue_drops_the_oldest_frame_on_overflow() {
        let queue = MicFrameQueue::new();
        for _ in 0..MAX_CAPTURE_FRAMES + 3 {
            queue.push(vec![0.25; VOICE_FRAME_SAMPLES]);
        }
        assert_eq!(queue.dropped(), 3);
        let mut drained = 0usize;
        while queue.pop().is_some() {
            drained += 1;
        }
        assert_eq!(drained, MAX_CAPTURE_FRAMES);
        queue.close();
        queue.push(vec![0.25; VOICE_FRAME_SAMPLES]);
        assert_eq!(queue.pop(), None, "a closed queue accepts nothing");
    }

    /// The synthetic source hands out exactly the frames it was built with, and
    /// then reports silence — the contract every capture backend shares.
    #[test]
    fn synthetic_capture_yields_its_frames_then_ends() {
        let mut capture = SyntheticCapture::new(0.5, 3);
        assert_eq!(capture.label(), "synthetic");
        for _ in 0..3 {
            let frame = capture.try_next_frame().expect("frame");
            assert_eq!(frame.len(), VOICE_FRAME_SAMPLES);
            assert!(frame_rms(&frame) > 0.2, "a 0.5 tone is loud");
        }
        assert_eq!(capture.try_next_frame(), None);
    }

    /// One 440 Hz frame every other call, so each [`Vcr1VoiceClient::pump`]
    /// captures exactly one 20 ms frame — the steady-state cadence of a real
    /// microphone at 50 frames/s, without a device.
    struct PacedTone {
        amplitude: f32,
        flip: bool,
    }

    impl PacedTone {
        fn new(amplitude: f32) -> Self {
            Self {
                amplitude,
                flip: false,
            }
        }
    }

    impl VoiceCaptureSource for PacedTone {
        fn try_next_frame(&mut self) -> Option<Vec<f32>> {
            self.flip = !self.flip;
            if self.flip {
                Some(tone(self.amplitude))
            } else {
                None
            }
        }

        fn label(&self) -> &'static str {
            "test-paced"
        }
    }

    /// The relay's `Auth` handshake: pump both sides until the client is
    /// `Connected`.
    fn connect_and_authenticate(
        relay: &mut UdpVoiceRelay,
        relay_addr: SocketAddr,
        client: &mut Vcr1VoiceClient,
        peer_uuid: [u8; 16],
        peer_secret: [u8; 16],
        peer: &UdpSocket,
    ) {
        let mut connected = false;
        for _ in 0..500 {
            relay.poll_once(Instant::now()).expect("relay poll");
            let _ = client.pump(Instant::now(), false, true, false);
            if client.state() == VoiceConnectionState::Connected {
                connected = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(
            connected,
            "client must reach Connected, got {:?}",
            client.state()
        );
        peer.send_to(
            &encode_packet(&VoicePacket::Auth {
                player_uuid: peer_uuid,
                secret: peer_secret,
            })
            .expect("encode auth"),
            relay_addr,
        )
        .expect("peer auth");
        for _ in 0..500 {
            relay.poll_once(Instant::now()).expect("relay poll");
            if relay.metrics().auth_ok >= 2 {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("peer never authenticated: {:?}", relay.metrics());
    }

    /// Two live halves over real kernel UDP: the client authenticates, streams
    /// encoded microphone frames that the relay fans out to a peer with the exact
    /// squared distance, and decodes the peer's frames back into samples.
    #[test]
    fn live_loopback_roundtrip_against_udp_voice_relay() {
        let mut relay = UdpVoiceRelay::bind(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            VoiceRelayState::new(VoiceRelayConfig::default()),
        )
        .expect("bind relay");
        let relay_addr = relay.local_addr().expect("relay address");

        let alice = [0xA1; 16];
        let bob = [0xB0; 16];
        for (uuid, secret, pos) in [
            (alice, [0x11; 16], [0.0f64, 64.0, 0.0]),
            (bob, [0x22; 16], [10.0f64, 64.0, 0.0]),
        ] {
            let mut player = VoicePlayerState::new(uuid, secret);
            player.pos = pos;
            relay.state_mut().upsert_player(player);
        }

        let config = VoiceClientConfig {
            relay_addr,
            player_uuid: alice,
            secret: [0x11; 16],
            max_distance: 48.0,
            whisper_distance: 16.0,
            push_to_talk: false,
            vad_threshold: 0.02,
        };
        let mut client = Vcr1VoiceClient::connect_with_capture(
            config,
            Box::new(PacedTone::new(0.5)),
        )
        .expect("connect");
        assert_eq!(client.capture_label(), "test-paced");
        assert_eq!(client.state(), VoiceConnectionState::Authenticating);

        // The peer: a plain UDP socket standing in for the second player.
        let peer = UdpSocket::bind("127.0.0.1:0").expect("bind peer");
        peer.set_read_timeout(Some(Duration::from_millis(5)))
            .expect("peer timeout");
        connect_and_authenticate(&mut relay, relay_addr, &mut client, bob, [0x22; 16], &peer);

        // Upstream: the client's tone must reach the peer intact, with the exact
        // squared distance the relay measured.
        let mut heard: Vec<VoicePacket> = Vec::new();
        let mut buf = [0u8; RECV_BUF_BYTES];
        for _ in 0..500 {
            relay.poll_once(Instant::now()).expect("relay poll");
            let _ = client.pump(Instant::now(), false, false, false);
            while let Ok((n, _)) = peer.recv_from(&mut buf) {
                if let Ok(packet @ VoicePacket::PlayerSound { .. }) = decode_packet(&buf[..n]) {
                    heard.push(packet);
                }
            }
            if !heard.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(
            client.tx_frames() >= 1,
            "the client must transmit while the gate is open"
        );
        assert!(client.is_transmitting(), "audio went out this pump");
        let Some(VoicePacket::PlayerSound {
            sender_uuid,
            seq,
            distance_sq,
            group,
            opus_payload,
            whispering,
        }) = heard.first().cloned()
        else {
            panic!("expected a PlayerSound at the peer, got {heard:?}");
        };
        assert_eq!(sender_uuid, alice);
        assert_eq!(seq, 1, "the first microphone frame is sequence 1");
        assert!(!group);
        assert!(!whispering);
        assert!(
            (distance_sq - 100.0).abs() < 0.01,
            "distance_sq {distance_sq} must be the exact 10-block square"
        );
        let peer_codec = AdpcmVoiceCodec::new();
        let received = peer_codec.decode(&opus_payload).expect("peer decode");
        let loudest = received.iter().fold(0.0f32, |acc, s| acc.max(s.abs()));
        assert!(loudest > 0.3, "peer must hear the tone, peak {loudest}");

        // Muting stops transmission immediately, without touching receive.
        let before = client.tx_frames();
        let _ = client.pump(Instant::now(), false, true, false);
        assert_eq!(client.tx_frames(), before, "a muted mic sends nothing");
        assert!(!client.is_transmitting());

        // Downstream: a frame from the peer decodes into a DecodedVoiceFrame, and
        // a duplicate of the same sequence is dropped.
        let bob_payload = peer_codec.encode(&tone(0.25), false).expect("encode");
        let datagram = encode_packet(&VoicePacket::MicFrame {
            player_uuid: bob,
            seq: 7,
            whispering: true,
            opus_payload: bob_payload,
        })
        .expect("encode mic");
        peer.send_to(&datagram, relay_addr).expect("peer mic");
        let mut frames = Vec::new();
        for _ in 0..500 {
            relay.poll_once(Instant::now()).expect("relay poll");
            frames.extend(client.pump(Instant::now(), true, true, false));
            if !frames.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(frames.len(), 1, "exactly one frame must arrive: {frames:?}");
        let frame = &frames[0];
        assert_eq!(frame.sender_uuid, bob);
        assert_eq!(frame.seq, 7);
        assert!(frame.whispering);
        assert_eq!(frame.group, VoiceGroupKind::Open, "proximity delivery");
        assert!((frame.distance_sq - 100.0).abs() < 0.01);
        assert_eq!(frame.samples.len(), VOICE_FRAME_SAMPLES);
        assert_eq!(client.active_speakers(), vec![bob]);
        assert_eq!(client.rx_frames(), 1);

        // A duplicate of the same sequence is stale, not replayed.
        peer.send_to(&datagram, relay_addr).expect("peer mic dup");
        for _ in 0..500 {
            relay.poll_once(Instant::now()).expect("relay poll");
            let dup = client.pump(Instant::now(), true, true, false);
            if client.dropped_stale() > 0 {
                assert!(dup.is_empty(), "a stale frame must not be delivered");
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(client.dropped_stale(), 1, "the duplicate is counted");
        assert_eq!(client.rx_frames(), 1, "and never decoded into the mix");
        assert_eq!(client.dropped_malformed(), 0);

        // KeepAlive: the clock is the caller's, so a session jump of one interval
        // must produce the probe — and the relay must answer its nonce.
        let ahead = Instant::now() + KEEPALIVE_INTERVAL + Duration::from_millis(10);
        let _ = client.pump(ahead, false, true, false);
        for _ in 0..500 {
            relay.poll_once(Instant::now()).expect("relay poll");
            let _ = client.pump(Instant::now(), false, true, false);
            if client.keepalive_acknowledged() {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(
            client.keepalive_acknowledged(),
            "the relay must acknowledge the keep-alive"
        );

        client.shutdown();
        assert_eq!(client.state(), VoiceConnectionState::Disconnected);
        assert_eq!(client.capture_label(), "null");
        assert!(client.active_speakers().is_empty());
        assert!(client.pump(Instant::now(), true, false, false).is_empty());
    }

    /// Push-to-talk is end-to-end: with the key up nothing reaches the relay, with
    /// it held the peer receives audio.
    #[test]
    fn push_to_talk_holds_the_microphone_closed_until_held() {
        let mut relay = UdpVoiceRelay::bind(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            VoiceRelayState::new(VoiceRelayConfig::default()),
        )
        .expect("bind relay");
        let relay_addr = relay.local_addr().expect("relay address");
        let alice = [0xA1; 16];
        let bob = [0xB0; 16];
        for (uuid, secret) in [(alice, [0x11; 16]), (bob, [0x22; 16])] {
            // Both at the origin, so proximity always reaches the peer.
            relay
                .state_mut()
                .upsert_player(VoicePlayerState::new(uuid, secret));
        }
        let peer = UdpSocket::bind("127.0.0.1:0").expect("bind peer");
        peer.set_read_timeout(Some(Duration::from_millis(5)))
            .expect("peer timeout");

        let mut client = Vcr1VoiceClient::connect_with_capture(
            VoiceClientConfig {
                relay_addr,
                player_uuid: alice,
                secret: [0x11; 16],
                max_distance: 48.0,
                whisper_distance: 16.0,
                push_to_talk: true,
                vad_threshold: 0.02,
            },
            Box::new(PacedTone::new(0.5)),
        )
        .expect("connect");
        connect_and_authenticate(&mut relay, relay_addr, &mut client, bob, [0x22; 16], &peer);
        client.set_push_to_talk(true);
        assert!(client.config().push_to_talk);

        // Key up: the loud capture never leaves the client, even though voice
        // activity is clearly detected.
        let mut buf = [0u8; RECV_BUF_BYTES];
        for _ in 0..40 {
            let _ = client.pump(Instant::now(), false, false, false);
            relay.poll_once(Instant::now()).expect("relay poll");
        }
        assert!(
            client.last_vad_rms() > 0.2,
            "the gate saw a loud frame, RMS {}",
            client.last_vad_rms()
        );
        assert_eq!(
            client.tx_frames(),
            0,
            "push-to-talk closed transmits nothing"
        );
        assert!(!client.is_transmitting());
        while peer.recv_from(&mut buf).is_ok() {}

        // Key down: audio flows.
        let mut heard = 0usize;
        for _ in 0..500 {
            let _ = client.pump(Instant::now(), true, false, false);
            relay.poll_once(Instant::now()).expect("relay poll");
            while let Ok((n, _)) = peer.recv_from(&mut buf) {
                if decode_packet(&buf[..n]).is_ok() {
                    heard += 1;
                }
            }
            if heard > 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(heard > 0, "holding push-to-talk must transmit");
        assert!(client.tx_frames() > 0);
        assert!(client.is_transmitting(), "the last pump sent audio");
    }
}
