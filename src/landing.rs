//! Supported player landing operation. Java callbacks run synchronously on one owner.
use super::*;
#[cfg(feature = "java-compat")]
use crate::landing_types::Request;
use crate::landing_types::{Loader, Trample};
#[cfg(feature = "java-compat")]
use std::sync::mpsc::{self, SyncSender};
#[cfg(feature = "java-compat")]
static CALLBACKS: OnceLock<SyncSender<Request>> = OnceLock::new();

/// Java owner threads started so far — the eager boot `initialize()` performs,
/// or the on-demand boot the first Tier-3 hook triggers.
static JVM_BOOTS: AtomicU64 = AtomicU64::new(0);
/// Callbacks answered with zero JNI because no Java owner is configured, or
/// because the NeoForge runtime reported `javaCallbacks() == 0`.
static JVM_DORMANT: AtomicU64 = AtomicU64::new(0);
/// Set once an owner thread has answered its `ready` handshake.
static JVM_RUNNING: AtomicBool = AtomicBool::new(false);

/// Owner threads booted so far.
pub fn jvm_boot_count() -> u64 {
    JVM_BOOTS.load(Ordering::Relaxed)
}

/// Whether a Java owner thread is up and has completed its bootstrap.
pub fn is_jvm_running() -> bool {
    JVM_RUNNING.load(Ordering::Relaxed)
}

/// Count one zero-JNI callback. The first one prints the dormancy metrics, so a
/// run that never boots a JVM is observable instead of silent.
pub(crate) fn note_dormant_shortcut() {
    let shortcuts = JVM_DORMANT.fetch_add(1, Ordering::Relaxed) + 1;
    if shortcuts == 1 {
        eprintln!(
            "[mod-compatibility] JVM dormant: boots={} shortcuts={shortcuts} running={}",
            jvm_boot_count(),
            is_jvm_running()
        );
    }
}

/// The `MEGU_*` boolean spelling the config surface already uses
/// (`src/play_protocol.rs::env_flag`, `src/live_mod_bridge.rs`): only an explicit
/// affirmative arms a knob; anything else — including unset — stays off.
#[cfg(feature = "java-compat")]
fn flag_set(raw: Option<&str>) -> bool {
    raw.is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

/// A validated lazy config: the classpath file the owner thread reads and the
/// single loader adapter it serves.
#[cfg(feature = "java-compat")]
#[derive(Debug)]
struct LazyJvmConfig {
    classpath: String,
    loader: Loader,
}

#[cfg(feature = "java-compat")]
impl LazyJvmConfig {
    /// Fail closed on a classpath the owner thread could never read: empty, an
    /// embedded NUL, or not an existing file. The eager path discovers the same
    /// problem inside the owner thread and reports it through `ready`; an armed
    /// config has no thread yet, so the check has to happen while arming.
    fn validate(classpath: String, loader: Loader) -> Result<Self, String> {
        if classpath.trim().is_empty() {
            return Err("Lazy JVM classpath must not be empty".into());
        }
        if classpath.contains('\0') {
            return Err("Invalid classpath path".into());
        }
        if !std::path::Path::new(&classpath).is_file() {
            return Err(format!("Lazy JVM classpath file not found: {classpath}"));
        }
        Ok(Self { classpath, loader })
    }
}

/// On-demand boot state machine: no adapter configured, an armed config whose
/// owner thread has not been spawned, or a spawned owner.
#[cfg(feature = "java-compat")]
#[derive(Debug)]
enum LazyJvmState {
    Unconfigured,
    Armed(LazyJvmConfig),
    Started,
}

#[cfg(feature = "java-compat")]
static LAZY: Mutex<LazyJvmState> = Mutex::new(LazyJvmState::Unconfigured);

/// Arm the lazy boot: store the validated config and stay dormant until a hook
/// needs the JVM.
#[cfg(feature = "java-compat")]
fn arm_lazy_jvm(config: LazyJvmConfig) -> Result<(), String> {
    {
        let mut state = lk(&LAZY);
        if !matches!(&*state, LazyJvmState::Unconfigured) {
            return Err("Java owner already initialized".into());
        }
        *state = LazyJvmState::Armed(config);
    }
    eprintln!("[java-compat] lazy JVM armed (0 MB JVM overhead until first Tier-3 hook)");
    Ok(())
}

/// Spawn the single Java owner thread and wait for its `ready` handshake.
#[cfg(feature = "java-compat")]
fn boot_owner(config: &LazyJvmConfig) -> Result<(), String> {
    let (send, receive) = mpsc::sync_channel(64);
    let (ready_send, ready_receive) = mpsc::channel();
    let classpath = config.classpath.clone();
    let loader = config.loader;
    thread::Builder::new()
        .name("java-game-owner".into())
        .spawn(move || {
            super::java_compat::serve(&classpath, loader, receive, ready_send);
        })
        .map_err(|e| e.to_string())?;
    ready_receive
        .recv()
        .map_err(|_| "Java startup thread terminated")??;
    CALLBACKS
        .set(send)
        .map_err(|_| "Java owner already initialized")?;
    JVM_RUNNING.store(true, Ordering::Relaxed);
    JVM_BOOTS.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

/// Boot the Java owner on demand. The state lock is held across the boot so a
/// second committer waits for the handshake instead of racing it with a native
/// commit; the owner thread never takes this lock, so the wait cannot deadlock.
#[cfg(feature = "java-compat")]
fn ensure_jvm_started() -> Result<(), String> {
    if CALLBACKS.get().is_some() {
        return Ok(());
    }
    let mut state = lk(&LAZY);
    if !matches!(&*state, LazyJvmState::Armed(_)) {
        return Ok(());
    }
    let config = match std::mem::replace(&mut *state, LazyJvmState::Started) {
        LazyJvmState::Armed(config) => config,
        _ => return Ok(()),
    };
    match boot_owner(&config) {
        Ok(()) => Ok(()),
        Err(error) => {
            // Re-arm instead of degrading to the native path: every later hook
            // reports the same failure, so a broken JVM never commits silently.
            *state = LazyJvmState::Armed(config);
            Err(format!("lazy JVM boot failed: {error}"))
        }
    }
}

/// A build without the JNI bridge has no owner to boot, so the callback takes
/// the native path.
#[cfg(not(feature = "java-compat"))]
fn ensure_jvm_started() -> Result<(), String> {
    Ok(())
}

/// Which Java loader adapter this process is configured for, and the classpath
/// that names it, when this build can serve it.
///
/// Two callers ask this one question: [`initialize`] boots the adapter it
/// answers for, and `mod_runtime_select` reads it to decide whether the embedded
/// JVM owns this boot. A classpath this build cannot serve — or two classpaths at
/// once — is an `Err` carrying the refusal, so a variable is never silently
/// ignored by either caller.
pub(crate) fn armed_adapter() -> Result<Option<(Loader, std::ffi::OsString)>, String> {
    let fabric = std::env::var_os("MEGU_FABRIC_CLASSPATH");
    let neoforge = std::env::var_os("MEGU_NEOFORGE_CLASSPATH");
    match (fabric, neoforge) {
        (None, None) => Ok(None),
        (Some(_), Some(_)) => Err("Select only one Java loader adapter".to_string()),
        (Some(path), None) => {
            if !cfg!(feature = "fabric-probe") {
                return Err("Fabric adapter requires --features fabric-probe".to_string());
            }
            Ok(Some((Loader::Fabric, path)))
        }
        (None, Some(path)) => {
            if !cfg!(feature = "neoforge-events") {
                return Err("NeoForge adapter requires --features neoforge-events".to_string());
            }
            Ok(Some((Loader::NeoForge, path)))
        }
    }
}

/// The adapter's name as the `[mod-runtime]` boot line spells it.
pub(crate) fn adapter_name(loader: Loader) -> &'static str {
    match loader {
        Loader::Fabric => "fabric",
        Loader::NeoForge => "neoforge",
    }
}

pub fn initialize() -> Result<(), String> {
    let Some((loader, classpath)) = armed_adapter()? else {
        return Ok(());
    };
    #[cfg(not(feature = "java-compat"))]
    {
        // `armed_adapter` already refuses an adapter feature this build lacks,
        // and both adapter features imply `java-compat`, so only a hand-built
        // feature combination reaches this arm.
        let _ = classpath;
        match loader {
            Loader::Fabric => Err("MEGU_FABRIC_CLASSPATH requires --features fabric-probe".into()),
            Loader::NeoForge => {
                Err("MEGU_NEOFORGE_CLASSPATH requires --features neoforge-events".into())
            }
        }
    }
    #[cfg(feature = "java-compat")]
    {
        let classpath = classpath
            .into_string()
            .map_err(|_| "Invalid classpath path")?;
        // Opt-in on-demand boot. Unset keeps the eager startup every existing
        // probe/bootstrap test observes, byte for byte.
        if flag_set(std::env::var("MEGU_LAZY_JVM").ok().as_deref()) {
            // Fail closed before arming: an unusable classpath must be a
            // startup rejection, not a surprise on the first hook.
            arm_lazy_jvm(LazyJvmConfig::validate(classpath, loader)?)?;
            return Ok(());
        }
        boot_owner(&LazyJvmConfig { classpath, loader })?;
        *lk(&LAZY) = LazyJvmState::Started;
        Ok(())
    }
}

// Vanilla 1.21.1 div.a(dcw,dtc,jd,bsr,float), offsets 0..85.
// Random is supplied explicitly so boundary tests do not rely on lucky seeds.
pub fn eligible(
    distance: f32,
    random: f32,
    living: bool,
    player: bool,
    mob_griefing: bool,
    width: f32,
    height: f32,
) -> bool {
    distance.is_finite()
        && (0.0..1.0).contains(&random)
        && random < distance - 0.5
        && living
        && (player || mob_griefing)
        && width * width * height > 0.512
}

/// Vanilla 1.21.1 `EntityAttributes` default for
/// `generic.safe_fall_distance` (`RangedAttribute(name, 3.0, -1024.0, 1024.0)`).
/// The landing path reads the live attribute total from the shared attribute
/// table; this value only stands in for an entity the table holds no base for,
/// because the provider's own default table seeds the three attributes this
/// server writes at join and answers `0.0` for the rest.
const VANILLA_SAFE_FALL_DISTANCE: f32 = 3.0;

/// Vanilla 1.21.1 default for `generic.fall_damage_multiplier`
/// (`RangedAttribute(name, 1.0, 0.0, 100.0)`), the second attribute
/// `calculateFallDamage` multiplies in.
const VANILLA_FALL_DAMAGE_MULTIPLIER: f32 = 1.0;

/// Which vanilla `DamageSource` a landing throws at the hurt pipeline.
///
/// `PointedDripstoneBlock.fallOn` answers `damageSources().stalagmite()` for an
/// upward tip and forwards to `Block.fallOn`'s `damageSources().fall()`
/// otherwise, so the two landings read different registry entries (tag
/// membership) and different death messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FallSource {
    /// `DamageSources.fall()`, the plain fall hit.
    Fall,
    /// `DamageSources.stalagmite()`, the upward dripstone tip.
    Stalagmite,
}

impl FallSource {
    /// The 1.21.1 `damage_type` registry id the shared hurt pipeline and the
    /// death-message formatter both key on.
    pub fn damage_type(self) -> &'static str {
        match self {
            Self::Fall => "fall",
            Self::Stalagmite => "stalagmite",
        }
    }
}

/// The `calculateFallDamage` attribute totals for one landing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FallAttributes {
    /// `generic.safe_fall_distance` total. `MobEffects.JUMP_BOOST` carries an
    /// `ADD_VALUE` modifier of `+1.0` per level on this attribute, so the total
    /// already folds it in — `calculateFallDamage` subtracts no separate term.
    pub safe_fall_distance: f32,
    /// `generic.fall_damage_multiplier`, 1.0 unless something modifies it.
    pub damage_multiplier: f32,
}

/// What one landing deals, and as which source.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FallImpact {
    /// The `damage_type` the hit is thrown as.
    pub source: FallSource,
    /// The damage points `calculateFallDamage` rounded up to, or 0.0 when the
    /// landing is not a hurt.
    pub damage: f32,
}

/// The inputs a block's `fallOn` override may change before
/// `LivingEntity.calculateFallDamage` runs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FallOn {
    /// Multiplies the fall distance *before* the safe distance is subtracted.
    /// `BedBlock.fallOn` forwards `fallDistance * 0.5` to `Block.fallOn`.
    pub distance_scale: f32,
    /// Added after the scale, as `PointedDripstoneBlock.fallOn` does.
    pub distance_offset: f32,
    /// The `damageMultiplier` argument passed to `causeFallDamage`.
    pub damage_multiplier: f32,
    /// The source the override hands to `causeFallDamage`.
    pub source: FallSource,
}

const DEFAULT_FALL_ON: FallOn = FallOn {
    distance_scale: 1.0,
    distance_offset: 0.0,
    damage_multiplier: 1.0,
    source: FallSource::Fall,
};

/// `BedBlock.fallOn` halves the fall distance. Every bed is a `BedBlock`, and the
/// `BlockEntityType` whose valid-block set lists the beds is exactly that family, so the
/// family is read from `assets/block_behaviour_facts_1211.json` instead of a colour list
/// here.
fn is_bed_block(name: &str) -> bool {
    crate::block_registry::block_behaviour_facts()
        .and_then(|facts| facts.block(name))
        .is_some_and(|fact| fact.block_entity_type == Some("minecraft:bed"))
}

