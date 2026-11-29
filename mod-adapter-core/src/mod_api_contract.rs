// SPDX-License-Identifier: LGPL-3.0-or-later
#![forbid(unsafe_code)]
//! `mod_adapter_core::mod_api_contract` — Megu's unified, version-independent
//! mod API contract.
//!
//! Every mod lane — a `WasmComponentAot` guest, a `NativeRust` plugin, or a
//! pure [`ModBackendKind::DeclarativeOnly`] bundle — registers against the
//! *same* contract surface:
//!
//! * **Side-split hosts.** [`CommonHost`] is the only surface both sides
//!   share. [`ServerHost`] exposes world/entity/packet operations and
//!   [`ClientHost`] exposes render/input/HUD operations. Because the two
//!   are *separate traits*, a client-only call on a server host is a
//!   compile error, not a runtime `Unsupported` — there is no accidental
//!   cross-side dispatch path to guard.
//! * **`HookSubscriptionMask`.** A `u64` bitmask where each bit is one
//!   [`HookKind`]. A mod declares ONLY the hooks it subscribes to; the hot
//!   dispatch path checks `(mask & HOOK_BIT) == 0` *before* constructing
//!   the event payload or allocating, so unsubscribed hooks cost one
//!   predictable branch and zero allocation.
//! * **`ModRegistrar`.** One registration funnel covering all fourteen
//!   vanilla registries in the Wave 3 [`LIVE_MOD_REGISTRATION_ROSTER`]
//!   order — block, item, block_entity_type, entity_type, fluid, menu,
//!   sound_event, particle_type, recipe_type, recipe_serializer,
//!   creative_mode_tab, data_component_type, mob_effect, potion — plus
//!   typed `BlockPart` / `ItemPart` / `BlockEntityPart` / `MenuPart` /
//!   `EntityPart` payloads and declarative [`AttachmentSchema`]s for
//!   world/chunk/entity/item persistent data.
//! * **`ModWireEnvelope`.** The single canonical binary codec shared by
//!   WASM and native mods alike: magic + version + kind + backend tag +
//!   mod id + length-prefixed payload, CRC-32 sealed. One ABI means the
//!   runtime never branches on backend kind to decode a frame.
//! * **Declarative block overlays.** [`BlockOverlaySpec`] +
//!   [`OverlayModelSpec`] describe a snow/moss/frost/ash/casing layer stack
//!   as pure data — snowlogging on fences, stairs, slabs and flowers, or a
//!   Create-style casing, needs no renderer code and no core branch.
//!   [`HookKind::BlockOverlayChanged`] reports when a stack changed.
//! * **Weather/sunlight ticks.** [`WeatherSunlightTickPayload`] carries the
//!   per-position column state a melt rule needs — rain, daytime, sky and
//!   block light, base temperature plus the season offset — and encodes
//!   into a [`ModWireEnvelope`] payload, so sunny-day snow melt is a mod,
//!   not a hardcoded tick handler.
//!
//! The module is pure `std` — no I/O, no clock, no allocator tricks — so
//! both the server `mod-offload` lanes and the client kernel embed it
//! unchanged.

use std::collections::BTreeMap;
use std::fmt;

use megu_core::hash::crc32_ieee;
use megu_core::id::ResourceLocation;

// ---------------------------------------------------------------------------
// Side-split host contract
// ---------------------------------------------------------------------------

/// Operations every host — dedicated server, integrated server, or client —
/// must provide regardless of side.
pub trait CommonHost {
    /// The mod id this host instance is serving.
    fn mod_id(&self) -> &str;

    /// Monotonic world tick counter (server ticks on server hosts,
    /// client ticks on client hosts).
    fn current_tick(&self) -> u64;

    /// `true` when `id` is already present in `registry` — the fail-closed
    /// duplicate check every `ModRegistrar` write performs.
    fn is_registered(&self, registry: VanillaRegistry, id: &ResourceLocation) -> bool;

    /// Structured log sink. Levels mirror the vanilla log4j split.
    fn log(&self, level: LogLevel, message: &str);
}

/// Server-side host surface. Anything that touches world state, entities,
/// scheduling, persistence, or player-bound packets lives here — and ONLY
/// here. A `ClientHost` can never satisfy this trait and vice versa, so a
/// mod compiled against the wrong side fails at compile time.
pub trait ServerHost: CommonHost {
    /// Deterministic world seed for mod-side procedural decisions.
    fn world_seed(&self) -> u64;

    /// Schedule `task` to run once at `at_tick` (server ticks). The task
    /// receives the host back so it may chain further server calls.
    fn schedule_tick(&mut self, at_tick: u64, task: ScheduledTask);

    /// Spawn `spec`'s entity in `spec.dimension` at `spec.position`.
    /// Returns the assigned entity id.
    fn spawn_entity(&mut self, spec: &EntitySpawnSpec) -> Result<u64, HostError>;

    /// Open `menu` for `player` with `title` shown in the GUI header.
    fn open_menu(
        &mut self,
        player: u64,
        menu: &ResourceLocation,
        title: &str,
    ) -> Result<(), HostError>;

    /// Send a raw payload on `channel` to one player.
    fn send_packet(
        &mut self,
        player: u64,
        channel: &ResourceLocation,
        payload: &[u8],
    ) -> Result<(), HostError>;

    /// Read persisted attachment bytes for `name` owned by `owner_key`
    /// (world key, chunk key, entity id, or item instance key depending on
    /// the [`AttachmentScope`]). `None` means "never written".
    fn load_attachment(
        &self,
        scope: AttachmentScope,
        owner_key: &str,
        name: &ResourceLocation,
    ) -> Option<Vec<u8>>;

    /// Persist attachment bytes; overwrites any previous value for the
    /// same `(scope, owner_key, name)` triple.
    fn store_attachment(
        &mut self,
        scope: AttachmentScope,
        owner_key: &str,
        name: &ResourceLocation,
        bytes: &[u8],
    ) -> Result<(), HostError>;
}

/// Client-side host surface. Rendering, input, HUD, and local audio live
/// here — and ONLY here. A dedicated server host cannot satisfy this
/// trait, so client-only mod code cannot even link into a server build.
pub trait ClientHost: CommonHost {
    /// Monotonic render-tick counter driving client-side animation clocks.
    fn render_tick(&self) -> u64;

    /// Register a declarative render layer (block entity renderer spec,
    /// entity renderer spec, …) resolved at model-bake time.
    fn register_render_layer(
        &mut self,
        layer: RenderLayerSpec,
    ) -> Result<(), HostError>;

    /// Register a particle factory description for `particle`.
    fn register_particle_factory(
        &mut self,
        particle: &ResourceLocation,
        factory: ParticleFactorySpec,
    ) -> Result<(), HostError>;

    /// Play `sound` locally at `volume`/`pitch` (client-side only; the
    /// server equivalent is `ServerHost::send_packet`-driven).
    fn play_local_sound(&mut self, sound: &ResourceLocation, volume: f32, pitch: f32);

    /// Push a transient HUD/chat line.
    fn hud_message(&mut self, text: &str);
}

/// Log severity for [`CommonHost::log`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

/// Host operation failure. Kept deliberately small — hosts map these onto
/// their own error channels; the contract only needs to distinguish
/// "retryable capacity" from "permanent rejection".
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostError {
    /// The named resource does not exist on this host.
    UnknownResource(String),
    /// The operation would exceed a declared bound (attachment size,
    /// packet size, registry cap).
    CapacityExceeded(String),
    /// The host rejected the operation for a side/permission reason.
    Rejected(String),
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownResource(what) => write!(f, "unknown resource: {what}"),
            Self::CapacityExceeded(what) => write!(f, "capacity exceeded: {what}"),
            Self::Rejected(why) => write!(f, "rejected: {why}"),
        }
    }
}

impl std::error::Error for HostError {}

/// A deferred one-shot server task. Boxed closure keeps the contract
/// object-safe while letting mods schedule arbitrary follow-up work.
pub type ScheduledTask = Box<dyn FnOnce(&mut dyn ServerHost) + Send>;

/// Declarative entity spawn request.
#[derive(Clone, Debug, PartialEq)]
pub struct EntitySpawnSpec {
    /// Entity type id (`"namespace:path"`).
    pub entity: ResourceLocation,
    /// `[x, y, z]` world position.
    pub position: [f64; 3],
    /// Dimension id the entity spawns in.
    pub dimension: ResourceLocation,
}

/// Which persistent-data scope an [`AttachmentSchema`] writes into.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AttachmentScope {
    /// Saved with the world (`level.dat`-adjacent mod data).
    World,
    /// Saved per-chunk (`PersistentState`-style chunk attachments).
    Chunk,
    /// Saved on the entity NBT.
    Entity,
    /// Saved on the item stack's components.
    Item,
}

/// Payload encoding for an attachment. `Raw` is the default — mods own
/// their codec; `Nbt`/`Json` are conveniences the host may accelerate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachmentCodec {
    Raw,
    Nbt,
    Json,
}

/// Declarative attachment schema: name + owning scope + codec + size cap.
/// Schemas are registered once at mod init; the host enforces `max_bytes`
/// on every `store_attachment`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachmentSchema {
    /// Attachment name, e.g. `"mymod:machine_state"`.
    pub name: ResourceLocation,
    /// Which scope stores it.
    pub scope: AttachmentScope,
    /// Encoding hint for the host.
    pub codec: AttachmentCodec,
    /// Hard cap in bytes; `store_attachment` fails closed above it.
    pub max_bytes: usize,
}

/// Declarative render-layer registration (client side).
#[derive(Clone, Debug, PartialEq)]
pub struct RenderLayerSpec {
    /// Layer name unique within the mod.
    pub name: ResourceLocation,
    /// Block-entity or entity this layer renders.
    pub target: ResourceLocation,
    /// Free-form render hints (shader pass, cull mode, …) as
    /// `"key=value"` pairs — data-driven, never code paths.
    pub hints: BTreeMap<String, String>,
}

/// Declarative particle-factory registration (client side).
#[derive(Clone, Debug, PartialEq)]
pub struct ParticleFactorySpec {
    /// Texture/sprite sheet the factory samples.
    pub texture: ResourceLocation,
    /// Particle lifetime in ticks.
    pub lifetime_ticks: u32,
    /// Spawn velocity `[vx, vy, vz]` in blocks/tick.
    pub velocity: [f32; 3],
    /// Gravity scale applied per tick.
    pub gravity: f32,
}

// ---------------------------------------------------------------------------
// Declarative block overlays — snow / moss / frost / ash / casing as data
// ---------------------------------------------------------------------------

/// Hard cap on an overlay's layer stack — vanilla snow layers go `1..=8`
/// and no shipped overlay needs more.
pub const MAX_OVERLAY_LAYERS: u8 = 8;

/// How an overlay sprite picks its per-block colour multiplier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OverlayTintMode {
    /// Untinted: the texture is drawn exactly as authored (snow, frost,
    /// ash).
    None,
    /// The host's vanilla biome foliage colour (moss, leaves).
    BiomeFoliage,
    /// The host's vanilla biome grass colour.
    BiomeGrass,
    /// Biome foliage colour multiplied by the season env signal's foliage
    /// tint (autumn amber, winter frost).
    SeasonFoliage,
    /// Biome grass colour multiplied by the season env signal's grass tint.
    SeasonGrass,
}

