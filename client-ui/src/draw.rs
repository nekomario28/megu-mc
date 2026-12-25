// SPDX-License-Identifier: LGPL-3.0-or-later
//! Deterministic 2D `UiDrawList`, built-in 8×8 bitmap font, GPU quad
//! tessellation (with a companion WGSL shader) and a pure-`std` software
//! RGBA rasterizer.
//!
//! The layer split keeps every backend honest:
//!
//! * **Recording** — widgets and screen builders only ever emit
//!   [`UiCommand`]s into a [`UiDrawList`]. No GL/Vulkan/WGPU handles exist
//!   at this layer, so a frame is plain data: diffable in tests, replayable
//!   after a crash, identical on every platform.
//! * **GPU submission** — [`tessellate_draw_list`] bakes a draw list into
//!   [`UiVertex`]/`u32` index soup and [`font_atlas_rgba`] produces the one
//!   texture it needs. [`UI_QUAD_WGSL`] is the matching vertex+fragment
//!   shader: pixel-space positions → NDC, atlas-sampled alpha, vertex
//!   color modulation. It compiles under any WGSL front end (wgpu/naga or a
//!   hand-rolled Vulkan pipeline); the crate deliberately carries no GPU
//!   dependency so embedders pick their own.
//! * **Scissoring** — commands recorded through [`UiDrawList`]'s push API
//!   carry their effective nested clip rectangle. Both backends crop partial
//!   rectangles, glyph quads and textured UVs instead of dropping whole
//!   primitives at the first boundary crossing.
//! * **Software raster** — [`rasterize_draw_list`] paints the same commands
//!   into an `RGBA8` buffer with src-over blending, and
//!   [`rasterize_draw_list_with_atlas`] does the same while sampling the
//!   packed [`GuiSpriteAtlas`] texels (UVs, nine-slice borders and tint), so a
//!   pixel test can assert about a real sprite instead of a placeholder swatch.
//!   [`encode_png_rgba`] wraps any RGBA frame in a valid PNG (zlib stored
//!   blocks, RFC 2083/1950) so tests and crash dumpers can persist pixels
//!   without a window system.
//!
//! The font is an original clean-room pixel face authored for this crate:
//! each glyph is written as rows of `#`/`.` art (visible in [`FONT_8X8`]
//! below and in [`crate::font_cjk::EXTRA_GLYPHS`]) and compiled to bytes by
//! a `const fn`. It covers printable ASCII `0x20..=0x7E` on the 8×8 cell
//! plus the full-width CJK/kana/punctuation/Hangul and half-width extended
//! Latin/Cyrillic sets in [`crate::font_cjk`] — every code point the
//! bilingual UI can emit — on a 16×8 "double cell" canvas. That canvas is only
//! the clean-room fallback: a real `unihex` glyph from an installed
//! [`crate::font_cjk::GlyphAtlas`] pack paints its provider ink box (`span / 2`
//! px, 8 px for a CJK ideograph) and advances `span / 2 + 1`, and the
//! process-wide [`TextMetrics`] table owns the pen for every codepoint the
//! provider chain resolved. A codepoint nothing covers draws Vanilla's
//! `MissingGlyph` `5 × 8` face once a chain is installed, and the
//! [`FALLBACK_GLYPH`] box (or its wide twin) only on a host with no font data,
//! so labels never silently disappear.

/// Axis-aligned rectangle in physical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UiRect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl UiRect {
    pub const fn new(x: i32, y: i32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }

    /// Right edge (exclusive), in pixels.
    pub const fn right(self) -> i32 {
        self.x + self.w as i32
    }

    /// Bottom edge (exclusive), in pixels.
    pub const fn bottom(self) -> i32 {
        self.y + self.h as i32
    }

    /// Point containment test (right/bottom exclusive).
    pub const fn contains(self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }

    /// `true` when the two rectangles share at least one pixel.
    pub const fn intersects(self, other: UiRect) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }

    /// Intersection of two rectangles, or `None` when they do not overlap.
    pub fn intersection(self, other: UiRect) -> Option<UiRect> {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = self.right().min(other.right());
        let y1 = self.bottom().min(other.bottom());
        (x1 > x0 && y1 > y0).then(|| UiRect::new(x0, y0, (x1 - x0) as u32, (y1 - y0) as u32))
    }
}

fn empty_clip() -> UiRect {
    UiRect::new(0, 0, 0, 0)
}

fn combine_clip(outer: Option<UiRect>, inner: Option<UiRect>) -> Option<UiRect> {
    match (outer, inner) {
        // A disjoint intersection is still a scissor: it clips everything.
        // Keep a zero-sized sentinel rather than collapsing to `None`, which
        // is the distinct "unclipped" state.
        (Some(a), Some(b)) => Some(a.intersection(b).unwrap_or_else(empty_clip)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

/// Straight (non-premultiplied) 8-bit RGBA color.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UiColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl UiColor {
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self::rgba(r, g, b, 255)
    }

    /// Same RGB channels with a different alpha.
    pub const fn with_alpha(self, a: u8) -> Self {
        Self::rgba(self.r, self.g, self.b, a)
    }

    /// Linear-light `f32` copy for vertex attributes.
    pub fn as_f32(self) -> [f32; 4] {
        [
            f32::from(self.r) / 255.0,
            f32::from(self.g) / 255.0,
            f32::from(self.b) / 255.0,
            f32::from(self.a) / 255.0,
        ]
    }

    /// Lossless copy of a canonical [`megu_core::ui_contract::Rgba8`]
    /// token — the single conversion point that keeps `client-ui` and
    /// `megu-core` sharing one exact color truth.
    pub const fn from_rgba8(c: megu_core::ui_contract::Rgba8) -> Self {
        Self::rgba(c.r, c.g, c.b, c.a)
    }
}

/// Common UI palette, derived once from the canonical
/// [`megu_core::ui_contract::VANILLA_1_21_1`] token table so every
/// screen — vanilla, Megu UX, or mod manifest — agrees on the same
/// Minecraft 1.21.1 chrome. Entries not covered by the contract (HUD
/// vitals) keep their measured vanilla colors as literals.
pub mod palette {
    use super::UiColor;
    use megu_core::ui_contract::VANILLA_1_21_1 as V;

    /// Menu-blur scrim behind screens (`rgba(16,16,16,192)`), top of the
    /// screen backdrop. Vanilla's backdrop is the blur+dirt composite;
    /// the flat fallback is the scrim.
    pub const BACKGROUND_TOP: UiColor = UiColor::from_rgba8(V.scrim);
    /// See [`BACKGROUND_TOP`].
    pub const BACKGROUND_BOTTOM: UiColor = UiColor::from_rgba8(V.scrim);
    /// Panel face — the flat stone-gray field `#C6C6C6`.
    pub const PANEL: UiColor = UiColor::from_rgba8(V.panel_face);
    /// Panel top/left bevel — lit edge `#FFFFFF`.
    pub const PANEL_BEVEL_LIGHT: UiColor = UiColor::from_rgba8(V.panel_bevel_light);
    /// Panel bottom/right bevel — shaded edge `#555555`.
    pub const PANEL_BEVEL_DARK: UiColor = UiColor::from_rgba8(V.panel_bevel_dark);
    /// Crisp 1px panel outline `#000000`.
    pub const PANEL_BORDER: UiColor = UiColor::from_rgba8(V.panel_outline);
    /// Stone button face, normal state `#6F6F6F`.
    pub const BUTTON: UiColor = UiColor::from_rgba8(V.button_face);
    /// Button top/left bevel `#A6A6A6`.
    pub const BUTTON_BEVEL_LIGHT: UiColor = UiColor::from_rgba8(V.button_bevel_light);
    /// Button bottom/right bevel `#484848`.
    pub const BUTTON_BEVEL_DARK: UiColor = UiColor::from_rgba8(V.button_bevel_dark);
    /// Clean-room hover face `#7E88A8`.
    pub const BUTTON_HOVER: UiColor = UiColor::from_rgba8(V.button_hover_face);
    /// Disabled button face `#3A3A3A`.
    pub const BUTTON_DISABLED: UiColor = UiColor::from_rgba8(V.button_disabled_face);
    /// Disabled button label `#A0A0A0`.
    pub const BUTTON_DISABLED_TEXT: UiColor = UiColor::from_rgba8(V.button_disabled_text);
    /// 1px crisp button outline `#000000`.
    pub const BUTTON_BORDER: UiColor = UiColor::from_rgba8(V.panel_outline);
    /// Crisp `#FFFFFF` highlight border around a focused button's label.
    pub const BUTTON_BORDER_HOVER: UiColor = UiColor::from_rgba8(V.button_highlight_border);
    /// Recessed inventory slot face `#8B8B8B`.
    pub const SLOT: UiColor = UiColor::from_rgba8(V.slot_face);
    /// Slot recessed shadow (top/left) `#373737`.
    pub const SLOT_INNER_DARK: UiColor = UiColor::from_rgba8(V.slot_inner_bevel_dark);
    /// Slot recessed light edge (bottom/right) `#FFFFFF`.
    pub const SLOT_INNER_LIGHT: UiColor = UiColor::from_rgba8(V.slot_inner_bevel_light);
    /// Slot hover highlight wash `rgba(255,255,255,128)`.
    pub const SLOT_HOVER: UiColor = UiColor::from_rgba8(V.slot_hover_highlight);
    /// Classic tooltip background `rgba(16,0,16,240)`.
    pub const TOOLTIP_BG: UiColor = UiColor::from_rgba8(V.tooltip_background);
    /// Tooltip frame gradient top `rgba(80,0,255,80)`.
    pub const TOOLTIP_FRAME_TOP: UiColor = UiColor::from_rgba8(V.tooltip_border_top);
    /// Tooltip frame gradient bottom `rgba(40,0,127,80)`.
    pub const TOOLTIP_FRAME_BOTTOM: UiColor = UiColor::from_rgba8(V.tooltip_border_bottom);
    /// Primary light text `#FFFFFF`.
    pub const TEXT: UiColor = UiColor::from_rgba8(V.text_light);
    /// Light-text 1px drop shadow `#3F3F3F`.
    pub const TEXT_SHADOW: UiColor = UiColor::from_rgba8(V.text_shadow);
    /// Muted/secondary text `#A0A0A0`.
    pub const TEXT_DIM: UiColor = UiColor::from_rgba8(V.text_muted);
    /// Focused/hovered control label `#FFFFA0`.
    pub const TEXT_FOCUSED: UiColor = UiColor::from_rgba8(V.text_focused);
    /// Container-panel shadowless dark text `#404040`.
    pub const TEXT_DARK: UiColor = UiColor::from_rgba8(V.text_dark);
    /// Positive/accept text `#55FF55`.
    pub const ACCENT: UiColor = UiColor::from_rgba8(V.text_positive);
    /// Danger/error text `#FF5555`.
    pub const DANGER: UiColor = UiColor::from_rgba8(V.text_danger);
    /// Warning text `#FFFF55`.
    pub const WARNING: UiColor = UiColor::from_rgba8(V.text_warning);
    /// Header/footer separator tint `rgba(255,255,255,48)`.
    pub const SEPARATOR: UiColor = UiColor::from_rgba8(V.separator);
    /// Vanilla heart red (HUD vital, outside the chrome contract).
    pub const HEALTH: UiColor = UiColor::rgb(234, 42, 36);
    /// Vanilla absorption-heart gold.
    pub const ABSORPTION: UiColor = UiColor::rgb(235, 190, 60);
    /// Vanilla armor-slot steel grey.
    pub const ARMOR: UiColor = UiColor::rgb(170, 180, 190);
    /// Vanilla hunger drumstick brown.
    pub const HUNGER: UiColor = UiColor::rgb(150, 90, 40);
    /// Vanilla XP-bar green.
    pub const XP: UiColor = UiColor::rgb(125, 220, 45);
    /// Vanilla air-bubble blue.
    pub const AIR: UiColor = UiColor::rgb(60, 150, 230);
    /// Status-effect plate outline — the black ring of
    /// `hud/effect_background`, used only when the host atlas does not bind
    /// that sprite.
    pub const EFFECT_PLATE_OUTLINE: UiColor = UiColor::rgb(0, 0, 0);
    /// Status-effect plate bevel — the `#555555` ring inside the outline.
    pub const EFFECT_PLATE_EDGE: UiColor = UiColor::rgb(85, 85, 85);
    /// Status-effect plate face — the `#212121` body the icon sits on.
    pub const EFFECT_PLATE_FACE: UiColor = UiColor::rgb(33, 33, 33);
    /// Unbound beneficial-effect swatch — the status-effect HUD plate and the
    /// inventory effect column share it.
    pub const EFFECT_BENEFICIAL: UiColor = UiColor::rgb(60, 150, 70);
    /// Unbound harmful-effect swatch.
    pub const EFFECT_HARMFUL: UiColor = UiColor::rgb(160, 55, 55);
    /// Inventory effect-column name row — vanilla
    /// `EffectRenderingInventoryScreen` draws it with colour `16777215`
    /// (`0xFFFFFF`).
    pub const EFFECT_LABEL_NAME: UiColor = UiColor::rgb(255, 255, 255);
    /// Inventory effect-column duration row — vanilla draws it with colour
    /// `8355711` (`0x7F7F7F`).
    pub const EFFECT_LABEL_DURATION: UiColor = UiColor::rgb(127, 127, 127);
    /// `BookViewScreen` page ink — the page text and the page indicator both
    /// use colour `0` (black) with no shadow.
    pub const BOOK_INK: UiColor = UiColor::rgb(0, 0, 0);
    /// Menu-blur scrim behind overlays — same token as
    /// [`BACKGROUND_TOP`].
    pub const OVERLAY_DIM: UiColor = UiColor::from_rgba8(V.scrim);
}

/// Vanilla `GlyphInfo.getShadowOffset()`'s default: a text shadow sits this far
/// right and down of the glyph (`VanillaThemeTokens::TEXT_SHADOW_OFFSET_PX`),
/// painted before the glyph itself. A `unihex` glyph overrides it to `0.5`
/// ([`shadow_offset_of`]), which is why the displacement is resolved per glyph
/// rather than once per run.
pub const TEXT_SHADOW_OFFSET: [i32; 2] = [1, 1];

/// Vanilla's text shadow color: every channel masked to its top six bits and
/// shifted down two — `(rgb & 0xFC) >> 2`, not a rounded 25 % division — with
/// the glyph's alpha kept. [`palette::TEXT`] maps onto [`palette::TEXT_SHADOW`]
/// exactly (`#FFFFFF → #3F3F3F`), so a shadow is always the same hue as the
/// label it backs.
pub fn text_shadow_color(color: UiColor) -> UiColor {
    UiColor::rgba(
        (color.r & 0xfc) >> 2,
        (color.g & 0xfc) >> 2,
        (color.b & 0xfc) >> 2,
        color.a,
    )
}

/// Vanilla's legacy formatting introducer (`ChatFormatting.PREFIX_CODE`, `§`
/// = U+00A7) — the character [`styled_chars`] consumes.
pub const LEGACY_FORMATTING_CHAR: char = '\u{a7}';

/// Vanilla `BakedGlyph.Effect` band edge for a strike-through rule, in logical
/// px below the line top: the quad runs `y + 4.5` down to `y + 3.5` (`fhx$b
/// .accept` offsets 314–373: `ldc 4.5f`, then `fconst_1; fsub`), so the band's
/// upper edge is 3.5 and it is exactly one pixel tall.
pub const STRIKETHROUGH_EDGE: f32 = 3.5;

/// Vanilla `BakedGlyph.Effect` band edge for an underline: `y + 9.0` down to
/// `y + 8.0` (offsets 383–442) — the bottom edge of the 9-px line, one pixel
/// tall, straddling the glyph box's last row.
pub const UNDERLINE_EDGE: f32 = 8.0;

/// The five style flags of Vanilla's legacy `§` formatting, as one glyph of a
/// formatted run carries them.
///
/// Vanilla owner: `Style` (`xw`) for the three decorations
/// (`isStrikethrough`/`isUnderlined`/`isObfuscated`, read by
/// `Font$TextRenderOutput.accept` = `fhx$b` offsets 28–57, 307, 376) and the
/// two `Font.drawGlyph` (`fhx.a`) booleans `bold`/`italic`; the flags are
/// switched by `ChatFormatting` codes in the legacy parser. Megu owner: this
/// struct, the [`styled_chars`] tokenizer that fills it, and the two painters
/// ([`tessellate_draw_list_full_into`] and [`Frame::text`]) that read it.
///
/// A **colour** code (`§0`–`§f`) resets every flag exactly like `§r`, because
/// `ChatFormatting.isColor()` means "and format is reset". It cannot also
/// retint the text here: the sixteen `ChatFormatting` RGB triples have no
/// generated artifact in this tree — the only copy is `client-gpu`'s private
/// `LEGACY_COLORS` (`client-ui` may not depend on `client-gpu`) and re-typing
/// the table into this file is the hand-maintained vanilla content table
/// AGENTS.md §"Data-driven vanilla parity" forbids. The missing extractor is a
/// `ChatFormatting` artifact in the `vanilla_data` pipeline; until it exists a
/// colour code is consumed, contributes no width, resets the styles, and the
/// run keeps the colour the [`UiCommand::Text`] caller chose.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextStyle {
    /// `§l` — Vanilla draws the glyph a second time one `getBoldOffset()` to
    /// the right and widens the advance by the same amount.
    pub bold: bool,
    /// `§o` — Vanilla shears the glyph quad `±0.25` px of x per px of height.
    pub italic: bool,
    /// `§n` — a 1-px rule at [`UNDERLINE_EDGE`] under the whole span.
    pub underlined: bool,
    /// `§m` — a 1-px rule at [`STRIKETHROUGH_EDGE`] across the whole span.
    pub strikethrough: bool,
    /// `§k` — substitute a same-advance glyph from the installed pool.
    pub obfuscated: bool,
}

impl TextStyle {
    /// The two horizontal rules this style paints, in Vanilla's flush order
    /// (`fhx$b.accept` queues the strike-through quad before the underline).
    pub fn rules(self) -> impl Iterator<Item = f32> {
        [
            self.strikethrough.then_some(STRIKETHROUGH_EDGE),
            self.underlined.then_some(UNDERLINE_EDGE),
        ]
        .into_iter()
        .flatten()
    }
}

/// Tokenizer for a legacy `§`-formatted string: `(byte_index, glyph, style)`
/// for every glyph that actually renders, with each recognized `§x` pair
/// consumed.
///
/// `§l`/`§o`/`§n`/`§m`/`§k` switch one flag on, `§r` and every colour code
/// `§0`–`§f` clear all five (see [`TextStyle`]), and an unrecognized pair — or
/// a trailing lone `§` — stays literal text, which is the fallback Vanilla's
/// `StringDecomposer`/`FormattedCharSequence` path keeps.
struct StyledChars<'a> {
    source: std::iter::Peekable<std::str::CharIndices<'a>>,
    style: TextStyle,
}

impl Iterator for StyledChars<'_> {
    type Item = (usize, char, TextStyle);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let (index, c) = self.source.next()?;
            if c != LEGACY_FORMATTING_CHAR {
                return Some((index, c, self.style));
            }
            let Some(&(_, code)) = self.source.peek() else {
                return Some((index, c, self.style));
            };
            let switched = match code.to_ascii_lowercase() {
                // A colour code and `§r` both reset every flag.
                '0'..='9' | 'a'..='f' | 'r' => {
                    self.style = TextStyle::default();
                    true
                }
                'l' => {
                    self.style.bold = true;
                    true
                }
                'o' => {
                    self.style.italic = true;
                    true
                }
                'n' => {
                    self.style.underlined = true;
                    true
                }
                'm' => {
                    self.style.strikethrough = true;
                    true
                }
                'k' => {
                    self.style.obfuscated = true;
                    true
                }
                _ => false,
            };
            if switched {
                self.source.next();
            } else {
                return Some((index, c, self.style));
            }
        }
    }
}

/// Walk `text` as Vanilla legacy formatting: every rendering glyph in order,
/// with its byte index and the style active for it, and no `§x` pair among
/// them. This is the single tokenizer the pen ([`text_width`],
/// [`split_lines`]) and both painters share, so a formatted run measures and
/// paints the same glyphs.
pub fn styled_chars(text: &str) -> impl Iterator<Item = (usize, char, TextStyle)> + '_ {
    StyledChars {
        source: text.char_indices().peekable(),
        style: TextStyle::default(),
    }
}

/// One recorded draw operation. Text positions are the *top-left* of the
/// first glyph cell; `scale` multiplies the 8×8 cell, so `scale = 2` yields
/// 16-px-tall glyphs, and each glyph advances its own
/// [`glyph_advance`]×scale px — a provider `unihex` glyph 9, not
/// [`FULLWIDTH_PX`]. `§` codes in `text` are consumed as formatting (see
/// [`TextStyle`]) and are zero-width.
#[derive(Clone, Debug, PartialEq)]
pub enum UiCommand {
    /// Filled rectangle.
    FillRect { rect: UiRect, color: UiColor },
    /// Rectangle outline drawn *inside* `rect`, `thickness` px wide.
    BorderRect {
        rect: UiRect,
        color: UiColor,
        thickness: u32,
    },
    /// Bitmap text. `'\n'` starts a new line at the original `x`.
    ///
    /// `shadow` is vanilla's `font.drawString(..., dropShadow)` flag: the
    /// whole string is painted a second time first, one logical pixel right
    /// and down of the glyphs, in [`text_shadow_color`] — a 0.25-brightness
    /// copy of `color` whose alpha is preserved — before the glyph pass.
    Text {
        x: i32,
        y: i32,
        scale: u32,
        color: UiColor,
        text: String,
        shadow: bool,
    },
    /// Horizontal progress bar: border, background, then a fill whose
    /// width is `fraction` (clamped to `0.0..=1.0`) of the interior.
    ProgressBar {
        rect: UiRect,
        fraction: f32,
        fill: UiColor,
        back: UiColor,
        border: UiColor,
    },
    /// An item icon slot. When the host supplied an [`ItemIconAtlas`]
    /// (real `assets/*/textures/item/*.png` sprites) the GPU quad path
    /// samples the atlas; every other path — and unknown ids — paints the
    /// deterministic swatch + monogram, so a slot is never invisible.
    ItemIcon { rect: UiRect, item_id: String },
    /// A 9-slice-capable GUI sprite sampled from the [`GuiSpriteAtlas`]
    /// texture (e.g. vanilla `widget/button`). `sprite` is a canonical
    /// [`megu_core::ui_contract::SpriteId`]; hosts without vanilla assets
    /// never emit this command — the widget kit draws pixel-authentic
    /// vector chrome instead — and a missing atlas entry paints nothing.
    ///
    /// `scale` is the GUI scale `rect` is expressed at: `1` for a rect already
    /// in device pixels ([`UiDrawList::sprite`]), otherwise the scale the
    /// caller laid the rect out at ([`UiDrawList::sprite_scaled`]). Vanilla
    /// blits a 9-slice corner at `border * guiScale` device pixels, so the
    /// scale travels with the command instead of being re-derived downstream.
    Sprite {
        rect: UiRect,
        sprite: megu_core::ui_contract::SpriteId,
        scale: u32,
    },
}

/// An ordered list of 2D commands; painting is back-to-front.
///
/// [`clear`](Self::clear) recycles each `Text` command's `String` into a
/// private pool (content dropped, heap capacity kept), and
/// [`text_str`](Self::text_str) refills a pooled buffer instead of
/// allocating — a screen rebuilt every frame through
/// [`crate::state::UiState::render_into`] emits text with zero heap traffic
/// once the pool matches the frame's widget count.
#[derive(Clone, Debug, Default)]
pub struct UiDrawList {
    pub commands: Vec<UiCommand>,
    /// Effective scissor rectangles indexed like `commands`. Leading
    /// unclipped commands have no entries (missing means `None`); the first
    /// clipped push backfills those indices so later entries stay aligned.
    /// Commands appended directly to the public compatibility buffer have
    /// no entry and render unclipped.
    clips: Vec<Option<UiRect>>,
    /// Active nested scissor stack. The top rect is already intersected with
    /// every enclosing rect, so it is the complete effective clip.
    clip_stack: Vec<UiRect>,
    /// Recycled `Text` payload heaps; see the type docs. Contents are
    /// stale — entries are cleared before reuse — so the pool never
    /// affects equality or rendering.
    string_pool: Vec<String>,
}

impl PartialEq for UiDrawList {
    /// Pooled string capacity is an allocation detail, but scissor metadata
    /// is render-visible content and participates in equality.
    fn eq(&self, other: &Self) -> bool {
        self.commands == other.commands
            && self
                .commands
                .iter()
                .enumerate()
                .all(|(index, _)| self.command_clip(index) == other.command_clip(index))
    }
}

impl UiDrawList {
    pub fn new() -> Self {
        Self::default()
    }

    /// Drop every command while keeping `commands` capacity and recycling
    /// `Text`/`ItemIcon` payloads into the string pool for
    /// [`text_str`](Self::text_str).
    pub fn clear(&mut self) {
        for command in self.commands.drain(..) {
            match command {
                UiCommand::Text { text, .. } => self.string_pool.push(text),
                UiCommand::ItemIcon { item_id, .. } => self.string_pool.push(item_id),
                _ => {}
            }
        }
        self.clips.clear();
        self.clip_stack.clear();
    }

    /// Number of recycled `Text` payload buffers held for reuse.
    pub fn recycled_text_buffer_count(&self) -> usize {
        self.string_pool.len()
    }

    /// Push a nested scissor rectangle. Every subsequently pushed command is
    /// clipped to the intersection of this rect and all enclosing scissors;
    /// [`pop_scissor`](Self::pop_scissor) restores the enclosing clip.
    pub fn push_scissor(&mut self, rect: UiRect) {
        let effective = match self.active_clip() {
            Some(outer) => outer.intersection(rect).unwrap_or_else(empty_clip),
            None => rect,
        };
        self.clip_stack.push(effective);
    }

    /// Restore the enclosing scissor rectangle. Popping an empty stack is a
    /// no-op so malformed producers cannot panic the renderer.
    pub fn pop_scissor(&mut self) {
        let _ = self.clip_stack.pop();
    }

    /// Replace the current scissor stack with `clip` (`None` = unclipped).
    pub fn set_clip(&mut self, clip: Option<UiRect>) {
        self.clip_stack.clear();
        if let Some(rect) = clip {
            self.clip_stack.push(rect);
        }
    }

    /// Current effective scissor rectangle, already intersected through the
    /// nesting stack.
    pub fn active_clip(&self) -> Option<UiRect> {
        self.clip_stack.last().copied()
    }

    /// Effective scissor recorded for `commands[index]`, if that command was
    /// emitted through the clip-aware push API.
    pub fn command_clip(&self, index: usize) -> Option<UiRect> {
        self.clips.get(index).copied().flatten()
    }

    /// Parallel clip metadata exposed for cache/diff diagnostics. The slice
    /// may be shorter than `commands` for leading unclipped commands or
    /// direct compatibility-buffer appends; missing entries mean `None`.
    pub fn command_clips(&self) -> &[Option<UiRect>] {
        &self.clips
    }

    fn pad_clip_sidecar(&mut self) {
        while self.clips.len() < self.commands.len() {
            self.clips.push(None);
        }
    }

    /// Push `command` under the active scissor stack.
    pub fn push(&mut self, command: UiCommand) {
        let clip = self.active_clip();
        // Unclipped lists are the common steady state: leave the sidecar
        // empty rather than allocating a parallel `None` for every command.
        // The first clipped command backfills earlier indices with `None`,
        // so sidecar entries remain index-aligned once clipping is used.
        if clip.is_some() || !self.clips.is_empty() {
            self.pad_clip_sidecar();
            self.clips.push(clip);
        }
        self.commands.push(command);
    }

