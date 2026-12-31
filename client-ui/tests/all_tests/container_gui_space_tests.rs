// SPDX-License-Identifier: LGPL-3.0-or-later
//! Structural guards for the container screen's GUI-coordinate owner.
//!
//! Vanilla lays a container frame out in *gui-scaled* units — `fot.aT_` computes
//! `leftPos = (guiScaledWidth - imageWidth) / 2` — and lets the `guiScale`
//! projection blow the finished frame up to device pixels. The pre-fix host
//! instead handed the raw framebuffer to the painter as if it were the
//! gui-scaled viewport: at `guiScale = 4` the panel covered a quarter of
//! vanilla's area, its glyphs stayed nine physical pixels tall, and the mouse
//! was compared against the same shrunken rects.
//!
//! These tests assert the vanilla contract from the outside (GUI units, then
//! the projection) rather than pinning whatever the pipeline currently emits,
//! so the device-pixel architecture cannot satisfy them.

use megu_client_ui::container_screen::{
    menu_schema, ContainerScreenState, GuiSpace, MenuScreenSchema, UiItemStack, ALL_VANILLA_MENUS,
    ITEM_DURABILITY_BAR_BACKGROUND,
};
use megu_client_ui::creative_screen::{CreativeClick, CreativeInventoryState};
use megu_client_ui::draw::{GuiSpriteAtlas, UiColor, UiCommand, UiDrawList, UiRect};
use megu_client_ui::gameplay_screens::{
    BedSleepOverlay, BookEditorButton, BookEditorState, EndCreditsState,
};
use megu_client_ui::vanilla_widgets::{
    default_tooltip_origin, item_cooldown_curtain, ITEM_COOLDOWN_TINT,
};
use std::collections::BTreeMap;

fn screen(menu_id: u32) -> ContainerScreenState {
    let schema = menu_schema(menu_id).expect("registered vanilla menu");
    ContainerScreenState::new(schema, 1, 0, schema.name)
}

fn render(screen: &ContainerScreenState, space: GuiSpace) -> UiDrawList {
    let mut list = UiDrawList::new();
    screen.render_device(space, None, &GuiSpriteAtlas::default(), &mut list);
    list
}

/// The panel skin is command 1: `draw_panel_backdrop` always emits the viewport
/// wash first, then the panel frame or its jar texture crop.
fn painted_panel(list: &UiDrawList) -> UiRect {
    match list.commands.get(1) {
        Some(
            UiCommand::FillRect { rect, .. }
            | UiCommand::FillGradient { rect, .. }
            | UiCommand::BorderRect { rect, .. }
            | UiCommand::Sprite { rect, .. },
        ) => *rect,
        other => panic!("panel skin is not the second command: {other:?}"),
    }
}

fn painted_icons(list: &UiDrawList) -> Vec<UiRect> {
    list.commands
        .iter()
        .filter_map(|command| match command {
            UiCommand::ItemIcon { rect, .. } => Some(*rect),
            _ => None,
        })
        .collect()
}

/// Vanilla `Window.calculateScale` GUI units: `ceil(framebuffer / scale)`.
fn gui_units(physical: u32, scale: u32) -> i32 {
    (physical as i32 + scale as i32 - 1) / scale as i32
}

/// Device-pixel projection of a GUI-unit rect (the `guiScale` projection).
fn project(rect: UiRect, scale: u32) -> UiRect {
    let s = scale as i32;
    UiRect::new(rect.x * s, rect.y * s, rect.w * scale, rect.h * scale)
}

/// Panel rectangle vanilla would center inside these GUI units.
fn vanilla_panel(schema: &MenuScreenSchema, gui_w: i32, gui_h: i32) -> UiRect {
    let w = schema.panel_w as i32;
    let h = schema.panel_h as i32;
    UiRect::new((gui_w - w) / 2, (gui_h - h) / 2, w as u32, h as u32)
}