impl OverlayTintMode {
    /// Every defined tint mode in tag order.
    pub const ALL: [OverlayTintMode; 5] = [
        OverlayTintMode::None,
        OverlayTintMode::BiomeFoliage,
        OverlayTintMode::BiomeGrass,
        OverlayTintMode::SeasonFoliage,
        OverlayTintMode::SeasonGrass,
    ];

    /// `true` when this mode reads the season env signal's tint
    /// multipliers, so the renderer knows to consult it at bake time.
    pub const fn reads_season_tint(self) -> bool {
        matches!(self, Self::SeasonFoliage | Self::SeasonGrass)
    }
}

/// The geometric shape an overlay renders in.
///
/// The three variants cover every shipped overlay family: snowlogged caps
/// on non-full blocks, thin skins over full blocks, and stacked height
/// layers. Anything a mod adds is a *spec*, never a renderer.
#[derive(Clone, Debug, PartialEq)]
pub enum OverlayModelSpec {
    /// A top cap plus a side skirt clipped to the host block's own outline
    /// — realistic snow on fence posts, stair treads, slab halves, wall
    /// tops and flower heads.
    TopCapAndSideSkirt {
        /// Texture the cap/skirt samples.
        texture_key: ResourceLocation,
        /// How the sprite is tinted per block.
        tint_mode: OverlayTintMode,
    },
    /// A thin full-cube skin wrapped around the host block (frost on glass,
    /// moss on stone, ash dusting, a Create-style casing). Always a single
    /// layer: `max_layers` must be `1`.
    FullBlockCasing {
        /// Texture the casing samples.
        texture_key: ResourceLocation,
    },
    /// Stacked horizontal layers, each `height_per_layer` blocks tall
    /// (vanilla snow is `0.125`).
    LayeredHeight {
        /// Texture the layers sample.
        texture_key: ResourceLocation,
        /// Height of one layer in blocks, in `(0.0, 1.0]`.
        height_per_layer: f32,
    },
}

impl OverlayModelSpec {
    /// The texture this model samples.
    pub fn texture_key(&self) -> &ResourceLocation {
        match self {
            Self::TopCapAndSideSkirt { texture_key, .. }
            | Self::FullBlockCasing { texture_key }
            | Self::LayeredHeight { texture_key, .. } => texture_key,
        }
    }

    /// `true` when the shape stacks (only [`Self::LayeredHeight`] does).
    pub const fn is_layered(&self) -> bool {
        matches!(self, Self::LayeredHeight { .. })
    }
}

/// Overlay-spec validation failure.
#[derive(Clone, Debug, PartialEq)]
pub enum OverlaySpecError {
    /// `max_layers == 0` — an overlay that never draws is a bug, not a
    /// no-op.
    ZeroLayers,
    /// `max_layers` above [`MAX_OVERLAY_LAYERS`].
    TooManyLayers(u8),
    /// [`OverlayModelSpec::FullBlockCasing`] declared with a layer stack.
    LayersUnsupportedByModel {
        /// The declared `max_layers`.
        max_layers: u8,
    },
    /// [`OverlayModelSpec::LayeredHeight`] height outside `(0.0, 1.0]` or
    /// non-finite.
    BadLayerHeight(f32),
}

impl fmt::Display for OverlaySpecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroLayers => write!(f, "overlay max_layers must be >= 1"),
            Self::TooManyLayers(n) => {
                write!(f, "overlay max_layers {n} exceeds {MAX_OVERLAY_LAYERS}")
            }
            Self::LayersUnsupportedByModel { max_layers } => write!(
                f,
                "FullBlockCasing is single-layer but max_layers is {max_layers}"
            ),
            Self::BadLayerHeight(h) => {
                write!(f, "overlay height_per_layer {h} is outside (0.0, 1.0]")
            }
        }
    }
}

impl std::error::Error for OverlaySpecError {}

/// `true` when `h` describes real geometry: finite, above zero, and no taller
/// than the block it covers.
fn usable_layer_height(h: f32) -> bool {
    if !h.is_finite() {
        return false;
    }
    if h <= 0.0 {
        return false;
    }
    h <= 1.0
}

/// A declarative block-overlay registration: what covers a block, how many
/// layers may stack, and whether it composes with other overlays instead of
/// replacing them.
///
/// One spec is all snow, moss, frost, ash and casing mods need — the host
/// resolves `render_mode` against `texture_key` and consults the season env
/// signal only for the tint modes that ask for it.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockOverlaySpec {
    /// Overlay id the mod owns, e.g. `"snowrealmagic:snow"`.
    pub overlay_id: ResourceLocation,
    /// Maximum layers that may stack at one position
    /// (`1..=MAX_OVERLAY_LAYERS`).
    pub max_layers: u8,
    /// Whether the overlay applies through the host's block tags
    /// (snowlogging fences/stairs/slabs/flowers) instead of an explicit
    /// block list.
    pub supports_tags: bool,
    /// `true` when this overlay coexists with other overlays at the same
    /// position (snow over moss) instead of replacing them.
    pub coexists_without_replacing: bool,
    /// The shape the overlay renders in.
    pub render_mode: OverlayModelSpec,
}

impl BlockOverlaySpec {
    /// Canonical vanilla block tags a snowlogging overlay covers — the
    /// non-full blocks that visibly hold a snow cap.
    pub const SNOWLOGGED_TAGS: [&'static str; 7] = [
        "minecraft:fences",
        "minecraft:wooden_fences",
        "minecraft:walls",
        "minecraft:stairs",
        "minecraft:slabs",
        "minecraft:small_flowers",
        "minecraft:leaves",
    ];

    /// Whether this overlay applies to blocks carrying `tag`: only when the
    /// spec opted into tags, and only for a canonical snowlogged tag.
    /// Fail-closed — an unknown tag never widens the overlay's reach.
    pub fn supports_tag(&self, tag: &str) -> bool {
        self.supports_tags && Self::SNOWLOGGED_TAGS.contains(&tag)
    }

