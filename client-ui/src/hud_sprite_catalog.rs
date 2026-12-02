// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla 1.21.1 HUD sprite-key catalog and the animations the HUD applies
//! to the health rows.
//!
//! `Gui$HeartType` is six families (`CONTAINER`, `NORMAL`, `POISIONED` —
//! vanilla's own spelling — `WITHERED`, `ABSORBING`, `FROZEN`) and
//! `a(boolean hardcore, boolean half,
//! boolean blinking)` selects one of the enum's eight `ResourceLocation`
//! fields. Hardcore is therefore an **orthogonal draw-time boolean**, not a
//! family: a poisoned hardcore player gets `hud/heart/poisoned_hardcore_*`,
//! never plain `hud/heart/hardcore_*`. This module owns that composition
//! rule, the archive inventory it has to cover, and the pure animation math
//! (blink cadence, regeneration bounce, low-health jitter) so the textured
//! and procedural paths cannot drift apart.
//!
//! It also carries the HUD sprite-key families `draw::hud_sprite_ids` does
//! not express — the Hunger food trio, the air-bursting twin and the
//! crosshair attack indicator — because their spelling has to live in one
//! place instead of being re-typed by each painter.

use crate::draw::hud_sprite_ids;
use crate::state::HeartStyle;
use std::fmt;

/// Sprite-id prefix every heart key shares.
const HUD_HEART_PREFIX: &str = "hud/heart/";

/// Capacity of one inline heart key. The longest archive key is
/// `hud/heart/absorbing_hardcore_half_blinking` at 42 bytes.
const HEART_KEY_MAX: usize = 48;

/// One `hud/heart/<name>` sprite id, composed instead of tabulated.
///
/// Vanilla composes these names from the same three booleans, so the HUD
/// composes them too: an inline buffer keeps [`HeartRow`] `Copy` (the row
/// painter resolves two rows per frame) without allocating per frame.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct HeartKey {
    buf: [u8; HEART_KEY_MAX],
    len: usize,
}

impl HeartKey {
    /// Empty key, ready for [`push`](Self::push).
    pub const fn empty() -> Self {
        Self {
            buf: [0; HEART_KEY_MAX],
            len: 0,
        }
    }

    /// Append one ASCII fragment of a sprite id.
    ///
    /// The buffer is sized for the longest key the archive can spell and a
    /// unit test walks the whole generated key space, so this assertion can
    /// only fire on a new family stem that outgrows it.
    pub fn push(&mut self, text: &str) {
        let end = self.len + text.len();
        assert!(
            end <= HEART_KEY_MAX,
            "heart sprite key {:?} exceeds {HEART_KEY_MAX} bytes",
            text
        );
        self.buf[self.len..end].copy_from_slice(text.as_bytes());
        self.len = end;
    }

    /// The sprite id, as the atlas binds it.
    pub fn as_str(&self) -> &str {
        let bytes = &self.buf[..self.len];
        // `push` copies whole `&str` fragments, so the buffer holds their
        // concatenation and is valid UTF-8 by construction. The error branch
        // keeps the longest valid prefix, so a fragment that broke that
        // invariant reads as a missing atlas sprite (see
        // [`HeartRow::present`]) instead of ending the frame.
        match std::str::from_utf8(bytes) {
            Ok(text) => text,
            Err(error) => std::str::from_utf8(&bytes[..error.valid_up_to()]).unwrap_or_default(),
        }
    }
}

impl fmt::Debug for HeartKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

impl fmt::Display for HeartKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// `hud/heart/container[_hardcore]` slot behind every health heart.
///
/// The container is the plain family's slot with the hardcore tint, so it is
/// derived from the flag alone — vanilla's `CONTAINER` and
/// `CONTAINER_HARDCORE` enum constants.
pub fn heart_container_key(hardcore: bool, blinking: bool) -> HeartKey {
    let mut key = HeartKey::empty();
    key.push(HUD_HEART_PREFIX);
    key.push("container");
    if hardcore {
        key.push("_hardcore");
    }
    if blinking {
        key.push("_blinking");
    }
    key
}

/// Vanilla `Gui$HeartType` fill families — the six enum constants minus the
/// container slot, which is never a fill.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HeartFamily {
    /// `hud/heart/full`, `hud/heart/half` and their hardcore twins.
    #[default]
    Normal,
    /// `hud/heart/poisoned_*` — Poison.
    Poisoned,
    /// `hud/heart/withered_*` — Wither.
    Withered,
    /// `hud/heart/frozen_*` — fully frozen (powder snow).
    Frozen,
    /// `hud/heart/absorbing_*` — the golden absorption band.
    Absorbing,
}