/// Vanilla 1.21.1 `Block.fallOn` overrides that change fall damage. Other
/// `fallOn` side effects (sounds, bounce velocities) belong to the physics
/// path, not to this damage-only view.
fn fall_on_for_block(name: &str, suppressing_bounce: bool, dripstone_tip_up: bool) -> FallOn {
    match name {
        "minecraft:hay_block" | "minecraft:honey_block" => FallOn {
            distance_scale: 1.0,
            distance_offset: 0.0,
            damage_multiplier: 0.2,
            source: FallSource::Fall,
        },
        // `PointedDripstoneBlock.fallOn` for an upward tip:
        // `causeFallDamage(fallDistance + 2.0F, 2.0F, damageSources().stalagmite())`.
        "minecraft:pointed_dripstone" if dripstone_tip_up => FallOn {
            distance_scale: 1.0,
            distance_offset: 2.0,
            damage_multiplier: 2.0,
            source: FallSource::Stalagmite,
        },
        // `SlimeBlock.fallOn`: a sneak-suppressed bounce delegates to the
        // default `Block.fallOn`, otherwise the landing deals no damage.
        "minecraft:slime_block" => FallOn {
            distance_scale: 1.0,
            distance_offset: 0.0,
            damage_multiplier: if suppressing_bounce { 1.0 } else { 0.0 },
            source: FallSource::Fall,
        },
        // `BedBlock.fallOn` halves the distance it hands to `Block.fallOn`, so
        // the full 3.0 safe distance still comes off the halved value. This is
        // not a 0.5 multiplier on the damage: a 5-block fall onto a bed is
        // ceil(2.5 - 3.0) = 0, while (5 - 3) * 0.5 would round up to 1.
        _ if is_bed_block(name) => FallOn {
            distance_scale: 0.5,
            distance_offset: 0.0,
            damage_multiplier: 1.0,
            source: FallSource::Fall,
        },
        _ => DEFAULT_FALL_ON,
    }
}

/// The vanilla fall-on kernel, shared by every landing a block can reshape (the
/// player path today, a mob path later): the override scales and offsets the
/// fall distance *first*, the safe distance comes off that result, and
/// `calculateFallDamage` then multiplies and rounds up. The order is the
/// contract — scaling after the subtraction would turn a 5-block drop onto a bed
/// into a hurt even though the bed's halved distance is free.
///
/// Vanilla 1.21.1 `LivingEntity.calculateFallDamage`: `Mth.ceil((double)
/// ((fallDistance - safeFallDistance) * damageMultiplier) *
/// fallDamageMultiplier)`, with the second product in `f64`. The
/// `FALL_DAMAGE_IMMUNE` tag check that precedes it is the caller's gate: an
/// immune entity never reaches this kernel.
pub fn fall_impact(distance: f32, fall_on: FallOn, attributes: FallAttributes) -> FallImpact {
    let distance = distance * fall_on.distance_scale + fall_on.distance_offset;
    let excess = distance - attributes.safe_fall_distance;
    let damage = (f64::from(excess * fall_on.damage_multiplier)
        * f64::from(attributes.damage_multiplier))
    .ceil();
    FallImpact {
        source: fall_on.source,
        damage: if damage.is_finite() && damage > 0.0 {
            damage as f32
        } else {
            0.0
        },
    }
}

/// One attribute total for `key`, read through the shared attribute provider.
///
/// `attr_of` resolves the stored base together with the equipment modifiers and
/// the mod clamp, but its answer for an entity with no stored row is the
/// provider's seed default — `0.0` for everything outside the three attributes
/// this server writes at join. A vanilla attribute instance starts from the
/// registry default instead, so an absent row keeps the vanilla value declared
/// here.
fn attribute_total(key: &str, name: &str, vanilla_default: f32) -> f32 {
    // The table guard has to be released first: `attr_of` takes the same lock.
    let stored = {
        let table = lk(attrs());
        table.get(key).and_then(|row| row.get(name)).is_some()
    };
    if stored {
        attr_of(key, name) as f32
    } else {
        vanilla_default
    }
}

/// The fall attributes vanilla `calculateFallDamage` reads for one entity key
/// (`p:<name>` for a player, `e:<eid>` for a mob). `jump_boost_bonus` is passed
/// in rather than read here so the caller owns the effects lock.
pub fn fall_attributes(key: &str, jump_boost_bonus: f32) -> FallAttributes {
    FallAttributes {
        safe_fall_distance: attribute_total(
            key,
            "generic.safe_fall_distance",
            VANILLA_SAFE_FALL_DISTANCE,
        ) + jump_boost_bonus,
        damage_multiplier: attribute_total(
            key,
            "generic.fall_damage_multiplier",
            VANILLA_FALL_DAMAGE_MULTIPLIER,
        ),
    }
}

/// One landing end to end: the block at `state` picks the `fallOn` override, the
/// attribute table for `key` supplies the safe distance and multiplier, and the
/// kernel answers the damage and the source to throw it as. No lock is taken for
/// the caller's effects; `jump_boost_bonus` arrives already resolved.
pub fn landing_impact(
    state: u32,
    distance: f32,
    key: &str,
    jump_boost_bonus: f32,
    suppressing_bounce: bool,
) -> FallImpact {
    fall_impact(
        distance,
        fall_on_at_state(state, suppressing_bounce),
        fall_attributes(key, jump_boost_bonus),
    )
}

/// `MobEffects.JUMP_BOOST` carries an `ADD_VALUE` modifier of `+1.0` per level
/// on `generic.safe_fall_distance`, so every level raises the distance the
/// player can drop without damage by one block. `Eff.id` is the zero-based
/// `MobEffects` index, which the registry table maps back to `jump_boost`.
fn jump_boost_bonus(effects: &[Eff]) -> f32 {
    effects
        .iter()
        .filter(|eff| crate::effects::effect_registry_name(eff.id + 1) == Some("jump_boost"))
        .map(|eff| eff.amp as f32 + 1.0)
        .fold(0.0, f32::max)
}

/// Reads the block at the landing position and folds its `fallOn` override.
/// Pointed dripstone only uses its stalagmite branch for an upward tip.
pub fn fall_on_at_state(state: u32, suppressing_bounce: bool) -> FallOn {
    let Some(registry) = breg() else {
        return DEFAULT_FALL_ON;
    };
    let name = registry.name_of(state);
    let dripstone_tip_up = name == "minecraft:pointed_dripstone"
        && registry.get_prop(state, "vertical_direction").as_deref() == Some("up")
        && registry.get_prop(state, "thickness").as_deref() == Some("tip");
    fall_on_for_block(name, suppressing_bounce, dripstone_tip_up)
}

/// Blocks whose collision resets vanilla fall distance while the entity is
/// inside them (`makeStuckInBlock`), plus liquids and climbable blocks whose
/// `travel`/`onClimbable` paths reset it every tick.
///
/// DEBT (AGENTS.md exception): the vanilla owners are per-class overrides —
/// `CobwebBlock`/`SweetBerryBushBlock`/`PowderSnowBlock.entityInside`,
/// `LiquidBlock`, and the datapack `#minecraft:climbable` tag.
fn resets_fall_distance(name: &str) -> bool {
    if matches!(
        name,
        "minecraft:water"
            | "minecraft:lava"
            | "minecraft:cobweb"
            | "minecraft:powder_snow"
            | "minecraft:sweet_berry_bush"
            | "minecraft:bubble_column"
    ) {
        return true;
    }
    if let Some(registry) = breg() {
        if !registry.tag_members("minecraft:climbable").is_empty() {
            let state = registry.state_of(name, None);
            if state != 0 {
                return registry.in_tag(state, "minecraft:climbable");
            }
        }
    }
    // Clean-checkout fallback when `breg()` has not loaded `#minecraft:climbable`.
    let bare = name.strip_prefix("minecraft:").unwrap_or(name);
    matches!(bare, "ladder" | "scaffolding" | "vine")
        || bare.ends_with("_vines")
        || bare.ends_with("_vines_plant")
}

fn block_resets_fall_distance(state: u32) -> bool {
    breg().is_some_and(|registry| {
        registry.in_tag(state, "minecraft:climbable")
            || resets_fall_distance(registry.name_of(state))
    })
}

fn dim_from_slot(slot: u8) -> DimId {
    DimId::ALL
        .get(usize::from(slot))
        .copied()
        .unwrap_or(DimId::Overworld)
}

/// Whether the frozen NeoForge census proved no Java listener can run. Such a
/// runtime answers the trample post from Rust, so the callback crosses the owner
/// channel but never JNI and counts as a dormant shortcut.
#[cfg(all(feature = "java-compat", feature = "neoforge-events"))]
fn java_callbacks_absent() -> bool {
    super::java_compat::NEOFORGE
        .get()
        .is_some_and(|runtime| !runtime.java_callbacks())
}

/// A build whose only loader is Fabric always runs its `land` post in Java.
#[cfg(all(feature = "java-compat", not(feature = "neoforge-events")))]
fn java_callbacks_absent() -> bool {
    false
}

fn commit(trample: Trample) -> Result<bool, String> {
    ensure_jvm_started()?;
    #[cfg(feature = "java-compat")]
    if let Some(callbacks) = CALLBACKS.get() {
        let (send, receive) = mpsc::sync_channel(0);
        callbacks
            .send(Request {
                trample,
                reply: send,
            })
            .map_err(|_| "Java game owner terminated")?;
        let committed = receive.recv().map_err(|_| "Java callback terminated")?;
        if java_callbacks_absent() {
            note_dormant_shortcut();
        }
        return committed;
    }
    // Zero JNI: no adapter is configured, so vanilla's own commit applies.
    note_dormant_shortcut();
    Ok(super::set_block_if_dim(
        dim_from_slot(trample.dim),
        trample.position.0,
        trample.position.1,
        trample.position.2,
        10,
        Some(trample.state),
    ))
}

/// Adult cow dimensions are pinned from 1.21.1 bsx static initializer, offsets 948..968.
/// Other mobs are not advertised as supported until their dimensions and landing are validated.
pub fn cow_land(mob: &Arc<Mob>, position: (i32, i32, i32), distance: f32) -> bool {
    if !crate::etype_is(mob.etype, "cow")
        || *mob.hp.lock().unwrap_or_else(|e| e.into_inner()) <= 0.0
    {
        return false;
    }
    let dim = DimId::Overworld;
    let state = block_at_dim(dim, position.0, position.1, position.2);
    if !(4286..=4293).contains(&state) {
        return false;
    }
    let random = (crate::world_rng::next_u64() >> 40) as f32 / 16777216.0;
    if !eligible(
        distance,
        random,
        true,
        false,
        GR_MOB_GRIEFING.load(Ordering::Relaxed) != 0,
        0.9,
        1.4,
    ) {
        return false;
    }
    match commit(Trample {
        dim: dim.index() as u8,
        position,
        state,
        #[cfg(feature = "java-compat")]
        distance,
    }) {
        Ok(true) => {
            note_block_update_dim(dim, position.0, position.1, position.2, 10);
            true
        }
        Ok(false) => false,
        Err(error) => {
            eprintln!("[mod-compatibility] cow landing failed: {error}");
            false
        }
    }
}

/// `Entity.noPhysics` decides whether a landing can touch the world at all:
/// `Entity.move` (`bsr.a(bts,exc)`) reads that field before collision, so an
/// entity without physics never reaches `Entity.checkFallDamage`, a block's
/// `fallOn` (`FarmBlock.fallOn` included) or the fall-damage branch. A
/// spectator is the no-physics case.
fn landing_reaches_the_world(game_mode: u8) -> bool {
    game_mode != 3
}

/// Vanilla 1.21.1 `BubbleColumnBlock.entityInside` vertical velocity update
/// (`Entity.onAboveBubbleCol` when air sits above the column, otherwise
/// `Entity.onInsideBubbleColumn`).
pub fn bubble_column_vertical_velocity(current_vy: f64, drag_down: bool, above_is_air: bool) -> f64 {
    if !current_vy.is_finite() {
        return 0.0;
    }
    match (above_is_air, drag_down) {
        (true, true) => (current_vy - 0.03).max(-0.9),
        (true, false) => (current_vy + 0.1).min(1.8),
        (false, true) => (current_vy - 0.03).max(-0.3),
        (false, false) => (current_vy + 0.06).min(0.7),
    }
}

/// Vanilla 1.21.1 `HoneyBlock.isSlidingDown` + `doSlideMovement`: an airborne
/// entity descending faster than `-0.08` while brushing a honey block face is
/// clamped to `-0.05` downward velocity and scales horizontal drift proportionally
/// when faster than `-0.13`.
pub fn honey_slide_velocity(
    vx: f64,
    vy: f64,
    vz: f64,
    ground: bool,
    touching_honey_side: bool,
) -> Option<[f64; 3]> {
    if ground || !touching_honey_side || !vy.is_finite() || vy >= -0.08 {
        return None;
    }
    if vy < -0.13 {
        let scale = -0.05 / vy;
        Some([vx * scale, -0.05, vz * scale])
    } else {
        Some([vx, -0.05, vz])
    }
}