#[test]
fn container_panel_scales_with_gui_units() {
    // 1920x1080 at guiScale 4 is a 480x270 GUI; a 176x166 panel centers at
    // (152,52) GUI units == (608,208) device pixels with a 704x664 footprint.
    // (`4 * ((270 - 166) / 2) == 208`; the audit row quoted 212 while its own
    // formula says 208.)
    let space4 = GuiSpace::from_physical(1920.0, 1080.0, 4).expect("physical viewport");
    assert_eq!((space4.logical_w(), space4.logical_h()), (480.0, 270.0));
    let device4 = painted_panel(&render(&screen(12), space4));
    assert_eq!(device4, UiRect::new(608, 208, 704, 664));

    // The same panel on the gui-scaled framebuffer at guiScale 1 covers the
    // same *logical* rectangle; only the projection differs.
    let space1 = GuiSpace::from_physical(480.0, 270.0, 1).expect("physical viewport");
    let device1 = painted_panel(&render(&screen(12), space1));
    assert_eq!(device1, UiRect::new(152, 52, 176, 166));
    assert_eq!(device4, project(device1, 4));

    // Every scale occupies the GUI units vanilla gives it, never 1/scale of it.
    for scale in 1..=4u32 {
        let screen = screen(12);
        let space = GuiSpace::from_physical(1920.0, 1080.0, scale).expect("physical viewport");
        let gui = (gui_units(1920, scale), gui_units(1080, scale));
        let expected = project(vanilla_panel(screen.schema(), gui.0, gui.1), scale);
        assert_eq!(
            painted_panel(&render(&screen, space)),
            expected,
            "panel geometry at guiScale {scale}"
        );
    }
}

#[test]
fn container_slots_paint_and_hit_on_vanilla_gui_coordinates() {
    // (framebuffer, guiScale) pairs vanilla can actually select.
    for (px_w, px_h, scale) in [
        (1920, 1080, 4u32),
        (1280, 720, 3),
        (854, 480, 2),
        (480, 270, 1),
    ] {
        let space = GuiSpace::from_physical(px_w as f32, px_h as f32, scale).expect("viewport");
        let mut screen = screen(12);
        // Fill every slot so each one paints an item icon.
        for index in 0..screen.slot_count() {
            screen.set_slot(
                index,
                megu_client_ui::container_screen::UiItemStack::new(index as u32 + 1, 1)
                    .with_namespaced_id("minecraft:stone"),
            );
        }
        let panel = vanilla_panel(
            screen.schema(),
            gui_units(px_w, scale),
            gui_units(px_h, scale),
        );
        let icons = painted_icons(&render(&screen, space));

        for index in 0..screen.slot_count() as i16 {
            let origin = screen
                .slot_origin(index)
                .map(|(x, y, _)| (x, y))
                .unwrap_or_else(|| panic!("slot {index} has no origin"));
            // `Slot.x/y` is already the final in-image coordinate: the icon is
            // painted at the slot origin, with no content pad and no inset.
            let expected = project(
                UiRect::new(panel.x + origin.0, panel.y + origin.1, 16, 16),
                scale,
            );
            assert!(
                icons.contains(&expected),
                "slot {index} icon at {expected:?} missing at guiScale {scale}"
            );
            // The pointer is divided by the same scale, so the centre of the
            // painted well is the slot a click lands on.
            let well = project(
                UiRect::new(panel.x + origin.0, panel.y + origin.1, 18, 18),
                scale,
            );
            assert_eq!(
                screen.slot_at_device(space, well.x + 9 * scale as i32, well.y + 9 * scale as i32),
                Some(index),
                "click at the painted centre of slot {index} at guiScale {scale}"
            );
        }
    }
}