impl HeartFamily {
    /// Every fill family, in `Gui$HeartType` declaration order.
    pub const ALL: [Self; 5] = [
        Self::Normal,
        Self::Poisoned,
        Self::Withered,
        Self::Frozen,
        Self::Absorbing,
    ];

    /// Sprite-name stem: the family's `hud/heart/` prefix, empty for the
    /// plain family (vanilla `full` / `hardcore_full`).
    pub const fn stem(self) -> &'static str {
        match self {
            Self::Normal => "",
            Self::Poisoned => "poisoned_",
            Self::Withered => "withered_",
            Self::Frozen => "frozen_",
            Self::Absorbing => "absorbing_",
        }
    }

    /// `Gui$HeartType.a(hardcore, half, blinking)`'s sprite id for this
    /// family: `hud/heart/<stem>[hardcore_]<full|half>[_blinking]`.
    pub fn key(self, hardcore: bool, half: bool, blinking: bool) -> HeartKey {
        let mut key = HeartKey::empty();
        key.push(HUD_HEART_PREFIX);
        key.push(self.stem());
        if hardcore {
            key.push("hardcore_");
        }
        key.push(if half { "half" } else { "full" });
        if blinking {
            key.push("_blinking");
        }
        key
    }

    /// Fill family for an explicitly selected HUD [`HeartStyle`].
    ///
    /// [`HeartStyle::Hardcore`] is the legacy spelling of "normal hearts in
    /// a hardcore world": hardcore is a draw-time flag, so it resolves to
    /// the plain family and the caller applies
    /// [`heart_container_key`]/[`key`](Self::key)'s `hardcore` argument.
    pub const fn from_style(style: HeartStyle) -> Self {
        match style {
            HeartStyle::Normal | HeartStyle::Hardcore => Self::Normal,
            HeartStyle::Poisoned => Self::Poisoned,
            HeartStyle::Withered => Self::Withered,
            HeartStyle::Frozen => Self::Frozen,
        }
    }
}

/// Heart container behind the fills — the empty 9×9 slot.
///
/// Compatibility surface: the container is now derived from the hardcore
/// flag ([`heart_container_key`]), and only the mount row keeps a distinct
/// container family.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HeartContainer {
    /// `hud/heart/container` — survival and every effect family.
    #[default]
    Normal,
    /// `hud/heart/container_hardcore` — hardcore worlds.
    Hardcore,
    /// `hud/heart/vehicle_container` — the mount health row.
    Vehicle,
}

impl HeartContainer {
    /// Vanilla container key, with the `_blinking` twin for the damage blink.
    ///
    /// The archive ships no `hud/heart/vehicle_container_blinking`, and
    /// vanilla's mount row draws its three vehicle sprites directly, so the
    /// mount row ignores the blink.
    pub fn key(self, blinking: bool) -> HeartKey {
        match self {
            Self::Normal => heart_container_key(false, blinking),
            Self::Hardcore => heart_container_key(true, blinking),
            Self::Vehicle => vehicle_key("vehicle_container"),
        }
    }
}

/// `hud/heart/<name>` for the three keys the archive spells without a family
/// stem (`vehicle_container`, `vehicle_full`, `vehicle_half`).
fn vehicle_key(name: &str) -> HeartKey {
    let mut key = HeartKey::empty();
    key.push(HUD_HEART_PREFIX);
    key.push(name);
    key
}

/// Heart fill selector.
///
/// [`HeartFamily`] is the production spelling; this enum keeps the historic
/// per-family names working for hosts and tests that already speak them.
/// [`Self::Hardcore`] is `Normal` + the hardcore flag, and [`Self::Vehicle`]
/// is the mount trio, so neither widens the family set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HeartFill {
    /// `hud/heart/full` / `hud/heart/half` — plain red hearts.
    #[default]
    Normal,
    /// `hud/heart/poisoned_*` — Poison.
    Poisoned,
    /// `hud/heart/withered_*` — Wither.
    Withered,
    /// `hud/heart/frozen_*` — powdered-snow freezing.
    Frozen,
    /// `hud/heart/absorbing_*` — the golden absorption row.
    Absorbing,
    /// `hud/heart/hardcore_*` — plain hearts in a hardcore world.
    Hardcore,
    /// `hud/heart/vehicle_*` — the mount health row.
    Vehicle,
}

