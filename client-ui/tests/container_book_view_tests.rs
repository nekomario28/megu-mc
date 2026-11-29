// SPDX-License-Identifier: LGPL-3.0-or-later
//! Menu 17 is vanilla's `LecternScreen`, a `BookViewScreen` — not a container
//! screen.
//!
//! The vanilla 1.21.1 bytecode is the contract these tests pin:
//!
//! * `LecternScreen` (`fpw`) is `class fpw extends fpa implements
//!   MenuAccess<LecternMenu>`, and `fpa` is `BookViewScreen`, whose
//!   `renderBackground` is `guiGraphics.blit(book.png, (width - 192) / 2, 2,
//!   0, 0, 192, 192)` — one 192×192 blit at y = 2.
//! * `LecternMenu` (`cqz`) constructs its single slot as `new Slot(...,
//!   0, 0, 0)`, i.e. at the frame's origin and *unpainted*; the jar ships no
//!   `textures/gui/container/lectern.png` at all.
//! * The page arrows are `fqb` `PageButton`s at `(bookX + 43, 159)` and
//!   `(bookX + 116, 159)`, 23×13, blitting `widget/page_backward[_highlighted]`
//!   / `widget/page_forward[_highlighted]` by hover state.
//! * Page text is `font.split(page, 114)` drawn at `(bookX + 36, 32 + 9·line)`
//!   in colour `0`, and the indicator is `book.pageIndicator` right-aligned at
//!   `bookX + 192 - 44 - width`.
//!
//! Every sprite is installed in a fake atlas with a unique UV payload, so an
//! emitted `@gui_uv` quad identifies exactly which logical key the painter
//! asked for — including the *absent* `container/*` panel the pre-fix screen
//! used to paint.

use megu_client_ui::container_screen::{
    menu_schema, ContainerScreenState, MenuScreenKind, UiButtonRect,
};
use megu_client_ui::draw::{
    gui_sprite_ids, gui_texture_ids, palette, GuiSpriteAtlas, GuiSpriteEntry, UiCommand,
    UiDrawList, UiRect, VanillaContainerTextureId,
};
use megu_client_ui::state::UiLang;

const VIEW: (u32, u32) = (640, 360);
/// Distinct UV payloads per fake binding, by index.
const BOOK_INDEX: usize = 0;
const PAGE_BACKWARD_INDEX: usize = 1;
const PAGE_FORWARD_INDEX: usize = 2;
const PAGE_BACKWARD_HIGHLIGHTED_INDEX: usize = 3;
const PAGE_FORWARD_HIGHLIGHTED_INDEX: usize = 4;
/// The container panel the pre-fix screen painted for menu 17.
const STALE_PANEL_INDEX: usize = 9;

fn entry(index: usize, width: u32, height: u32) -> GuiSpriteEntry {
    let u = index as f32;
    GuiSpriteEntry {
        uv_min: [u, 0.0],
        uv_max: [u + 0.25, 0.5],
        width,
        height,
        nine_slice_border: [0; 4],
    }
}

fn atlas() -> GuiSpriteAtlas {
    let mut atlas = GuiSpriteAtlas::from_packed_with_container_panels(
        4,
        2,
        vec![0; 32],
        Vec::new(),
        // A container panel for menu 17, exactly what the atlas used to bind
        // through `VanillaContainerTextureId::Book`.
        vec![(17, entry(STALE_PANEL_INDEX, 192, 192))],
    );
    atlas.insert_named_sprite(gui_texture_ids::BOOK, entry(BOOK_INDEX, 192, 192));
    atlas.insert_named_sprite(
        gui_sprite_ids::PAGE_BACKWARD,
        entry(PAGE_BACKWARD_INDEX, 23, 13),
    );
    atlas.insert_named_sprite(
        gui_sprite_ids::PAGE_FORWARD,
        entry(PAGE_FORWARD_INDEX, 23, 13),
    );
    atlas.insert_named_sprite(
        gui_sprite_ids::PAGE_BACKWARD_HIGHLIGHTED,
        entry(PAGE_BACKWARD_HIGHLIGHTED_INDEX, 23, 13),
    );
    atlas.insert_named_sprite(
        gui_sprite_ids::PAGE_FORWARD_HIGHLIGHTED,
        entry(PAGE_FORWARD_HIGHLIGHTED_INDEX, 23, 13),
    );
    atlas
}

fn screen() -> ContainerScreenState {
    ContainerScreenState::new(menu_schema(17).expect("menu 17"), 1, 0, "Lectern")
}

fn render(screen: &ContainerScreenState, atlas: &GuiSpriteAtlas) -> UiDrawList {
    let mut list = UiDrawList::new();
    screen.render_with_atlas(VIEW.0 as f32, VIEW.1 as f32, None, atlas, &mut list);
    list
}

