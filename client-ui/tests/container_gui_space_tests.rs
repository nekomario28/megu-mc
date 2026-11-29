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
    menu_schema, ContainerScreenState, GuiSpace, MenuScreenSchema, ALL_VANILLA_MENUS,
};
use megu_client_ui::draw::{GuiSpriteAtlas, UiCommand, UiDrawList, UiRect};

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