impl HeartFill {
    /// Fill family for a HUD [`HeartStyle`].
    pub const fn from_style(style: HeartStyle) -> Self {
        match style {
            HeartStyle::Normal => Self::Normal,
            HeartStyle::Poisoned => Self::Poisoned,
            HeartStyle::Withered => Self::Withered,
            HeartStyle::Frozen => Self::Frozen,
            HeartStyle::Hardcore => Self::Hardcore,
        }
    }

    /// Fill family this selector names, ignoring the hardcore/vehicle
    /// modifiers the key builders apply.
    pub const fn family(self) -> HeartFamily {
        match self {
            Self::Normal | Self::Hardcore | Self::Vehicle => HeartFamily::Normal,
            Self::Poisoned => HeartFamily::Poisoned,
            Self::Withered => HeartFamily::Withered,
            Self::Frozen => HeartFamily::Frozen,
            Self::Absorbing => HeartFamily::Absorbing,
        }
    }

    /// Vanilla fill key; `half` selects the half-heart sprite and
    /// `blinking` the damage-blink twin.
    pub fn key(self, half: bool, blinking: bool) -> HeartKey {
        if self == Self::Vehicle {
            return vehicle_key(if half { "vehicle_half" } else { "vehicle_full" });
        }
        self.family().key(self == Self::Hardcore, half, blinking)
    }
}

/// The three sprite keys one heart row draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeartRow {
    /// Empty slot drawn under every heart.
    pub container: HeartKey,
    /// Full-heart fill.
    pub full: HeartKey,
    /// Half-heart fill.
    pub half: HeartKey,
}

impl HeartRow {
    /// Whether the host atlas binds all three keys, so the row can render
    /// as Vanilla sprites instead of the procedural fallback.
    pub fn present(self, has: impl Fn(&str) -> bool) -> bool {
        has(self.container.as_str()) && has(self.full.as_str()) && has(self.half.as_str())
    }
}

/// Sprite keys for `container` + `fill` in the blinking or resting set.
pub fn heart_row(container: HeartContainer, fill: HeartFill, blinking: bool) -> HeartRow {
    if container == HeartContainer::Vehicle || fill == HeartFill::Vehicle {
        return vehicle_heart_row();
    }
    heart_row_for(
        fill.family(),
        container == HeartContainer::Hardcore || fill == HeartFill::Hardcore,
        blinking,
    )
}

/// `Gui.renderHeart`'s sprite trio for one family in one world mode.
pub fn heart_row_for(family: HeartFamily, hardcore: bool, blinking: bool) -> HeartRow {
    HeartRow {
        container: heart_container_key(hardcore, blinking),
        full: family.key(hardcore, false, blinking),
        half: family.key(hardcore, true, blinking),
    }
}

/// `Gui.renderVehicleHealth`'s sprite trio: three fixed keys, never tinted
/// by the world mode and never blinked.
pub fn vehicle_heart_row() -> HeartRow {
    HeartRow {
        container: vehicle_key("vehicle_container"),
        full: vehicle_key("vehicle_full"),
        half: vehicle_key("vehicle_half"),
    }
}

/// Every heart key the archive ships, in binding order — the inventory a
/// host packs so the HUD never needs a procedural fallback.
///
/// Provenance: the `assets/minecraft/textures/gui/sprites/hud/heart/` tree of
/// the pinned 1.21.1 client jar (47 entries, sha256
/// `499f6897…089b0c99`). The list is verified against the *generator* —
/// [`heart_container_key`], [`HeartFamily::key`] and
/// [`vehicle_heart_row`] — by `sprite_key_list_is_the_archive_inventory`, so
/// a family that outgrows the naming rule fails the test instead of
/// silently binding a key the archive does not ship.
pub const HEART_SPRITE_KEYS: [&str; 47] = [
    "hud/heart/container",
    "hud/heart/container_blinking",
    "hud/heart/container_hardcore",
    "hud/heart/container_hardcore_blinking",
    "hud/heart/vehicle_container",
    "hud/heart/vehicle_full",
    "hud/heart/vehicle_half",
    "hud/heart/full",
    "hud/heart/full_blinking",
    "hud/heart/half",
    "hud/heart/half_blinking",
    "hud/heart/hardcore_full",
    "hud/heart/hardcore_full_blinking",
    "hud/heart/hardcore_half",
    "hud/heart/hardcore_half_blinking",
    "hud/heart/poisoned_full",
    "hud/heart/poisoned_full_blinking",
    "hud/heart/poisoned_half",
    "hud/heart/poisoned_half_blinking",
    "hud/heart/poisoned_hardcore_full",
    "hud/heart/poisoned_hardcore_full_blinking",
    "hud/heart/poisoned_hardcore_half",
    "hud/heart/poisoned_hardcore_half_blinking",
    "hud/heart/withered_full",
    "hud/heart/withered_full_blinking",
    "hud/heart/withered_half",
    "hud/heart/withered_half_blinking",
    "hud/heart/withered_hardcore_full",
    "hud/heart/withered_hardcore_full_blinking",
    "hud/heart/withered_hardcore_half",
    "hud/heart/withered_hardcore_half_blinking",
    "hud/heart/frozen_full",
    "hud/heart/frozen_full_blinking",
    "hud/heart/frozen_half",
    "hud/heart/frozen_half_blinking",
    "hud/heart/frozen_hardcore_full",
    "hud/heart/frozen_hardcore_full_blinking",
    "hud/heart/frozen_hardcore_half",
    "hud/heart/frozen_hardcore_half_blinking",
    "hud/heart/absorbing_full",
    "hud/heart/absorbing_full_blinking",
    "hud/heart/absorbing_half",
    "hud/heart/absorbing_half_blinking",
    "hud/heart/absorbing_hardcore_full",
    "hud/heart/absorbing_hardcore_full_blinking",
    "hud/heart/absorbing_hardcore_half",
    "hud/heart/absorbing_hardcore_half_blinking",
];

