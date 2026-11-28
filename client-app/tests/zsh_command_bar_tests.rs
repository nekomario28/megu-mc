// SPDX-License-Identifier: LGPL-3.0-or-later
//! Behavior tests for the zsh-style command bar: readline editing, ghost text,
//! reverse search, completion cycling, syntax highlighting, and badges.

use megu_client::zsh_command_bar::{
    is_allowed_chat_character, normalize_chat_message, BadgeKind, BadgeSide, CommandBarAction,
    CommandKey, CompletionCandidate, HighlightColor, HighlightKind, ZshCommandBar,
    CHAT_MESSAGE_MAX_CHARS, GLYPH_PIXELS,
};

fn candidate_for(bar: &ZshCommandBar, text: &str) -> CompletionCandidate {
    bar.completions()
        .into_iter()
        .find(|candidate| candidate.text == text)
        .unwrap_or_else(|| panic!("missing completion '{text}' for '{}'", bar.text()))
}

fn assert_badge(candidate: &CompletionCandidate, kind: BadgeKind, sprite_key: &str) {
    assert_eq!(candidate.badge_side, BadgeSide::Left);
    let badge = candidate
        .badge
        .clone()
        .unwrap_or_else(|| panic!("candidate '{}' has no badge", candidate.text));
    assert_eq!(badge.kind, kind);
    assert_eq!(badge.sprite_key, sprite_key);
    assert_eq!(badge.glyph_8x8.len(), GLYPH_PIXELS);
    assert!(
        badge.glyph_8x8.iter().any(|&pixel| pixel != 0),
        "badge glyph for '{sprite_key}' is empty"
    );
}

#[test]
fn readline_editing_controls() {
    let mut bar = ZshCommandBar::new();
    bar.set_text("/give @p diamond_sword");

    assert_eq!(bar.handle_key(CommandKey::CtrlW), CommandBarAction::Changed);
    assert_eq!(bar.text(), "/give @p ");
    assert_eq!(bar.cursor(), bar.text().len());

    bar.handle_key(CommandKey::CtrlA);
    assert_eq!(bar.cursor(), 0);
    bar.handle_key(CommandKey::CtrlE);
    assert_eq!(bar.cursor(), bar.text().len());

    bar.set_cursor(3);
    bar.handle_key(CommandKey::CtrlU);
    assert_eq!(bar.text(), "ve @p ");
    assert_eq!(bar.cursor(), 0);
}

#[test]
fn ghost_text_accepts_history_and_completion_suggestions() {
    let mut bar = ZshCommandBar::new();
    bar.push_history_entry("/give @p diamond_sword");
    bar.set_text("/giv");
    assert_eq!(bar.ghost_text(), "e @p diamond_sword");
    assert!(bar.accept_ghost_text());
    assert_eq!(bar.text(), "/give @p diamond_sword");

    let mut bar = ZshCommandBar::new();
    bar.set_text("/gi");
    assert_eq!(bar.ghost_text(), "ve");
    assert_eq!(
        bar.handle_key(CommandKey::End),
        CommandBarAction::GhostAccepted
    );
    assert_eq!(bar.text(), "/give");
}

#[test]
fn reverse_incremental_search_finds_history() {
    let mut bar = ZshCommandBar::new();
    bar.push_history_entry("/give @p diamond_sword");
    bar.push_history_entry("/summon zombie ~ ~ ~");
    bar.push_history_entry("/tp @a 0 0 0");
    bar.set_text("draft");

    assert_eq!(
        bar.handle_key(CommandKey::CtrlR),
        CommandBarAction::ReverseSearchStarted
    );
    assert!(bar.is_reverse_search_active());
    assert_eq!(bar.handle_char('s'), CommandBarAction::ReverseSearchChanged);
    assert_eq!(
        bar.reverse_search_match().as_deref(),
        Some("/summon zombie ~ ~ ~")
    );
    assert_eq!(
        bar.handle_key(CommandKey::Enter),
        CommandBarAction::ReverseSearchFinished
    );
    assert_eq!(bar.text(), "/summon zombie ~ ~ ~");
    assert!(!bar.is_reverse_search_active());
}

