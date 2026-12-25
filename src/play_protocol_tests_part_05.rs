// SPDX-License-Identifier: LGPL-3.0-or-later

/// The admission and bounded-wait contract of `sendNextChunks`, driven through
/// the production pass instead of a helper simulation: a column inside the
/// player's window is admitted because the *column* exists for this client, and
/// a column the sender still cannot deliver is reported and forced rather than
/// silently withheld.
#[cfg(all(test, megu_vanilla_data))]
#[path = "play_protocol/chunk_delivery_admission_tests.rs"]
mod chunk_delivery_admission_tests;

