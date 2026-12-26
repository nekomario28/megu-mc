// SPDX-License-Identifier: LGPL-3.0-or-later
//! Camera owners: perspective/FOV modifiers, hurt tilt, view bob, spectator fly, the ray probes and LOD distance policy.

use super::*;

/// Distant-LOD columns re-meshed per frame from the ring geometry cache. The
/// old rebuild decoded and emitted every stored column synchronously, so one
/// chunk border cost milliseconds; a bounded batch spreads a crossing (and a
/// dimension-scale column arrival) across frames without dropping columns.
pub(in crate::window) const LOD_COLUMN_MESH_BUDGET: usize = 24;

/// Camera movement, in chunk columns, that refreshes the LOD ring even when no
/// column arrived — the distance tiers only reclassify once the camera has
/// moved far enough to matter.
pub(in crate::window) const LOD_REFRESH_CAMERA_CHUNKS: i32 = 2;

/// Vanilla `Camera.getMaxZoom(4.0)`: the third-person pull-back distance
/// before the corner sweep clips it.
pub(in crate::window) const THIRD_PERSON_DISTANCE: f32 = 4.0;

/// Inflated eye AABB of the `getMaxZoom` corner rays (`±0.1` per axis).
pub(in crate::window) const CAMERA_ZOOM_CORNER_INSET: f32 = 0.1;

/// `AbstractClientPlayer.getFieldOfViewModifier` factors, in vanilla order.
pub(in crate::window) const FLYING_FOV_BOOST: f32 = 1.1;

/// The vanilla sprint speed modifier (`ADD_MULTIPLIED_TOTAL 0.3` on
/// `Attributes.MOVEMENT_SPEED`) as a ratio step; sprint is a movement-speed
/// attribute change, so it rides the speed row instead of a private FOV term.
pub(in crate::window) const SPRINT_SPEED_RATIO_STEP: f32 = 0.3;

/// `getTicksUsingItem()` a full bow draw takes.
pub(in crate::window) const BOW_FOV_DRAW_TICKS: f32 = 20.0;

/// The bow-draw FOV pull-in at a full draw.
pub(in crate::window) const BOW_FOV_DRAW_SHRINK: f32 = 0.15;

/// A first-person spyglass scope pins the FOV modifier to `0.1`.
pub(in crate::window) const SPYGLASS_FOV_MODIFIER: f32 = 0.1;

/// `GameRenderer.tick`'s modifier smoothing: `fov += (target - fov) * 0.5F`.
pub(in crate::window) const FOV_MODIFIER_SMOOTHING_STEP: f32 = 0.5;

/// `GameRenderer.tick` clamps the smoothed modifier into this range, which
/// is what bounds the rendered FOV.
pub(in crate::window) const FOV_MODIFIER_MIN: f32 = 0.1;

pub(in crate::window) const FOV_MODIFIER_MAX: f32 = 1.5;

/// `Options.<init>` builds `options.fov` as
/// `new OptionInstance.IntRange(30, 110)` with a `bipush 70` default, and
/// `GameRenderer.getFov` reads it through `Integer.intValue()`. The setting is
/// therefore an integer degree count over that closed range — the modifier is
/// what lifts the rendered FOV past it, never a wider setting.
pub(in crate::window) const FOV_OPTION_MIN_DEG: f32 = 30.0;

pub(in crate::window) const FOV_OPTION_MAX_DEG: f32 = 110.0;

/// `GameRenderer.getFov`'s water/lava pull-in (`0.85714287F`, i.e. `6/7`).
pub(in crate::window) const WATER_FOV_MODIFIER: f32 = 6.0 / 7.0;

/// `Math.min(deathTime + partialTick, 20.0F)` in `GameRenderer.getFov`.
pub(in crate::window) const DEATH_FOV_MAX_TICKS: f32 = 20.0;

/// The `500.0F` in `GameRenderer.getFov`'s death zoom divisor.
pub(in crate::window) const DEATH_FOV_DIVISOR_SCALE: f32 = 500.0;

/// Vanilla `Entity.turn`'s pitch limit (`Mth.clamp(xRot, -90.0F, 90.0F)`).
pub(in crate::window) const VANILLA_PITCH_LIMIT_DEG: f32 = 90.0;

/// Vanilla `Options.fovEffectScale` default — the accessibility percent slider
/// `Options.<init>` registers as `Codec.doubleRange(0.0, 1.0)` with a `dconst_1`
/// default (`Options.java:1046`). `1.0` keeps the full `getFieldOfViewModifier`
/// swing, `0.0` pins the setting FOV. Not `Options.screenEffectScale`
/// (`Options.java:1027`), which feeds the nausea overlay instead.
pub(in crate::window) const DEFAULT_FOV_EFFECT_SCALE: f32 = 1.0;

/// Vanilla `GameRenderer.bobHurt` peak tilt (`f * 14.0F`).
pub(in crate::window) const HURT_TILT_PEAK_DEG: f32 = 14.0;

/// Vanilla `Options.damageTiltStrength` default.
pub(in crate::window) const DEFAULT_DAMAGE_TILT_STRENGTH: f32 = 1.0;

/// Vanilla `Minecraft.rightClickDelay`: four game ticks between held uses.
pub(in crate::window) const RIGHT_CLICK_DELAY_TICKS: u32 = 4;

/// One vanilla game tick in seconds — the frame clock folds into 20 Hz steps.
pub(in crate::window) const GAME_TICK_SECS: f32 = 0.05;

/// Ceiling on the held-use clock; vanilla saturates the bow draw at 20 ticks.
pub(in crate::window) const MAX_USE_HOLD_SECS: f32 = 5.0;

/// The three Minecraft camera views in F5 cycling order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CameraMode {
    #[default]
    FirstPerson,
    ThirdPersonBack,
    ThirdPersonFront,
}

/// The frame's vanilla FOV environment: `AbstractClientPlayer`
/// `.getFieldOfViewModifier` inputs, plus the two camera-derived terms
/// `GameRenderer.getFov` applies outside that modifier (the water/lava
/// pull-in and the death zoom). Rows run in the bytecode's order: creative
/// flight, the movement-speed attribute (speed/slowness and sprint), an
/// in-progress bow draw, the first-person spyglass, then the
/// `fovEffectScale` lerp.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FovModifierInputs {
    /// `Abilities.flying` — the creative-flight `*1.1`.
    pub flying: bool,
    /// `Attributes.MOVEMENT_SPEED` relative to the ability's walking speed
    /// before the sprint modifier: `1.0` is an unmodified player.
    pub movement_speed_ratio: f32,
    /// `LocalPlayer.isSprinting()` — the `ADD_MULTIPLIED_TOTAL 0.3` speed
    /// modifier, i.e. the vanilla `1.3` ratio and its `1.15` FOV row.
    pub sprinting: bool,
    /// `LivingEntity.getTicksUsingItem()` while [`Self::bow_drawn`] holds.
    pub bow_draw_ticks: f32,
    /// A bow is being drawn right now.
    pub bow_drawn: bool,
    /// First-person spyglass scope.
    pub spyglass_scoped: bool,
    /// `Options.fovEffectScale`; the modifier is lerped from `1.0`, so a
    /// `0.0` slider pins the setting FOV.
    pub fov_effect_scale: f32,
    /// `Camera.getFluidInCamera()` is water or lava — `GameRenderer.getFov`
    /// scales the FOV by `6/7` for either.
    pub submerged: bool,
    /// `LivingEntity.deathTime` (`0.0` while alive) — the death zoom divisor.
    pub death_ticks: f32,
}