    /// Validate the spec: a non-zero, capped layer count, and a layer shape
    /// whose geometry is usable.
    pub fn validate(&self) -> Result<(), OverlaySpecError> {
        if self.max_layers == 0 {
            return Err(OverlaySpecError::ZeroLayers);
        }
        if self.max_layers > MAX_OVERLAY_LAYERS {
            return Err(OverlaySpecError::TooManyLayers(self.max_layers));
        }
        match &self.render_mode {
            OverlayModelSpec::FullBlockCasing { .. } => {
                if self.max_layers != 1 {
                    return Err(OverlaySpecError::LayersUnsupportedByModel {
                        max_layers: self.max_layers,
                    });
                }
            }
            OverlayModelSpec::LayeredHeight {
                height_per_layer, ..
            } => {
                if !usable_layer_height(*height_per_layer) {
                    return Err(OverlaySpecError::BadLayerHeight(*height_per_layer));
                }
            }
            OverlayModelSpec::TopCapAndSideSkirt { .. } => {}
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// HookSubscriptionMask — zero-overhead hook gating
// ---------------------------------------------------------------------------

/// The hook kinds a mod may subscribe to. Each maps to exactly one bit of
/// [`HookSubscriptionMask`]; the enum is `#[repr(u8)]` so the bit index is
/// the discriminant.
///
/// Bits `0..=31` are the original lifecycle/client set — they keep their
/// wire meaning forever so an existing mask stays valid. Bits `32..=33`
/// were appended for the overlay and weather/sunlight lanes, which is what
/// lets `Snow! Real Magic!`-style snowlogging and sunny-day melt ship as
/// plain mods off this contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum HookKind {
    // -- common / server lifecycle -------------------------------------
    /// Before the first server tick of a world load.
    ServerTickStart = 0,
    /// After the last server tick of a world tick.
    ServerTickEnd = 1,
    /// A chunk finished loading (generation or disk read).
    ChunkLoad = 2,
    /// A chunk is about to unload.
    ChunkUnload = 3,
    /// A block state changed at a position.
    BlockChanged = 4,
    /// An entity was added to a world.
    EntityJoin = 5,
    /// An entity was removed from a world.
    EntityLeave = 6,
    /// Start of an entity's tick.
    EntityTickStart = 7,
    /// End of an entity's tick.
    EntityTickEnd = 8,
    /// A player joined the server.
    PlayerJoin = 9,
    /// A player left the server.
    PlayerLeave = 10,
    /// A player interacted with a block/entity.
    PlayerInteract = 11,
    /// An item use (right-click) started.
    ItemUseStart = 12,
    /// An item use finished (release).
    ItemUseFinish = 13,
    /// A crafting-grid recipe matched.
    ItemCraft = 14,
    /// A living entity took damage.
    LivingDamage = 15,
    // -- client lifecycle ----------------------------------------------
    /// Before the client tick body.
    ClientTickStart = 16,
    /// After the client tick body.
    ClientTickEnd = 17,
    /// Level rendering (before translucent sorting).
    RenderLevel = 18,
    /// A single entity is being rendered.
    RenderEntity = 19,
    /// A screen/GUI is being initialized.
    ScreenInit = 20,
    /// A key press/release reached the game.
    KeyInput = 21,
    /// A mouse button event reached the game.
    MouseInput = 22,
    /// The texture atlas is being stitched.
    TextureStitch = 23,
    /// Block/item models are being baked.
    ModelBake = 24,
    /// A particle is being spawned.
    ParticleSpawn = 25,
    /// A sound event is about to play locally.
    SoundPlay = 26,
    /// The camera FOV is being computed.
    FovUpdate = 27,
    /// HUD/overlay render pass.
    OverlayRender = 28,
    /// A chat/message line is being displayed.
    ChatMessage = 29,
    /// The client connected to a server (login accepted).
    ClientConnected = 30,
    /// Reserved headroom — never assign a shipped hook here. New hooks
    /// append at bit 32 and above, past this one.
    Reserved31 = 31,
    /// A block position's weather/sunlight column is re-evaluated: rain
    /// state, daytime, sky light and block light. The resident payload is
    /// [`WeatherSunlightTickPayload`] — this is the seam that lets a mod
    /// melt seasonal or snowlogged overlays in open daytime sun.
    ChunkWeatherSunlightTick = 32,
    /// The [`BlockOverlaySpec`] layer stack at a position changed (a layer
    /// was added, thickened, removed or melted).
    BlockOverlayChanged = 33,
}

impl HookKind {
    /// Total number of defined hook kinds.
    pub const COUNT: usize = 34;

    /// Every hook kind in bit order.
    pub const ALL: [HookKind; HookKind::COUNT] = [
        HookKind::ServerTickStart,
        HookKind::ServerTickEnd,
        HookKind::ChunkLoad,
        HookKind::ChunkUnload,
        HookKind::BlockChanged,
        HookKind::EntityJoin,
        HookKind::EntityLeave,
        HookKind::EntityTickStart,
        HookKind::EntityTickEnd,
        HookKind::PlayerJoin,
        HookKind::PlayerLeave,
        HookKind::PlayerInteract,
        HookKind::ItemUseStart,
        HookKind::ItemUseFinish,
        HookKind::ItemCraft,
        HookKind::LivingDamage,
        HookKind::ClientTickStart,
        HookKind::ClientTickEnd,
        HookKind::RenderLevel,
        HookKind::RenderEntity,
        HookKind::ScreenInit,
        HookKind::KeyInput,
        HookKind::MouseInput,
        HookKind::TextureStitch,
        HookKind::ModelBake,
        HookKind::ParticleSpawn,
        HookKind::SoundPlay,
        HookKind::FovUpdate,
        HookKind::OverlayRender,
        HookKind::ChatMessage,
        HookKind::ClientConnected,
        HookKind::Reserved31,
        HookKind::ChunkWeatherSunlightTick,
        HookKind::BlockOverlayChanged,
    ];

    /// The `u64` bit this hook occupies in [`HookSubscriptionMask`].
    #[inline]
    pub const fn bit(self) -> u64 {
        1u64 << (self as u8)
    }

    /// Reconstruct a hook from its bit index; `None` when out of range.
    pub fn from_bit(bit: u8) -> Option<Self> {
        Self::ALL.get(bit as usize).copied()
    }
}

/// A `u64` set of subscribed [`HookKind`]s. Copy, `Send`-free, branch-cheap.
///
/// The contract is: the dispatch loop evaluates
/// `(mask.0 & hook.bit()) == 0` and, when clear, skips BOTH the event
/// construction and the subscriber call — a mod that never subscribed to
/// `RenderEntity` pays nothing per entity per frame beyond one AND.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct HookSubscriptionMask(u64);

impl HookSubscriptionMask {
    /// Empty mask — subscribes to nothing.
    pub const EMPTY: Self = Self(0);

    /// Mask subscribing to every defined hook (bits `0..HookKind::COUNT`).
    pub const ALL: Self = Self((1u64 << HookKind::COUNT) - 1);

    /// Raw bit pattern (serialization / diagnostics only).
    #[inline]
    pub const fn bits(self) -> u64 {
        self.0
    }

    /// Rebuild from a raw bit pattern (serialization / diagnostics only).
    #[inline]
    pub const fn from_bits(bits: u64) -> Self {
        Self(bits)
    }

    /// `true` when `hook` is subscribed.
    #[inline]
    pub const fn contains(self, hook: HookKind) -> bool {
        (self.0 & hook.bit()) != 0
    }

    /// `true` when nothing is subscribed.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Builder: return a mask with `hook` additionally subscribed.
    #[inline]
    pub const fn with(self, hook: HookKind) -> Self {
        Self(self.0 | hook.bit())
    }

    /// Builder: return a mask with `hook` removed.
    #[inline]
    pub const fn without(self, hook: HookKind) -> Self {
        Self(self.0 & !hook.bit())
    }

    /// Union of two masks.
    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Intersection of two masks.
    #[inline]
    pub const fn intersection(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    /// Number of subscribed hooks.
    pub fn len(self) -> u32 {
        self.0.count_ones()
    }

    /// Iterate subscribed hooks in bit order.
    pub fn iter(self) -> impl Iterator<Item = HookKind> {
        HookKind::ALL
            .into_iter()
            .filter(move |hook| self.contains(*hook))
    }

    /// The zero-overhead dispatch gate. Runs `f` only when `hook` is
    /// subscribed; returns whether it ran. Callers put ALL event
    /// construction inside `f` so an unsubscribed hook allocates nothing:
    ///
    /// ```ignore
    /// mask.dispatch(HookKind::BlockChanged, || {
    ///     let event = ExpensiveEvent::build(pos, state); // skipped entirely
    ///     subscriber.on_block_changed(event);
    /// });
    /// ```
    #[inline]
    pub fn dispatch<F: FnOnce()>(self, hook: HookKind, f: F) -> bool {
        if self.contains(hook) {
            f();
            true
        } else {
            false
        }
    }
}

// ---------------------------------------------------------------------------
// Vanilla registries + typed parts
// ---------------------------------------------------------------------------

/// The fourteen vanilla registries a mod may write into, in the exact
/// Wave 3 `LIVE_MOD_REGISTRATION_ROSTER` order (block/item carry an
/// `id_space`; the rest are name-keyed only).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VanillaRegistry {
    Block,
    Item,
    BlockEntityType,
    EntityType,
    Fluid,
    Menu,
    SoundEvent,
    ParticleType,
    RecipeType,
    RecipeSerializer,
    CreativeModeTab,
    DataComponentType,
    MobEffect,
    Potion,
}

impl VanillaRegistry {
    /// All fourteen registries in roster order.
    pub const ALL: [VanillaRegistry; 14] = [
        VanillaRegistry::Block,
        VanillaRegistry::Item,
        VanillaRegistry::BlockEntityType,
        VanillaRegistry::EntityType,
        VanillaRegistry::Fluid,
        VanillaRegistry::Menu,
        VanillaRegistry::SoundEvent,
        VanillaRegistry::ParticleType,
        VanillaRegistry::RecipeType,
        VanillaRegistry::RecipeSerializer,
        VanillaRegistry::CreativeModeTab,
        VanillaRegistry::DataComponentType,
        VanillaRegistry::MobEffect,
        VanillaRegistry::Potion,
    ];

    /// Canonical registry key, e.g. `"minecraft:block"` — identical to the
    /// Wave 3 roster strings.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Block => "minecraft:block",
            Self::Item => "minecraft:item",
            Self::BlockEntityType => "minecraft:block_entity_type",
            Self::EntityType => "minecraft:entity_type",
            Self::Fluid => "minecraft:fluid",
            Self::Menu => "minecraft:menu",
            Self::SoundEvent => "minecraft:sound_event",
            Self::ParticleType => "minecraft:particle_type",
            Self::RecipeType => "minecraft:recipe_type",
            Self::RecipeSerializer => "minecraft:recipe_serializer",
            Self::CreativeModeTab => "minecraft:creative_mode_tab",
            Self::DataComponentType => "minecraft:data_component_type",
            Self::MobEffect => "minecraft:mob_effect",
            Self::Potion => "minecraft:potion",
        }
    }

    /// `true` for registries whose entries live in the block/item id space
    /// (roster `id_space` flag).
    pub const fn id_space(self) -> bool {
        matches!(self, Self::Block | Self::Item)
    }
}

/// A typed block part — one registered block plus its declarative visual
/// and behavioural metadata.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockPart {
    /// Registered id, e.g. `"mymod:machine_casing"`.
    pub id: ResourceLocation,
    /// Vanilla/modded block whose base properties this part inherits
    /// (collision, light baseline, harvest tier seed).
    pub base: ResourceLocation,
    /// Model id override; `None` derives from `base`.
    pub model: Option<ResourceLocation>,
    /// Texture bindings (`"all"`, `"side"`, `"top"`, …) — data-driven so
    /// parity never depends on a hand-maintained lookup table.
    pub textures: BTreeMap<String, ResourceLocation>,
    /// Emitted light level `0..=15`.
    pub light_emission: u8,
}

/// A typed item part.
#[derive(Clone, Debug, PartialEq)]
pub struct ItemPart {
    /// Registered id.
    pub id: ResourceLocation,
    /// Block this item places, if any.
    pub block: Option<ResourceLocation>,
    /// Model id override.
    pub model: Option<ResourceLocation>,
    /// Texture binding override.
    pub texture: Option<ResourceLocation>,
    /// Stack limit `1..=99` (vanilla caps at 99 for modded items).
    pub max_stack_size: u8,
}

/// A typed block-entity part — binds a `block_entity_type` registration to
/// the block it serves and declares whether it ticks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockEntityPart {
    /// Registered `block_entity_type` id.
    pub id: ResourceLocation,
    /// The block (or block part id) this BE type is bound to.
    pub block: ResourceLocation,
    /// Whether the host should schedule this BE for ticking.
    pub ticks: bool,
    /// Whether block-state changes retrigger `setChanged`.
    pub tracks_block_state: bool,
}

/// A typed menu (container screen) part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuPart {
    /// Registered `menu` id.
    pub id: ResourceLocation,
    /// GUI grid width in slots.
    pub width: u8,
    /// GUI grid height in slots.
    pub height: u8,
    /// Whether the menu synchronizes a cursor-carried item.
    pub carries_cursor_item: bool,
}

/// A typed entity part.
#[derive(Clone, Debug, PartialEq)]
pub struct EntityPart {
    /// Registered `entity_type` id.
    pub id: ResourceLocation,
    /// Hitbox `[width, height]` in blocks.
    pub dimensions: [f32; 2],
    /// Client-side renderer id (`None` = invisible/host default).
    pub renderer: Option<ResourceLocation>,
    /// Whether the entity saves to disk.
    pub persists: bool,
}

/// The typed payload a [`ModRegistrar`] stores per registry entry.
#[derive(Clone, Debug, PartialEq)]
pub enum RegistryEntry {
    /// Plain id-only registration (fluids, sounds, effects, …).
    Plain,
    Block(BlockPart),
    Item(ItemPart),
    BlockEntity(BlockEntityPart),
    Menu(MenuPart),
    Entity(EntityPart),
}

/// A unified mod part — used by [`ModRegistrar::register_part`] which
/// routes each variant into its owning registry automatically.
#[derive(Clone, Debug, PartialEq)]
pub enum ModPart {
    Block(BlockPart),
    Item(ItemPart),
    BlockEntity(BlockEntityPart),
    Menu(MenuPart),
    Entity(EntityPart),
}

impl ModPart {
    /// The registry this part registers into.
    pub const fn registry(&self) -> VanillaRegistry {
        match self {
            Self::Block(_) => VanillaRegistry::Block,
            Self::Item(_) => VanillaRegistry::Item,
            Self::BlockEntity(_) => VanillaRegistry::BlockEntityType,
            Self::Menu(_) => VanillaRegistry::Menu,
            Self::Entity(_) => VanillaRegistry::EntityType,
        }
    }

    /// The part's registered id.
    pub fn id(&self) -> &ResourceLocation {
        match self {
            Self::Block(p) => &p.id,
            Self::Item(p) => &p.id,
            Self::BlockEntity(p) => &p.id,
            Self::Menu(p) => &p.id,
            Self::Entity(p) => &p.id,
        }
    }
}

// ---------------------------------------------------------------------------
// ModBackendKind + ModWireEnvelope — one ABI for every backend
// ---------------------------------------------------------------------------

/// How a mod's code reaches the host. All three kinds share the exact same
/// [`ModWireEnvelope`] codec — backend choice never changes the wire ABI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ModBackendKind {
    /// Ahead-of-time compiled WASM component loaded by `wasm-mod-runtime`.
    WasmComponentAot = 0,
    /// Native Rust dylib loaded in-process.
    NativeRust = 1,
    /// No executable code — pure declarative bundle (profiles, specs,
    /// attachments only).
    DeclarativeOnly = 2,
}