    /// Push `command` with an explicit scissor. When a scissor stack is also
    /// active the two rectangles intersect, so a child command can never
    /// escape its enclosing clip.
    pub fn push_with_clip(&mut self, command: UiCommand, clip: Option<UiRect>) {
        let clip = combine_clip(self.active_clip(), clip);
        if clip.is_some() || !self.clips.is_empty() {
            self.pad_clip_sidecar();
            self.clips.push(clip);
        }
        self.commands.push(command);
    }

    pub fn fill_rect(&mut self, rect: UiRect, color: UiColor) {
        self.push(UiCommand::FillRect { rect, color });
    }

    pub fn border_rect(&mut self, rect: UiRect, color: UiColor, thickness: u32) {
        self.push(UiCommand::BorderRect {
            rect,
            color,
            thickness,
        });
    }

    /// Flat text — vanilla's `drawString(..., shadow = false)`. Most GUI
    /// text wants [`text_shadowed`](Self::text_shadowed) instead.
    pub fn text(&mut self, x: i32, y: i32, scale: u32, color: UiColor, text: impl Into<String>) {
        self.text_with_shadow(x, y, scale, color, text, false);
    }

    /// Text carrying vanilla's drop shadow: one dimmed copy of the glyphs at
    /// `+1,+1` logical px, then the glyphs themselves.
    pub fn text_shadowed(
        &mut self,
        x: i32,
        y: i32,
        scale: u32,
        color: UiColor,
        text: impl Into<String>,
    ) {
        self.text_with_shadow(x, y, scale, color, text, true);
    }

    fn text_with_shadow(
        &mut self,
        x: i32,
        y: i32,
        scale: u32,
        color: UiColor,
        text: impl Into<String>,
        shadow: bool,
    ) {
        self.push(UiCommand::Text {
            x,
            y,
            scale: scale.max(1),
            color,
            text: text.into(),
            shadow,
        });
    }

    /// `&str` text that reuses a recycled payload buffer (see
    /// [`clear`](Self::clear)) instead of allocating a fresh `String` —
    /// zero heap traffic on a warm pool.
    pub fn text_str(&mut self, x: i32, y: i32, scale: u32, color: UiColor, text: &str) {
        self.text_str_with_shadow(x, y, scale, color, text, false);
    }

    /// [`text_str`](Self::text_str) with vanilla's drop shadow (see
    /// [`text_shadowed`](Self::text_shadowed)) and the same pooled buffer.
    pub fn text_shadowed_str(&mut self, x: i32, y: i32, scale: u32, color: UiColor, text: &str) {
        self.text_str_with_shadow(x, y, scale, color, text, true);
    }

    fn text_str_with_shadow(
        &mut self,
        x: i32,
        y: i32,
        scale: u32,
        color: UiColor,
        text: &str,
        shadow: bool,
    ) {
        let mut owned = self.string_pool.pop().unwrap_or_default();
        owned.clear();
        owned.push_str(text);
        self.push(UiCommand::Text {
            x,
            y,
            scale: scale.max(1),
            color,
            text: owned,
            shadow,
        });
    }

    pub fn progress_bar(
        &mut self,
        rect: UiRect,
        fraction: f32,
        fill: UiColor,
        back: UiColor,
        border: UiColor,
    ) {
        self.push(UiCommand::ProgressBar {
            rect,
            fraction,
            fill,
            back,
            border,
        });
    }

    /// Queue one GUI sprite resolved through the host's
    /// [`GuiSpriteAtlas`] — see [`UiCommand::Sprite`].
    ///
    /// `rect` is taken as already being in device pixels: the 9-slice corners
    /// then come out at their source texel size, exactly like Vanilla's
    /// `GuiGraphics.blitSprite` at GUI scale 1.
    pub fn sprite(&mut self, rect: UiRect, sprite: megu_core::ui_contract::SpriteId) {
        self.push(UiCommand::Sprite {
            rect,
            sprite,
            scale: 1,
        });
    }

    /// [`sprite`](Self::sprite) for a `rect` laid out at `scale` device pixels
    /// per GUI pixel — Vanilla's `blitSprite` under a scaled pose, where a
    /// `n`-texel 9-slice border paints `n * scale` device pixels.
    pub fn sprite_scaled(
        &mut self,
        rect: UiRect,
        sprite: megu_core::ui_contract::SpriteId,
        scale: u32,
    ) {
        self.push(UiCommand::Sprite {
            rect,
            sprite,
            scale: scale.max(1),
        });
    }

    /// Build the native textured-quad command for a normalized GUI-atlas
    /// UV rectangle. The compact `@gui_uv` encoding keeps the public command
    /// enum backwards-compatible; tessellation decodes it as a sprite-atlas
    /// sample and crops the UVs proportionally under a scissor.
    pub fn texture_uv_command(rect: UiRect, uv: GuiSpriteUv) -> UiCommand {
        let encoded = format!(
            "@gui_uv:{:08x}:{:08x}:{:08x}:{:08x}",
            uv.uv_min[0].to_bits(),
            uv.uv_min[1].to_bits(),
            uv.uv_max[0].to_bits(),
            uv.uv_max[1].to_bits(),
        );
        UiCommand::ItemIcon {
            rect,
            item_id: encoded,
        }
    }

    /// [`texture_uv_command`](Self::texture_uv_command) with a color
    /// multiplier. The optional tint suffix remains backwards-compatible
    /// with the original four-field encoding.
    pub(crate) fn texture_uv_tinted_command(
        rect: UiRect,
        uv: GuiSpriteUv,
        tint: UiColor,
    ) -> UiCommand {
        let encoded = format!(
            "@gui_uv:{:08x}:{:08x}:{:08x}:{:08x}:{:02x}{:02x}{:02x}{:02x}",
            uv.uv_min[0].to_bits(),
            uv.uv_min[1].to_bits(),
            uv.uv_max[0].to_bits(),
            uv.uv_max[1].to_bits(),
            tint.r,
            tint.g,
            tint.b,
            tint.a,
        );
        UiCommand::ItemIcon {
            rect,
            item_id: encoded,
        }
    }

    /// Queue a quad using the supplied normalized GUI-atlas UV rectangle.
    pub fn texture_uv(&mut self, rect: UiRect, uv: GuiSpriteUv) {
        self.push(Self::texture_uv_command(rect, uv));
    }

    /// Item icon slot (see [`UiCommand::ItemIcon`]). `id` is the
    /// namespaced item id (`"minecraft:iron_ingot"`).
    pub fn item_icon(&mut self, rect: UiRect, id: &str) {
        self.push(UiCommand::ItemIcon {
            rect,
            item_id: id.to_owned(),
        });
    }

    /// [`item_icon`](Self::item_icon) over a recycled payload buffer —
    /// the same zero-alloc-on-warm-pool contract as [`text_str`].
    pub fn item_icon_str(&mut self, rect: UiRect, id: &str) {
        let mut owned = self.string_pool.pop().unwrap_or_default();
        owned.clear();
        owned.push_str(id);
        self.push(UiCommand::ItemIcon {
            rect,
            item_id: owned,
        });
    }

    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    pub fn len(&self) -> usize {
        self.commands.len()
    }
}

// ---------------------------------------------------------------------------
// Installed vanilla font metrics
// ---------------------------------------------------------------------------

/// Advance table of the installed Minecraft font, in scale-1 logical pixels.
///
/// This is the carrier `megu_client_gpu::vanilla_font::VanillaFontMetrics`
/// converts into: the exact advances of Vanilla's `font/*.json` provider chain
/// (a bitmap glyph advances `int(0.5 + (rightmost_ink_col + 1) * scale) + 1`,
/// which keeps the glyph's leading gutter inside its box) plus the 9-px line
/// advance. [`install_text_metrics`] publishes one table process-wide and
/// [`glyph_advance`], [`text_width`] and both renderers read it back, so the
/// measured pen and the painted pen can never disagree.
///
/// [`glyph_advance`] honors the table for **every** codepoint — Vanilla makes an
/// advance a property of the resolved glyph, so the pen must be the provider's
/// own number for ASCII, kana and everything else. A codepoint the table does
/// not carry falls back to the installed art (`ascii.png` ink, the Unifont
/// pack's `span / 2 + 1`) and finally to the clean-room width classes
/// ([`FULLWIDTH_PX`] / [`GLYPH_SIZE`]).
///
/// Both painters read the same table (`glyph_advance`, then the cropped ink
/// span for the painted box), so the measured pen and the painted advance
/// cannot disagree — the P0 defect this table exists to prevent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextMetrics {
    advances: std::collections::BTreeMap<u32, u32>,
    /// Vanilla `FontSet.advanceToCodepoints`: every tabulated codepoint grouped
    /// by its **ceiled advance**, built once here so `§k` obfuscation can draw
    /// from an equal-advance pool without rescanning the table per glyph
    /// (`fld.a(List,Set,int)` offsets 62–91 builds the same map per `FontSet`).
    by_advance: std::collections::BTreeMap<u32, Vec<u32>>,
    line_height: u32,
}

impl TextMetrics {
    /// Empty table carrying Vanilla's 9-px line advance
    /// ([`crate::vanilla_metrics::FONT_LINE_HEIGHT`]).
    pub fn vanilla() -> Self {
        Self::with_line_height(crate::vanilla_metrics::FONT_LINE_HEIGHT)
    }

    /// Empty table with an explicit line advance (clamped to at least 1 px).
    pub fn with_line_height(line_height: u32) -> Self {
        Self {
            advances: std::collections::BTreeMap::new(),
            by_advance: std::collections::BTreeMap::new(),
            line_height: line_height.max(1),
        }
    }

    /// Builder: record `advance` scale-1 pixels for `c`.
    pub fn with_advance(mut self, c: char, advance: u32) -> Self {
        if let Some(previous) = self.advances.insert(c as u32, advance) {
            if let Some(pool) = self.by_advance.get_mut(&previous) {
                pool.retain(|&codepoint| codepoint != c as u32);
            }
        }
        self.by_advance.entry(advance).or_default().push(c as u32);
        self
    }

    /// Vanilla `FontSet.advanceToCodepoints` for `advance`: the codepoints whose
    /// ceiled advance equals it, i.e. the pool `§k` may substitute without
    /// changing the run's width. Empty when the table has no such glyph.
    pub fn obfuscation_pool(&self, advance: u32) -> &[u32] {
        self.by_advance.get(&advance).map_or(&[], Vec::as_slice)
    }

    /// Installed advance for `c`, in scale-1 pixels.
    pub fn advance(&self, c: char) -> Option<u32> {
        self.advances.get(&(c as u32)).copied()
    }

    /// Line advance in scale-1 pixels (never zero, so a default-built table
    /// cannot collapse stacked lines).
    pub fn line_height(&self) -> u32 {
        self.line_height.max(1)
    }

    /// Number of codepoints carrying an advance.
    pub fn len(&self) -> usize {
        self.advances.len()
    }

    /// `true` when no codepoint carries an advance.
    pub fn is_empty(&self) -> bool {
        self.advances.is_empty()
    }
}

static TEXT_METRICS: std::sync::RwLock<Option<TextMetrics>> = std::sync::RwLock::new(None);

/// Install `metrics` as the advance table [`glyph_advance`] and both renderers
/// consume. Replaces any previous table — the same replace-on-install contract
/// as [`crate::font_cjk::install_external_font`]; [`clear_text_metrics`] hands
/// the pen back to the built-in estimates.
pub fn install_text_metrics(metrics: TextMetrics) {
    *TEXT_METRICS.write().unwrap_or_else(|e| e.into_inner()) = Some(metrics);
}

/// Remove the installed advance table, restoring the built-in estimates.
pub fn clear_text_metrics() {
    *TEXT_METRICS.write().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Installed advance for `c`, in scale-1 pixels, when a table covers it.
pub fn installed_advance(c: char) -> Option<u32> {
    TEXT_METRICS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|metrics| metrics.advance(c))
}

/// Advance between consecutive text lines in scale-1 pixels: the installed
/// table's line height when there is one, else Vanilla's 9 px
/// ([`crate::vanilla_metrics::FONT_LINE_HEIGHT`]).
pub fn line_height() -> u32 {
    TEXT_METRICS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map_or(
            crate::vanilla_metrics::FONT_LINE_HEIGHT,
            TextMetrics::line_height,
        )
}

/// `true` when a provider chain has published advances — i.e. the host loaded
/// Vanilla's `font/*.json` chain, so "no entry for this codepoint" means
/// Vanilla's `MissingGlyph` rather than "no font data at all".
///
/// This is the gate for [`glyph_is_missing`]: an empty table is what a host
/// without local assets installs ([`TextMetrics::vanilla`]), and there Vanilla
/// has no opinion to reproduce, so the clean-room width classes keep owning the
/// pen. A populated table is the provider chain's own answer.
fn text_metrics_resolved() -> bool {
    TEXT_METRICS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|metrics| !metrics.is_empty())
}

/// Seed for `§k` obfuscation, advanced by the host once per frame.
///
/// Vanilla owns one `RandomSource` per `FontSet` (`fld` static init offsets
/// 0–3) and calls `nextInt` per drawn glyph, so obfuscated text re-rolls every
/// frame. Megu has no per-frame RNG here: the host publishes a frame counter
/// through [`set_obfuscation_seed`] and the substitution is a pure function of
/// `(seed, glyph ordinal)`. A host that never sets it keeps `0`, which makes
/// `§k` deterministic — and therefore unit-testable — without changing the
/// advance of any glyph.
static OBFUSCATION_SEED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Set the [`OBFUSCATION_SEED`] every following `§k` substitution reads. Call
/// once per frame (the frame counter is enough) to animate obfuscated text; see
/// [`obfuscated_glyph`].
pub fn set_obfuscation_seed(seed: u64) {
    OBFUSCATION_SEED.store(seed, std::sync::atomic::Ordering::Relaxed);
}

/// The [`OBFUSCATION_SEED`] currently driving `§k`.
pub fn obfuscation_seed() -> u64 {
    OBFUSCATION_SEED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Vanilla `FontSet.getRandomGlyph` (`fld.a(ezl)`) for `c`: pick a codepoint
/// from the installed pool whose **ceiled advance** equals `c`'s, so an
/// obfuscated glyph never changes the run's width.
///
/// Keyed on `Mth.ceil(getAdvance(false))` exactly like the bytecode, drawn with
/// a `splitmix64` mix of `(seed, ordinal)` in place of `RandomSource.nextInt`.
/// `ordinal` is the glyph's index in the run, so distinct glyphs in one frame
/// pick independently; the same `(seed, ordinal)` always returns the same
/// codepoint. `None`/empty pool (no installed table, or a unique advance) keeps
/// `c`, which is Vanilla's "fall back to the glyph itself" branch.
pub fn obfuscated_glyph(c: char, ordinal: usize) -> char {
    let advance = glyph_advance(c);
    let metrics = TEXT_METRICS.read().unwrap_or_else(|e| e.into_inner());
    let Some(pool) = metrics
        .as_ref()
        .map(|metrics| metrics.obfuscation_pool(advance))
        .filter(|pool| !pool.is_empty())
    else {
        return c;
    };
    let pick = splitmix64(obfuscation_seed() ^ ordinal as u64) % pool.len() as u64;
    pool.get(pick as usize)
        .and_then(|&codepoint| char::from_u32(codepoint))
        .unwrap_or(c)
}

/// `splitmix64` — the deterministic mixer standing in for Vanilla's
/// `RandomSource` in [`obfuscated_glyph`]. Chosen for being allocation-free,
/// stateless and platform-stable, so a `§k` test can pin its output.
fn splitmix64(mut state: u64) -> u64 {
    state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

// ---------------------------------------------------------------------------
// Baked glyph sheet
// ---------------------------------------------------------------------------

/// One baked provider glyph inside a [`FontAtlas`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SheetCell {
    /// Normalized `[u0, v0, u1, v1]` of the glyph's whole source cell.
    pub uv: [f32; 4],
    /// Glyph box size in scale-1 font pixels (`pixelWidth / oversample`,
    /// `pixelHeight / oversample`).
    pub box_w: u32,
    pub box_h: u32,
    /// Box top relative to the baseline: Vanilla's `SheetGlyphInfo.getUp()`,
    /// i.e. `7 - ascent` — negative when the cell hangs below the baseline.
    pub up: i32,
    /// Index of the winning provider in the flattened definition order.
    pub provider: u8,
}

/// Vanilla's baked glyph sheet: the built-in 8×8 tiles every fallback path
/// samples, plus one rect per codepoint an installed `bitmap` provider
/// covers.
///
/// Vanilla owns this shape: `FontManager` bakes each provider cell into a
/// shared sheet (`FontTexture`/`SheetGlyphInfo`) once, and every glyph is
/// then a single textured quad whose destination box is the provider's own
/// `pixelWidth/oversample × pixelHeight/oversample` with the cell top at
/// `7 - ascent`. Baking the same way keeps one quad per glyph and hands the
/// tessellator the provider's real cell instead of a decimated tile.
#[derive(Clone, Debug)]
pub struct FontAtlas {
    /// Sheet width in pixels.
    pub width: u32,
    /// Sheet height in pixels.
    pub height: u32,
    /// Tightly packed `width * height * 4` RGBA8: white ink on transparent,
    /// so a vertex colour tints it exactly like Vanilla's glyph texture.
    pub rgba: Vec<u8>,
    cells: std::collections::BTreeMap<u32, SheetCell>,
}

impl FontAtlas {
    /// The built-in sheet: [`FONT_ATLAS_WIDTH`]×[`FONT_ATLAS_HEIGHT`] with
    /// every built-in tile at its published [`glyph_index`] coordinates and
    /// no provider cells.
    pub fn builtin() -> Self {
        Self {
            width: FONT_ATLAS_WIDTH,
            height: FONT_ATLAS_HEIGHT,
            rgba: builtin_font_atlas_rgba(),
            cells: std::collections::BTreeMap::new(),
        }
    }

    /// Baked provider glyph for `c`, when an installed provider owns it.
    pub fn cell(&self, c: char) -> Option<SheetCell> {
        self.cells.get(&(c as u32)).copied()
    }

    /// Number of baked provider glyphs on the sheet.
    pub fn cell_count(&self) -> usize {
        self.cells.len()
    }

    /// `(pixel_x, pixel_y)` of the top-left texel of the glyph for `c` —
    /// the provenance hook tests read the baked ink back through.
    pub fn cell_origin(&self, c: char) -> Option<(u32, u32)> {
        let cell = self.cell(c)?;
        Some((
            (cell.uv[0] * self.width as f32).round() as u32,
            (cell.uv[1] * self.height as f32).round() as u32,
        ))
    }

    /// Alpha of sheet pixel `(x, y)`, `0` outside the sheet.
    pub fn alpha_at(&self, x: u32, y: u32) -> u8 {
        if x >= self.width || y >= self.height {
            return 0;
        }
        let offset = (y * self.width + x) as usize * 4 + 3;
        self.rgba.get(offset).copied().unwrap_or(0)
    }
}

/// Shelf width for the provider region baked below the built-in tiles. The
/// shipped `default` chain resolves 2,413 provider cells (≈207k px, so a few
/// hundred rows here) — the widest cell is the 9 px `accented.png` one.
const PROVIDER_SHELF_WIDTH: u32 = 1024;

static FONT_ATLAS: std::sync::RwLock<Option<FontAtlas>> = std::sync::RwLock::new(None);
/// `width << 32 | height` of the active sheet; `0` means the built-in one.
/// Kept outside the lock because [`tile_uv`] runs per quad.
static FONT_ATLAS_DIMS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Physical dimensions of the active sheet — the divisor every built-in tile
/// UV needs.
fn atlas_dims() -> (u32, u32) {
    let packed = FONT_ATLAS_DIMS.load(std::sync::atomic::Ordering::Relaxed);
    if packed == 0 {
        (FONT_ATLAS_WIDTH, FONT_ATLAS_HEIGHT)
    } else {
        ((packed >> 32) as u32, packed as u32)
    }
}

/// Bake the installed provider cells into a [`FontAtlas`].
///
/// The built-in tile region keeps its published coordinates — so
/// [`glyph_index`] and every fallback quad stay valid — and each resolved
/// `bitmap` provider cell is appended below it at its native size. A
/// codepoint the chain resolved to a provider therefore paints its own cell
/// (`9×12` for an accented glyph) instead of a decimated 8×8 tile.
pub fn build_font_atlas() -> FontAtlas {
    let mut base = FontAtlas::builtin();
    let cells = crate::font_cjk::external_provider_cells();
    if cells.is_empty() {
        return base;
    }
    let shelf_width = PROVIDER_SHELF_WIDTH.max(base.width);
    let mut placements: Vec<(u32, crate::font_cjk::ProviderCell, u32, u32)> =
        Vec::with_capacity(cells.len());
    let (mut x, mut y, mut shelf_h) = (0u32, base.height, 0u32);
    for (cp, cell) in cells {
        let (w, h) = (u32::from(cell.cell_w), u32::from(cell.cell_h));
        if w == 0 || h == 0 {
            continue;
        }
        if x + w > shelf_width {
            x = 0;
            y += shelf_h;
            shelf_h = 0;
        }
        placements.push((cp, cell, x, y));
        x += w;
        shelf_h = shelf_h.max(h);
    }
    let height = y + shelf_h;
    if placements.is_empty() || height <= base.height {
        return base;
    }

    let width = shelf_width;
    let mut rgba = vec![0u8; (width * height * 4) as usize];
    for row in 0..base.height {
        let src = (row * base.width) as usize * 4;
        let dst = (row * width) as usize * 4;
        let len = base.width as usize * 4;
        rgba[dst..dst + len].copy_from_slice(&base.rgba[src..src + len]);
    }
    for (_, cell, origin_x, origin_y) in &placements {
        for py in 0..u32::from(cell.cell_h) {
            for px in 0..u32::from(cell.cell_w) {
                if !cell.lit(px, py) {
                    continue;
                }
                let offset = (((origin_y + py) * width) + origin_x + px) as usize * 4;
                rgba[offset..offset + 4].copy_from_slice(&[0xff, 0xff, 0xff, 0xff]);
            }
        }
    }
    for (cp, cell, origin_x, origin_y) in placements {
        let uv = [
            origin_x as f32 / width as f32,
            origin_y as f32 / height as f32,
            (origin_x + u32::from(cell.cell_w)) as f32 / width as f32,
            (origin_y + u32::from(cell.cell_h)) as f32 / height as f32,
        ];
        base.cells.insert(
            cp,
            SheetCell {
                uv,
                box_w: cell.box_w(),
                box_h: cell.box_h(),
                up: cell.up(),
                provider: cell.provider,
            },
        );
    }
    base.width = width;
    base.height = height;
    base.rgba = rgba;
    base
}

/// Install `atlas` as the sheet both renderers sample, and publish its
/// dimensions for the tile UVs. Hosts call this (and
/// `GpuRenderer::upload_font_atlas`) right after
/// [`crate::font_cjk::install_external_font`].
pub fn install_font_atlas(atlas: FontAtlas) {
    let packed = (u64::from(atlas.width) << 32) | u64::from(atlas.height);
    *FONT_ATLAS.write().unwrap_or_else(|e| e.into_inner()) = Some(atlas);
    FONT_ATLAS_DIMS.store(packed, std::sync::atomic::Ordering::Relaxed);
}

/// Drop the installed sheet, restoring the built-in atlas.
pub fn clear_font_atlas() {
    *FONT_ATLAS.write().unwrap_or_else(|e| e.into_inner()) = None;
    FONT_ATLAS_DIMS.store(0, std::sync::atomic::Ordering::Relaxed);
}

/// The active sheet — installed provider cells when a host baked one, the
/// built-in atlas otherwise.
pub fn font_atlas() -> FontAtlas {
    FONT_ATLAS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_else(FontAtlas::builtin)
}

/// Baked provider glyph for `c`, if the active sheet has one.
fn sheet_cell(c: char) -> Option<SheetCell> {
    FONT_ATLAS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|atlas| atlas.cell(c))
}

// ---------------------------------------------------------------------------
// Built-in clean-room 8x8 bitmap font
// ---------------------------------------------------------------------------

/// Pixel width/height of one glyph cell at `scale = 1`.
pub const GLYPH_SIZE: u32 = 8;

/// Advance (and painted width) of one built-in full-width glyph at
/// `scale = 1` — the **clean-room** width class, not a Vanilla number.
///
/// The built-in art lives on a 16-column "double cell" canvas (see
/// [`crate::font_cjk`]), so both renderers squeeze its 16 source columns into
/// this many pixels and advance by it. A `unihex` provider glyph no longer uses
/// this value: its advance is the provider's `span / 2 + 1` (9 px for an
/// ideograph) and its painted box is `span / 2` (8 px), read from
/// [`crate::font_cjk::GlyphRows16::unihex_advance`] through [`glyph_advance`].
///
/// DEBT (AGENTS.md "Data-driven vanilla parity"): Vanilla has no width class at
/// all — every advance is a resolved provider glyph's — so this constant only
/// answers "what does the built-in face look like on a host with **no** font
/// data". The missing artifact is the built-in face's own metric table; until
/// one exists this stays the clean-room fallback and
/// `crate::font_cjk::GlyphAtlas::measure_text_px` (the pack-author diagnostic)
/// reports it.
pub const FULLWIDTH_PX: u32 = 12;

/// Number of glyphs in [`FONT_8X8`]: printable ASCII `0x20..=0x7E`.
pub const FONT_GLYPH_COUNT: usize = 95;

/// Compile a glyph written as eight 8-char rows of `#` (set) and anything
/// else (clear) into eight row bytes, MSB = leftmost pixel.
const fn glyph(rows: [&str; 8]) -> [u8; 8] {
    let mut out = [0u8; 8];
    let mut i = 0;
    while i < 8 {
        let bytes = rows[i].as_bytes();
        let mut bits = 0u8;
        let mut j = 0;
        while j < 8 && j < bytes.len() {
            if bytes[j] == b'#' {
                bits |= 0x80 >> j;
            }
            j += 1;
        }
        out[i] = bits;
        i += 1;
    }
    out
}

/// Glyph painted for every code point outside printable ASCII (including
/// `0x7F` and all non-ASCII): a filled-box "unknown character" mark so text
/// output stays deterministic and visibly non-blank.
pub const FALLBACK_GLYPH: [u8; 8] = glyph([
    "########", "#......#", "#.####.#", "#....#.#", "#...#..#", "#..#...#", "#......#", "########",
]);