impl Default for FovModifierInputs {
    fn default() -> Self {
        Self {
            flying: false,
            movement_speed_ratio: 1.0,
            sprinting: false,
            bow_draw_ticks: 0.0,
            bow_drawn: false,
            spyglass_scoped: false,
            fov_effect_scale: DEFAULT_FOV_EFFECT_SCALE,
            submerged: false,
            death_ticks: 0.0,
        }
    }
}

/// Ordered `FovPipeline`: `AbstractClientPlayer.getFieldOfViewModifier`
/// followed by `GameRenderer`'s screen-effect lerp. Every row multiplies
/// into the running modifier; a scoped spyglass returns `0.1` before any
/// other row — vanilla returns it ahead of the `fovEffectScale` lerp, so
/// the accessibility scale never softens the scope — and the final
/// `Mth.lerp(fovEffectScale, 1.0, modifier)` folds the scale in so `0.0`
/// leaves the FOV untouched.
pub(in crate::window) fn compute_vanilla_fov_modifier(inputs: &FovModifierInputs) -> f32 {
    if inputs.spyglass_scoped {
        return SPYGLASS_FOV_MODIFIER;
    }
    let mut modifier = 1.0f32;
    if inputs.flying {
        modifier *= FLYING_FOV_BOOST;
    }
    let mut speed = if inputs.movement_speed_ratio.is_finite() {
        inputs.movement_speed_ratio.max(0.0)
    } else {
        1.0
    };
    if inputs.sprinting {
        // Vanilla `SPEED_MODIFIER_SPRINTING` is `ADD_MULTIPLIED_TOTAL` (+0.30),
        // so sprinting scales the attribute speed multiplicatively (`* 1.3`).
        speed *= 1.0 + SPRINT_SPEED_RATIO_STEP;
    }
    modifier *= (speed + 1.0) * 0.5;
    // Vanilla falls back to a neutral modifier when the walking speed is
    // zero or the row produced a non-finite value.
    if !modifier.is_finite() {
        modifier = 1.0;
    }
    if inputs.bow_drawn {
        let draw = if inputs.bow_draw_ticks.is_finite() {
            (inputs.bow_draw_ticks / BOW_FOV_DRAW_TICKS).clamp(0.0, 1.0)
        } else {
            0.0
        };
        modifier *= 1.0 - draw * draw * BOW_FOV_DRAW_SHRINK;
    }
    let scale = finite_clamp(inputs.fov_effect_scale, DEFAULT_FOV_EFFECT_SCALE, 0.0, 1.0);
    let lerped = 1.0 + (modifier - 1.0) * scale;
    if lerped.is_finite() {
        lerped
    } else {
        1.0
    }
}

/// `GameRenderer.getFov`'s `6/7` water/lava pull-in, folded through
/// `Options.fovEffectScale` so `0.0` leaves the setting FOV alone.
pub(in crate::window) fn vanilla_fluid_fov_modifier(submerged: bool, fov_effect_scale: f32) -> f32 {
    if !submerged {
        return 1.0;
    }
    let scale = finite_clamp(fov_effect_scale, DEFAULT_FOV_EFFECT_SCALE, 0.0, 1.0);
    1.0 + (WATER_FOV_MODIFIER - 1.0) * scale
}

/// The two `FogType` values `Camera.getFluidInCamera` reports that
/// `GameRenderer.getFov` pulls the FOV in for. The bytecode tests
/// `fluid == epg.a || fluid == epg.b`, and `FogType` declares `a` = `LAVA`,
/// `b` = `WATER`, `c` = `POWDER_SNOW`, `d` = `NONE`, so a powder-snow camera
/// keeps its own fog without touching the FOV.
pub(in crate::window) fn fov_row_submerged(fluid: CameraFluid) -> bool {
    matches!(fluid, CameraFluid::Water | CameraFluid::Lava)
}

/// `GameRenderer.getFov`'s death zoom:
/// `d /= (1 - 500 / (min(deathTime + partialTick, 20) + 500)) * 2 + 1`.
/// `0.0` ticks (alive) returns `1.0`.
pub(in crate::window) fn vanilla_death_fov_divisor(death_ticks: f32) -> f32 {
    if !death_ticks.is_finite() || death_ticks <= 0.0 {
        return 1.0;
    }
    let ticks = death_ticks.min(DEATH_FOV_MAX_TICKS);
    let divisor = (1.0 - DEATH_FOV_DIVISOR_SCALE / (ticks + DEATH_FOV_DIVISOR_SCALE)) * 2.0 + 1.0;
    if divisor.is_finite() && divisor > 0.0 {
        divisor
    } else {
        1.0
    }
}

/// `GameRenderer.bobHurt` camera tilt, split onto the two axes a yaw/pitch
/// camera can carry: a roll around the view axis and a pitch bend.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HurtTilt {
    /// Roll around the view axis, radians.
    pub roll_rad: f32,
    /// Pitch offset added to the view pitch, degrees.
    pub pitch_deg: f32,
}

/// Vanilla `GameRenderer.bobHurt` death-time Z roll:
/// `Axis.ZP.rotationDegrees(40.0 - 8000.0 / (d + 200.0))` with `d =
/// min(deathTime, 20.0)`, converted to the camera's view-axis radians.
pub(in crate::window) fn vanilla_death_roll_rad(death_ticks: f32) -> f32 {
    if !death_ticks.is_finite() || death_ticks <= 0.0 {
        return 0.0;
    }
    let d = death_ticks.min(DEATH_FOV_MAX_TICKS);
    (40.0 - 8000.0 / (d + 200.0)).to_radians()
}

/// Vanilla `GameRenderer.bobHurt` for the local player: the hurt pose is
/// `Y(-hurtYaw) · Z(-tilt) · Y(hurtYaw)` with `tilt = sin(f⁴ · π) · 14°`
/// over the 10-tick hurt animation and `f = hurtTime / hurtDuration`.
/// Split around the attack direction, the in-plane part becomes a roll and
/// the perpendicular part a pitch bend, so a hit from dead ahead rolls the
/// screen and a side hit tips it.
pub(in crate::window) fn compute_hurt_tilt(
    progress: f32,
    camera_yaw_deg: f32,
    hurt_yaw_deg: f32,
    damage_tilt_strength: f32,
) -> HurtTilt {
    if !progress.is_finite()
        || progress <= 0.0
        || !camera_yaw_deg.is_finite()
        || !hurt_yaw_deg.is_finite()
    {
        return HurtTilt::default();
    }
    let strength = finite_clamp(damage_tilt_strength, DEFAULT_DAMAGE_TILT_STRENGTH, 0.0, 1.0);
    let f = progress.min(1.0);
    let tick = f * f * f * f * std::f32::consts::PI;
    let tilt_deg = tick.sin() * HURT_TILT_PEAK_DEG * strength;
    if strength == 0.0 || !tilt_deg.is_finite() {
        return HurtTilt::default();
    }
    let (sin, cos) = (hurt_yaw_deg - camera_yaw_deg).to_radians().sin_cos();
    HurtTilt {
        // Vanilla rolls `ZP` by `-tilt` about the attack direction.
        roll_rad: (-tilt_deg).to_radians() * cos,
        pitch_deg: (-tilt_deg) * sin,
    }
}