impl ModBackendKind {
    /// Stable `u8` tag written into every [`ModWireEnvelope`].
    pub const fn abi_tag(self) -> u8 {
        self as u8
    }

    /// Reconstruct from an ABI tag; `None` for unknown tags.
    pub fn from_abi_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::WasmComponentAot),
            1 => Some(Self::NativeRust),
            2 => Some(Self::DeclarativeOnly),
            _ => None,
        }
    }
}

/// Envelope frame kinds — the `kind` byte of [`ModWireEnvelope`]. Order is
/// wire-stable; append only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum EnvelopeKind {
    /// Mod → host: capability/manifest hello during load.
    Hello = 0,
    /// Host → mod: registration accepted/rejected receipts.
    RegisterAck = 1,
    /// Host → mod: a subscribed [`HookKind`] fired.
    HookEvent = 2,
    /// Host → mod: scheduled tick wake.
    Tick = 3,
    /// Either direction: opaque state-sync blob.
    StateSync = 4,
    /// Either direction: attachment load/store request.
    AttachmentOp = 5,
    /// Either direction: orderly shutdown.
    Shutdown = 6,
}

impl EnvelopeKind {
    /// Every defined kind in tag order.
    pub const ALL: [EnvelopeKind; 7] = [
        EnvelopeKind::Hello,
        EnvelopeKind::RegisterAck,
        EnvelopeKind::HookEvent,
        EnvelopeKind::Tick,
        EnvelopeKind::StateSync,
        EnvelopeKind::AttachmentOp,
        EnvelopeKind::Shutdown,
    ];

    /// `u8` wire tag.
    pub const fn tag(self) -> u8 {
        self as u8
    }

    /// Reconstruct from a wire tag; `None` when out of range.
    pub fn from_tag(tag: u8) -> Option<Self> {
        Self::ALL.get(tag as usize).copied()
    }
}

/// Wire magic: ASCII `"MEGU"` little-endian.
pub const MOD_WIRE_MAGIC: u32 = 0x5547_454d;
/// Current envelope format version.
pub const MOD_WIRE_VERSION: u16 = 1;
/// Maximum mod-id length accepted on decode (namespaced ids are far
/// smaller; this only bounds hostile input).
pub const MAX_MOD_ID_LEN: usize = 256;
/// Maximum payload length accepted on decode — 64 MiB, matching the
/// JAR-image budget used elsewhere in the adapter.
pub const MAX_PAYLOAD_LEN: usize = 64 * 1024 * 1024;

/// The canonical host↔mod frame. One codec for WASM guests, native mods,
/// and the declarative runtime — decode never branches on backend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModWireEnvelope {
    /// Frame kind.
    pub kind: EnvelopeKind,
    /// Backend that produced/consumes this frame.
    pub backend: ModBackendKind,
    /// Mod id (`"namespace:path"`-style; validated as non-empty, length
    /// capped — full `ResourceLocation` validation is the registrar's job).
    pub mod_id: String,
    /// Opaque payload bytes; meaning is per-`kind`.
    pub payload: Vec<u8>,
}

/// Decode failure for [`ModWireEnvelope::decode`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EnvelopeError {
    /// Frame shorter than the fixed header.
    Truncated,
    /// Magic mismatch — not a Megu envelope.
    BadMagic,
    /// Unsupported format version.
    UnsupportedVersion(u16),
    /// Unknown envelope kind tag.
    UnknownKind(u8),
    /// Unknown backend tag.
    UnknownBackend(u8),
    /// Mod id empty or over [`MAX_MOD_ID_LEN`].
    BadModId,
    /// Declared payload length exceeds [`MAX_PAYLOAD_LEN`] or remaining
    /// bytes.
    BadPayloadLen,
    /// CRC-32 seal mismatch — corrupted or hostile frame.
    ChecksumMismatch,
}

impl fmt::Display for EnvelopeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => write!(f, "envelope truncated"),
            Self::BadMagic => write!(f, "bad envelope magic"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported envelope version {v}"),
            Self::UnknownKind(k) => write!(f, "unknown envelope kind {k}"),
            Self::UnknownBackend(b) => write!(f, "unknown backend tag {b}"),
            Self::BadModId => write!(f, "bad mod id"),
            Self::BadPayloadLen => write!(f, "bad payload length"),
            Self::ChecksumMismatch => write!(f, "envelope checksum mismatch"),
        }
    }
}

impl std::error::Error for EnvelopeError {}

fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn get_u16(bytes: &[u8], cur: &mut usize) -> Option<u16> {
    let v = u16::from_le_bytes(bytes.get(*cur..*cur + 2)?.try_into().ok()?);
    *cur += 2;
    Some(v)
}

fn get_u32(bytes: &[u8], cur: &mut usize) -> Option<u32> {
    let v = u32::from_le_bytes(bytes.get(*cur..*cur + 4)?.try_into().ok()?);
    *cur += 4;
    Some(v)
}

fn put_i32(out: &mut Vec<u8>, v: i32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn get_i32(bytes: &[u8], cur: &mut usize) -> Option<i32> {
    let v = i32::from_le_bytes(bytes.get(*cur..*cur + 4)?.try_into().ok()?);
    *cur += 4;
    Some(v)
}

fn put_f32(out: &mut Vec<u8>, v: f32) {
    out.extend_from_slice(&v.to_bits().to_le_bytes());
}

fn get_f32(bytes: &[u8], cur: &mut usize) -> Option<f32> {
    // Bit-exact by construction: the wire carries `to_bits`, so a decoded
    // payload compares equal to the encoded one field for field.
    get_u32(bytes, cur).map(f32::from_bits)
}

impl ModWireEnvelope {
    /// Encode into the canonical binary frame. Layout:
    ///
    /// ```text
    /// [u32 magic][u16 version][u8 kind][u8 backend][u8 reserved]
    /// [u16 mod_id_len][mod_id utf8][u32 payload_len][payload]
    /// [u32 crc32 over all preceding bytes]
    /// ```
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(9 + 2 + self.mod_id.len() + 4 + self.payload.len() + 4);
        put_u32(&mut out, MOD_WIRE_MAGIC);
        put_u16(&mut out, MOD_WIRE_VERSION);
        out.push(self.kind.tag());
        out.push(self.backend.abi_tag());
        out.push(0); // reserved flags byte — must be zero on encode
        put_u16(&mut out, self.mod_id.len() as u16);
        out.extend_from_slice(self.mod_id.as_bytes());
        put_u32(&mut out, self.payload.len() as u32);
        out.extend_from_slice(&self.payload);
        let crc = crc32_ieee(&out);
        put_u32(&mut out, crc);
        out
    }

    /// Decode and verify a frame. Fails closed on truncation, bad magic,
    /// unknown tags, oversized lengths, and CRC mismatch.
    pub fn decode(bytes: &[u8]) -> Result<Self, EnvelopeError> {
        // Header + crc = 4+2+1+1+1 +2 +4 +4 = 19 bytes minimum (empty id
        // still fails later, but we need the crc present to slice it off).
        const MIN_LEN: usize = 4 + 2 + 1 + 1 + 1 + 2 + 4 + 4;
        if bytes.len() < MIN_LEN {
            return Err(EnvelopeError::Truncated);
        }
        let body_len = bytes.len() - 4;
        let (body, crc_bytes) = bytes.split_at(body_len);
        let expected = u32::from_le_bytes(crc_bytes.try_into().map_err(|_| EnvelopeError::Truncated)?);
        if crc32_ieee(body) != expected {
            return Err(EnvelopeError::ChecksumMismatch);
        }

        let mut cur = 0usize;
        if get_u32(body, &mut cur) != Some(MOD_WIRE_MAGIC) {
            return Err(EnvelopeError::BadMagic);
        }
        let version = get_u16(body, &mut cur).ok_or(EnvelopeError::Truncated)?;
        if version != MOD_WIRE_VERSION {
            return Err(EnvelopeError::UnsupportedVersion(version));
        }
        let kind_tag = *body.get(cur).ok_or(EnvelopeError::Truncated)?;
        cur += 1;
        let kind = EnvelopeKind::from_tag(kind_tag).ok_or(EnvelopeError::UnknownKind(kind_tag))?;
        let backend_tag = *body.get(cur).ok_or(EnvelopeError::Truncated)?;
        cur += 1;
        let backend =
            ModBackendKind::from_abi_tag(backend_tag).ok_or(EnvelopeError::UnknownBackend(backend_tag))?;
        let _reserved = *body.get(cur).ok_or(EnvelopeError::Truncated)?;
        cur += 1;
        let id_len = get_u16(body, &mut cur).ok_or(EnvelopeError::Truncated)? as usize;
        if id_len == 0 || id_len > MAX_MOD_ID_LEN {
            return Err(EnvelopeError::BadModId);
        }
        let id_bytes = body.get(cur..cur + id_len).ok_or(EnvelopeError::Truncated)?;
        cur += id_len;
        let mod_id = std::str::from_utf8(id_bytes)
            .map_err(|_| EnvelopeError::BadModId)?
            .to_string();
        let payload_len = get_u32(body, &mut cur).ok_or(EnvelopeError::Truncated)? as usize;
        if payload_len > MAX_PAYLOAD_LEN {
            return Err(EnvelopeError::BadPayloadLen);
        }
        let payload = body
            .get(cur..cur + payload_len)
            .ok_or(EnvelopeError::Truncated)?
            .to_vec();
        cur += payload_len;
        if cur != body.len() {
            // Trailing garbage after the payload — fail closed.
            return Err(EnvelopeError::BadPayloadLen);
        }
        Ok(Self {
            kind,
            backend,
            mod_id,
            payload,
        })
    }
}

// ---------------------------------------------------------------------------
// WeatherSunlightTickPayload — the melt/overlay column event
// ---------------------------------------------------------------------------

/// Maximum dimension-id length accepted when decoding a
/// [`WeatherSunlightTickPayload`].
pub const MAX_DIMENSION_ID_LEN: usize = 256;

const WEATHER_FLAG_RAINING: u8 = 1 << 0;
const WEATHER_FLAG_DAYTIME: u8 = 1 << 1;
const WEATHER_FLAG_KNOWN_MASK: u8 = WEATHER_FLAG_RAINING | WEATHER_FLAG_DAYTIME;

/// One [`HookKind::ChunkWeatherSunlightTick`] event: everything a
/// snow-melt, moss-growth, frost or overlay-decay rule needs about a single
/// block column, with no callback and no borrowed world state.
///
/// `season_temp_offset` is the season env signal's temperature offset for
/// the column (0.0 when no season mod is driving one), so a melt mod needs
/// only this struct and never a season dependency.
#[derive(Clone, Debug, PartialEq)]
pub struct WeatherSunlightTickPayload {
    /// Dimension the column lives in.
    pub dim: ResourceLocation,
    /// Block position `[x, y, z]`.
    pub pos: [i32; 3],
    /// Whether precipitation is falling in this dimension right now.
    pub is_raining: bool,
    /// Whether the column is in daytime.
    pub is_daytime: bool,
    /// Sky light level `0..=15` at the position.
    pub sky_light: u8,
    /// Block light level `0..=15` at the position.
    pub block_light: u8,
    /// Biome base temperature before any season offset (vanilla `0.0..=2.0`).
    pub base_temp: f32,
    /// Season temperature offset added on top of `base_temp` (`0.0` when no
    /// season mod is active).
    pub season_temp_offset: f32,
}