/// All heart containers, for hosts and tests that walk the whole set.
pub const HEART_CONTAINERS: [HeartContainer; 3] = [
    HeartContainer::Normal,
    HeartContainer::Hardcore,
    HeartContainer::Vehicle,
];

/// All heart fills, for hosts and tests that walk the whole set.
pub const HEART_FILLS: [HeartFill; 7] = [
    HeartFill::Normal,
    HeartFill::Poisoned,
    HeartFill::Withered,
    HeartFill::Frozen,
    HeartFill::Absorbing,
    HeartFill::Hardcore,
    HeartFill::Vehicle,
];

// ---------------------------------------------------------------------------
// HUD sprite families outside the heart tree
// ---------------------------------------------------------------------------

/// `hud/air_bursting` — the last, partially filled air bubble.
pub const HUD_AIR_BURSTING: &str = "hud/air_bursting";

/// `hud/crosshair_attack_indicator_background` — 16×4 plate under the
/// crosshair while the attack is recharging.
pub const CROSSHAIR_ATTACK_INDICATOR_BACKGROUND: &str = "hud/crosshair_attack_indicator_background";

/// `hud/crosshair_attack_indicator_progress` — the 16×4 fill cropped to
/// `(attack strength * 17)` pixels.
pub const CROSSHAIR_ATTACK_INDICATOR_PROGRESS: &str = "hud/crosshair_attack_indicator_progress";

/// `hud/hotbar_attack_indicator_background` — the 18×18 plate
/// `Gui.renderItemHotbar` draws beside the hotbar in HOTBAR mode.
pub const HOTBAR_ATTACK_INDICATOR_BACKGROUND: &str = "hud/hotbar_attack_indicator_background";

/// `hud/hotbar_attack_indicator_progress` — the same 18×18 cell cropped to
/// its bottom `(int)(attack strength * 19)` rows.
pub const HOTBAR_ATTACK_INDICATOR_PROGRESS: &str = "hud/hotbar_attack_indicator_progress";

/// `Gui.renderFood`'s second food trio, bound while the Hunger mob effect is
/// up: `hud/food_{empty,half,full}_hunger` (`fhy.<clinit>` fields v/w/x).
///
/// The archive spells each one as the plain food id with the effect family
/// appended, so the trio is derived from [`hud_sprite_ids`] instead of
/// restating the paths. Returns `[empty, half, full]` to match the
/// [`HudState`](crate::state::HudState) hunger span.
pub fn hunger_food_keys() -> [String; 3] {
    [
        format!("{}_hunger", hud_sprite_ids::FOOD_EMPTY),
        format!("{}_hunger", hud_sprite_ids::FOOD_HALF),
        format!("{}_hunger", hud_sprite_ids::FOOD_FULL),
    ]
}

/// Ticks the damage blink stays visible after a hit. Vanilla stamps
/// `Gui#healthBlinkTime = tickCount + 20` whenever health drops.
pub const HEALTH_BLINK_TICKS: i64 = 20;

/// Blink cadence: vanilla takes the blinking twin while
/// `(healthBlinkTime - tickCount) / 3` is odd, so the container and hearts
/// flicker every third tick.
pub const BLINK_PERIOD_TICKS: i64 = 3;

/// Hit points at or below which vanilla jitters the hearts
/// (`Gui#renderHearts`), i.e. two hearts on the standard twenty-point bar.
pub const LOW_HEALTH_THRESHOLD: f32 = 4.0;