/// Vanilla 1.21.1 `Entity.makeStuckInBlock` speed multipliers for blocks whose
/// `entityInside` slows movement (`WebBlock`, `SweetBerryBushBlock`,
/// `PowderSnowBlock`). `MobEffects.WEAVING` loosens cobwebs to `(0.5, 0.25, 0.5)`.
pub fn stuck_speed_multiplier(block_name: &str, has_weaving: bool) -> Option<[f64; 3]> {
    match block_name {
        "minecraft:cobweb" => Some(if has_weaving {
            [0.5, 0.25, 0.5]
        } else {
            [0.25, 0.05, 0.25]
        }),
        "minecraft:sweet_berry_bush" => Some([0.8, 0.75, 0.8]),
        "minecraft:powder_snow" => Some([0.9, 1.5, 0.9]),
        _ => None,
    }
}

/// Vanilla 1.21.1 `SweetBerryBushBlock.entityInside`: bushes at `age > 0` deal
/// `1.0` damage whenever horizontal displacement reaches `0.003` blocks.
pub fn sweet_berry_bush_damage(age: u8, dx: f64, dz: f64) -> Option<f32> {
    if age > 0 && (dx.abs() >= 0.003 || dz.abs() >= 0.003) {
        Some(1.0)
    } else {
        None
    }
}

/// Vanilla 1.21.1 `CampfireBlock.entityInside`: lit campfires deal `1.0`
/// (`campfire`) or `2.0` (`soul_campfire`) fire damage unless fire-immune.
pub fn campfire_contact_damage(block_name: &str, lit: bool, fire_immune: bool) -> Option<f32> {
    if !lit || fire_immune {
        return None;
    }
    match block_name {
        "minecraft:campfire" => Some(1.0),
        "minecraft:soul_campfire" => Some(2.0),
        _ => None,
    }
}

/// Vanilla 1.21.1 `CactusBlock.entityInside`: `1.0` contact damage.
pub fn cactus_contact_damage(block_name: &str) -> Option<f32> {
    (block_name == "minecraft:cactus").then_some(1.0)
}

/// Vanilla 1.21.1 `WitherRoseBlock.entityInside`: `40` game ticks (2s) of
/// Wither I for any non-invulnerable living entity.
pub fn wither_rose_effect_ticks(block_name: &str, invulnerable: bool) -> Option<i32> {
    (block_name == "minecraft:wither_rose" && !invulnerable).then_some(40)
}

/// Vanilla 1.21.1 `SlimeBlock.stepOn`: when `|vy| < 0.1` and the entity is not
/// stepping carefully (sneaking), horizontal motion scales by `0.4 + |vy| * 0.2`.
pub fn slime_step_on_speed_scale(abs_vy: f64, stepping_carefully: bool) -> Option<f64> {
    if !abs_vy.is_finite() || abs_vy >= 0.1 || stepping_carefully {
        return None;
    }
    Some(0.4 + abs_vy * 0.2)
}

/// Vanilla 1.21.1 `SlimeBlock.updateEntityAfterFallOn`: bouncing reverses the
/// downward impact speed (`sqrt(2 * g * fall_distance)` with `g = 0.08` b/t^2),
/// suppressed when sneaking or on trivial drops.
pub fn slime_bounce_velocity(fall_distance: f64, suppressing_bounce: bool) -> Option<f64> {
    if suppressing_bounce || !fall_distance.is_finite() || fall_distance <= 0.5 {
        return None;
    }
    Some((2.0 * 0.08 * fall_distance).sqrt().min(3.5))
}

/// Vanilla 1.21.1 `MagmaBlock.stepOn`: `1.0` `hot_floor` damage unless sneaking,
/// wearing Frost Walker, or fire-immune.
pub fn magma_step_on_damage(
    sneaking: bool,
    has_frost_walker: bool,
    fire_immune: bool,
) -> Option<f32> {
    if sneaking || has_frost_walker || fire_immune {
        None
    } else {
        Some(1.0)
    }
}

/// Vanilla 1.21.1 `BlockBehaviour.Properties.speedFactor` for slow-walking
/// surfaces (`soul_sand` and `honey_block` both use `0.4`).
pub fn block_speed_factor(block_name: &str) -> f32 {
    match block_name {
        "minecraft:soul_sand" | "minecraft:honey_block" => 0.4,
        _ => 1.0,
    }
}

/// Vanilla 1.21.1 `TurtleEggBlock.destroyEgg`: `1 / chance` roll (`100` for
/// `stepOn`, `3` for `fallOn`) when not stepping carefully and destruction is
/// permitted.
pub fn turtle_egg_destroy_roll(
    chance: u32,
    roll: u32,
    stepping_carefully: bool,
    can_destroy: bool,
) -> bool {
    can_destroy && !stepping_carefully && chance > 0 && roll.is_multiple_of(chance)
}

/// Decrements the `eggs` property (`4 -> 3 -> 2 -> 1 -> None` for air).
pub fn turtle_egg_next_count(eggs: u8) -> Option<u8> {
    (eggs > 1).then_some(eggs - 1)
}

/// Vanilla 1.21.1 `PowderSnowBlock.fallOn` sound selection (`getFallSounds`).
pub fn powder_snow_fall_sound(damage: f32) -> &'static str {
    if damage as i32 > 4 {
        "entity.player.big_fall"
    } else {
        "entity.player.small_fall"
    }
}

fn velocity_axis_i16(value: f64) -> i16 {
    (value.clamp(-3.9, 3.9) * 8000.0).round() as i16
}

fn send_player_velocity(me: &Client, vx: f64, vy: f64, vz: f64) {
    let pkt = velocity_pkt(
        me.eid,
        velocity_axis_i16(vx),
        velocity_axis_i16(vy),
        velocity_axis_i16(vz),
    );
    if let Ok(mut sock) = me.sock.lock() {
        let _ = send_packet(&mut sock, 0x5a, pkt);
    }
}

fn apply_hook_damage(me: &Client, amount: f32, damage_type: &str) {
    let was_alive = *me.hp.lock().unwrap_or_else(|e| e.into_inner()) > 0.0;
    if let Some(current) = live_env_damage(me, amount, damage_type) {
        if was_alive && current <= 0.0 {
            drop_player_items_on_death(me);
            player_death_broadcast(me.name.as_str(), damage_type);
        }
    }
}

fn player_effect_flags(me: &Client) -> (bool, bool) {
    let effects = me.effs.lock().unwrap_or_else(|e| e.into_inner());
    let mut fire_immune = false;
    let mut has_weaving = false;
    for eff in effects.iter() {
        match crate::effects::effect_registry_name(eff.id + 1) {
            Some("fire_resistance") => fire_immune = true,
            Some("weaving") => has_weaving = true,
            _ => {}
        }
    }
    (fire_immune, has_weaving)
}

fn destroy_turtle_egg(dim: DimId, pos: (i32, i32, i32), state: u32) -> bool {
    let Some(reg) = breg() else {
        return false;
    };
    if reg.name_of(state) != "minecraft:turtle_egg" {
        return false;
    }
    let eggs: u8 = reg
        .get_prop(state, "eggs")
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    let next = match turtle_egg_next_count(eggs) {
        Some(remaining) => reg.with_prop(state, "eggs", &remaining.to_string()),
        None => reg.state_of("minecraft:air", None),
    };
    if next != state && set_block_if_dim(dim, pos.0, pos.1, pos.2, next, Some(state)) {
        note_block_update_dim(dim, pos.0, pos.1, pos.2, next);
        play_world_sound(
            dim,
            "entity.turtle.egg_break",
            SOUND_SOURCE_BLOCKS,
            pos.0 as f64 + 0.5,
            pos.1 as f64 + 0.5,
            pos.2 as f64 + 0.5,
            0.7,
            0.9,
        );
        true
    } else {
        false
    }
}

struct MoveStep {
    dim: DimId,
    pos: (f64, f64, f64),
    delta: (f64, f64, f64),
    ground: bool,
    game_mode: u8,
    sneaking: bool,
}

/// Vanilla 1.21.1 `BigDripleafBlock` tilt progression (`none -> unstable ->
/// partial -> full -> none`) with scheduled delay ticks `(next_tilt, delay_gt)`.
/// Returns `None` when redstone-powered (powered big dripleaves never tilt).
pub fn big_dripleaf_next_tilt(current_tilt: &str, powered: bool) -> Option<(&'static str, u64)> {
    if powered {
        return None;
    }
    match current_tilt {
        "none" => Some(("unstable", 10)),
        "unstable" => Some(("partial", 10)),
        "partial" => Some(("full", 100)),
        "full" => Some(("none", 0)),
        _ => None,
    }
}

/// Vanilla 1.21.1 `EndPortalBlock.entityInside`: an unmounted entity with no
/// passengers transits from the End back to the Overworld, or from any other
/// dimension into the End.
pub fn end_portal_inside_target_dim(
    current_dim: DimId,
    has_passengers: bool,
    is_passenger: bool,
) -> Option<DimId> {
    if has_passengers || is_passenger {
        return None;
    }
    Some(if current_dim == DimId::End {
        DimId::Overworld
    } else {
        DimId::End
    })
}

/// Vanilla 1.21.1 `WaterlilyBlock.entityInside`: boats destroy lily pads on contact.
pub fn waterlily_breaks_on_entity(entity_id: &str) -> bool {
    matches!(
        entity_id,
        "minecraft:boat" | "minecraft:chest_boat" | "boat" | "chest_boat"
    )
}

/// Vanilla 1.21.1 `ButtonBlock.entityInside` (`checkPressed`): wooden buttons
/// depress when an arrow is inside them.
pub fn button_pressed_by_entity(
    is_wooden_button: bool,
    entity_id: &str,
    already_powered: bool,
) -> bool {
    is_wooden_button
        && !already_powered
        && matches!(
            entity_id,
            "minecraft:arrow" | "minecraft:spectral_arrow" | "arrow" | "spectral_arrow"
        )
}

/// Vanilla 1.21.1 `CropBlock.entityInside` / `PitcherCropBlock.entityInside`:
/// a ravager breaks crops on contact when `mobGriefing` is enabled.
pub fn crop_breaks_on_entity(is_crop: bool, entity_id: &str, mob_griefing: bool) -> bool {
    is_crop && mob_griefing && matches!(entity_id, "minecraft:ravager" | "ravager")
}

/// Vanilla 1.21.1 `FrogspawnBlock.entityInside`: a falling block destroys frogspawn.
pub fn frogspawn_breaks_on_entity(block_name: &str, entity_id: &str) -> bool {
    block_name == "minecraft:frogspawn"
        && matches!(entity_id, "minecraft:falling_block" | "falling_block")
}

/// Vanilla 1.21.1 `BlockBehaviour.entityInside` dispatcher for non-player
/// entities (`WaterlilyBlock`, `ButtonBlock`, `CropBlock`/`PitcherCropBlock`,
/// `FrogspawnBlock`, and `BigDripleafBlock`). Uses block tags from `BReg` for
/// wooden buttons and crops (data-driven). Returns `true` when the block state
/// changed.
pub fn dispatch_entity_inside_block(
    dim: DimId,
    bx: i32,
    by: i32,
    bz: i32,
    entity_id: &str,
) -> bool {
    let Some(reg) = breg() else {
        return false;
    };
    let Some(st) = block_at_loaded_dim(dim, bx, by, bz) else {
        return false;
    };
    if reg.is_air(st) {
        return false;
    }
    let name = reg.name_of(st);
    if name == "minecraft:lily_pad" && waterlily_breaks_on_entity(entity_id) {
        let air = reg.state_of("minecraft:air", None);
        if set_block_if_dim(dim, bx, by, bz, air, Some(st)) {
            note_block_update_dim(dim, bx, by, bz, air);
            return true;
        }
        return false;
    }
    if reg.in_tag(st, "minecraft:wooden_buttons") {
        let already_powered = reg.get_prop(st, "powered").as_deref() == Some("true");
        if button_pressed_by_entity(true, entity_id, already_powered) {
            let next = reg.with_prop(st, "powered", "true");
            if next != st && set_block_if_dim(dim, bx, by, bz, next, Some(st)) {
                note_block_update_dim(dim, bx, by, bz, next);
                return true;
            }
            return false;
        }
    }
    let is_crop = reg.in_tag(st, "minecraft:crops") || name == "minecraft:pitcher_crop";
    let mob_griefing = GR_MOB_GRIEFING.load(Ordering::Relaxed) != 0;
    if crop_breaks_on_entity(is_crop, entity_id, mob_griefing) {
        let air = reg.state_of("minecraft:air", None);
        if set_block_if_dim(dim, bx, by, bz, air, Some(st)) {
            note_block_update_dim(dim, bx, by, bz, air);
            return true;
        }
        return false;
    }
    if frogspawn_breaks_on_entity(name, entity_id) {
        let air = reg.state_of("minecraft:air", None);
        if set_block_if_dim(dim, bx, by, bz, air, Some(st)) {
            note_block_update_dim(dim, bx, by, bz, air);
            return true;
        }
        return false;
    }
    if name == "minecraft:big_dripleaf" {
        let powered = placement_powered(&placement_world(reg, dim), (bx, by, bz));
        let tilt = reg.get_prop(st, "tilt");
        if powered {
            if tilt.as_deref() != Some("none") {
                let reset = reg.with_prop(st, "tilt", "none");
                if reset != st && set_block_if_dim(dim, bx, by, bz, reset, Some(st)) {
                    note_block_update_dim(dim, bx, by, bz, reset);
                    return true;
                }
            }
        } else if tilt.as_deref() == Some("none") {
            if let Some((next_tilt, delay)) = big_dripleaf_next_tilt("none", false) {
                let next = reg.with_prop(st, "tilt", next_tilt);
                if next != st && set_block_if_dim(dim, bx, by, bz, next, Some(st)) {
                    note_block_update_dim(dim, bx, by, bz, next);
                    if delay > 0 {
                        schedule_block_tick_gt(dim, bx, by, bz, next, delay);
                    }
                    return true;
                }
            }
        }
    }
    false
}

