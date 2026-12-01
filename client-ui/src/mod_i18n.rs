// SPDX-License-Identifier: LGPL-3.0-or-later
//! Lightweight UI-facing labels for dynamically registered mod content.

use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug, Default)]
pub struct UiModStrings {
    strings: BTreeMap<(String, String), String>,
}

impl UiModStrings {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, locale: &str, id: &str, label: impl Into<String>) {
        self.strings
            .insert((normalize(locale), id.to_owned()), label.into());
    }

    pub fn lookup(&self, id: &str, locale: &str) -> Option<String> {
        let locale = normalize(locale);
        self.strings
            .get(&(locale, id.to_owned()))
            .or_else(|| self.strings.get(&("en_us".to_owned(), id.to_owned())))
            .cloned()
    }

    pub fn resolve(&self, id: &str, locale: &str) -> String {
        self.lookup(id, locale).unwrap_or_else(|| humanize(id))
    }
}

/// `mod_id → display name` gathered from the loader metadata a pack ships
/// (`META-INF/neoforge.mods.toml` / `META-INF/mods.toml` `displayName`,
/// `fabric.mod.json` / `quilt.mod.json` `name`).
///
/// Attribution is data, never code: the label under an item name is either
/// the string the mod itself declared here, or the namespace humanized by
/// [`humanize`]. There is no per-mod arm anywhere in this module, so a newly
/// installed mod reads correctly without a Megu change.
pub type ModDisplayNames = HashMap<String, String>;

pub fn format_item_tooltip(
    id: &str,
    custom_name: Option<&str>,
    mod_strings: &UiModStrings,
    locale: &str,
) -> (String, String) {
    format_item_tooltip_with_mod_names(id, custom_name, mod_strings, None, locale)
}

/// [`format_item_tooltip`] with the pack's loader-declared mod names.
///
/// The caller supplies [`ModDisplayNames`] built from the JARs it loaded;
/// `None` (or a mod absent from the map) falls back to the humanized
/// namespace, so the unbranded path is still correct for every mod id.
pub fn format_item_tooltip_with_mod_names(
    id: &str,
    custom_name: Option<&str>,
    mod_strings: &UiModStrings,
    mod_names: Option<&ModDisplayNames>,
    locale: &str,
) -> (String, String) {
    let namespace = id.split_once(':').map(|(ns, _)| ns).unwrap_or("minecraft");
    let attribution = if namespace == "minecraft" {
        String::new()
    } else {
        namespace_label(namespace, mod_names)
    };
    (
        custom_name
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                let suffix = id.replace(':', ".");
                mod_strings
                    .lookup(&format!("item.{suffix}"), locale)
                    .or_else(|| mod_strings.lookup(&format!("block.{suffix}"), locale))
                    .unwrap_or_else(|| humanize(id))
            }),
        attribution,
    )
}

fn normalize(locale: &str) -> String {
    locale.trim().replace('-', "_").to_ascii_lowercase()
}

fn humanize(id: &str) -> String {
    let name = id
        .split_once(':')
        .map_or(id, |(_, tail)| tail)
        .replace(['_', '-'], " ");
    let mut result = String::new();
    let mut capitalize = true;
    for c in name.chars() {
        if c.is_whitespace() {
            capitalize = true;
            result.push(c);
        } else if capitalize {
            result.extend(c.to_uppercase());
            capitalize = false;
        } else {
            result.push(c);
        }
    }
    result
}

/// Attribution label for a non-vanilla namespace: the display name the pack's
/// loader metadata declares for that mod id, else the namespace humanized.
fn namespace_label(namespace: &str, mod_names: Option<&ModDisplayNames>) -> String {
    mod_names
        .and_then(|names| mod_display_name(names, namespace))
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map_or_else(|| humanize(namespace), str::to_owned)
}

/// Loader ids and content namespaces spell the same mod differently
/// (`farmers-delight` vs `farmersdelight`), so the exact id wins and the
/// separator-folded id is the second pass — still a pure identity rule, not a
/// per-mod table.
fn mod_display_name<'a>(names: &'a ModDisplayNames, namespace: &str) -> Option<&'a str> {
    if let Some(name) = names.get(namespace) {
        return Some(name.as_str());
    }
    let folded = fold_separators(namespace);
    names
        .iter()
        .find(|(id, _)| fold_separators(id) == folded)
        .map(|(_, name)| name.as_str())
}