/// Decode failure for [`WeatherSunlightTickPayload`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WeatherPayloadError {
    /// Frame ended before every field was read.
    Truncated,
    /// Bytes remained after the last field — fail closed.
    TrailingBytes,
    /// Dimension id empty, oversized, non-UTF-8, or not a valid id.
    BadDimension,
    /// Flag bits outside the known mask.
    UnknownFlags(u8),
    /// The envelope was not a [`EnvelopeKind::HookEvent`] frame.
    WrongEnvelopeKind(EnvelopeKind),
}

impl fmt::Display for WeatherPayloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => write!(f, "weather payload truncated"),
            Self::TrailingBytes => write!(f, "weather payload has trailing bytes"),
            Self::BadDimension => write!(f, "weather payload dimension id is invalid"),
            Self::UnknownFlags(bits) => write!(f, "weather payload flag bits {bits:#04x} unknown"),
            Self::WrongEnvelopeKind(kind) => {
                write!(f, "weather payload envelope kind {kind:?} is not HookEvent")
            }
        }
    }
}

impl std::error::Error for WeatherPayloadError {}

impl WeatherSunlightTickPayload {
    /// Encode into the canonical little-endian payload layout:
    ///
    /// ```text
    /// [u16 dim_len][dim utf8][i32 x][i32 y][i32 z][u8 flags]
    /// [u8 sky_light][u8 block_light][f32 base_temp][f32 season_temp_offset]
    /// ```
    ///
    /// Floats cross the wire as `to_bits`, so the round trip is bit-exact
    /// and a melt rule never sees a quantization surprise. [`Self::decode`]
    /// caps `dim` at [`MAX_DIMENSION_ID_LEN`], matching how the envelope
    /// itself bounds `mod_id`.
    pub fn encode(&self) -> Vec<u8> {
        let dim = self.dim.as_str();
        let mut out = Vec::with_capacity(2 + dim.len() + 12 + 3 + 8);
        put_u16(&mut out, dim.len() as u16);
        out.extend_from_slice(dim.as_bytes());
        put_i32(&mut out, self.pos[0]);
        put_i32(&mut out, self.pos[1]);
        put_i32(&mut out, self.pos[2]);
        let mut flags = 0u8;
        if self.is_raining {
            flags |= WEATHER_FLAG_RAINING;
        }
        if self.is_daytime {
            flags |= WEATHER_FLAG_DAYTIME;
        }
        out.push(flags);
        out.push(self.sky_light);
        out.push(self.block_light);
        put_f32(&mut out, self.base_temp);
        put_f32(&mut out, self.season_temp_offset);
        out
    }

    /// Decode a payload produced by [`Self::encode`], fail-closed on
    /// truncation, trailing bytes, an invalid dimension id, or unknown flag
    /// bits.
    pub fn decode(bytes: &[u8]) -> Result<Self, WeatherPayloadError> {
        let mut cur = 0usize;
        let dim_len = get_u16(bytes, &mut cur).ok_or(WeatherPayloadError::Truncated)? as usize;
        if dim_len == 0 || dim_len > MAX_DIMENSION_ID_LEN {
            return Err(WeatherPayloadError::BadDimension);
        }
        let dim_bytes = bytes
            .get(cur..cur + dim_len)
            .ok_or(WeatherPayloadError::Truncated)?;
        cur += dim_len;
        let dim_text =
            std::str::from_utf8(dim_bytes).map_err(|_| WeatherPayloadError::BadDimension)?;
        let dim =
            ResourceLocation::parse(dim_text).map_err(|_| WeatherPayloadError::BadDimension)?;
        let x = get_i32(bytes, &mut cur).ok_or(WeatherPayloadError::Truncated)?;
        let y = get_i32(bytes, &mut cur).ok_or(WeatherPayloadError::Truncated)?;
        let z = get_i32(bytes, &mut cur).ok_or(WeatherPayloadError::Truncated)?;
        let flags = *bytes.get(cur).ok_or(WeatherPayloadError::Truncated)?;
        cur += 1;
        if flags & !WEATHER_FLAG_KNOWN_MASK != 0 {
            return Err(WeatherPayloadError::UnknownFlags(
                flags & !WEATHER_FLAG_KNOWN_MASK,
            ));
        }
        let sky_light = *bytes.get(cur).ok_or(WeatherPayloadError::Truncated)?;
        cur += 1;
        let block_light = *bytes.get(cur).ok_or(WeatherPayloadError::Truncated)?;
        cur += 1;
        let base_temp = get_f32(bytes, &mut cur).ok_or(WeatherPayloadError::Truncated)?;
        let season_temp_offset = get_f32(bytes, &mut cur).ok_or(WeatherPayloadError::Truncated)?;
        if cur != bytes.len() {
            return Err(WeatherPayloadError::TrailingBytes);
        }
        Ok(Self {
            dim,
            pos: [x, y, z],
            is_raining: flags & WEATHER_FLAG_RAINING != 0,
            is_daytime: flags & WEATHER_FLAG_DAYTIME != 0,
            sky_light,
            block_light,
            base_temp,
            season_temp_offset,
        })
    }

    /// Wrap this payload in a [`EnvelopeKind::HookEvent`] frame — the exact
    /// shape a host sends a subscriber of
    /// [`HookKind::ChunkWeatherSunlightTick`].
    pub fn to_envelope(
        &self,
        mod_id: impl Into<String>,
        backend: ModBackendKind,
    ) -> ModWireEnvelope {
        ModWireEnvelope {
            kind: EnvelopeKind::HookEvent,
            backend,
            mod_id: mod_id.into(),
            payload: self.encode(),
        }
    }

    /// Decode the payload of a [`EnvelopeKind::HookEvent`] frame; any other
    /// frame kind is rejected rather than reinterpreted.
    pub fn from_envelope(envelope: &ModWireEnvelope) -> Result<Self, WeatherPayloadError> {
        if envelope.kind != EnvelopeKind::HookEvent {
            return Err(WeatherPayloadError::WrongEnvelopeKind(envelope.kind));
        }
        Self::decode(&envelope.payload)
    }
}

// ---------------------------------------------------------------------------
// ModRegistrar — unified registration across all 14 vanilla registries
// ---------------------------------------------------------------------------

/// Registration failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegistrationError {
    /// `id` was already registered in `registry` (by this mod or detected
    /// via [`CommonHost::is_registered`]).
    Duplicate {
        /// Owning registry.
        registry: VanillaRegistry,
        /// Conflicting id.
        id: ResourceLocation,
    },
    /// The mod id or a part id failed `ResourceLocation` rules.
    InvalidId(String),
    /// An attachment schema exceeds its codec's sane bound or duplicates
    /// an existing `(scope, name)`.
    BadAttachment(String),
}

impl fmt::Display for RegistrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Duplicate { registry, id } => {
                write!(f, "duplicate registration of {id} in {}", registry.key())
            }
            Self::InvalidId(id) => write!(f, "invalid resource id: {id}"),
            Self::BadAttachment(why) => write!(f, "bad attachment schema: {why}"),
        }
    }
}

impl std::error::Error for RegistrationError {}

/// One collected registration manifest for a single mod. Built during mod
/// init, then replayed against the host's [`CommonHost::is_registered`]
/// gate and committed atomically — a failed validation registers nothing.
#[derive(Clone, Debug)]
pub struct ModManifest {
    /// The registering mod's id.
    pub mod_id: String,
    /// Backend kind — recorded for diagnostics; the wire ABI is identical.
    pub backend: ModBackendKind,
    /// Subscribed hooks (zero-overhead gating mask).
    pub hooks: HookSubscriptionMask,
    /// Registry → entries, in roster order when iterated via
    /// [`VanillaRegistry::ALL`].
    pub entries: BTreeMap<VanillaRegistry, Vec<(ResourceLocation, RegistryEntry)>>,
    /// Typed parts registered through [`ModRegistrar::register_part`]
    /// (mirrors the part-carrying entries above for convenient access).
    pub parts: Vec<ModPart>,
    /// Attachment schemas.
    pub attachments: Vec<AttachmentSchema>,
}

/// Builder collecting a mod's full registration surface. Every `register_*`
/// validates the id eagerly; [`validate`](Self::validate) performs the
/// cross-entry duplicate check against an optional host.
#[derive(Clone, Debug)]
pub struct ModRegistrar {
    mod_id: String,
    backend: ModBackendKind,
    hooks: HookSubscriptionMask,
    entries: BTreeMap<VanillaRegistry, Vec<(ResourceLocation, RegistryEntry)>>,
    parts: Vec<ModPart>,
    attachments: Vec<AttachmentSchema>,
}

impl ModRegistrar {
    /// Start a registrar for `mod_id` running on `backend`.
    pub fn new(mod_id: impl Into<String>, backend: ModBackendKind) -> Self {
        Self {
            mod_id: mod_id.into(),
            backend,
            hooks: HookSubscriptionMask::EMPTY,
            entries: BTreeMap::new(),
            parts: Vec::new(),
            attachments: Vec::new(),
        }
    }

    /// Replace the hook subscription mask.
    pub fn with_hooks(mut self, mask: HookSubscriptionMask) -> Self {
        self.hooks = mask;
        self
    }

    /// Add one hook subscription.
    pub fn subscribe(&mut self, hook: HookKind) -> &mut Self {
        self.hooks = self.hooks.with(hook);
        self
    }

    /// Register a plain id-only entry (fluids, sounds, effects, potion
    /// types, data component types, recipe types/serializers, tabs, …).
    pub fn register(
        &mut self,
        registry: VanillaRegistry,
        id: ResourceLocation,
    ) -> Result<&mut Self, RegistrationError> {
        self.check_duplicate(registry, &id)?;
        self.entries
            .entry(registry)
            .or_default()
            .push((id, RegistryEntry::Plain));
        Ok(self)
    }

    /// Register a typed part; routes into the part's owning registry and
    /// records it in [`ModManifest::parts`].
    pub fn register_part(&mut self, part: ModPart) -> Result<&mut Self, RegistrationError> {
        let registry = part.registry();
        let id = part.id().clone();
        self.check_duplicate(registry, &id)?;
        let entry = match &part {
            ModPart::Block(p) => RegistryEntry::Block(p.clone()),
            ModPart::Item(p) => RegistryEntry::Item(p.clone()),
            ModPart::BlockEntity(p) => RegistryEntry::BlockEntity(p.clone()),
            ModPart::Menu(p) => RegistryEntry::Menu(p.clone()),
            ModPart::Entity(p) => RegistryEntry::Entity(p.clone()),
        };
        self.entries.entry(registry).or_default().push((id, entry));
        self.parts.push(part);
        Ok(self)
    }