/// Vanilla `Minecraft.rightClickDelay`: a held use re-runs `startUseItem`
/// every four game ticks, measured on the 20 Hz clock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::window) struct RightClickDelay {
    pub(in crate::window) remaining_ticks: u32,
}

impl RightClickDelay {
    /// Vanilla `startUseItem`'s tail: `this.rightClickDelay = 4`.
    pub(in crate::window) fn on_start_use(&mut self) {
        self.remaining_ticks = RIGHT_CLICK_DELAY_TICKS;
    }

    /// Releasing the button clears the gate so the next press fires at once.
    #[cfg(test)]
    pub(in crate::window) fn on_release(&mut self) {
        self.remaining_ticks = 0;
    }

    /// One 20 Hz tick of `Minecraft.tick`'s
    /// `if (rightClickDelay > 0) --rightClickDelay;` — `true` means the held
    /// use should run again this tick.
    pub(in crate::window) fn tick(&mut self) -> bool {
        self.remaining_ticks = self.remaining_ticks.saturating_sub(1);
        self.remaining_ticks == 0
    }
}

/// Vanilla `Camera.getMaxZoom`: sweep the eight `±0.1` eye-AABB corner rays
/// along `back_dir` and stop at the nearest solid voxel, so the
/// third-person camera clips against walls instead of phasing through
/// them. Returns a distance in `0..=max_dist`.
pub(in crate::window) fn camera_max_zoom(
    eye: [f32; 3],
    back_dir: [f32; 3],
    max_dist: f32,
    is_solid: impl Fn([i32; 3]) -> bool,
) -> f32 {
    if !max_dist.is_finite() || max_dist <= 0.0 || eye.iter().any(|axis| !axis.is_finite()) {
        return 0.0;
    }
    let length =
        (back_dir[0] * back_dir[0] + back_dir[1] * back_dir[1] + back_dir[2] * back_dir[2]).sqrt();
    if !length.is_finite() || length <= f32::EPSILON {
        return max_dist;
    }
    let dir = [
        back_dir[0] / length,
        back_dir[1] / length,
        back_dir[2] / length,
    ];
    let mut limit = max_dist;
    // The eight AABB corners: every `±inset` combination of the three axes.
    for sign_x in [-CAMERA_ZOOM_CORNER_INSET, CAMERA_ZOOM_CORNER_INSET] {
        for sign_y in [-CAMERA_ZOOM_CORNER_INSET, CAMERA_ZOOM_CORNER_INSET] {
            for sign_z in [-CAMERA_ZOOM_CORNER_INSET, CAMERA_ZOOM_CORNER_INSET] {
                let start = [eye[0] + sign_x, eye[1] + sign_y, eye[2] + sign_z];
                if let Some(hit) = voxel_ray_distance(start, dir, limit, &is_solid) {
                    limit = hit;
                }
            }
        }
    }
    limit.clamp(0.0, max_dist)
}

/// Amanatides–Woo voxel traversal behind one `getMaxZoom` corner ray: the
/// exact distance to the face of the first solid voxel inside `max_dist`.
pub(in crate::window) fn voxel_ray_distance(
    start: [f32; 3],
    dir: [f32; 3],
    max_dist: f32,
    is_solid: impl Fn([i32; 3]) -> bool,
) -> Option<f32> {
    let mut cell = [
        start[0].floor() as i32,
        start[1].floor() as i32,
        start[2].floor() as i32,
    ];
    let mut step = [0i32; 3];
    let mut t_max = [f32::INFINITY; 3];
    let mut t_delta = [f32::INFINITY; 3];
    for axis in 0..3 {
        let d = dir[axis];
        if d.abs() <= f32::EPSILON {
            continue;
        }
        step[axis] = if d > 0.0 { 1 } else { -1 };
        let boundary = if d > 0.0 {
            (cell[axis] + 1) as f32
        } else {
            cell[axis] as f32
        };
        t_max[axis] = (boundary - start[axis]) / d;
        t_delta[axis] = (1.0 / d).abs();
    }
    let mut t = 0.0f32;
    loop {
        if is_solid(cell) {
            return Some(t.clamp(0.0, max_dist));
        }
        let axis = if t_max[0] <= t_max[1] && t_max[0] <= t_max[2] {
            0
        } else if t_max[1] <= t_max[2] {
            1
        } else {
            2
        };
        if !t_max[axis].is_finite() {
            return None;
        }
        t = t_max[axis];
        if t > max_dist {
            return None;
        }
        t_max[axis] += t_delta[axis];
        cell[axis] += step[axis];
    }
}

/// Window-independent input and projection state. The player's camera stays
/// at the eye position for movement/network updates in every view mode.
#[derive(Clone, Debug)]
pub struct CameraController {
    pub(in crate::window) mode: CameraMode,
    zoom: ZoomState,
    base_fov_deg: f32,
    /// Vanilla slider percent / 100: `1.0` is the vanilla `100 %` default,
    /// i.e. the raw `Options.sensitivity` value `0.5` ([`Self::mouse_option`]).
    sensitivity_percent: f32,
    /// `GameRenderer.fov` — `getFieldOfViewModifier` smoothed by
    /// [`Self::tick`] and clamped to `FOV_MODIFIER_MIN..=FOV_MODIFIER_MAX`.
    fov_modifier: f32,
    /// `GameRenderer.oldFov` — the previous tick's value, so the rendered FOV
    /// can lerp across the current tick's partial time.
    old_fov_modifier: f32,
    /// Seconds elapsed inside the current 20 Hz smoothing tick.
    ///
    /// Only the session-less [`Self::tick`] advances it: every live frame goes
    /// through [`Self::tick_on_session_clock`], which *latches* the session's
    /// own partial tick here, so the FOV lerp and the world it describes share
    /// one clock and cannot drift apart.
    fov_tick_phase: f32,
    /// `true` when the frame's pose writer installed `GpuApp::camera_eye_f64`
    /// as the exact `f64` eye pose. A `f32`-magnitude tolerance cannot answer
    /// that question — at `x = 3e7` a block is below `f32`'s resolution, so any
    /// epsilon either clips the pose or lets a stale eye through, and the
    /// threshold crossing is the shimmer — so the writer states it here and
    /// [`GpuApp::session_view_camera_precise`] pairs it with the exact
    /// `camera.position == eye as f32` identity.
    pose_eye_is_precise: bool,
    fov_inputs: FovModifierInputs,
}

impl Default for CameraController {
    fn default() -> Self {
        Self::new(70.0, 1.0, 4.0)
    }
}

impl CameraController {
    /// `sensitivity` is the UI slider percent divided by 100 (`1.0` = the
    /// vanilla `100 %` default); the raw vanilla option is half of it.
    pub fn new(fov_deg: f32, sensitivity: f32, zoom_divisor: f32) -> Self {
        let mut controller = Self {
            mode: CameraMode::FirstPerson,
            // Keep ZoomState's base constant so changing FOV mid-zoom does
            // not reset the current interpolated zoom factor.
            zoom: ZoomState::with_zoom_divisor(1.0, zoom_divisor),
            base_fov_deg: 70.0,
            sensitivity_percent: 1.0,
            fov_modifier: 1.0,
            old_fov_modifier: 1.0,
            fov_tick_phase: 0.0,
            pose_eye_is_precise: false,
            fov_inputs: FovModifierInputs::default(),
        };
        controller.apply_settings(fov_deg, sensitivity, zoom_divisor);
        controller
    }

    pub fn mode(&self) -> CameraMode {
        self.mode
    }