/// Vanilla 1.21.1 `BlockBehaviour.entityInside` dispatcher for player movement:
/// covers `BubbleColumnBlock`, `HoneyBlock` wall-slide, `WebBlock`,
/// `SweetBerryBushBlock`, `CampfireBlock`, `CactusBlock`, `WitherRoseBlock`,
/// `LavaCauldronBlock`, and `LayeredCauldronBlock`. Returns `true` when the
/// block resets fall distance (for example honey sliding).
fn dispatch_entity_inside(me: &Client, step: &MoveStep, feet: u32) -> bool {
    let Some(reg) = breg() else {
        return false;
    };
    let (x, y, z) = step.pos;
    let (dx, dy, dz) = step.delta;
    let dim = step.dim;
    let ground = step.ground;
    let bx = x.floor() as i32;
    let by = y.floor() as i32;
    let bz = z.floor() as i32;
    let feet_name = reg.name_of(feet);
    let (fire_immune, has_weaving) = player_effect_flags(me);
    let invulnerable = step.game_mode == 1;
    let fire_damage_enabled = GR_FIRE_DAMAGE.load(Ordering::Relaxed) != 0;
    let mut reset_fall = false;

    match feet_name {
        "minecraft:bubble_column" => {
            let drag_down = reg.get_prop(feet, "drag").as_deref() == Some("true");
            let above_is_air = block_at_loaded_dim(dim, bx, by + 1, bz)
                .is_none_or(|st| reg.is_air(st));
            let next_vy = bubble_column_vertical_velocity(dy, drag_down, above_is_air);
            // Vanilla refills breath inside any bubble column.
            let max_air = server_ticks(AIR_SUPPLY_GT) as i32;
            let mut air = me.air.lock().unwrap_or_else(|e| e.into_inner());
            *air = (*air + 4).min(max_air);
            drop(air);
            send_player_velocity(me, dx, next_vy, dz);
            reset_fall = true;
        }
        "minecraft:cobweb" => {
            if !invulnerable {
                if let Some(mult) = stuck_speed_multiplier(feet_name, has_weaving) {
                    if !ground || dx.abs() > 0.05 || dz.abs() > 0.05 {
                        send_player_velocity(me, dx * mult[0], dy * mult[1], dz * mult[2]);
                    }
                }
            }
            reset_fall = true;
        }
        "minecraft:sweet_berry_bush" => {
            if !invulnerable {
                if let Some(mult) = stuck_speed_multiplier(feet_name, false) {
                    if dx.abs() > 0.08 || dz.abs() > 0.08 {
                        send_player_velocity(me, dx * mult[0], dy * mult[1], dz * mult[2]);
                    }
                }
                let age: u8 = reg
                    .get_prop(feet, "age")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                if let Some(dmg) = sweet_berry_bush_damage(age, dx, dz) {
                    apply_hook_damage(me, dmg, "sweet_berry_bush");
                }
            }
            reset_fall = true;
        }
        "minecraft:campfire" | "minecraft:soul_campfire" => {
            if !invulnerable && fire_damage_enabled {
                let lit = reg.get_prop(feet, "lit").as_deref() == Some("true");
                if let Some(dmg) = campfire_contact_damage(feet_name, lit, fire_immune) {
                    apply_hook_damage(me, dmg, "campfire");
                }
            }
        }
        "minecraft:cactus" => {
            if !invulnerable {
                if let Some(dmg) = cactus_contact_damage(feet_name) {
                    apply_hook_damage(me, dmg, "cactus");
                }
            }
        }
        "minecraft:wither_rose" => {
            if let Some(ticks) = wither_rose_effect_ticks(feet_name, invulnerable) {
                if let Some(wither_id) = crate::effects::effect_registry_id("wither")
                    .and_then(crate::effects::effect_internal_id)
                {
                    w_be_grant_effect(me, wither_id, 0, ticks);
                }
            }
        }
        "minecraft:lava_cauldron" => {
            if !invulnerable && !fire_immune && fire_damage_enabled && y - f64::from(by) < 0.9375 {
                let burn = server_ticks(300) as i32;
                let mut timers = player_fire_ticks()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let cur = timers.entry(me.eid).or_insert(0);
                *cur = (*cur).max(burn);
                drop(timers);
                apply_hook_damage(me, 4.0, "lava");
            }
        }
        "minecraft:water_cauldron" | "minecraft:powder_snow_cauldron"
            if y - f64::from(by) < 0.9375 =>
        {
            let extinguished = {
                let mut timers = player_fire_ticks()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                timers.remove(&me.eid).is_some_and(|ticks| ticks > 0)
            };
            if extinguished {
                let level: u8 = reg
                    .get_prop(feet, "level")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(1);
                let next = if level > 1 {
                    reg.with_prop(feet, "level", &(level - 1).to_string())
                } else {
                    reg.state_of("minecraft:cauldron", None)
                };
                if next != feet && set_block_if_dim(dim, bx, by, bz, next, Some(feet)) {
                    note_block_update_dim(dim, bx, by, bz, next);
                }
                play_world_sound(
                    dim,
                    "entity.generic.extinguish_fire",
                    SOUND_SOURCE_PLAYERS,
                    x,
                    y,
                    z,
                    0.7,
                    1.6,
                );
            }
        }
        "minecraft:big_dripleaf" => {
            let powered = placement_powered(&placement_world(reg, dim), (bx, by, bz));
            let tilt = reg.get_prop(feet, "tilt");
            if powered {
                if tilt.as_deref() != Some("none") {
                    let reset = reg.with_prop(feet, "tilt", "none");
                    if reset != feet && set_block_if_dim(dim, bx, by, bz, reset, Some(feet)) {
                        note_block_update_dim(dim, bx, by, bz, reset);
                    }
                }
            } else if tilt.as_deref() == Some("none") {
                if let Some((next_tilt, delay)) = big_dripleaf_next_tilt("none", false) {
                    let next = reg.with_prop(feet, "tilt", next_tilt);
                    if next != feet && set_block_if_dim(dim, bx, by, bz, next, Some(feet)) {
                        note_block_update_dim(dim, bx, by, bz, next);
                        if delay > 0 {
                            schedule_block_tick_gt(dim, bx, by, bz, next, delay);
                        }
                        play_world_sound(
                            dim,
                            "block.big_dripleaf.tilt_down",
                            SOUND_SOURCE_BLOCKS,
                            x,
                            y,
                            z,
                            0.8,
                            1.0,
                        );
                    }
                }
            }
        }
        "minecraft:sculk_shrieker" => {
            if step.game_mode != 1 && step.game_mode != 3 {
                let sneaking = *me.sneaking.lock().unwrap_or_else(|e| e.into_inner());
                if !sneaking
                    && reg.get_prop(feet, "can_summon").as_deref() == Some("true")
                    && reg.get_prop(feet, "shrieking").as_deref() != Some("true")
                {
                    on_sculk_shrieker_vibration(
                        me.uuid,
                        (bx, by, bz),
                        false,
                        TICK.load(Ordering::Relaxed),
                    );
                }
            }
        }
        "minecraft:end_portal" if end_portal_inside_target_dim(dim, false, false).is_some() => {
            let already_in = *me.in_portal.lock().unwrap_or_else(|e| e.into_inner());
            if !already_in {
                let client_arc = clients()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .iter()
                    .find(|c| c.eid == me.eid)
                    .cloned();
                if let Some(client_arc) = client_arc {
                    let (_, _, _, yaw, pitch, _) =
                        *me.pos.lock().unwrap_or_else(|e| e.into_inner());
                    enter_portal(
                        &client_arc,
                        feet,
                        bx,
                        by,
                        bz,
                        yaw,
                        pitch,
                        live_view_distance(),
                    );
                }
            }
            reset_fall = true;
        }
        _ => {}
    }

    // `HoneyBlock.entityInside`: sliding down any horizontally adjacent honey
    // block clamps descent to `-0.05` and resets fall distance.
    if !ground && dy < -0.08 {
        let touching_honey = [(1, 0), (-1, 0), (0, 1), (0, -1)]
            .iter()
            .any(|&(ox, oz)| {
                let nbx = bx + ox;
                let nbz = bz + oz;
                let close_x = (x - (f64::from(nbx) + 0.5)).abs() <= 0.80;
                let close_z = (z - (f64::from(nbz) + 0.5)).abs() <= 0.80;
                close_x
                    && close_z
                    && block_at_loaded_dim(dim, nbx, by, nbz)
                        .is_some_and(|st| reg.name_of(st) == "minecraft:honey_block")
            });
        if let Some(slide) = honey_slide_velocity(dx, dy, dz, ground, touching_honey) {
            send_player_velocity(me, slide[0], slide[1], slide[2]);
            reset_fall = true;
        }
    }

    reset_fall
}

/// Vanilla 1.21.1 `Block.stepOn` dispatcher for grounded player movement:
/// covers `SlimeBlock`, `MagmaBlock`, `RedStoneOreBlock`, `TurtleEggBlock`,
/// `SculkSensorBlock`, and `SoulSandBlock`/`HoneyBlock` speed factors.
fn dispatch_step_on(me: &Client, step: &MoveStep, pos: (i32, i32, i32), state: u32) {
    let Some(reg) = breg() else {
        return;
    };
    let dim = step.dim;
    let sneaking = step.sneaking;
    let (dx, dy, dz) = step.delta;
    let name = reg.name_of(state);
    let moved_horiz = dx.abs() > 1.0e-3 || dz.abs() > 1.0e-3;
    let invulnerable = step.game_mode == 1;

    match name {
        "minecraft:slime_block" => {
            if !invulnerable && moved_horiz {
                if let Some(scale) = slime_step_on_speed_scale(dy.abs(), sneaking) {
                    send_player_velocity(me, dx * scale, dy, dz * scale);
                }
            }
        }
        "minecraft:magma_block" => {
            if !invulnerable && GR_FIRE_DAMAGE.load(Ordering::Relaxed) != 0 {
                let (fire_immune, _) = player_effect_flags(me);
                let has_frost_walker = {
                    let iv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                    iv.get(&8i16)
                        .is_some_and(|v| enchant_level(&v.2, 14) > 0)
                };
                if let Some(dmg) = magma_step_on_damage(sneaking, has_frost_walker, fire_immune) {
                    apply_hook_damage(me, dmg, "hot_floor");
                }
            }
        }
        "minecraft:redstone_ore" | "minecraft:deepslate_redstone_ore" => {
            if !sneaking && reg.get_prop(state, "lit").as_deref() == Some("false") {
                let lit = reg.with_prop(state, "lit", "true");
                if lit != state && set_block_if_dim(dim, pos.0, pos.1, pos.2, lit, Some(state)) {
                    note_block_update_dim(dim, pos.0, pos.1, pos.2, lit);
                }
            }
        }
        "minecraft:turtle_egg" => {
            if moved_horiz {
                let roll = (crate::world_rng::next_u64() >> 32) as u32;
                if turtle_egg_destroy_roll(100, roll, sneaking, true) {
                    let _ = destroy_turtle_egg(dim, pos, state);
                }
            }
        }
        "minecraft:sculk_sensor" | "minecraft:calibrated_sculk_sensor" => {
            if !sneaking
                && moved_horiz
                && reg.get_prop(state, "sculk_sensor_phase").as_deref() == Some("inactive")
            {
                let active = reg.with_prop(
                    reg.with_prop(state, "sculk_sensor_phase", "active"),
                    "power",
                    "1",
                );
                if active != state
                    && set_block_if_dim(dim, pos.0, pos.1, pos.2, active, Some(state))
                {
                    note_block_update_dim(dim, pos.0, pos.1, pos.2, active);
                    play_world_sound(
                        dim,
                        "block.sculk_sensor.clicking",
                        SOUND_SOURCE_BLOCKS,
                        f64::from(pos.0) + 0.5,
                        f64::from(pos.1) + 0.5,
                        f64::from(pos.2) + 0.5,
                        1.0,
                        1.0,
                    );
                }
            }
        }
        "minecraft:soul_sand" | "minecraft:honey_block" => {
            let factor = f64::from(block_speed_factor(name));
            if !invulnerable && moved_horiz && (dx.hypot(dz) > 0.25) {
                send_player_velocity(me, dx * factor, dy, dz * factor);
            }
        }
        _ => {}
    }
}