#[test]
fn container_slot_origins_are_absolute_for_every_menu() {
    // The jar's slot tables are absolute panel-local coordinates; the panel is
    // their only origin. A retired `CONTENT_PAD` used to shift them by 4 and
    // `draw_stack` by 2 more.
    for schema in &ALL_VANILLA_MENUS {
        let screen = ContainerScreenState::new(schema, 1, 0, schema.name);
        let layout = screen.layout(800.0, 600.0);
        for slot in &layout.slots {
            let (ox, oy, _) = screen.slot_origin(slot.index).expect("origin");
            let origin = (ox, oy);
            assert_eq!(
                (slot.rect.x - layout.panel.x, slot.rect.y - layout.panel.y),
                origin,
                "{} slot {} origin",
                schema.name,
                slot.index
            );
        }
    }
}

#[test]
fn loom_panel_matches_its_176_wide_jar_texture() {
    // `LoomScreen` never overrides `imageWidth`/`imageHeight`, so vanilla blits
    // the 176x166 `loom.png` crop; the schema used to claim 256 and stretch it.
    let schema = menu_schema(18).expect("loom");
    assert_eq!((schema.panel_w, schema.panel_h), (176.0, 166.0));
    let space = GuiSpace::from_physical(480.0, 270.0, 1).expect("viewport");
    let painted = painted_panel(&render(&screen(18), space));
    assert_eq!(
        (painted.x, painted.y, painted.w, painted.h),
        (152, 52, 176, 166)
    );
}

// ---------------------------------------------------------------------------
// Tooltip at the cursor — `DefaultTooltipPositioner` in GUI units
// ---------------------------------------------------------------------------

fn pearl() -> UiItemStack {
    UiItemStack::new(1, 1)
        .with_namespaced_id("minecraft:ender_pearl")
        .with_name("Ender Pearl")
}

/// Every rectangle a list paints, in paint order.
fn painted_rects(list: &UiDrawList) -> Vec<UiRect> {
    list.commands
        .iter()
        .filter_map(|command| match command {
            UiCommand::FillRect { rect, .. }
            | UiCommand::FillGradient { rect, .. }
            | UiCommand::BorderRect { rect, .. }
            | UiCommand::ProgressBar { rect, .. }
            | UiCommand::ItemIcon { rect, .. }
            | UiCommand::Sprite { rect, .. } => Some(*rect),
            UiCommand::Text { .. } => None,
        })
        .collect()
}

/// `(kind, rect)` per command — the projection-invariant fingerprint that
/// proves an overlay scales instead of shrinking.
fn painted_geometry(list: &UiDrawList) -> Vec<(u8, UiRect)> {
    list.commands
        .iter()
        .map(|command| match command {
            UiCommand::FillRect { rect, .. } => (0, *rect),
            UiCommand::FillGradient { rect, .. } => (6, *rect),
            UiCommand::BorderRect { rect, .. } => (1, *rect),
            UiCommand::ProgressBar { rect, .. } => (2, *rect),
            UiCommand::ItemIcon { rect, .. } => (3, *rect),
            UiCommand::Sprite { rect, .. } => (4, *rect),
            UiCommand::Text { x, y, .. } => (5, UiRect::new(*x, *y, 0, 0)),
        })
        .collect()
}

fn scaled_geometry(list: &UiDrawList, scale: u32) -> Vec<(u8, UiRect)> {
    painted_geometry(list)
        .into_iter()
        .map(|(kind, rect)| (kind, project(rect, scale)))
        .collect()
}

fn layout_tooltip(screen: &ContainerScreenState, space: GuiSpace) -> Option<UiRect> {
    screen
        .layout(space.logical_w(), space.logical_h())
        .tooltip
}

