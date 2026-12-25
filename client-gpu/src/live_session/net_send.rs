// SPDX-License-Identifier: LGPL-3.0-or-later
//! The single outgoing-`WorkerCommand` seam with drop telemetry.
//!
//! Every session→worker push goes through [`LiveSession::send_cmd`] or
//! [`LiveSession::send_lossy`], so a wedged or disconnected worker shows up as a
//! countable drop ([`LiveSession::outgoing_cmd_drops`]) instead of input that
//! silently disappears in 51 separate `try_send` call sites.
//!
//! The counter lives in a [`Cell`] so the seam also works from the `&self`
//! packet emitters (`rename_item`, `send_update_sign`, …) that the UI calls
//! through a shared borrow: the borrow checker forbids `&mut self` there, and
//! widening those signatures would change the public API.

use std::sync::mpsc::TrySendError;

use super::*;

impl LiveSession {
    /// Queue one `WorkerCommand` for the worker thread.
    ///
    /// Returns `false` when the bounded channel was full or the worker is gone;
    /// that drop increments [`Self::outgoing_cmd_drops`].
    pub(in crate::live_session) fn send_cmd(&self, cmd: WorkerCommand) -> bool {
        match self.outgoing.try_send(cmd) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {
                self.outgoing_cmd_drops
                    .set(self.outgoing_cmd_drops.get().saturating_add(1));
                false
            }
        }
    }

    /// Queue a command the next frame supersedes, so losing it costs at most one
    /// tick of input (`movement`, vehicle steering).
    ///
    /// Identical delivery to [`Self::send_cmd`]; the separate name records that
    /// the caller tolerates the drop, and drops are still counted.
    pub(in crate::live_session) fn send_lossy(&self, cmd: WorkerCommand) -> bool {
        self.send_cmd(cmd)
    }

    /// `WorkerCommand` pushes the bounded worker channel refused.
    ///
    /// Non-zero means the worker is slower than the event loop or has exited;
    /// input that reaches this counter never reached the socket.
    pub fn outgoing_cmd_drops(&self) -> u64 {
        self.outgoing_cmd_drops.get()
    }

    /// O(1) lock-free audio command submission for the render thread —
    /// `false` when no dedicated mix thread runs (callers keep the
    /// synchronous `ingest`/`pump` path).
    pub fn submit_audio_cmd_nonblocking(&self, cmd: AudioCmd) -> bool {
        self.audio.submit_cmd_nonblocking(cmd)
    }
}