    pub fn cycle_mode(&mut self) -> CameraMode {
        self.mode = match self.mode {
            CameraMode::FirstPerson => CameraMode::ThirdPersonBack,
            CameraMode::ThirdPersonBack => CameraMode::ThirdPersonFront,
            CameraMode::ThirdPersonFront => CameraMode::FirstPerson,
        };
        self.mode
    }

    /// Apply live settings while retaining the current zoom transition.
    /// `sensitivity` is the UI slider percent / 100 (see [`Self::new`]).
    pub fn apply_settings(&mut self, fov_deg: f32, sensitivity: f32, zoom_divisor: f32) {
        self.base_fov_deg = finite_clamp(fov_deg, 70.0, FOV_OPTION_MIN_DEG, FOV_OPTION_MAX_DEG);
        self.sensitivity_percent = finite_clamp(sensitivity, 1.0, 0.01, 10.0);
        self.zoom.set_zoom_divisor(zoom_divisor);
    }

    pub fn base_fov_deg(&self) -> f32 {
        self.base_fov_deg
    }

    pub fn base_sensitivity(&self) -> f32 {
        self.sensitivity_percent
    }

    /// Raw vanilla `Options.sensitivity` value behind the slider
    /// (`0.05..=1.0`): the percent the options screen prints is `2 ×` this,
    /// so the `100 %` default is `0.5`.
    pub fn mouse_option(&self) -> f32 {
        (self.sensitivity_percent * 0.5).clamp(0.0, 1.0)
    }

    /// Degrees of yaw/pitch one mouse pixel turns the camera — vanilla's
    /// `1.2 × (option × 0.6 + 0.2)³` curve for this slider position.
    pub fn mouse_deg_per_px(&self) -> f32 {
        vanilla_mouse_deg_per_px(self.mouse_option())
    }

    pub fn zoom_divisor(&self) -> f32 {
        self.zoom.zoom_divisor()
    }

    pub fn set_zoomed(&mut self, held: bool) {
        self.zoom.set_zoomed(held);
    }

    /// Disabling smoothing makes zoom snap at the next frame update.
    pub fn set_smooth_zoom(&mut self, enabled: bool) {
        self.zoom.set_smoothing_rate(if enabled {
            DEFAULT_ZOOM_SMOOTHING_RATE
        } else {
            10_000.0
        });
    }

    pub fn is_zoomed(&self) -> bool {
        self.zoom.is_zoomed()
    }

    /// Advance the smooth zoom and one frame of vanilla's 20 Hz FOV smoothing
    /// (`GameRenderer.tick`), then report this frame's FOV.
    ///
    /// Session-less path only (unit tests, a camera with no world): the live
    /// window calls [`Self::tick_on_session_clock`], which steps the smoothing
    /// on the session's own ticks instead of folding the frame delta into
    /// ticks of its own. That folding is exactly the drift the session clock
    /// removes — it keeps accumulating across paused and stalled frames, so an
    /// idle or menu-open camera breathes while the world stands still.
    pub fn tick(&mut self, dt: f32, sprinting: bool) -> f32 {
        self.zoom.tick(dt);
        let dt = finite_clamp(dt, 0.0, 0.0, 0.25);
        self.fov_inputs.sprinting = sprinting;
        self.fov_tick_phase += dt;
        while self.fov_tick_phase >= GAME_TICK_SECS {
            self.fov_tick_phase -= GAME_TICK_SECS;
            self.advance_fov_tick();
        }
        self.effective_fov_deg()
    }

    /// [`Self::tick`] on the session's 20 Hz clock.
    ///
    /// `tick_phase` is the session's partial tick (`LiveSession::tick_phase`)
    /// and `ticks_advanced` the number of 20 Hz ticks it stepped since the
    /// previous frame. The smoothing steps once per tick and the FOV lerp
    /// latches that same partial tick, so the rendered FOV is a function of the
    /// world's own clock. Zero ticks — a paused level, a dead or spectator
    /// pose, a menu-only frame — freezes both, which is what stops the idle
    /// and menu-open shimmer.
    ///
    /// `sprinting` must be `LocalPlayer.isSprinting()` sampled *after* this
    /// frame's physics tick. `GameRenderer.tick` reads it on the tick that just
    /// ran `aiStep`, so a caller that samples it before the step hands the
    /// smoother a one-tick-old value and the sprint kick arrives a tick late at
    /// both ends.
    pub fn tick_on_session_clock(
        &mut self,
        dt: f32,
        tick_phase: f32,
        ticks_advanced: u32,
        sprinting: bool,
    ) -> f32 {
        self.zoom.tick(dt);
        self.fov_inputs.sprinting = sprinting;
        for _ in 0..ticks_advanced {
            self.advance_fov_tick();
        }
        // Latch the session's `partialTick` on *every* frame, not only on
        // tick boundaries: between 20 Hz ticks (`ticks_advanced == 0`) the
        // session's `physics_accumulator` still advances smoothly from 0..1
        // while unpaused (so sprint/speed FOV lerps cleanly at full display
        // FPS) and stays frozen when paused or dead (so there is zero idle
        // shimmer).
        self.fov_tick_phase = finite_clamp(tick_phase, 0.0, 0.0, 1.0) * GAME_TICK_SECS;
        self.effective_fov_deg()
    }

    /// One `GameRenderer.tick` step: remember the old value, then move the
    /// modifier halfway toward this tick's `getFieldOfViewModifier`.
    fn advance_fov_tick(&mut self) {
        self.old_fov_modifier = self.fov_modifier;
        let target = compute_vanilla_fov_modifier(&self.fov_inputs);
        self.fov_modifier = (self.fov_modifier
            + (target - self.fov_modifier) * FOV_MODIFIER_SMOOTHING_STEP)
            .clamp(FOV_MODIFIER_MIN, FOV_MODIFIER_MAX);
    }

    /// Fraction of the current 20 Hz tick already simulated — the
    /// `partialTick` `GameRenderer.getFov` lerps the modifier with. Set by
    /// [`Self::tick_on_session_clock`] from the session's own clock, or
    /// accumulated by the session-less [`Self::tick`].
    fn fov_partial_tick(&self) -> f32 {
        (self.fov_tick_phase / GAME_TICK_SECS).clamp(0.0, 1.0)
    }

    /// Declare whether `GpuApp::camera_eye_f64` holds the exact `f64` eye pose
    /// this frame's pose writer installed. Every pose writer states it, and
    /// the first-person render camera then starts from the `f64` eye instead of
    /// its `f32` copy — the difference is what keeps a far-from-origin eye from
    /// quantising the whole view.
    pub fn set_pose_eye_precise(&mut self, precise: bool) {
        self.pose_eye_is_precise = precise;
    }

    /// The pose writer's precision statement, see
    /// [`Self::set_pose_eye_precise`].
    pub fn pose_eye_is_precise(&self) -> bool {
        self.pose_eye_is_precise
    }