#[test]
fn tab_opens_then_applies_then_cycles_completions() {
    let mut bar = ZshCommandBar::new();
    bar.set_text("/summon ");

    // Vanilla `CommandSuggestions`: the first Tab only builds the list.
    let opened = bar.handle_key(CommandKey::Tab);
    assert_eq!(
        opened,
        CommandBarAction::SuggestionsOpened,
        "first Tab must open the list, not apply an entry"
    );
    assert_eq!(bar.text(), "/summon ");
    assert!(bar.completion_menu_active());
    assert!(!bar.suggestions_applied());

    // The second Tab writes the highlighted entry into the input.
    let applied = bar.handle_key(CommandKey::Tab);
    assert!(
        matches!(applied, CommandBarAction::Completed { index: 0, .. }),
        "unexpected apply action: {applied:?}"
    );
    assert_eq!(bar.text(), "/summon allay");
    assert!(bar.suggestions_applied());

    // Every press after that cycles.
    let second = bar.handle_key(CommandKey::Tab);
    assert!(
        matches!(second, CommandBarAction::Completed { index: 1, .. }),
        "unexpected second completion action: {second:?}"
    );
    assert_eq!(bar.text(), "/summon armadillo");

    let back = bar.handle_key(CommandKey::ShiftTab);
    assert!(
        matches!(back, CommandBarAction::Completed { index: 0, .. }),
        "unexpected reverse completion action: {back:?}"
    );
    assert_eq!(bar.text(), "/summon allay");
}

#[test]
fn arrows_move_the_suggestion_highlight_before_tab_applies_it() {
    let mut bar = ZshCommandBar::new();
    bar.set_text("/summon ");
    assert_eq!(
        bar.handle_key(CommandKey::Tab),
        CommandBarAction::SuggestionsOpened
    );

    // Vanilla: Up/Down walk the list and leave the input alone.
    assert_eq!(bar.handle_key(CommandKey::Down), CommandBarAction::Changed);
    assert_eq!(bar.text(), "/summon ");
    assert!(!bar.suggestions_applied());

    // The next Tab applies whichever entry the arrows highlighted.
    let applied = bar.handle_key(CommandKey::Tab);
    assert!(
        matches!(applied, CommandBarAction::Completed { index: 1, .. }),
        "unexpected apply action after Down: {applied:?}"
    );
    assert_eq!(bar.text(), "/summon armadillo");

    // Up wraps back to the head of the list.
    bar.set_text("/summon ");
    bar.handle_key(CommandKey::Tab);
    bar.handle_key(CommandKey::Down);
    bar.handle_key(CommandKey::Up);
    let wrapped = bar.handle_key(CommandKey::Tab);
    assert!(
        matches!(wrapped, CommandBarAction::Completed { index: 0, .. }),
        "unexpected wrap action: {wrapped:?}"
    );
    assert_eq!(bar.text(), "/summon allay");
}

#[test]
fn escape_closes_the_suggestion_list_and_keeps_the_line() {
    let mut bar = ZshCommandBar::new();
    bar.set_text("/summon ");
    bar.handle_key(CommandKey::Tab);
    assert!(bar.completion_menu_active());

    assert_eq!(
        bar.handle_key(CommandKey::Escape),
        CommandBarAction::Changed
    );
    assert!(!bar.completion_menu_active());
    assert_eq!(bar.text(), "/summon ", "closing the list keeps the draft");
}

#[test]
fn server_suggestions_fill_the_list_without_rewriting_the_input() {
    let mut bar = ZshCommandBar::new();
    bar.set_text("/g");
    assert!(bar.apply_server_suggestions(1, 1, &["give".to_owned(), "gamemode".to_owned()]));

    // Vanilla splits the reply (fills `Suggestions`) from the Tab write.
    assert_eq!(bar.text(), "/g");
    assert!(!bar.suggestions_applied());
    assert_eq!(bar.completion_menu_list().map(|(_, index)| index), Some(0));

    let applied = bar.handle_key(CommandKey::Tab);
    assert!(
        matches!(applied, CommandBarAction::Completed { index: 0, .. }),
        "unexpected apply action: {applied:?}"
    );
    assert_eq!(bar.text(), "/give");
}