#[test]
fn container_tooltip_anchors_to_the_cursor_at_every_gui_scale() {
    // Vanilla anchors the tooltip at `(mouseX + 12, mouseY - 12)`; the anchor
    // is the pointer, never the hovered slot.
    for (px_w, px_h, scale) in [
        (1920, 1080, 4u32),
        (1280, 720, 3),
        (854, 480, 2),
        (480, 270, 1),
    ] {
        let space = GuiSpace::from_physical(px_w as f32, px_h as f32, scale).expect("viewport");
        let mut screen = screen(12);
        screen.set_slot(0, pearl());
        screen.hover(Some(0));
        screen.set_pointer(40, 60);
        let tip = layout_tooltip(&screen, space).expect("hovered stack emits a tooltip");
        assert_eq!((tip.x, tip.y), (52, 48), "cursor anchor at guiScale {scale}");

        // Vanilla `TooltipRenderUtil.renderTooltipBackground` expands 3px outward around `(x, y, w, h)`.
        let bg_frame = UiRect::new(tip.x - 3, tip.y - 3, tip.w + 6, tip.h + 6);
        let painted = painted_rects(&render(&screen, space));
        assert!(
            painted.contains(&project(bg_frame, scale)),
            "tooltip frame {bg_frame:?} is not painted at guiScale {scale}"
        );
    }
}

#[test]
fn container_tooltip_flips_and_lifts_at_the_right_and_bottom_edges() {
    // The only two corrections vanilla makes: flip left of the cursor when the
    // anchor would cross the right edge, lift by `height + 3` at the bottom.
    for (px_w, px_h, scale) in [
        (1920, 1080, 4u32),
        (1280, 720, 3),
        (854, 480, 2),
        (480, 270, 1),
        (320, 240, 1),
    ] {
        let space = GuiSpace::from_physical(px_w as f32, px_h as f32, scale).expect("viewport");
        let (vw, vh) = (space.logical_w() as i32, space.logical_h() as i32);
        let mut screen = screen(12);
        screen.set_slot(0, pearl());
        screen.hover(Some(0));

        // The size is a function of the viewport, not of the pointer.
        screen.set_pointer(vw / 2, 40);
        let sized = layout_tooltip(&screen, space).expect("tooltip");
        let (tw, th) = (sized.w as i32, sized.h as i32);

        screen.set_pointer(vw - 2, 40);
        let right = layout_tooltip(&screen, space).expect("tooltip");
        assert_eq!(
            right.x,
            (vw - 2 - 24 - tw).max(4),
            "right-edge flip at {px_w}x{px_h}/guiScale {scale}"
        );
        assert!(right.right() <= vw, "tooltip crosses the right edge");
        assert_eq!(right.w as i32, tw);

        screen.set_pointer(vw / 2, vh + 2);
        let bottom = layout_tooltip(&screen, space).expect("tooltip");
        assert_eq!(
            bottom.y,
            vh - (th + 3),
            "bottom lift at {px_w}x{px_h}/guiScale {scale}"
        );
        assert_eq!(bottom.bottom(), vh - 3);
        assert!(bottom.bottom() <= vh);
    }
}

#[test]
fn container_tooltip_paints_above_the_slot_grid() {
    // Vanilla draws tooltips in the `guiOverlay` pass after the whole screen,
    // so the panel must land *after* every slot icon in the same list.
    let space = GuiSpace::from_physical(1920.0, 1080.0, 4).expect("viewport");
    let mut screen = screen(12);
    for index in 0..screen.slot_count() {
        screen.set_slot(
            index,
            UiItemStack::new(index as u32 + 1, 1).with_namespaced_id("minecraft:stone"),
        );
    }
    screen.hover(Some(10));
    screen.set_pointer(200, 120);
    let tip = layout_tooltip(&screen, space).expect("tooltip");
    let frame = project(UiRect::new(tip.x - 3, tip.y - 3, tip.w + 6, tip.h + 6), 4);
    let list = render(&screen, space);

    let last_icon = list
        .commands
        .iter()
        .rposition(|command| matches!(command, UiCommand::ItemIcon { .. }))
        .expect("slot icons");
    let tooltip_frame = list
        .commands
        .iter()
        .position(|command| matches!(command, UiCommand::FillRect { rect, .. } if *rect == frame))
        .expect("painted tooltip frame");
    assert!(
        tooltip_frame > last_icon,
        "tooltip at {tooltip_frame} paints under slot icon {last_icon}"
    );
}