    /// Effective vertical projection FOV: the Megu hold-zoom, vanilla's
    /// smoothed `getFieldOfViewModifier`, and the two `GameRenderer.getFov`
    /// camera terms (the water/lava pull-in and the death zoom). Vanilla
    /// bounds the rendered FOV through the modifier clamp alone, so a sprint
    /// or speed row can raise it past the setting.
    pub fn effective_fov_deg(&self) -> f32 {
        let partial = self.fov_partial_tick();
        let modifier =
            self.old_fov_modifier + (self.fov_modifier - self.old_fov_modifier) * partial;
        let modifier = modifier
            * vanilla_fluid_fov_modifier(
                self.fov_inputs.submerged,
                self.fov_inputs.fov_effect_scale,
            );
        // `death_ticks` is the continuous `deathTime + partialTick` clock, so
        // adding `partial` again would double-count the partial tick.
        let death_divisor = if self.fov_inputs.death_ticks > 0.0 {
            vanilla_death_fov_divisor(self.fov_inputs.death_ticks)
        } else {
            1.0
        };
        let fov = self.base_fov_deg / self.zoom.zoom_factor() * modifier / death_divisor;
        if fov.is_finite() {
            fov
        } else {
            self.base_fov_deg
        }
    }

    /// Refresh the `getFieldOfViewModifier` environment consumed by
    /// [`Self::effective_fov_deg`]; the window samples it once per frame.
    /// [`Self::tick`] owns [`FovModifierInputs::sprinting`] — vanilla reads
    /// `LocalPlayer.isSprinting()` on the game clock — so that flag is
    /// refreshed before the next smoothing step.
    pub fn set_fov_environment(&mut self, inputs: FovModifierInputs) {
        let sprinting = self.fov_inputs.sprinting;
        self.fov_inputs = FovModifierInputs {
            sprinting,
            ..inputs
        };
    }

    /// Zoom-scaled slider percent (`0.10..=2.00`) — the Megu hold-zoom's
    /// linear speed factor. Vanilla look uses [`Self::mouse_deg_per_px`]; this
    /// accessor keeps the zoom scaling observable for non-vanilla consumers.
    pub fn effective_sensitivity(&self) -> f32 {
        self.zoom.scaled_sensitivity(self.sensitivity_percent)
    }

    /// Apply raw device mouse motion to the player's orientation with the
    /// vanilla cubic sensitivity curve and the hold-zoom speed scaling.
    pub fn apply_mouse_look(&self, camera: &mut Camera, dx: f64, dy: f64) {
        if !dx.is_finite() || !dy.is_finite() {
            return;
        }
        let deg_per_px = f64::from(self.zoom.scaled_sensitivity(self.mouse_deg_per_px()));
        camera.turn_deg(dx * deg_per_px, -dy * deg_per_px);
    }

    /// Derived render camera. Does not change player movement or network pose.
    /// Callers without a world (tests, spectator) get the unclipped
    /// distance; the live frame path routes through
    /// [`Self::clip_view_camera`] instead.
    pub fn view_camera(&self, player: &Camera) -> Camera {
        self.clip_view_camera(player, |_| false)
    }

    /// Vanilla `Camera.setup` for the third-person views: apply the
    /// `thirdPersonReverse` mirror first (180° yaw, negated pitch), then
    /// move backwards along the mirrored view axis by `Camera.getMaxZoom`
    /// so the camera stops at the wall instead of phasing through it.
    pub fn clip_view_camera(&self, player: &Camera, is_solid: impl Fn([i32; 3]) -> bool) -> Camera {
        let mut camera = *player;
        camera.fov_deg = self.effective_fov_deg();
        if self.mode == CameraMode::FirstPerson {
            return camera;
        }
        if self.mode == CameraMode::ThirdPersonFront {
            camera.yaw_deg = (camera.yaw_deg + 180.0).rem_euclid(360.0);
            camera.pitch_deg = -camera.pitch_deg;
        }
        // `move(-getMaxZoom(4.0), 0, 0)`: the pull-back axis is the camera's
        // own backward direction, which the mirror above already flipped for
        // the front view — the distance sign never changes.
        let look = camera.forward_vector();
        let back = [-look[0], -look[1], -look[2]];
        let zoom = camera_max_zoom(player.position, back, THIRD_PERSON_DISTANCE, is_solid);
        for (eye, direction) in camera.position.iter_mut().zip(back) {
            *eye += direction * zoom;
        }
        camera
    }
}

/// Voxel-cloud stratum count for the active quality ladder: `Fast`
/// trims to a single layer, `Balanced`/untuned settings keep the
/// pack's two-layer look, and `High`/`Ultra` — plus the cinematic
/// `MeguNatural` visual preset — earn a third stratum for parallax
/// depth. Clamped to the pack's `1..=3` contract.
pub(in crate::window) fn cloud_layers_for_settings(settings: &UiSettings) -> u8 {
    if matches!(settings.visual.preset, VisualStylePreset::MeguNatural) {
        return 3;
    }
    match settings.video.preset {
        VideoPreset::Fast => 1,
        VideoPreset::Balanced | VideoPreset::Custom => 2,
        VideoPreset::High | VideoPreset::Ultra => 3,
    }
}

/// `VisualStylePreset` x `CloudMode` -> cloud deck layout: the Vanilla
/// preset (and `Clouds: Fast` under every preset) keeps the authentic
/// single cubic deck, while `Clouds: Fancy` under a Megu Natural style
/// opts into the three parallax hybrid decks. `Off` removes them all.
pub(in crate::window) fn cloud_deck_mode(preset: VisualStylePreset, clouds: CloudMode) -> CloudDeckMode {
    match clouds {
        CloudMode::Off => CloudDeckMode::Off,
        CloudMode::Fast => CloudDeckMode::Vanilla,
        CloudMode::Fancy => match preset {
            VisualStylePreset::MeguNatural => CloudDeckMode::Hybrid,
            VisualStylePreset::Vanilla => CloudDeckMode::Vanilla,
        },
    }
}

pub(in crate::window) fn finite_clamp(value: f32, fallback: f32, low: f32, high: f32) -> f32 {
    if value.is_finite() {
        value.clamp(low, high)
    } else {
        fallback
    }
}

/// One `options.txt` accessibility slider (`glintSpeed`, `glintStrength`,
/// `damageTiltStrength`, `fovEffectScale`) as the `f32` its consumer takes.
///
/// Vanilla registers each of them as `OptionInstance<Double>` over
/// `fgr.a(0.0, 1.0, 0.1)`, so the codec already bounds the stored value; the
/// clamp only defends a hand-edited `options.txt`, and a non-finite value
/// falls back to the pinned vanilla default instead of reaching a uniform.
pub(in crate::window) fn vanilla_unit_option(raw: f64, fallback: f32) -> f32 {
    if raw.is_finite() {
        raw.clamp(0.0, 1.0) as f32
    } else {
        fallback
    }
}

/// `options.particles` (`fgt`) ordinal → the render config's
/// [`ParticleLevel`].
///
/// `fgt`'s constants are `ALL(0)`, `DECREASED(1)`, `MINIMAL(2)`; this is the
/// same ordinal decode `client-app` applies to `ClientSettings::particles`.
/// It lives here because the Video screen writes the `VanillaOptions` bag
/// (`options.txt`) rather than the TOML mirror, so the windowed render config
/// has to read that bag.
pub(in crate::window) fn particle_level_from_vanilla(raw: u8) -> ParticleLevel {
    match raw {
        0 => ParticleLevel::All,
        1 => ParticleLevel::Decreased,
        _ => ParticleLevel::Minimal,
    }
}

/// `options.clouds` ([`CloudSetting`]) → the render config's [`CloudMode`].
///
/// `CloudMode` is the render-side vocabulary (`RenderConfig::clouds`, read by
/// [`cloud_deck_mode`]); `CloudSetting` is the settings-side one the Video
/// screen writes. The two are the same three states, and this is the one
/// mapping between them — the settings bridge and the live `apply_settings`
/// path both go through it, so a video settings change can never reach the
/// cloud deck on one path and miss it on the other.
pub(in crate::window) fn cloud_mode_from_setting(setting: CloudSetting) -> CloudMode {
    match setting {
        CloudSetting::Off => CloudMode::Off,
        CloudSetting::Fast => CloudMode::Fast,
        CloudSetting::Fancy => CloudMode::Fancy,
    }
}

