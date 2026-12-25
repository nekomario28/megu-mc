// SPDX-License-Identifier: LGPL-3.0-or-later
//! Display language and the bilingual label selector.

// ---------------------------------------------------------------------------
// Language
// ---------------------------------------------------------------------------

/// Resolved display language.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UiLang {
    /// English labels.
    #[default]
    En,
    /// Japanese labels (rendered with fallback glyphs until a CJK atlas is
    /// wired in; the strings themselves are complete).
    Ja,
}

/// The player's language *preference* (`Auto` resolves to [`UiLang::En`]
/// deterministically — there is no OS locale dependency in this crate).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LanguageSetting {
    /// Follow the (deterministic) built-in default: English.
    #[default]
    Auto,
    /// Always English.
    English,
    /// Always Japanese.
    Japanese,
}

impl LanguageSetting {
    /// All selectable values, in cycle order.
    pub const ALL: [Self; 3] = [Self::Auto, Self::English, Self::Japanese];

    pub fn next(self) -> Self {
        Self::ALL[(self.index() + 1) % Self::ALL.len()]
    }

    pub(super) fn index(self) -> usize {
        match self {
            Self::Auto => 0,
            Self::English => 1,
            Self::Japanese => 2,
        }
    }

    /// The language actually used for rendering.
    pub const fn resolve(self) -> UiLang {
        match self {
            Self::Auto | Self::English => UiLang::En,
            Self::Japanese => UiLang::Ja,
        }
    }

    pub const fn label_en(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::English => "English",
            Self::Japanese => "Japanese",
        }
    }
}

/// Bilingual label selection: `tr(lang, "English text", "日本語テキスト")`.
pub fn tr<'a>(lang: UiLang, en: &'a str, ja: &'a str) -> &'a str {
    match lang {
        UiLang::En => en,
        UiLang::Ja => ja,
    }
}