/// The retired positioner: candidates anchored to the *hovered slot*, filtered
/// to rectangles that intersect no slot, then a 16 px grid scan. Re-expressed
/// here so the fixture that proves vanilla's rectangle also proves the old
/// policy could not have produced it.
fn retired_slot_anchored_tooltip(
    slot: UiRect,
    slots: &[UiRect],
    vw: i32,
    vh: i32,
    tw: i32,
    th: i32,
) -> Option<UiRect> {
    let (tw, th) = (tw as u32, th as u32);
    let mut candidates = vec![
        UiRect::new(slot.right() + 4, slot.y, tw, th),
        UiRect::new(slot.x - tw as i32 - 4, slot.y, tw, th),
        UiRect::new(slot.x, slot.bottom() + 4, tw, th),
        UiRect::new(slot.x, slot.y - th as i32 - 4, tw, th),
        UiRect::new(vw - tw as i32 - 4, 4, tw, th),
        UiRect::new(4, 4, tw, th),
        UiRect::new(4, vh - th as i32 - 4, tw, th),
        UiRect::new(vw - tw as i32 - 4, vh - th as i32 - 4, tw, th),
    ];
    candidates.retain(|r| r.x >= 0 && r.y >= 0 && r.right() <= vw && r.bottom() <= vh);
    candidates
        .into_iter()
        .find(|r| slots.iter().all(|s| !r.intersects(*s)))
}

#[test]
fn retired_slot_anchored_tooltip_fails_the_vanilla_contract() {
    // Red-on-old proof. Cursor at the right edge of a 480x270 GUI: vanilla
    // flips the panel to `max(mouse - 24 - width, 4)`, which moves with the
    // cursor. The retired search never reads the cursor at all, so it returns
    // the same rectangle for both pointer positions and matches neither.
    let space = GuiSpace::from_physical(480.0, 270.0, 1).expect("viewport");
    let (vw, _) = (space.logical_w() as i32, space.logical_h() as i32);
    let mut screen = screen(12);
    screen.set_slot(10, pearl());
    screen.hover(Some(10));

    screen.set_pointer(vw - 2, 40);
    let layout = screen.layout(space.logical_w(), space.logical_h());
    let tip = layout.tooltip.expect("tooltip");
    let (tw, th) = (tip.w as i32, tip.h as i32);
    let slot = layout
        .slots
        .iter()
        .find(|s| s.index == 10)
        .expect("slot 10")
        .rect;
    let slot_rects: Vec<UiRect> = layout.slots.iter().map(|s| s.rect).collect();
    let retired = retired_slot_anchored_tooltip(slot, &slot_rects, vw, 270, tw, th)
        .expect("the retired search always found *some* rectangle");

    assert_eq!(
        tip.x,
        (vw - 2 - 24 - tw).max(4),
        "vanilla flips the panel left of the cursor"
    );
    assert_ne!(
        retired, tip,
        "the retired slot-anchored search reproduces vanilla's rectangle"
    );

    // Moving the pointer 300 GUI px left moves vanilla's rectangle and leaves
    // the retired one where the slot put it.
    screen.set_pointer(vw - 2 - 300, 40);
    let moved = layout_tooltip(&screen, space).expect("tooltip");
    assert_eq!(moved.x, vw - 2 - 300 + 12);
    assert_ne!(moved, tip);
    assert_ne!(retired, moved);
    assert_eq!(
        retired,
        retired_slot_anchored_tooltip(slot, &slot_rects, vw, 270, tw, th).expect("retired")
    );
}

#[test]
fn default_tooltip_origin_matches_the_bytecode_formula() {
    // `fqp.a(IIIIII)`: +12/-12, right flip to `max(x - 24 - w, 4)`, bottom
    // lift to `h - (tooltipHeight + 3)`, and nothing else.
    assert_eq!(default_tooltip_origin(320, 240, 10, 10, 60, 20), (22, -2));
    assert_eq!(default_tooltip_origin(320, 240, 200, 10, 160, 20), (16, -2));
    assert_eq!(default_tooltip_origin(320, 240, 10, 230, 60, 20), (22, 217));
    assert_eq!(default_tooltip_origin(320, 240, 200, 230, 160, 20), (16, 217));
}