/// Original clean-room 8×8 pixel face covering printable ASCII
/// `0x20..=0x7E`. Index `c - 0x20` gives glyph `c`.
#[rustfmt::skip]
pub const FONT_8X8: [[u8; 8]; FONT_GLYPH_COUNT] = [
    // 0x20 ' '
    glyph(["........", "........", "........", "........", "........", "........", "........", "........"]),
    // 0x21 '!'
    glyph(["..#.....", "..#.....", "..#.....", "..#.....", "..#.....", "........", "..#.....", "........"]),
    // 0x22 '"'
    glyph([".##.##..", ".##.##..", "..#..#..", "........", "........", "........", "........", "........"]),
    // 0x23 '#'
    glyph(["..#..#..", "..#..#..", ".######.", "..#..#..", ".######.", "..#..#..", "..#..#..", "........"]),
    // 0x24 '$'
    glyph(["...#....", ".#####..", "#.#.....", ".###....", "....#.#.", "#####...", "...#....", "........"]),
    // 0x25 '%'
    glyph([".##..#..", ".##.#...", "...#....", "..#.....", ".#......", "#.##....", "#..##...", "........"]),
    // 0x26 '&'
    glyph([".###....", "#...#...", "#...#...", ".###....", "#..#.#..", "#...#...", ".###.#..", "........"]),
    // 0x27 '''
    glyph(["..##....", "..##....", "..#.....", "........", "........", "........", "........", "........"]),
    // 0x28 '('
    glyph(["...##...", "..#.....", ".#......", ".#......", ".#......", ".#......", "..#.....", "...##..."]),
    // 0x29 ')'
    glyph([".##.....", "...#....", "....#...", "....#...", "....#...", "....#...", "...#....", ".##....."]),
    // 0x2a '*'
    glyph(["........", "..#.#...", "...#....", ".#####..", "...#....", "..#.#...", "........", "........"]),
    // 0x2b '+'
    glyph(["........", "...#....", "...#....", ".#####..", "...#....", "...#....", "........", "........"]),
    // 0x2c ','
    glyph(["........", "........", "........", "........", "........", "..##....", "..##....", "..#....."]),
    // 0x2d '-'
    glyph(["........", "........", "........", ".#####..", "........", "........", "........", "........"]),
    // 0x2e '.'
    glyph(["........", "........", "........", "........", "........", "........", "..#.....", "........"]),
    // 0x2f '/'
    glyph(["......#.", ".....#..", "....#...", "...#....", "..#.....", ".#......", "#.......", "........"]),
    // 0x30 '0'
    glyph([".###....", "#...#...", "#..##...", "#.#.#...", "##..#...", "#...#...", ".###....", "........"]),
    // 0x31 '1'
    glyph(["..#.....", ".##.....", "#.#.....", "..#.....", "..#.....", "..#.....", "#####...", "........"]),
    // 0x32 '2'
    glyph([".###....", "#...#...", "....#...", "...#....", "..#.....", ".#......", "#####...", "........"]),
    // 0x33 '3'
    glyph([".###....", "#...#...", "....#...", "..##....", "....#...", "#...#...", ".###....", "........"]),
    // 0x34 '4'
    glyph(["...#....", "..##....", ".#.#....", "#..#....", "#####...", "...#....", "...#....", "........"]),
    // 0x35 '5'
    glyph(["#####...", "#.......", "####....", "....#...", "....#...", "#...#...", ".###....", "........"]),
    // 0x36 '6'
    glyph([".###....", "#.......", "####....", "#...#...", "#...#...", "#...#...", ".###....", "........"]),
    // 0x37 '7'
    glyph(["#####...", "....#...", "...#....", "..#.....", ".#......", ".#......", ".#......", "........"]),
    // 0x38 '8'
    glyph([".###....", "#...#...", "#...#...", ".###....", "#...#...", "#...#...", ".###....", "........"]),
    // 0x39 '9'
    glyph([".###....", "#...#...", "#...#...", "#...#...", ".####...", "....#...", ".###....", "........"]),
    // 0x3a ':'
    glyph(["........", "........", "..#.....", "........", "........", "..#.....", "........", "........"]),
    // 0x3b ';'
    glyph(["........", "..##....", "..##....", "........", "..##....", "..##....", "..#.....", "........"]),
    // 0x3c '<'
    glyph(["....#...", "...#....", "..#.....", ".#......", "..#.....", "...#....", "....#...", "........"]),
    // 0x3d '='
    glyph(["........", "........", ".#####..", "........", ".#####..", "........", "........", "........"]),
    // 0x3e '>'
    glyph([".#......", "..#.....", "...#....", "....#...", "...#....", "..#.....", ".#......", "........"]),
    // 0x3f '?'
    glyph([".###....", "#...#...", "....#...", "...#....", "..#.....", "........", "..#.....", "........"]),
    // 0x40 '@'
    glyph([".#####..", "#.....#.", "#..##.#.", "#.#.#.#.", "#..###..", "#.......", ".#####..", "........"]),
    // 0x41 'A'
    glyph([".###....", "#...#...", "#...#...", "#####...", "#...#...", "#...#...", "#...#...", "........"]),
    // 0x42 'B'
    glyph(["####....", "#...#...", "#...#...", "####....", "#...#...", "#...#...", "####....", "........"]),
    // 0x43 'C'
    glyph([".####...", "#.......", "#.......", "#.......", "#.......", "#.......", ".####...", "........"]),
    // 0x44 'D'
    glyph(["####....", "#...#...", "#...#...", "#...#...", "#...#...", "#...#...", "####....", "........"]),
    // 0x45 'E'
    glyph(["#####...", "#.......", "#.......", "####....", "#.......", "#.......", "#####...", "........"]),
    // 0x46 'F'
    glyph(["#####...", "#.......", "#.......", "####....", "#.......", "#.......", "#.......", "........"]),
    // 0x47 'G'
    glyph([".####...", "#.......", "#.......", "#.###...", "#...#...", "#...#...", ".###....", "........"]),
    // 0x48 'H'
    glyph(["#...#...", "#...#...", "#...#...", "#####...", "#...#...", "#...#...", "#...#...", "........"]),
    // 0x49 'I'
    glyph([".###....", "..#.....", "..#.....", "..#.....", "..#.....", "..#.....", ".###....", "........"]),
    // 0x4a 'J'
    glyph(["..###...", "...#....", "...#....", "...#....", "...#....", "#..#....", ".##.....", "........"]),
    // 0x4b 'K'
    glyph(["#...#...", "#..#....", "#.#.....", "##......", "#.#.....", "#..#....", "#...#...", "........"]),
    // 0x4c 'L'
    glyph(["#.......", "#.......", "#.......", "#.......", "#.......", "#.......", "#####...", "........"]),
    // 0x4d 'M'
    glyph(["#...#...", "##.##...", "#.#.#...", "#.#.#...", "#...#...", "#...#...", "#...#...", "........"]),
    // 0x4e 'N'
    glyph(["#...#...", "##..#...", "##..#...", "#.#.#...", "#..##...", "#..##...", "#...#...", "........"]),
    // 0x4f 'O'
    glyph([".###....", "#...#...", "#...#...", "#...#...", "#...#...", "#...#...", ".###....", "........"]),
    // 0x50 'P'
    glyph(["####....", "#...#...", "#...#...", "####....", "#.......", "#.......", "#.......", "........"]),
    // 0x51 'Q'
    glyph([".###....", "#...#...", "#...#...", "#...#...", "#.#.#...", "#..#....", ".##.#...", "........"]),
    // 0x52 'R'
    glyph(["####....", "#...#...", "#...#...", "####....", "#.#.....", "#..#....", "#...#...", "........"]),
    // 0x53 'S'
    glyph([".####...", "#.......", "#.......", ".###....", "....#...", "....#...", "####....", "........"]),
    // 0x54 'T'
    glyph(["#####...", "..#.....", "..#.....", "..#.....", "..#.....", "..#.....", "..#.....", "........"]),
    // 0x55 'U'
    glyph(["#...#...", "#...#...", "#...#...", "#...#...", "#...#...", "#...#...", ".###....", "........"]),
    // 0x56 'V'
    glyph(["#...#...", "#...#...", "#...#...", "#...#...", "#...#...", ".#.#....", "..#.....", "........"]),
    // 0x57 'W'
    glyph(["#...#...", "#...#...", "#...#...", "#.#.#...", "#.#.#...", "##.##...", "#...#...", "........"]),
    // 0x58 'X'
    glyph(["#...#...", "#...#...", ".#.#....", "..#.....", ".#.#....", "#...#...", "#...#...", "........"]),
    // 0x59 'Y'
    glyph(["#...#...", "#...#...", ".#.#....", "..#.....", "..#.....", "..#.....", "..#.....", "........"]),
    // 0x5a 'Z'
    glyph(["#####...", "....#...", "...#....", "..#.....", ".#......", "#.......", "#####...", "........"]),
    // 0x5b '['
    glyph([".###....", ".#......", ".#......", ".#......", ".#......", ".#......", ".#......", ".###...."]),
    // 0x5c '\'
    glyph(["#.......", ".#......", "..#.....", "...#....", "....#...", ".....#..", "......#.", "........"]),
    // 0x5d ']'
    glyph([".###....", "...#....", "...#....", "...#....", "...#....", "...#....", "...#....", ".###...."]),
    // 0x5e '^'
    glyph(["..#.....", ".#.#....", "#...#...", "........", "........", "........", "........", "........"]),
    // 0x5f '_'
    glyph(["........", "........", "........", "........", "........", "........", "........", "######.."]),
    // 0x60 '`'
    glyph([".#......", "..#.....", "........", "........", "........", "........", "........", "........"]),
    // 0x61 'a'
    glyph(["........", "........", ".###....", "....#...", ".####...", "#...#...", ".####...", "........"]),
    // 0x62 'b'
    glyph(["#.......", "#.......", "####....", "#...#...", "#...#...", "#...#...", "####....", "........"]),
    // 0x63 'c'
    glyph(["........", "........", ".####...", "#.......", "#.......", "#.......", ".####...", "........"]),
    // 0x64 'd'
    glyph(["....#...", "....#...", ".####...", "#...#...", "#...#...", "#...#...", ".####...", "........"]),
    // 0x65 'e'
    glyph(["........", "........", ".###....", "#...#...", "#####...", "#.......", ".####...", "........"]),
    // 0x66 'f'
    glyph(["..##....", ".#......", ".#......", "####....", ".#......", ".#......", ".#......", "........"]),
    // 0x67 'g'
    glyph(["........", "........", ".####...", "#...#...", "#...#...", ".####...", "....#...", ".###...."]),
    // 0x68 'h'
    glyph(["#.......", "#.......", "####....", "#...#...", "#...#...", "#...#...", "#...#...", "........"]),
    // 0x69 'i'
    glyph(["..#.....", "........", "..#.....", "..#.....", "..#.....", "..#.....", "..#.....", "........"]),
    // 0x6a 'j'
    glyph(["...#....", "........", "..##....", "...#....", "...#....", "...#....", "#..#....", ".##....."]),
    // 0x6b 'k'
    glyph([".#......", ".#......", ".#..#...", ".#.#....", ".##.....", ".#.#....", ".#..#...", "........"]),
    // 0x6c 'l'
    glyph([".##.....", "..#.....", "..#.....", "..#.....", "..#.....", "..#.....", "..#.....", "........"]),
    // 0x6d 'm'
    glyph(["........", "........", "##.##...", "#.#.#...", "#.#.#...", "#...#...", "#...#...", "........"]),
    // 0x6e 'n'
    glyph(["........", "........", "####....", "#...#...", "#...#...", "#...#...", "#...#...", "........"]),
    // 0x6f 'o'
    glyph(["........", "........", ".###....", "#...#...", "#...#...", "#...#...", ".###....", "........"]),
    // 0x70 'p'
    glyph(["........", "........", "####....", "#...#...", "#...#...", "####....", "#.......", "#......."]),
    // 0x71 'q'
    glyph(["........", "........", ".####...", "#...#...", "#...#...", ".####...", "....#...", "....#..."]),
    // 0x72 'r'
    glyph(["........", "........", "#.##....", "##..#...", "#.......", "#.......", "#.......", "........"]),
    // 0x73 's'
    glyph(["........", "........", ".####...", "#.......", ".###....", "....#...", "####....", "........"]),
    // 0x74 't'
    glyph([".#......", ".#......", "###.....", ".#......", ".#......", ".#......", "..#.....", "........"]),
    // 0x75 'u'
    glyph(["........", "........", "#...#...", "#...#...", "#...#...", "#...#...", ".####...", "........"]),
    // 0x76 'v'
    glyph(["........", "........", "#...#...", "#...#...", "#...#...", ".#.#....", "..#.....", "........"]),
    // 0x77 'w'
    glyph(["........", "........", "#...#...", "#...#...", "#.#.#...", "#.#.#...", ".#.#....", "........"]),
    // 0x78 'x'
    glyph(["........", "........", "#...#...", ".#.#....", "..#.....", ".#.#....", "#...#...", "........"]),
    // 0x79 'y'
    glyph(["........", "........", "#...#...", "#...#...", "#...#...", ".####...", "....#...", ".###...."]),
    // 0x7a 'z'
    glyph(["........", "........", "#####...", "...#....", "..#.....", ".#......", "#####...", "........"]),
    // 0x7b '{'
    glyph(["...##...", "..#.....", "..#.....", ".#......", "..#.....", "..#.....", "..#.....", "...##..."]),
    // 0x7c '|'
    glyph(["...#....", "...#....", "...#....", "...#....", "...#....", "...#....", "...#....", "...#...."]),
    // 0x7d '}'
    glyph([".##.....", "...#....", "...#....", "....#...", "...#....", "...#....", "...#....", ".##....."]),
    // 0x7e '~'
    glyph(["........", "........", ".##..#..", "#..##...", "........", "........", "........", "........"]),
];

/// Atlas tile index of the *first* (left or only) tile of `c`'s glyph:
/// `c - 0x20` for printable ASCII, `EXTRA_GLYPH_TILE_BASE + 2*i` for a
/// built-in extended glyph, [`crate::font_cjk::WIDE_FALLBACK_TILE`] for an
/// unmapped full-width codepoint, or [`FONT_GLYPH_COUNT`] (the fallback
/// tile) otherwise. A full-width glyph's right tile is `index + 1`.
pub fn glyph_index(c: char) -> u32 {
    let cp = c as u32;
    if (0x20..=0x7e).contains(&cp) {
        return cp - 0x20;
    }
    if let Some((idx, _)) = crate::font_cjk::lookup_extra(c) {
        return crate::font_cjk::EXTRA_GLYPH_TILE_BASE + 2 * idx as u32;
    }
    if crate::font_cjk::is_fullwidth_codepoint(cp) {
        return crate::font_cjk::WIDE_FALLBACK_TILE;
    }
    FONT_GLYPH_COUNT as u32
}

/// Glyph bitmap for `c` (eight row bytes, MSB = leftmost pixel).
///
/// For full-width glyphs this returns the *left* cell of the pair; use
/// [`glyph_bitmap`] for the complete glyph.
pub fn glyph_for(c: char) -> &'static [u8; 8] {
    let cp = c as u32;
    if (0x20..=0x7e).contains(&cp) {
        return &FONT_8X8[(cp - 0x20) as usize];
    }
    if let Some((idx, _)) = crate::font_cjk::lookup_extra(c) {
        return &crate::font_cjk::EXTRA_GLYPHS[idx].2[0];
    }
    &FALLBACK_GLYPH
}

/// Complete raster data for `c`: one or two 8×8 cells painted left-to-right.
///
/// Resolution order is deterministic: for ASCII, the installed vanilla
/// `ascii.png` table wins over the built-in ASCII face; for non-ASCII,
/// the installed external [`crate::font_cjk::GlyphAtlas`] pack (real
/// Unifont) wins over the built-in extended table
/// ([`crate::font_cjk::EXTRA_GLYPHS`]) so genuine Minecraft art renders
/// whenever a local pack is installed; then the fallback box — wide when
/// `c` is an East-Asian full-width codepoint, narrow otherwise — so
/// every character advances without overlap.
pub fn glyph_bitmap(c: char) -> crate::font_cjk::GlyphBitmap {
    let cp = c as u32;
    if (0x20..=0x7e).contains(&cp) {
        if let Some(bits) = crate::font_cjk::external_ascii_glyph(c) {
            return crate::font_cjk::GlyphBitmap {
                cells: 1,
                tiles: [bits, [0; 8]],
            };
        }
        return crate::font_cjk::GlyphBitmap {
            cells: 1,
            tiles: [FONT_8X8[(cp - 0x20) as usize], [0; 8]],
        };
    }
    if let Some(bitmap) = crate::font_cjk::external_glyph(c) {
        return bitmap;
    }
    if let Some((_, bitmap)) = crate::font_cjk::lookup_extra(c) {
        return bitmap;
    }
    if crate::font_cjk::is_fullwidth_codepoint(cp) {
        return crate::font_cjk::GlyphBitmap {
            cells: 2,
            tiles: crate::font_cjk::WIDE_FALLBACK_GLYPH,
        };
    }
    crate::font_cjk::GlyphBitmap {
        cells: 1,
        tiles: [FALLBACK_GLYPH, [0; 8]],
    }
}

/// Width class of `c` in 8-px source cells: 1 for half-width, 2 for
/// full-width. This counts the glyph's *source tiles*, which is the
/// cell-budget measure (`text_cells`, `first_cells`) — the rendered pen advance
/// is [`glyph_advance`], which for a provider `unihex` glyph is the ink span
/// (`span / 2 + 1`, 9 px) and for the built-in face is [`FULLWIDTH_PX`] /
/// [`GLYPH_SIZE`].
pub fn glyph_cells(c: char) -> u32 {
    u32::from(glyph_bitmap(c).cells.max(1))
}

/// Horizontal ink bounds in an 8×8 cell, with MSB at the left edge.
#[inline]
fn ascii_ink_bounds(bitmap: &[u8; 8]) -> (u32, u32) {
    let columns = bitmap.iter().fold(0, |columns, row| columns | row);
    if columns == 0 {
        return (0, 0);
    }
    let left = columns.leading_zeros();
    (left, GLYPH_SIZE - left - columns.trailing_zeros())
}

struct AsciiGlyph {
    bitmap: [u8; 8],
    external: bool,
    left: u32,
    width: u32,
    advance: u32,
    /// Left bearing of the painted ink in scale-1 pixels: the installed
    /// Vanilla metric's leading gutter when one drives `c`, otherwise 0 —
    /// the clean-room estimate is ink-derived, so its ink starts at the pen.
    bearing: u32,
}

impl AsciiGlyph {
    fn pixels(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.bitmap.iter().enumerate().flat_map(move |(row, bits)| {
            (0..self.width)
                .filter(move |col| bits & (0x80 >> (self.left + col)) != 0)
                .map(move |col| (col + self.bearing, row as u32))
        })
    }
}

fn ascii_glyph(c: char) -> Option<AsciiGlyph> {
    let metrics = TEXT_METRICS.read().unwrap_or_else(|e| e.into_inner());
    ascii_glyph_with(c, metrics.as_ref())
}

/// [`ascii_glyph`] against an explicit advance table — the shape tests drive
/// without touching the process-wide install.
fn ascii_glyph_with(c: char, metrics: Option<&TextMetrics>) -> Option<AsciiGlyph> {
    if !(' '..='~').contains(&c) {
        return None;
    }
    let external = crate::font_cjk::external_ascii_glyph(c);
    let bitmap = external.unwrap_or(FONT_8X8[c as usize - ' ' as usize]);
    let (left, width) = ascii_ink_bounds(&bitmap);
    // Keep leading gutter only when `left + width <= adv` so a narrower
    // external Vanilla metric (e.g. `2` for col-0 `'i'`/`.`) cannot push
    // built-in `FONT_8X8` ink (col 2) on top of the following glyph.
    let metric = metrics.and_then(|metrics| metrics.advance(c));
    Some(AsciiGlyph {
        bitmap,
        external: external.is_some(),
        left,
        width,
        advance: metric.unwrap_or_else(|| estimated_ascii_advance(c, width)),
        bearing: if metric.is_some_and(|adv| left + width <= adv) { left } else { 0 },
    })
}

/// Clean-room ASCII advance at scale 1: the glyph's ink width plus one pixel of
/// spacing. It is the only advance source for a host without local Minecraft
/// assets, and the reference an installed [`TextMetrics`] table replaces.
fn estimated_ascii_advance(c: char, ink_span: u32) -> u32 {
    if c == ' ' {
        4
    } else {
        ink_span + 1
    }
}

/// Logical pixel advance at scale 1.
///
/// The installed [`TextMetrics`] table is the single source of truth for
/// *every* codepoint when the host loaded the local Minecraft font: Vanilla
/// makes an advance a property of the resolved glyph, so a `bitmap` cell
/// advances `int(0.5 + ink * scale) + 1`, the `space` provider supplies its
/// floats verbatim (`" ": 4`, `"\u{200c}": 0`), and a 16-px Unihex glyph
/// advances `width / 2 + 1` = 9. Without a table — and for codepoints it
/// does not cover — the width class decides: [`FULLWIDTH_PX`] for a
/// full-width glyph, [`GLYPH_SIZE`] otherwise, which is the only estimate
/// that keeps a host with no local assets self-consistent.
///
/// A `unihex` glyph from an installed Unifont pack advances exactly Vanilla's
/// `UnihexProvider$Glyph.getAdvance()` — [`crate::font_cjk::GlyphRows16::unihex_advance`],
/// i.e. the **cropped ink span** `span / 2 + 1`, 9 px for a 16-px CJK ideograph
/// rather than the old 12-px cell guess. A codepoint no provider answered for
/// (_and_ a chain is installed) advances Vanilla's `MissingGlyph` `6.0f`.
pub fn glyph_advance(c: char) -> u32 {
    let metrics = TEXT_METRICS.read().unwrap_or_else(|e| e.into_inner());
    glyph_advance_with(c, metrics.as_ref())
}

/// [`glyph_advance`] against an already-read advance table.
///
/// The pen asks the table three times per glyph without it — once for the
/// installed advance, once inside [`ascii_glyph`], once for
/// [`text_metrics_resolved`] — and every acquisition is a process-wide lock the
/// other threads' install writes contend on. Reading it once and threading the
/// reference through the same decision keeps the answer identical while the hot
/// glyph loop pays one read, not three.
fn glyph_advance_with(c: char, metrics: Option<&TextMetrics>) -> u32 {
    if let Some(advance) = metrics.and_then(|metrics| metrics.advance(c)) {
        return advance;
    }
    if let Some(glyph) = ascii_glyph_with(c, metrics) {
        return glyph.advance;
    }
    if let Some(advance) = crate::font_cjk::external_unifont_glyph(c)
        .and_then(|glyph| glyph.unihex_advance())
    {
        return advance;
    }
    if glyph_is_missing_with(c, metrics.is_some_and(|metrics| !metrics.is_empty())) {
        return crate::font_cjk::MISSING_GLYPH_ADVANCE;
    }
    if glyph_cells(c) >= 2 {
        FULLWIDTH_PX
    } else {
        GLYPH_SIZE
    }
}

/// `true` when `c` is a codepoint a resolved provider chain answered nothing
/// for — Vanilla's `MissingGlyph` fallback (`fld.b(int)`: every provider
/// returns `null`, so `fld$a.c`'s `(MISSING, MISSING)` pair wins).
///
/// Gated on [`text_metrics_resolved`] because "uncovered" only means
/// `MissingGlyph` once a chain has published advances. A host with no local
/// assets has no chain to ask, so its clean-room width classes keep owning the
/// pen — the documented debt `glyph_advance` describes.
fn glyph_is_missing(c: char) -> bool {
    glyph_is_missing_with(c, text_metrics_resolved())
}

/// [`glyph_is_missing`] against an already-resolved "a chain published
/// advances" verdict, for callers that hold the table.
#[inline]
fn glyph_is_missing_with(c: char, resolved: bool) -> bool {
    !glyph_is_covered(c) && resolved
}

/// Which provider branch owns one codepoint's art — the single decision point
/// the pen ([`glyph_advance`]), the quad tessellator and the software
/// rasterizer all read, so measure and paint can never disagree about a glyph's
/// advance, its box or its bold/shadow offsets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GlyphSource {
    /// A `bitmap` provider cell baked onto the glyph sheet ([`sheet_cell`]).
    Baked,
    /// A printable-ASCII cell owned by the built-in face or an installed
    /// `ascii.png` table ([`ascii_glyph`]).
    Ascii,
    /// A `unihex` provider glyph from the installed Unifont pack.
    Unifont,
    /// The built-in clean-room table's own art
    /// ([`crate::font_cjk::EXTRA_GLYPHS`], [`FALLBACK_GLYPH`]).
    Builtin,
    /// No provider answered: Vanilla's `MissingGlyph` `5 × 8` face.
    Missing,
}

/// Resolve `c`'s owning provider branch, in Vanilla's first-provider-wins order
/// (`default.json` = `bitmap` ∪ `space` before `unifont.json`).
fn glyph_source(c: char) -> GlyphSource {
    let baked = sheet_cell(c).is_some();
    let ascii = !baked && ascii_glyph(c).is_some();
    glyph_source_with(c, baked, ascii)
}

/// [`glyph_source`] given the sheet and `ascii.png` lookups the caller has
/// already made, in Vanilla's same first-provider-wins order.
///
/// Both painters resolve a codepoint once per draw and then paint through the
/// branch it names, so the branch arm can reuse the resolved cell instead of
/// probing the process-wide atlas and advance table a second time for the same
/// glyph.
fn glyph_source_with(c: char, baked: bool, ascii: bool) -> GlyphSource {
    if baked {
        GlyphSource::Baked
    } else if ascii {
        GlyphSource::Ascii
    } else if crate::font_cjk::external_unifont_glyph(c).is_some() {
        GlyphSource::Unifont
    } else if glyph_is_missing(c) {
        GlyphSource::Missing
    } else {
        GlyphSource::Builtin
    }
}

/// Vanilla `GlyphInfo.getBoldOffset()` for one provider branch: the `1.0f`
/// default of `ezl.a()`, or the `0.5f` `UnihexProvider$Glyph` override
/// (`fls$d.a()` → `ldc 0.5f`). The bold second draw sits this far right of the
/// first, and the advance grows by the same amount (`ezl.a(boolean)`).
#[inline]
fn bold_offset_of(source: GlyphSource) -> f32 {
    match source {
        GlyphSource::Unifont => 0.5,
        _ => 1.0,
    }
}

/// Vanilla `GlyphInfo.getShadowOffset()` for one provider branch: the `1.0f`
/// default of `ezl.b()` — the same pair [`TEXT_SHADOW_OFFSET`] publishes as
/// `VanillaThemeTokens::TEXT_SHADOW_OFFSET_PX` — or `UnihexProvider$Glyph`'s
/// `0.5f` (`fls$d.b()`). `Font$TextRenderOutput.accept` adds it to both x and y
/// of the drop-shadow pass, so a CJK shadow sits half a pixel closer than a
/// Latin one.
#[inline]
fn shadow_offset_of(source: GlyphSource) -> f32 {
    match source {
        GlyphSource::Unifont => 0.5,
        _ => TEXT_SHADOW_OFFSET[0] as f32,
    }
}

/// Device-pixel bold step of one glyph at `scale`.
///
/// Vanilla adds the unrounded `getBoldOffset()` to the float advance and ceils
/// only the string total; this integer pen ceils per glyph, so the step is
/// `ceil(offset × scale)` — never narrower than Vanilla, so a bold glyph cannot
/// collide with the one after it. It is 1 px for the `1.0f` default and 1 px for
/// the `0.5f` unihex override at scale 1 (0.5 px is not addressable), and 1 px
/// against ASCII's 2 px at scale 2, exactly where Vanilla's half-pixel shows.
#[inline]
fn bold_step(source: GlyphSource, scale: u32) -> i32 {
    (bold_offset_of(source) * scale as f32).ceil() as i32
}

/// Vanilla's italic shear at one glyph box row: `BakedGlyph.render` offsets the
/// quad's top edge by `1.0 − 0.25·up` and its bottom edge by `1.0 − 0.25·down`
/// (`flh.a(boolean,…)` offsets 32–68), i.e. 0.25 px of x per 1 px of height.
///
/// Evaluated at the row centre in **logical** px and scaled back to device px,
/// so the shear grows with GUI scale exactly as Vanilla's scaled geometry does;
/// rounded to whole device pixels because these painters address whole pixels.
/// A `[0, 8)` box therefore leans `+1 … −1` px across its height.
#[inline]
fn italic_shift(italic: bool, dy: i32, scale: u32) -> i32 {
    if !italic || scale == 0 {
        return 0;
    }
    let logical_y = (dy as f32 + 0.5) / scale as f32;
    ((1.0 - 0.25 * logical_y) * scale as f32).round() as i32
}

/// Device-pixel drop-shadow displacement of one glyph at `scale`, quantized to
/// the nearest whole pixel: Vanilla's fractional `getShadowOffset()` shifts a
/// floated quad and lets the GPU cover the fractional pixels, while these
/// painters emit whole-pixel quads, so `round` is the closest reproducible
/// placement (1 px for a `1.0` offset at any scale, 1 px for a `0.5` unihex
/// offset at scale 1 and at scale 2 against ASCII's 2 px).
#[inline]
fn shadow_shift(source: GlyphSource, scale: u32) -> i32 {
    (shadow_offset_of(source) * scale as f32).round() as i32
}

/// Pen advance of one glyph in device px for `style`, given its resolved
/// [`GlyphSource`] — the exact number both painters step `cx` by, and the one
/// `styled_advance` derives for the measuring path.
#[inline]
fn styled_advance_from(c: char, style: TextStyle, source: GlyphSource, scale: u32) -> i32 {
    let plain = glyph_advance(c) as i32 * scale as i32;
    if style.bold {
        plain + bold_step(source, scale)
    } else {
        plain
    }
}

