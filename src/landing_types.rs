// SPDX-License-Identifier: LGPL-3.0-or-later
// Extracted into `megu_sim::landing_types`; keep the host `ITEM_NAMES` cross-check here.
pub(crate) use megu_sim::landing_types::*;

#[cfg(test)]
mod landing_types_host_tests {
    use super::*;

    #[test]
    fn first_mod_item_id_matches_host_item_names_len() {
        assert_eq!(FIRST_MOD_ITEM_ID as usize, crate::ITEM_NAMES.len());
    }
}