/// One cached distant-LOD column geometry: the triangles
/// [`megu_client_mesh::lod::build_lod_column_mesh`] emitted for that column's
/// summary at `tier`, plus the summary revision they were derived from.
///
/// A ring rebuild used to decode (LZ4) and re-mesh every stored column in one
/// synchronous pass, so every chunk border crossing cost milliseconds. With
/// the geometry cached, only columns whose summary revision or distance tier
/// moved are re-meshed — at most [`LOD_COLUMN_MESH_BUDGET`] per frame — and
/// the ring is restaged from the cache.
pub(in crate::window) struct CachedLodColumn {
    pub(in crate::window) revision: u64,
    pub(in crate::window) tier: megu_client::lod::LodTier,
    pub(in crate::window) vertices: Vec<megu_client_mesh::lod::LodVertex>,
    pub(in crate::window) indices: Vec<u32>,
}

/// Render-only pose. A server camera packet must not move the local
/// simulation, prediction origin, or outbound player pose.
#[derive(Clone, Copy)]
pub(in crate::window) struct SpectatorView {
    entity: (i32, [u8; 16]),
    eye: [f64; 3],
    yaw: f32,
    pitch: f32,
}

impl SpectatorView {
    fn follow(previous: Option<Self>, target: &TrackedEntity, eye_height: f32, dt: f32) -> Self {
        let mut pose = Self {
            entity: (target.eid, target.uuid),
            eye: [
                target.pos[0],
                target.pos[1] + f64::from(eye_height),
                target.pos[2],
            ],
            yaw: target.yaw_deg,
            pitch: (target.pitch_deg + 180.0).rem_euclid(360.0) - 180.0,
        };
        if let Some(previous) = previous.filter(|p| p.entity == pose.entity) {
            let delta = std::array::from_fn::<_, 3, _>(|i| pose.eye[i] - previous.eye[i]);
            // Disconnects, entity switches and large server teleports cut
            // immediately. Regular movement eases over a server tick.
            if delta.iter().map(|v| v * v).sum::<f64>() <= 64.0 {
                let a = 1.0 - (-dt.clamp(0.0, 0.25) / 0.05).exp();
                pose.eye = std::array::from_fn(|i| previous.eye[i] + delta[i] * f64::from(a));
                pose.yaw = interpolate_angle(previous.yaw, pose.yaw, a);
                pose.pitch = previous.pitch + (pose.pitch - previous.pitch) * a;
            }
        }
        pose
    }
}

pub(in crate::window) fn interpolate_angle(current: f32, target: f32, amount: f32) -> f32 {
    let delta = (target - current + 180.0).rem_euclid(360.0) - 180.0;
    (current + delta * amount).rem_euclid(360.0)
}

/// Distant-LOD memory budgets for `LodMode::Medium` and `LodMode::Far`.
pub(in crate::window) const LOD_MEDIUM_BUDGET_BYTES: usize = 32 * 1024 * 1024;

pub(in crate::window) const LOD_FAR_BUDGET_BYTES: usize = 64 * 1024 * 1024;

/// Resolve the distant-LOD manager configuration for `(view_distance, lod)`.
/// Returns `None` for `LodMode::Off` (Pure Vanilla default: zero LOD state,
/// zero allocation, zero CPU work) and a bounded [`megu_client::lod::LodConfig`]
/// for `Medium` / `Far` satisfying `full_detail_radius <= fine_lod_radius <= coarse_lod_radius`.
pub fn resolve_lod_config(
    view_distance: u8,
    lod: LodMode,
) -> Option<megu_client::lod::LodConfig> {
    let full = i32::from(view_distance);
    let (coarse, max_memory_bytes) = match lod {
        LodMode::Off => return None,
        LodMode::Medium => (full.max(64), LOD_MEDIUM_BUDGET_BYTES),
        LodMode::Far => (full.max(128), LOD_FAR_BUDGET_BYTES),
    };
    Some(megu_client::lod::LodConfig {
        full_detail_radius: full,
        fine_lod_radius: (full + coarse) / 2,
        coarse_lod_radius: coarse,
        max_memory_bytes,
        transition_hysteresis_chunks: 1,
    })
}

/// Camera far plane for the video settings, derived from [`resolve_lod_config`]
/// so the frustum horizon and `LodManager` coarse radius share one source of truth.
pub(in crate::window) fn effective_camera_far(view_distance: u8, lod: LodMode) -> f32 {
    let chunks = resolve_lod_config(view_distance, lod)
        .map_or_else(|| i32::from(view_distance), |cfg| cfg.coarse_lod_radius);
    chunks as f32 * 16.0
}

/// Vanilla `LevelRenderer.renderLevel` entity-loop camera rules (`gex.a`):
/// the entity the camera is attached to is skipped while the camera is not
/// detached (first person), except a sleeping `LivingEntity`; and the
/// `LocalPlayer` draws only while the camera stays attached to it — never
/// while spectating another entity. `camera_entity` resolves like vanilla's
/// `Camera.getEntity`: the spectated entity when one is set, else the local
/// player.
pub(in crate::window) fn entity_passes_camera_gate(live: &LiveSession, eid: i32, detached: bool) -> bool {
    let camera_entity = live
        .world
        .camera_entity_id
        .or(live.world.local_player_entity_id);
    if Some(eid) == camera_entity && !detached {
        // `cameraEntity instanceof LivingEntity && isSleeping` — the only
        // attached entity first person still draws. Pose id 2 is the wire
        // `EntityPose.SLEEPING`; non-living camera entities never carry it.
        let sleeping_living = if Some(eid) == live.world.local_player_entity_id {
            live.is_sleeping()
        } else {
            live.world
                .entity_visual_state(eid)
                .is_some_and(|visual| visual.pose == Some(2))
        };
        if !sleeping_living {
            return false;
        }
    }
    Some(eid) != live.world.local_player_entity_id || camera_entity == Some(eid)
}

impl GpuApp {
    pub fn camera_controller(&self) -> &CameraController {
        &self.camera_controller
    }

    /// This frame's effective vertical FOV in degrees — the world camera's
    /// value, so a later first-person hand pass can project the held item
    /// with the same FOV instead of pinning its own constant.
    pub fn effective_fov_deg(&self) -> f32 {
        self.camera_controller.effective_fov_deg()
    }

    pub(in crate::window) fn update_spectator_view(&mut self, dt: f32) {
        self.spectator_view = self.live.as_ref().and_then(|live| {
            let id = live.world.camera_entity_id?;
            let target = live.world.entities.get(&id)?;
            let eye_height = live.world.entity_eye_height(id)?;
            Some(SpectatorView::follow(
                self.spectator_view,
                target,
                eye_height,
                dt,
            ))
        });
    }

    pub(in crate::window) fn session_view_camera(&self) -> Camera {
        self.session_view_camera_precise().0
    }

