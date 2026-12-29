// SPDX-License-Identifier: LGPL-3.0-or-later
// Extracted into `megu_server_net::server_reliability`; only the host
// `server_stores_root()` online-auth slot accessor stays wired here.
use crate::server_stores_root;
use megu_core::MutexExt;
use std::sync::{Arc, Mutex};

pub(crate) use megu_server_net::server_reliability::*;

pub(crate) fn online_auth_slot() -> &'static Mutex<Option<Arc<dyn OnlineAuth>>> {
    &server_stores_root().online_auth_slot
}

/// Install (or clear) the online-mode provider. Startup wiring and tests use
/// this; the login path reads through `online_auth_provider`.
pub(crate) fn set_online_auth_provider(provider: Option<Arc<dyn OnlineAuth>>) {
    *online_auth_slot().lock_unpoison() = provider;
}

/// The installed provider, or `None` when online mode must fail closed.
pub(crate) fn online_auth_provider() -> Option<Arc<dyn OnlineAuth>> {
    online_auth_slot().lock_unpoison().clone()
}