// ---------------------------------------------------------------------------
// Item cooldown curtain — `GuiGraphics.renderItemDecorations`
// ---------------------------------------------------------------------------

#[test]
fn item_cooldown_curtain_tracks_the_remaining_fraction() {
    let icon = UiRect::new(100, 50, 16, 16);
    // Bottom-anchored; `Mth.floor` on the top and `Mth.ceil` on the height are
    // separate, so a small remaining fraction still paints one row.
    assert_eq!(item_cooldown_curtain(icon, 1.0), Some(icon));
    assert_eq!(
        item_cooldown_curtain(icon, 0.5),
        Some(UiRect::new(100, 58, 16, 8))
    );
    // `Mth.ceil(16 · 0.3)` = 5 rows, where a truncating port answers 4.
    assert_eq!(
        item_cooldown_curtain(icon, 0.3),
        Some(UiRect::new(100, 61, 16, 5))
    );
    assert_eq!(item_cooldown_curtain(icon, 0.0), None);
    // `Mth.ceil(16 · 0.05)` = 1 row; a truncating port drops the curtain.
    assert_eq!(
        item_cooldown_curtain(icon, 0.05),
        Some(UiRect::new(100, 65, 16, 1))
    );
    assert_eq!(item_cooldown_curtain(icon, -1.0), None);
    assert_eq!(item_cooldown_curtain(icon, 4.0), Some(icon));

    // Painted through the container: one fill, vanilla's `0x7FFFFFFF` tint,
    // over the slot's 16x16 icon box, before the durability bar.
    let space = GuiSpace::from_physical(1920.0, 1080.0, 4).expect("viewport");
    let mut screen = screen(12);
    screen.set_slot(
        0,
        UiItemStack::new(2, 1)
            .with_namespaced_id("minecraft:ender_pearl")
            .with_name("Ender Pearl")
            .with_durability(50, 100),
    );
    screen.set_item_cooldowns(&BTreeMap::from([(
        "minecraft:ender_pearl".to_owned(),
        0.5f32,
    )]));
    let list = render(&screen, space);
    let panel = screen.panel_rect(space.logical_w(), space.logical_h());
    let well = screen.slot_rect(0, panel).expect("slot 0");
    let expected = project(UiRect::new(well.x, well.y + 8, 16, 8), 4);
    let curtain = list
        .commands
        .iter()
        .position(|command| {
            matches!(
                command,
                UiCommand::FillRect { rect, color }
                    if *rect == expected && *color == ITEM_COOLDOWN_TINT
            )
        })
        .expect("cooldown curtain painted over slot 0");
    // `renderItemDecorations` paints the durability bar (122-168) *before* the
    // cooldown curtain (171-272), so the curtain lies over the bar.
    let bar = list
        .commands
        .iter()
        .position(|command| {
            matches!(
                command,
                UiCommand::FillRect { rect, color }
                    if *rect == project(UiRect::new(well.x + 2, well.y + 13, 13, 2), 4)
                        && *color == ITEM_DURABILITY_BAR_BACKGROUND
            )
        })
        .expect("durability backing");
    assert!(bar < curtain, "the curtain is painted over the durability bar");
    assert_eq!(ITEM_COOLDOWN_TINT, UiColor::rgba(255, 255, 255, 0x7F));
}

// ---------------------------------------------------------------------------
// Remaining overlays: creative / book / credits / bed-sleep
// ---------------------------------------------------------------------------