#[test]
fn syntax_highlighting_marks_valid_and_invalid_commands() {
    let mut bar = ZshCommandBar::new();
    bar.set_text("/give @p diamond_sword");
    let spans = bar.syntax_highlight();
    assert_eq!(spans[0].kind, HighlightKind::Command);
    assert_eq!(spans[0].color, HighlightColor::Green);
    assert_eq!(spans[1].kind, HighlightKind::TargetSelector);
    assert_eq!(spans[1].color, HighlightColor::Yellow);
    assert_eq!(spans[2].kind, HighlightKind::StringOrNbt);
    assert_eq!(spans[2].color, HighlightColor::White);

    bar.set_text("/tp @p ~ ~ ~");
    let spans = bar.syntax_highlight();
    assert_eq!(spans[2].kind, HighlightKind::Coordinate);
    assert_eq!(spans[2].color, HighlightColor::Blue);

    bar.set_text("/bogus command");
    let spans = bar.syntax_highlight();
    assert!(spans.iter().all(|span| span.kind == HighlightKind::Invalid));
    assert!(spans.iter().all(|span| span.color == HighlightColor::Red));
    assert!(bar
        .usage_hint()
        .unwrap()
        .contains("Unknown command '/bogus'"));
}

#[test]
fn give_candidates_emit_item_badges_for_vanilla_and_modded_ids() {
    let mut bar = ZshCommandBar::new();
    bar.register_item("create:zinc_ore");
    bar.register_item("create:brass_ingot");
    bar.register_item("farmersdelight:tomato");

    bar.set_text("/give @p diamond_s");
    let sword = candidate_for(&bar, "diamond_sword");
    assert_badge(&sword, BadgeKind::ItemSprite, "item/diamond_sword");
    assert_eq!(sword.right_tag, None);

    bar.set_text("/give @p create:zinc");
    let zinc = candidate_for(&bar, "create:zinc_ore");
    assert_badge(&zinc, BadgeKind::ItemSprite, "item/create:zinc_ore");

    bar.set_text("/give @p create:brass");
    let brass = candidate_for(&bar, "create:brass_ingot");
    assert_badge(&brass, BadgeKind::ItemSprite, "item/create:brass_ingot");

    bar.set_text("/give @p farmersdelight:tom");
    let tomato = candidate_for(&bar, "farmersdelight:tomato");
    assert_badge(&tomato, BadgeKind::ItemSprite, "item/farmersdelight:tomato");
}

#[test]
fn summon_and_selector_entities_emit_mob_face_badges() {
    let mut bar = ZshCommandBar::new();
    bar.set_text("/summon zom");
    let zombie = candidate_for(&bar, "zombie");
    assert_badge(&zombie, BadgeKind::MobFace, "entity/zombie");
    assert_eq!(zombie.right_tag.as_deref(), Some("Hostile"));

    bar.set_text("@e[type=zom");
    let selector = candidate_for(&bar, "zombie]");
    assert_badge(&selector, BadgeKind::MobFace, "entity/zombie");
    assert_eq!(selector.right_tag.as_deref(), Some("Hostile"));
}

#[test]
fn effect_and_enchant_candidates_emit_contextual_badges() {
    let mut bar = ZshCommandBar::new();
    bar.set_text("/effect give @p spe");
    let speed = candidate_for(&bar, "speed");
    assert_badge(&speed, BadgeKind::StatusEffect, "mob_effect/speed");
    assert_eq!(speed.right_tag.as_deref(), Some("Buff"));

    bar.set_text("/effect give @p poison");
    let poison = candidate_for(&bar, "poison");
    assert_badge(&poison, BadgeKind::StatusEffect, "mob_effect/poison");
    assert_eq!(poison.right_tag.as_deref(), Some("Debuff"));

    bar.set_text("/enchant @p smi");
    let smite = candidate_for(&bar, "smite");
    assert_badge(&smite, BadgeKind::EnchantBook, "item/enchanted_book");
    assert_eq!(smite.right_tag.as_deref(), Some("Max V"));

    bar.set_text("/enchant @p vanishing");
    let curse = candidate_for(&bar, "vanishing_curse");
    assert_badge(&curse, BadgeKind::EnchantBook, "item/enchanted_book");
    assert_eq!(curse.right_tag.as_deref(), Some("Curse"));
}