/// One textured quad and the UV payload that identifies its logical key.
#[derive(Clone, Copy, Debug)]
struct Quad {
    rect: UiRect,
    uv_min: [f32; 2],
}

fn quads(list: &UiDrawList) -> Vec<Quad> {
    list.commands
        .iter()
        .filter_map(|command| match command {
            UiCommand::ItemIcon { rect, item_id } => {
                let mut parts = item_id.strip_prefix("@gui_uv:")?.split(':');
                let mut next =
                    || Some(f32::from_bits(u32::from_str_radix(parts.next()?, 16).ok()?));
                let u0 = next()?;
                let v0 = next()?;
                let _u1 = next()?;
                let _v1 = next()?;
                Some(Quad {
                    rect: *rect,
                    uv_min: [u0, v0],
                })
            }
            _ => None,
        })
        .collect()
}

fn texts(list: &UiDrawList) -> Vec<(i32, i32, String)> {
    list.commands
        .iter()
        .filter_map(|command| match command {
            UiCommand::Text { x, y, text, .. } => Some((*x, *y, text.clone())),
            _ => None,
        })
        .collect()
}

/// The page frame vanilla centers: `((width - 192) / 2, 2, 192, 192)`.
fn frame() -> UiRect {
    UiRect::new((VIEW.0 as i32 - 192) / 2, 2, 192, 192)
}

#[test]
fn lectern_is_a_book_view_screen_not_a_container_panel() {
    let schema = menu_schema(17).expect("menu 17");
    assert_eq!(schema.screen, MenuScreenKind::BookView);
    // `VanillaContainerTextureId::for_menu_id(17)` is `None`: the jar has no
    // `container/lectern.png`, and no container panel is bound for the menu.
    assert_eq!(VanillaContainerTextureId::for_menu_id(17), None);
    assert_eq!(
        (schema.panel_w, schema.panel_h),
        (192.0, 192.0),
        "the page frame is the whole screen"
    );

    let screen = screen();
    let atlas = atlas();
    let list = render(&screen, &atlas);
    let painted = quads(&list);
    let stale = entry(STALE_PANEL_INDEX, 192, 192);
    assert!(
        painted.iter().all(|quad| quad.uv_min != stale.uv_min),
        "menu 17 must not paint a container panel: {painted:?}"
    );
    let sheet = painted
        .iter()
        .filter(|quad| quad.uv_min == entry(BOOK_INDEX, 192, 192).uv_min)
        .collect::<Vec<_>>();
    assert_eq!(sheet.len(), 1, "exactly one book.png blit: {painted:?}");
    assert_eq!(sheet[0].rect, frame());
}

#[test]
fn lectern_has_no_slots_chrome_or_title() {
    let screen = screen();
    let layout = screen.layout(VIEW.0 as f32, VIEW.1 as f32);
    assert!(
        layout.slots.is_empty(),
        "LecternMenu's single slot is sync-only and never painted"
    );
    assert_eq!(screen.slot_count(), 1, "the menu still syncs its book slot");
    assert_eq!(screen.slot_kind(0), None, "no clickable well");
    assert!(!screen.is_player_slot(0));

    let list = render(&screen, &atlas());
    let words = texts(&list);
    assert!(
        words
            .iter()
            .all(|(_, _, text)| text != "Lectern" && text != "書見台"),
        "vanilla paints no title bar: {words:?}"
    );
    assert!(
        list.commands
            .iter()
            .all(|command| !matches!(command, UiCommand::ProgressBar { .. })),
        "a book view has no property bars"
    );
}

#[test]
fn lectern_paints_the_page_turn_buttons_at_the_jar_offsets() {
    let layout = screen().layout(VIEW.0 as f32, VIEW.1 as f32);
    let expected = vec![
        UiButtonRect {
            id: 1,
            rect: UiRect::new(frame().x + 43, 159, 23, 13),
            label: "<",
        },
        UiButtonRect {
            id: 2,
            rect: UiRect::new(frame().x + 116, 159, 23, 13),
            label: ">",
        },
    ];
    assert_eq!(layout.buttons, expected);

    let painted = quads(&render(&screen(), &atlas()));
    for (key, index) in [
        (gui_sprite_ids::PAGE_BACKWARD, PAGE_BACKWARD_INDEX),
        (gui_sprite_ids::PAGE_FORWARD, PAGE_FORWARD_INDEX),
    ] {
        let quad = painted
            .iter()
            .find(|quad| quad.uv_min == entry(index, 23, 13).uv_min)
            .unwrap_or_else(|| panic!("missing {key} arrow: {painted:?}"));
        assert_eq!(quad.rect.w, 23);
        assert_eq!(quad.rect.h, 13);
    }
}