/// [`styled_advance_from`] resolving `c`'s own provider branch — the pen behind
/// [`text_width`], [`split_lines`] and every px-budget helper. The branch probe
/// only runs for a bold glyph, so the common measuring path stays one table
/// read.
pub fn styled_advance(c: char, style: TextStyle, scale: u32) -> i32 {
    let plain = glyph_advance(c) as i32 * scale as i32;
    if style.bold {
        plain + bold_step(glyph_source(c), scale)
    } else {
        plain
    }
}

/// Rule band top in device px below the line top: Vanilla's `4.5 − 1.0` /
/// `9.0 − 1.0` edges (`fhx$b.accept`) floored, which is the row containing the
/// band's upper edge — 1 px tall at every scale.
#[inline]
fn rule_top(edge: f32, scale: u32) -> i32 {
    (edge * scale as f32) as i32
}

/// `true` when dst pixel `(dx, dy)` of a `dw`×`dh` px destination cell
/// lights under the max-pool cover map of a full 16-row Unifont glyph:
/// the dst pixel samples the source footprint `[dx*sw/dw, (dx+1)*sw/dw)
/// × [dy*16/dh, (dy+1)*16/dh)` and lights when any covered source pixel
/// is set. Max-pooling keeps every thin stroke (a sampled-source render
/// would drop alternate rows at `scale = 1`); at `scale ≥ 2` each of the
/// 16 source rows maps to ≥1 dst row so the un-squashed art shows fully.
///
/// `sw` is the glyph's **cropped** source span
/// ([`crate::font_cjk::GlyphRows16::ink_columns`]) — the columns the provider
/// actually uploaded (`fls.a(IntBuffer,LineData,int,int)`), not the whole
/// 8/16-px grid — so the art lands flush at the pen instead of `left / 2` px to
/// its right and is never stretched to a wider cell.
fn scaled_unifont_lit(
    g: &crate::font_cjk::GlyphRows16,
    dx: u32,
    dy: u32,
    dw: u32,
    dh: u32,
) -> bool {
    let sw = g.ink_columns().min(16);
    let (dw, dh) = (dw.max(1), dh.max(1));
    let x0 = dx * sw / dw;
    let x1 = ((dx + 1) * sw / dw).max(x0 + 1).min(sw);
    let y0 = dy * 16 / dh;
    let y1 = ((dy + 1) * 16 / dh).max(y0 + 1).min(16);
    for row in y0..y1 {
        let bits = g.rows[row as usize];
        for col in x0..x1 {
            if bits & (0x8000u16 >> col) != 0 {
                return true;
            }
        }
    }
    false
}

/// `true` when `c` has a real glyph (built-in ASCII, built-in extended
/// table, or the installed external pack) — `false` when it would draw a
/// fallback "tofu" box.
pub fn glyph_is_covered(c: char) -> bool {
    let cp = c as u32;
    if (0x20..=0x7e).contains(&cp) {
        return true;
    }
    if crate::font_cjk::lookup_extra(c).is_some() {
        return true;
    }
    crate::font_cjk::external_glyph(c).is_some()
}

/// Pixel width of `text` rendered at `scale`: every glyph advances
/// [`styled_advance`] (`glyph_advance × scale`, plus Vanilla's bold offset for a
/// `§l` span), including spaces. A newline resets the pen to the start of the
/// next line. `§x` codes are consumed by [`styled_chars`], so they are
/// zero-width — a formatted string measures exactly what it paints.
pub fn text_width(text: &str, scale: u32) -> u32 {
    let mut width = 0u32;
    let mut line = 0u32;
    for (_, c, style) in styled_chars(text) {
        if c == '\n' {
            width = width.max(line);
            line = 0;
        } else {
            line += styled_advance(c, style, scale).max(0) as u32;
        }
    }
    width.max(line)
}

/// Split `text` into rows exactly the way Vanilla's `StringSplitter` (`fgz`)
/// and its `LineBreakFinder` (`fgz$b`) do — the production wrap behind chat
/// rows, tooltip lore and every other px-budgeted label.
///
/// Ported from `LineBreakFinder.accept` + `splitLines`, not re-derived:
///
/// * the running width is a `float` compared **strictly** (`width >
///   maxWidth`), so a row may end exactly on the budget;
/// * the check arms only after a non-zero advance has been accepted
///   (`this.e |= advance != 0`), and it runs *after* the current glyph is
///   added, so the first glyph of a row always fits — a zero-width joiner
///   can never open a row and one over-wide glyph still paints;
/// * `'\n'` (`case 10`) breaks where it stands; `' '` (`case 32`) is
///   remembered in `this.g`, so an overflow breaks *at the last space*
///   instead of inside a word, and the breaking `'\n'`/space is consumed by
///   `lineEnd = break + 1` — it leads neither row, so no row starts or ends
///   with the separator;
/// * `this.g == -1` (a word wider than the budget) falls back to
///   `breakHere(index)`: the overflowing glyph opens the next row.
///
/// `max_width_px` is `Math.max(maxWidth, 1.0f)`. A trailing `'\n'` leaves
/// one empty row, which is `splitLines`' `tail == null && lastWasNewline`
/// branch that [`crate::vanilla_widgets::wrap_text_px`] and the chat layout
/// both rely on; an empty `text` yields no rows at all, and Vanilla's
/// `ComponentRenderUtils.wrapComponents` substitutes its single empty row at
/// the call site.
pub fn split_lines(text: &str, max_width_px: usize) -> Vec<&str> {
    // `new LineBreakFinder(fgz, (float) maxWidth)` → `Math.max(maxWidth, 1.0f)`.
    let max_width = (max_width_px as f32).max(1.0);
    let mut rows = Vec::new();
    let mut start = 0usize;
    while start < text.len() {
        let mut width = 0.0f32;
        let mut has_width = false;
        let mut last_space: Option<usize> = None;
        let mut break_at = text.len();
        for (glyph_start, c, style) in styled_chars(&text[start..]) {
            let glyph_start = start + glyph_start;
            if c == '\n' {
                break_at = glyph_start;
                break;
            }
            if c == ' ' {
                last_space = Some(glyph_start);
            }
            // `fgz$f.getWidth(cp, style)` — a bold span carries Vanilla's bold
            // offset, so a wrapped `§l` row fills the budget like Vanilla's.
            let advance = styled_advance(c, style, 1).max(0) as f32;
            width += advance;
            if has_width && width > max_width {
                break_at = last_space.unwrap_or(glyph_start);
                break;
            }
            has_width |= advance != 0.0;
        }
        rows.push(&text[start..break_at]);
        start = match text[break_at..].chars().next() {
            Some(c @ (' ' | '\n')) => break_at + c.len_utf8(),
            _ => break_at,
        };
    }
    // `splitLines` then flushes its remainder (`tail`): nothing is left after a
    // trailing break, so a text ending in `'\n'` only leaves the `tail == null
    // && lastWasNewline` branch, which emits one `FormattedText.EMPTY` row.
    if text.ends_with('\n') {
        rows.push("");
    }
    rows
}

/// `(width, height)` in pixels of `text` rendered at `scale` — the pair of
/// [`text_width`] and [`text_height`] in one call.
pub fn measure_text_px(text: &str, scale: u32) -> (u32, u32) {
    (text_width(text, scale), text_height(text, scale))
}

/// Glyph cells `text` occupies (sum of [`glyph_cells`], `'\n'` excluded
/// from the running count, `§x` codes consumed). Use [`text_width`] for
/// pixel-width budgets.
pub fn text_cells(text: &str) -> usize {
    styled_chars(text).map(|(_, c, _)| budget_cells(c)).sum()
}

/// Cell cost of one glyph for the `limit`-budget helpers. A line break is not
/// ink: it costs no cell (and no pixel, see [`budget_px`]), so [`text_cells`],
/// [`first_cells`] and [`last_cells`] cannot disagree about how much of a
/// multi-line label fits — the mismatch that truncated such a label one cell
/// short.
#[inline]
fn budget_cells(c: char) -> usize {
    if c == '\n' {
        0
    } else {
        glyph_cells(c) as usize
    }
}

/// Pixel advance of one glyph for the `limit_px` budget helpers, at scale 1 —
/// the same number [`text_width`] accumulates, so a `'\n'` resets a line
/// instead of costing a pen advance.
#[inline]
fn budget_px(c: char, style: TextStyle) -> usize {
    if c == '\n' {
        0
    } else {
        styled_advance(c, style, 1).max(0) as usize
    }
}

/// Longest prefix of `text` that fits `limit` glyph cells (no allocation).
/// A full-width glyph that would only half-fit is dropped whole — glyphs
/// are never clipped mid-cell. A `§x` code contributes no cell, and neither
/// does a `'\n'` (see [`budget_cells`]).
pub fn first_cells(text: &str, limit: usize) -> &str {
    let mut used = 0usize;
    for (end, c, _) in styled_chars(text) {
        let cells = budget_cells(c);
        if used + cells > limit {
            return &text[..end];
        }
        used += cells;
    }
    text
}

/// Longest suffix of `text` that fits `limit` glyph cells — the
/// mirror of [`first_cells`] for right-aligned scrolling text.
///
/// Unformatted text keeps the allocation-free reverse scan; a `§`-formatted
/// string collects its `(index, cells)` pairs first, because a glyph's active
/// style is only known after walking forward from the start. Both scans charge
/// a `'\n'` nothing, like [`budget_cells`].
pub fn last_cells(text: &str, limit: usize) -> &str {
    if !text.contains(LEGACY_FORMATTING_CHAR) {
        let mut used = 0usize;
        for (start, c) in text.char_indices().rev() {
            let cells = budget_cells(c);
            if used + cells > limit {
                return &text[start + c.len_utf8()..];
            }
            used += cells;
        }
        return text;
    }
    // `(end of this glyph, its cells)` — the suffix starts after a glyph that
    // does not fit, exactly like the reverse scan above.
    let glyphs: Vec<(usize, usize)> = styled_chars(text)
        .map(|(index, c, _)| (index + c.len_utf8(), budget_cells(c)))
        .collect();
    let mut used = 0usize;
    for &(end, cells) in glyphs.iter().rev() {
        if used + cells > limit {
            return &text[end..];
        }
        used += cells;
    }
    text
}

/// Longest prefix of `text` whose rendered advance fits `limit_px`
/// scale-1 pixels. The exact counterpart of [`first_cells`] for pixel
/// budgets: the fit uses [`styled_advance`], so a full-width glyph costs its
/// provider advance (9 px for a Unihex ideograph) and a `§l` span its bold
/// offset — pixel-budget callers get the true fit instead of under-filling
/// Japanese text. A `'\n'` costs no advance, exactly as [`text_width`]
/// measures it.
pub fn first_px(text: &str, limit_px: usize) -> &str {
    let mut used = 0usize;
    for (end, c, style) in styled_chars(text) {
        let w = budget_px(c, style);
        if used + w > limit_px {
            return &text[..end];
        }
        used += w;
    }
    text
}

/// Longest suffix of `text` whose rendered advance fits `limit_px`
/// scale-1 pixels — the mirror of [`first_px`], with the same
/// unformatted-fast-path / formatted-collect split as [`last_cells`].
pub fn last_px(text: &str, limit_px: usize) -> &str {
    if !text.contains(LEGACY_FORMATTING_CHAR) {
        let mut used = 0usize;
        for (start, c) in text.char_indices().rev() {
            let w = budget_px(c, TextStyle::default());
            if used + w > limit_px {
                return &text[start + c.len_utf8()..];
            }
            used += w;
        }
        return text;
    }
    let glyphs: Vec<(usize, usize)> = styled_chars(text)
        .map(|(index, c, style)| (index + c.len_utf8(), budget_px(c, style)))
        .collect();
    let mut used = 0usize;
    for &(end, w) in glyphs.iter().rev() {
        if used + w > limit_px {
            return &text[end..];
        }
        used += w;
    }
    text
}

/// Pixel height of `text` rendered at `scale`: Vanilla's `Font.lineHeight`
/// per line (`9` px in the shipped font), so an `n`-line block is
/// `9n × scale` tall — the same measure `ChatComponent` rows, tooltip rows
/// and book pages step by.
///
/// The row count is [`split_lines`]' own (`LineBreakFinder.splitLines`): one
/// row per `'\n'` plus the row after it, so a block ending in a line break
/// keeps that trailing empty row instead of letting the next widget sit one
/// line inside it. Only `'\n'` separates rows — the splitter tests `case 10`
/// alone, so `'\r'` is an ordinary glyph and cannot shorten a `\r\n` label.
/// Empty text is still one row, the empty component
/// `ComponentRenderUtils.wrapComponents` substitutes.
pub fn text_height(text: &str, scale: u32) -> u32 {
    let lines = 1 + text.bytes().filter(|&byte| byte == b'\n').count() as u32;
    lines * line_height() * scale
}

// ---------------------------------------------------------------------------
// Font atlas + quad tessellation (the GPU/WGSL path)
// ---------------------------------------------------------------------------

/// Tiles per atlas row.
pub const ATLAS_COLS: u32 = 16;
/// Atlas rows: 95 ASCII tiles + the narrow fallback + the solid-white tile
/// at [`WHITE_TILE_INDEX`] + the two-tile wide fallback + two tiles per
/// built-in extended glyph ([`crate::font_cjk::EXTRA_GLYPH_COUNT`]).
/// Glyphs installed from an external pack have no atlas tile. The GPU
/// path emits quads for their lit pixels.
pub const ATLAS_ROWS: u32 = {
    let tiles =
        crate::font_cjk::EXTRA_GLYPH_TILE_BASE + 2 * crate::font_cjk::EXTRA_GLYPH_COUNT as u32;
    tiles.div_ceil(ATLAS_COLS)
};
/// Atlas tile index of the solid white tile (`color * 1.0` passthrough).
pub const WHITE_TILE_INDEX: u32 = (FONT_GLYPH_COUNT as u32) + 1;
/// Atlas dimensions in pixels (128 px wide = sixteen 8×8 tiles per row;
/// [`ATLAS_ROWS`] × 8 px tall).
pub const FONT_ATLAS_WIDTH: u32 = ATLAS_COLS * GLYPH_SIZE;
pub const FONT_ATLAS_HEIGHT: u32 = ATLAS_ROWS * GLYPH_SIZE;

/// The built-in tile region: `FONT_ATLAS_WIDTH`×`FONT_ATLAS_HEIGHT` RGBA8
/// with glyph tiles white-on-transparent (alpha = ink mask) so vertex colors
/// tint them, and tile [`WHITE_TILE_INDEX`] a solid opaque white square used
/// by every non-text quad. [`FontAtlas::builtin`] is this image; an installed
/// provider chain extends it downwards (see [`build_font_atlas`]).
fn builtin_font_atlas_rgba() -> Vec<u8> {
    let w = FONT_ATLAS_WIDTH as usize;
    let h = FONT_ATLAS_HEIGHT as usize;
    let mut out = vec![0u8; w * h * 4];
    let mut paint = |tile: u32, bitmap: &[u8; 8]| {
        let tile_x = (tile % ATLAS_COLS) * GLYPH_SIZE;
        let tile_y = (tile / ATLAS_COLS) * GLYPH_SIZE;
        for (row, bits) in bitmap.iter().enumerate() {
            for col in 0..8usize {
                if (bits & (0x80 >> col)) == 0 {
                    continue;
                }
                let px = (tile_x as usize) + col;
                let py = (tile_y as usize) + row;
                let o = (py * w + px) * 4;
                out[o] = 0xff;
                out[o + 1] = 0xff;
                out[o + 2] = 0xff;
                out[o + 3] = 0xff;
            }
        }
    };
    for (tile, bitmap) in FONT_8X8.iter().enumerate() {
        paint(tile as u32, bitmap);
    }
    paint(FONT_GLYPH_COUNT as u32, &FALLBACK_GLYPH);
    paint(WHITE_TILE_INDEX, &[0xff; 8]);
    paint(
        crate::font_cjk::WIDE_FALLBACK_TILE,
        &crate::font_cjk::WIDE_FALLBACK_GLYPH[0],
    );
    paint(
        crate::font_cjk::WIDE_FALLBACK_TILE + 1,
        &crate::font_cjk::WIDE_FALLBACK_GLYPH[1],
    );
    for (i, (_, _, tiles)) in crate::font_cjk::EXTRA_GLYPHS.iter().enumerate() {
        let base = crate::font_cjk::EXTRA_GLYPH_TILE_BASE + 2 * i as u32;
        paint(base, &tiles[0]);
        paint(base + 1, &tiles[1]);
    }
    out
}

/// RGBA8 of the active sheet — the built-in tiles, plus every installed
/// `bitmap` provider cell appended below them. [`font_atlas`] carries the
/// matching dimensions and per-codepoint rects.
pub fn font_atlas_rgba() -> Vec<u8> {
    font_atlas().rgba
}

/// Normalized UV rectangle of atlas `tile` (the region one quad samples).
///
/// Divider is the active sheet's size: installing a provider sheet appends
/// rows below the built-in tiles without moving them.
fn tile_uv(tile: u32) -> [f32; 4] {
    let (width, height) = atlas_dims();
    let tx = (tile % ATLAS_COLS) as f32 * GLYPH_SIZE as f32;
    let ty = (tile / ATLAS_COLS) as f32 * GLYPH_SIZE as f32;
    [
        tx / width as f32,
        ty / height as f32,
        (tx + GLYPH_SIZE as f32) / width as f32,
        (ty + GLYPH_SIZE as f32) / height as f32,
    ]
}

/// [`tile_uv`] narrowed to the `[left, left + width)` source columns of the
/// built-in tile — the painted ink span of a clean-room face, so the quad
/// samples the glyph's own columns instead of the transparent ones beside it.
///
/// The divider is the **active** sheet width, not [`FONT_ATLAS_WIDTH`]: a host
/// that baked provider cells samples a wider sheet, and dividing the crop by
/// the built-in width would scale it by `sheet_width / FONT_ATLAS_WIDTH` and
/// sample texels outside the tile it belongs to.
fn tile_uv_cropped(tile: u32, left: u32, width: u32) -> [f32; 4] {
    let mut uv = tile_uv(tile);
    let sheet_width = atlas_dims().0.max(1) as f32;
    uv[0] += left as f32 / sheet_width;
    uv[2] = uv[0] + width as f32 / sheet_width;
    uv
}

// ---------------------------------------------------------------------------
// UI item-icon atlas (`assets/<ns>/textures/{item,block}/*.png` sprites)
// ---------------------------------------------------------------------------

/// The square cell every item icon is normalized into on the atlas.
pub const ITEM_ICON_CELL: u32 = 16;
/// Hard cap on distinct item ids the atlas can hold — `64×64` cells.
pub const ITEM_ICON_MAX: usize = 4096;
/// RGBA8 bytes of one [`ITEM_ICON_CELL`] square.
pub const ITEM_ICON_CELL_BYTES: usize = (ITEM_ICON_CELL * ITEM_ICON_CELL * 4) as usize;

/// One layer of a GUI item icon, in the units the icon builder reads.
///
/// Vanilla's item model chain is a list of textured layers (`layer0`..`layer4`
/// for a generated item, the block face slots for a block model), each drawn
/// as a quad with its `ItemColors` tint. This is the borrowed form of one such
/// layer: the decoded sprite plus the tint the item's colour provider answered
/// for its `tintindex`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItemIconLayer<'a> {
    /// Sprite texel width.
    pub width: u32,
    /// Sprite texel height; an animated vertical strip keeps its first square
    /// frame.
    pub height: u32,
    /// `width * height * 4` RGBA8 texels.
    pub rgba: &'a [u8],
    /// `ItemColors` tint, `[r, g, b]`; `None` draws the sprite untinted.
    pub tint: Option<[u8; 3]>,
}

impl<'a> ItemIconLayer<'a> {
    /// An untinted layer.
    pub const fn new(width: u32, height: u32, rgba: &'a [u8]) -> Self {
        Self {
            width,
            height,
            rgba,
            tint: None,
        }
    }

    /// The same layer with an `ItemColors` tint.
    pub const fn tinted(mut self, tint: Option<[u8; 3]>) -> Self {
        self.tint = tint;
        self
    }

    /// `true` when the dimensions are non-zero and match the byte slice.
    pub fn is_valid(&self) -> bool {
        self.width != 0
            && self.height != 0
            && self.rgba.len() == self.width as usize * self.height as usize * 4
    }
}

/// Normalise one sprite into a [`ITEM_ICON_CELL`] square and multiply its
/// `ItemColors` tint in, or `None` when the layer is malformed.
///
/// Animated vertical strips (`h` a multiple of `w` taller than one frame)
/// contribute only their first `w×w` frame; any other aspect ratio samples the
/// whole image, which is what the pre-layer builder did too.
fn icon_cell_from_sprite(layer: ItemIconLayer<'_>) -> Option<[u8; ITEM_ICON_CELL_BYTES]> {
    if !layer.is_valid() {
        return None;
    }
    let (w, h, rgba) = (layer.width, layer.height, layer.rgba);
    let cell = ITEM_ICON_CELL as usize;
    let frame_h = if h > w && h.is_multiple_of(w) { w } else { h };
    let tint = layer.tint.unwrap_or([255; 3]);
    let mut out = [0u8; ITEM_ICON_CELL_BYTES];
    for cy in 0..cell {
        let sy = (cy as u32 * frame_h / ITEM_ICON_CELL) as usize;
        for cx in 0..cell {
            let sx = (cx as u32 * w / ITEM_ICON_CELL) as usize;
            let s = (sy * w as usize + sx) * 4;
            let d = (cy * cell + cx) * 4;
            for channel in 0..3 {
                out[d + channel] = (u32::from(rgba[s + channel]) * u32::from(tint[channel]) / 255)
                    .min(255) as u8;
            }
            out[d + 3] = rgba[s + 3];
        }
    }
    Some(out)
}

/// Src-over blend one normalised icon cell onto the accumulated icon,
/// `dst = src + dst * (1 - src.a)` per channel.
fn blend_icon_cell(dst: &mut [u8; ITEM_ICON_CELL_BYTES], src: &[u8; ITEM_ICON_CELL_BYTES]) {
    let (dst_cells, _) = dst.as_chunks_mut::<4>();
    let (src_cells, _) = src.as_chunks::<4>();
    for (dst_px, src_px) in dst_cells.iter_mut().zip(src_cells) {
        let alpha = u32::from(src_px[3]);
        if alpha == 0 {
            continue;
        }
        if alpha == 255 {
            dst_px.copy_from_slice(src_px);
            continue;
        }
        let keep = 255 - alpha;
        for channel in 0..3 {
            dst_px[channel] = (u32::from(src_px[channel]) * alpha / 255
                + u32::from(dst_px[channel]) * keep / 255)
                .min(255) as u8;
        }
        dst_px[3] = (alpha + u32::from(dst_px[3]) * keep / 255).min(255) as u8;
    }
}

/// Packed RGBA8 item-icon atlas plus the `item_id → uv` lookup the
/// tessellator resolves [`UiCommand::ItemIcon`] against. Built once by
/// the host from real JAR sprites, uploaded to the GPU once, then
/// immutable — steady frames do no work here.
#[derive(Clone, Debug, Default)]
pub struct ItemIconAtlas {
    /// Atlas pixel width (`cols * ITEM_ICON_CELL`).
    pub width: u32,
    /// Atlas pixel height (`rows * ITEM_ICON_CELL`).
    pub height: u32,
    /// Tightly packed `width*height*4` RGBA8.
    pub rgba: Vec<u8>,
    /// `namespaced item id → normalized [u0, v0, u1, v1]`.
    uvs: std::collections::HashMap<String, [f32; 4]>,
}

impl ItemIconAtlas {
    /// Atlas-space uv rect for `id`, if it was added to the atlas.
    pub fn uv(&self, id: &str) -> Option<[f32; 4]> {
        self.uvs.get(id).copied()
    }

    /// Distinct item ids packed.
    pub fn len(&self) -> usize {
        self.uvs.len()
    }

    /// Every packed item id, in unspecified order — the enumeration an
    /// icon-rewrite pass iterates instead of re-deriving ids from a
    /// protocol table.
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.uvs.keys().map(String::as_str)
    }

    /// `true` when no sprites were packed (all icons fall back).
    pub fn is_empty(&self) -> bool {
        self.uvs.is_empty()
    }
}

/// Accumulates `(id, w, h, rgba)` sprites, normalizing each into a
/// [`ITEM_ICON_CELL`] square at `add` time; `finish` packs the grid.
/// Duplicate ids keep the first sprite (later JARs never stomp an item
/// icon — same contract as recipe dedup).
#[derive(Default)]
pub struct ItemIconAtlasBuilder {
    sprites: Vec<(String, [u8; ITEM_ICON_CELL_BYTES])>,
    seen: std::collections::HashSet<String>,
}

impl ItemIconAtlasBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add `id`'s `w`×`h` RGBA8 sprite. Animated strips (`h` a multiple
    /// of `w` taller than one frame) contribute only their first `w×w`
    /// frame; any other aspect ratio samples the whole image. Returns
    /// `false` for malformed payloads, duplicates, or a full atlas.
    pub fn add(&mut self, id: &str, w: u32, h: u32, rgba: &[u8]) -> bool {
        self.add_layered(id, &[ItemIconLayer::new(w, h, rgba)])
    }

    /// Add `id` composed from `layers`, in the order vanilla's
    /// `ItemRenderer.renderModelLists` draws them: layer 0 first, each later
    /// layer alpha-blended over the accumulated cell.
    ///
    /// Vanilla renders every quad of the item model with the `ItemColors`
    /// tint of its `tintindex`, so a potion is its coloured liquid layer under
    /// its glass, a leather cap is the dye colour under its trim layer, and a
    /// spawn egg is two tinted sprites. `ItemIconLayer::tint` carries that
    /// per-layer colour; the composite here is the same multiply-then-src-over
    /// the GUI rasteriser would produce for those quads.
    ///
    /// Layers with malformed dimensions are skipped; `false` is returned when
    /// the id is empty, already packed, the atlas is full, or no layer was
    /// usable.
    pub fn add_layered(&mut self, id: &str, layers: &[ItemIconLayer<'_>]) -> bool {
        if id.is_empty() || self.sprites.len() >= ITEM_ICON_MAX || !self.seen.insert(id.to_owned()) {
            return false;
        }
        let mut cell = [0u8; ITEM_ICON_CELL_BYTES];
        let mut composited = false;
        for layer in layers {
            let Some(sprite) = icon_cell_from_sprite(*layer) else {
                continue;
            };
            blend_icon_cell(&mut cell, &sprite);
            composited = true;
        }
        if !composited {
            self.seen.remove(id);
            return false;
        }
        self.sprites.push((id.to_owned(), cell));
        true
    }

    /// Pack every accepted sprite into a near-square grid atlas.
    pub fn finish(self) -> ItemIconAtlas {
        let n = self.sprites.len();
        if n == 0 {
            return ItemIconAtlas::default();
        }
        let cols = (n as f64).sqrt().ceil() as u32;
        let rows = (n as u32).div_ceil(cols);
        let cell = ITEM_ICON_CELL as usize;
        let (aw, ah) = (cols as usize * cell, rows as usize * cell);
        let mut rgba = vec![0u8; aw * ah * 4];
        let mut uvs = std::collections::HashMap::with_capacity(n);
        for (i, (id, sprite)) in self.sprites.into_iter().enumerate() {
            let (cx, cy) = (i as u32 % cols, i as u32 / cols);
            let (px, py) = (cx as usize * cell, cy as usize * cell);
            for row in 0..cell {
                let s = row * cell * 4;
                let d = ((py + row) * aw + px) * 4;
                rgba[d..d + cell * 4].copy_from_slice(&sprite[s..s + cell * 4]);
            }
            let (w, h) = (aw as f32, ah as f32);
            uvs.insert(
                id,
                [
                    (px as f32 + 0.5) / w,
                    (py as f32 + 0.5) / h,
                    (px as f32 + cell as f32 - 0.5) / w,
                    (py as f32 + cell as f32 - 0.5) / h,
                ],
            );
        }
        ItemIconAtlas {
            width: aw as u32,
            height: ah as u32,
            rgba,
            uvs,
        }
    }
}