pub fn player_move(me: &Arc<Client>, previous_y: f64, previous_ground: bool) {
    // A spectator's move never lands on anything, so no trample, no fall
    // damage and no fall bookkeeping runs for them — the client still reports
    // `on_ground`, but vanilla never acts on it.
    let game_mode = *me.gm.lock().unwrap_or_else(|e| e.into_inner());
    if !landing_reaches_the_world(game_mode) {
        return;
    }
    let (x, y, z, _, _, ground) = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
    if !x.is_finite() || !y.is_finite() || !z.is_finite() {
        return;
    }
    let (lx, ly, lz) = *me.lastp.lock().unwrap_or_else(|e| e.into_inner());
    let (dx, dy, dz) = (x - lx, y - ly, z - lz);
    let sneaking = *me.sneaking.lock().unwrap_or_else(|e| e.into_inner());
    let dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
    let water = name_to_state("water").unwrap_or(u32::MAX);
    // Block containing a point in the player's current dimension. Uses the
    // non-generating loaded-chunk lookup so moving over frontier chunks never
    // blocks the network worker on `gen_lock_dim`.
    let block_containing = |px: f64, py: f64, pz: f64| {
        block_at_loaded_dim(dim, px.floor() as i32, py.floor() as i32, pz.floor() as i32)
            .unwrap_or(0)
    };
    let step = MoveStep {
        dim,
        pos: (x, y, z),
        delta: (dx, dy, dz),
        ground,
        game_mode,
        sneaking,
    };
    let feet = block_containing(x, y, z);
    let inside_resets_fall = dispatch_entity_inside(me, &step, feet);
    let gliding = *me.fall_fly.lock().unwrap_or_else(|e| e.into_inner());
    let mut peak = me.fall_from.lock().unwrap_or_else(|e| e.into_inner());
    if !ground && y > *peak {
        *peak = y;
    }
    if !ground {
        // Vanilla resets the fall distance every tick while the entity is in a
        // liquid, stuck in a speed-multiplying block, or on a climbable. The two
        // positions the existing liquid probes already sample cover the rest of
        // that set (cobweb/powder snow/sweet berries and the vine family).
        let head = block_containing(x, y + 1.0, z);
        let resets = gliding
            || inside_resets_fall
            || feet == water
            || head == water
            || block_resets_fall_distance(feet)
            || block_resets_fall_distance(head);
        if resets {
            *peak = y;
        }
    }
    if ground {
        let step_pos = (x.floor() as i32, (y - 0.2).floor() as i32, z.floor() as i32);
        let step_state = block_at_loaded_dim(dim, step_pos.0, step_pos.1, step_pos.2).unwrap_or(0);
        drop(peak);
        dispatch_step_on(me, &step, step_pos, step_state);
        peak = me.fall_from.lock().unwrap_or_else(|e| e.into_inner());
    }
    if !ground {
        return;
    }
    if previous_ground {
        *peak = y;
        return;
    }
    // Vanilla `Entity.checkFallDamage` (`bsr.a(DZLdtc;Ljd;)V`) accumulates
    // `-dy` into `fallDistance` only when `!onGround`. On the `onGround == true`
    // landing tick, `dy` for the landing step is not added before `fallOn` runs
    // and `resetFallDistance()` clears it.
    let distance = (*peak - previous_y).max(0.0);
    *peak = y;
    drop(peak);
    let position = (x.floor() as i32, (y - 0.2).floor() as i32, z.floor() as i32);
    let state = block_at_dim(dim, position.0, position.1, position.2);
    let wet = block_containing(x, y - 0.5, z) == water || block_containing(x, y, z) == water;
    let height = if gliding {
        0.6
    } else if sneaking {
        1.5
    } else {
        1.8
    };
    if (4286..=4293).contains(&state) && !wet && *me.hp.lock().unwrap_or_else(|e| e.into_inner()) > 0.0 {
        let random = (crate::world_rng::next_u64() >> 40) as f32 / 16777216.0;
        if eligible(distance as f32, random, true, true, true, 0.6, height) {
            match commit(Trample {
                dim: dim.index() as u8,
                position,
                state,
                #[cfg(feature = "java-compat")]
                distance: distance as f32,
            }) {
                Ok(true) => note_block_update_dim(dim, position.0, position.1, position.2, 10),
                Ok(false) => {}
                Err(error) => {
                    // Fail closed. Never apply an unreviewed vanilla fallback after callback failure.
                    eprintln!("[mod-compatibility] landing failed: {error}");
                    let _ = me.sock.lock().unwrap_or_else(|e| e.into_inner()).shutdown(std::net::Shutdown::Both);
                    return;
                }
            }
        }
    }
    // `TurtleEggBlock.fallOn`: 1-in-3 destroy roll on landing when not sneaking.
    if distance > 0.5
        && breg().is_some_and(|reg| reg.name_of(state) == "minecraft:turtle_egg")
    {
        let roll = (crate::world_rng::next_u64() >> 32) as u32;
        if turtle_egg_destroy_roll(3, roll, sneaking, true) {
            let _ = destroy_turtle_egg(dim, position, state);
        }
    }
    // `SlimeBlock.updateEntityAfterFallOn`: bounce upward unless sneaking.
    if breg().is_some_and(|reg| reg.name_of(state) == "minecraft:slime_block") {
        if let Some(bounce_vy) = slime_bounce_velocity(distance, sneaking) {
            send_player_velocity(me, dx, bounce_vy, dz);
            play_world_sound(
                dim,
                "block.slime_block.fall",
                SOUND_SOURCE_BLOCKS,
                x,
                y,
                z,
                1.0,
                1.0,
            );
        }
    }
    // Cancellation changes farmland conversion only; the existing damage path still runs.
    // Creative (`abilities.invulnerable`) lands without fall damage — the same
    // mode read the no-physics gate above already took.
    if !wet && game_mode != 1 && GR_FALL_DAMAGE.load(Ordering::Relaxed) != 0 {
        let suppressing_bounce = sneaking;
        // Jump Boost's safe-fall-distance modifier is part of the vanilla
        // `calculateFallDamage` attribute total, so read it under the effects
        // lock and release that lock before the kernel takes an attribute-table
        // lock.
        let jump_boost = {
            let effects = me.effs.lock().unwrap_or_else(|e| e.into_inner());
            jump_boost_bonus(effects.as_slice())
        };
        let impact = landing_impact(
            state,
            distance as f32,
            &format!("p:{}", me.name),
            jump_boost,
            suppressing_bounce,
        );
        if impact.damage <= 0.0 {
            return;
        }
        // `LivingEntity.hurt` -> `getFallSound(damage)` + `playBlockFallSound`:
        // both fire only when the computed damage is positive, both travel
        // through `Entity.playSound` — the entity's own sound source at the
        // entity position — and the block thud uses the `SoundType` of the
        // block under the feet (`BlockPos.containing(x, y - 0.2, z)`, which is
        // the same `position`/`state` this function already sampled). Players
        // override the fall-sound pair to `entity.player.*`; `damage > 4`
        // (the integer-truncated damage, like vanilla's `if_icmple`) picks the
        // big variant.
        let fall_sound = if breg().is_some_and(|reg| reg.name_of(state) == "minecraft:powder_snow")
        {
            powder_snow_fall_sound(impact.damage)
        } else if impact.damage as i32 > 4 {
            "entity.player.big_fall"
        } else {
            "entity.player.small_fall"
        };
        play_world_sound(dim, fall_sound, SOUND_SOURCE_PLAYERS, x, y, z, 1.0, 1.0);
        if !crate::block_registry::breg().is_some_and(|reg| reg.is_air(state)) {
            if let Some(group) = block_sound_group(state) {
                play_world_sound(
                    dim,
                    group.fall_sound,
                    SOUND_SOURCE_PLAYERS,
                    x,
                    y,
                    z,
                    group.volume * 0.5,
                    group.pitch * 0.75,
                );
            }
        }
        let was_alive = *me.hp.lock().unwrap_or_else(|e| e.into_inner()) > 0.0;
        // Typed source: `stalagmite` for an upward dripstone tip and `fall` for
        // every other landing, so armor is bypassed, the source's own tag set
        // drives EPF, and the hurt/health packets plus Damage Event go out
        // through the shared pipeline.
        let current = live_env_damage(me, impact.damage, impact.source.damage_type())
            .unwrap_or_else(|| *lk(&me.hp));
        // Vanilla `die` on a lethal landing: the death sweep's
        // `lethal_damage_type` never sees this hit (it lands between ticks),
        // so the landing path broadcasts the vanilla message itself — once,
        // only when this impact actually killed (a totem save or an
        // already-dead player stays silent). The source decides the line:
        // `fell from a high place` for `fall`, `impaled on a stalagmite` for
        // the dripstone tip.
        if was_alive && current <= 0.0 {
            drop_player_items_on_death(me);
            player_death_broadcast(me.name.as_str(), impact.source.damage_type());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "java-compat")]
    fn take_armed() -> Option<LazyJvmConfig> {
        let mut state = lk(&LAZY);
        if !matches!(&*state, LazyJvmState::Armed(_)) {
            return None;
        }
        match std::mem::replace(&mut *state, LazyJvmState::Started) {
            LazyJvmState::Armed(config) => Some(config),
            _ => None,
        }
    }

    /// Callbacks that never crossed JNI because no Java owner was configured.
    fn jvm_dormant_shortcuts() -> u64 {
        JVM_DORMANT.load(Ordering::Relaxed)
    }
    /// P1-11: a spectator has `Entity.noPhysics`, so vanilla never runs their
    /// `checkFallDamage`/`FarmBlock.fallOn`. The landing bookkeeping is the
    /// observable proxy: the fall peak is consumed only when a landing is
    /// processed, so a spectating player's peak must survive untouched while a
    /// survival player's is reset to the landing height.
    #[test]
    fn a_spectator_landing_never_reaches_the_world() {
        // Touches process-global server state; serialized on the world guard.
        let _guard = crate::world_guard();

        assert!(!landing_reaches_the_world(3));
        for mode in [0u8, 1, 2] {
            assert!(landing_reaches_the_world(mode), "game mode {mode} lands");
        }

        let (client, _peer) = crate::effect_tests::client_pair();
        let client = Arc::new(client);
        let land = |mode: u8| {
            *client.gm.lock().unwrap_or_else(|e| e.into_inner()) = mode;
            *client.pos.lock().unwrap_or_else(|e| e.into_inner()) =
                (0.5, 70.0, 0.5, 0.0, 0.0, true);
            *client.fall_from.lock().unwrap_or_else(|e| e.into_inner()) = 70.5;
            player_move(&client, 70.0, false);
            *client.fall_from.lock().unwrap_or_else(|e| e.into_inner())
        };
        assert_eq!(
            land(3),
            70.5,
            "a spectator's landing must not consume the fall"
        );
        assert_eq!(
            land(0),
            70.0,
            "a survival landing consumes the fall exactly once"
        );
    }

    /// Vanilla `Entity.checkFallDamage` (`bsr.a(DZLdtc;Ljd;)V`) only accumulates
    /// `-dy` on `!onGround` ticks; the final `onGround == true` landing step is
    /// not added to `fallDistance`. Stepping down 10 blocks in 2-block airborne
    /// increments (`80 -> 78 -> 76 -> 74 -> 72`) and landing (`72 -> 70`) deals
    /// `8 - 3 = 5.0` HP (`hp = 15.0`), not `10 - 3 = 7.0` HP (`hp = 13.0`).
    #[test]
    fn w38_landing_tick_does_not_accumulate_into_fall_distance() {
        let _guard = crate::world_guard();
        let (client, _peer) = crate::effect_tests::client_pair();
        let client = Arc::new(client);
        let dim = *client.dim.lock().unwrap_or_else(|e| e.into_inner());
        let saved_floor = block_at_dim(dim, 0, 69, 0);
        let saved_gr = GR_FALL_DAMAGE.swap(1, Ordering::Relaxed);
        let stone = name_to_state("stone").unwrap_or(1);
        place_block_dim(dim, 0, 69, 0, stone);

        *client.gm.lock().unwrap_or_else(|e| e.into_inner()) = 0;
        *client.hp.lock().unwrap_or_else(|e| e.into_inner()) = 20.0;
        *client.invulnerable.lock().unwrap_or_else(|e| e.into_inner()) = 0;
        *client.fall_from.lock().unwrap_or_else(|e| e.into_inner()) = 80.0;
        *client.pos.lock().unwrap_or_else(|e| e.into_inner()) = (0.5, 80.0, 0.5, 0.0, 0.0, false);

        let mut prev_y = 80.0;
        for next_y in [80.0, 78.0, 76.0, 74.0, 72.0] {
            *client.pos.lock().unwrap_or_else(|e| e.into_inner()) =
                (0.5, next_y, 0.5, 0.0, 0.0, false);
            player_move(&client, prev_y, false);
            prev_y = next_y;
        }
        *client.pos.lock().unwrap_or_else(|e| e.into_inner()) = (0.5, 70.0, 0.5, 0.0, 0.0, true);
        player_move(&client, prev_y, false);

        let hp = *client.hp.lock().unwrap_or_else(|e| e.into_inner());
        let peak = *client.fall_from.lock().unwrap_or_else(|e| e.into_inner());
        place_block_dim(dim, 0, 69, 0, saved_floor);
        GR_FALL_DAMAGE.store(saved_gr, Ordering::Relaxed);

        assert_eq!(hp, 15.0, "expected 5.0 fall damage (8 - 3), leaving 15.0 HP");
        assert_eq!(peak, 70.0, "fall_from resets to landing height");
    }

    /// The attribute totals a vanilla player with no stored row lands with.
    fn vanilla_attributes(jump_boost: f32) -> FallAttributes {
        FallAttributes {
            safe_fall_distance: VANILLA_SAFE_FALL_DISTANCE + jump_boost,
            damage_multiplier: VANILLA_FALL_DAMAGE_MULTIPLIER,
        }
    }

    fn fall_damage(name: &str, distance: f32, sneaking: bool, dripstone_tip_up: bool) -> f32 {
        fall_impact(
            distance,
            fall_on_for_block(name, sneaking, dripstone_tip_up),
            vanilla_attributes(0.0),
        )
        .damage
    }

    #[cfg(megu_vanilla_data)]
    fn jump_boost_effect(amplifier: i32) -> Eff {
        Eff {
            id: 7,
            amp: amplifier,
            left: 200,
        }
    }

    #[test]
    fn vanilla_1_21_1_fall_on_multipliers_match_bytecode() {
        // Default `Block.fallOn`: causeFallDamage(distance, 1.0), so the safe
        // distance comes off the raw distance.
        assert_eq!(fall_damage("minecraft:stone", 3.0, false, false), 0.0);
        assert_eq!(fall_damage("minecraft:stone", 4.0, false, false), 1.0);
        assert_eq!(fall_damage("minecraft:stone", 10.0, false, false), 7.0);

        // HayBlock.fallOn: 0.2x damage multiplier after the safe distance.
        // (8 - 3) * 0.2 is exactly 1.0; 6 * 0.2 rounds up to 2 like Mth.ceil.
        assert_eq!(fall_damage("minecraft:hay_block", 8.0, false, false), 1.0);
        assert_eq!(fall_damage("minecraft:hay_block", 9.0, false, false), 2.0);
        // 5 - 3 = 2 scaled by 0.2 is 0.4, which Mth.ceil rounds up to 1.
        assert_eq!(fall_damage("minecraft:hay_block", 5.0, false, false), 1.0);

        // HoneyBlock.fallOn: the same 0.2x multiplier as hay.
        assert_eq!(fall_damage("minecraft:honey_block", 8.0, false, false), 1.0);
        assert_eq!(fall_damage("minecraft:honey_block", 9.0, false, false), 2.0);

        // BedBlock.fallOn halves the *distance*, not the damage: every color
        // lands on `Block.fallOn(distance * 0.5)` with the default 1.0
        // multiplier, so the 3.0 safe distance comes off the halved value.
        // The sixteen bed colours, pinned here as the expectation: the production
        // predicate reads the artifact's `blockEntityType` instead of this list.
        let beds = [
            "minecraft:white_bed",
            "minecraft:orange_bed",
            "minecraft:magenta_bed",
            "minecraft:light_blue_bed",
            "minecraft:yellow_bed",
            "minecraft:lime_bed",
            "minecraft:pink_bed",
            "minecraft:gray_bed",
            "minecraft:light_gray_bed",
            "minecraft:cyan_bed",
            "minecraft:purple_bed",
            "minecraft:blue_bed",
            "minecraft:brown_bed",
            "minecraft:green_bed",
            "minecraft:red_bed",
            "minecraft:black_bed",
        ];
        if !crate::block_behaviour_facts_test_ready() {
            return;
        }
        for bed in beds {
            assert_eq!(
                fall_damage(bed, 5.0, false, false),
                0.0,
                "{bed}: ceil(2.5 - 3.0) is not a hurt"
            );
            assert_eq!(
                fall_damage(bed, 8.0, false, false),
                1.0,
                "{bed}: ceil(4.0 - 3.0)"
            );
            assert_eq!(fall_damage(bed, 9.0, false, false), 2.0, "{bed}");
        }
        // The distinction matters: as a 0.5 damage multiplier a 5-block drop
        // would round (5 - 3) * 0.5 up to a full point of damage.
        assert_ne!(
            fall_damage("minecraft:red_bed", 5.0, false, false),
            (5.0f32 - VANILLA_SAFE_FALL_DISTANCE) * 0.5
        );

        // SlimeBlock.fallOn: no damage unless sneaking suppresses the bounce,
        // in which case the default 1.0 multiplier returns.
        assert_eq!(
            fall_damage("minecraft:slime_block", 100.0, false, false),
            0.0
        );
        assert_eq!(fall_damage("minecraft:slime_block", 5.0, true, false), 2.0);
        assert_eq!(fall_damage("minecraft:slime_block", 4.0, true, false), 1.0);
        assert_eq!(
            fall_damage("minecraft:slime_block", 100.0, true, false),
            97.0
        );

        // PointedDripstoneBlock.fallOn for an upward tip:
        // causeFallDamage(distance + 2.0, 2.0), i.e. ceil((d + 2 - 3) * 2).
        assert_eq!(
            fall_damage("minecraft:pointed_dripstone", 1.5, false, true),
            1.0
        );
        assert_eq!(
            fall_damage("minecraft:pointed_dripstone", 4.0, false, true),
            6.0
        );
        // A downward tip or a non-tip thickness uses `Block.fallOn` and never
        // picks up the stalagmite extra distance and multiplier.
        assert_eq!(
            fall_damage("minecraft:pointed_dripstone", 4.0, false, false),
            1.0
        );
        assert_eq!(
            fall_damage("minecraft:pointed_dripstone", 1.5, false, false),
            0.0
        );
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn jump_boost_raises_the_safe_fall_distance_by_one_block_per_level() {
        // `MobEffects.JUMP_BOOST` adds an ADD_VALUE modifier of +1.0 per level
        // on generic.safe_fall_distance, so it behaves exactly like a larger
        // safe distance (or, here, a smaller effective fall).
        assert_eq!(jump_boost_bonus(&[]), 0.0);
        assert_eq!(jump_boost_bonus(&[jump_boost_effect(0)]), 1.0);
        assert_eq!(jump_boost_bonus(&[jump_boost_effect(1)]), 2.0);
        // A non-Jump-Boost effect contributes nothing.
        assert_eq!(
            jump_boost_bonus(&[Eff {
                id: 0,
                amp: 3,
                left: 200,
            }]),
            0.0
        );
        // Duplicate instances (the server keeps one per effect, but a save or
        // a mod can supply more) use the strongest level.
        assert_eq!(
            jump_boost_bonus(&[jump_boost_effect(0), jump_boost_effect(2)]),
            3.0
        );

        let stone = |distance: f32, amplifier: i32| {
            fall_impact(
                distance,
                fall_on_for_block("minecraft:stone", false, false),
                vanilla_attributes(jump_boost_bonus(&[jump_boost_effect(amplifier)])),
            )
            .damage
        };
        // Level I turns a 4-block drop into a safe one: 4 - 3 - 1 = 0.
        assert_eq!(stone(4.0, 0), 0.0);
        assert_eq!(stone(5.0, 0), 1.0);
        assert_eq!(stone(6.0, 1), 1.0);
        assert_eq!(stone(6.0, 0), 2.0);

        // The modifier is part of the safe-distance total, so it applies after
        // a `fallOn` override has changed the distance: a bed's halved 8-block
        // drop is ceil(4 - 3 - 1) = 0 and hay's 9-block drop is
        // ceil((9 - 3 - 1) * 0.2) = 1.
        let with_jump_boost = |name: &str, distance: f32| {
            fall_impact(
                distance,
                fall_on_for_block(name, false, false),
                vanilla_attributes(jump_boost_bonus(&[jump_boost_effect(0)])),
            )
            .damage
        };
        assert_eq!(with_jump_boost("minecraft:red_bed", 8.0), 0.0);
        assert_eq!(with_jump_boost("minecraft:hay_block", 9.0), 1.0);
        // Stalagmite extra distance and multiplier fold in too:
        // ceil((8 + 2 - 3 - 1) * 2) = 12.
        assert_eq!(
            fall_impact(
                8.0,
                fall_on_for_block("minecraft:pointed_dripstone", false, true),
                vanilla_attributes(jump_boost_bonus(&[jump_boost_effect(0)])),
            )
            .damage,
            12.0
        );
    }

    #[test]
    fn fall_damage_is_never_negative_or_nan() {
        let stone = fall_on_for_block("minecraft:stone", false, false);
        let at = |distance: f32| fall_impact(distance, stone, vanilla_attributes(0.0)).damage;
        assert_eq!(at(0.0), 0.0);
        assert_eq!(at(2.5), 0.0);
        assert_eq!(at(f32::NAN), 0.0);
        assert_eq!(at(f32::INFINITY), 0.0);
        // Exactly on the boundary Mth.ceil still returns the safe value, so a
        // 4.0 fall is the first point of damage.
        assert_eq!(at(VANILLA_SAFE_FALL_DISTANCE), 0.0);
        assert_eq!(at(VANILLA_SAFE_FALL_DISTANCE + 0.5), 1.0);
    }

    /// The kernel's order is the parity contract: a `fallOn` override reshapes
    /// the distance *before* the safe distance comes off, so a bed's halved drop
    /// can be free even though the same numbers read as a 0.5 damage multiplier
    /// are a hurt.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn fall_on_reshapes_the_distance_before_the_safe_distance_comes_off() {
        // 5 -> 2.5 - 3.0 never reaches a hurt.
        assert_eq!(
            fall_impact(
                5.0,
                fall_on_for_block("minecraft:red_bed", false, false),
                vanilla_attributes(0.0)
            ),
            FallImpact {
                source: FallSource::Fall,
                damage: 0.0,
            }
        );
        // (5 - 3) * 0.5 rounds up to a full point, so the two shapes differ.
        assert_eq!(
            fall_impact(
                5.0,
                FallOn {
                    distance_scale: 1.0,
                    distance_offset: 0.0,
                    damage_multiplier: 0.5,
                    source: FallSource::Fall,
                },
                vanilla_attributes(0.0)
            )
            .damage,
            1.0
        );
        // The stalagmite offset lands before the subtraction too: 1.5 + 2.0
        // leaves 0.5 for the 2.0 multiplier to round up into one point.
        assert_eq!(
            fall_impact(
                1.5,
                fall_on_for_block("minecraft:pointed_dripstone", false, true),
                vanilla_attributes(0.0)
            ),
            FallImpact {
                source: FallSource::Stalagmite,
                damage: 1.0,
            }
        );
    }

    /// `PointedDripstoneBlock.fallOn` throws `damageSources().stalagmite()` for
    /// an upward tip and `Block.fallOn`'s `fall` for every other landing, so a
    /// lethal dripstone landing reads the stalagmite line rather than "fell from
    /// a high place".
    #[test]
    fn pointed_dripstone_tip_reports_the_stalagmite_source() {
        let tip_up = fall_on_for_block("minecraft:pointed_dripstone", false, true);
        assert_eq!(tip_up.source, FallSource::Stalagmite);
        assert_eq!(tip_up.source.damage_type(), "stalagmite");
        assert_eq!(
            format_vanilla_death_message("Steve", tip_up.source.damage_type(), None, None),
            "Steve was impaled on a stalagmite"
        );
        // A downward tip, a non-tip thickness and every other `fallOn` override
        // keep the plain `fall` source and its death message.
        for sneak in [false, true] {
            assert_eq!(
                fall_on_for_block("minecraft:pointed_dripstone", sneak, false).source,
                FallSource::Fall
            );
            for name in [
                "minecraft:stone",
                "minecraft:hay_block",
                "minecraft:honey_block",
                "minecraft:slime_block",
                "minecraft:black_bed",
            ] {
                assert_eq!(
                    fall_on_for_block(name, sneak, false).source,
                    FallSource::Fall,
                    "{name}"
                );
            }
        }
        assert_eq!(FallSource::Fall.damage_type(), "fall");
    }

    /// `safe_fall_distance` and `fall_damage_multiplier` come from the shared
    /// attribute table, with the vanilla registry defaults standing in for the
    /// entity keys that hold no row (the provider's own default is 0.0).
    #[test]
    fn fall_attributes_follow_the_shared_attribute_table() {
        // Mutates the shared per-name attribute table; serialized on the world guard.
        let _guard = crate::world_guard();
        let key = "e:990311";
        lk(attrs()).remove(key);
        assert_eq!(
            fall_attributes(key, 0.0),
            FallAttributes {
                safe_fall_distance: VANILLA_SAFE_FALL_DISTANCE,
                damage_multiplier: VANILLA_FALL_DAMAGE_MULTIPLIER,
            }
        );
        lk(attrs()).insert(
            key.to_owned(),
            std::collections::HashMap::from([
                ("generic.safe_fall_distance".to_owned(), 5.0),
                ("generic.fall_damage_multiplier".to_owned(), 0.5),
            ]),
        );
        assert_eq!(
            fall_attributes(key, 0.0),
            FallAttributes {
                safe_fall_distance: 5.0,
                damage_multiplier: 0.5,
            }
        );
        // Jump Boost rides on the same attribute as an ADD_VALUE modifier, so it
        // is part of the total the kernel subtracts.
        assert_eq!(fall_attributes(key, 2.0).safe_fall_distance, 7.0);
        // ceil((9 - 5) * 1.0 * 0.5) through the kernel with the table's totals.
        assert_eq!(
            fall_impact(
                9.0,
                fall_on_for_block("minecraft:stone", false, false),
                fall_attributes(key, 0.0)
            )
            .damage,
            2.0
        );
        // An explicit zero row wins over the vanilla default.
        lk(attrs()).insert(
            key.to_owned(),
            std::collections::HashMap::from([("generic.fall_damage_multiplier".to_owned(), 0.0)]),
        );
        assert_eq!(fall_attributes(key, 0.0).damage_multiplier, 0.0);
        assert_eq!(
            fall_attributes(key, 0.0).safe_fall_distance,
            VANILLA_SAFE_FALL_DISTANCE
        );
        lk(attrs()).remove(key);
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn pointed_dripstone_tip_up_is_read_from_state_properties() {
        let registry = breg().expect("block registry is available to the binary tests");
        let base = registry.state_of("minecraft:pointed_dripstone", None);
        let tip_up = registry.with_prop(
            registry.with_prop(base, "vertical_direction", "up"),
            "thickness",
            "tip",
        );
        let tip_down = registry.with_prop(
            registry.with_prop(base, "vertical_direction", "down"),
            "thickness",
            "tip",
        );
        let frustum_up = registry.with_prop(
            registry.with_prop(base, "vertical_direction", "up"),
            "thickness",
            "frustum",
        );
        assert_eq!(
            fall_on_at_state(tip_up, false),
            FallOn {
                distance_scale: 1.0,
                distance_offset: 2.0,
                damage_multiplier: 2.0,
                source: FallSource::Stalagmite,
            }
        );
        assert_eq!(fall_on_at_state(tip_down, false), DEFAULT_FALL_ON);
        assert_eq!(fall_on_at_state(frustum_up, false), DEFAULT_FALL_ON);
        // The whole landing keeps the source and the reshaped distance:
        // ceil((4 + 2 - 3) * 2) = 6, thrown as `stalagmite`.
        assert_eq!(
            landing_impact(tip_up, 4.0, "e:990312", 0.0, false),
            FallImpact {
                source: FallSource::Stalagmite,
                damage: 6.0,
            }
        );
    }

    #[test]
    fn fall_distance_resetting_blocks_cover_1_21_1_set() {
        for name in [
            "minecraft:water",
            "minecraft:lava",
            "minecraft:cobweb",
            "minecraft:powder_snow",
            "minecraft:sweet_berry_bush",
            "minecraft:ladder",
            "minecraft:scaffolding",
            "minecraft:vine",
            "minecraft:twisting_vines",
            "minecraft:weeping_vines",
            "minecraft:cave_vines",
            "minecraft:bubble_column",
        ] {
            assert!(
                resets_fall_distance(name),
                "{name} must reset fall distance"
            );
        }
        assert!(!resets_fall_distance("minecraft:stone"));
        assert!(!resets_fall_distance("minecraft:hay_block"));
    }

    #[test]
    fn vanilla_eligibility_boundaries() {
        assert!(!eligible(0.5, 0.0, true, true, false, 0.6, 1.8));
        assert!(eligible(0.6, 0.09, true, true, false, 0.6, 1.8));
        assert!(!eligible(0.6, 0.11, true, true, false, 0.6, 1.8));
        assert!(!eligible(7.0, 0.99, true, false, false, 0.9, 1.4));
        assert!(eligible(7.0, 0.99, true, false, true, 0.9, 1.4));
        assert!(!eligible(7.0, 0.0, false, false, true, 1.0, 1.0));
        assert!(!eligible(7.0, 0.0, true, true, true, 0.6, 0.6));
        assert!(!eligible(f32::NAN, 0.0, true, true, true, 1.0, 1.0));
    }
    /// The lethal-landing broadcast goes through
    /// `player_death_broadcast(.., "fall")`, so the chat line is the vanilla
    /// 1.21.1 `death.fell.fall` message — `death.fell` fall_variants share
    /// the `fall`/`ender_pearl` message_id.
    #[test]
    fn fall_death_message_is_vanilla_formatted() {
        assert_eq!(
            format_vanilla_death_message("Steve", "fall", None, None),
            "Steve fell from a high place"
        );
        // A lethal pearl teleport reads the same fall_variants line.
        assert_eq!(
            format_vanilla_death_message("Steve", "ender_pearl", None, None),
            "Steve fell from a high place"
        );
    }
    /// The lazy state machine and the dormancy counters are process-global, so
    /// every test that moves them holds the world fixture lock the `commit`
    /// tests already use, and restores `Unconfigured` on the way out: a leftover
    /// armed config would make another test's `commit()` try to boot.
    struct LazyStateReset;

    impl std::ops::Drop for LazyStateReset {
        fn drop(&mut self) {
            #[cfg(feature = "java-compat")]
            {
                *lk(&LAZY) = LazyJvmState::Unconfigured;
            }
        }
    }

    /// The running test binary is an existing file, which is all the classpath
    /// validation checks before an owner thread would read it.
    #[cfg(feature = "java-compat")]
    fn existing_classpath() -> String {
        std::env::current_exe()
            .expect("test binary path")
            .to_string_lossy()
            .into_owned()
    }

    /// Only an explicit affirmative arms a `MEGU_*` switch; the spellings are
    /// the ones `src/play_protocol.rs::env_flag` and `src/live_mod_bridge.rs`
    /// already accept.
    #[cfg(feature = "java-compat")]
    #[test]
    fn lazy_jvm_flag_spelling_matches_the_config_surface() {
        for on in ["1", "true", "TRUE", "yes", " on "] {
            assert!(flag_set(Some(on)), "{on:?} must arm the knob");
        }
        for off in ["", "0", "false", "no", "off", "disabled"] {
            assert!(!flag_set(Some(off)), "{off:?} must not arm the knob");
        }
        assert!(!flag_set(None), "an unset knob stays off");
    }

    /// An armed config carries the loader and classpath through unchanged and
    /// stays dormant: arming stores state, it never spawns an owner thread.
    #[cfg(feature = "java-compat")]
    #[test]
    fn arming_a_lazy_config_keeps_the_jvm_dormant() {
        let _world_guard = super::super::WORLD_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = LazyStateReset;
        let boots = jvm_boot_count();
        let running = is_jvm_running();
        let classpath = existing_classpath();
        let config = LazyJvmConfig::validate(classpath.clone(), Loader::NeoForge)
            .expect("an existing classpath file validates");
        assert!(matches!(config.loader, Loader::NeoForge));
        assert_eq!(config.classpath, classpath);
        arm_lazy_jvm(config).expect("first arm succeeds");
        assert!(
            !is_jvm_running(),
            "an armed lazy config must not boot a JVM"
        );
        assert_eq!(jvm_boot_count(), boots, "arming is not a boot");
        assert_eq!(
            is_jvm_running(),
            running,
            "arming must not flip the running flag"
        );
    }

    /// One owner per process: a second arm fails closed, and the first Tier-3
    /// hook takes the armed config exactly once.
    #[cfg(feature = "java-compat")]
    #[test]
    fn lazy_arm_is_one_shot_and_the_first_hook_takes_it() {
        let _world_guard = super::super::WORLD_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = LazyStateReset;
        let classpath = existing_classpath();
        arm_lazy_jvm(
            LazyJvmConfig::validate(classpath.clone(), Loader::Fabric).expect("valid classpath"),
        )
        .expect("first arm succeeds");
        assert!(
            arm_lazy_jvm(LazyJvmConfig::validate(classpath, Loader::Fabric).expect("valid"))
                .is_err(),
            "a second arm must be refused"
        );
        let config = take_armed().expect("the armed config is handed to the first hook");
        assert!(matches!(config.loader, Loader::Fabric));
        assert!(take_armed().is_none(), "a started owner is never re-armed");
    }

    /// Fail closed on every classpath the owner thread could never read.
    #[cfg(feature = "java-compat")]
    #[test]
    fn lazy_config_validation_rejects_unusable_classpaths() {
        for bad in [String::new(), "   ".to_owned(), "bad\0path".to_owned()] {
            assert!(
                LazyJvmConfig::validate(bad.clone(), Loader::Fabric).is_err(),
                "{bad:?} must be rejected"
            );
        }
        let missing = std::env::temp_dir().join("megu-lazy-jvm-missing-classpath.txt");
        assert!(
            LazyJvmConfig::validate(missing.to_string_lossy().into_owned(), Loader::Fabric)
                .is_err(),
            "a missing classpath file must be a startup rejection"
        );
        let config = LazyJvmConfig::validate(existing_classpath(), Loader::Fabric)
            .expect("an existing file validates");
        assert!(matches!(config.loader, Loader::Fabric));
    }

    /// The production path, not just the helper: with no adapter configured a
    /// landing commit applies vanilla's own block change, counts one dormant
    /// shortcut, and never boots a JVM.
    #[test]
    fn unconfigured_commit_is_dormant_and_never_boots_a_jvm() {
        let _world_guard = super::super::WORLD_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = LazyStateReset;
        let boots = jvm_boot_count();
        let shortcuts = jvm_dormant_shortcuts();
        let p = (813, 71, 813);
        let original = block_at(p.0, p.1, p.2);
        super::super::set_block(p.0, p.1, p.2, 4286);
        let changed = commit(Trample {
            dim: DimId::Overworld.index() as u8,
            position: p,
            state: 4286,
            #[cfg(feature = "java-compat")]
            distance: 4.0,
        })
        .expect("the native commit succeeds");
        let landed = block_at(p.0, p.1, p.2);
        super::super::set_block(p.0, p.1, p.2, original);
        assert!(changed, "the native path commits the trample");
        assert_eq!(landed, 10, "farmland converts to dirt");
        assert_eq!(
            jvm_dormant_shortcuts(),
            shortcuts + 1,
            "a zero-JNI commit is counted as a dormant shortcut"
        );
        assert_eq!(
            jvm_boot_count(),
            boots,
            "a dormant commit must not boot a JVM"
        );
        assert!(!is_jvm_running(), "no owner thread is running");
    }

    #[test]
    fn stale_landing_does_not_replace_new_block() {
        // This is the only test here that writes to the shared world, so it must
        // hold the world fixture lock or it corrupts another test's world mid-run.
        // It also has to put the cell back afterwards.
        let _world_guard = super::super::WORLD_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let p = (811, 71, 811);
        let original = block_at(p.0, p.1, p.2);
        super::super::set_block(p.0, p.1, p.2, 4286);
        super::super::set_block(p.0, p.1, p.2, 1);
        let replaced = super::super::set_block_if(p.0, p.1, p.2, 10, Some(4286));
        let landed = block_at(p.0, p.1, p.2);
        super::super::set_block(p.0, p.1, p.2, original);
        assert!(!replaced, "a stale landing must not replace the new block");
        assert_eq!(landed, 1);
    }
    #[test]
    fn commit_trample_is_dimension_scoped() {
        let _world_guard = super::super::WORLD_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let p = (812, 71, 812);
        let orig_ow = block_at_dim(DimId::Overworld, p.0, p.1, p.2);
        let orig_ne = block_at_dim(DimId::Nether, p.0, p.1, p.2);
        super::super::set_block_dim(DimId::Overworld, p.0, p.1, p.2, 4286);
        super::super::set_block_dim(DimId::Nether, p.0, p.1, p.2, 4286);
        let changed = commit(Trample {
            dim: DimId::Nether.index() as u8,
            position: p,
            state: 4286,
            #[cfg(feature = "java-compat")]
            distance: 4.0,
        })
        .expect("nether trample commit");
        let after_ow = block_at_dim(DimId::Overworld, p.0, p.1, p.2);
        let after_ne = block_at_dim(DimId::Nether, p.0, p.1, p.2);
        super::super::set_block_dim(DimId::Overworld, p.0, p.1, p.2, orig_ow);
        super::super::set_block_dim(DimId::Nether, p.0, p.1, p.2, orig_ne);
        assert!(changed, "nether farmland must convert in the Nether");
        assert_eq!(after_ne, 10, "nether cell must become dirt");
        assert_eq!(
            after_ow, 4286,
            "nether trample must not mutate Overworld farmland at the same coordinates"
        );
    }

    #[test]
    fn bubble_column_velocity_matches_vanilla_1_21_1_caps() {
        // Inside column: soul sand lifts (+0.06, cap 0.7), magma drags (-0.03, floor -0.3).
        assert!((bubble_column_vertical_velocity(0.0, false, false) - 0.06).abs() < 1e-12);
        assert!((bubble_column_vertical_velocity(0.68, false, false) - 0.7).abs() < 1e-12);
        assert!((bubble_column_vertical_velocity(0.0, true, false) - (-0.03)).abs() < 1e-12);
        assert!((bubble_column_vertical_velocity(-0.29, true, false) - (-0.3)).abs() < 1e-12);

        // Surface (air above): higher launch (+0.1, cap 1.8) and stronger whirlpool (-0.03, floor -0.9).
        assert!((bubble_column_vertical_velocity(0.0, false, true) - 0.1).abs() < 1e-12);
        assert!((bubble_column_vertical_velocity(1.75, false, true) - 1.8).abs() < 1e-12);
        assert!((bubble_column_vertical_velocity(-0.89, true, true) - (-0.9)).abs() < 1e-12);
        assert_eq!(bubble_column_vertical_velocity(f64::NAN, false, false), 0.0);
    }

    #[test]
    fn honey_slide_clamps_descent_and_scales_horizontal_drift() {
        assert_eq!(honey_slide_velocity(0.2, -0.2, 0.0, true, true), None);
        assert_eq!(honey_slide_velocity(0.2, -0.2, 0.0, false, false), None);
        assert_eq!(honey_slide_velocity(0.2, -0.05, 0.0, false, true), None);

        // Between -0.13 and -0.08: clamps vy to -0.05 without scaling horizontal drift.
        assert_eq!(
            honey_slide_velocity(0.2, -0.10, -0.1, false, true),
            Some([0.2, -0.05, -0.1])
        );
        // Faster than -0.13: scales horizontal velocity by -0.05 / vy.
        let fast = honey_slide_velocity(0.4, -0.20, -0.2, false, true).expect("fast slide");
        assert!((fast[0] - 0.1).abs() < 1e-12);
        assert!((fast[1] - (-0.05)).abs() < 1e-12);
        assert!((fast[2] - (-0.05)).abs() < 1e-12);
    }

    #[test]
    fn entity_inside_slow_and_hazard_hooks_match_vanilla_1_21_1() {
        assert_eq!(
            stuck_speed_multiplier("minecraft:cobweb", false),
            Some([0.25, 0.05, 0.25])
        );
        assert_eq!(
            stuck_speed_multiplier("minecraft:cobweb", true),
            Some([0.5, 0.25, 0.5])
        );
        assert_eq!(
            stuck_speed_multiplier("minecraft:sweet_berry_bush", false),
            Some([0.8, 0.75, 0.8])
        );
        assert_eq!(
            stuck_speed_multiplier("minecraft:powder_snow", false),
            Some([0.9, 1.5, 0.9])
        );
        assert_eq!(stuck_speed_multiplier("minecraft:stone", false), None);

        // Sweet berry bush: saplings (age 0) and stationary players take no damage.
        assert_eq!(sweet_berry_bush_damage(0, 0.1, 0.0), None);
        assert_eq!(sweet_berry_bush_damage(2, 0.001, 0.002), None);
        assert_eq!(sweet_berry_bush_damage(1, 0.003, 0.0), Some(1.0));
        assert_eq!(sweet_berry_bush_damage(3, 0.0, -0.05), Some(1.0));

        // Campfire & soul campfire: lit only, fire resistance immune.
        assert_eq!(campfire_contact_damage("minecraft:campfire", true, false), Some(1.0));
        assert_eq!(campfire_contact_damage("minecraft:soul_campfire", true, false), Some(2.0));
        assert_eq!(campfire_contact_damage("minecraft:campfire", false, false), None);
        assert_eq!(campfire_contact_damage("minecraft:soul_campfire", true, true), None);

        // Cactus and wither rose.
        assert_eq!(cactus_contact_damage("minecraft:cactus"), Some(1.0));
        assert_eq!(cactus_contact_damage("minecraft:sand"), None);
        assert_eq!(wither_rose_effect_ticks("minecraft:wither_rose", false), Some(40));
        assert_eq!(wither_rose_effect_ticks("minecraft:wither_rose", true), None);
    }

    #[test]
    fn step_on_and_fall_on_hooks_cover_slime_magma_soul_sand_and_turtle_eggs() {
        // SlimeBlock.stepOn + bounce.
        let slow = slime_step_on_speed_scale(0.05, false).expect("slime slow");
        assert!((slow - 0.41).abs() < 1e-12);
        assert_eq!(slime_step_on_speed_scale(0.05, true), None);
        assert_eq!(slime_step_on_speed_scale(0.15, false), None);
        assert!(slime_bounce_velocity(4.0, false).is_some_and(|v| (v - 0.8).abs() < 1e-12));
        assert_eq!(slime_bounce_velocity(4.0, true), None);
        assert_eq!(slime_bounce_velocity(0.4, false), None);

        // MagmaBlock.stepOn: sneaking, Frost Walker, and fire immunity protect.
        assert_eq!(magma_step_on_damage(false, false, false), Some(1.0));
        assert_eq!(magma_step_on_damage(true, false, false), None);
        assert_eq!(magma_step_on_damage(false, true, false), None);
        assert_eq!(magma_step_on_damage(false, false, true), None);

        // Soul sand & honey block speed factor.
        assert_eq!(block_speed_factor("minecraft:soul_sand"), 0.4);
        assert_eq!(block_speed_factor("minecraft:honey_block"), 0.4);
        assert_eq!(block_speed_factor("minecraft:stone"), 1.0);

        // TurtleEggBlock destroy rolls & egg count decrement.
        assert!(turtle_egg_destroy_roll(100, 0, false, true));
        assert!(!turtle_egg_destroy_roll(100, 1, false, true));
        assert!(!turtle_egg_destroy_roll(100, 0, true, true));
        assert!(turtle_egg_destroy_roll(3, 6, false, true));
        assert_eq!(turtle_egg_next_count(4), Some(3));
        assert_eq!(turtle_egg_next_count(2), Some(1));
        assert_eq!(turtle_egg_next_count(1), None);

        // PowderSnowBlock.fallOn sound selection.
        assert_eq!(powder_snow_fall_sound(4.0), "entity.player.small_fall");
        assert_eq!(powder_snow_fall_sound(5.0), "entity.player.big_fall");
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn live_step_on_and_entity_inside_dispatchers_update_world_and_player() {
        let _guard = crate::world_guard();
        let reg = breg().expect("block registry loaded");
        let (client, _peer) = crate::effect_tests::client_pair();
        let client = Arc::new(client);
        let pos = (814, 71, 814);
        let orig = block_at_dim(DimId::Overworld, pos.0, pos.1, pos.2);

        // RedStoneOreBlock.stepOn lights unlit ore when not sneaking.
        let unlit_ore = reg.with_prop(reg.state_of("minecraft:redstone_ore", None), "lit", "false");
        set_block_dim(DimId::Overworld, pos.0, pos.1, pos.2, unlit_ore);
        let step = MoveStep {
            dim: DimId::Overworld,
            pos: (f64::from(pos.0) + 0.5, f64::from(pos.1) + 1.0, f64::from(pos.2) + 0.5),
            delta: (0.1, 0.0, 0.0),
            ground: true,
            game_mode: 0,
            sneaking: false,
        };
        dispatch_step_on(&client, &step, pos, unlit_ore);
        let lit_after = block_at_dim(DimId::Overworld, pos.0, pos.1, pos.2);
        assert_eq!(
            reg.get_prop(lit_after, "lit").as_deref(),
            Some("true"),
            "stepping on redstone ore must light it"
        );

        // TurtleEggBlock destroy_turtle_egg decrements eggs 2 -> 1 -> air.
        let two_eggs = reg.with_prop(reg.state_of("minecraft:turtle_egg", None), "eggs", "2");
        set_block_dim(DimId::Overworld, pos.0, pos.1, pos.2, two_eggs);
        assert!(destroy_turtle_egg(DimId::Overworld, pos, two_eggs));
        let one_egg = block_at_dim(DimId::Overworld, pos.0, pos.1, pos.2);
        assert_eq!(reg.get_prop(one_egg, "eggs").as_deref(), Some("1"));
        assert!(destroy_turtle_egg(DimId::Overworld, pos, one_egg));
        assert!(reg.is_air(block_at_dim(DimId::Overworld, pos.0, pos.1, pos.2)));

        // BubbleColumnBlock.entityInside refills player air supply.
        let bubble = reg.with_prop(reg.state_of("minecraft:bubble_column", None), "drag", "false");
        *client.air.lock().unwrap_or_else(|e| e.into_inner()) = 100;
        let reset = dispatch_entity_inside(&client, &step, bubble);
        assert!(reset, "bubble column must reset fall distance");
        assert_eq!(*client.air.lock().unwrap_or_else(|e| e.into_inner()), 104);

        // BigDripleafBlock.entityInside tilts `none` -> `unstable`.
        let feet_pos = (pos.0, pos.1 + 1, pos.2);
        let orig_feet = block_at_dim(DimId::Overworld, feet_pos.0, feet_pos.1, feet_pos.2);
        let dripleaf = reg.with_prop(reg.state_of("minecraft:big_dripleaf", None), "tilt", "none");
        set_block_dim(DimId::Overworld, feet_pos.0, feet_pos.1, feet_pos.2, dripleaf);
        let _ = dispatch_entity_inside(&client, &step, dripleaf);
        let after_leaf = block_at_dim(DimId::Overworld, feet_pos.0, feet_pos.1, feet_pos.2);
        set_block_dim(DimId::Overworld, feet_pos.0, feet_pos.1, feet_pos.2, orig_feet);
        assert_eq!(
            reg.get_prop(after_leaf, "tilt").as_deref(),
            Some("unstable"),
            "stepping into big dripleaf must begin tilt transition"
        );

        // WaterlilyBlock: boat breaks lily pad.
        let lily = reg.state_of("minecraft:lily_pad", None);
        set_block_dim(DimId::Overworld, pos.0, pos.1, pos.2, lily);
        assert!(dispatch_entity_inside_block(
            DimId::Overworld,
            pos.0,
            pos.1,
            pos.2,
            "minecraft:boat"
        ));
        assert!(reg.is_air(block_at_dim(DimId::Overworld, pos.0, pos.1, pos.2)));

        // ButtonBlock: arrow depresses wooden button.
        let oak_btn = reg.with_prop(reg.state_of("minecraft:oak_button", None), "powered", "false");
        set_block_dim(DimId::Overworld, pos.0, pos.1, pos.2, oak_btn);
        assert!(dispatch_entity_inside_block(
            DimId::Overworld,
            pos.0,
            pos.1,
            pos.2,
            "minecraft:arrow"
        ));
        let pressed = block_at_dim(DimId::Overworld, pos.0, pos.1, pos.2);
        assert_eq!(reg.get_prop(pressed, "powered").as_deref(), Some("true"));

        // CropBlock & PitcherCropBlock: ravager breaks crop when mobGriefing=true.
        let prev_grief = GR_MOB_GRIEFING.swap(1, Ordering::Relaxed);
        let wheat = reg.state_of("minecraft:wheat", None);
        set_block_dim(DimId::Overworld, pos.0, pos.1, pos.2, wheat);
        assert!(dispatch_entity_inside_block(
            DimId::Overworld,
            pos.0,
            pos.1,
            pos.2,
            "minecraft:ravager"
        ));
        assert!(reg.is_air(block_at_dim(DimId::Overworld, pos.0, pos.1, pos.2)));
        GR_MOB_GRIEFING.store(0, Ordering::Relaxed);
        let pitcher = reg.state_of("minecraft:pitcher_crop", None);
        set_block_dim(DimId::Overworld, pos.0, pos.1, pos.2, pitcher);
        assert!(!dispatch_entity_inside_block(
            DimId::Overworld,
            pos.0,
            pos.1,
            pos.2,
            "minecraft:ravager"
        ));
        GR_MOB_GRIEFING.store(prev_grief, Ordering::Relaxed);

        // FrogspawnBlock: falling block breaks frogspawn.
        let spawn = reg.state_of("minecraft:frogspawn", None);
        set_block_dim(DimId::Overworld, pos.0, pos.1, pos.2, spawn);
        assert!(dispatch_entity_inside_block(
            DimId::Overworld,
            pos.0,
            pos.1,
            pos.2,
            "minecraft:falling_block"
        ));
        assert!(reg.is_air(block_at_dim(DimId::Overworld, pos.0, pos.1, pos.2)));

        set_block_dim(DimId::Overworld, pos.0, pos.1, pos.2, orig);
    }

    #[test]
    fn remaining_entity_inside_pure_rules_match_vanilla_1_21_1() {
        assert_eq!(big_dripleaf_next_tilt("none", false), Some(("unstable", 10)));
        assert_eq!(big_dripleaf_next_tilt("unstable", false), Some(("partial", 10)));
        assert_eq!(big_dripleaf_next_tilt("partial", false), Some(("full", 100)));
        assert_eq!(big_dripleaf_next_tilt("full", false), Some(("none", 0)));
        assert_eq!(big_dripleaf_next_tilt("none", true), None);

        assert_eq!(
            end_portal_inside_target_dim(DimId::Overworld, false, false),
            Some(DimId::End)
        );
        assert_eq!(
            end_portal_inside_target_dim(DimId::End, false, false),
            Some(DimId::Overworld)
        );
        assert_eq!(end_portal_inside_target_dim(DimId::Overworld, true, false), None);
        assert_eq!(end_portal_inside_target_dim(DimId::Overworld, false, true), None);

        assert!(waterlily_breaks_on_entity("minecraft:boat"));
        assert!(waterlily_breaks_on_entity("minecraft:chest_boat"));
        assert!(!waterlily_breaks_on_entity("minecraft:player"));

        assert!(button_pressed_by_entity(true, "minecraft:arrow", false));
        assert!(!button_pressed_by_entity(false, "minecraft:arrow", false));
        assert!(!button_pressed_by_entity(true, "minecraft:arrow", true));

        assert!(crop_breaks_on_entity(true, "minecraft:ravager", true));
        assert!(!crop_breaks_on_entity(true, "minecraft:ravager", false));
        assert!(!crop_breaks_on_entity(true, "minecraft:zombie", true));

        assert!(frogspawn_breaks_on_entity("minecraft:frogspawn", "minecraft:falling_block"));
        assert!(!frogspawn_breaks_on_entity("minecraft:frogspawn", "minecraft:player"));
    }
}