#[test]
fn hovered_page_buttons_use_the_highlighted_sprite() {
    let mut screen = screen();
    let forward = UiRect::new(frame().x + 116, 159, 23, 13);
    screen.set_pointer(forward.x + 2, forward.y + 2);
    let painted = quads(&render(&screen, &atlas()));
    assert!(
        painted
            .iter()
            .any(|quad| quad.uv_min == entry(PAGE_FORWARD_HIGHLIGHTED_INDEX, 23, 13).uv_min),
        "`PageButton.renderWidget` picks the highlighted sprite by hover"
    );
    assert!(
        painted
            .iter()
            .all(|quad| quad.uv_min != entry(PAGE_FORWARD_INDEX, 23, 13).uv_min),
        "the plain arrow is gone while hovered"
    );
}

#[test]
fn page_turns_click_the_lectern_menu_button_ids() {
    let mut screen = screen();
    let forward = UiRect::new(frame().x + 116, 159, 23, 13);
    assert_eq!(
        screen.click_at(forward.x + 4, forward.y + 4, VIEW.0 as f32, VIEW.1 as f32),
        Some(megu_client_ui::container_screen::WorkstationAction::ClickButton(2))
    );
    let backward = UiRect::new(frame().x + 43, 159, 23, 13);
    assert_eq!(
        screen.click_at(backward.x + 4, backward.y + 4, VIEW.0 as f32, VIEW.1 as f32),
        Some(megu_client_ui::container_screen::WorkstationAction::ClickButton(1))
    );
}

#[test]
fn page_text_wraps_at_114_px_inside_the_frame() {
    let mut screen = screen();
    screen.set_book_pages(vec![
        "first page".to_owned(),
        // Long enough to wrap: `font.split(page, 114)`.
        "the quick brown fox jumps over the lazy dog and keeps running far \
         beyond the edge of the page"
            .to_owned(),
    ]);
    screen.set_property(0, 1);
    let list = render(&screen, &atlas());
    let words = texts(&list);
    let indicator = words
        .iter()
        .find(|(_, _, text)| text.starts_with("Page "))
        .unwrap_or_else(|| panic!("missing page indicator: {words:?}"));
    assert_eq!(indicator.2, "Page 2 of 2");
    assert_eq!(indicator.1, 18);
    assert!(
        indicator.0 + megu_client_ui::draw::text_width(&indicator.2, 1) as i32
            == frame().x + 192 - 44,
        "`bookX - width + 192 - 44` right-aligns the indicator"
    );

    let lines: Vec<&(i32, i32, String)> = words
        .iter()
        .filter(|(x, y, _)| *x == frame().x + 36 && *y > 18)
        .collect();
    assert!(lines.len() > 1, "the long page must wrap: {words:?}");
    for (index, (x, y, text)) in lines.iter().enumerate() {
        assert_eq!(*x, frame().x + 36);
        assert_eq!(*y, 32 + index as i32 * 9);
        assert!(
            megu_client_ui::draw::text_width(text, 1) <= 114,
            "row {index} exceeds the 114 px wrap: {text:?}"
        );
    }
    let ink = list
        .commands
        .iter()
        .find_map(|command| match command {
            UiCommand::Text { text, color, .. } if text.starts_with("the quick") => Some(*color),
            _ => None,
        })
        .expect("page body");
    assert_eq!(ink, palette::BOOK_INK, "page ink is colour 0, no shadow");
}

#[test]
fn empty_lectern_paints_the_frame_and_page_one_of_one() {
    let list = render(&screen(), &atlas());
    assert_eq!(
        quads(&list)
            .iter()
            .filter(|quad| quad.uv_min == entry(BOOK_INDEX, 192, 192).uv_min)
            .count(),
        1
    );
    let words = texts(&list);
    assert!(
        words.iter().any(|(_, _, text)| text == "Page 1 of 1"),
        "`Math.max(getNumPages(), 1)` keeps the indicator: {words:?}"
    );
    assert_eq!(screen().book_page(), 0);
}

#[test]
fn japanese_locale_uses_the_vanilla_page_indicator() {
    let mut screen = screen();
    screen.set_ui_language(UiLang::Ja);
    screen.set_book_pages(vec!["a".to_owned()]);
    let words = texts(&render(&screen, &atlas()));
    assert!(
        words.iter().any(|(_, _, text)| text == "ページ 1 / 1"),
        "{words:?}"
    );
}

#[test]
fn page_frame_does_not_depend_on_viewport_height() {
    // `BookViewScreen` pins the frame at y = 2 instead of centering it.
    let screen = screen();
    for height in [240.0f32, 360.0, 1080.0] {
        let layout = screen.layout(VIEW.0 as f32, height);
        assert_eq!(layout.panel, frame(), "height {height}");
    }
}