    pub(in crate::window) fn session_view_camera_precise(&self) -> (Camera, [f64; 3]) {
        let Some(view) = self.spectator_view else {
            // Third-person distance clips against solid blocks, and the
            // `bobView`/`bobHurt` offsets ride the derived camera only — the
            // player camera (movement/network pose) never picks them up.
            let mut camera = self
                .camera_controller
                .clip_view_camera(&self.camera, |cell| self.camera_cell_is_solid(cell));
            // Keep the full `f64` eye pose in first person: the view mode is
            // the owner of "the derived camera is still at the eye" (a clipped
            // third-person camera moved it), and `pose_eye_is_precise` is the
            // pose writer's statement that it installed an `f64` eye. The pair
            // is closed by the *exact* `f32` rounding identity, so a writer
            // that moved `camera.position` without updating the f64 copy (a
            // fixture setting a position directly) cannot feed a stale eye in,
            // and no magnitude-dependent tolerance can shimmer: at `x = 3e7` a
            // block is finer than an `f32` step, which is why the retired
            // `<= 0.01` / `<= 1e-4` epsilons flipped the source mid-stride.
            let eye_is_the_pose = self.camera_controller.pose_eye_is_precise()
                && self.camera_controller.mode() == CameraMode::FirstPerson
                && (0..3)
                    .all(|axis| self.camera.position[axis] == (self.camera_eye_f64[axis] as f32));
            let mut eye_f64 = if eye_is_the_pose {
                self.camera_eye_f64
            } else {
                camera.position.map(f64::from)
            };
            // `GameRenderer.bobView` applies `translate(+sway_x, +bounce_y, 0)`,
            // `ZP(+roll)`, `XP(+pitch)` to the MODEL-VIEW (world) pose stack.
            // Moving the camera is the inverse of moving the world, so every
            // component is negated when applied onto `Camera`.
            let bob = self.view_bob_offsets();
            if !bob.is_rest() {
                let right = camera.right_vector();
                let up = camera.up_vector();
                for axis in 0..3 {
                    let delta = f64::from(right[axis]) * f64::from(bob.sway_x)
                        + f64::from(up[axis]) * f64::from(bob.bounce_y);
                    eye_f64[axis] -= delta;
                    camera.position[axis] = eye_f64[axis] as f32;
                }
                camera.roll_rad -= bob.roll_deg.to_radians();
                camera.pitch_deg = (camera.pitch_deg - bob.pitch_deg)
                    .clamp(-VANILLA_PITCH_LIMIT_DEG, VANILLA_PITCH_LIMIT_DEG);
            }
            camera.roll_rad += self.hurt_tilt.roll_rad;
            camera.pitch_deg = (camera.pitch_deg + self.hurt_tilt.pitch_deg)
                .clamp(-VANILLA_PITCH_LIMIT_DEG, VANILLA_PITCH_LIMIT_DEG);
            return (camera, eye_f64);
        };
        let cam = Camera {
            position: view.eye.map(|axis| axis as f32),
            yaw_deg: (view.yaw + 180.0).rem_euclid(360.0),
            pitch_deg: (-view.pitch).clamp(-VANILLA_PITCH_LIMIT_DEG, VANILLA_PITCH_LIMIT_DEG),
            fov_deg: self.camera_controller.effective_fov_deg(),
            roll_rad: 0.0,
            ..self.camera
        };
        (cam, view.eye)
    }

    /// `GameRenderer.bobView`'s offsets for this frame, gated on vanilla
    /// `Options.bobView` (`settings.vanilla.view_bobbing`).
    ///
    /// The session owns the two inputs (interpolated `Entity.walkDist` and
    /// `LivingEntity.strideDistance`); this only applies the option, so a
    /// disabled setting yields the identity offset instead of leaving the
    /// camera bob running while the hand stops.
    pub(in crate::window) fn view_bob_offsets(&self) -> ViewBobOffsets {
        if !self.ui.settings.vanilla.view_bobbing {
            return ViewBobOffsets::default();
        }
        self.live.as_ref().map_or(ViewBobOffsets::default(), |live| {
            live.view_bob().camera
        })
    }

    /// Solid-block probe behind `Camera.getMaxZoom`: unloaded columns read as
    /// empty so the third-person view never collapses against terrain the
    /// client has not streamed in, and a cell only stops the camera when its
    /// block state actually carries collision geometry.
    ///
    /// Vanilla `Camera.getMaxZoom` clips with `ClipContext.Block.VISUAL`, i.e.
    /// the state's own shape, and a state with an empty shape never stops the
    /// ray. Megu's transported per-state geometry is the collision-shape table
    /// (`assets/block_states_1211.json` → `BlockTable::push_collision_aabbs`,
    /// which also answers for mod-registered dynamic states through their
    /// opacity), so "carries a collision box" is the membership test — there is
    /// no block-name list here and none may be added.
    ///
    /// Residual: the traversal below is voxel-granular, so a *thin* shape
    /// (torch, button, pressure plate) stops the camera at the cell face rather
    /// than at the shape. Removing that needs visual shapes transported to the
    /// client plus a shape-granular ray test; until then the passable-block
    /// class (grass, flowers, crops, rails, dust, sugar cane, fluid) is fixed
    /// because those states carry no collision box at all.
    fn camera_cell_is_solid(&self, cell: [i32; 3]) -> bool {
        let Some(live) = self.live.as_ref() else {
            return false;
        };
        let Some(state) = live.world.get_block_state(cell[0], cell[1], cell[2]) else {
            return false;
        };
        if state == 0 || live.world.blocks.is_air(state) {
            return false;
        }
        let mut boxes: Vec<Aabb> = Vec::new();
        live.world
            .blocks
            .push_collision_aabbs(state, cell[0], cell[1], cell[2], &mut boxes);
        !boxes.is_empty()
    }

    /// Resolve this frame's vanilla camera-effect state before any consumer
    /// derives the render camera: the held-use clock that drives the
    /// bow-draw FOV row, the ordered `FovPipeline` environment, and the
    /// `GameRenderer.bobHurt` tilt.
    ///
    /// A paused level (`self.paused`, the singleplayer pause menu — vanilla's
    /// `Minecraft.pauseGame`) has a *stopped* game clock: `GameRenderer.tick`
    /// and `LivingEntity.tick` do not run, so the held-use and death clocks
    /// are frozen here too instead of being driven by the frame delta. The FOV
    /// environment itself is still refreshed every frame (it is a read of the
    /// world, not a clock), and the bob/partial tick freeze because the
    /// session's own accumulator stops advancing.
    pub(in crate::window) fn advance_camera_effects(&mut self, dt: f32, gameplay_modal_open: bool) {
        let dt = if self.paused { 0.0 } else { dt };
        let use_held =
            self.right_mouse_held && self.ui.screen == Screen::InGameHud && !gameplay_modal_open;
        self.use_hold_secs = if use_held {
            (self.use_hold_secs + dt.clamp(0.0, 0.25)).min(MAX_USE_HOLD_SECS)
        } else {
            0.0
        };
        // `LivingEntity.deathTime`: 20 Hz ticks since the death pose latched,
        // which is what `GameRenderer.getFov`'s death zoom reads.
        let dead = self.live.as_ref().is_some_and(LiveSession::is_dead);
        self.death_clock_secs = if dead {
            (self.death_clock_secs + dt.clamp(0.0, 0.25)).min(DEATH_FOV_MAX_TICKS * GAME_TICK_SECS)
        } else {
            0.0
        };
        let inputs = self.fov_modifier_inputs();
        self.camera_controller.set_fov_environment(inputs);
        self.hurt_tilt = self.current_hurt_tilt();
    }

