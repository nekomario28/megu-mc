// SPDX-License-Identifier: LGPL-3.0-or-later
//! Standalone server networking, event-loop reactor, async chunk delivery,
//! chunk-batch pacing, ingress guard, tick telemetry, and structured log
//! filtering extracted from the root server crate.

pub mod anticheat;
pub mod async_chunk_delivery;
pub mod chunk_ack;
pub mod chunk_window;
pub mod connection_limits;
pub mod ingress_guard;
pub mod log_filter;
pub mod net_reactor;
pub mod server_config;
pub mod server_ops;
pub mod server_reliability;
pub mod tick_stats;
pub mod voice_bridge;
#[cfg(test)]
pub(crate) use test_lock::world_guard;

#[cfg(test)]
mod test_lock {
    pub(crate) fn world_guard() -> std::sync::MutexGuard<'static, ()> {
        static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        use megu_core::MutexExt;
        TEST_LOCK.lock_unpoison()
    }
}