/// One GUI sprite's placement inside [`GuiSpriteAtlas`]: normalized UVs
/// of the sprite rect plus its pixel size and effective 9-slice border
/// (source px, `[left, top, right, bottom]`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GuiSpriteEntry {
    /// `[u_min, v_min]` normalized to atlas dimensions.
    pub uv_min: [f32; 2],
    /// `[u_max, v_max]` normalized to atlas dimensions.
    pub uv_max: [f32; 2],
    /// Sprite pixel width.
    pub width: u32,
    /// Sprite pixel height.
    pub height: u32,
    /// 9-slice unstretched border `[left, top, right, bottom]` in source
    /// px; all zeros when the sprite stretches whole.
    pub nine_slice_border: [u32; 4],
}

/// UV rectangle and source pixel dimensions for a GUI sprite.
pub type GuiSpriteUv = GuiSpriteEntry;

impl GuiSpriteEntry {
    /// Return the normalized UVs for a pixel-space sub-rectangle of this
    /// sprite. Coordinates are expressed in the source sprite's logical
    /// pixels, so callers can reproduce Vanilla's multi-blit GUI crops
    /// without knowing where the sprite landed in the packed atlas.
    pub fn subrect(&self, x: u32, y: u32, width: u32, height: u32) -> Self {
        let src_w = self.width.max(1) as f32;
        let src_h = self.height.max(1) as f32;
        let du = self.uv_max[0] - self.uv_min[0];
        let dv = self.uv_max[1] - self.uv_min[1];
        let x1 = x.saturating_add(width).min(self.width);
        let y1 = y.saturating_add(height).min(self.height);
        let x0 = x.min(x1);
        let y0 = y.min(y1);
        Self {
            uv_min: [
                self.uv_min[0] + du * (x0 as f32 / src_w),
                self.uv_min[1] + dv * (y0 as f32 / src_h),
            ],
            uv_max: [
                self.uv_min[0] + du * (x1 as f32 / src_w),
                self.uv_min[1] + dv * (y1 as f32 / src_h),
            ],
            width: x1 - x0,
            height: y1 - y0,
            nine_slice_border: [0, 0, 0, 0],
        }
    }
}

/// Vanilla 1.21.1 container background texture catalog.
///
/// The path is relative to `assets/minecraft/textures/gui/`. Background
/// entries in the GPU atlas are cropped to `panel_size` before packing.
///
/// [`Book`](Self::Book) is the exception to "container panel": no menu paints
/// it as a container background (see [`Self::for_menu_id`]); it is the
/// `textures/gui/book.png` sheet cropped to its 192×192 page frame, which the
/// lectern's `BookViewScreen` blits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VanillaContainerTextureId {
    Inventory,
    CraftingTable,
    Generic54,
    ShulkerBox,
    Dispenser,
    Hopper,
    Furnace,
    BlastFurnace,
    Smoker,
    EnchantingTable,
    Anvil,
    BrewingStand,
    Beacon,
    Grindstone,
    Loom,
    Stonecutter,
    CartographyTable,
    Smithing,
    Villager,
    Crafter,
    Horse,
    Book,
}

impl VanillaContainerTextureId {
    /// Exact GUI texture path relative to `textures/gui/`.
    pub const fn path(self) -> &'static str {
        match self {
            Self::Inventory => "container/inventory.png",
            Self::CraftingTable => "container/crafting_table.png",
            Self::Generic54 => "container/generic_54.png",
            Self::ShulkerBox => "container/shulker_box.png",
            Self::Dispenser => "container/dispenser.png",
            Self::Hopper => "container/hopper.png",
            Self::Furnace => "container/furnace.png",
            Self::BlastFurnace => "container/blast_furnace.png",
            Self::Smoker => "container/smoker.png",
            Self::EnchantingTable => "container/enchanting_table.png",
            Self::Anvil => "container/anvil.png",
            Self::BrewingStand => "container/brewing_stand.png",
            Self::Beacon => "container/beacon.png",
            Self::Grindstone => "container/grindstone.png",
            Self::Loom => "container/loom.png",
            Self::Stonecutter => "container/stonecutter.png",
            Self::CartographyTable => "container/cartography_table.png",
            Self::Smithing => "container/smithing.png",
            Self::Villager => "container/villager.png",
            Self::Crafter => "container/crafter.png",
            Self::Horse => "container/horse.png",
            Self::Book => "book.png",
        }
    }

    /// Logical crop dimensions at vanilla 1x scale.
    pub const fn panel_size(self) -> (u32, u32) {
        match self {
            Self::Generic54 => (176, 222),
            Self::Hopper => (176, 133),
            Self::Beacon => (230, 219),
            Self::Villager => (276, 166),
            Self::Book => (192, 192),
            _ => (176, 166),
        }
    }

    /// Vanilla menu registry ID to background mapping; `u32::MAX` is
    /// the client's window-0 player inventory screen.
    ///
    /// Menu 17 is `None` on purpose: `LecternScreen` is a
    /// `BookViewScreen`, so it paints the 192×192 `book.png` page frame and
    /// *no* container panel — the jar has no `container/lectern.png`.
    pub const fn for_menu_id(menu_id: u32) -> Option<Self> {
        match menu_id {
            0..=5 => Some(Self::Generic54),
            6 => Some(Self::Dispenser),
            7 => Some(Self::Crafter),
            8 => Some(Self::Anvil),
            9 => Some(Self::Beacon),
            10 => Some(Self::BlastFurnace),
            11 => Some(Self::BrewingStand),
            12 => Some(Self::CraftingTable),
            13 => Some(Self::EnchantingTable),
            14 => Some(Self::Furnace),
            15 => Some(Self::Grindstone),
            16 => Some(Self::Hopper),
            18 => Some(Self::Loom),
            19 => Some(Self::Villager),
            20 => Some(Self::ShulkerBox),
            21 => Some(Self::Smithing),
            22 => Some(Self::Smoker),
            23 => Some(Self::CartographyTable),
            24 => Some(Self::Stonecutter),
            u32::MAX => Some(Self::Inventory),
            _ => None,
        }
    }
}

/// Stable logical HUD sprite keys. These are deliberately namespaced like
/// Vanilla's `textures/gui/sprites/hud/` tree but do not expose file paths:
/// hosts bind whichever atlas rectangles are available and every consumer
/// keeps its procedural fallback when a key is absent.
pub mod hud_sprite_ids {
    pub const HOTBAR: &str = "hud/hotbar";
    pub const HOTBAR_SELECTION: &str = "hud/hotbar_selection";
    pub const CROSSHAIR: &str = "hud/crosshair";
    pub const EXPERIENCE_BAR_BACKGROUND: &str = "hud/experience_bar_background";
    pub const EXPERIENCE_BAR_PROGRESS: &str = "hud/experience_bar_progress";
    pub const HEART_CONTAINER: &str = "hud/heart/container";
    pub const HEART_FULL: &str = "hud/heart/full";
    pub const HEART_HALF: &str = "hud/heart/half";
    pub const FOOD_EMPTY: &str = "hud/food_empty";
    pub const FOOD_FULL: &str = "hud/food_full";
    pub const FOOD_HALF: &str = "hud/food_half";
    pub const ARMOR_EMPTY: &str = "hud/armor_empty";
    pub const ARMOR_FULL: &str = "hud/armor_full";
    pub const ARMOR_HALF: &str = "hud/armor_half";
    pub const AIR: &str = "hud/air";
    /// 24×24 plate behind a status-effect icon (`Gui.renderEffects`).
    pub const EFFECT_BACKGROUND: &str = "hud/effect_background";
    pub const MOB_EFFECT_PREFIX: &str = "mob_effect/";
}

/// Vanilla GUI sprite ids outside the `hud/` tree — the key is the sprite's
/// path under `textures/gui/sprites/` without the `.png` suffix, which is the
/// id `GuiGraphics.blitSprite` takes. Hosts bind whichever rectangles the
/// loaded jar provides; painters fall back to vector chrome when a key is
/// absent instead of emitting an invisible quad.
pub mod gui_sprite_ids {
    /// 120×32 wide effect plate (`EffectRenderingInventoryScreen`).
    pub const EFFECT_BACKGROUND_LARGE: &str = "container/inventory/effect_background_large";
    /// 32×32 narrow effect plate.
    pub const EFFECT_BACKGROUND_SMALL: &str = "container/inventory/effect_background_small";
    /// `PageButton` forward arrow.
    pub const PAGE_FORWARD: &str = "widget/page_forward";
    /// `PageButton` forward arrow, hovered/focused.
    pub const PAGE_FORWARD_HIGHLIGHTED: &str = "widget/page_forward_highlighted";
    /// `PageButton` backward arrow.
    pub const PAGE_BACKWARD: &str = "widget/page_backward";
    /// `PageButton` backward arrow, hovered/focused.
    pub const PAGE_BACKWARD_HIGHLIGHTED: &str = "widget/page_backward_highlighted";
}

/// Stable logical ids for full `textures/gui/*.png` sheets — the ones vanilla
/// blits with `GuiGraphics.blit` rather than `blitSprite`. The key is the
/// texture's path relative to `textures/gui/` without the `.png` suffix.
pub mod gui_texture_ids {
    /// `textures/gui/book.png` cropped to `BookViewScreen`'s 192×192 page
    /// frame.
    pub const BOOK: &str = "book";
}

/// Packed RGBA8 GUI-sprite atlas plus the `SpriteId → entry` lookup the
/// tessellator resolves [`UiCommand::Sprite`] against. `client-gpu`
/// builds one from decoded vanilla `widget/*` sprites and uploads
/// `rgba` once; every other consumer (clean-room, mod manifests, tests)
/// either reuses it or emits the vector chrome fallback instead.
#[derive(Clone, Debug, Default)]
pub struct GuiSpriteAtlas {
    /// Atlas pixel width.
    pub width: u32,
    /// Atlas pixel height.
    pub height: u32,
    /// Tightly packed `width*height*4` RGBA8.
    pub rgba: Vec<u8>,
    /// `SpriteId` (as `u8`) → placement.
    entries: std::collections::BTreeMap<u8, GuiSpriteEntry>,
    /// Container menu ID → background texture placement.
    container_panels: std::collections::BTreeMap<u32, GuiSpriteUv>,
    /// Stable logical sprite key (`hud/…`, `mob_effect/…`) → placement.
    named_entries: std::collections::BTreeMap<String, GuiSpriteUv>,
}

impl GuiSpriteAtlas {
    /// Atlas entry for `sprite`, if one was packed.
    pub fn entry(&self, sprite: megu_core::ui_contract::SpriteId) -> Option<&GuiSpriteEntry> {
        self.entries.get(&(sprite as u8))
    }

    /// Authentic Vanilla container background placement for a menu ID.
    /// Missing local assets return `None` so callers keep their vector
    /// panel fallback.
    pub fn container_panel_sprite(&self, menu_id: u32) -> Option<GuiSpriteUv> {
        self.container_panels.get(&menu_id).copied()
    }

    /// Atlas entry bound to a stable logical HUD/effect sprite key.
    pub fn named_sprite(&self, key: &str) -> Option<GuiSpriteUv> {
        self.named_entries.get(key).copied()
    }

    /// Install or replace one stable logical sprite binding. This is used
    /// by `client-gpu` when local Vanilla HUD rectangles are present; UI
    /// code continues to fall back procedurally whenever they are absent.
    pub fn insert_named_sprite(&mut self, key: impl Into<String>, entry: GuiSpriteUv) {
        self.named_entries.insert(key.into(), entry);
    }

    /// `true` when a stable logical sprite key is packed.
    pub fn has_named_sprite(&self, key: &str) -> bool {
        self.named_entries.contains_key(key)
    }

    /// `true` when `sprite` has a packed entry — the check the widget
    /// kit runs before emitting [`UiCommand::Sprite`] over vector
    /// chrome.
    pub fn has(&self, sprite: megu_core::ui_contract::SpriteId) -> bool {
        self.entries.contains_key(&(sprite as u8))
    }

    /// Number of packed sprites.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// `true` when nothing was packed (every sprite falls back).
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Rebuild the atlas from already-packed `entries` over an existing
    /// texture image — the shape `client-gpu`'s
    /// `VanillaGuiAtlas → GuiSpriteAtlas` conversion produces (the RGBA
    /// moves across so the GPU upload owns the only copy).
    pub fn from_packed(
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        entries: Vec<(megu_core::ui_contract::SpriteId, GuiSpriteEntry)>,
    ) -> Self {
        Self {
            width,
            height,
            rgba,
            entries: entries.into_iter().map(|(id, e)| (id as u8, e)).collect(),
            container_panels: std::collections::BTreeMap::new(),
            named_entries: std::collections::BTreeMap::new(),
        }
    }

    /// Construct an atlas with both canonical widget sprites and
    /// optional container panel placements.
    pub fn from_packed_with_container_panels(
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        entries: Vec<(megu_core::ui_contract::SpriteId, GuiSpriteEntry)>,
        container_panels: Vec<(u32, GuiSpriteUv)>,
    ) -> Self {
        Self {
            width,
            height,
            rgba,
            entries: entries.into_iter().map(|(id, e)| (id as u8, e)).collect(),
            container_panels: container_panels.into_iter().collect(),
            named_entries: std::collections::BTreeMap::new(),
        }
    }
}

/// Deterministic swatch + monogram fallback for an `ItemIcon` with no
/// atlas entry — identical hashing to `item_color` in `recipe_browser`
/// so both code paths paint the same color for the same id.
fn icon_fallback(item_id: &str) -> (UiColor, char) {
    let letter = item_id
        .rsplit([':', '/'])
        .next()
        .and_then(|s| s.chars().next())
        .unwrap_or('?')
        .to_ascii_uppercase();
    (fallback_swatch(item_id), letter)
}

/// Deterministic identity swatch for a draw-payload id the software rasterizer
/// has no atlas pixels for — the same FNV-1a + ramp the recipe browser keys its
/// icon colours with, shared by the atlas-less `ItemIcon` fallback and the
/// atlas-less `Sprite` fallback so both stay distinguishable from a plain
/// chrome fill instead of collapsing into [`palette::PANEL`].
fn fallback_swatch(id: &str) -> UiColor {
    const RAMP: [UiColor; 16] = [
        UiColor::rgb(188, 84, 84),
        UiColor::rgb(188, 132, 84),
        UiColor::rgb(188, 172, 84),
        UiColor::rgb(140, 188, 84),
        UiColor::rgb(84, 188, 96),
        UiColor::rgb(84, 188, 150),
        UiColor::rgb(84, 178, 188),
        UiColor::rgb(84, 136, 188),
        UiColor::rgb(96, 96, 188),
        UiColor::rgb(140, 84, 188),
        UiColor::rgb(188, 84, 168),
        UiColor::rgb(188, 84, 116),
        UiColor::rgb(150, 150, 160),
        UiColor::rgb(110, 124, 84),
        UiColor::rgb(96, 110, 140),
        UiColor::rgb(176, 148, 96),
    ];
    let mut hash: u32 = 0x811c_9dc5;
    for &b in id.as_bytes() {
        hash = (hash ^ u32::from(b)).wrapping_mul(0x0100_0193);
    }
    RAMP[(hash >> 16) as usize & 15]
}

/// Alpha of the identity tint the atlas-less software rasterizer lays over a
/// sprite command's panel face: strong enough that two sprite keys never
/// rasterize to the same bytes, weak enough that the chrome still reads as a
/// panel instead of a colour block.
const SPRITE_FALLBACK_TINT_ALPHA: u8 = 72;

/// One vertex of the baked UI mesh: pixel-space `position`, normalized
/// `uv` into [`font_atlas_rgba`], and straight-alpha `color`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UiVertex {
    pub position: [f32; 2],
    pub uv: [f32; 2],
    pub color: [f32; 4],
}

/// Triangle soup ready for a Vulkan/WGSL pipeline: `vertices` +
/// `indices` (two triangles per quad, clockwise TL→BL→BR / TL→BR→TR).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UiMesh {
    pub vertices: Vec<UiVertex>,
    pub indices: Vec<u32>,
}

/// WGSL source of the companion shader [`tessellate_draw_list`] output is
/// built for. Bindings: `group(0)` `0` = uniforms (screen size in pixels),
/// `1` = the font atlas texture, `2` = a nearest-neighbor sampler,
/// `3` = the [`ItemIconAtlas`] texture, `4` = its sampler. Vertex inputs
/// match [`UiVertex`] field order. An icon quad marks its uv by biasing
/// `u` into `[-2.0, -1.0]` — impossible for real font-atlas uvs — so the
/// fragment stage samples the second texture instead. Alpha-blended over
/// whatever is underneath; embedders enable standard src-over blending
/// on the color target.
pub const UI_QUAD_WGSL: &str = r#"
struct UiUniforms {
    screen_size : vec2<f32>,
    pad0        : vec2<f32>,
};
@group(0) @binding(0) var<uniform> u : UiUniforms;
@group(0) @binding(1) var atlas_tex : texture_2d<f32>;
@group(0) @binding(2) var atlas_smp : sampler;
@group(0) @binding(3) var icon_tex : texture_2d<f32>;
@group(0) @binding(4) var icon_smp : sampler;

struct VsIn {
    @location(0) position : vec2<f32>,
    @location(1) uv       : vec2<f32>,
    @location(2) color    : vec4<f32>,
};
@group(0) @binding(5) var sprite_tex : texture_2d<f32>;

struct VsOut {
    @builtin(position) clip : vec4<f32>,
    @location(0) uv         : vec2<f32>,
    @location(1) color      : vec4<f32>,
};

@vertex
fn vs_main(in : VsIn) -> VsOut {
    var out : VsOut;
    let ndc = vec2<f32>(
        in.position.x / u.screen_size.x * 2.0 - 1.0,
        1.0 - in.position.y / u.screen_size.y * 2.0,
    );
    out.clip  = vec4<f32>(ndc, 0.0, 1.0);
    out.uv    = in.uv;
    out.color = in.color;
    return out;
}

@fragment
fn fs_main(in : VsOut) -> @location(0) vec4<f32> {
    // GUI-sprite quads carry u = sprite_u - 4.0 and item-icon quads
    // carry u = icon_u - 2.0 (see sprite_quad/icon_quad); font/fill
    // quads always keep u >= 0.
    if (in.uv.x < -3.0) {
        let texel = textureSample(sprite_tex, icon_smp, vec2<f32>(in.uv.x + 4.0, in.uv.y));
        return in.color * texel;
    }
    if (in.uv.x < -1.0) {
        let texel = textureSample(icon_tex, icon_smp, vec2<f32>(in.uv.x + 2.0, in.uv.y));
        return in.color * texel;
    }
    let texel = textureSample(atlas_tex, atlas_smp, in.uv);
    return in.color * texel;
}
"#;

/// Clip an axis-aligned quad to `clip`, linearly rescaling its UV rect so
/// the visible fragment samples exactly the same proportional source texels.
fn clip_rect_uv(rect: UiRect, uv: [f32; 4], clip: Option<UiRect>) -> Option<(UiRect, [f32; 4])> {
    let Some(clip) = clip else {
        return Some((rect, uv));
    };
    let clipped = rect.intersection(clip)?;
    if rect.w == 0 || rect.h == 0 {
        return None;
    }
    let (x0, y0, x1, y1) = (
        rect.x as f32,
        rect.y as f32,
        rect.right() as f32,
        rect.bottom() as f32,
    );
    let width = (x1 - x0).max(f32::EPSILON);
    let height = (y1 - y0).max(f32::EPSILON);
    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let cx0 = clipped.x as f32;
    let cy0 = clipped.y as f32;
    let cx1 = clipped.right() as f32;
    let cy1 = clipped.bottom() as f32;
    Some((
        clipped,
        [
            lerp(uv[0], uv[2], (cx0 - x0) / width),
            lerp(uv[1], uv[3], (cy0 - y0) / height),
            lerp(uv[0], uv[2], (cx1 - x0) / width),
            lerp(uv[1], uv[3], (cy1 - y0) / height),
        ],
    ))
}