#[test]
fn gameplay_overlays_scale_like_containers() {
    let space1 = GuiSpace::from_physical(480.0, 270.0, 1).expect("viewport");
    let space4 = GuiSpace::from_physical(1920.0, 1080.0, 4).expect("viewport");

    // Bed-sleep: full-screen wash plus the leave-bed control, four times the
    // guiScale-1 footprint and the click centre on the painted button.
    let bed = BedSleepOverlay { visible: true };
    let (mut bed1, mut bed4) = (UiDrawList::new(), UiDrawList::new());
    bed.render_device(space1, &mut bed1);
    bed.render_device(space4, &mut bed4);
    assert_eq!(painted_geometry(&bed4), scaled_geometry(&bed1, 4));
    assert_eq!(
        painted_rects(&bed4).first().copied(),
        Some(UiRect::new(0, 0, 1920, 1080)),
        "the sleep wash covers the framebuffer, not a quarter of it"
    );
    for (space, scale) in [(space1, 1u32), (space4, 4)] {
        let (lw, lh) = space.logical_size();
        let button =
            space.to_device_rect(UiRect::new(lw as i32 / 2 - 100, lh as i32 - 40, 200, 20));
        assert!(
            bed.click_device(
                space,
                button.x + button.w as i32 / 2,
                button.y + button.h as i32 / 2
            ),
            "leave-bed control at guiScale {scale}"
        );
        assert!(!bed.click_device(
            space,
            button.x + button.w as i32 + 1,
            button.y + button.h as i32 / 2
        ));
    }

    // Book editor: the same projection, and the button hit test resolves
    // through the rectangles the painter drew.
    let book = BookEditorState::new(0);
    let (mut book1, mut book4) = (UiDrawList::new(), UiDrawList::new());
    book.render_device(space1, &mut book1);
    book.render_device(space4, &mut book4);
    assert_eq!(painted_geometry(&book4), scaled_geometry(&book1, 4));
    for (space, scale) in [(space1, 1u32), (space4, 4)] {
        let (lw, lh) = space.logical_size();
        let rect = space.to_device_rect(book.button_rect(BookEditorButton::NextPage, lw, lh));
        assert_eq!(
            book.hit_test_button_device(
                space,
                rect.x + rect.w as i32 / 2,
                rect.y + rect.h as i32 / 2
            ),
            Some(BookEditorButton::NextPage),
            "book button at guiScale {scale}"
        );
    }

    // Creative inventory: scaled paint plus a hit test on a painted slot.
    let creative = CreativeInventoryState::default();
    let (mut creative1, mut creative4) = (UiDrawList::new(), UiDrawList::new());
    creative.render_device(space1, &mut creative1);
    creative.render_device(space4, &mut creative4);
    assert_eq!(painted_geometry(&creative4), scaled_geometry(&creative1, 4));
    for (space, scale) in [(space1, 1u32), (space4, 4)] {
        let (lw, lh) = space.logical_size();
        let cell = space.to_device_rect(
            creative
                .catalog_slot_rect(0, lw, lh)
                .expect("catalog slot 0"),
        );
        assert_eq!(
            creative.hit_test_device(
                space,
                cell.x + cell.w as i32 / 2,
                cell.y + cell.h as i32 / 2
            ),
            Some(CreativeClick::Item(0)),
            "creative slot at guiScale {scale}"
        );
    }

    // Credits: the scroll pitch is GUI units, so the frame is the same list
    // projected — the line that starts at `guiScaledHeight` lands at
    // `guiScale * guiScaledHeight`, not at the framebuffer's own height.
    let credits = EndCreditsState::default();
    let (mut credits1, mut credits4) = (UiDrawList::new(), UiDrawList::new());
    credits.render_device(space1, &mut credits1);
    credits.render_device(space4, &mut credits4);
    assert_eq!(painted_geometry(&credits4), scaled_geometry(&credits1, 4));
    let first_line = |list: &UiDrawList| {
        list.commands
            .iter()
            .find_map(|command| match command {
                UiCommand::Text { y, .. } => Some(*y),
                _ => None,
            })
            .expect("credits line")
    };
    assert_eq!(first_line(&credits1), 270);
    assert_eq!(first_line(&credits4), 1080);
}
