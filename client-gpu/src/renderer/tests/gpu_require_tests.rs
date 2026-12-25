// SPDX-License-Identifier: LGPL-3.0-or-later

use super::super::device::parse_require_gpu;

/// Only the two documented spellings are a switch: `"yes"` is a
/// configuration error rather than a truthy read that could silently
/// disable the strictness the operator asked for.
#[test]
fn strict_mode_reads_only_zero_and_one() {
    assert!(!parse_require_gpu(None));
    assert!(!parse_require_gpu(Some("")));
    assert!(!parse_require_gpu(Some("0")));
    assert!(parse_require_gpu(Some("1")));
}

#[test]
#[should_panic(expected = "MEGU_REQUIRE_GPU must be 0 or 1")]
fn an_undocumented_spelling_is_a_configuration_error() {
    parse_require_gpu(Some("yes"));
}