/// One axis-aligned quad appended to `(vertices, indices)` — TL, BL,
/// BR, TR vertex order matching the shared index pattern.
fn push_ui_quad(
    vertices: &mut Vec<UiVertex>,
    indices: &mut Vec<u32>,
    rect: UiRect,
    uv: [f32; 4],
    color: UiColor,
) {
    let base = vertices.len() as u32;
    let (l, t) = (rect.x as f32, rect.y as f32);
    let (r, b) = (rect.right() as f32, rect.bottom() as f32);
    let c = color.as_f32();
    vertices.extend_from_slice(&[
        UiVertex {
            position: [l, t],
            uv: [uv[0], uv[1]],
            color: c,
        },
        UiVertex {
            position: [l, b],
            uv: [uv[0], uv[3]],
            color: c,
        },
        UiVertex {
            position: [r, b],
            uv: [uv[2], uv[3]],
            color: c,
        },
        UiVertex {
            position: [r, t],
            uv: [uv[2], uv[1]],
            color: c,
        },
    ]);
    indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

/// [`push_ui_quad`] clipped to an optional scissor rectangle. Fully clipped
/// quads emit no vertices; partially clipped textured quads crop both their
/// geometry and UVs rather than merely shifting or dropping whole primitives.
fn push_ui_quad_clipped(
    vertices: &mut Vec<UiVertex>,
    indices: &mut Vec<u32>,
    rect: UiRect,
    uv: [f32; 4],
    color: UiColor,
    clip: Option<UiRect>,
) {
    let Some((rect, uv)) = clip_rect_uv(rect, uv, clip) else {
        return;
    };
    push_ui_quad(vertices, indices, rect, uv, color);
}

/// A quad sampling the item-icon texture: `u` is biased by `-2.0`
/// into `[-2.0, -1.0]` — the range real font uvs never reach — so
/// `fs_main` switches textures per fragment.
fn push_icon_quad(
    vertices: &mut Vec<UiVertex>,
    indices: &mut Vec<u32>,
    rect: UiRect,
    uv: [f32; 4],
    clip: Option<UiRect>,
) {
    let Some((rect, uv)) = clip_rect_uv(rect, uv, clip) else {
        return;
    };
    push_ui_quad(
        vertices,
        indices,
        rect,
        [uv[0] - 2.0, uv[1], uv[2] - 2.0, uv[3]],
        UiColor::rgb(255, 255, 255),
    );
}

/// A quad sampling the GUI-sprite atlas texture: `u` is biased by
/// `-4.0` into `[-4.0, -3.0]`, disjoint from both the font range and
/// the icon range.
fn push_sprite_quad(
    vertices: &mut Vec<UiVertex>,
    indices: &mut Vec<u32>,
    rect: UiRect,
    uv: [f32; 4],
    color: UiColor,
    clip: Option<UiRect>,
) {
    let Some((rect, uv)) = clip_rect_uv(rect, uv, clip) else {
        return;
    };
    push_ui_quad(
        vertices,
        indices,
        rect,
        [uv[0] - 4.0, uv[1], uv[2] - 4.0, uv[3]],
        color,
    );
}

fn push_ui_border(
    vertices: &mut Vec<UiVertex>,
    indices: &mut Vec<u32>,
    rect: UiRect,
    color: UiColor,
    thickness: u32,
    clip: Option<UiRect>,
) {
    let uv = tile_uv(WHITE_TILE_INDEX);
    let t = thickness.min(rect.w.min(rect.h)) as i32;
    if t <= 0 {
        return;
    }
    push_ui_quad_clipped(
        vertices,
        indices,
        UiRect::new(rect.x, rect.y, rect.w, t as u32),
        uv,
        color,
        clip,
    );
    push_ui_quad_clipped(
        vertices,
        indices,
        UiRect::new(rect.x, rect.bottom() - t, rect.w, t as u32),
        uv,
        color,
        clip,
    );
    let inner_h = rect.h.saturating_sub(2 * t as u32);
    push_ui_quad_clipped(
        vertices,
        indices,
        UiRect::new(rect.x, rect.y + t, t as u32, inner_h),
        uv,
        color,
        clip,
    );
    push_ui_quad_clipped(
        vertices,
        indices,
        UiRect::new(rect.right() - t, rect.y + t, t as u32, inner_h),
        uv,
        color,
        clip,
    );
}

/// Walk the quads `entry` splits into over `rect`: one stretched quad when the
/// sprite has no 9-slice border, otherwise the up-to-nine slice cells.
///
/// `scale` is the GUI scale `rect` was laid out at. Vanilla
/// `GuiGraphics.blitNineSlice` places each slice at `border * poseScale` device
/// pixels — a sprite texel is one *GUI* pixel, not one device pixel — so the
/// destination borders are the source texel borders times `scale`. Keeping the
/// unscaled source span in the UVs (a corner still samples its `n` texels) is
/// what makes the corner crisp rather than stretched: at GUI scale 4 a 3-texel
/// button corner paints 12 device pixels of the same 3 texels.
///
/// When `rect` cannot fit both borders of an axis, the destination border and
/// its source UV cut shrink by the same factor, so a thin rect keeps 1:1 texel
/// sampling (Vanilla squashes the same way through `blitNineSlice`'s clamping)
/// instead of stretching a corner over the whole cell.
///
/// The single owner of sprite UV geometry: the tessellator
/// ([`emit_gui_sprite`]) and the software rasterizer
/// ([`rasterize_draw_list_with_atlas`]) both consume it, so a sprite's corners,
/// stretches and texel spans cannot drift between the GPU and CPU paths.
fn for_each_gui_sprite_quad(
    rect: UiRect,
    entry: &GuiSpriteEntry,
    scale: u32,
    mut emit: impl FnMut(UiRect, [f32; 4]),
) {
    let [l, t, r, b] = [
        rect.x as f32,
        rect.y as f32,
        rect.right() as f32,
        rect.bottom() as f32,
    ];
    let (w, h) = (r - l, b - t);
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let border = entry.nine_slice_border;
    if border == [0; 4] {
        emit(
            rect,
            [
                entry.uv_min[0],
                entry.uv_min[1],
                entry.uv_max[0],
                entry.uv_max[1],
            ],
        );
        return;
    }
    let s = scale.max(1);
    let src_w = entry.width.max(1) as f32;
    let src_h = entry.height.max(1) as f32;
    let du = entry.uv_max[0] - entry.uv_min[0];
    let dv = entry.uv_max[1] - entry.uv_min[1];
    // Source borders stay in source texels; the destination borders are the
    // same span at one texel per GUI pixel.
    let bl_src = border[0];
    let bt_src = border[1];
    let br_src = border[2];
    let bb_src = border[3];
    let bl_dst = bl_src.saturating_mul(s);
    let bt_dst = bt_src.saturating_mul(s);
    let br_dst = br_src.saturating_mul(s);
    let bb_dst = bb_src.saturating_mul(s);
    let fit_x = if bl_dst.saturating_add(br_dst) > 0 {
        (w / bl_dst.saturating_add(br_dst) as f32).min(1.0)
    } else {
        1.0
    };
    let fit_y = if bt_dst.saturating_add(bb_dst) > 0 {
        (h / bt_dst.saturating_add(bb_dst) as f32).min(1.0)
    } else {
        1.0
    };
    let dl = bl_dst as f32 * fit_x;
    let dr = br_dst as f32 * fit_x;
    let dt = bt_dst as f32 * fit_y;
    let db = bb_dst as f32 * fit_y;
    // The UV cut follows the clamped destination so a corner never squashes:
    // `n * fit` source texels still map to `n * scale * fit` device pixels.
    let cut_x = |src: u32| du * (src as f32 * fit_x / src_w);
    let cut_y = |src: u32| dv * (src as f32 * fit_y / src_h);
    let px = [l, l + dl, r - dr, r];
    let py = [t, t + dt, b - db, b];
    let pu = [
        entry.uv_min[0],
        entry.uv_min[0] + cut_x(bl_src),
        entry.uv_max[0] - cut_x(br_src),
        entry.uv_max[0],
    ];
    let pv = [
        entry.uv_min[1],
        entry.uv_min[1] + cut_y(bt_src),
        entry.uv_max[1] - cut_y(bb_src),
        entry.uv_max[1],
    ];
    for row in 0..3 {
        let (qy, qh) = (py[row], py[row + 1] - py[row]);
        if qh <= 0.0 {
            continue;
        }
        for col in 0..3 {
            let (qx, qw) = (px[col], px[col + 1] - px[col]);
            if qw <= 0.0 {
                continue;
            }
            emit(
                UiRect::new(qx as i32, qy as i32, qw as u32, qh as u32),
                [pu[col], pv[row], pu[col + 1], pv[row + 1]],
            );
        }
    }
}

/// Emit `entry`'s sprite into `rect`, splitting into up to nine quads when
/// `entry.nine_slice_border` is nonzero. The same 9-slice math the software
/// rasterizer performs ([`for_each_gui_sprite_quad`]), emitted straight into
/// the retained buffers — zero allocation.
fn emit_gui_sprite(
    vertices: &mut Vec<UiVertex>,
    indices: &mut Vec<u32>,
    rect: UiRect,
    entry: &GuiSpriteEntry,
    scale: u32,
    clip: Option<UiRect>,
) {
    for_each_gui_sprite_quad(rect, entry, scale, |quad, uv| {
        push_sprite_quad(
            vertices,
            indices,
            quad,
            uv,
            UiColor::rgb(255, 255, 255),
            clip,
        );
    });
}

/// Bake a draw list into an indexed triangle mesh for the GPU path.
/// Positions stay in pixel space; [`UI_QUAD_WGSL`] maps them to NDC with
/// the `screen_size` uniform (`width`, `height` here are only used for the
/// embedder's convenience — the mesh itself is resolution-independent).
/// [`UiCommand::ItemIcon`] paints its swatch+monogram fallback; hosts
/// with a JAR-built [`ItemIconAtlas`] call
/// [`tessellate_draw_list_icons`] for real item sprites.
pub fn tessellate_draw_list(width: u32, height: u32, list: &UiDrawList) -> UiMesh {
    let mut mesh = UiMesh::default();
    tessellate_draw_list_into(list, width, height, &mut mesh.vertices, &mut mesh.indices);
    mesh
}

/// [`tessellate_draw_list`] filling caller-owned buffers: `vertices`
/// and `indices` are `.clear()`ed and repopulated, so a host that keeps
/// them warm performs **zero heap allocations** on steady-state
/// rebuilds — the retained-cache fast path.
pub fn tessellate_draw_list_into(
    list: &UiDrawList,
    viewport_w: u32,
    viewport_h: u32,
    vertices: &mut Vec<UiVertex>,
    indices: &mut Vec<u32>,
) {
    tessellate_draw_list_full_into(
        list,
        viewport_w,
        viewport_h,
        &ItemIconAtlas::default(),
        &GuiSpriteAtlas::default(),
        vertices,
        indices,
    );
}

/// [`tessellate_draw_list`] with an [`ItemIconAtlas`]: `ItemIcon`
/// commands whose id resolved a sprite emit a quad sampling the icon
/// texture (`uv.x = icon_u - 2.0` sentinel the WGSL branches on);
/// unknown ids keep the deterministic swatch + monogram fallback.
pub fn tessellate_draw_list_icons(
    width: u32,
    height: u32,
    list: &UiDrawList,
    icons: &ItemIconAtlas,
) -> UiMesh {
    let mut mesh = UiMesh::default();
    tessellate_draw_list_icons_into(
        list,
        width,
        height,
        icons,
        &mut mesh.vertices,
        &mut mesh.indices,
    );
    mesh
}

/// [`tessellate_draw_list_icons`] filling caller-owned buffers (see
/// [`tessellate_draw_list_into`]).
pub fn tessellate_draw_list_icons_into(
    list: &UiDrawList,
    viewport_w: u32,
    viewport_h: u32,
    icons: &ItemIconAtlas,
    vertices: &mut Vec<UiVertex>,
    indices: &mut Vec<u32>,
) {
    tessellate_draw_list_full_into(
        list,
        viewport_w,
        viewport_h,
        icons,
        &GuiSpriteAtlas::default(),
        vertices,
        indices,
    );
}

/// The full-atlas [`tessellate_draw_list`]: `ItemIcon` resolves against
/// `icons`, `Sprite` against `sprites` (a missing sprite entry emits
/// nothing — the widget kit guards before queueing it), everything else
/// matches the atlas-free path.
pub fn tessellate_draw_list_full(
    width: u32,
    height: u32,
    list: &UiDrawList,
    icons: &ItemIconAtlas,
    sprites: &GuiSpriteAtlas,
) -> UiMesh {
    let mut mesh = UiMesh::default();
    tessellate_draw_list_full_into(
        list,
        width,
        height,
        icons,
        sprites,
        &mut mesh.vertices,
        &mut mesh.indices,
    );
    mesh
}

/// The box one band paints: the atlas `uv` rect, the destination rect in device
/// px, the ink and whether the span shears it.
struct GlyphBand {
    uv: [f32; 4],
    rect: UiRect,
    color: UiColor,
    italic: bool,
}

/// One atlas glyph quad, sheared for an italic span.
///
/// Vanilla shears the glyph quad's **four vertices** (`BakedGlyph.render`,
/// `flh.a(boolean,…)` offsets 32–243: `1.0 − 0.25·up` on the top edge,
/// `1.0 − 0.25·down` on the bottom), so a straight-through textured quad cannot
/// express it. This splits the box into one quad per source row — each carrying
/// its own [`italic_shift`] and its own v band — and collapses back to the
/// single quad the moment the span is not italic, so an upright glyph is still
/// exactly one quad.
fn push_glyph_band(
    vertices: &mut Vec<UiVertex>,
    indices: &mut Vec<u32>,
    clip: Option<UiRect>,
    glyph: GlyphBand,
    scale: u32,
) {
    let GlyphBand {
        uv,
        rect,
        color,
        italic,
    } = glyph;
    let scale = scale.max(1);
    if !italic {
        push_ui_quad_clipped(vertices, indices, rect, uv, color, clip);
        return;
    }
    let rows = (rect.h / scale).max(1);
    for row in 0..rows {
        let mut band = uv;
        band[1] = uv[1] + (uv[3] - uv[1]) * row as f32 / rows as f32;
        band[3] = uv[1] + (uv[3] - uv[1]) * (row + 1) as f32 / rows as f32;
        push_ui_quad_clipped(
            vertices,
            indices,
            UiRect::new(
                rect.x + italic_shift(true, (row * scale) as i32, scale),
                rect.y + (row * scale) as i32,
                rect.w,
                scale,
            ),
            band,
            color,
            clip,
        );
    }
}

/// Tessellate one [`UiCommand::Text`] — the quad twin of [`Frame::text`], and
/// the single place the GPU path turns a styled run into geometry.
///
/// Vanilla order, preserved here:
///
/// 1. `Font.drawInternal` (`fhx.b` offsets 29–84) renders the whole string in
///    the drop-shadow pose first, then the glyphs; the displacement itself is
///    per glyph (`GlyphInfo.getShadowOffset()`, `0.5` for unihex) and is added
///    inside the loop.
/// 2. Each glyph paints through its [`GlyphSource`] branch: a baked `bitmap`
///    cell, the `ascii.png` face, a cropped Unifont glyph, the built-in
///    clean-room tiles, or Vanilla's `MissingGlyph` `5 × 8` face.
/// 3. A bold glyph paints a second time at `x + getBoldOffset()` (`fhx.a`
///    offsets 23–50), and the pen grows by [`bold_step`].
/// 4. `underline` / `strikethrough` queue `BakedGlyph.Effect` quads that
///    `fhx$b.a(int,float)` flushes when the batch closes, so the rules paint
///    above every glyph of the pass rather than interleaved.
#[allow(clippy::too_many_arguments)]
fn tessellate_styled_text(
    vertices: &mut Vec<UiVertex>,
    indices: &mut Vec<u32>,
    clip: Option<UiRect>,
    white: [f32; 4],
    x: i32,
    y: i32,
    scale: u32,
    color: UiColor,
    text: &str,
    shadow: bool,
) {
    let cell = GLYPH_SIZE * scale;
    let line = line_height() * scale;
    let passes = [(true, text_shadow_color(color)), (false, color)];
    // One rule buffer for both passes: Vanilla queues a pass's
    // `BakedGlyph.Effect` quads and flushes them after that pass's glyphs, so
    // the scratch is emptied per pass instead of reallocated per pass.
    let mut rules: Vec<UiRect> = Vec::new();
    for (shadowing, ink) in passes.into_iter().skip(usize::from(!shadow)) {
        let (mut cx, mut cy) = (x, y);
        let mut ordinal = 0usize;
        rules.clear();
        for (_, ch, style) in styled_chars(text) {
            if ch == '\n' {
                cx = x;
                cy += line as i32;
                ordinal = 0;
                continue;
            }
            // `fhx$b.accept` offsets 28–57: an obfuscated codepoint paints an
            // equal-advance substitute; `' '` is exempt.
            let drawn = if style.obfuscated && ch != ' ' {
                obfuscated_glyph(ch, ordinal)
            } else {
                ch
            };
            ordinal += 1;
            // Resolve the sheet cell and the `ascii.png` face once: the branch
            // that paints this glyph reads the same lookups, and re-probing the
            // process-wide installs per arm would take their locks twice for
            // one codepoint.
            let baked = sheet_cell(drawn);
            let ascii = if baked.is_none() {
                ascii_glyph(drawn)
            } else {
                None
            };
            let source = glyph_source_with(drawn, baked.is_some(), ascii.is_some());
            let jump = if shadowing {
                shadow_shift(source, scale)
            } else {
                0
            };
            let (gx, gy) = (cx + jump, cy + jump);
            let advance = styled_advance_from(drawn, style, source, scale);
            let bold = if style.bold {
                (bold_offset_of(source) * scale as f32).round() as i32
            } else {
                0
            };
            // `fhx.a` offsets 23–50: a bold glyph is drawn a second time at
            // `x + getBoldOffset()`, same y.
            let offsets = [0, bold];
            let draws: &[i32] = if bold > 0 { &offsets } else { &offsets[..1] };
            for &bdx in draws {
                match source {
                    // A `bitmap` provider won this codepoint: the provider's
                    // own cell, box top at `7 - ascent` (a 9×12 accented cell
                    // hangs 3 px below the baseline).
                    GlyphSource::Baked => {
                        if let Some(sheet) = baked {
                            if sheet.box_w > 0 && sheet.box_h > 0 {
                                push_glyph_band(
                                    vertices,
                                    indices,
                                    clip,
                                    GlyphBand {
                                        uv: sheet.uv,
                                        rect: UiRect::new(
                                            gx + bdx,
                                            gy + sheet.up * scale as i32,
                                            sheet.box_w * scale,
                                            sheet.box_h * scale,
                                        ),
                                        color: ink,
                                        italic: style.italic,
                                    },
                                    scale,
                                );
                            }
                        }
                    }
                    GlyphSource::Ascii => {
                        if let Some(glyph) = ascii.as_ref() {
                            if glyph.width > 0 && drawn != ' ' {
                                if glyph.external {
                                    // External faces own no baked atlas tile.
                                    for (col, row) in glyph.pixels() {
                                        let dy = (row * scale) as i32;
                                        push_ui_quad_clipped(
                                            vertices,
                                            indices,
                                            UiRect::new(
                                                gx + bdx
                                                    + (col * scale) as i32
                                                    + italic_shift(
                                                        style.italic,
                                                        dy,
                                                        scale,
                                                    ),
                                                gy + dy,
                                                scale,
                                                scale,
                                            ),
                                            white,
                                            ink,
                                            clip,
                                        );
                                    }
                                } else {
                                    push_glyph_band(
                                        vertices,
                                        indices,
                                        clip,
                                        GlyphBand {
                                            uv: tile_uv_cropped(
                                                glyph_index(drawn),
                                                glyph.left,
                                                glyph.width,
                                            ),
                                            rect: UiRect::new(
                                                gx + bdx + (glyph.bearing * scale) as i32,
                                                gy,
                                                glyph.width * scale,
                                                cell,
                                            ),
                                            color: ink,
                                            italic: style.italic,
                                        },
                                        scale,
                                    );
                                }
                            }
                        }
                    }
                    // A `unihex` glyph paints inside the provider's cropped
                    // ink box — `span / 2` px wide (8 for a 16-px CJK
                    // ideograph), 8 px tall, ink flush at the pen — and the pen
                    // moves `span / 2 + 1`, leaving Vanilla's 1-px gutter.
                    GlyphSource::Unifont => {
                        if let Some(g) = crate::font_cjk::external_unifont_glyph(drawn) {
                            let dw = (g.box_w() * scale as f32).round().max(1.0) as u32;
                            let dh = cell.max(1);
                            for dy in 0..dh {
                                let shear = italic_shift(style.italic, dy as i32, scale);
                                for dx in 0..dw {
                                    if scaled_unifont_lit(&g, dx, dy, dw, dh) {
                                        push_ui_quad_clipped(
                                            vertices,
                                            indices,
                                            UiRect::new(
                                                gx + bdx + dx as i32 + shear,
                                                gy + dy as i32,
                                                1,
                                                1,
                                            ),
                                            white,
                                            ink,
                                            clip,
                                        );
                                    }
                                }
                            }
                        }
                    }
                    // The built-in clean-room art: the extended table's own
                    // tiles, and — only on a host with no font data — the
                    // width-class fallback box.
                    GlyphSource::Builtin => {
                        let wide = glyph_cells(drawn) >= 2;
                        let adv = glyph_advance(drawn) * scale;
                        let base = glyph_index(drawn);
                        if wide {
                            // The 16 source columns squeeze into the advance:
                            // each 8-px tile paints into half of it.
                            let half = adv / 2;
                            push_glyph_band(
                                vertices,
                                indices,
                                clip,
                                GlyphBand {
                                    uv: tile_uv(base),
                                    rect: UiRect::new(gx + bdx, gy, half.max(1), cell),
                                    color: ink,
                                    italic: style.italic,
                                },
                                scale,
                            );
                            push_glyph_band(
                                vertices,
                                indices,
                                clip,
                                GlyphBand {
                                    uv: tile_uv(base + 1),
                                    rect: UiRect::new(gx + bdx + half as i32, gy, adv - half, cell),
                                    color: ink,
                                    italic: style.italic,
                                },
                                scale,
                            );
                        } else {
                            push_glyph_band(
                                vertices,
                                indices,
                                clip,
                                GlyphBand {
                                    uv: tile_uv(base),
                                    rect: UiRect::new(gx + bdx, gy, cell, cell),
                                    color: ink,
                                    italic: style.italic,
                                },
                                scale,
                            );
                        }
                    }
                    // Vanilla `MissingGlyph` (`flj.d()`): the solid 5 × 8 face
                    // and its `width + 1` advance, taken from the `font_cjk`
                    // rows so the box is the bytecode's own bitmap.
                    GlyphSource::Missing => {
                        let face = crate::font_cjk::MISSING_GLYPH_ROWS;
                        for (row, &bits) in face.iter().enumerate() {
                            let dy = (row as u32 * scale) as i32;
                            let shear = italic_shift(style.italic, dy, scale);
                            for col in 0..crate::font_cjk::MISSING_GLYPH_WIDTH {
                                if bits & (0x80u8 >> col) == 0 {
                                    continue;
                                }
                                push_ui_quad_clipped(
                                    vertices,
                                    indices,
                                    UiRect::new(
                                        gx + bdx + (col * scale) as i32 + shear,
                                        gy + dy,
                                        scale,
                                        scale,
                                    ),
                                    white,
                                    ink,
                                    clip,
                                );
                            }
                        }
                    }
                }
            }
            for edge in style.rules() {
                rules.push(UiRect::new(
                    gx - scale as i32,
                    gy + rule_top(edge, scale),
                    (advance + scale as i32).max(0) as u32,
                    scale,
                ));
            }
            cx += advance;
        }
        for &rule in &rules {
            push_ui_quad_clipped(vertices, indices, rule, white, ink, clip);
        }
    }
}

/// [`tessellate_draw_list_full`] filling caller-owned buffers (see
/// [`tessellate_draw_list_into`]).
pub fn tessellate_draw_list_full_into(
    list: &UiDrawList,
    _viewport_w: u32,
    _viewport_h: u32,
    icons: &ItemIconAtlas,
    sprites: &GuiSpriteAtlas,
    vertices: &mut Vec<UiVertex>,
    indices: &mut Vec<u32>,
) {
    vertices.clear();
    indices.clear();
    let white = tile_uv(WHITE_TILE_INDEX);
    for (command_index, cmd) in list.commands.iter().enumerate() {
        let clip = list.command_clip(command_index);
        match cmd {
            UiCommand::FillRect { rect, color } => {
                push_ui_quad_clipped(vertices, indices, *rect, white, *color, clip);
            }
            UiCommand::BorderRect {
                rect,
                color,
                thickness,
            } => {
                push_ui_border(vertices, indices, *rect, *color, *thickness, clip);
            }
            UiCommand::Text {
                x: base_x,
                y: base_y,
                scale,
                color: base_color,
                text,
                shadow,
            } => {
                tessellate_styled_text(
                    vertices,
                    indices,
                    clip,
                    white,
                    *base_x,
                    *base_y,
                    *scale,
                    *base_color,
                    text,
                    *shadow,
                );
            }
            UiCommand::ProgressBar {
                rect,
                fraction,
                fill,
                back,
                border,
            } => {
                push_ui_border(vertices, indices, *rect, *border, 1, clip);
                let inner = inset(*rect, 1);
                push_ui_quad_clipped(vertices, indices, inner, white, *back, clip);
                let fw = (inner.w as f32 * fraction.clamp(0.0, 1.0)) as u32;
                if fw > 0 {
                    push_ui_quad_clipped(
                        vertices,
                        indices,
                        UiRect::new(inner.x, inner.y, fw, inner.h),
                        white,
                        *fill,
                        clip,
                    );
                }
            }
            UiCommand::ItemIcon { rect, item_id } => {
                if let Some((uv, tint)) = decode_gui_uv(item_id) {
                    push_sprite_quad(vertices, indices, *rect, uv, tint, clip);
                } else if let Some(uv) = icons.uv(item_id) {
                    push_icon_quad(vertices, indices, *rect, uv, clip);
                } else {
                    icon_fallback_quads(vertices, indices, *rect, item_id, clip);
                }
            }
            UiCommand::Sprite {
                rect,
                sprite,
                scale,
            } => {
                if let Some(entry) = sprites.entry(*sprite) {
                    emit_gui_sprite(vertices, indices, *rect, entry, *scale, clip);
                }
            }
        }
    }
}

fn decode_gui_uv(item_id: &str) -> Option<([f32; 4], UiColor)> {
    let mut parts = item_id.strip_prefix("@gui_uv:")?.split(':');
    let mut values = [0.0; 4];
    for value in &mut values {
        *value = f32::from_bits(u32::from_str_radix(parts.next()?, 16).ok()?);
        if !value.is_finite() || !(0.0..=1.0).contains(value) {
            return None;
        }
    }
    let tint = match parts.next() {
        None => UiColor::rgb(255, 255, 255),
        Some(hex) if hex.len() == 8 => {
            let rgba = u32::from_str_radix(hex, 16).ok()?.to_be_bytes();
            UiColor::rgba(rgba[0], rgba[1], rgba[2], rgba[3])
        }
        Some(_) => return None,
    };
    if parts.next().is_some() || values[0] >= values[2] || values[1] >= values[3] {
        return None;
    }
    Some((values, tint))
}

/// Swatch + monogram fallback quads for an unmapped `ItemIcon` — the
/// same look the software rasterizer produces so both paths agree.
fn icon_fallback_quads(
    vertices: &mut Vec<UiVertex>,
    indices: &mut Vec<u32>,
    rect: UiRect,
    item_id: &str,
    clip: Option<UiRect>,
) {
    let (color, letter) = icon_fallback(item_id);
    push_ui_quad_clipped(
        vertices,
        indices,
        rect,
        tile_uv(WHITE_TILE_INDEX),
        color,
        clip,
    );
    if letter != ' ' {
        let scale = (rect.w.min(rect.h) / GLYPH_SIZE).max(1);
        let cell = GLYPH_SIZE * scale;
        let cx = rect.x + ((rect.w as i32 - cell as i32) / 2).max(0);
        let cy = rect.y + ((rect.h as i32 - cell as i32) / 2).max(0);
        push_ui_quad_clipped(
            vertices,
            indices,
            UiRect::new(cx, cy, cell, cell),
            tile_uv(glyph_index(letter)),
            UiColor::rgb(30, 30, 34),
            clip,
        );
    }
}

/// `rect` shrunk by `m` px on every side (clamped to empty).
const fn inset(rect: UiRect, m: i32) -> UiRect {
    let w = if rect.w as i32 > 2 * m {
        rect.w as i32 - 2 * m
    } else {
        0
    } as u32;
    let h = if rect.h as i32 > 2 * m {
        rect.h as i32 - 2 * m
    } else {
        0
    } as u32;
    UiRect::new(rect.x + m, rect.y + m, w, h)
}

// ---------------------------------------------------------------------------
// Software RGBA rasterizer
// ---------------------------------------------------------------------------

/// Src-over blend of `color` onto the 4-byte pixel at `dst`.
fn blend_px(dst: &mut [u8], color: UiColor) {
    let sa = u32::from(color.a);
    if sa == 0 {
        return;
    }
    if sa == 255 {
        dst.copy_from_slice(&[color.r, color.g, color.b, 255]);
        return;
    }
    let inv = 255 - sa;
    dst[0] = ((u32::from(color.r) * sa + u32::from(dst[0]) * inv + 127) / 255) as u8;
    dst[1] = ((u32::from(color.g) * sa + u32::from(dst[1]) * inv + 127) / 255) as u8;
    dst[2] = ((u32::from(color.b) * sa + u32::from(dst[2]) * inv + 127) / 255) as u8;
    dst[3] = (sa + u32::from(dst[3]) * inv / 255) as u8;
}

/// Packed texels the software rasterizer samples for sprite commands.
#[derive(Clone, Copy)]
struct SpritePixels<'a> {
    width: u32,
    height: u32,
    rgba: &'a [u8],
}

impl<'a> SpritePixels<'a> {
    fn of(atlas: &'a GuiSpriteAtlas) -> Self {
        Self {
            width: atlas.width,
            height: atlas.height,
            rgba: &atlas.rgba,
        }
    }

    /// `true` when the packed buffer can answer every texel of the declared
    /// `width`×`height` grid — a header/buffer mismatch is a broken atlas, and
    /// the caller keeps its visible fallback for it rather than painting
    /// nothing.
    fn is_valid(self) -> bool {
        self.width > 0
            && self.height > 0
            && self.rgba.len() >= self.width as usize * self.height as usize * 4
    }

    /// Nearest-neighbour texel at normalized `(u, v)`.
    ///
    /// The GPU path binds the same sprite atlas with nearest filtering, so the
    /// software fallback reads exactly the texel the shader would instead of
    /// inventing a blended average.
    fn texel(self, u: f32, v: f32) -> [u8; 4] {
        if self.width == 0 || self.height == 0 {
            return [0, 0, 0, 0];
        }
        let stride = self.width as usize * 4;
        if self.rgba.len() < stride * self.height as usize {
            return [0, 0, 0, 0];
        }
        let x = ((u * self.width as f32) as i64).clamp(0, self.width as i64 - 1) as usize;
        let y = ((v * self.height as f32) as i64).clamp(0, self.height as i64 - 1) as usize;
        let o = y * stride + x * 4;
        [
            self.rgba[o],
            self.rgba[o + 1],
            self.rgba[o + 2],
            self.rgba[o + 3],
        ]
    }
}

/// `color * texel` for a sprite quad, matching the UI shader's fragment
/// product (`in.color * texel`) in integer arithmetic.
fn tint_texel(texel: [u8; 4], tint: UiColor) -> UiColor {
    let mul = |c: u8, t: u8| ((u32::from(c) * u32::from(t) + 127) / 255) as u8;
    UiColor::rgba(
        mul(texel[0], tint.r),
        mul(texel[1], tint.g),
        mul(texel[2], tint.b),
        mul(texel[3], tint.a),
    )
}

struct Frame<'a> {
    w: i32,
    h: i32,
    px: &'a mut [u8],
    clip: Option<UiRect>,
    /// Packed GUI-sprite atlas the sprite commands sample; `None` keeps the
    /// atlas-less panel swatch.
    atlas: Option<&'a GuiSpriteAtlas>,
}