/// Vanilla spreads one regeneration sweep over `ceil(maxHealth + 5)` ticks.
pub const REGENERATION_SLACK_TICKS: f32 = 5.0;

/// Pixels the regeneration wave lifts the heart it currently crosses.
pub const REGENERATION_BOUNCE_PX: i32 = 1;

/// `Gui#renderPlayerHealth` reseeds its `RandomSource` with
/// `tickCount * 312871` on every frame.
pub const LOW_HEALTH_SEED_MULTIPLIER: i64 = 312_871;

/// Whether the blinking sprite twins are lit, given the ticks left on
/// vanilla's `healthBlinkTime` countdown.
pub const fn blink_visible(remaining_ticks: i64) -> bool {
    remaining_ticks > 0 && (remaining_ticks / BLINK_PERIOD_TICKS) % 2 == 1
}

/// Recover the blink countdown from the HUD damage-flash alpha.
///
/// The HUD snapshot carries the hurt flash as a `0.0..=1.0` alpha that
/// decays over the vanilla hurt timer; scaling it onto
/// [`HEALTH_BLINK_TICKS`] gives the same flicker the tick countdown would,
/// without the UI crate ever reading a clock. Non-finite alpha (or an
/// already faded flash) reads as `0`, i.e. no blink.
pub fn blink_ticks(hurt_alpha: f32) -> i64 {
    if !hurt_alpha.is_finite() {
        return 0;
    }
    let scaled = f64::from(hurt_alpha.clamp(0.0, 1.0)) * HEALTH_BLINK_TICKS as f64;
    scaled.round() as i64
}

/// Vanilla regeneration sweep period in ticks: `ceil(maxHealth + 5)`, with a
/// non-finite or non-positive maximum falling back to a full bar.
pub fn regeneration_window_ticks(max_health: f32) -> i64 {
    let max_health = if max_health.is_finite() && max_health > 0.0 {
        max_health
    } else {
        20.0
    };
    let window = f64::from(max_health) + f64::from(REGENERATION_SLACK_TICKS);
    window.ceil().max(1.0) as i64
}

/// Heart index (`0` = leftmost icon of the row) the regeneration wave lifts
/// at sweep position `sweep`, counted in half-hearts. Two sweep ticks share
/// one heart, so the wave steps one icon every second tick and walks the row
/// once per [`regeneration_window_ticks`] period. `-1` means "no heart" for
/// an empty row.
pub const fn regeneration_bounce_index(sweep: i64, icon_count: i32) -> i32 {
    if sweep < 0 || icon_count <= 0 {
        return -1;
    }
    ((sweep / 2) % icon_count as i64) as i32
}

/// Whether heart `icon_index` carries the one-pixel regeneration bounce.
pub const fn regeneration_bounces(sweep: i64, icon_index: i32, icon_count: i32) -> bool {
    regeneration_bounce_index(sweep, icon_count) == icon_index
}

// `java.util.Random` constants: the `Gui` HUD random is a
// `LegacyRandomSource`, i.e. exactly this 48-bit LCG.
const RANDOM_MULTIPLIER: i64 = 0x0005_DEEC_E66D;
const RANDOM_ADDEND: i64 = 0xB;
const RANDOM_MASK: i64 = (1 << 48) - 1;

/// The low-health heart jitter, as the vanilla RNG stream the HUD would draw
/// from on one tick.
///
/// Vanilla seeds `Gui.random` with `tickCount * 312871` and takes one
/// `nextInt(2)` per heart while it walks the row, so the whole row shifts by
/// zero or one pixel per heart. Reproducing the LCG keeps the bounce on the
/// same pixel Vanilla picks for that tick while staying a pure function of
/// the snapshot.
#[derive(Clone, Copy, Debug)]
pub struct HeartJitter {
    state: i64,
    enabled: bool,
}

impl HeartJitter {
    /// Jitter for `health_half_units` on phase tick `tick`. The vanilla gate
    /// is `health <= 4`, so a healthy player always gets zero offsets.
    pub fn new(tick: i64, health_half_units: f32) -> Self {
        let seed = tick.wrapping_mul(LOW_HEALTH_SEED_MULTIPLIER);
        Self {
            state: (seed ^ RANDOM_MULTIPLIER) & RANDOM_MASK,
            enabled: health_half_units <= LOW_HEALTH_THRESHOLD,
        }
    }