/// Lowercase with `_`/`-` removed — the identity under which a loader id and a
/// content namespace agree.
fn fold_separators(id: &str) -> String {
    id.chars()
        .filter(|c| *c != '_' && *c != '-')
        .flat_map(char::to_lowercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mod_names(entries: &[(&str, &str)]) -> ModDisplayNames {
        entries
            .iter()
            .map(|(id, name)| ((*id).to_owned(), (*name).to_owned()))
            .collect()
    }

    #[test]
    fn localized_tooltip_has_namespace_attribution() {
        let mut strings = UiModStrings::new();
        strings.insert("ja_jp", "item.create.wrench", "レンチ");
        strings.insert("en_us", "item.create.wrench", "Wrench");
        assert_eq!(
            format_item_tooltip("create:wrench", None, &strings, "ja-JP"),
            ("レンチ".into(), "Create".into())
        );
        assert_eq!(
            strings.resolve("item.custom:moon_stone", "fr_fr"),
            "Moon Stone"
        );
    }

    /// The attribution path is generic: any namespace, including mods Megu has
    /// never heard of, humanizes without a per-mod arm.
    #[test]
    fn any_namespace_humanizes_without_a_per_mod_arm() {
        for (namespace, label) in [
            ("create", "Create"),
            ("farmersdelight", "Farmersdelight"),
            ("farmers_delight", "Farmers Delight"),
            ("some-new-mod", "Some New Mod"),
            ("arbitrarymod", "Arbitrarymod"),
        ] {
            let (_, attribution) = format_item_tooltip(
                &format!("{namespace}:thing"),
                None,
                &UiModStrings::new(),
                "en_us",
            );
            assert_eq!(attribution, label, "{namespace}");
        }
    }

    /// A loader-declared `displayName` wins over the humanized namespace — the
    /// only path that can produce a label the humanizer cannot derive.
    #[test]
    fn loader_display_name_overrides_the_humanized_label() {
        let names = mod_names(&[
            ("farmersdelight", "Farmer's Delight"),
            ("examplemod", "Example Mod"),
        ]);
        assert_eq!(
            format_item_tooltip_with_mod_names(
                "farmersdelight:skillet",
                Some("Old Pan"),
                &UiModStrings::new(),
                Some(&names),
                "en_us"
            ),
            ("Old Pan".into(), "Farmer's Delight".into())
        );
        assert_eq!(
            format_item_tooltip_with_mod_names(
                "examplemod:widget",
                None,
                &UiModStrings::new(),
                Some(&names),
                "en_us"
            ),
            ("Widget".into(), "Example Mod".into())
        );
        // Unknown mod ids keep the generic humanizer even with a map present.
        assert_eq!(
            format_item_tooltip_with_mod_names(
                "unlisted_mod:gadget",
                None,
                &UiModStrings::new(),
                Some(&names),
                "en_us"
            ),
            ("Gadget".into(), "Unlisted Mod".into())
        );
    }

    #[test]
    fn loader_ids_match_namespaces_across_separators() {
        let names = mod_names(&[("farmers-delight", "Farmer's Delight")]);
        assert_eq!(
            namespace_label("farmersdelight", Some(&names)),
            "Farmer's Delight"
        );
        assert_eq!(namespace_label("farmersdelight", None), "Farmersdelight");
    }

    #[test]
    fn blank_display_name_falls_back_to_the_humanizer() {
        let names = mod_names(&[("examplemod", "   "), ("other", "")]);
        assert_eq!(namespace_label("examplemod", Some(&names)), "Examplemod");
        assert_eq!(namespace_label("other", Some(&names)), "Other");
        assert_eq!(namespace_label("missing", Some(&names)), "Missing");
    }

    #[test]
    fn vanilla_namespace_has_no_attribution() {
        assert_eq!(
            format_item_tooltip("minecraft:stone", None, &UiModStrings::new(), "en_us").1,
            ""
        );
    }
}