impl Frame<'_> {
    /// Fill one texel-mapped sprite quad: `rect` × `uv`, tinted and blended in
    /// command order. `clip_rect_uv` first crops the quad and rescales its UVs
    /// exactly like the tessellator's `push_sprite_quad`, so a scissored sprite
    /// still samples the same source pixels the GPU would.
    fn sprite_quad(&mut self, pixels: SpritePixels<'_>, rect: UiRect, uv: [f32; 4], tint: UiColor) {
        let Some((rect, uv)) = clip_rect_uv(rect, uv, self.clip) else {
            return;
        };
        let x0 = rect.x.max(0);
        let y0 = rect.y.max(0);
        let x1 = rect.right().min(self.w);
        let y1 = rect.bottom().min(self.h);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let dw = rect.w.max(1) as f32;
        let dh = rect.h.max(1) as f32;
        for y in y0..y1 {
            let v = uv[1] + (uv[3] - uv[1]) * ((y - rect.y) as f32 + 0.5) / dh;
            for x in x0..x1 {
                let u = uv[0] + (uv[2] - uv[0]) * ((x - rect.x) as f32 + 0.5) / dw;
                let color = tint_texel(pixels.texel(u, v), tint);
                if color.a == 0 {
                    continue;
                }
                let o = ((y * self.w + x) * 4) as usize;
                blend_px(&mut self.px[o..o + 4], color);
            }
        }
    }

    /// Paint one atlas-backed GUI sprite, nine-slice aware — the software twin
    /// of [`emit_gui_sprite`], with the same `scale`-sized destination borders.
    /// An atlas that cannot answer for `id` keeps the panel swatch instead of
    /// painting nothing.
    fn gui_sprite(&mut self, rect: UiRect, entry: GuiSpriteEntry, scale: u32, id: &str) {
        let pixels = self.atlas.map(SpritePixels::of).filter(|p| p.is_valid());
        let Some(pixels) = pixels else {
            self.sprite_fallback(rect, id);
            return;
        };
        for_each_gui_sprite_quad(rect, &entry, scale, |quad, uv| {
            self.sprite_quad(pixels, quad, uv, UiColor::rgb(255, 255, 255));
        });
    }

    /// Atlas-less paint for a sprite command: the panel face tinted with the
    /// command's own identity colour, so two sprite keys never rasterize to the
    /// same bytes and a sprite never disappears into a plain chrome fill.
    fn sprite_fallback(&mut self, rect: UiRect, id: &str) {
        self.fill(rect, palette::PANEL);
        self.fill(
            rect,
            fallback_swatch(id).with_alpha(SPRITE_FALLBACK_TINT_ALPHA),
        );
    }

    /// Software swatch + monogram for an `ItemIcon` with no atlas pixels —
    /// mirrors `icon_fallback_quads` on the GPU path.
    fn icon_fallback(&mut self, rect: UiRect, item_id: &str) {
        let (color, letter) = icon_fallback(item_id);
        self.fill(rect, color);
        if letter != ' ' {
            let scale = (rect.w.min(rect.h) / GLYPH_SIZE).max(1);
            let cell = (GLYPH_SIZE * scale) as i32;
            let cx = rect.x + ((rect.w as i32 - cell) / 2).max(0);
            let cy = rect.y + ((rect.h as i32 - cell) / 2).max(0);
            self.text(
                cx,
                cy,
                scale,
                UiColor::rgb(30, 30, 34),
                &letter.to_string(),
                false,
            );
        }
    }

    fn fill(&mut self, rect: UiRect, color: UiColor) {
        if color.a == 0 {
            return;
        }
        let rect = match self.clip {
            Some(clip) => {
                let Some(rect) = rect.intersection(clip) else {
                    return;
                };
                rect
            }
            None => rect,
        };
        let x0 = rect.x.max(0);
        let y0 = rect.y.max(0);
        let x1 = rect.right().min(self.w);
        let y1 = rect.bottom().min(self.h);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        for y in y0..y1 {
            for x in x0..x1 {
                let o = ((y * self.w + x) * 4) as usize;
                blend_px(&mut self.px[o..o + 4], color);
            }
        }
    }

    fn border(&mut self, rect: UiRect, color: UiColor, thickness: u32) {
        let t = thickness.min(rect.w.min(rect.h));
        if t == 0 {
            return;
        }
        self.fill(UiRect::new(rect.x, rect.y, rect.w, t), color);
        self.fill(
            UiRect::new(rect.x, rect.bottom() - t as i32, rect.w, t),
            color,
        );
        let inner_h = rect.h.saturating_sub(2 * t);
        self.fill(UiRect::new(rect.x, rect.y + t as i32, t, inner_h), color);
        self.fill(
            UiRect::new(rect.right() - t as i32, rect.y + t as i32, t, inner_h),
            color,
        );
    }

    /// One glyph pixel quad, `scale`×`scale` device px.
    fn glyph_dot(&mut self, x: i32, y: i32, scale: u32, color: UiColor) {
        self.fill(UiRect::new(x, y, scale, scale), color);
    }

    /// Paint one glyph through its resolved [`GlyphSource`] at the pen `origin`
    /// — the software twin of the per-source arms in
    /// [`tessellate_styled_text`], reading the same [`GlyphSource`] so the two
    /// painters cannot paint different art for the same codepoint.
    fn glyph(
        &mut self,
        ch: char,
        source: GlyphSource,
        style: TextStyle,
        origin: (i32, i32),
        scale: u32,
        color: UiColor,
    ) {
        let (x, y) = origin;
        match source {
            GlyphSource::Baked => {
                if let (Some(baked), Some(cell)) = (
                    sheet_cell(ch),
                    crate::font_cjk::external_provider_cell(ch),
                ) {
                    for dy in 0..baked.box_h {
                        let shear = italic_shift(style.italic, (dy * scale) as i32, scale);
                        for dx in 0..baked.box_w {
                            let (sx, sy) = cell.source_pixel(dx, dy);
                            if !cell.lit(sx, sy) {
                                continue;
                            }
                            self.glyph_dot(
                                x + (dx * scale) as i32 + shear,
                                y + (baked.up + dy as i32) * scale as i32,
                                scale,
                                color,
                            );
                        }
                    }
                }
            }
            GlyphSource::Ascii => {
                if let Some(glyph) = ascii_glyph(ch) {
                    if ch != ' ' {
                        for (col, row) in glyph.pixels() {
                            let dy = (row * scale) as i32;
                            self.glyph_dot(
                                x + (col * scale) as i32 + italic_shift(style.italic, dy, scale),
                                y + dy,
                                scale,
                                color,
                            );
                        }
                    }
                }
            }
            // The cropped `unihex` box: `span / 2` px wide, 8 px tall, ink
            // flush at the pen — so a CJK glyph advances 9 px while painting 8.
            GlyphSource::Unifont => {
                if let Some(g) = crate::font_cjk::external_unifont_glyph(ch) {
                    let dw = (g.box_w() * scale as f32).round().max(1.0) as u32;
                    let dh = GLYPH_SIZE * scale;
                    for dy in 0..dh {
                        let shear = italic_shift(style.italic, dy as i32, scale);
                        for dx in 0..dw {
                            if scaled_unifont_lit(&g, dx, dy, dw, dh) {
                                self.fill(
                                    UiRect::new(x + dx as i32 + shear, y + dy as i32, 1, 1),
                                    color,
                                );
                            }
                        }
                    }
                }
            }
            GlyphSource::Builtin => {
                let bitmap = glyph_bitmap(ch);
                let wide = bitmap.cells >= 2;
                let advance = glyph_advance(ch) as i32;
                for (tile_idx, tile) in bitmap.tiles.iter().enumerate() {
                    if tile_idx >= bitmap.cells as usize {
                        break;
                    }
                    for (row, bits) in tile.iter().enumerate() {
                        let dy = (row as u32 * scale) as i32;
                        let shear = italic_shift(style.italic, dy, scale);
                        for col in 0..8u32 {
                            if (bits & (0x80 >> col)) == 0 {
                                continue;
                            }
                            let src_x = tile_idx as i32 * 8 + col as i32;
                            // Full-width art squeezes 16 source columns into
                            // the resolved advance: the floor map merges
                            // adjacent source columns so no stroke disappears.
                            let dst_x = if wide { src_x * advance / 16 } else { src_x };
                            self.fill(
                                UiRect::new(x + dst_x * scale as i32 + shear, y + dy, scale, scale),
                                color,
                            );
                        }
                    }
                }
            }
            // Vanilla `MissingGlyph`: the solid 5 × 8 face.
            GlyphSource::Missing => {
                let face = crate::font_cjk::MISSING_GLYPH_ROWS;
                for (row, &bits) in face.iter().enumerate() {
                    let dy = (row as u32 * scale) as i32;
                    let shear = italic_shift(style.italic, dy, scale);
                    for col in 0..crate::font_cjk::MISSING_GLYPH_WIDTH {
                        if bits & (0x80u8 >> col) == 0 {
                            continue;
                        }
                        self.glyph_dot(
                            x + (col * scale) as i32 + shear,
                            y + dy,
                            scale,
                            color,
                        );
                    }
                }
            }
        }
    }

    /// Paint one [`UiCommand::Text`]: the drop-shadow pose first when asked,
    /// then the glyphs, then the pass's underline/strike-through rules — the
    /// same order and the same geometry [`tessellate_styled_text`] emits.
    fn text(&mut self, x: i32, y: i32, scale: u32, color: UiColor, text: &str, shadow: bool) {
        let line = (line_height() * scale) as i32;
        let passes = [(true, text_shadow_color(color)), (false, color)];
        // Shared by both passes: the rule scratch is emptied, not reallocated,
        // so a shadowed run allocates nothing per pass.
        let mut rules: Vec<(i32, i32, u32)> = Vec::new();
        for (shadowing, ink) in passes.into_iter().skip(usize::from(!shadow)) {
            let (mut cx, mut cy) = (x, y);
            let mut ordinal = 0usize;
            rules.clear();
            for (_, ch, style) in styled_chars(text) {
                if ch == '\n' {
                    cx = x;
                    cy += line;
                    ordinal = 0;
                    continue;
                }
                let drawn = if style.obfuscated && ch != ' ' {
                    obfuscated_glyph(ch, ordinal)
                } else {
                    ch
                };
                ordinal += 1;
                let source = glyph_source(drawn);
                let jump = if shadowing {
                    shadow_shift(source, scale)
                } else {
                    0
                };
                let (gx, gy) = (cx + jump, cy + jump);
                let advance = styled_advance_from(drawn, style, source, scale);
                let bold = if style.bold {
                    (bold_offset_of(source) * scale as f32).round() as i32
                } else {
                    0
                };
                let offsets = [0, bold];
                let draws: &[i32] = if bold > 0 { &offsets } else { &offsets[..1] };
                for &bdx in draws {
                    self.glyph(drawn, source, style, (gx + bdx, gy), scale, ink);
                }
                for edge in style.rules() {
                    rules.push((
                        gx - scale as i32,
                        gy + rule_top(edge, scale),
                        (advance + scale as i32).max(0) as u32,
                    ));
                }
                cx += advance;
            }
            for &(rx, ry, rw) in &rules {
                self.fill(UiRect::new(rx, ry, rw, scale), ink);
            }
        }
    }
}

/// Paint `list` into a fresh `width`×`height` RGBA8 buffer (transparent
/// black start, commands applied in order with src-over blending).
///
/// This is the atlas-less fallback: `UiCommand::Sprite` and `@gui_uv`
/// textured quads paint their deterministic identity swatch over the panel
/// face instead of sampling texels. Hosts (and pixel tests) that have the
/// packed [`GuiSpriteAtlas`] call
/// [`rasterize_draw_list_with_atlas`] to rasterize the real sprite pixels.
pub fn rasterize_draw_list(width: u32, height: u32, list: &UiDrawList) -> Vec<u8> {
    rasterize_into(width, height, list, None)
}

/// [`rasterize_draw_list`] resolving sprite commands against `atlas`'s packed
/// RGBA texels: `UiCommand::Sprite` reads its `SpriteId` entry (nine-slice
/// borders honoured) and `@gui_uv` textured quads read their encoded UV
/// rectangle, both with the command's tint applied. Texel lookup is
/// nearest-neighbour, the filtering the GPU path binds, so a pixel assertion
/// about a sprite's UVs, borders or tint is a real assertion about the sprite.
///
/// A sprite the atlas does not carry keeps the atlas-less panel swatch, which
/// is observable by construction rather than silently blank.
pub fn rasterize_draw_list_with_atlas(
    width: u32,
    height: u32,
    list: &UiDrawList,
    atlas: &GuiSpriteAtlas,
) -> Vec<u8> {
    rasterize_into(width, height, list, Some(atlas))
}

fn rasterize_into(
    width: u32,
    height: u32,
    list: &UiDrawList,
    atlas: Option<&GuiSpriteAtlas>,
) -> Vec<u8> {
    let mut px = vec![0u8; width as usize * height as usize * 4];
    {
        let mut frame = Frame {
            w: width as i32,
            h: height as i32,
            px: &mut px,
            clip: None,
            atlas,
        };
        for (command_index, cmd) in list.commands.iter().enumerate() {
            frame.clip = list.command_clip(command_index);
            match cmd {
                UiCommand::FillRect { rect, color } => frame.fill(*rect, *color),
                UiCommand::BorderRect {
                    rect,
                    color,
                    thickness,
                } => frame.border(*rect, *color, *thickness),
                UiCommand::Text {
                    x,
                    y,
                    scale,
                    color,
                    text,
                    shadow,
                } => {
                    // The shadow pose is per glyph (`GlyphInfo.getShadowOffset`),
                    // so it lives inside `Frame::text` — same two-pass order as
                    // the tessellator.
                    frame.text(*x, *y, *scale, *color, text, *shadow);
                }
                UiCommand::ProgressBar {
                    rect,
                    fraction,
                    fill,
                    back,
                    border,
                } => {
                    frame.border(*rect, *border, 1);
                    let inner = inset(*rect, 1);
                    frame.fill(inner, *back);
                    let fw = (inner.w as f32 * fraction.clamp(0.0, 1.0)) as u32;
                    if fw > 0 {
                        frame.fill(UiRect::new(inner.x, inner.y, fw, inner.h), *fill);
                    }
                }
                UiCommand::ItemIcon { rect, item_id } => match decode_gui_uv(item_id) {
                    // A textured quad carries its own atlas UVs; with a usable
                    // atlas in hand this is a real sprite sample.
                    Some((uv, tint)) => {
                        let pixels = atlas.map(SpritePixels::of).filter(|p| p.is_valid());
                        match pixels {
                            Some(pixels) => frame.sprite_quad(pixels, *rect, uv, tint),
                            None => frame.icon_fallback(*rect, item_id),
                        }
                    }
                    // Software path has no item-icon atlas either:
                    // deterministic swatch + monogram, mirroring
                    // `icon_fallback_quads`.
                    None => frame.icon_fallback(*rect, item_id),
                },
                UiCommand::Sprite {
                    rect,
                    sprite,
                    scale,
                } => match atlas.and_then(|carrier| carrier.entry(*sprite).copied()) {
                    Some(entry) => frame.gui_sprite(*rect, entry, *scale, sprite.as_str()),
                    None => frame.sprite_fallback(*rect, sprite.as_str()),
                },
            }
        }
    }
    px
}

// ---------------------------------------------------------------------------
// PNG encoding (RFC 2083, 8-bit RGBA, zlib stored blocks via RFC 1950)
// ---------------------------------------------------------------------------

fn png_chunk(tag: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + data.len());
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(tag);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(tag);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&megu_core::hash::crc32_ieee(&crc_input).to_be_bytes());
    out
}