    /// Next vertical offset in `0..=1` pixels; draws advance the stream
    /// left to right across the row exactly like the vanilla loop.
    pub fn next_offset(&mut self) -> i32 {
        if !self.enabled {
            return 0;
        }
        self.state = self
            .state
            .wrapping_mul(RANDOM_MULTIPLIER)
            .wrapping_add(RANDOM_ADDEND)
            & RANDOM_MASK;
        let next_31 = (self.state >> 17) & 0x7FFF_FFFF;
        (((next_31 * 2) >> 31) & 1) as i32
    }
}

/// Per-frame heart animation state, resolved from the HUD snapshot by the
/// layout and consumed by the row painter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeartAnimation {
    /// Swap in the `_blinking` sprite twins (damage blink).
    pub blinking: bool,
    /// Regeneration sweep position in half-hearts while the wave is up.
    pub sweep: Option<i64>,
    /// Phase tick the low-health jitter draws from.
    pub jitter_tick: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every key the naming rule can spell, in binding order: the archive
    /// inventory [`HEART_SPRITE_KEYS`] has to match it exactly.
    fn generated_keys() -> Vec<String> {
        let mut keys = Vec::new();
        for hardcore in [false, true] {
            for blinking in [false, true] {
                keys.push(heart_container_key(hardcore, blinking).as_str().to_string());
            }
        }
        let vehicle = vehicle_heart_row();
        for key in [vehicle.container, vehicle.full, vehicle.half] {
            keys.push(key.as_str().to_string());
        }
        for family in HeartFamily::ALL {
            for hardcore in [false, true] {
                for half in [false, true] {
                    for blinking in [false, true] {
                        keys.push(family.key(hardcore, half, blinking).as_str().to_string());
                    }
                }
            }
        }
        keys
    }

    #[test]
    fn containers_cover_the_vanilla_families() {
        assert_eq!(
            HeartContainer::Normal.key(false).as_str(),
            "hud/heart/container"
        );
        assert_eq!(
            HeartContainer::Normal.key(true).as_str(),
            "hud/heart/container_blinking"
        );
        assert_eq!(
            HeartContainer::Hardcore.key(false).as_str(),
            "hud/heart/container_hardcore"
        );
        assert_eq!(
            HeartContainer::Hardcore.key(true).as_str(),
            "hud/heart/container_hardcore_blinking"
        );
        assert_eq!(
            HeartContainer::Vehicle.key(false).as_str(),
            "hud/heart/vehicle_container"
        );
        // The archive ships no vehicle blinking twin; vanilla's mount row
        // blits the resting sprite directly.
        assert_eq!(
            HeartContainer::Vehicle.key(true).as_str(),
            "hud/heart/vehicle_container"
        );
    }

    #[test]
    fn fills_cover_every_family_hardcore_half_and_blinking_twin() {
        for family in HeartFamily::ALL {
            for hardcore in [false, true] {
                let full = family.key(hardcore, false, false);
                let half = family.key(hardcore, true, false);
                let stem = if hardcore {
                    format!("{}hardcore_", family.stem())
                } else {
                    family.stem().to_string()
                };
                assert_eq!(full.as_str(), format!("hud/heart/{stem}full"));
                assert_eq!(half.as_str(), format!("hud/heart/{stem}half"));
                assert_eq!(
                    family.key(hardcore, false, true).as_str(),
                    format!("hud/heart/{stem}full_blinking")
                );
                assert_eq!(
                    family.key(hardcore, true, true).as_str(),
                    format!("hud/heart/{stem}half_blinking")
                );
            }
        }
    }

    #[test]
    fn hardcore_is_orthogonal_to_the_family() {
        // `Gui$HeartType.a(false, false, true)` on POISIONED must not fall
        // back to the plain hardcore fill: vanilla composes both facts.
        for (family, stem) in [
            (HeartFamily::Poisoned, "poisoned_"),
            (HeartFamily::Withered, "withered_"),
            (HeartFamily::Frozen, "frozen_"),
            (HeartFamily::Absorbing, "absorbing_"),
        ] {
            assert_eq!(
                family.key(true, false, false).as_str(),
                format!("hud/heart/{stem}hardcore_full"),
                "{family:?} keeps its tint in a hardcore world"
            );
            assert_eq!(
                family.key(true, true, true).as_str(),
                format!("hud/heart/{stem}hardcore_half_blinking")
            );
        }
        // The plain family is the only one whose hardcore form drops the
        // stem (`hardcore_full`, not `normal_hardcore_full`).
        assert_eq!(
            HeartFamily::Normal.key(true, false, false).as_str(),
            "hud/heart/hardcore_full"
        );
        // `HeartFill::Hardcore` is the legacy alias for exactly that pair.
        assert_eq!(
            HeartFill::Hardcore.key(false, false).as_str(),
            "hud/heart/hardcore_full"
        );
        assert_eq!(
            HeartFill::Hardcore.key(true, false).as_str(),
            "hud/heart/hardcore_half"
        );
    }

    #[test]
    fn heart_styles_map_onto_the_fill_families() {
        assert_eq!(HeartFill::from_style(HeartStyle::Normal), HeartFill::Normal);
        assert_eq!(
            HeartFill::from_style(HeartStyle::Poisoned),
            HeartFill::Poisoned
        );
        assert_eq!(
            HeartFill::from_style(HeartStyle::Withered),
            HeartFill::Withered
        );
        assert_eq!(HeartFill::from_style(HeartStyle::Frozen), HeartFill::Frozen);
        assert_eq!(
            HeartFill::from_style(HeartStyle::Hardcore),
            HeartFill::Hardcore
        );
        // The style maps onto the *family* without widening it.
        assert_eq!(
            HeartFamily::from_style(HeartStyle::Hardcore),
            HeartFamily::Normal
        );
        assert_eq!(HeartFill::family(HeartFill::Hardcore), HeartFamily::Normal);
        assert_eq!(HeartFill::family(HeartFill::Frozen), HeartFamily::Frozen);
    }

    #[test]
    fn sprite_key_list_is_the_archive_inventory() {
        let expected = generated_keys();
        assert_eq!(expected.len(), HEART_SPRITE_KEYS.len());
        let mut sorted_expected = expected.clone();
        sorted_expected.sort_unstable();
        let mut listed: Vec<String> = HEART_SPRITE_KEYS.iter().map(|k| (*k).to_string()).collect();
        listed.sort_unstable();
        assert_eq!(listed, sorted_expected);

        // No duplicate bindings: a host packs each rectangle exactly once.
        let mut unique = listed.clone();
        unique.dedup();
        assert_eq!(unique.len(), listed.len());

        // The archive ships no fabricated keys: every blinking twin belongs
        // to a family, and the only non-blinking vehicle keys are the trio.
        let vehicle: Vec<&str> = HEART_SPRITE_KEYS
            .iter()
            .copied()
            .filter(|key| key.contains("vehicle"))
            .collect();
        assert_eq!(
            vehicle,
            vec![
                "hud/heart/vehicle_container",
                "hud/heart/vehicle_full",
                "hud/heart/vehicle_half",
            ]
        );

        // Every generated key fits the inline buffer the painter uses.
        for key in &expected {
            assert!(key.len() <= HEART_KEY_MAX, "{key} is too long");
        }
    }

    #[test]
    fn vehicle_row_ignores_the_blink() {
        let row = vehicle_heart_row();
        assert_eq!(row.container.as_str(), "hud/heart/vehicle_container");
        assert_eq!(row.full.as_str(), "hud/heart/vehicle_full");
        assert_eq!(row.half.as_str(), "hud/heart/vehicle_half");
        assert_eq!(
            HeartFill::Vehicle.key(false, true).as_str(),
            HeartFill::Vehicle.key(false, false).as_str()
        );
    }

    #[test]
    fn heart_rows_pair_the_requested_container_and_fill() {
        let row = heart_row(HeartContainer::Hardcore, HeartFill::Hardcore, false);
        assert_eq!(row.container.as_str(), "hud/heart/container_hardcore");
        assert_eq!(row.full.as_str(), "hud/heart/hardcore_full");
        assert_eq!(row.half.as_str(), "hud/heart/hardcore_half");

        // Hardcore is carried onto the family's own sprites.
        let poisoned = heart_row(HeartContainer::Hardcore, HeartFill::Poisoned, false);
        assert_eq!(poisoned.full.as_str(), "hud/heart/poisoned_hardcore_full");
        assert_eq!(poisoned.half.as_str(), "hud/heart/poisoned_hardcore_half");

        let blinking = heart_row(HeartContainer::Normal, HeartFill::Absorbing, true);
        assert_eq!(blinking.container.as_str(), "hud/heart/container_blinking");
        assert_eq!(blinking.full.as_str(), "hud/heart/absorbing_full_blinking");
        assert_eq!(blinking.half.as_str(), "hud/heart/absorbing_half_blinking");

        let vehicle = heart_row(HeartContainer::Vehicle, HeartFill::Vehicle, true);
        assert_eq!(vehicle, vehicle_heart_row());

        assert!(row.present(|key| key.starts_with("hud/heart/")));
        assert!(!row.present(|key| key != "hud/heart/container_hardcore"));
    }

    #[test]
    fn hunger_food_trio_is_the_archive_spelling() {
        assert_eq!(
            hunger_food_keys(),
            [
                "hud/food_empty_hunger".to_string(),
                "hud/food_half_hunger".to_string(),
                "hud/food_full_hunger".to_string(),
            ]
        );
    }

    #[test]
    fn blink_follows_the_vanilla_three_tick_cadence() {
        // (20 / 3, 19 / 3, ...) alternating odd/even quotients.
        assert!(!blink_visible(0));
        assert!(!blink_visible(-3));
        for remaining in 1..=20i64 {
            assert_eq!(
                blink_visible(remaining),
                (remaining / BLINK_PERIOD_TICKS) % 2 == 1,
                "remaining {remaining}"
            );
        }
        // Twenty ticks of countdown lights the blink on and off.
        let lit: Vec<i64> = (1..=20i64).filter(|r| blink_visible(*r)).collect();
        assert_eq!(lit, vec![3, 4, 5, 9, 10, 11, 15, 16, 17]);
    }

    #[test]
    fn blink_countdown_reads_the_damage_flash() {
        assert_eq!(blink_ticks(1.0), HEALTH_BLINK_TICKS);
        assert_eq!(blink_ticks(0.5), 10);
        assert_eq!(blink_ticks(0.0), 0);
        assert_eq!(blink_ticks(-1.0), 0);
        assert_eq!(blink_ticks(4.0), HEALTH_BLINK_TICKS);
        assert_eq!(blink_ticks(f32::NAN), 0);
        assert_eq!(blink_ticks(f32::INFINITY), 0);
        // A full flash starts lit (20 / 3 = 6, even) and the fade flickers.
        assert!(!blink_visible(blink_ticks(1.0)));
        assert!(blink_visible(blink_ticks(0.5)));
    }

    #[test]
    fn regeneration_window_matches_the_vanilla_period() {
        assert_eq!(regeneration_window_ticks(20.0), 25);
        assert_eq!(regeneration_window_ticks(10.0), 15);
        assert_eq!(regeneration_window_ticks(7.5), 13);
        // Non-finite / non-positive maxima fall back to a full bar.
        assert_eq!(regeneration_window_ticks(f32::NAN), 25);
        assert_eq!(regeneration_window_ticks(0.0), 25);
    }

    #[test]
    fn regeneration_bounce_walks_one_heart_every_two_ticks() {
        assert_eq!(regeneration_bounce_index(0, 10), 0);
        assert_eq!(regeneration_bounce_index(1, 10), 0);
        assert_eq!(regeneration_bounce_index(2, 10), 1);
        assert_eq!(regeneration_bounce_index(3, 10), 1);
        assert_eq!(regeneration_bounce_index(18, 10), 9);
        // The sweep wraps instead of running off the row.
        assert_eq!(regeneration_bounce_index(20, 10), 0);
        assert_eq!(regeneration_bounce_index(24, 10), 2);
        // Empty rows and out-of-range sweeps never lift a heart.
        assert_eq!(regeneration_bounce_index(5, 0), -1);
        assert_eq!(regeneration_bounce_index(-1, 10), -1);
        assert!(!regeneration_bounces(-1, 0, 10));
        assert!(regeneration_bounces(4, 2, 10));
        assert!(!regeneration_bounces(4, 3, 10));
    }

    #[test]
    fn low_health_jitter_is_vanilla_seeded_and_gated() {
        // Above four hit points every heart stays put whatever the tick.
        for tick in [0, 1, 7, 1_000] {
            let mut jitter = HeartJitter::new(tick, LOW_HEALTH_THRESHOLD + 1.0);
            for _ in 0..10 {
                assert_eq!(jitter.next_offset(), 0);
            }
        }

        // At or below four the stream is the vanilla LCG: deterministic per
        // tick, in 0..=1, and different ticks pick different patterns.
        let sample = |tick: i64| {
            let mut jitter = HeartJitter::new(tick, 4.0);
            (0..10).map(|_| jitter.next_offset()).collect::<Vec<_>>()
        };
        let first = sample(0);
        assert_eq!(first, sample(0));
        assert!(first.iter().all(|offset| (0..=1).contains(offset)));
        assert_ne!(first, sample(1));
        assert!(first.contains(&1), "jitter must move");

        // `java.util.Random(0).nextInt(2)` sequence, pinned so the LCG can
        // not silently drift away from the vanilla stream.
        let mut reference = HeartJitter::new(0, 4.0);
        let pinned: Vec<i32> = (0..8).map(|_| reference.next_offset()).collect();
        assert_eq!(pinned, vec![1, 1, 0, 1, 1, 0, 1, 0]);
    }
}