    /// Declare an attachment schema. Fails on duplicate `(scope, name)`.
    pub fn add_attachment(
        &mut self,
        schema: AttachmentSchema,
    ) -> Result<&mut Self, RegistrationError> {
        if schema.max_bytes == 0 {
            return Err(RegistrationError::BadAttachment(
                "max_bytes must be > 0".to_string(),
            ));
        }
        if self.attachments.iter().any(|a| {
            a.scope == schema.scope && a.name == schema.name
        }) {
            return Err(RegistrationError::BadAttachment(format!(
                "duplicate attachment {} in {:?}",
                schema.name, schema.scope
            )));
        }
        self.attachments.push(schema);
        Ok(self)
    }

    /// Number of entries registered in `registry` so far.
    pub fn entry_count(&self, registry: VanillaRegistry) -> usize {
        self.entries.get(&registry).map_or(0, Vec::len)
    }

    /// The current hook mask.
    pub fn hooks(&self) -> HookSubscriptionMask {
        self.hooks
    }

    /// Cross-check every collected entry against the host's live
    /// registries and produce the commit-ready [`ModManifest`]. Any
    /// duplicate — within the manifest or already present on the host —
    /// fails the whole registration atomically.
    pub fn validate<H: CommonHost>(
        &self,
        host: &H,
    ) -> Result<ModManifest, RegistrationError> {
        if self.mod_id.is_empty() {
            return Err(RegistrationError::InvalidId(self.mod_id.clone()));
        }
        for (registry, list) in &self.entries {
            for (id, _) in list {
                if host.is_registered(*registry, id) {
                    return Err(RegistrationError::Duplicate {
                        registry: *registry,
                        id: id.clone(),
                    });
                }
            }
        }
        Ok(ModManifest {
            mod_id: self.mod_id.clone(),
            backend: self.backend,
            hooks: self.hooks,
            entries: self.entries.clone(),
            parts: self.parts.clone(),
            attachments: self.attachments.clone(),
        })
    }

    /// Validate without a host (offline manifest build / tests). Only
    /// intra-manifest duplicates are checked.
    pub fn validate_offline(&self) -> Result<ModManifest, RegistrationError> {
        if self.mod_id.is_empty() {
            return Err(RegistrationError::InvalidId(self.mod_id.clone()));
        }
        Ok(ModManifest {
            mod_id: self.mod_id.clone(),
            backend: self.backend,
            hooks: self.hooks,
            entries: self.entries.clone(),
            parts: self.parts.clone(),
            attachments: self.attachments.clone(),
        })
    }