    /// The frame's vanilla FOV environment: creative flight, the
    /// speed/slowness effects behind the movement-speed attribute, the
    /// water/lava pull-in, the death zoom, and — while a use is held — the
    /// bow draw and the first-person spyglass. Sprint rides
    /// [`CameraController::tick`]'s flag instead, because vanilla applies it
    /// as a movement-speed attribute modifier.
    pub(in crate::window) fn fov_modifier_inputs(&self) -> FovModifierInputs {
        let mut inputs = FovModifierInputs {
            death_ticks: self.death_ticks(),
            // `Options.fovEffectScale`: the accessibility slider
            // `GameRenderer.getFov` folds in as `Mth.lerp(scale, 1, modifier)`,
            // so `0.0` pins the FOV to the settings value.
            fov_effect_scale: vanilla_unit_option(
                self.ui.settings.vanilla.fov_effect_scale,
                DEFAULT_FOV_EFFECT_SCALE,
            ),
            ..FovModifierInputs::default()
        };
        let Some(live) = self.live.as_ref() else {
            return inputs;
        };
        // `Camera.getFluidInCamera()`: water and lava share `getFov`'s `6/7`
        // row, and the camera has to sit under the fluid's surface height for
        // either. Powder snow has its own camera fog and never reaches the FOV
        // pipeline. The same predicate feeds the world fog, so the two rows
        // cannot disagree about where the camera is.
        let aspect = self.active.as_ref().map_or(16.0 / 9.0, |active| {
            active.size.width.max(1) as f32 / active.size.height.max(1) as f32
        });
        let view_camera = self.session_view_camera();
        inputs.submerged = fov_row_submerged(live.camera_fluid_kind(&view_camera, aspect));
        if live.is_dead() {
            // A dead player holds no item and cannot fly, so every
            // `getFieldOfViewModifier` row is neutral; the death zoom above
            // carries the pose.
            return inputs;
        }
        inputs.flying = live.player_abilities.flying();
        // Speed/slowness attribute modifiers only — the sprint modifier is
        // the separate `sprinting` flag, so it is never counted twice.
        inputs.movement_speed_ratio = status_effect_speed_ratio(&live.hud.status_effects);
        let Some(item) = session_use_item_name(live) else {
            return inputs;
        };
        let using = self.right_mouse_held && self.use_hold_secs > 0.0;
        inputs.bow_drawn = using && item.ends_with(":bow");
        if inputs.bow_drawn {
            inputs.bow_draw_ticks = self.use_hold_secs / GAME_TICK_SECS;
        }
        inputs.spyglass_scoped = using
            && self.camera_controller.mode() == CameraMode::FirstPerson
            && item.ends_with(":spyglass");
        inputs
    }

    /// Vanilla `GameRenderer.bobHurt` for the local player: the attack
    /// direction of the last `HurtAnimation` play event and its
    /// `hurtTime / hurtDuration` phase.
    fn current_hurt_tilt(&self) -> HurtTilt {
        let Some(live) = self.live.as_ref() else {
            return HurtTilt::default();
        };
        let death_roll = if live.is_dead() {
            vanilla_death_roll_rad(self.death_ticks())
        } else {
            0.0
        };
        let hurt = live.local_hurt_animation().map_or(HurtTilt::default(), |hurt| {
            compute_hurt_tilt(
                hurt.progress(),
                // `hurt_animation` carries the vanilla (server) yaw while the
                // window camera runs the protocol-767 pose yaw.
                (self.camera.yaw_deg - 180.0).rem_euclid(360.0),
                hurt.yaw_deg,
                // `Options.damageTiltStrength`: vanilla's accessibility slider
                // scales `GameRenderer.bobHurt`'s 14° peak, and `0.0` is the
                // vanilla "no screen tilt" setting.
                vanilla_unit_option(
                    self.ui.settings.vanilla.damage_tilt_strength,
                    DEFAULT_DAMAGE_TILT_STRENGTH,
                ),
            )
        });
        HurtTilt {
            roll_rad: hurt.roll_rad + death_roll,
            pitch_deg: hurt.pitch_deg,
        }
    }
}

#[cfg(test)]
mod sprint_fov_tests {
    use super::*;

    #[test]
    fn tick_on_session_clock_interpolates_sprint_fov_smoothly_between_ticks() {
        let mut ctrl = CameraController::new(70.0, 1.0, 4.0);
        // Step one 20 Hz tick with sprint engaged so `old_fov_modifier` (1.0)
        // and `fov_modifier` (> 1.0) diverge.
        let at_tick = ctrl.tick_on_session_clock(0.016, 0.0, 1, true);
        // Subsequent high-FPS frames within the same 50 ms tick advance
        // `tick_phase` with `ticks_advanced == 0`: FOV must interpolate smoothly
        // every frame instead of freezing until the next 20 Hz tick.
        let p25 = ctrl.tick_on_session_clock(0.0125, 0.25, 0, true);
        let p50 = ctrl.tick_on_session_clock(0.0125, 0.50, 0, true);
        let p75 = ctrl.tick_on_session_clock(0.0125, 0.75, 0, true);
        assert!(
            at_tick < p25 && p25 < p50 && p50 < p75,
            "sprint FOV must interpolate strictly monotonically between 20 Hz ticks: \
             {at_tick} -> {p25} -> {p50} -> {p75}"
        );
        // While paused, `tick_phase` stays constant and FOV stays frozen.
        let paused = ctrl.tick_on_session_clock(0.016, 0.75, 0, true);
        assert!((paused - p75).abs() < 1e-6, "paused FOV must stay frozen");
    }

    #[test]
    fn alive_stationary_camera_has_zero_fov_jitter_across_120_frames() {
        for flying in [false, true] {
            let mut ctrl = CameraController::new(70.0, 1.0, 4.0);
            let env = FovModifierInputs {
                flying,
                death_ticks: 0.0,
                ..FovModifierInputs::default()
            };
            ctrl.set_fov_environment(env);
            // Settle modifier after entering flight.
            for _ in 0..40 {
                ctrl.tick_on_session_clock(0.05, 0.0, 1, false);
            }
            let baseline = ctrl.effective_fov_deg();
            // Simulate 120 frames at 60 FPS (40 game ticks) with partial tick
            // sweeping smoothly across [0, 1) every 50 ms while alive.
            let mut acc = 0.0f32;
            for frame in 0..120 {
                acc += 1.0 / 60.0;
                let mut ticks = 0u32;
                while acc >= GAME_TICK_SECS {
                    acc -= GAME_TICK_SECS;
                    ticks += 1;
                }
                ctrl.set_fov_environment(env);
                let fov = ctrl.tick_on_session_clock(
                    1.0 / 60.0,
                    acc / GAME_TICK_SECS,
                    ticks,
                    false,
                );
                assert!(
                    (fov - baseline).abs() <= 1e-6,
                    "stationary alive camera FOV jittered on frame {frame} (flying={flying}): \
                     baseline={baseline}, got={fov}"
                );
            }
        }
    }

    #[test]
    fn set_fov_environment_preserves_sprinting_flag() {
        let mut ctrl = CameraController::new(70.0, 1.0, 4.0);
        ctrl.tick_on_session_clock(0.05, 0.0, 1, true);
        assert!(ctrl.fov_inputs.sprinting);
        ctrl.set_fov_environment(FovModifierInputs {
            flying: true,
            ..FovModifierInputs::default()
        });
        assert!(
            ctrl.fov_inputs.sprinting,
            "refreshing FOV environment must not clear sprinting between ticks"
        );
    }
}