#[test]
fn setblock_and_fill_emit_block_swatch_badges() {
    let mut bar = ZshCommandBar::new();
    bar.register_block("create:zinc_ore");
    bar.register_block("farmersdelight:tomato");

    bar.set_text("/setblock 0 0 0 sto");
    let stone = candidate_for(&bar, "stone");
    assert_badge(&stone, BadgeKind::BlockSwatch, "block/stone");
    assert_eq!(stone.right_tag, None);

    bar.set_text("/setblock 0 0 0 create:zinc");
    let zinc = candidate_for(&bar, "create:zinc_ore");
    assert_badge(&zinc, BadgeKind::BlockSwatch, "block/create:zinc_ore");

    bar.set_text("/fill 0 0 0 1 1 1 farmersdelight:tom");
    let tomato = candidate_for(&bar, "farmersdelight:tomato");
    assert_badge(
        &tomato,
        BadgeKind::BlockSwatch,
        "block/farmersdelight:tomato",
    );
}

#[test]
fn history_recall_walks_the_log_and_restores_the_draft() {
    let mut bar = ZshCommandBar::new();
    for line in ["/tp @a 0 0 0", "/give @p diamond", "say hi"] {
        bar.push_history_entry(line);
    }
    bar.set_text("half typed dr");

    // Up leaves the live draft on the newest entry and stashes the draft.
    assert!(bar.history_previous());
    assert_eq!(bar.text(), "say hi");
    assert_eq!(bar.cursor(), "say hi".len());
    assert_eq!(bar.history_draft(), "half typed dr");
    assert_eq!(bar.history_position(), Some(2));

    assert!(bar.history_previous());
    assert_eq!(bar.text(), "/give @p diamond");
    assert!(bar.history_previous());
    assert_eq!(bar.text(), "/tp @a 0 0 0");

    // The oldest entry stops the walk, exactly like `Mth.clamp`.
    assert!(!bar.history_previous());
    assert_eq!(bar.text(), "/tp @a 0 0 0");

    assert!(bar.history_next());
    assert_eq!(bar.text(), "/give @p diamond");
    assert!(bar.history_next());
    assert_eq!(bar.text(), "say hi");

    // Down past the newest entry puts the stashed draft back.
    assert!(bar.history_next());
    assert_eq!(bar.text(), "half typed dr");
    assert_eq!(bar.history_position(), None);
    assert_eq!(bar.history_draft(), "");
    assert!(!bar.history_next(), "Down on the draft is a no-op");
}

#[test]
fn up_and_down_keys_route_to_history_when_no_list_is_open() {
    let mut bar = ZshCommandBar::new();
    bar.push_history_entry("say hi");
    bar.set_text("draft");

    assert_eq!(bar.handle_key(CommandKey::Up), CommandBarAction::Changed);
    assert_eq!(bar.text(), "say hi");
    assert_eq!(bar.handle_key(CommandKey::Down), CommandBarAction::Changed);
    assert_eq!(bar.text(), "draft");
}

#[test]
fn editing_a_recalled_line_keeps_the_history_position() {
    let mut bar = ZshCommandBar::new();
    bar.push_history_entry("first");
    bar.push_history_entry("second");
    bar.set_text("draft");

    bar.handle_key(CommandKey::Up);
    assert_eq!(bar.text(), "second");
    assert_eq!(bar.history_position(), Some(1));

    // Vanilla only resets `historyPos` in `init`, so typing into a recalled
    // line keeps the walk where it was.
    bar.push_char('!');
    assert_eq!(bar.text(), "second!");
    assert_eq!(
        bar.history_position(),
        Some(1),
        "typing must not forget which entry is being edited"
    );

    bar.handle_key(CommandKey::Down);
    assert_eq!(bar.text(), "draft");
}