    fn check_duplicate(
        &self,
        registry: VanillaRegistry,
        id: &ResourceLocation,
    ) -> Result<(), RegistrationError> {
        if let Some(list) = self.entries.get(&registry) {
            if list.iter().any(|(existing, _)| existing == id) {
                return Err(RegistrationError::Duplicate {
                    registry,
                    id: id.clone(),
                });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rl(text: &str) -> ResourceLocation {
        ResourceLocation::parse(text).expect("test id must parse")
    }

    // -- HookSubscriptionMask -------------------------------------------

    #[test]
    fn hook_mask_bit_layout_is_unique_and_dense() {
        // Every hook occupies a distinct bit; COUNT matches ALL length.
        assert_eq!(HookKind::ALL.len(), HookKind::COUNT);
        let mut seen = 0u64;
        for kind in HookKind::ALL {
            let bit = kind.bit();
            assert_eq!(bit.count_ones(), 1, "{kind:?} must map to one bit");
            assert_eq!(seen & bit, 0, "{kind:?} bit collides");
            seen |= bit;
        }
        assert_eq!(seen.count_ones() as usize, HookKind::COUNT);
        // Round-trip through bit index.
        for (i, kind) in HookKind::ALL.iter().enumerate() {
            assert_eq!(HookKind::from_bit(i as u8), Some(*kind));
        }
        assert_eq!(HookKind::from_bit(HookKind::COUNT as u8), None);
    }

    #[test]
    fn hook_mask_subscribed_dispatch_runs_closure() {
        let mask = HookSubscriptionMask::EMPTY.with(HookKind::BlockChanged);
        let mut ran = 0u32;
        let did = mask.dispatch(HookKind::BlockChanged, || ran += 1);
        assert!(did);
        assert_eq!(ran, 1);
    }

    #[test]
    fn hook_mask_unsubscribed_dispatch_skips_event_construction() {
        // The contract: an unsubscribed hook must not even construct the
        // event. Model construction+delivery as one closure guarded by
        // `dispatch`; a clear bit means zero work.
        let mask = HookSubscriptionMask::EMPTY.with(HookKind::ServerTickStart);
        let mut constructed = 0u32;
        let mut delivered = 0u32;
        for _ in 0..1000 {
            // Hot path: 1000 ticks, mod only subscribed to ServerTickStart.
            let did = mask.dispatch(HookKind::BlockChanged, || {
                constructed += 1; // "expensive" event build
                delivered += 1; // subscriber call
            });
            assert!(!did);
        }
        assert_eq!(constructed, 0, "unsubscribed hook built events");
        assert_eq!(delivered, 0, "unsubscribed hook delivered events");

        // And the subscribed hook still fires.
        let did = mask.dispatch(HookKind::ServerTickStart, || delivered += 1);
        assert!(did);
        assert_eq!(delivered, 1);
    }

    #[test]
    fn hook_mask_set_ops() {
        let a = HookSubscriptionMask::EMPTY
            .with(HookKind::ChunkLoad)
            .with(HookKind::EntityJoin);
        let b = HookSubscriptionMask::EMPTY
            .with(HookKind::EntityJoin)
            .with(HookKind::PlayerJoin);
        assert_eq!(a.union(b).len(), 3);
        assert_eq!(a.intersection(b).len(), 1);
        assert!(a.intersection(b).contains(HookKind::EntityJoin));
        assert_eq!(a.without(HookKind::ChunkLoad).len(), 1);
        assert!(HookSubscriptionMask::ALL.contains(HookKind::FovUpdate));
        assert!(HookSubscriptionMask::EMPTY.is_empty());
    }

    // -- VanillaRegistry roster ------------------------------------------

    #[test]
    fn vanilla_registry_roster_matches_wave3_order() {
        let keys: Vec<&str> = VanillaRegistry::ALL.iter().map(|r| r.key()).collect();
        assert_eq!(
            keys,
            vec![
                "minecraft:block",
                "minecraft:item",
                "minecraft:block_entity_type",
                "minecraft:entity_type",
                "minecraft:fluid",
                "minecraft:menu",
                "minecraft:sound_event",
                "minecraft:particle_type",
                "minecraft:recipe_type",
                "minecraft:recipe_serializer",
                "minecraft:creative_mode_tab",
                "minecraft:data_component_type",
                "minecraft:mob_effect",
                "minecraft:potion",
            ]
        );
        assert!(VanillaRegistry::Block.id_space());
        assert!(VanillaRegistry::Item.id_space());
        assert!(!VanillaRegistry::Fluid.id_space());
    }

    // -- ModWireEnvelope --------------------------------------------------

    #[test]
    fn envelope_roundtrips_for_every_backend_and_kind() {
        for backend in [
            ModBackendKind::WasmComponentAot,
            ModBackendKind::NativeRust,
            ModBackendKind::DeclarativeOnly,
        ] {
            for kind in EnvelopeKind::ALL {
                let env = ModWireEnvelope {
                    kind,
                    backend,
                    mod_id: "mymod:core".to_string(),
                    payload: vec![0xde, 0xad, 0xbe, 0xef, 0x00, 0xff],
                };
                let bytes = env.encode();
                let decoded = ModWireEnvelope::decode(&bytes).expect("decode");
                assert_eq!(decoded, env, "roundtrip failed for {kind:?}/{backend:?}");
            }
        }
    }

    #[test]
    fn envelope_empty_payload_roundtrips() {
        let env = ModWireEnvelope {
            kind: EnvelopeKind::Hello,
            backend: ModBackendKind::DeclarativeOnly,
            mod_id: "a:b".to_string(),
            payload: Vec::new(),
        };
        assert_eq!(ModWireEnvelope::decode(&env.encode()).unwrap(), env);
    }

    #[test]
    fn envelope_rejects_tampered_payload() {
        let env = ModWireEnvelope {
            kind: EnvelopeKind::StateSync,
            backend: ModBackendKind::NativeRust,
            mod_id: "m:1".to_string(),
            payload: vec![1, 2, 3, 4],
        };
        let mut bytes = env.encode();
        // Flip a payload byte — CRC must catch it before any parse trust.
        let n = bytes.len();
        bytes[n - 6] ^= 0xFF;
        assert_eq!(
            ModWireEnvelope::decode(&bytes),
            Err(EnvelopeError::ChecksumMismatch)
        );
    }

    #[test]
    fn envelope_rejects_truncated() {
        let env = ModWireEnvelope {
            kind: EnvelopeKind::Tick,
            backend: ModBackendKind::WasmComponentAot,
            mod_id: "m:1".to_string(),
            payload: vec![9; 32],
        };
        let bytes = env.encode();
        for cut in [0usize, 5, 10, 18] {
            assert_eq!(
                ModWireEnvelope::decode(&bytes[..cut]),
                Err(EnvelopeError::Truncated),
                "cut at {cut}"
            );
        }
    }

    #[test]
    fn envelope_rejects_bad_magic_with_valid_crc() {
        // Forge a frame with wrong magic but a *correct* CRC so the parse
        // reaches the magic check.
        let env = ModWireEnvelope {
            kind: EnvelopeKind::Shutdown,
            backend: ModBackendKind::DeclarativeOnly,
            mod_id: "m:1".to_string(),
            payload: Vec::new(),
        };
        let mut bytes = env.encode();
        bytes[0] ^= 0xFF; // corrupt magic
        let body_len = bytes.len() - 4;
        let crc = crc32_ieee(&bytes[..body_len]);
        bytes[body_len..].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(
            ModWireEnvelope::decode(&bytes),
            Err(EnvelopeError::BadMagic)
        );
    }

    #[test]
    fn envelope_rejects_unknown_kind_and_backend() {
        let base = ModWireEnvelope {
            kind: EnvelopeKind::Tick,
            backend: ModBackendKind::NativeRust,
            mod_id: "m:1".to_string(),
            payload: Vec::new(),
        };
        // Unknown kind tag (7) at offset 4+2.
        let mut bytes = base.encode();
        bytes[6] = 0x7F;
        let body_len = bytes.len() - 4;
        let crc = crc32_ieee(&bytes[..body_len]);
        bytes[body_len..].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(
            ModWireEnvelope::decode(&bytes),
            Err(EnvelopeError::UnknownKind(0x7F))
        );

        // Unknown backend tag at offset 4+2+1.
        let mut bytes = base.encode();
        bytes[7] = 0x7F;
        let body_len = bytes.len() - 4;
        let crc = crc32_ieee(&bytes[..body_len]);
        bytes[body_len..].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(
            ModWireEnvelope::decode(&bytes),
            Err(EnvelopeError::UnknownBackend(0x7F))
        );
    }

    #[test]
    fn envelope_rejects_empty_and_oversized_mod_id() {
        // Empty mod id.
        let bytes = ModWireEnvelope {
            kind: EnvelopeKind::Hello,
            backend: ModBackendKind::NativeRust,
            mod_id: String::new(),
            payload: Vec::new(),
        }
        .encode();
        assert_eq!(
            ModWireEnvelope::decode(&bytes),
            Err(EnvelopeError::BadModId)
        );

        // Oversized mod id — build manually so encode isn't relied on.
        let long_id = "x".repeat(MAX_MOD_ID_LEN + 1);
        let mut body = Vec::new();
        body.extend_from_slice(&MOD_WIRE_MAGIC.to_le_bytes());
        body.extend_from_slice(&MOD_WIRE_VERSION.to_le_bytes());
        body.push(EnvelopeKind::Hello.tag());
        body.push(ModBackendKind::NativeRust.abi_tag());
        body.push(0);
        put_u16(&mut body, long_id.len() as u16);
        body.extend_from_slice(long_id.as_bytes());
        put_u32(&mut body, 0);
        let crc = crc32_ieee(&body);
        put_u32(&mut body, crc);
        assert_eq!(
            ModWireEnvelope::decode(&body),
            Err(EnvelopeError::BadModId)
        );
    }

    // -- ModRegistrar -----------------------------------------------------

    #[test]
    fn registrar_registers_all_fourteen_registries() {
        let mut reg = ModRegistrar::new("mymod:all", ModBackendKind::NativeRust);
        for (i, registry) in VanillaRegistry::ALL.iter().enumerate() {
            reg.register(*registry, rl(&format!("mymod:r{i}")))
                .unwrap_or_else(|e| panic!("register {registry:?}: {e}"));
        }
        let manifest = reg.validate_offline().unwrap();
        assert_eq!(manifest.entries.len(), 14);
        for registry in VanillaRegistry::ALL {
            assert_eq!(manifest.entries[&registry].len(), 1);
        }
        assert_eq!(manifest.mod_id, "mymod:all");
        assert_eq!(manifest.backend, ModBackendKind::NativeRust);
    }

    #[test]
    fn registrar_routes_typed_parts_to_owning_registry() {
        let mut reg = ModRegistrar::new("mymod:parts", ModBackendKind::DeclarativeOnly);
        reg.register_part(ModPart::Block(BlockPart {
            id: rl("mymod:casing"),
            base: rl("minecraft:iron_block"),
            model: None,
            textures: BTreeMap::new(),
            light_emission: 0,
        }))
        .unwrap();
        reg.register_part(ModPart::Item(ItemPart {
            id: rl("mymod:casing_item"),
            block: Some(rl("mymod:casing")),
            model: None,
            texture: None,
            max_stack_size: 64,
        }))
        .unwrap();
        reg.register_part(ModPart::BlockEntity(BlockEntityPart {
            id: rl("mymod:machine_be"),
            block: rl("mymod:casing"),
            ticks: true,
            tracks_block_state: true,
        }))
        .unwrap();
        reg.register_part(ModPart::Menu(MenuPart {
            id: rl("mymod:machine_menu"),
            width: 9,
            height: 3,
            carries_cursor_item: true,
        }))
        .unwrap();
        reg.register_part(ModPart::Entity(EntityPart {
            id: rl("mymod:golem"),
            dimensions: [0.6, 1.8],
            renderer: None,
            persists: true,
        }))
        .unwrap();

        let manifest = reg.validate_offline().unwrap();
        assert_eq!(manifest.parts.len(), 5);
        assert_eq!(manifest.entries[&VanillaRegistry::Block].len(), 1);
        assert_eq!(manifest.entries[&VanillaRegistry::Item].len(), 1);
        assert_eq!(manifest.entries[&VanillaRegistry::BlockEntityType].len(), 1);
        assert_eq!(manifest.entries[&VanillaRegistry::Menu].len(), 1);
        assert_eq!(manifest.entries[&VanillaRegistry::EntityType].len(), 1);
        // Part payloads preserved.
        match &manifest.entries[&VanillaRegistry::Block][0].1 {
            RegistryEntry::Block(p) => assert_eq!(p.light_emission, 0),
            other => panic!("expected block part, got {other:?}"),
        }
    }

    #[test]
    fn registrar_rejects_duplicate_ids() {
        let mut reg = ModRegistrar::new("m:dup", ModBackendKind::NativeRust);
        reg.register(VanillaRegistry::Item, rl("m:thing")).unwrap();
        let err = reg
            .register(VanillaRegistry::Item, rl("m:thing"))
            .unwrap_err();
        assert_eq!(
            err,
            RegistrationError::Duplicate {
                registry: VanillaRegistry::Item,
                id: rl("m:thing"),
            }
        );
        // Same id in a DIFFERENT registry is fine.
        reg.register(VanillaRegistry::Block, rl("m:thing")).unwrap();
    }

    #[test]
    fn registrar_attachment_schemas_dedup_by_scope_and_name() {
        let mut reg = ModRegistrar::new("m:att", ModBackendKind::DeclarativeOnly);
        reg.add_attachment(AttachmentSchema {
            name: rl("m:machine"),
            scope: AttachmentScope::Chunk,
            codec: AttachmentCodec::Raw,
            max_bytes: 4096,
        })
        .unwrap();
        // Same name, different scope — allowed.
        reg.add_attachment(AttachmentSchema {
            name: rl("m:machine"),
            scope: AttachmentScope::World,
            codec: AttachmentCodec::Nbt,
            max_bytes: 1024,
        })
        .unwrap();
        // Same name + same scope — rejected.
        let err = reg
            .add_attachment(AttachmentSchema {
                name: rl("m:machine"),
                scope: AttachmentScope::Chunk,
                codec: AttachmentCodec::Json,
                max_bytes: 64,
            })
            .unwrap_err();
        assert!(matches!(err, RegistrationError::BadAttachment(_)));
        // Zero cap rejected.
        assert!(reg
            .add_attachment(AttachmentSchema {
                name: rl("m:bad"),
                scope: AttachmentScope::Item,
                codec: AttachmentCodec::Raw,
                max_bytes: 0,
            })
            .is_err());
    }

    #[test]
    fn registrar_hooks_builder() {
        let mut reg = ModRegistrar::new("m:hooks", ModBackendKind::NativeRust);
        reg.subscribe(HookKind::ServerTickStart)
            .subscribe(HookKind::BlockChanged)
            .subscribe(HookKind::ClientTickEnd);
        let mask = reg.hooks();
        assert_eq!(mask.len(), 3);
        assert!(mask.contains(HookKind::BlockChanged));
        assert!(!mask.contains(HookKind::RenderLevel));
        let manifest = reg.with_hooks(mask).validate_offline().unwrap();
        assert_eq!(manifest.hooks.len(), 3);
    }

    // -- Side-split host contract (compile-time property, smoke test) ----

    /// Minimal CommonHost impl proving the trait is implementable with
    /// std only; ServerHost/ClientHost remain separate traits so a
    /// client-only method can never be called through a server host.
    struct StubHost {
        registered: BTreeMap<VanillaRegistry, Vec<ResourceLocation>>,
    }

    impl CommonHost for StubHost {
        fn mod_id(&self) -> &str {
            "stub:host"
        }
        fn current_tick(&self) -> u64 {
            42
        }
        fn is_registered(&self, registry: VanillaRegistry, id: &ResourceLocation) -> bool {
            self.registered
                .get(&registry)
                .map_or(false, |v| v.contains(id))
        }
        fn log(&self, _level: LogLevel, _message: &str) {}
    }

    #[test]
    fn common_host_drives_registrar_duplicate_validation() {
        let mut host = StubHost {
            registered: BTreeMap::new(),
        };
        host.registered
            .entry(VanillaRegistry::Item)
            .or_default()
            .push(rl("m:occupied"));

        let mut reg = ModRegistrar::new("m:new", ModBackendKind::NativeRust);
        reg.register(VanillaRegistry::Item, rl("m:free")).unwrap();
        reg.validate(&host).expect("free id must validate");

        let mut reg2 = ModRegistrar::new("m:bad", ModBackendKind::NativeRust);
        reg2.register(VanillaRegistry::Item, rl("m:occupied"))
            .unwrap();
        let err = reg2.validate(&host).unwrap_err();
        assert_eq!(
            err,
            RegistrationError::Duplicate {
                registry: VanillaRegistry::Item,
                id: rl("m:occupied"),
            }
        );
    }

    // -- Overlay + weather/sunlight hooks --------------------------------

    #[test]
    fn hook_mask_skips_weather_sunlight_tick_when_unsubscribed() {
        // A mod that never asked for the weather lane: 1000 columns pass by
        // and neither the payload nor the subscriber call is built.
        let mask = HookSubscriptionMask::EMPTY
            .with(HookKind::ServerTickStart)
            .with(HookKind::BlockChanged);
        assert!(!mask.contains(HookKind::ChunkWeatherSunlightTick));

        let mut constructed = 0u32;
        let mut delivered = 0u32;
        for _ in 0..1000 {
            let did = mask.dispatch(HookKind::ChunkWeatherSunlightTick, || {
                // Everything below is the "expensive" path a clear bit
                // must skip: id parse, payload build, delivery.
                let payload = WeatherSunlightTickPayload {
                    dim: rl("minecraft:overworld"),
                    pos: [0, 64, 0],
                    is_raining: false,
                    is_daytime: true,
                    sky_light: 15,
                    block_light: 0,
                    base_temp: 0.8,
                    season_temp_offset: 0.3,
                };
                constructed += payload.sky_light as u32;
                delivered += 1;
            });
            assert!(!did);
        }
        assert_eq!(constructed, 0, "unsubscribed hook built payloads");
        assert_eq!(delivered, 0, "unsubscribed hook delivered events");

        // Subscribing flips exactly this hook on and delivers it.
        let subscribed = mask.with(HookKind::ChunkWeatherSunlightTick);
        assert_eq!(subscribed.len(), mask.len() + 1);
        let mut fired = 0u32;
        assert!(subscribed.dispatch(HookKind::ChunkWeatherSunlightTick, || fired += 1));
        assert_eq!(fired, 1);

        // The overlay lane is gated by its own bit, not by the weather one.
        assert!(!subscribed.contains(HookKind::BlockOverlayChanged));
        assert!(!subscribed.dispatch(HookKind::BlockOverlayChanged, || fired += 1));
        assert_eq!(fired, 1);
    }

    #[test]
    fn new_hooks_occupy_bits_32_and_33_without_disturbing_the_old_set() {
        // Wire compatibility: the original 32 bits keep their meaning and
        // the new hooks append above them.
        assert_eq!(HookKind::ChunkWeatherSunlightTick as u8, 32);
        assert_eq!(HookKind::BlockOverlayChanged as u8, 33);
        assert_eq!(HookKind::ChunkWeatherSunlightTick.bit(), 1u64 << 32);
        assert_eq!(HookKind::BlockOverlayChanged.bit(), 1u64 << 33);
        assert_eq!(HookKind::Reserved31 as u8, 31);
        assert_eq!(HookKind::ClientConnected as u8, 30);
        assert_eq!(HookKind::COUNT, 34);
        assert_eq!(HookKind::ALL.len(), HookKind::COUNT);
        assert_eq!(
            HookKind::from_bit(32),
            Some(HookKind::ChunkWeatherSunlightTick)
        );
        assert_eq!(HookKind::from_bit(33), Some(HookKind::BlockOverlayChanged));
        assert_eq!(HookKind::from_bit(34), None);
        // `ALL` covers both new hooks and still reports 34 members.
        assert!(HookSubscriptionMask::ALL.contains(HookKind::ChunkWeatherSunlightTick));
        assert!(HookSubscriptionMask::ALL.contains(HookKind::BlockOverlayChanged));
        assert_eq!(HookSubscriptionMask::ALL.len(), 34);
        assert_eq!(
            HookSubscriptionMask::ALL
                .without(HookKind::BlockOverlayChanged)
                .len(),
            33
        );
        // Round-trip through the raw bit pattern keeps the high bits.
        let bits = HookSubscriptionMask::EMPTY
            .with(HookKind::BlockOverlayChanged)
            .bits();
        assert_eq!(bits, 1u64 << 33);
        assert!(HookSubscriptionMask::from_bits(bits).contains(HookKind::BlockOverlayChanged));
    }

    fn snowlogged_overlay() -> BlockOverlaySpec {
        BlockOverlaySpec {
            overlay_id: rl("testmod:snow"),
            max_layers: 1,
            supports_tags: true,
            coexists_without_replacing: true,
            render_mode: OverlayModelSpec::TopCapAndSideSkirt {
                texture_key: rl("minecraft:block/snow"),
                tint_mode: OverlayTintMode::None,
            },
        }
    }

    #[test]
    fn block_overlay_spec_validates_snowlogged_tags() {
        let snow = snowlogged_overlay();
        assert_eq!(snow.validate(), Ok(()));
        // Snowlogging reaches exactly the non-full blocks that hold a cap.
        for tag in [
            "minecraft:fences",
            "minecraft:wooden_fences",
            "minecraft:walls",
            "minecraft:stairs",
            "minecraft:slabs",
            "minecraft:small_flowers",
            "minecraft:leaves",
        ] {
            assert!(snow.supports_tag(tag), "snowlogging must cover {tag}");
        }
        assert_eq!(BlockOverlaySpec::SNOWLOGGED_TAGS.len(), 7);
        // Fail closed: an unknown tag never widens the overlay's reach.
        for tag in ["minecraft:stone", "minecraft:air", "fences", ""] {
            assert!(!snow.supports_tag(tag), "{tag:?} must not be snowlogged");
        }
        // A spec that did not opt into tags supports none of them.
        let untagged = BlockOverlaySpec {
            supports_tags: false,
            ..snowlogged_overlay()
        };
        for tag in BlockOverlaySpec::SNOWLOGGED_TAGS {
            assert!(!untagged.supports_tag(tag));
        }
        // Composition flag is honoured as data, not inferred.
        assert!(snow.coexists_without_replacing);
        assert_eq!(snow.max_layers, 1);
    }

    #[test]
    fn block_overlay_spec_validates_overlay_model_spec() {
        // LayeredHeight: one vanilla snow layer is 0.125 blocks.
        let layered = BlockOverlaySpec {
            overlay_id: rl("testmod:layered_snow"),
            max_layers: MAX_OVERLAY_LAYERS,
            supports_tags: false,
            coexists_without_replacing: false,
            render_mode: OverlayModelSpec::LayeredHeight {
                texture_key: rl("minecraft:block/snow"),
                height_per_layer: 0.125,
            },
        };
        assert_eq!(layered.validate(), Ok(()));
        assert!(layered.render_mode.is_layered());
        assert_eq!(
            layered.render_mode.texture_key(),
            &rl("minecraft:block/snow")
        );

        // Layer count bounds.
        assert_eq!(
            BlockOverlaySpec {
                max_layers: 0,
                ..layered.clone()
            }
            .validate(),
            Err(OverlaySpecError::ZeroLayers)
        );
        assert_eq!(
            BlockOverlaySpec {
                max_layers: MAX_OVERLAY_LAYERS + 1,
                ..layered.clone()
            }
            .validate(),
            Err(OverlaySpecError::TooManyLayers(MAX_OVERLAY_LAYERS + 1))
        );

        // A layer height must be usable geometry.
        for bad in [0.0f32, -0.125, 1.5, f32::NAN, f32::INFINITY] {
            let spec = BlockOverlaySpec {
                render_mode: OverlayModelSpec::LayeredHeight {
                    texture_key: rl("minecraft:block/snow"),
                    height_per_layer: bad,
                },
                ..layered.clone()
            };
            assert!(
                matches!(spec.validate(), Err(OverlaySpecError::BadLayerHeight(_))),
                "height {bad} must be rejected"
            );
        }

        // FullBlockCasing is a single skin: a layer stack is a spec bug.
        let casing = BlockOverlaySpec {
            overlay_id: rl("testmod:moss"),
            max_layers: 1,
            supports_tags: true,
            coexists_without_replacing: true,
            render_mode: OverlayModelSpec::FullBlockCasing {
                texture_key: rl("minecraft:block/moss_block"),
            },
        };
        assert_eq!(casing.validate(), Ok(()));
        assert!(!casing.render_mode.is_layered());
        assert_eq!(
            BlockOverlaySpec {
                max_layers: 2,
                ..casing.clone()
            }
            .validate(),
            Err(OverlaySpecError::LayersUnsupportedByModel { max_layers: 2 })
        );

        // Tint modes are distinct, and only the season ones read the signal.
        let mut seen: Vec<OverlayTintMode> = Vec::new();
        for mode in OverlayTintMode::ALL {
            assert!(!seen.contains(&mode));
            seen.push(mode);
        }
        assert_eq!(seen.len(), 5);
        assert!(!OverlayTintMode::None.reads_season_tint());
        assert!(!OverlayTintMode::BiomeFoliage.reads_season_tint());
        assert!(!OverlayTintMode::BiomeGrass.reads_season_tint());
        assert!(OverlayTintMode::SeasonFoliage.reads_season_tint());
        assert!(OverlayTintMode::SeasonGrass.reads_season_tint());

        // Errors render, so operators get a real message.
        assert!(OverlaySpecError::ZeroLayers
            .to_string()
            .contains("max_layers"));
        assert!(OverlaySpecError::BadLayerHeight(f32::NAN)
            .to_string()
            .contains("height_per_layer"));
    }

    fn weather_payload() -> WeatherSunlightTickPayload {
        WeatherSunlightTickPayload {
            dim: rl("minecraft:overworld"),
            pos: [-1234, 71, 5678],
            is_raining: true,
            is_daytime: true,
            sky_light: 13,
            block_light: 4,
            base_temp: 0.8,
            season_temp_offset: -0.7,
        }
    }

    #[test]
    fn weather_sunlight_tick_payload_roundtrips_through_mod_wire_envelope() {
        let payload = weather_payload();
        assert_eq!(
            WeatherSunlightTickPayload::decode(&payload.encode()),
            Ok(payload.clone())
        );

        // Bit-exact floats: the wire carries `to_bits`.
        let decoded = WeatherSunlightTickPayload::decode(&payload.encode()).unwrap();
        assert_eq!(decoded.base_temp.to_bits(), payload.base_temp.to_bits());
        assert_eq!(
            decoded.season_temp_offset.to_bits(),
            payload.season_temp_offset.to_bits()
        );

        // The real frame path a subscriber sees.
        for backend in [
            ModBackendKind::WasmComponentAot,
            ModBackendKind::NativeRust,
            ModBackendKind::DeclarativeOnly,
        ] {
            let envelope = payload.to_envelope("testmod:melt", backend);
            assert_eq!(envelope.kind, EnvelopeKind::HookEvent);
            assert_eq!(envelope.backend, backend);
            let wire = envelope.encode();
            let restored = ModWireEnvelope::decode(&wire).expect("envelope decode");
            assert_eq!(restored, envelope);
            assert_eq!(
                WeatherSunlightTickPayload::from_envelope(&restored),
                Ok(payload.clone())
            );
        }

        // Flags are independent bits.
        let dry_night = WeatherSunlightTickPayload {
            is_raining: false,
            is_daytime: false,
            ..weather_payload()
        };
        let back = WeatherSunlightTickPayload::decode(&dry_night.encode()).unwrap();
        assert!(!back.is_raining);
        assert!(!back.is_daytime);

        // A negative position survives the signed encoding.
        assert_eq!(
            WeatherSunlightTickPayload::decode(&payload.encode())
                .unwrap()
                .pos,
            [-1234, 71, 5678]
        );
    }

    #[test]
    fn weather_sunlight_payload_rejects_malformed_frames() {
        let good = weather_payload().encode();

        // Truncation anywhere is `Truncated`, never a partial payload.
        for cut in [0usize, 1, 2, 5, good.len() - 1] {
            assert_eq!(
                WeatherSunlightTickPayload::decode(&good[..cut]),
                Err(WeatherPayloadError::Truncated),
                "cut at {cut}"
            );
        }

        // Trailing bytes fail closed rather than being ignored.
        let mut extended = good.clone();
        extended.push(0x00);
        assert_eq!(
            WeatherSunlightTickPayload::decode(&extended),
            Err(WeatherPayloadError::TrailingBytes)
        );

        // Unknown flag bits are rejected, not masked away.
        let mut bad_flags = good.clone();
        let flags_at = good.len() - 11;
        bad_flags[flags_at] |= 0b1000_0000;
        assert_eq!(
            WeatherSunlightTickPayload::decode(&bad_flags),
            Err(WeatherPayloadError::UnknownFlags(0b1000_0000))
        );

        // An empty or unparseable dimension id is refused.
        let mut empty_dim = Vec::new();
        put_u16(&mut empty_dim, 0);
        assert_eq!(
            WeatherSunlightTickPayload::decode(&empty_dim),
            Err(WeatherPayloadError::BadDimension)
        );
        let mut bad_dim = Vec::new();
        put_u16(&mut bad_dim, 7);
        bad_dim.extend_from_slice(b"UPPERCASE");
        assert_eq!(
            WeatherSunlightTickPayload::decode(&bad_dim),
            Err(WeatherPayloadError::BadDimension)
        );

        // Only HookEvent frames carry this payload.
        let wrong_kind = ModWireEnvelope {
            kind: EnvelopeKind::StateSync,
            backend: ModBackendKind::NativeRust,
            mod_id: "testmod:melt".to_string(),
            payload: good,
        };
        assert_eq!(
            WeatherSunlightTickPayload::from_envelope(&wrong_kind),
            Err(WeatherPayloadError::WrongEnvelopeKind(
                EnvelopeKind::StateSync
            ))
        );
        // And every error renders.
        assert!(WeatherPayloadError::Truncated
            .to_string()
            .contains("truncated"));
    }
}
