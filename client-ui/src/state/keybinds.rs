// SPDX-License-Identifier: LGPL-3.0-or-later
//! Key bind capture, reset, and the binding registry.

use super::settings_session::UiSettings;
use super::settings_visual::KeyBindings;
use super::tabs::{KeybindCategory, KeybindRow};
use super::ui_state::UiState;

// ---------------------------------------------------------------------------
// Key Binds registry (generic vanilla + mod rebinding)
// ---------------------------------------------------------------------------

impl UiState {
    /// Register the mod key bindings a jar scan discovered so they show up in
    /// Controls → Key Binds under their own category.
    ///
    /// Re-registering (a mod reload, a second scan) is idempotent and keeps the
    /// binding the player already chose; only identity, category, default and
    /// context are refreshed from the descriptor.
    pub fn register_mod_keybinds(&mut self, mods: &[crate::qol_helpers::ModKeybindDescriptor]) {
        self.keybinds.register_mods(mods);
    }

    /// Live binding of one action id: the legacy `[keys]` slot first, then the
    /// extra-keybind map, then the registry row's own value.
    pub fn keybind_binding(&self, id: &str) -> String {
        if let Some(index) = self.settings.keys.index_of_id(id) {
            if let Some(value) = self.settings.keys.get(index) {
                return value.to_string();
            }
        }
        if let Some(value) = self.settings.extra_keybinds.get(id) {
            return value.clone();
        }
        self.keybinds
            .index_of_id(id)
            .and_then(|index| self.keybinds.entries.get(index))
            .map(|entry| entry.key.clone())
            .unwrap_or_default()
    }

    /// Push the live bindings onto the registry rows so the Key Binds list and
    /// its conflict check see exactly what the game dispatches on. The host
    /// calls this after loading settings or importing an `options.txt`.
    pub fn sync_keybind_rows(&mut self) {
        for index in 0..self.keybinds.entries.len() {
            let id = self.keybinds.entries[index].id.clone();
            if id.is_empty() {
                continue;
            }
            let binding = self.keybind_binding(&id);
            if !binding.is_empty() {
                self.keybinds.entries[index].key = binding;
            }
        }
    }

    /// Bind action `id` (vanilla or mod) to `input`, writing the owning
    /// settings slot and the registry row together. Returns whether the action
    /// is known.
    pub fn rebind_key(&mut self, id: &str, input: &str) -> bool {
        let binding = crate::qol_helpers::canonical_binding_name(input);
        let legacy = self.settings.keys.index_of_id(id);
        if legacy.is_none() && self.keybinds.index_of_id(id).is_none() {
            return false;
        }
        match legacy {
            Some(index) => {
                self.settings.keys.set(index, binding.clone());
            }
            None => {
                self.settings
                    .extra_keybinds
                    .insert(id.to_string(), binding.clone());
            }
        }
        self.keybinds.rebind(id, &binding);
        if self.capturing_keybind_id.as_deref() == Some(id) {
            self.capturing_keybind_id = None;
        }
        true
    }

    /// Unbind action `id`. This is what `Escape` does while a rebind is
    /// capturing, exactly like vanilla's `KeyBindsList`.
    pub fn unbind_key(&mut self, id: &str) -> bool {
        self.rebind_key(id, crate::qol_helpers::UNBOUND_BINDING)
    }

    /// Restore one action's default binding — the legacy `[keys]` default for
    /// the original seventeen, the registered default for everything else
    /// (including mod binds).
    pub fn reset_keybind(&mut self, id: &str) -> bool {
        if let Some(index) = self.settings.keys.index_of_id(id) {
            let default = KeyBindings::default()
                .get(index)
                .unwrap_or_default()
                .to_string();
            return self.rebind_key(id, &default);
        }
        let Some(default) = self
            .keybinds
            .index_of_id(id)
            .and_then(|index| self.keybinds.entries.get(index))
            .map(|entry| entry.default_key.clone())
        else {
            return false;
        };
        self.rebind_key(id, &default)
    }

    /// Restore every vanilla and mod binding to its default.
    pub fn reset_all_keybinds(&mut self) {
        self.settings.keys = KeyBindings::default();
        // Not `clear()`: Megu's own actions ship a default binding (the
        // claims map on `KeyM`), and `Reset All` must land back on it.
        self.settings.extra_keybinds = UiSettings::builtin_extra_keybinds();
        self.keybinds.reset_all();
        self.capturing_keybind_id = None;
    }

    /// The Key Binds list: every registered row grouped by category, with the
    /// live binding and the conflict/capture state the painter needs.
    ///
    /// Category order is the registry's first-registration order, so vanilla
    /// categories keep vanilla's order and a mod category lands where its mod
    /// registered it — no hardcoded category list anywhere.
    pub fn keybind_categories(&self) -> Vec<KeybindCategory> {
        let conflicts = crate::qol_helpers::detect_keybind_conflicts(&self.keybinds);
        let conflicted = crate::qol_helpers::conflicted_bind_indices(&conflicts);
        let mut categories: Vec<KeybindCategory> = Vec::new();
        for (category, rows) in self.keybinds.category_groups() {
            let mut entries = Vec::with_capacity(rows.len());
            for index in rows {
                let Some(entry) = self.keybinds.entries.get(index) else {
                    continue;
                };
                let key = if entry.id.is_empty() {
                    entry.key.clone()
                } else {
                    self.keybind_binding(&entry.id)
                };
                entries.push(KeybindRow {
                    id: entry.id.clone(),
                    action: entry.action.clone(),
                    category: entry.category_key().to_string(),
                    key: if key.is_empty() {
                        entry.key.clone()
                    } else {
                        key
                    },
                    default_key: entry.default_key.clone(),
                    mod_id: entry.mod_id.clone(),
                    conflicted: conflicted.contains(&index),
                    capturing: !entry.id.is_empty()
                        && self.capturing_keybind_id.as_deref() == Some(entry.id.as_str()),
                });
            }
            categories.push(KeybindCategory {
                category,
                rows: entries,
            });
        }
        categories
    }

    /// Flattened Key Binds row order — the index space
    /// [`WidgetId::KeyBindRow`] and [`WidgetId::KeyBindReset`] use, shared by
    /// the painter and the click router so they cannot disagree.
    pub fn keybind_row_order(&self) -> Vec<String> {
        self.keybind_categories()
            .into_iter()
            .flat_map(|category| category.rows.into_iter().map(|row| row.id))
            .collect()
    }

    /// Canonical action id at `index` in [`Self::keybind_row_order`].
    pub fn keybind_id_at(&self, index: usize) -> Option<String> {
        self.keybind_row_order().into_iter().nth(index)
    }

    /// Lines the Key Binds list paints above its footer: one per category
    /// header plus one per binding row. Layout and the scroll limit both
    /// measure with it, so the last row can always be scrolled into view.
    pub fn keybind_list_lines(&self) -> i32 {
        self.keybind_categories()
            .iter()
            .map(|category| 1 + category.rows.len() as i32)
            .sum()
    }

    /// Index of the last row the Key Binds list paints: the `Reset All` / `Done`
    /// row, or the capture prompt below it while a rebind is armed.
    pub fn keybind_list_last_line(&self) -> i32 {
        let lines = self.keybind_list_lines();
        if self.capturing_keybind_id.is_some() {
            lines + 1
        } else {
            lines
        }
    }
}