#[test]
fn outgoing_chat_normalizes_like_vanilla_chat_screen() {
    // trim -> normalizeSpace -> 256-char truncation.
    assert_eq!(
        normalize_chat_message("   /give   @p \t stone  "),
        "/give @p stone"
    );
    assert_eq!(normalize_chat_message("\n\r hello \u{c} "), "hello");
    assert_eq!(normalize_chat_message("a\u{b}b"), "a b");
    assert_eq!(normalize_chat_message("   \t\n  "), "");

    // Java's `Character.isWhitespace` excludes the no-break family and
    // `String.trim` only strips chars <= ' ', so a NBSP survives verbatim.
    assert_eq!(normalize_chat_message("\u{a0}"), "\u{a0}");
    assert_eq!(normalize_chat_message("a\u{a0}b"), "a\u{a0}b");

    let long = "x".repeat(CHAT_MESSAGE_MAX_CHARS + 40);
    assert_eq!(
        normalize_chat_message(&long).chars().count(),
        CHAT_MESSAGE_MAX_CHARS
    );
}

#[test]
fn chat_character_filter_matches_vanilla() {
    assert!(is_allowed_chat_character('a'));
    assert!(is_allowed_chat_character(' '));
    assert!(is_allowed_chat_character('あ'));
    assert!(!is_allowed_chat_character('\u{a7}'));
    assert!(!is_allowed_chat_character('\t'));
    assert!(!is_allowed_chat_character('\n'));
    assert!(!is_allowed_chat_character('\u{7f}'));
}

#[test]
fn ctrl_word_motion_and_deletion_follow_vanilla_editbox() {
    let mut bar = ZshCommandBar::new();
    bar.set_text("/give @p diamond_sword");
    let end = bar.text().len();

    bar.handle_key(CommandKey::WordLeft);
    assert_eq!(bar.cursor(), end - "diamond_sword".len());
    bar.handle_key(CommandKey::WordLeft);
    assert_eq!(bar.cursor(), "/give ".len());
    // There is no space in front of `/give`, so the walk crosses the
    // leading slash exactly like vanilla's `charAt(pos - 1) != ' '` loop.
    bar.handle_key(CommandKey::WordLeft);
    assert_eq!(bar.cursor(), 0);
    bar.handle_key(CommandKey::WordRight);
    assert_eq!(bar.cursor(), "/give ".len());

    // Ctrl+Backspace deletes the word left of the caret.
    bar.move_cursor_end();
    bar.handle_key(CommandKey::DeleteWordBackward);
    assert_eq!(bar.text(), "/give @p ");
    bar.handle_key(CommandKey::DeleteWordBackward);
    assert_eq!(bar.text(), "/give ");

    // Ctrl+Delete deletes the word (and its trailing spaces) to the right.
    let mut bar = ZshCommandBar::new();
    bar.set_text("/give @p diamond");
    bar.set_cursor("/give ".len());
    bar.handle_key(CommandKey::DeleteWordForward);
    assert_eq!(bar.text(), "/give diamond");
    assert_eq!(bar.cursor(), "/give ".len());
}

#[test]
fn ctrl_a_selects_the_whole_line_and_the_next_key_replaces_it() {
    let mut bar = ZshCommandBar::new();
    bar.set_text("/give @p stone");
    assert_eq!(
        bar.handle_key(CommandKey::SelectAll),
        CommandBarAction::Changed
    );
    assert_eq!(bar.selected_text(), Some("/give @p stone"));
    assert_eq!(bar.cursor(), "/give @p stone".len());

    bar.push_char('x');
    assert_eq!(bar.text(), "x");
    assert_eq!(bar.selected_text(), None);

    // A selection is deleted before the caret-relative edit, so Backspace
    // removes the whole range rather than one character.
    bar.set_text("abc def");
    bar.select_all();
    bar.handle_key(CommandKey::Backspace);
    assert_eq!(bar.text(), "");

    // A plain caret move collapses the selection.
    bar.set_text("abc");
    bar.select_all();
    bar.handle_key(CommandKey::Home);
    assert_eq!(bar.selected_text(), None);
    assert_eq!(bar.cursor(), 0);
}

#[test]
fn home_and_end_move_the_caret_without_touching_the_line() {
    let mut bar = ZshCommandBar::new();
    bar.set_text("abc def");
    bar.handle_key(CommandKey::Home);
    assert_eq!(bar.cursor(), 0);
    bar.handle_key(CommandKey::End);
    assert_eq!(bar.cursor(), bar.text().len());
    assert_eq!(bar.text(), "abc def");
}