/// Encode tightly packed RGBA8 pixels as a PNG (color type 6, no
/// interlace). `rgba.len()` must be `width*height*4`; a mismatched buffer
/// yields an empty `Vec` rather than a corrupt file.
pub fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let stride = width as usize * 4;
    if rgba.len() != stride * height as usize {
        return Vec::new();
    }
    let mut raw = Vec::with_capacity((stride + 1) * height as usize);
    for row in rgba.chunks_exact(stride) {
        raw.push(0); // filter type 0: None
        raw.extend_from_slice(row);
    }
    let idat = megu_core::zip_archive::zlib_compress_stored(&raw);

    let mut out = Vec::with_capacity(8 + 25 + 12 + idat.len() + 12);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit, truecolor + alpha
    out.extend_from_slice(&png_chunk(b"IHDR", &ihdr));
    out.extend_from_slice(&png_chunk(b"IDAT", &idat));
    out.extend_from_slice(&png_chunk(b"IEND", &[]));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vanilla_advance_replaces_the_ink_estimate_and_keeps_the_bearing() {
        // The built-in 'i' inks column 2 only, so the estimate is its 1-px ink
        // span plus one pixel of spacing and the ink paints flush at the pen.
        let estimated = ascii_glyph_with('i', None).unwrap();
        assert_eq!((estimated.left, estimated.width), (2, 1));
        assert_eq!(estimated.advance, 2);
        assert_eq!(estimated.bearing, 0);

        // Vanilla's bitmap advance measures ink from the cell origin, so the
        // same glyph advances 4 px — its 2-px leading gutter plus the ink plus
        // one pixel of spacing — with the unstuck ink keeping that 2-px bearing
        // inside the box instead of being trimmed to the pen.
        let metrics = TextMetrics::vanilla().with_advance('i', 4);
        let vanilla = ascii_glyph_with('i', Some(&metrics)).unwrap();
        assert_eq!(vanilla.advance, 4);
        assert_eq!(vanilla.bearing, 2);
        let ink_columns: Vec<u32> = vanilla.pixels().map(|(col, _)| col).collect();
        assert_eq!(ink_columns, [2u32; 6], "every stuck pixel keeps the gutter");

        // A table that does not cover the codepoint leaves the estimate alone.
        let partial = TextMetrics::vanilla().with_advance('a', 5);
        assert_eq!(ascii_glyph_with('i', Some(&partial)).unwrap().advance, 2);
        assert_eq!(ascii_glyph_with(' ', None).unwrap().advance, 4);
        assert_eq!(estimated_ascii_advance(' ', 0), 4);
        assert_eq!(estimated_ascii_advance('i', 1), 2);
    }

    #[test]
    fn installed_table_drives_measurement_and_clears_back_to_the_estimate() {
        let _guard = font_lock();
        // 'M' inks column 0, so Vanilla's advance and the ink estimate agree:
        // installing it is invisible to the rest of this test binary while it
        // still proves the process-wide install/read/clear plumbing.
        let builtin = ascii_glyph_with('M', None).unwrap();
        assert_eq!(builtin.bearing, 0);
        install_text_metrics(TextMetrics::vanilla().with_advance('M', builtin.advance));
        assert_eq!(installed_advance('M'), Some(builtin.advance));
        assert_eq!(installed_advance('i'), None);
        assert_eq!(glyph_advance('M'), builtin.advance);
        assert_eq!(text_width("M", 1), builtin.advance);
        assert_eq!(line_height(), 9);
        clear_text_metrics();
        assert_eq!(installed_advance('M'), None);
        assert_eq!(glyph_advance('M'), builtin.advance);
    }

    #[test]
    fn line_height_and_shadow_follow_vanilla() {
        assert_eq!(line_height(), 9);
        assert_eq!(line_height(), crate::vanilla_metrics::FONT_LINE_HEIGHT);
        // Vanilla's `Font.lineHeight` is the height of *every* line, the first
        // one included, so an `n`-line block is `9n` tall.
        assert_eq!(text_height("a\nb\nc", 1), 3 * 9);
        assert_eq!(text_height("a", 2), 2 * 9);

        assert_eq!(TEXT_SHADOW_OFFSET, [1, 1]);
        assert_eq!(text_shadow_color(palette::TEXT), palette::TEXT_SHADOW);
        assert_eq!(
            text_shadow_color(UiColor::rgba(0xff, 0xaa, 0x7f, 128)),
            UiColor::rgba(0x3f, 0x2a, 0x1f, 128),
        );
    }

    /// `splitLines` emits the row after a trailing `'\n'`, so the block measure
    /// that stacks widgets must reserve it too — otherwise whatever follows a
    /// label ending in a line break is drawn one line inside it.
    #[test]
    fn text_height_reserves_the_row_after_a_trailing_newline() {
        let _guard = font_lock();
        clear_text_metrics();

        assert_eq!(text_height("a\n", 1), 2 * 9, "the empty tail row counts");
        assert_eq!(text_height("a\nb", 1), 2 * 9);
        assert_eq!(text_height("a\nb\n", 1), 3 * 9);
        assert_eq!(text_height("\n", 1), 2 * 9);
        assert_eq!(text_height("", 1), 9, "empty text is one empty component");
        assert_eq!(text_height("a\nb\nc", 2), 3 * 9 * 2);
        // Only `'\n'` separates rows: `'\r'` is an ordinary glyph to the
        // splitter, so a CRLF label is still one row per line break.
        assert_eq!(text_height("a\r\nb", 1), 2 * 9);

        // The wrap and the block measure must agree row for row, or a wrapped
        // tooltip and its own height disagree about where it ends.
        for text in ["a\n", "a\nb", "a\nb\n", "\n\n", "あ\nい\n", ""] {
            let rows = split_lines(text, 10_000).len();
            let rows = rows.max(1) as u32;
            assert_eq!(
                text_height(text, 1),
                rows * 9,
                "split_lines and text_height disagree about {text:?}"
            );
        }
    }

    /// The `limit`-budget helpers charge a line break nothing: the same rule
    /// [`text_cells`] documents and [`text_width`] applies. Charging it a cell
    /// or a pixel truncated a multi-line label one glyph early.
    #[test]
    fn budget_helpers_do_not_charge_for_a_line_break() {
        let _guard = font_lock();
        clear_text_metrics();
        install_text_metrics(
            TextMetrics::vanilla()
                .with_advance('a', 6)
                .with_advance('b', 6)
                .with_advance('c', 6),
        );

        // Cells: one per glyph, none for the break — `text_cells` already
        // agrees, so the prefix/suffix helpers must too.
        assert_eq!(text_cells("a\nb"), text_cells("ab"));
        assert_eq!(text_cells("a\nb"), 2);
        assert_eq!(first_cells("a\nb", 2), "a\nb");
        assert_eq!(first_cells("a\nbc", 2), "a\nb");
        assert_eq!(last_cells("a\nb", 2), "a\nb");
        assert_eq!(last_cells("ab\nc", 2), "b\nc");

        // Pixels: the break costs no advance, exactly as `text_width` measures.
        assert_eq!(
            text_width("a\nb", 1),
            6,
            "text_width resets per line instead of adding one"
        );
        assert_eq!(first_px("a\nb", 12), "a\nb");
        assert_eq!(first_px("a\nb", 11), "a\n");
        assert_eq!(last_px("a\nb", 12), "a\nb");
        assert_eq!(last_px("a\nb", 11), "\nb");
        assert_eq!(first_px("a\nbc", 12), "a\nb");

        clear_text_metrics();
    }

    // -------------------------------------------------------------------
    // Software sprite rasterization
    // -------------------------------------------------------------------

    use megu_core::ui_contract::SpriteId;

    /// RGBA bytes for an atlas whose every texel names its own coordinate, so a
    /// misplaced sample reports *which* texel it hit instead of only differing.
    fn pattern_atlas(w: u32, h: u32) -> Vec<u8> {
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let o = ((y * w + x) * 4) as usize;
                rgba[o..o + 4].copy_from_slice(&pattern_texel(x, y));
            }
        }
        rgba
    }

    fn pattern_texel(x: u32, y: u32) -> [u8; 4] {
        [x as u8, y as u8, 0x40, 0xff]
    }

    /// One framebuffer pixel, by `stride` (frame width in px).
    fn px_at(px: &[u8], x: u32, y: u32, stride: u32) -> [u8; 4] {
        let o = ((y * stride + x) * 4) as usize;
        [px[o], px[o + 1], px[o + 2], px[o + 3]]
    }

    #[test]
    fn atlas_rasterizer_samples_the_uv_mapped_texels() {
        // A sprite entry over the whole 16×16 atlas: a one-pixel UV or origin
        // error lands on a texel whose colour names the mistake.
        let atlas = GuiSpriteAtlas::from_packed(
            16,
            16,
            pattern_atlas(16, 16),
            vec![(
                SpriteId::Button,
                GuiSpriteEntry {
                    uv_min: [0.0, 0.0],
                    uv_max: [1.0, 1.0],
                    width: 16,
                    height: 16,
                    nine_slice_border: [0; 4],
                },
            )],
        );
        let mut list = UiDrawList::new();
        list.sprite(UiRect::new(0, 0, 16, 16), SpriteId::Button);
        let px = rasterize_draw_list_with_atlas(16, 16, &list, &atlas);
        for y in 0..16u32 {
            for x in 0..16u32 {
                assert_eq!(px_at(&px, x, y, 16), pattern_texel(x, y), "texel {x},{y}");
            }
        }
        // The atlas-less path cannot sample these bytes, so it must not claim
        // to have produced them.
        let flat = rasterize_draw_list(16, 16, &list);
        assert_ne!(flat, px, "the atlas-less path faked sprite texels");
    }

    #[test]
    fn atlas_rasterizer_reads_a_sprite_at_its_atlas_offset() {
        // Sprite packed at atlas rect (8, 4)..(12, 8): only a correct
        // UV→texel conversion reaches those bytes.
        let atlas = GuiSpriteAtlas::from_packed(
            16,
            16,
            pattern_atlas(16, 16),
            vec![(
                SpriteId::Slot,
                GuiSpriteEntry {
                    uv_min: [8.0 / 16.0, 4.0 / 16.0],
                    uv_max: [12.0 / 16.0, 8.0 / 16.0],
                    width: 4,
                    height: 4,
                    nine_slice_border: [0; 4],
                },
            )],
        );
        let mut list = UiDrawList::new();
        list.sprite(UiRect::new(1, 2, 4, 4), SpriteId::Slot);
        let px = rasterize_draw_list_with_atlas(8, 8, &list, &atlas);
        for y in 0..4u32 {
            for x in 0..4u32 {
                assert_eq!(
                    px_at(&px, 1 + x, 2 + y, 8),
                    pattern_texel(8 + x, 4 + y),
                    "offset texel {x},{y}"
                );
            }
        }
        // Nothing bled outside the 4×4 quad.
        assert_eq!(
            px_at(&px, 0, 0, 8),
            [0, 0, 0, 0],
            "the sprite painted outside its rect"
        );
    }

    #[test]
    fn atlas_rasterizer_applies_the_quad_tint() {
        // A white sprite: the command tint is the only thing that can colour
        // these pixels, so an ignored tint fails instead of passing silently.
        let atlas = GuiSpriteAtlas::from_packed(4, 4, vec![0xff; 4 * 4 * 4], Vec::new());
        let uv = GuiSpriteEntry {
            uv_min: [0.0, 0.0],
            uv_max: [1.0, 1.0],
            width: 4,
            height: 4,
            nine_slice_border: [0; 4],
        };
        let mut list = UiDrawList::new();
        list.push(UiDrawList::texture_uv_tinted_command(
            UiRect::new(0, 0, 4, 4),
            uv,
            UiColor::rgb(0x80, 0xff, 0x00),
        ));
        let px = rasterize_draw_list_with_atlas(4, 4, &list, &atlas);
        // `0xff * 0x80 / 255` rounds back to exactly 0x80.
        for y in 0..4u32 {
            for x in 0..4u32 {
                assert_eq!(px_at(&px, x, y, 4), [0x80, 0xff, 0x00, 0xff]);
            }
        }

        // The untinted encoding keeps the white texel.
        let mut plain = UiDrawList::new();
        plain.texture_uv(UiRect::new(0, 0, 4, 4), uv);
        let px = rasterize_draw_list_with_atlas(4, 4, &plain, &atlas);
        assert_eq!(px_at(&px, 0, 0, 4), [0xff; 4]);
    }

    #[test]
    fn atlas_rasterizer_keeps_nine_slice_corners_and_stretches_the_centre() {
        // 8×8 sprite over the whole atlas with a 1-px border. At 1:1 every
        // slice is exactly one source texel, so the render must round-trip the
        // sprite byte for byte — the assertion a one-pixel border or UV error
        // cannot survive.
        let entry = GuiSpriteEntry {
            uv_min: [0.0, 0.0],
            uv_max: [1.0, 1.0],
            width: 8,
            height: 8,
            nine_slice_border: [1, 1, 1, 1],
        };
        let atlas =
            GuiSpriteAtlas::from_packed(8, 8, pattern_atlas(8, 8), vec![(SpriteId::Panel, entry)]);
        let mut list = UiDrawList::new();
        list.sprite(UiRect::new(0, 0, 8, 8), SpriteId::Panel);
        let px = rasterize_draw_list_with_atlas(8, 8, &list, &atlas);
        for y in 0..8u32 {
            for x in 0..8u32 {
                assert_eq!(
                    px_at(&px, x, y, 8),
                    pattern_texel(x, y),
                    "1:1 slice {x},{y}"
                );
            }
        }

        // 16×16 target: the corners keep exactly one source texel each, the
        // edges and the middle stretch, and the centre still samples the
        // sprite's middle texel rather than a corner or a neighbour.
        let mut list = UiDrawList::new();
        list.sprite(UiRect::new(0, 0, 16, 16), SpriteId::Panel);
        let px = rasterize_draw_list_with_atlas(16, 16, &list, &atlas);
        let at = |x: u32, y: u32| px_at(&px, x, y, 16);
        assert_eq!(at(0, 0), pattern_texel(0, 0), "top-left corner");
        assert_eq!(at(15, 0), pattern_texel(7, 0), "top-right corner");
        assert_eq!(at(0, 15), pattern_texel(0, 7), "bottom-left corner");
        assert_eq!(at(15, 15), pattern_texel(7, 7), "bottom-right corner");
        assert_eq!(at(8, 8), pattern_texel(4, 4), "stretched centre");
        assert_eq!(at(8, 0), pattern_texel(4, 0), "stretched top edge");
        assert_eq!(at(0, 8), pattern_texel(0, 4), "stretched left edge");
        // The stretch never smears a corner texel into the middle cell.
        assert_ne!(at(8, 8), pattern_texel(0, 0));
    }

    /// A 9-slice corner is `border` source texels — one texel per *GUI* pixel,
    /// not per device pixel — so at GUI scale `s` it must paint `border * s`
    /// device pixels while its UVs still span exactly those `border` texels.
    /// Vanilla's `GuiGraphics.blitNineSlice` scales the border by the pose, so a
    /// 3-texel button corner is 3 px at scale 1, 6 at 2, 9 at 3 and 12 at 4.
    /// Keeping the destination border at the unscaled texel count is what left
    /// buttons, sliders, handles and text fields 3–4× paper-thin on a scaled
    /// GUI, so the assertions fail against that geometry.
    #[test]
    fn nine_slice_corners_scale_with_the_gui_scale() {
        // A whole-atlas 16×16 sprite with a 3-texel border: a corner's UV cut is
        // `3 / 16` of the sprite's UV span and must not move with the scale.
        let entry = GuiSpriteEntry {
            uv_min: [0.0, 0.0],
            uv_max: [1.0, 1.0],
            width: 16,
            height: 16,
            nine_slice_border: [3, 3, 3, 3],
        };
        let corner_uv = 3.0 / 16.0;
        for scale in 1..=4u32 {
            let mut quads: Vec<(UiRect, [f32; 4])> = Vec::new();
            for_each_gui_sprite_quad(UiRect::new(0, 0, 64, 64), &entry, scale, |quad, uv| {
                quads.push((quad, uv))
            });
            assert_eq!(
                quads.len(),
                9,
                "a bordered sprite is nine slices at {scale}"
            );

            let (top_left, uv_tl) = quads[0];
            assert_eq!(
                (top_left.x, top_left.y, top_left.w, top_left.h),
                (0, 0, 3 * scale, 3 * scale),
                "the top-left corner paints border * scale at GUI scale {scale}"
            );
            assert!(
                uv_tl[0].abs() < 1e-6 && (uv_tl[2] - corner_uv).abs() < 1e-6,
                "the corner still samples its three source texels at {scale}: {uv_tl:?}"
            );

            let (bottom_right, uv_br) = quads[8];
            let anchor = (64 - 3 * scale) as i32;
            assert_eq!(
                (bottom_right.x, bottom_right.y),
                (anchor, anchor),
                "the bottom-right corner keeps its anchor at {scale}"
            );
            assert_eq!(
                (bottom_right.w, bottom_right.h),
                (3 * scale, 3 * scale),
                "and its border * scale size at {scale}"
            );
            assert!(
                (uv_br[2] - 1.0).abs() < 1e-6 && (uv_br[0] - (1.0 - corner_uv)).abs() < 1e-6,
                "the bottom-right corner's UVs stay source texels at {scale}: {uv_br:?}"
            );
        }

        // The command path carries the scale: `sprite_scaled` at scale 4 tessels
        // the same 12-px corner the geometry owner computes.
        let atlas = GuiSpriteAtlas::from_packed(
            16,
            16,
            pattern_atlas(16, 16),
            vec![(SpriteId::Button, entry)],
        );
        let mut list = UiDrawList::new();
        list.sprite_scaled(UiRect::new(0, 0, 64, 64), SpriteId::Button, 4);
        let mesh = tessellate_draw_list_full(64, 64, &list, &ItemIconAtlas::default(), &atlas);
        assert_eq!(mesh.vertices.len(), 9 * 4, "nine slices, one quad each");
        let quad = &mesh.vertices[..4];
        assert_eq!(
            quad[2].position[0] - quad[0].position[0],
            12.0,
            "a 3-texel corner is 12 device px at GUI scale 4"
        );
        assert_eq!(
            quad[2].position[1] - quad[0].position[1],
            12.0,
            "and 12 device px tall"
        );
        // Sprite quads bias `u` by `-4.0` so the shader samples the GUI atlas.
        assert!((quad[0].uv[0] + 4.0).abs() < 1e-6, "corner U starts at 0");
        assert!(
            (quad[2].uv[0] + 4.0 - corner_uv).abs() < 1e-6,
            "corner U ends three texels in: {}",
            quad[2].uv[0] + 4.0
        );
    }

    /// Vanilla `UnihexProvider$Glyph.getShadowOffset()` is `0.5` where the
    /// `GlyphInfo` default is `1.0`, so at GUI scale 4 a CJK shadow sits 2
    /// device px off its glyph while a Latin one sits 4. A full-pixel shift
    /// detaches the shadow from a half-texel-wide Unifont stroke and ghosts the
    /// text, and both painters resolve the offset through the same owner.
    #[test]
    fn unihex_shadow_sits_half_a_scale_step_off() {
        let _guard = font_lock();
        clear_text_metrics();
        // Pin the `ascii.png` / built-in branch for the Latin half: a sheet a
        // sibling test installed would change the glyph's box, not its offset.
        clear_font_atlas();

        // `ascii.png` / the built-in face: one full logical pixel.
        let mut latin = UiDrawList::new();
        latin.text_shadowed(0, 0, 4, UiColor::rgb(255, 255, 255), "M");
        let mesh = tessellate_draw_list(128, 64, &latin);
        assert_eq!(
            (quad_lefts(&mesh), quad_tops(&mesh)),
            (vec![4, 0], vec![4, 0]),
            "a Latin shadow sits 1.0 * scale = 4 px right and down at scale 4"
        );

        // Unihex: half a logical pixel, i.e. `0.5 * scale` = 2 px at scale 4.
        let atlas = crate::font_cjk::GlyphAtlas::load_unifont_hex(UNIFONT_IDEOGRAPH)
            .expect("synthetic unifont pack");
        crate::font_cjk::install_external_font(atlas);
        let mut cjk = UiDrawList::new();
        cjk.text_shadowed(0, 0, 4, UiColor::rgb(255, 255, 255), "一");
        let mesh = tessellate_draw_list(128, 64, &cjk);
        let min_origin = |is_shadow: bool| {
            mesh.vertices.as_chunks::<4>().0.iter()
                .filter(|q| (q[0].color[0] < 0.5) == is_shadow)
                .map(|q| (q[0].position[0].round() as i32, q[0].position[1].round() as i32))
                .fold((i32::MAX, i32::MAX), |(ax, ay), (bx, by)| (ax.min(bx), ay.min(by)))
        };
        assert_eq!(
            (min_origin(true), min_origin(false)),
            ((2, 2), (0, 0)),
            "a CJK shadow sits 0.5 * scale = 2 px right and down at scale 4"
        );

        // The displacement owner itself, for the scales a GUI can resolve.
        for scale in 1..=4u32 {
            assert_eq!(
                shadow_shift(GlyphSource::Unifont, scale),
                (scale as f32 * 0.5).round().max(1.0) as i32,
                "unihex 0.5 * scale at {scale}, never below one device px"
            );
            assert_eq!(
                shadow_shift(GlyphSource::Ascii, scale),
                scale as i32,
                "bitmap 1.0 * scale at {scale}"
            );
        }

        crate::font_cjk::clear_external_font();
        clear_text_metrics();
    }

    #[test]
    fn atlas_less_rasterizer_distinguishes_sprite_commands() {
        // Without an atlas the sprite's identity still has to reach the
        // framebuffer: two sprite keys must not rasterize alike, and a sprite
        // must not vanish into the panel face a plain fill leaves behind.
        let mut list = UiDrawList::new();
        list.sprite(UiRect::new(0, 0, 8, 8), SpriteId::Button);
        list.sprite(UiRect::new(8, 0, 8, 8), SpriteId::Slot);
        list.fill_rect(UiRect::new(16, 0, 8, 8), palette::PANEL);
        let px = rasterize_draw_list(24, 8, &list);
        let at = |x: usize| {
            let o = x * 4;
            [px[o], px[o + 1], px[o + 2], px[o + 3]]
        };
        let (button, slot, panel) = (at(0), at(8), at(16));
        assert_ne!(button, slot, "two sprite keys rasterized identically");
        assert_ne!(button, panel, "a sprite vanished into the panel face");
        assert_ne!(slot, panel, "a sprite vanished into the panel face");
        assert_eq!(button[3], 255, "sprite chrome must stay opaque");
        assert_eq!(slot[3], 255, "sprite chrome must stay opaque");
    }

    #[test]
    fn atlas_rasterizer_keeps_an_unbound_sprite_observable() {
        // The atlas carries `Panel` only, so `Slot` cannot be sampled: it must
        // keep the identity swatch instead of painting nothing.
        let atlas = GuiSpriteAtlas::from_packed(
            8,
            8,
            pattern_atlas(8, 8),
            vec![(
                SpriteId::Panel,
                GuiSpriteEntry {
                    uv_min: [0.0, 0.0],
                    uv_max: [1.0, 1.0],
                    width: 8,
                    height: 8,
                    nine_slice_border: [0; 4],
                },
            )],
        );
        let mut list = UiDrawList::new();
        list.sprite(UiRect::new(0, 0, 8, 8), SpriteId::Slot);
        let fallback = rasterize_draw_list_with_atlas(8, 8, &list, &atlas);
        assert_eq!(fallback[3], 255, "unbound sprite is invisible");

        let mut bound = UiDrawList::new();
        bound.sprite(UiRect::new(0, 0, 8, 8), SpriteId::Panel);
        let sampled = rasterize_draw_list_with_atlas(8, 8, &bound, &atlas);
        assert_ne!(fallback, sampled, "fallback and sampled sprite must differ");
    }

    // -------------------------------------------------------------------
    // Styled display-font painter (unihex ink box, missing glyph, §-styles)
    // -------------------------------------------------------------------

    /// Serializes the process-wide font installs these tests drive: the
    /// advance table and the external atlas are global, exactly like the host's
    /// one-shot installer.
    static FONT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn font_lock() -> std::sync::MutexGuard<'static, ()> {
        FONT_LOCK.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// One 16×16 Unifont ideograph (U+4E00) whose ink fills the whole grid, so
    /// its provider ink span is 16 columns and Vanilla's advance is
    /// `16 / 2 + 1 = 9` over an `8`-px box.
    const UNIFONT_IDEOGRAPH: &str = "4E00:FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF\n";

    /// Serialized x of every emitted quad's top-left corner, in emission order.
    fn quad_lefts(mesh: &UiMesh) -> Vec<i32> {
        mesh.vertices
            .chunks(4)
            .map(|quad| quad[0].position[0] as i32)
            .collect()
    }

    /// Serialized y of every emitted quad's top-left corner, in emission order.
    fn quad_tops(mesh: &UiMesh) -> Vec<i32> {
        mesh.vertices
            .chunks(4)
            .map(|quad| quad[0].position[1] as i32)
            .collect()
    }

    fn styled_mesh(text: &str, scale: u32) -> UiMesh {
        let mut list = UiDrawList::new();
        list.text(0, 0, scale, UiColor::rgb(255, 255, 255), text);
        tessellate_draw_list(64, 32, &list)
    }

    /// The software twin's lit columns on row `row`.
    fn raster_row(text: &str, row: u32, width: u32) -> Vec<u32> {
        let mut list = UiDrawList::new();
        list.text(0, 0, 1, UiColor::rgb(255, 255, 255), text);
        let px = rasterize_draw_list(width, 16, &list);
        (0..width)
            .filter(|&x| px[((row * width + x) * 4 + 3) as usize] != 0)
            .collect()
    }

    /// A full-width Unihex glyph advances `span / 2 + 1` = 9 px and paints its
    /// cropped `span / 2` = 8 px box — the P0 pen/paint split this lane closes.
    #[test]
    fn fullwidth_unihex_glyph_advances_nine_and_paints_eight() {
        let _guard = font_lock();
        clear_text_metrics();
        let atlas = crate::font_cjk::GlyphAtlas::load_unifont_hex(UNIFONT_IDEOGRAPH)
            .expect("synthetic unifont pack");
        crate::font_cjk::install_external_font(atlas);

        // The pen is Vanilla's `UnihexProvider$Glyph.getAdvance()`, not the
        // crate's old `FULLWIDTH_PX` cell guess.
        assert_eq!(glyph_advance('一'), 9, "span / 2 + 1");
        assert_ne!(glyph_advance('一'), FULLWIDTH_PX, "the 12-px cell guess is gone");
        assert_eq!(text_width("一", 1), 9);
        assert_eq!(text_width("一一", 1), 18);

        // Both painters emit the 8-px ink box and step the pen 9 px, so the
        // second glyph starts one gutter later instead of overlapping.
        let mesh = styled_mesh("一一", 1);
        let mut columns = quad_lefts(&mesh);
        columns.sort_unstable();
        columns.dedup();
        let expected: Vec<i32> = (0..8).chain(9..17).collect();
        assert_eq!(columns, expected, "8-px box, 1-px gutter, twice");

        let lit = raster_row("一一", 0, 32);
        assert_eq!(
            lit,
            (0..8u32).chain(9..17).collect::<Vec<u32>>(),
            "the software rasterizer paints the same 8-px box"
        );

        crate::font_cjk::clear_external_font();
        clear_text_metrics();
    }

    /// One `bitmap` provider cell: 8×8 at the `ascii.png` height/ascent, ink in
    /// the top-left pixel only.
    fn provider_cell_fixture() -> crate::font_cjk::ProviderCell {
        let mut rows = [0u16; 16];
        rows[0] = 0x8000;
        crate::font_cjk::ProviderCell {
            cell_w: 8,
            cell_h: 8,
            height: 8,
            ascent: 7,
            provider: 0,
            rows,
        }
    }

    /// A host whose chain resolved a provider cell but no `ascii.png`: the baked
    /// sheet is wider than the built-in tile region, and printable ASCII still
    /// paints the clean-room face — a **cropped** sub-rect of a built-in tile.
    /// The crop must be divided by the active sheet width; dividing it by
    /// [`FONT_ATLAS_WIDTH`] scales it by `sheet_width / FONT_ATLAS_WIDTH` and
    /// samples texels outside the glyph's own tile.
    #[test]
    fn builtin_face_crop_uses_the_active_sheet_width() {
        let _guard = font_lock();
        clear_text_metrics();
        clear_font_atlas();
        let mut atlas = crate::font_cjk::GlyphAtlas::default();
        atlas.insert_cell('\u{e9}', provider_cell_fixture());
        crate::font_cjk::install_external_font(atlas);
        let sheet = build_font_atlas();
        assert!(
            sheet.width > FONT_ATLAS_WIDTH,
            "the provider shelf must widen the sheet, got {}",
            sheet.width
        );
        let sheet_width = sheet.width as f32;
        install_font_atlas(sheet);

        // 'a' is neither baked nor an external face: the built-in tile rules.
        let mesh = styled_mesh("a", 1);
        assert_eq!(mesh.vertices.len(), 4, "one glyph quad");
        let (left, width) = ascii_ink_bounds(&FONT_8X8['a' as usize - ' ' as usize]);
        assert!(width > 0, "the fixture glyph must have ink");
        let tile_x = (glyph_index('a') % ATLAS_COLS) * GLYPH_SIZE;
        let expected_u0 = (tile_x + left) as f32 / sheet_width;
        let expected_u1 = expected_u0 + width as f32 / sheet_width;
        assert!(
            (mesh.vertices[0].uv[0] - expected_u0).abs() < 1e-6,
            "U origin must be the ink column on the active sheet: got {} want {expected_u0}",
            mesh.vertices[0].uv[0]
        );
        assert!(
            (mesh.vertices[2].uv[0] - expected_u1).abs() < 1e-6,
            "U span must be the ink width on the active sheet: got {} want {expected_u1}",
            mesh.vertices[2].uv[0]
        );

        clear_font_atlas();
        crate::font_cjk::clear_external_font();
    }

    /// The painted box comes from the provider's **cropped** ink span, so a
    /// glyph whose ink starts mid-grid lands flush at the pen instead of being
    /// offset and stretched.
    #[test]
    fn unihex_box_follows_the_cropped_ink_span() {
        let _guard = font_lock();
        // U+4E01 inks only columns 4..11 of the 16-column grid and every row.
        let atlas = crate::font_cjk::GlyphAtlas::load_unifont_hex(
            "4E01:0FF00FF00FF00FF00FF00FF00FF00FF00FF00FF00FF00FF00FF00FF00FF00FF0\n",
        )
        .expect("synthetic unifont pack");
        let glyph = atlas.unifont_glyph('丁').expect("fixture covers U+4E01");
        assert_eq!(glyph.ink, Some(crate::font_cjk::UnihexInkSpan { left: 4, right: 11 }));
        assert_eq!(glyph.ink_columns(), 8, "the crop is the ink span");
        assert_eq!(glyph.box_w(), 4.0, "painted box is span / 2");
        assert_eq!(glyph.unihex_advance(), Some(5), "span / 2 + 1");
        // Every inked source column is kept: the crop shifts ink to column 0
        // rather than dropping it.
        for column in 0..8u32 {
            assert!(glyph.lit(column, 0), "cropped column {column} lost its ink");
        }
        assert!(!glyph.lit(8, 0), "the crop kept columns past the span");
    }

    /// A codepoint a resolved provider chain answered nothing for paints
    /// Vanilla's solid `5 × 8` `MissingGlyph` face and advances 6 px.
    #[test]
    fn uncovered_codepoint_paints_vanillas_missing_glyph_box() {
        let _guard = font_lock();
        clear_text_metrics();
        crate::font_cjk::clear_external_font();

        // The width class stays what it was: a `MissingGlyph` is 5 px wide and
        // 8 px tall but still one narrow source cell for cell-count budgets.
        assert_eq!(glyph_cells('\u{9fff}'), 2, "width class unchanged");
        assert_eq!(crate::font_cjk::MISSING_GLYPH_WIDTH, 5);

        // A resolved chain (any non-empty table) makes "uncovered" mean
        // Vanilla's `MissingGlyph`; with no chain there is no provider answer
        // to reproduce, which `client_ui_tests::fullwidth_advance_is_near_square`
        // pins from the other side.
        install_text_metrics(TextMetrics::vanilla().with_advance('a', 6));
        assert_eq!(
            glyph_advance('\u{9fff}'),
            crate::font_cjk::MISSING_GLYPH_ADVANCE,
            "MissingGlyph.getAdvance() = width + 1"
        );
        assert_eq!(text_width("\u{9fff}", 1), 6);

        let mesh = styled_mesh("\u{9fff}", 1);
        let mut columns = quad_lefts(&mesh);
        columns.sort_unstable();
        columns.dedup();
        assert_eq!(columns, (0..5).collect::<Vec<i32>>(), "5-px-wide face");
        let mut rows = quad_tops(&mesh);
        rows.sort_unstable();
        rows.dedup();
        assert_eq!(rows, (0..8).collect::<Vec<i32>>(), "8-px-tall face");
        assert_eq!(
            mesh.vertices.len(),
            4 * 5 * 8,
            "the face is solid: every one of its 40 pixels is painted"
        );

        assert_eq!(
            raster_row("\u{9fff}", 0, 16),
            (0..5u32).collect::<Vec<u32>>(),
            "the software rasterizer paints the same 5-px row"
        );

        clear_text_metrics();
    }

    /// `§l` paints the glyph a second time one pixel right and widens the pen by
    /// Vanilla's `getBoldOffset()` — for the `1.0f` default and, ceiled, for the
    /// `0.5f` unihex override.
    #[test]
    fn bold_paints_a_second_pass_and_widens_the_pen() {
        let _guard = font_lock();
        clear_text_metrics();
        let plain = TextStyle::default();
        let bold = TextStyle {
            bold: true,
            ..TextStyle::default()
        };

        let plain_advance = styled_advance('M', plain, 1);
        assert_eq!(
            styled_advance('M', bold, 1),
            plain_advance + 1,
            "vanilla ezl.a(boolean): advance + boldOffset, never narrower"
        );
        assert_eq!(text_width("§lMMMM", 1), (4 * (plain_advance + 1)) as u32);
        assert_eq!(
            text_width("§lMMMM", 1) - text_width("MMMM", 1),
            4,
            "one extra pixel per bold glyph"
        );

        // The second draw is an unshifted-y copy at `+boldOffset`.
        let upright = styled_mesh("M", 1);
        let heavy = styled_mesh("§lM", 1);
        assert_eq!(upright.vertices.len(), 4, "one glyph is one quad");
        assert_eq!(heavy.vertices.len(), 8, "bold draws the glyph twice");
        let (first, second) = (&heavy.vertices[..4], &heavy.vertices[4..]);
        assert_eq!(second[0].position[0] - first[0].position[0], 1.0);
        assert_eq!(second[0].position[1], first[0].position[1], "same y");

        // The `0.5f` unihex override: half a pixel per scale step.
        assert_eq!(bold_step(GlyphSource::Unifont, 1), 1, "0.5 ceils to 1");
        assert_eq!(bold_step(GlyphSource::Unifont, 2), 1, "0.5 × 2 = 1 px");
        assert_eq!(bold_step(GlyphSource::Ascii, 2), 2, "1.0 × 2 = 2 px");
        assert_eq!(
            shadow_shift(GlyphSource::Unifont, 2),
            1,
            "a CJK shadow sits half as far as a Latin one at scale 2"
        );
        assert_eq!(shadow_shift(GlyphSource::Ascii, 2), 2);
    }

    /// `§o` shears the glyph box: the top rows move right, the bottom rows left,
    /// `0.25` px of x per px of height like `BakedGlyph.render`.
    #[test]
    fn italic_shears_top_rows_right_and_bottom_rows_left() {
        let _guard = font_lock();
        clear_text_metrics();
        assert_eq!(italic_shift(true, 0, 1), 1);
        assert_eq!(italic_shift(true, 1, 1), 1);
        assert_eq!(italic_shift(true, 4, 1), 0);
        assert_eq!(italic_shift(true, 6, 1), -1);
        assert_eq!(italic_shift(true, 7, 1), -1);
        assert_eq!(italic_shift(false, 0, 1), 0, "an upright glyph never shears");

        // One quad per glyph row, each carrying its own shear.
        let mesh = styled_mesh("§oM", 1);
        let lefts = quad_lefts(&mesh);
        let tops = quad_tops(&mesh);
        assert_eq!(tops, (0..8).collect::<Vec<i32>>(), "one band per row");
        let top = lefts[0];
        let bottom = lefts[7];
        assert_eq!(top - bottom, 2, "the box leans two pixels across 8 rows");
        assert!(
            lefts[..2].iter().all(|&x| x > bottom),
            "the upper rows lean right of the lower ones: {lefts:?}"
        );
        assert!(
            lefts[6..].iter().all(|&x| x < top),
            "the lower rows lean left of the upper ones: {lefts:?}"
        );
    }

    /// `§m` / `§n` queue Vanilla's two 1-px `BakedGlyph.Effect` bands: the
    /// strike-through at `y + 3.5` and the underline at the line's bottom edge
    /// `y + 8`.
    #[test]
    fn strikethrough_and_underline_paint_vanillas_rule_rows() {
        let _guard = font_lock();
        clear_text_metrics();
        let advance = glyph_advance('M') as i32;

        let struck = styled_mesh("§mM", 1);
        assert_eq!(struck.vertices.len(), 8, "the glyph quad plus one rule");
        let rule = &struck.vertices[4..];
        assert_eq!(rule[0].position[1], STRIKETHROUGH_EDGE.floor(), "y + 3");
        assert_eq!(rule[0].position[0], -1.0, "the band starts 1 px left of the pen");
        assert_eq!(rule[2].position[0], advance as f32, "and ends at pen + advance");
        assert_eq!(rule[2].position[1] - rule[0].position[1], 1.0, "1 px tall");

        let underlined = styled_mesh("§nM", 1);
        assert_eq!(underlined.vertices.len(), 8);
        let rule = &underlined.vertices[4..];
        assert_eq!(rule[0].position[1], UNDERLINE_EDGE, "the line's bottom edge");
        assert_eq!(rule[2].position[1] - rule[0].position[1], 1.0);

        // Both rules of a doubly-decorated span are flushed after the glyph.
        let both = styled_mesh("§m§nM", 1);
        assert_eq!(both.vertices.len(), 12);
        assert_eq!(quad_tops(&both), [0, 3, 8]);

        // The shadow pass repeats the rules, displaced like the glyph.
        let mut list = UiDrawList::new();
        list.text_shadowed_str(0, 0, 1, UiColor::rgb(255, 255, 255), "§nM");
        let mesh = tessellate_draw_list(64, 32, &list);
        assert_eq!(
            quad_tops(&mesh),
            [1, 9, 0, 8],
            "the shadow pass paints its own rule one pixel down"
        );
        clear_text_metrics();
    }

    /// `§k` substitutes an equal-advance glyph, so an obfuscated run measures and
    /// paints exactly as wide as the plain one.
    #[test]
    fn obfuscation_preserves_the_line_advance() {
        let _guard = font_lock();
        clear_text_metrics();
        install_text_metrics(
            TextMetrics::vanilla()
                .with_advance('a', 6)
                .with_advance('b', 6)
                .with_advance('c', 6),
        );

        assert_eq!(text_width("§kabc", 1), text_width("abc", 1));
        assert_eq!(
            text_width("§kabc", 1),
            18,
            "the pool is keyed on the ceiled advance, so the width cannot move"
        );
        let plain = quad_lefts(&styled_mesh("abc", 1));
        let obfuscated = quad_lefts(&styled_mesh("§kabc", 1));
        assert_eq!(
            plain.len(),
            obfuscated.len(),
            "the same glyph slots are painted"
        );

        // Deterministic per `(seed, ordinal)`, and always a pool member.
        set_obfuscation_seed(7);
        let picks: Vec<char> = (0..16).map(|i| obfuscated_glyph('a', i)).collect();
        assert_eq!(
            picks,
            (0..16).map(|i| obfuscated_glyph('a', i)).collect::<Vec<char>>(),
            "the same seed and ordinal must pick the same glyph"
        );
        assert!(
            picks.iter().all(|c| "abc".contains(*c)),
            "an obfuscated glyph must come from its advance pool: {picks:?}"
        );
        let distinct: std::collections::BTreeSet<char> = picks.iter().copied().collect();
        assert!(distinct.len() > 1, "`§k` cycles instead of freezing: {picks:?}");
        // Every substituted glyph keeps the advance the pool was keyed on.
        for c in &picks {
            assert_eq!(glyph_advance(*c), 6);
        }
        set_obfuscation_seed(0);
        assert_eq!(obfuscation_seed(), 0);

        clear_text_metrics();
    }

    /// `§r` and every colour code clear all five flags; an unrecognized pair and
    /// a lone trailing `§` stay literal text.
    #[test]
    fn reset_and_colour_codes_clear_every_style_flag() {
        let _guard = font_lock();
        clear_text_metrics();
        let all = TextStyle {
            bold: true,
            italic: true,
            underlined: true,
            strikethrough: true,
            obfuscated: true,
        };
        let walked: Vec<(char, TextStyle)> =
            styled_chars("§l§o§n§m§kA§rB").map(|(_, c, s)| (c, s)).collect();
        assert_eq!(walked, [('A', all), ('B', TextStyle::default())]);

        // A colour code is `isColor()`: it resets the format too.
        let coloured: Vec<(char, TextStyle)> =
            styled_chars("§lA§cB").map(|(_, c, s)| (c, s)).collect();
        assert_eq!(coloured, [('A', TextStyle { bold: true, ..TextStyle::default() }), ('B', TextStyle::default())]);
        // ... and contributes no width, no cell and no glyph.
        assert_eq!(text_cells("§cAB"), 2);
        assert_eq!(text_width("§cAB", 1), text_width("AB", 1));
        assert_eq!(
            first_px("§cAB", 100),
            "§cAB",
            "a format pair is never clipped mid-code"
        );
        assert_eq!(first_px("§cAB", glyph_advance('A') as usize), "§cA");
        assert_eq!(last_px("§cAB", glyph_advance('B') as usize), "B");

        // Unknown codes and a trailing lone `§` stay literal.
        let literal: Vec<char> = styled_chars("§z§").map(|(_, c, _)| c).collect();
        assert_eq!(literal, ['§', 'z', '§']);
        assert_eq!(
            text_width("§z", 1),
            glyph_advance('§') + glyph_advance('z'),
            "an unknown pair keeps both glyphs"
        );
    }

    /// `§l` reaches the wrap: a bold span fills the budget with its bold
    /// advance, so a wrapped row measures what it paints.
    #[test]
    fn formatted_runs_wrap_on_their_own_advance() {
        let _guard = font_lock();
        clear_text_metrics();
        let plain = glyph_advance('a') as usize;
        let bold = styled_advance(
            'a',
            TextStyle {
                bold: true,
                ..TextStyle::default()
            },
            1,
        ) as usize;
        assert_eq!(bold, plain + 1);
        assert_eq!(split_lines("§laaa", 3 * bold), ["§laaa"]);
        assert_eq!(
            split_lines("§laaa", 3 * bold - 1),
            ["§laa", "a"],
            "the row budget is the bold pen, so it breaks one pixel earlier"
        );
        assert_eq!(
            split_lines("aaa", 3 * bold),
            ["aaa"],
            "an unstyled run keeps the plain pen"
        );
        clear_text_metrics();
    }
}
