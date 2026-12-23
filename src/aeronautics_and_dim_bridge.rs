// Production runtime bridge: Create: Aeronautics 6-DOF sub-worlds, universal
// Create addon discovery, and dimension-adding mods wired into megu's live
// subsystems.
//
// `include!`d into `main.rs` under `#[cfg(feature = "create-offload")]`, in the
// same flat root-scope style as `mod_offload_bridge.rs`, so the layers module
// graph is untouched: with the feature off nothing here is compiled or linked.
//
// Surfaces wired today:
//   * `AeronauticsRuntimeBridge` — a fleet of `RigidBodySubWorld` airships keyed
//     by `subworld_id`. `aeronautics_bridge_tick` steps every active ship (its
//     embedded live `CreateFactory` propeller/kinetic network included) and
//     grants each attached passenger their exact `passenger_world_delta`
//     through `ac_note_carried_motion`, so pilots and passengers on flying,
//     pitching, yawing airships are never rubber-banded or false-flagged by
//     NoFall.
//   * `aeronautics_bridge_save_bytes` / `aeronautics_bridge_load_bytes` — a
//     deterministic multi-airship Save v2 blob wrapping `AERO` v1 snapshots,
//     restored byte-for-byte.
//   * `aeronautics_bridge_discover_addon_jar` — zero-JVM discovery of arbitrary
//     Create addon JARs via `discover_create_addon_profile`; discovered
//     `#c:ores`/`#c:chests` hidden blocks flow into anti-xray through
//     `register_hidden_block_names`.
//   * `DimensionModRuntimeBridge` — `load_dimension_mod_entries` forwards pure
//     data-driven dimension mods straight into Track 2's
//     `worldgen::register_datapack_dimensions` (live `DimId`s), folds ore/chest
//     tag members into anti-xray, and installs a `DimensionEnvProfile` per
//     `DimId` (`dim_gravity_multiplier`, `dim_supports_underground_occlusion`).
//     `try_mod_portal_teleport` turns a validated `PortalTransition` into a
//     `TeleportIntent` and grants `ac_expect_teleport` + `ac_grant_grace`, so
//     stepping through an Aether / Undergarden / Ad Astra portal can never
//     false-flag movement checks.

use create_adapter::addon_profile::{
    builtin_create_addon_profiles, create_registry_with_addons, discover_create_addon_profile,
    CreateAddonProfile, PropulsionSpec,
};
use create_adapter::aeronautics::{
    decode_aeronautics_snapshot, encode_aeronautics_snapshot, BuiltinContactSolver,
    RigidBodySubWorld, SubWorldHelmInput, DEFAULT_BLOCK_MASS, SEA_LEVEL_AIR_DENSITY,
};
use create_adapter::orbital::{OrbitalDimension, OrbitalTransitionRouter};
use create_adapter::subworld_physics_data::{
    install_global as install_subworld_physics_global, SubworldPhysicsData,
};
use mod_adapter_core::data_loader as mod_data;
use mod_adapter_core::dimension_mod as dim_mod;
// Portal coupling is `mod_offload` code, and `mod-offload` is only a linked
// dependency under `mod-suite`; `create-offload` alone (which is what pulls
// this file in) must therefore compile none of it. Both halves of the gate —
// the kernel below and every portal symbol in this file — sit behind the same
// `mod-suite` predicate, so a build without it carries zero portal bytes.
#[cfg(feature = "mod-suite")]
use mod_offload::portal_link::{
    quaternion_apply as adb_quaternion_apply, BodyCrossingOutcome, HalfSpaceClip,
    PassengerEyeCrossing, PortalGateLink, PortalLinkError, PortalLinkTable, PortalPlaneFrame,
    PostCrossStraddle, RigidBodyPose, DEFAULT_CROSSING_HYSTERESIS,
};

/// Multi-airship Save v2 bridge codec: `"MSAE"` + version byte, then VarInt
/// ship count and `(u64 id, u32 len, AERO snapshot)` records in `subworld_id`
/// order — deterministic like every other save codec in this file's family.
const ADB_SAVE_MAGIC: [u8; 4] = *b"MSAE";
const ADB_SAVE_VERSION: u8 = 1;
/// Sanity bounds for the multi-ship blob; a real fleet is nowhere near these.
const ADB_MAX_SHIPS: usize = 4096;
const ADB_MAX_SHIP_BYTES: usize = 1 << 24;

/// Fold block names into the anti-xray hidden set the way
/// `register_hidden_tags_from_dir` does for datapack tags: vanilla ids resolve
/// through `breg()` into runtime state ids, custom mod ids through the offload
/// bridge's mod registries. Returns how many state ids were newly hidden;
/// names no registry knows yet are the caller's record to keep (mod ids whose
/// blocks register later still get hidden when they land).
fn register_hidden_block_names(names: impl IntoIterator<Item = impl AsRef<str>>) -> usize {
    let wanted: HashSet<String> = names.into_iter().map(|name| ns_rl(name.as_ref())).collect();
    if wanted.is_empty() {
        return 0;
    }
    let mut state_ids: Vec<u32> = Vec::new();
    if let Some(reg) = breg() {
        for st in 0..reg.state_count() as u32 {
            if wanted.contains(reg.name_of(st)) {
                state_ids.push(st);
            }
        }
    } else {
        // Clean-room exports omit the generated full state registry. Keep
        // anti-xray useful for vanilla blocks whose canonical default state
        // IDs are still available through the checked-in name table. Modded
        // names remain recorded by the owning bridge until their registry is
        // available; `name_to_state` returns None for those names.
        state_ids.extend(
            wanted
                .iter()
                .filter(|name| name.starts_with("minecraft:"))
                .filter_map(|name| name_to_state(name)),
        );
    }
    if let Ok(offload) = mod_offload_bridge().lock() {
        for name in &wanted {
            state_ids.extend(offload.mod_state_ids_for_block(name));
        }
    }
    let mut added = 0usize;
    {
        let mut extra = hidden_extra().lock().unwrap_or_else(|e| e.into_inner());
        for st in state_ids {
            if extra.insert(st) {
                added += 1;
            }
        }
    }
    if added > 0 {
        HIDDEN_EXTRA_USED.store(true, Ordering::Relaxed);
    }
    added
}

// ---------------------------------------------------------------------------
// Aeronautics 6-DOF airship runtime bridge
// ---------------------------------------------------------------------------

/// Authoritative, expiring helm-seat assignment. The lease is deliberately
/// small and wire-independent: `player_id` is the entity id the helm packet
/// arrived from, `dim_id` is the raw dimension the seat was granted in, and
/// `revision` is the ship assembly revision (not the pose revision, which
/// changes every tick). Reassembly, dimension transfer, timeout, detach, or
/// disconnect invalidates the lease and neutralizes latched controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HelmSeatLease {
    player_id: u32,
    ship_id: u64,
    dim_id: u32,
    revision: u32,
    expires_tick: u64,
}

/// Rider attachment mode. `Seat` is rigidly fixed to the helm/passenger seat;
/// `Walking` is still ship-carried but may have its local deck offset updated
/// by authoritative player movement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RiderAttachmentKind {
#[cfg(test)]
    Seat,
    #[cfg(test)]
    Walking,
}

/// World-space cell participating in atomic ship assembly. `pos` is the
/// source world cell; `local` is derived from `pos - origin` by the transfer
/// helper. `block_entity` is optional opaque serialized state.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ShipAssemblyCell {
    pos: [i32; 3],
    state_id: u32,
    block_id: String,
    block_entity: Option<Vec<u8>>,
}

/// Collision-checked world write produced by atomic disassembly. Callers
/// apply all writes in one externally synchronized transaction; because the
/// plan is produced only after every target passed the occupancy/protection
/// callback, a rejected plan leaves the ship fully intact.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ShipDisassemblyWrite {
    pos: [i32; 3],
    state_id: u32,
    block_id: String,
    block_entity: Option<Vec<u8>>,
}

/// Result of a committed atomic disassembly: the world writes plus riders
/// who were detached because their ship ceased to exist.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ShipDisassemblyPlan {
    ship_id: u64,
    dim_id: u32,
    writes: Vec<ShipDisassemblyWrite>,
    detached_riders: Vec<i32>,
}

/// Catalog admission summary for Create addons: supported recipes are merged
/// across every enabled profile while unknown serializers are explicit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct AddonCatalogReport {
    admitted_mods: Vec<String>,
    recipe_serializers: Vec<String>,
    unsupported_serializers: Vec<String>,
    behavior_blocks: Vec<String>,
}

fn adb_processing_recipe_serializer(
    recipe: &create_adapter::addon_profile::AddonProcessingRecipe,
) -> String {
    recipe.serializer_id().to_string()
}

// ---------------------------------------------------------------------------
// Portal crossing: airship hulls and their mounted riders
// ---------------------------------------------------------------------------

/// Skin kept between a reflected hull and the frame it just hit, so the next
/// tick reads a pose that is strictly clear of the plane instead of
/// re-detecting the same contact forever.
#[cfg(feature = "mod-suite")]
const ADB_PORTAL_CONTACT_SKIN: f64 = 1.0e-3;

/// Fraction of the inward normal speed a hull keeps after hitting a portal
/// frame. The obsidian frame is a solid block wall, not a trampoline: the hull
/// loses most of its approach speed and is pushed back out of the opening.
#[cfg(feature = "mod-suite")]
const ADB_PORTAL_FRAME_RESTITUTION: f64 = 0.2;

/// One airship caught across a portal plane: the half-space clip that keeps the
/// authoritative half, the clip that keeps the mirrored half in the other
/// dimension, and the pose that mirrored half is drawn from.
///
/// Both clips travel as one record on purpose. The server's two-sided collision
/// and the client's oblique GPU clip have to agree plane-for-plane, and the
/// mirrored pose is where the second half is rendered from; a straddle whose
/// halves are derived separately is exactly the seam bleed this record exists
/// to prevent.
#[cfg(feature = "mod-suite")]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AirshipPortalStraddle {
    /// Hull this record describes.
    pub ship_id: u64,
    /// Gate the hull is caught in.
    pub gate_id: u64,
    /// `true` when the authoritative half is the gate's destination side.
    pub reverse: bool,
    /// Clip keeping the authoritative half; `primary_clip.dim` is the hull's
    /// current dimension.
    pub primary_clip: HalfSpaceClip,
    /// Dimension the mirrored half lives in.
    pub mirror_dim: i32,
    /// The hull mapped into `mirror_dim`.
    pub mirror_pose: RigidBodyPose,
    /// Clip keeping the mirrored half.
    pub mirror_clip: HalfSpaceClip,
}

/// A mounted rider whose camera crossed a gate plane this tick.
///
/// The hull stays authoritative: this record is the *only* thing the crossing
/// produces for a rider, and it carries `ship_id` so the caller can commit the
/// dimension switch for the player and re-attach them to the same hull in one
/// atomic step. Nothing here detaches the mount — dropping the rider's
/// attachment is the caller's decision, never a side effect of the camera
/// crossing the plane.
#[cfg(feature = "mod-suite")]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AirshipPassengerPortalTransfer {
    /// Riding player.
    pub player_eid: i32,
    /// Hull the player is still mounted on.
    pub ship_id: u64,
    /// Gate whose plane the eye crossed.
    pub gate_id: u64,
    /// Dimension the eye landed in.
    pub target_dim: i32,
    /// Eye position mapped into `target_dim`.
    pub target_eye: [f64; 3],
    /// Hull heading mapped through the gate: the basis the rider's camera
    /// cross-fades onto.
    pub target_forward: [f64; 3],
    /// `true` when the eye travelled destination -> source.
    pub reverse: bool,
}

/// Body-frame half extents of a hull, measured from its own center of mass.
///
/// The hull's extent is read from the blocks the ship actually carries (each
/// cell spans one block from `cell` to `cell + 1`) and folded per axis as the
/// farthest corner from the center of mass when `pos` places the body box at
/// the center of mass. A single block never answers less than its own half
/// block, so a one-cell ship is still a body rather than a point.
#[cfg(feature = "mod-suite")]
fn adb_ship_half_extents(ship: &RigidBodySubWorld) -> [f64; 3] {
    let com = ship.center_of_mass;
    let mut half = [0.5f64; 3];
    for cell in ship.blocks.keys() {
        for (axis, slot) in half.iter_mut().enumerate() {
            let low = f64::from(cell[axis]) - com[axis];
            *slot = slot.max(low.abs()).max((low + 1.0).abs());
        }
    }
    half
}

/// The hull as the portal kernel sees it: authoritative dimension, pose,
/// velocity, orientation and its own box.
#[cfg(feature = "mod-suite")]
fn adb_ship_portal_pose(ship: &RigidBodySubWorld) -> RigidBodyPose {
    RigidBodyPose {
        dim: ship.parent_dim as i32,
        pos: ship.pos,
        vel: ship.vel,
        omega: ship.omega,
        quat: ship.quat,
        half_extents: adb_ship_half_extents(ship),
    }
}

/// The aperture `gate` owns on `dim`'s side, or `None` when the gate does not
/// touch that dimension.
#[cfg(feature = "mod-suite")]
fn adb_gate_frame_for(gate: PortalGateLink, dim: u32) -> Option<PortalPlaneFrame> {
    let dim = dim as i32;
    if dim == gate.source_dim {
        Some(gate.source_frame)
    } else if dim == gate.target_dim {
        Some(gate.target_frame)
    } else {
        None
    }
}

/// Pose-aware eye height for rider `eid` standing at `feet`.
///
/// A sneaking, crawling or swimming rider crosses a portal plane on a
/// different tick than a standing one, so the height comes from the canonical
/// pose resolver with the rider's own flags. Riders with no client entry (a
/// mob, or a server without that player) fall back to the standing eye height
/// the resolver itself pins.
#[cfg(feature = "mod-suite")]
fn adb_rider_eye_height(audience: &[Arc<Client>], eid: i32, dim: DimId, feet: [f64; 3]) -> f64 {
    if let Some(me) = audience.iter().find(|client| client.eid == eid) {
        return client_eye_y(me, dim, feet[0], feet[1], feet[2]) - feet[1];
    }
    f64::from(player_eye_height_for_pose(PlayerEyePose::Standing))
}

/// The rider's carried heading mapped through `gate`: the direction the hull
/// points once it is on the other side, which is the basis the rider's camera
/// cross-fades onto.
#[cfg(feature = "mod-suite")]
fn adb_rider_portal_forward(
    gate: Option<&PortalGateLink>,
    quat: [f64; 4],
    reverse: bool,
) -> [f64; 3] {
    let Some(forward) = adb_quaternion_apply(quat, [0.0, 0.0, 1.0]) else {
        return [0.0, 0.0, 1.0];
    };
    let Some(gate) = gate else {
        // Unreachable through the crossing path: the eye was classified
        // against this same table, so its gate is live. Keeping the hull's own
        // heading is the only answer that cannot invent a stale basis.
        return forward;
    };
    let mapped = if reverse {
        gate.map_vector_reverse(forward)
    } else {
        Some(gate.map_vector_forward(forward))
    };
    mapped.unwrap_or(forward)
}

/// Everything the aeronautics side of the bridge owns at runtime: the shared
/// `create:*` + addon block registry every sub-world's embedded
/// [`CreateFactory`] is built from, the live ship fleet, passenger
/// attachments, and addon profiles discovered from JAR scans.
struct AeronauticsRuntimeBridge {
    /// `create:*` + every loaded addon profile's defs, built lazily so an idle
    /// bridge carries no registry. Rebuilt whenever addon discovery adds a
    /// profile so later-assembled ships see the new blocks.
    registry: Option<CreateBlockRegistry>,
    /// Loaded addon profiles (builtins seeded at construction, discovered
    /// profiles folded in by `discover_addon_jar`).
    addons: Vec<CreateAddonProfile>,
    /// Live `RigidBodySubWorld` airships keyed by `subworld_id`.
    airships: BTreeMap<u64, RigidBodySubWorld>,
    /// `eid -> (subworld_id, local_offset)`; `local_offset` is the rider's
    /// local position measured from the ship's center of mass, exactly what
    /// `passenger_world_delta` consumes.
    passengers: BTreeMap<i32, (u64, [f64; 3])>,
    next_subworld_id: u64,
    /// Ticks actually stepped — an empty bridge must never tick.
    ticks_stepped: u64,
    /// Encoded S2C frames queued by assembly and simulation ticks.
    sync_frames: Vec<(u32, Vec<u8>)>,
    /// Monotonic per-ship revisions for client pose deltas.
    revisions: BTreeMap<u64, u32>,
    /// Assembly revisions checked by helm leases. Unlike pose revisions,
    /// these change only when a ship is assembled/reassembled.
    assembly_revisions: BTreeMap<u64, u32>,
    /// Absolute server tick clock supplied by `aeronautics_tick_once_for_server`.
    server_tick: u64,
    /// Player entity id -> authoritative expiring helm lease.
    helm_leases: BTreeMap<u32, HelmSeatLease>,
    /// `(player_id, ship_id)` pairs permitted to execute disassembly.
    disassembly_permits: BTreeSet<(u32, u64)>,
    /// Rider attachment modes keyed by entity id.
    rider_kinds: BTreeMap<i32, RiderAttachmentKind>,
    /// Last committed start/end rigid poses per ship: `(start_pos,start_quat,end_pos,end_quat)`.
    #[allow(clippy::type_complexity)]
    committed_poses: BTreeMap<u64, ([f64; 3], [f64; 4], [f64; 3], [f64; 4])>,
    /// Serialized block-entity payloads riding each ship's local voxels.
    ship_block_entities: BTreeMap<u64, BTreeMap<[i32; 3], Vec<u8>>>,
    /// Late-join/dimension-change client tracking: client id -> raw dimension.
    /// Unsupported addon recipe serializers explicitly reported by catalog admission.
    unsupported_addon_serializers: BTreeSet<String>,
    /// Per-dimension atmosphere and transition rules for the active fleet.
    orbital_router: OrbitalTransitionRouter,
    /// Live portal gates the fleet may straddle or cross. Empty on a world
    /// with no portals, and the only cost a gate-free world pays is the
    /// emptiness check at the head of `step_portal_crossings`.
    #[cfg(feature = "mod-suite")]
    portal_links: PortalLinkTable,
    /// Hulls currently spanning a gate plane, both halves of each.
    #[cfg(feature = "mod-suite")]
    straddling_ships: BTreeMap<u64, AirshipPortalStraddle>,
    /// Rider camera crossings waiting for the protocol layer to commit.
    #[cfg(feature = "mod-suite")]
    pending_passenger_transfers: Vec<AirshipPassengerPortalTransfer>,
}

impl AeronauticsRuntimeBridge {
    fn new() -> Self {
        Self {
            registry: None,
            addons: builtin_create_addon_profiles(),
            airships: BTreeMap::new(),
            passengers: BTreeMap::new(),
            next_subworld_id: 1,
            ticks_stepped: 0,
            sync_frames: Vec::new(),
            revisions: BTreeMap::new(),
            assembly_revisions: BTreeMap::new(),
            server_tick: 0,
            helm_leases: BTreeMap::new(),
            disassembly_permits: BTreeSet::new(),
            rider_kinds: BTreeMap::new(),
            committed_poses: BTreeMap::new(),
            ship_block_entities: BTreeMap::new(),
            unsupported_addon_serializers: BTreeSet::new(),
            orbital_router: OrbitalTransitionRouter::new(),
            #[cfg(feature = "mod-suite")]
            portal_links: PortalLinkTable::new(),
            #[cfg(feature = "mod-suite")]
            straddling_ships: BTreeMap::new(),
            #[cfg(feature = "mod-suite")]
            pending_passenger_transfers: Vec::new(),
        }
    }

    /// Build the shared `create:*` + addon registry on first use. A duplicate
    /// block id across two addon profiles fails closed — a half-built registry
    /// must never back a live ship.
    fn ensure_registry(&mut self) -> Result<(), String> {
        if self.registry.is_none() {
            self.registry = Some(
                create_registry_with_addons(DEFAULT_BASE_STATE_ID, &self.addons)
                    .map_err(|e| format!("aeronautics registry: {e:?}"))?,
            );
        }
        Ok(())
    }

    /// Fold a discovered/builtin addon profile in (re-discovery of the same
    /// `mod_id` replaces the old entry) and invalidate the shared registry.
    fn add_addon(&mut self, profile: CreateAddonProfile) {
        match self.addons.iter_mut().find(|a| a.mod_id == profile.mod_id) {
            Some(slot) => *slot = profile,
            None => self.addons.push(profile),
        }
        self.registry = None;
    }

    /// Merge every enabled addon's propulsion/control catalog into one
    /// synthetic profile for ship assembly. Aero metallurgy, power, and custom
    /// propulsion addons frequently contribute disjoint propeller/lift/helm
    /// block lists; picking the first profile would silently disable the
    /// others. Numeric aerodynamic coefficients come from the first declaring
    /// profile, while block ownership lists are unioned deterministically.
    fn combined_propulsion_profile(&self) -> Option<CreateAddonProfile> {
        let mut iter = self.addons.iter().filter(|a| a.propulsion.is_some());
        let mut combined = iter.next()?.clone();
        let base = combined.propulsion.as_mut().expect("filtered Some");
        for addon in iter {
            let Some(prop) = &addon.propulsion else {
                continue;
            };
            for (src, dst) in [
                (&prop.propeller_blocks, &mut base.propeller_blocks),
                (&prop.buoyancy_blocks, &mut base.buoyancy_blocks),
                (&prop.rudder_blocks, &mut base.rudder_blocks),
            ] {
                for id in src {
                    if !dst.contains(id) {
                        dst.push(id.clone());
                    }
                }
            }
        }
        // Kinetic min-RPM behavior is also additive across profiles.
        for addon in &self.addons {
            if addon.mod_id == combined.mod_id {
                continue;
            }
            for spec in &addon.kinetic_consumers {
                if !combined.kinetic_consumers.iter().any(|s| s.id == spec.id) {
                    combined.kinetic_consumers.push(spec.clone());
                }
            }
            for spec in &addon.kinetic_sources {
                if !combined.kinetic_sources.iter().any(|s| s.id == spec.id) {
                    combined.kinetic_sources.push(spec.clone());
                }
            }
            combined.processing_recipes.extend(addon.processing_recipes.clone());
        }
        combined.mod_id = "megu:combined_propulsion".into();
        Some(combined)
    }

    /// Admit a catalog of already-discovered addon profiles into this runtime.
    /// Profiles are merged rather than winner-take-all; their processing
    /// recipe serializer ids are cataloged and unknown serializers are
    /// explicitly surfaced as unsupported instead of disappearing.
    fn register_admitted_addon_catalog(
        &mut self,
        profiles: Vec<CreateAddonProfile>,
    ) -> AddonCatalogReport {
        let mut report = AddonCatalogReport::default();
        for profile in profiles {
            if !report.admitted_mods.iter().any(|id| id == &profile.mod_id) {
                report.admitted_mods.push(profile.mod_id.clone());
            }
            for recipe in &profile.processing_recipes {
                let serializer = adb_processing_recipe_serializer(recipe);
                if create_adapter::data_loader::CreateRecipeKind::from_type_str(&serializer)
                    .is_some()
                {
                    if !report.recipe_serializers.contains(&serializer) {
                        report.recipe_serializers.push(serializer);
                    }
                } else if self.unsupported_addon_serializers.insert(serializer.clone())
                    && !report.unsupported_serializers.contains(&serializer)
                {
                    report.unsupported_serializers.push(serializer);
                }
            }
            for id in profile
                .kinetic_sources
                .iter()
                .map(|s| &s.id)
                .chain(profile.kinetic_consumers.iter().map(|s| &s.id))
                .chain(profile.connectors.iter().map(|s| &s.id))
                .chain(profile.assembly_anchors.iter())
                .chain(profile.decorative_blocks.iter())
            {
                if !report.behavior_blocks.contains(id) {
                    report.behavior_blocks.push(id.clone());
                }
            }
            self.add_addon(profile);
        }
        report.recipe_serializers.sort();
        report.unsupported_serializers.sort();
        report.behavior_blocks.sort();
        report
    }

    /// Assemble an airship from sparse local cells (canonical blockstate
    /// strings) under `subworld_id`. `addon_mod_id` picks the propulsion
    /// profile; `None` uses the first loaded profile that ships one
    /// (Create: Aeronautics on a default bridge), matching
    /// `PropulsionSpec::aeronautics_default` when no propulsion addon exists.
    fn assemble_airship(
        &mut self,
        subworld_id: u64,
        parent_dim: u32,
        cells: BTreeMap<[i32; 3], String>,
        addon_mod_id: Option<&str>,
        block_mass: f64,
    ) -> Result<(), String> {
        self.ensure_registry()?;
        let combined = self.combined_propulsion_profile();
        let addon = match addon_mod_id {
            Some(id) => self
                .addons
                .iter()
                .find(|a| a.mod_id == id)
                .or(combined.as_ref()),
            None => combined.as_ref(),
        };
        let sub = RigidBodySubWorld::assemble(
            subworld_id,
            parent_dim,
            cells,
            self.registry.as_ref().expect("ensure_registry just ran"),
            addon,
            block_mass,
        )
        .map_err(|e| format!("aeronautics assemble {subworld_id}: {e:?}"))?;
        self.add_airship(sub);
        self.revisions.insert(subworld_id, 0);
        let next_revision = self
            .assembly_revisions
            .get(&subworld_id)
            .copied()
            .unwrap_or(0)
            .saturating_add(1);
        self.assembly_revisions.insert(subworld_id, next_revision);
        self.ship_block_entities.entry(subworld_id).or_default();
        Ok(())
    }

    /// Register an externally assembled sub-world under its own `sub.id`.
    fn add_airship(&mut self, sub: RigidBodySubWorld) {
        self.next_subworld_id = self.next_subworld_id.max(sub.id + 1);
        self.airships.insert(sub.id, sub);
    }

    /// Attach player `eid` to airship `subworld_id` at local `local_offset`.
    /// Every tick grants the exact rigid-carry delta into anti-cheat.
#[cfg(test)]
    fn attach_passenger(&mut self, eid: i32, subworld_id: u64, local_offset: [f64; 3]) -> bool {
        self.attach_rider(eid, subworld_id, local_offset, true)
    }

    /// Real seat/walking rider attachment. The offset is measured from the
    /// ship center of mass, must be finite and bounded, and the ship must
    /// exist. Seated riders are fixed; walking riders use the same rigid
    /// carry but may update their local offset through `move_walking_rider`.
#[cfg(test)]
    fn attach_rider(
        &mut self,
        eid: i32,
        subworld_id: u64,
        local_offset: [f64; 3],
        seated: bool,
    ) -> bool {
        if !self.airships.contains_key(&subworld_id)
            || !local_offset.iter().all(|v| v.is_finite())
            || local_offset.iter().any(|v| v.abs() > 256.0)
        {
            return false;
        }
        self.passengers.insert(eid, (subworld_id, local_offset));
        self.rider_kinds.insert(
            eid,
            if seated {
                RiderAttachmentKind::Seat
            } else {
                RiderAttachmentKind::Walking
            },
        );
        true
    }

    /// The exact world displacement the last step applied to passenger `eid`'s
    /// attached point — the same value `step` just granted to anti-cheat.
#[cfg(test)]
    fn passenger_delta(&self, eid: i32, dt: f64) -> Option<[f64; 3]> {
        if let Some(delta) = self.committed_passenger_delta(eid) {
            return Some(delta);
        }
        let (ship, offset) = self.passengers.get(&eid)?;
        Some(self.airships.get(ship)?.passenger_world_delta(*offset, dt))
    }

    /// Anything worth ticking: live ships. Passenger entries without a
    /// ship cannot produce motion or sync work, so an empty fleet is a
    /// strict zero-work dormant state even if a stale attachment remains.
    fn has_work(&self) -> bool {
        !self.airships.is_empty()
    }

    /// Advance every airship by `dt` seconds (0.05 at 20 TPS): each
    /// `RigidBodySubWorld` steps its embedded `CreateFactory` kinetic network,
    /// propeller thrust, buoyancy and Euler dynamics. The orbital router uses
    /// the bridge's absolute server tick, so transfer cooldowns are fleet-size
    /// independent. Rider motion is derived from committed start/end poses.
    fn step(&mut self, dt: f64, gravity: f64, air_density: f64) {
        self.ticks_stepped += 1;
        self.expire_helm_leases();
        self.orbital_router.set_base_gravity(gravity);
        let server_tick = self.server_tick.max(self.ticks_stepped);
        // Fast check: dimensions that hold at least one awake ship must still
        // pass sleeping peers to the contact solver so awake hulls can collide
        // with parked ones; dimensions where every ship is asleep pay 0 physics
        // and 0 pose-delta packets.
        let mut awake_dims: BTreeSet<u32> = BTreeSet::new();
        for ship in self.airships.values() {
            if ship.awake {
                awake_dims.insert(ship.parent_dim);
            }
        }
        let ship_ids: Vec<u64> = self.airships.keys().copied().collect();
        let mut moved_ships: BTreeSet<u64> = BTreeSet::new();
        for ship_id in ship_ids {
            let Some(ship_ref) = self.airships.get(&ship_id) else {
                continue;
            };
            if !ship_ref.awake && !awake_dims.contains(&ship_ref.parent_dim) {
                continue;
            }
            let Some(mut sub) = self.airships.remove(&ship_id) else {
                continue;
            };
            if self.orbital_router.dimension(sub.parent_dim).is_none() {
                self.orbital_router.register_dimension(
                    sub.parent_dim,
                    OrbitalDimension::new(
                        DimId::from_raw(sub.parent_dim).dimension_id(),
                        create_adapter::aeronautics::AtmospherePhysics {
                            air_density,
                            ..create_adapter::aeronautics::AtmospherePhysics::OVERWORLD
                        },
                    ),
                );
            }
            let start = (sub.pos, sub.quat);
            let was_awake = sub.awake;
            let parent_dim = sub.parent_dim;
            let terrain = |cell: [i32; 3]| {
                cell[1] >= MIN_Y
                    && cell[1] < MIN_Y + 384
                    && block_at_dim(
                        DimId::from_raw(parent_dim),
                        cell[0],
                        cell[1],
                        cell[2],
                    ) != 0
            };
            let mut backend = BuiltinContactSolver::default();
            {
                let mut peers: Vec<&mut RigidBodySubWorld> =
                    self.airships.values_mut().collect();
                let _ = self
                    .orbital_router
                    .step_with_dimension_transitions_contacts_at(
                        &mut sub,
                        dt,
                        server_tick,
                        &mut backend,
                        &terrain,
                        &mut peers,
                    );
            }
            if was_awake || sub.awake || sub.pos != start.0 || sub.quat != start.1 {
                moved_ships.insert(sub.id);
            }
            self.committed_poses
                .insert(sub.id, (start.0, start.1, sub.pos, sub.quat));
            self.airships.insert(sub.id, sub);
        }
        if !moved_ships.is_empty() {
            let mut pose_frames = Vec::with_capacity(moved_ships.len());
            for id in &moved_ships {
                let Some(sub) = self.airships.get(id) else {
                    continue;
                };
                let revision = self.revisions.entry(*id).or_default();
                *revision = revision.saturating_add(1);
                if let Ok(record) = adb_ship_sw6d_record(sub, u64::from(*revision), false, None) {
                    if let Ok(bytes) = adb_encode_sw6d_frame(ADB_SW6D_MODE_POSE, &[record]) {
                        pose_frames.push((sub.parent_dim, bytes));
                    }
                }
            }
            self.sync_frames.extend(pose_frames);
        }
        for (eid, (ship, offset)) in &self.passengers {
            if !moved_ships.contains(ship) {
                continue;
            }
            let Some(&(from_pos, from_quat, to_pos, to_quat)) = self.committed_poses.get(ship)
            else {
                continue;
            };
            ac_note_carried_motion(
                *eid,
                RigidBodySubWorld::passenger_world_delta_exact(
                    from_pos, from_quat, to_pos, to_quat, *offset,
                ),
            );
        }
        // Portal pass, after the physics and the carry grants that describe
        // this tick: hulls first (so the dimension swap is authoritative), then
        // the riders whose camera crosses the same planes. A world with no
        // gates returns at the head of the pass.
        #[cfg(feature = "mod-suite")]
        self.step_portal_crossings(&moved_ships);
    }

    /// Register (or replace) one portal gate the fleet may straddle or cross.
    ///
    /// `link`'s `source_dim` / `target_dim` are this bridge's dimension slots
    /// (`DimId::raw()`), the same ids `RigidBodySubWorld::parent_dim` carries,
    /// so a hull's authoritative dimension and the gate it interacts with are
    /// always expressed in one space. Replacing a live gate also drops the
    /// straddle records it produced: their clips point at the old aperture.
    #[cfg(feature = "mod-suite")]
    fn upsert_portal_gate(&mut self, link: PortalGateLink) -> Result<(), PortalLinkError> {
        let gate_id = link.gate_id;
        self.portal_links.upsert_gate(link)?;
        self.straddling_ships
            .retain(|_, straddle| straddle.gate_id != gate_id);
        Ok(())
    }

    /// Drop one gate (and any straddle it produced); `true` when it was live.
    #[cfg(feature = "mod-suite")]
    fn remove_portal_gate(&mut self, gate_id: u64) -> bool {
        self.straddling_ships
            .retain(|_, straddle| straddle.gate_id != gate_id);
        self.portal_links.remove_gate(gate_id)
    }

    /// The live gate table the fleet crosses against.
    #[cfg(feature = "mod-suite")]
    fn portal_links(&self) -> &PortalLinkTable {
        &self.portal_links
    }

    /// The straddle record for `ship_id`, when that hull spans a gate plane.
    #[cfg(feature = "mod-suite")]
    fn straddling_ship(&self, ship_id: u64) -> Option<&AirshipPortalStraddle> {
        self.straddling_ships.get(&ship_id)
    }

    /// Take every rider camera crossing the last portal pass produced.
    #[cfg(feature = "mod-suite")]
    fn drain_passenger_portal_transfers(&mut self) -> Vec<AirshipPassengerPortalTransfer> {
        std::mem::take(&mut self.pending_passenger_transfers)
    }

    /// One portal pass: classify every hull against the gate table, resolve the
    /// straddles/crossings it answers, and record the rider cameras that
    /// crossed a plane this tick.
    ///
    /// `stepped_hulls` is the set of hulls whose committed start/end poses
    /// describe *this* tick — the same set the carry grant used. A hull the
    /// physics pass skipped (asleep, no awake peer in its dimension) keeps the
    /// committed poses of an older tick, and re-reading those would re-fire a
    /// rider's crossing on every following tick; rider cameras are therefore
    /// only resolved for hulls that actually stepped.
    #[cfg(feature = "mod-suite")]
    fn step_portal_crossings(&mut self, stepped_hulls: &BTreeSet<u64>) {
        if self.portal_links.is_empty() {
            return;
        }
        self.track_passenger_eye_crossings(stepped_hulls);
        let ship_ids: Vec<u64> = self.airships.keys().copied().collect();
        for ship_id in ship_ids {
            self.cross_ship_through_portals(ship_id);
        }
    }

    /// Classify one hull and apply exactly one kernel answer to it.
    #[cfg(feature = "mod-suite")]
    fn cross_ship_through_portals(&mut self, ship_id: u64) {
        let Some(ship) = self.airships.get(&ship_id) else {
            return;
        };
        let pose = adb_ship_portal_pose(ship);
        match self
            .portal_links
            .evaluate_body_crossing(&pose, DEFAULT_CROSSING_HYSTERESIS)
        {
            BodyCrossingOutcome::Clear => {
                self.straddling_ships.remove(&ship_id);
            }
            BodyCrossingOutcome::BlockedByPortalFrame {
                gate_id,
                excess_u,
                excess_v,
            } => {
                self.reflect_ship_off_portal_frame(ship_id, gate_id, excess_u, excess_v);
            }
            BodyCrossingOutcome::Straddling {
                gate_id,
                reverse,
                primary_clip,
                mirror_dim,
                mirror_pose,
                mirror_clip,
            } => {
                self.straddling_ships.insert(
                    ship_id,
                    AirshipPortalStraddle {
                        ship_id,
                        gate_id,
                        reverse,
                        primary_clip,
                        mirror_dim,
                        mirror_pose,
                        mirror_clip,
                    },
                );
            }
            BodyCrossingOutcome::Crossed {
                gate_id,
                reverse,
                new_pose,
                post_cross_straddling,
            } => {
                self.commit_ship_portal_crossing(
                    ship_id,
                    gate_id,
                    reverse,
                    &new_pose,
                    post_cross_straddling,
                );
            }
        }
    }

    /// An oversized hull hit the portal frame: reject the penetration against
    /// the plane and rebound off it, so a ship wider than the opening bounces
    /// off the obsidian instead of clipping through the portal blocks.
    ///
    /// The clamp is by corner, not by frame time, so a fast tick cannot leave
    /// the hull half-inside the frame at the end of the pass; the carry grant
    /// for this tick is rewritten to the pose the hull actually ends on, which
    /// keeps a parked rider's anti-cheat delta equal to the motion committed.
    #[cfg(feature = "mod-suite")]
    fn reflect_ship_off_portal_frame(
        &mut self,
        ship_id: u64,
        gate_id: u64,
        excess_u: f64,
        excess_v: f64,
    ) {
        let Some(gate) = self.portal_links.gate(gate_id).copied() else {
            // The gate vanished between classification and response; the
            // straddle record is stale and the next tick reclassifies.
            self.straddling_ships.remove(&ship_id);
            return;
        };
        let Some(ship) = self.airships.get_mut(&ship_id) else {
            return;
        };
        let Some(frame) = adb_gate_frame_for(gate, ship.parent_dim) else {
            self.straddling_ships.remove(&ship_id);
            return;
        };
        let approach =
            ship.vel[0] * frame.n[0] + ship.vel[1] * frame.n[1] + ship.vel[2] * frame.n[2];
        if approach < 0.0 {
            // Overshoot ratio of the opening: how much of the hull is wider
            // than the aperture, against the aperture's own diagonal. The
            // frame drags the tangential slip by it, so grazing the edge
            // glances off while a clear oversize stops dead.
            let overshoot = excess_u.hypot(excess_v);
            let drag = (overshoot / (frame.half_u.hypot(frame.half_v) + overshoot)).clamp(0.0, 0.5);
            let rebound = -ADB_PORTAL_FRAME_RESTITUTION * approach;
            for (axis, slot) in ship.vel.iter_mut().enumerate() {
                let tangential = *slot - approach * frame.n[axis];
                *slot = tangential * (1.0 - drag) + rebound * frame.n[axis];
            }
        }
        let pose = adb_ship_portal_pose(ship);
        let deepest = pose
            .corners()
            .iter()
            .map(|corner| frame.signed_distance(*corner))
            .fold(f64::INFINITY, f64::min);
        if deepest < 0.0 {
            let push = -deepest + ADB_PORTAL_CONTACT_SKIN;
            for (axis, slot) in ship.pos.iter_mut().enumerate() {
                *slot += frame.n[axis] * push;
            }
        }
        ship.wake();
        let pose_after = (ship.pos, ship.quat);
        if let Some(start) = self.committed_poses.get(&ship_id).copied() {
            self.committed_poses
                .insert(ship_id, (start.0, start.1, pose_after.0, pose_after.1));
        }
        self.straddling_ships.remove(&ship_id);
    }

    /// Commit a hull's authoritative dimension swap: dimension, position,
    /// velocity, angular velocity and orientation all move together, and every
    /// rider stays attached to `ship_id` — a crossing never unmounts anyone.
    #[cfg(feature = "mod-suite")]
    fn commit_ship_portal_crossing(
        &mut self,
        ship_id: u64,
        gate_id: u64,
        reverse: bool,
        new_pose: &RigidBodyPose,
        post_cross_straddling: Option<PostCrossStraddle>,
    ) {
        let Ok(new_dim) = u32::try_from(new_pose.dim) else {
            // Gate dimensions are this bridge's dimension slots, which are
            // non-negative by construction. A negative id would wrap into an
            // unrelated dimension, so the hull keeps its pose and the straddle
            // is dropped rather than committing a wrong dimension.
            self.straddling_ships.remove(&ship_id);
            return;
        };
        let Some(ship) = self.airships.get_mut(&ship_id) else {
            return;
        };
        let old_dim = ship.parent_dim;
        // `transfer_to_dimension` moves `parent_dim` + `pos` and re-keys the
        // embedded kinetic network onto the new dimension; the momentum and
        // orientation the kernel mapped ride on top of it so the crossing is
        // one atomic pose change rather than a teleport plus a nudge.
        ship.transfer_to_dimension(new_dim, new_pose.pos);
        ship.vel = new_pose.vel;
        ship.omega = new_pose.omega;
        ship.quat = new_pose.quat;
        ship.wake();
        match post_cross_straddling {
            Some((primary_clip, mirror_dim, mirror_pose, mirror_clip)) => {
                self.straddling_ships.insert(
                    ship_id,
                    AirshipPortalStraddle {
                        ship_id,
                        gate_id,
                        // The hull is now in the gate's destination dimension,
                        // which is exactly what `reverse` means for a straddle.
                        reverse: !reverse,
                        primary_clip,
                        mirror_dim,
                        mirror_pose,
                        mirror_clip,
                    },
                );
            }
            None => {
                self.straddling_ships.remove(&ship_id);
            }
        }
        self.emit_ship_dimension_transfer_frames(ship_id, old_dim, new_dim);
    }

    /// A committed crossing is a dimension transfer for every viewer: the
    /// source dimension's clients must drop the hull (its pose stream moves
    /// to the destination), and the destination's clients must mint it —
    /// SW6D pose deltas cannot create a render entry, so the crossing ships
    /// one voxel-carrying spawn record exactly once. Both records reuse the
    /// committed post-crossing pose; only `dimension_id` and the voxel
    /// payload differ.
    #[cfg(feature = "mod-suite")]
    fn emit_ship_dimension_transfer_frames(&mut self, ship_id: u64, old_dim: u32, new_dim: u32) {
        let Some(ship) = self.airships.get(&ship_id) else {
            return;
        };
        let revision = u64::from(self.revisions.get(&ship_id).copied().unwrap_or(0));
        let mut staged = Vec::with_capacity(2);
        // The despawn is built directly rather than derived from the spawn
        // record so a voxel-range failure on the destination side can never
        // strand the source dimension's copy of the hull.
        let despawn = AdbSw6dRecord {
            subworld_id: ship.id,
            dimension_id: old_dim,
            revision,
            pos: ship.pos,
            quat: ship.quat.map(|v| v as f32),
            vel: ship.vel.map(|v| v as f32),
            ang_vel: ship.omega.map(|v| v as f32),
            pivot: ship.center_of_mass.map(|v| v as f32),
            flags: 0,
            voxels: Vec::new(),
        };
        if let Ok(bytes) = adb_encode_sw6d_frame(ADB_SW6D_MODE_DESPAWN, &[despawn]) {
            staged.push((old_dim, bytes));
        }
        if let Ok(record) = adb_ship_sw6d_record(ship, revision, true, self.registry.as_ref()) {
            if let Ok(bytes) = adb_encode_sw6d_frame(ADB_SW6D_MODE_SPAWN, &[record]) {
                staged.push((new_dim, bytes));
            }
        }
        self.sync_frames.extend(staged);
    }

    /// Rider cameras: a mounted player's eye is not part of the hull's rigid
    /// pose, so it can cross a gate plane a tick before or after the hull's
    /// center does. Both eye positions are derived from the same committed
    /// start/end hull poses the carry grant uses, so the crossing is detected
    /// on the exact tick it happens and never re-fires on the next one.
    #[cfg(feature = "mod-suite")]
    fn track_passenger_eye_crossings(&mut self, stepped_hulls: &BTreeSet<u64>) {
        if self.passengers.is_empty() || stepped_hulls.is_empty() {
            return;
        }
        let audience = client_snapshot();
        let mut crossings: Vec<AirshipPassengerPortalTransfer> = Vec::new();
        for (&eid, &(ship_id, offset)) in &self.passengers {
            if !stepped_hulls.contains(&ship_id) {
                continue;
            }
            let Some(&(from_pos, from_quat, to_pos, to_quat)) = self.committed_poses.get(&ship_id)
            else {
                continue;
            };
            let Some(ship) = self.airships.get(&ship_id) else {
                continue;
            };
            let feet = ship.local_to_world([
                ship.center_of_mass[0] + offset[0],
                ship.center_of_mass[1] + offset[1],
                ship.center_of_mass[2] + offset[2],
            ]);
            let eye_height =
                adb_rider_eye_height(&audience, eid, DimId::from_raw(ship.parent_dim), feet);
            let eye_offset = [offset[0], offset[1] + eye_height, offset[2]];
            let (Some(prev_rel), Some(curr_rel)) = (
                adb_quaternion_apply(from_quat, eye_offset),
                adb_quaternion_apply(to_quat, eye_offset),
            ) else {
                continue;
            };
            let prev_eye = [
                from_pos[0] + prev_rel[0],
                from_pos[1] + prev_rel[1],
                from_pos[2] + prev_rel[2],
            ];
            let curr_eye = [
                to_pos[0] + curr_rel[0],
                to_pos[1] + curr_rel[1],
                to_pos[2] + curr_rel[2],
            ];
            let Some(target) = PassengerEyeCrossing::evaluate_eye_crossing(
                prev_eye,
                curr_eye,
                ship.parent_dim as i32,
                &self.portal_links,
            ) else {
                continue;
            };
            crossings.push(AirshipPassengerPortalTransfer {
                player_eid: eid,
                ship_id,
                gate_id: target.gate_id,
                target_dim: target.target_dim,
                target_eye: target.eye,
                target_forward: adb_rider_portal_forward(
                    self.portal_links.gate(target.gate_id),
                    to_quat,
                    target.reverse,
                ),
                reverse: target.reverse,
            });
        }
        for crossing in crossings {
            // One pending crossing per rider: a newer crossing supersedes an
            // older one, which also bounds this queue by the fleet's rider
            // count until the protocol layer drains it.
            self.pending_passenger_transfers
                .retain(|pending| pending.player_eid != crossing.player_eid);
            self.pending_passenger_transfers.push(crossing);
        }
    }

    /// Advance the bridge to an authoritative absolute server tick. This is
    /// the tick entry `main.rs` wiring should call; legacy dt-only callers
    /// fall back to the local stepped count.
    fn tick_once_for_server(&mut self, server_tick: u64) {
        self.server_tick = self.server_tick.max(server_tick);
        if self.has_work() {
            self.step(0.05, 9.81, SEA_LEVEL_AIR_DENSITY);
        } else {
            self.expire_helm_leases();
        }
    }

    /// Grant or refresh an authoritative helm seat for `ttl_ticks`.
#[cfg(test)]
    fn assign_helm_seat(
        &mut self,
        player_id: u32,
        ship_id: u64,
        ttl_ticks: u64,
    ) -> Result<HelmSeatLease, String> {
        let ship = self
            .airships
            .get(&ship_id)
            .ok_or_else(|| "unknown helm ship".to_string())?;
        if ttl_ticks == 0 {
            return Err("helm lease ttl must be positive".into());
        }
        let lease = HelmSeatLease {
            player_id,
            ship_id,
            dim_id: ship.parent_dim,
            revision: self.assembly_revisions.get(&ship_id).copied().unwrap_or(0),
            expires_tick: self.server_tick.saturating_add(ttl_ticks),
        };
        self.helm_leases.insert(player_id, lease);
        Ok(lease)
    }

    /// Permit one seated player to execute the destructive disassembly path.
#[cfg(test)]
    fn permit_ship_disassembly(&mut self, player_id: u32, ship_id: u64) {
        self.disassembly_permits.insert((player_id, ship_id));
    }

    /// Detach/logout cleanup: remove helm authority and immediately zero any
    /// latched actuator state so a departing player cannot keep flying a ship.
    fn detach_helm_player(&mut self, player_id: u32) -> bool {
        let lease = self.helm_leases.remove(&player_id);
        if let Some(lease) = lease {
            self.disassembly_permits.remove(&(player_id, lease.ship_id));
            self.neutralize_helm(lease.ship_id);
            true
        } else {
            false
        }
    }

    /// Zero the helm actuators of `ship_id`, ignoring unknown ships.
    fn neutralize_helm(&mut self, ship_id: u64) {
        if let Some(ship) = self.airships.get_mut(&ship_id) {
            let neutral = SubWorldHelmInput {
                subworld_id: ship_id,
                throttle: 0.0,
                pitch: 0.0,
                yaw: 0.0,
                roll: 0.0,
                buoyancy_delta: 0.0,
                disassemble: false,
            };
            let _ = ship.apply_helm_input(&neutral);
        }
    }

    /// Expire timed-out seats and neutralize their ships exactly once.
    fn expire_helm_leases(&mut self) {
        if self.helm_leases.is_empty() {
            return;
        }
        let expired: Vec<(u32, u64)> = self
            .helm_leases
            .iter()
            .filter(|(_, lease)| self.server_tick >= lease.expires_tick)
            .map(|(&player, lease)| (player, lease.ship_id))
            .collect();
        for (player, ship) in expired {
            self.helm_leases.remove(&player);
            self.disassembly_permits.remove(&(player, ship));
            self.neutralize_helm(ship);
        }
    }

    /// Validate identity, ship, dimension, assembly revision, lease expiry,
    /// and destructive-command permission before applying one helm packet.
    fn validate_helm_input(
        &mut self,
        player_id: u32,
        input: &SubWorldHelmInput,
    ) -> Result<(), String> {
        let lease = self
            .helm_leases
            .get(&player_id)
            .copied()
            .ok_or_else(|| "player does not hold the helm seat".to_string())?;
        if lease.player_id != player_id || lease.ship_id != input.subworld_id {
            return Err("helm packet identity does not match the seated lease".into());
        }
        if self.server_tick >= lease.expires_tick {
            self.detach_helm_player(player_id);
            return Err("helm seat lease expired".into());
        }
        let ship = self
            .airships
            .get(&input.subworld_id)
            .ok_or_else(|| "unknown subworld".to_string())?;
        if ship.parent_dim != lease.dim_id {
            self.detach_helm_player(player_id);
            return Err("helm ship changed dimension; lease invalid".into());
        }
        if self.assembly_revisions.get(&input.subworld_id).copied().unwrap_or(0)
            != lease.revision
        {
            self.detach_helm_player(player_id);
            return Err("helm ship assembly revision mismatch".into());
        }
        if input.disassemble
            && !self
                .disassembly_permits
                .contains(&(player_id, input.subworld_id))
        {
            return Err("player is not permitted to disassemble this ship".into());
        }
        Ok(())
    }

    /// Exact rider delta from the last committed start-to-end pose. This
    /// deliberately avoids post-step forward projection: the granted movement
    /// is the movement the rigid body actually committed.
#[cfg(test)]
    fn committed_passenger_delta(&self, eid: i32) -> Option<[f64; 3]> {
        let (ship, offset) = self.passengers.get(&eid)?;
        let &(from_pos, from_quat, to_pos, to_quat) = self.committed_poses.get(ship)?;
        Some(RigidBodySubWorld::passenger_world_delta_exact(
            from_pos, from_quat, to_pos, to_quat, *offset,
        ))
    }

    /// Atomically assemble a connected ship hull and every block-entity
    /// payload. The world-side removals must be committed by the caller as
    /// part of the same external transaction; this helper is total preflight
    /// plus subworld construction, so malformed/disconnected input never
    /// produces a half-assembled ship or dropped block entities.
    fn assemble_ship_atomic(
        &mut self,
        subworld_id: u64,
        parent_dim: u32,
        origin: [i32; 3],
        cells: &[ShipAssemblyCell],
        addon_mod_id: Option<&str>,
        block_mass: f64,
    ) -> Result<(), String> {
        if cells.is_empty() {
            return Err("ship assembly must contain at least one block".into());
        }
        use std::collections::VecDeque;
        let mut local_cells = BTreeMap::new();
        let mut entities = BTreeMap::new();
        let mut positions = BTreeSet::new();
        for cell in cells {
            if !cell.block_id.contains(':') {
                return Err(format!("invalid ship block id {:?}", cell.block_id));
            }
            let local = [
                cell.pos[0].checked_sub(origin[0]).ok_or("ship local coordinate overflow")?,
                cell.pos[1].checked_sub(origin[1]).ok_or("ship local coordinate overflow")?,
                cell.pos[2].checked_sub(origin[2]).ok_or("ship local coordinate overflow")?,
            ];
            if local
                .iter()
                .any(|v| *v < i32::from(i16::MIN) || *v > i32::from(i16::MAX))
            {
                return Err("ship block lies outside the wire coordinate range".into());
            }
            if !positions.insert(cell.pos) || local_cells.contains_key(&local) {
                return Err("duplicate ship assembly cell".into());
            }
            local_cells.insert(local, cell.block_id.clone());
            if let Some(payload) = &cell.block_entity {
                entities.insert(local, payload.clone());
            }
        }
        // Connectivity preflight: face-connected 6-neighbor flood fill over
        // local cells. Air pockets are fine; disjoint assemblies are not.
        let first = *positions.iter().next().expect("nonempty checked");
        let mut seen = BTreeSet::from([first]);
        let mut queue = VecDeque::from([first]);
        while let Some(pos) = queue.pop_front() {
            for axis in 0..3 {
                for sign in [-1i32, 1] {
                    let mut next = pos;
                    next[axis] = next[axis].saturating_add(sign);
                    if positions.contains(&next) && seen.insert(next) {
                        queue.push_back(next);
                    }
                }
            }
        }
        if seen.len() != positions.len() {
            return Err("ship assembly cells are not face-connected".into());
        }
        self.assemble_airship(
            subworld_id,
            parent_dim,
            local_cells,
            addon_mod_id,
            block_mass,
        )?;
        self.ship_block_entities.insert(subworld_id, entities);
        if let Some(ship) = self.airships.get_mut(&subworld_id) {
            ship.pos = [
                f64::from(origin[0]) + ship.center_of_mass[0],
                f64::from(origin[1]) + ship.center_of_mass[1],
                f64::from(origin[2]) + ship.center_of_mass[2],
            ];
            self.committed_poses
                .insert(subworld_id, (ship.pos, ship.quat, ship.pos, ship.quat));
        }
        Ok(())
    }

    /// Produce a collision-checked atomic disassembly plan. Every current
    /// hull cell is transformed by the ship's committed rigid pose (rotation
    /// snapped to the nearest quarter turn for grid write-back) and every
    /// carried block entity follows its cell. `cell_available` must encode
    /// both obstruction and protection policy. If any target fails, the ship,
    /// riders, leases, and block entities remain untouched. Ownership is
    /// removed only by `commit_ship_disassembly` after the world writes land.
    fn disassemble_ship_atomic(
        &mut self,
        subworld_id: u64,
        mut cell_available: impl FnMut([i32; 3], &str) -> bool,
    ) -> Result<ShipDisassemblyPlan, String> {
        let ship = self
            .airships
            .get(&subworld_id)
            .ok_or_else(|| "unknown subworld".to_string())?;
        let parent_dim = ship.parent_dim;
        let registry = self
            .registry
            .as_ref()
            .ok_or_else(|| "aeronautics registry unavailable".to_string())?;
        // Extract yaw for nearest-quarter grid snapping. Roll/pitch-only
        // components intentionally do not select a different grid rotation.
        let [qx, qy, qz, qw] = ship.quat;
        let yaw = (2.0 * (qw * qy + qx * qz))
            .atan2(1.0 - 2.0 * (qy * qy + qx * qx));
        let quarter = (yaw.to_degrees() / 90.0).round() as i32;
        let rot = quarter.rem_euclid(4);
        let base = [
            (ship.pos[0] - ship.center_of_mass[0]).round() as i32,
            (ship.pos[1] - ship.center_of_mass[1]).round() as i32,
            (ship.pos[2] - ship.center_of_mass[2]).round() as i32,
        ];
        let entities = self
            .ship_block_entities
            .get(&subworld_id)
            .cloned()
            .unwrap_or_default();
        let mut writes = Vec::with_capacity(ship.blocks.len());
        let mut targets = BTreeSet::new();
        for (&[lx, ly, lz], block_id) in &ship.blocks {
            let (rx, rz) = match rot {
                0 => (lx, lz),
                1 => (lz, -lx),
                2 => (-lx, -lz),
                3 => (-lz, lx),
                _ => unreachable!(),
            };
            let pos = [
                base[0].checked_add(rx).ok_or("disassembly target overflow")?,
                base[1].checked_add(ly).ok_or("disassembly target overflow")?,
                base[2].checked_add(rz).ok_or("disassembly target overflow")?,
            ];
            if !targets.insert(pos) {
                return Err("rotated disassembly writes overlap".into());
            }
            if !cell_available(pos, block_id) {
                return Err(format!("disassembly target {pos:?} is obstructed or protected"));
            }
            // Create/addon states decode through the ship registry; vanilla
            // states resolve through the live vanilla parser. An unknown hull
            // state is a preflight error, never a silent write of air.
            let state_id = registry
                .decode_canonical(block_id)
                .or_else(|| state_from_arg(block_id))
                .ok_or_else(|| format!("disassembly cannot resolve block state {block_id:?}"))?;
            writes.push(ShipDisassemblyWrite {
                pos,
                state_id,
                block_id: block_id.clone(),
                block_entity: entities.get(&[lx, ly, lz]).cloned(),
            });
        }
        Ok(ShipDisassemblyPlan {
            ship_id: subworld_id,
            dim_id: parent_dim,
            writes,
            detached_riders: Vec::new(),
        })
    }

    /// Commit a fully applied disassembly plan. The caller must already have
    /// written every hull cell and restored every carried block entity; only
    /// then are ship ownership, riders, helm authority, and the despawn frame
    /// released. A preflight or world-write failure therefore leaves the ship
    /// completely intact instead of destroying its cargo or ownership record.
    fn commit_ship_disassembly(&mut self, mut plan: ShipDisassemblyPlan) -> Result<(), String> {
        let ship = self
            .airships
            .remove(&plan.ship_id)
            .ok_or_else(|| "unknown subworld".to_string())?;
        if ship.parent_dim != plan.dim_id || ship.blocks.len() != plan.writes.len() {
            self.airships.insert(ship.id, ship);
            return Err("disassembly plan is stale".into());
        }
        plan.detached_riders = self
            .passengers
            .iter()
            .filter(|(_, (ship_id, _))| *ship_id == plan.ship_id)
            .map(|(&eid, _)| eid)
            .collect();
        self.passengers
            .retain(|_, (ship_id, _)| *ship_id != plan.ship_id);
        self.rider_kinds.retain(|eid, _| self.passengers.contains_key(eid));
        self.helm_leases.retain(|player, lease| {
            if lease.ship_id == plan.ship_id {
                self.disassembly_permits.remove(&(*player, plan.ship_id));
                false
            } else {
                true
            }
        });
        self.revisions.remove(&plan.ship_id);
        self.committed_poses.remove(&plan.ship_id);
        self.ship_block_entities.remove(&plan.ship_id);
        // The despawn rides the same raw `DimId` slot space as every other
        // SW6D record: routing, bank keys and portal mirror cleanup all key
        // on `ship.parent_dim` directly, so resolving the dimension through
        // the legacy string codec here would strand the entry for any dim
        // whose wire id is not one of the three vanilla names.
        let record = AdbSw6dRecord {
            subworld_id: plan.ship_id,
            dimension_id: ship.parent_dim,
            revision: 0,
            pos: ship.pos,
            quat: ship.quat.map(|v| v as f32),
            vel: [0.0; 3],
            ang_vel: [0.0; 3],
            pivot: ship.center_of_mass.map(|v| v as f32),
            flags: 0,
            voxels: Vec::new(),
        };
        let frame = adb_encode_sw6d_frame(ADB_SW6D_MODE_DESPAWN, &[record])?;
        self.sync_frames.push((ship.parent_dim, frame));
        Ok(())
    }

    /// Encode a complete revisioned SW6D v2 baseline for every ship in
    /// `dim` — hull voxels, pivot, numeric dimension id, pose and velocities
    /// included. `None` means either no ships are present or validation failed
    /// closed.
    fn sw6d_baseline_frame(&self, dim: u32) -> Option<Vec<u8>> {
        let mut records = Vec::new();
        for ship in self.airships.values().filter(|ship| ship.parent_dim == dim) {
            let revision = self.revisions.get(&ship.id).copied().unwrap_or(0);
            records.push(
                adb_ship_sw6d_record(
                    ship,
                    u64::from(revision),
                    true,
                    self.registry.as_ref(),
                )
                .ok()?,
            );
        }
        if records.is_empty() {
            return None;
        }
        adb_encode_sw6d_frame(ADB_SW6D_MODE_BASELINE, &records).ok()
    }

    /// Record a client join/dimension change and return the baseline frame
    /// that must precede any incremental pose delta for that client.
    #[cfg(test)]
    fn client_join_baseline(&mut self, _client_id: u32, dim: u32) -> Vec<Vec<u8>> {
        self.sw6d_baseline_frame(dim).into_iter().collect()
    }

    /// Deterministic Save v2 blob: every airship's `AERO` v1 snapshot in
    /// `subworld_id` order.
    fn save_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(64 + self.airships.len() * 256);
        out.extend_from_slice(&ADB_SAVE_MAGIC);
        out.push(ADB_SAVE_VERSION);
        mod_wire::write_varint(&mut out, self.airships.len() as u32);
        for (id, sub) in &self.airships {
            out.extend_from_slice(&id.to_be_bytes());
            let snap = encode_aeronautics_snapshot(sub);
            out.extend_from_slice(&(snap.len() as u32).to_be_bytes());
            out.extend_from_slice(&snap);
        }
        out
    }

    /// Restore a `save_bytes` blob: replaces the whole fleet, decoding every
    /// `AERO` v1 snapshot against the current shared registry so reordered
    /// runtime ids remap cleanly — and commits all-or-nothing so a corrupt
    /// blob can never leave a half-restored fleet.
    fn load_bytes(&mut self, bytes: &[u8]) -> Result<(), String> {
        let err = |m: &str| format!("aeronautics save: {m}");
        if bytes.len() < 5 || bytes[..4] != ADB_SAVE_MAGIC {
            return Err(err("bad magic"));
        }
        if bytes[4] != ADB_SAVE_VERSION {
            return Err(err("unsupported version"));
        }
        let mut cursor = 5usize;
        let count = mod_wire::read_varint(bytes, &mut cursor)
            .ok_or_else(|| err("truncated ship count"))? as usize;
        if count > ADB_MAX_SHIPS {
            return Err(err("ship count out of range"));
        }
        self.ensure_registry()?;
        let registry = self.registry.as_ref().expect("ensure_registry just ran");
        let mut restored: BTreeMap<u64, RigidBodySubWorld> = BTreeMap::new();
        for _ in 0..count {
            let id = adb_r_u64(bytes, &mut cursor).ok_or_else(|| err("truncated ship id"))?;
            let len =
                adb_r_u32(bytes, &mut cursor).ok_or_else(|| err("truncated ship len"))? as usize;
            if len > ADB_MAX_SHIP_BYTES {
                return Err(err("ship snapshot out of range"));
            }
            let snap = bytes
                .get(cursor..cursor + len)
                .ok_or_else(|| err("truncated ship snapshot"))?;
            cursor += len;
            let sub = decode_aeronautics_snapshot(snap, registry)
                .map_err(|e| err(&format!("corrupt airship {id}: {e:?}")))?;
            if restored.insert(id, sub).is_some() {
                return Err(err("duplicate ship id"));
            }
        }
        if cursor != bytes.len() {
            return Err(err("trailing bytes"));
        }
        self.next_subworld_id = self
            .next_subworld_id
            .max(restored.keys().next_back().map(|id| id + 1).unwrap_or(1));
        self.airships = restored;
        self.passengers.clear();
        self.rider_kinds.clear();
        self.committed_poses = self
            .airships
            .values()
            .map(|ship| (ship.id, (ship.pos, ship.quat, ship.pos, ship.quat)))
            .collect();
        // Restore is a complete fleet re-baseline, not a sequence of pose
        // deltas: clients must receive full hull+pivot+dimension records first.
        for dim in self
            .airships
            .values()
            .map(|ship| ship.parent_dim)
            .collect::<BTreeSet<_>>()
        {
            if let Some(frame) = self.sw6d_baseline_frame(dim) {
                self.sync_frames.push((dim, frame));
            }
        }
        Ok(())
    }

    /// Zero-JVM discovery of an arbitrary Create addon JAR: the `(path, bytes)`
    /// entries are wrapped as a stored ZIP for `load_from_stored_zip`, every
    /// discovered addon namespace yields a `CreateAddonProfile`, and each
    /// profile's `#c:ores`/`#c:chests` hidden blocks flow into anti-xray via
    /// `register_hidden_block_names`. Returns how many state ids were newly
    /// hidden; discovered profiles are kept so later airship assemblies see
    /// the addon's blocks and propulsion model.
    fn discover_addon_jar<I, S, B>(&mut self, entries: I) -> Result<usize, String>
    where
        I: IntoIterator<Item = (S, B)>,
        S: AsRef<str>,
        B: AsRef<[u8]>,
    {
        let entries: Vec<(String, Vec<u8>)> = entries
            .into_iter()
            .map(|(p, b)| (p.as_ref().to_string(), b.as_ref().to_vec()))
            .collect();
        let raw_jars: Vec<(String, Vec<u8>)> = entries
            .iter()
            .filter(|(path, bytes)| path.ends_with(".jar") && bytes.starts_with(b"PK\x03\x04"))
            .cloned()
            .collect();
        let zip = adb_stored_zip(&entries);
        // Runtime physics data (`physics_block_properties`,
        // `floating_materials`, and block tags) feeds the process-wide
        // registry every subworld assembly consults. Load loose entries and
        // every raw nested/top-level JAR into one registry before finalizing:
        // selectors can then resolve tags contributed by sibling archives,
        // and one corrupt JAR cannot prevent the valid archives from loading.
        let mut physics_data = SubworldPhysicsData::builtin();
        let mut loaded_physics_archive = false;
        if !zip.is_empty() && physics_data.load_zip(&zip).is_ok() {
            loaded_physics_archive = true;
        }
        for (_, bytes) in &raw_jars {
            if physics_data.load_zip(bytes).is_ok() {
                loaded_physics_archive = true;
            }
        }
        if loaded_physics_archive {
            physics_data.finalize_tags();
            install_subworld_physics_global(physics_data);
        }
        let mut data = if zip.is_empty() {
            mod_data::LoadedModData::default()
        } else {
            let bundle =
                mod_adapter_core::auto_adapter::extract_mod_data(&zip, "aeronautics entries")?;
            mod_data::LoadedModData {
                recipes: bundle.recipes,
                tags: bundle.tags,
                blockstates: bundle.blockstates,
                skipped_compressed_zip_entries: 0,
            }
        };
        for (path, bytes) in raw_jars {
            let bundle = mod_adapter_core::auto_adapter::extract_mod_data(&bytes, &path)?;
            data.recipes.extend(bundle.recipes);
            data.tags.extend(bundle.tags);
            data.blockstates.extend(bundle.blockstates);
        }
        let mut hidden: BTreeSet<String> = BTreeSet::new();
        for recipe in &data.recipes {
            if create_adapter::data_loader::CreateRecipeKind::from_type_str(&recipe.recipe_type)
                .is_none()
            {
                self.unsupported_addon_serializers
                    .insert(recipe.recipe_type.clone());
            }
        }
        let namespaces = adb_addon_namespaces(&data);
        for ns in namespaces {
            let mut profile = discover_create_addon_profile(&ns, &data);
            // Aeronautics 1.3.3 splits its real blocks across three bundled
            // namespaces. Preserve those identities in propulsion metadata
            // even when their path names do not match the generic heuristic.
            let mut propulsion = profile
                .propulsion
                .take()
                .unwrap_or_else(PropulsionSpec::aeronautics_default);
            for id in data
                .blockstates
                .keys()
                .filter(|id| id.starts_with(&format!("{ns}:")))
            {
                if create_adapter::aeronautics::is_propulsion_block(id) {
                    propulsion.propeller_blocks.push(id.clone());
                }
                if create_adapter::aeronautics::is_lift_block(id) {
                    propulsion.buoyancy_blocks.push(id.clone());
                }
                if create_adapter::aeronautics::is_control_block(id) {
                    propulsion.rudder_blocks.push(id.clone());
                }
            }
            if !propulsion.propeller_blocks.is_empty()
                || !propulsion.buoyancy_blocks.is_empty()
                || !propulsion.rudder_blocks.is_empty()
            {
                profile.propulsion = Some(propulsion);
            }
            if profile.block_defs().is_empty() && profile.hidden_blocks.is_empty() {
                continue;
            }
            for name in &profile.hidden_blocks {
                hidden.insert(ns_rl(name));
            }
            let report = self.register_admitted_addon_catalog(vec![profile]);
            for serializer in report.unsupported_serializers {
                self.unsupported_addon_serializers.insert(serializer);
            }
        }
        Ok(register_hidden_block_names(
            hidden.iter().map(String::as_str),
        ))
    }
}

// Subworld actuator classification is single-sourced in
// `create_adapter::aeronautics` so ship assembly and runtime JAR discovery
// cannot drift apart.

// ---------------------------------------------------------------------------
// Dimension-adding mod runtime bridge
// ---------------------------------------------------------------------------

/// What one `load_dimension_mod_entries` pass changed.
#[derive(Clone, Debug, Default)]
#[cfg(test)]
struct DimModLoadReport {
    /// Dimension entry ids discovered (`data/<ns>/dimension/*.json`).
    discovered_dims: Vec<String>,
    /// Custom dimensions now live as Track 2 `DimId`s (0 when the mod needs a
    /// Java `ChunkGenerator`, i.e. is not pure data-driven).
    track2_dims_registered: usize,
    /// `DimensionModData::is_pure_data_driven` for the scanned mod.
    pure_data_driven: bool,
    /// Block state ids newly hidden in anti-xray.
    hidden_states_added: usize,
    /// `data/*` paths that matched a dimension-mod slot but failed to parse.
    skipped_malformed: Vec<String>,
}

/// The dimension-mod side of the bridge: a declarative `PortalRegistry`, the
/// `dimension_type`/`dimension` tables discovered from JAR scans (with builtin
/// reference profiles as defaults), one `DimensionEnvProfile` per live
/// `DimId`, and the anti-xray record of custom ore/chest ids.
struct DimensionModRuntimeBridge {
    /// Ordered declarative portal rules: every builtin profile's rules plus
    /// any rules registered for custom dims.
    #[cfg(test)]
    portals: dim_mod::PortalRegistry,
    /// `dimension_type` id -> descriptor (builtin defaults; discovered JSON
    /// wins when it disagrees, per the mod-adapter contract).
    dim_types: BTreeMap<String, dim_mod::DimTypeDescriptor>,
    /// `dimension` entry id -> declared `type` id.
    dim_to_type: BTreeMap<String, String>,
    /// Live env profile per resolved `DimId`.
    env_by_dim: BTreeMap<DimId, dim_mod::DimensionEnvProfile>,
    /// Env profile per canonical dim id (builtin-known or discovered).
    env_by_name: BTreeMap<String, dim_mod::DimensionEnvProfile>,
    /// Canonical dim id -> live `DimId` for dims this bridge registered.
    registered_dims: BTreeMap<String, DimId>,
}

impl DimensionModRuntimeBridge {
    fn new() -> Self {
        let mut bridge = Self {
            #[cfg(test)]
            portals: dim_mod::PortalRegistry::with_builtin_rules(),
            dim_types: BTreeMap::new(),
            dim_to_type: BTreeMap::new(),
            env_by_dim: BTreeMap::new(),
            env_by_name: BTreeMap::new(),
            registered_dims: BTreeMap::new(),
        };
        // Builtin reference profiles seed the coordinate-scale / arrival-band
        // and env tables so well-known dims answer correctly even before any
        // JAR scan; discovered JSON overwrites these entries on load.
        for profile in dim_mod::builtin_dimension_mod_profiles() {
            for t in profile.dimension_types {
                bridge.dim_types.insert(t.id.clone(), t);
            }
            for d in profile.dimensions {
                bridge.dim_to_type.insert(d.id.clone(), d.type_id);
            }
            for e in profile.env_profiles {
                bridge.env_by_name.insert(e.dimension_id.clone(), e);
            }
        }
        bridge
    }

    /// Register an extra portal rule (a mod manifest, a datapack, an operator
    /// config). The transition detector names rules by `rule.name`.
    #[cfg(test)]
    fn register_portal_rule(&mut self, rule: dim_mod::PortalRule) {
        self.portals.register(rule);
    }

    /// The `dimension_type` descriptor for a canonical dim key: the type its
    /// `dimension/` entry names, or a descriptor stored under the dim's own id.
    fn type_desc_for_key(&self, dim_key: &str) -> Option<dim_mod::DimTypeDescriptor> {
        self.dim_to_type
            .get(dim_key)
            .and_then(|tid| self.dim_types.get(tid))
            .or_else(|| self.dim_types.get(dim_key))
            .cloned()
    }

    /// The `dimension_type` descriptor backing a live `DimId`: discovered JSON
    /// first, then the registered `DimensionSpec` (for dims registered outside
    /// this bridge), then vanilla's three pinned answers.
    fn type_desc_for_dim(&self, dim: DimId) -> Option<dim_mod::DimTypeDescriptor> {
        let key = dim.dimension_id();
        if let Some(desc) = self.type_desc_for_key(key) {
            return Some(desc);
        }
        if let Some(spec) = worldgen::dimension_spec(dim) {
            let mut desc = dim_mod::DimTypeDescriptor::defaults(key, spec.min_y, spec.height);
            desc.coordinate_scale = spec.coordinate_scale;
            desc.has_skylight = spec.has_skylight;
            desc.has_ceiling = spec.has_ceiling;
            desc.ultrawarm = spec.ultrawarm;
            desc.natural = spec.natural;
            desc.bed_works = spec.bed_works;
            desc.respawn_anchor_works = spec.respawn_anchor_works;
            desc.ambient_light = f64::from(spec.ambient_light);
            desc.effects = spec.effects.clone();
            return Some(desc);
        }
        let desc = match dim {
            DimId::Overworld => {
                dim_mod::DimTypeDescriptor::defaults("minecraft:overworld", -64, 384)
            }
            DimId::Nether => {
                let mut t = dim_mod::DimTypeDescriptor::defaults("minecraft:the_nether", 0, 256);
                t.coordinate_scale = 8.0;
                t.has_skylight = false;
                t.has_ceiling = true;
                t.ultrawarm = true;
                t.bed_works = false;
                t.respawn_anchor_works = true;
                t.effects = "minecraft:the_nether".into();
                t
            }
            DimId::End => {
                let mut t = dim_mod::DimTypeDescriptor::defaults("minecraft:the_end", 0, 256);
                t.has_skylight = false;
                t.bed_works = false;
                t.effects = "minecraft:the_end".into();
                t
            }
            _ => return None,
        };
        Some(desc)
    }

    /// Build a Create orbital descriptor from the same live dimension type and
    /// environment profile used by portal and gravity resolution.
    fn orbital_dimension(&self, dim: DimId) -> Option<create_adapter::orbital::OrbitalDimension> {
        let desc = self.type_desc_for_dim(dim)?;
        let env = self
            .env_by_dim
            .get(&dim)
            .or_else(|| self.env_by_name.get(dim.dimension_id()))
            .cloned()
            .unwrap_or_else(|| dim_mod::DimensionEnvProfile::derive(&desc, 1.0, false));
        let atmosphere = create_adapter::aeronautics::AtmospherePhysics::from_env_profile(
            &env,
            create_adapter::aeronautics::SEA_LEVEL_AIR_DENSITY,
        );
        Some(create_adapter::orbital::OrbitalDimension::from_descriptor(
            &desc, atmosphere,
        ))
    }

    /// `dimension_type.coordinate_scale` for a live `DimId` (8.0 for the
    /// Nether, 1.0 when nothing declares otherwise).
    #[cfg(test)]
    fn coordinate_scale(&self, dim: DimId) -> f64 {
        self.type_desc_for_dim(dim)
            .map(|t| t.coordinate_scale)
            .unwrap_or(1.0)
    }

    /// Effective `generic.gravity` multiplier for `dim` (Moon 0.165, Mars
    /// 0.38, orbit 0.05; 1.0 when the dimension declares no override).
#[cfg(test)]
    fn dim_gravity_multiplier(&self, dim: DimId) -> f64 {
        self.env_by_dim
            .get(&dim)
            .or_else(|| self.env_by_name.get(dim.dimension_id()))
            .map(|env| env.gravity_multiplier)
            .unwrap_or(1.0)
    }

    /// Whether the 2-lane Underground Occlusion anti-xray lane applies in
    /// `dim` (`has_skylight && !has_ceiling`; ceilinged dimensions hide
    /// uniformly anyway, so the lane adds nothing there).
#[cfg(test)]
    fn dim_supports_underground_occlusion(&self, dim: DimId) -> bool {
        if let Some(env) = self
            .env_by_dim
            .get(&dim)
            .or_else(|| self.env_by_name.get(dim.dimension_id()))
        {
            return env.supports_underground_occlusion;
        }
        let (skylight, ceiling) = match worldgen::dimension_spec(dim) {
            Some(spec) => (spec.has_skylight, spec.has_ceiling),
            None => match dim {
                DimId::Overworld => (true, false),
                DimId::Nether => (false, true),
                DimId::End => (false, false),
                _ => return false,
            },
        };
        skylight && !ceiling
    }

    /// Scan `(path, bytes)` entries of a dimension-adding mod JAR/datapack:
    /// forwards pure data-driven dimensions into Track 2's
    /// `register_datapack_dimensions` as live `DimId`s, folds ore/chest tag
    /// members into anti-xray, installs `DimensionEnvProfile`s, and keeps the
    /// `dimension_type`/`dimension` tables for portal math. Mods carrying a
    /// custom Java `ChunkGenerator` still get env/anti-xray coverage while the
    /// dimension itself routes to the Tier 2/3 fallback.
#[cfg(test)]
    fn load_dimension_mod_entries<I, S, B>(
        &mut self,
        entries: I,
    ) -> Result<DimModLoadReport, String>
    where
        I: IntoIterator<Item = (S, B)>,
        S: AsRef<str>,
        B: AsRef<[u8]>,
    {
        let entries: Vec<(String, Vec<u8>)> = entries
            .into_iter()
            .map(|(p, b)| (p.as_ref().to_string(), b.as_ref().to_vec()))
            .collect();
        let data = dim_mod::discover_dimension_mod_entries(
            entries.iter().map(|(p, b)| (p.as_str(), b.as_slice())),
        )
        .map_err(|e| format!("dimension mod scan: {e:?}"))?;

        let mut report = DimModLoadReport {
            discovered_dims: data.dimensions.iter().map(|d| d.id.clone()).collect(),
            pure_data_driven: data.is_pure_data_driven(),
            skipped_malformed: data.skipped_malformed.clone(),
            ..DimModLoadReport::default()
        };

        // Track 2 live dims: the same raw `dimension_type`/`dimension` JSON
        // the datapack scan reads, forwarded untouched — the mod's dimensions
        // become real `DimId`s immediately.
        if data.is_dimension_mod() && data.is_pure_data_driven() {
            let files: Vec<(String, String)> = entries
                .iter()
                .filter(|(p, _)| adb_is_dimension_json(p))
                .filter_map(|(p, b)| {
                    std::str::from_utf8(b)
                        .ok()
                        .map(|s| (p.clone(), s.to_string()))
                })
                .collect();
            if !files.is_empty() {
                let sources = [worldgen::DatapackDimensionSource::Entries(files)];
                report.track2_dims_registered =
                    worldgen::register_datapack_dimensions(&sources, name_to_state)?;
            }
        }

        // Anti-xray: `#c:ores`/`#forge:ores`/`#c:chests` tag members, exactly
        // like the datapack tag walker folds them in.
        let hidden = data.anti_xray_hidden_blocks();
        report.hidden_states_added = register_hidden_block_names(hidden.iter().map(String::as_str));

        // Discovered `dimension_type`/`dimension` tables win over builtins.
        for t in &data.dimension_types {
            self.dim_types.insert(t.id.clone(), t.clone());
        }
        for d in &data.dimensions {
            self.dim_to_type.insert(d.id.clone(), d.type_id.clone());
        }

        // Environment profiles: a builtin profile's physics overrides apply
        // when its mod's dims were discovered; every other dim derives a safe
        // default from its own `dimension_type`.
        let discovered: HashSet<&str> = data.dimensions.iter().map(|d| d.id.as_str()).collect();
        for profile in dim_mod::builtin_dimension_mod_profiles() {
            if profile
                .dimensions
                .iter()
                .any(|d| discovered.contains(d.id.as_str()))
            {
                for env in profile.env_profiles {
                    self.env_by_name.insert(env.dimension_id.clone(), env);
                }
            }
        }
        for d in &data.dimensions {
            let env = self.env_by_name.get(&d.id).cloned().or_else(|| {
                self.type_desc_for_key(&d.id)
                    .map(|t| dim_mod::DimensionEnvProfile::derive(&t, 1.0, false))
            });
            if let Some(dim) = DimId::parse_dimension_id(&d.id) {
                self.registered_dims.insert(d.id.clone(), dim);
                if let Some(env) = &env {
                    self.env_by_dim.insert(dim, env.clone());
                }
            }
            if let Some(env) = env {
                self.env_by_name.insert(d.id.clone(), env);
            }
        }
        Ok(report)
    }

    /// Environment profiles of every *discovered* dimension, in canonical
    /// `registered_dims` order — the state `AER1` carries. Builtin profiles are
    /// skipped: they re-derive at boot like `dim_types` and the portal table.
    fn persistent_env_records(&self) -> Vec<dim_mod::DimensionEnvProfile> {
        self.registered_dims
            .iter()
            .filter_map(|(name, dim)| {
                self.env_by_dim
                    .get(dim)
                    .or_else(|| self.env_by_name.get(name))
                    .cloned()
            })
            .collect()
    }

    /// Reinstall `AER1` environment records: profiles whose dimension still
    /// exists relink their `DimId`/`registered_dims` entry; profiles for a dim
    /// whose JAR vanished still answer through `env_by_name` so gravity and
    /// occlusion queries keep their last-known values.
    fn restore_env_records(&mut self, records: Vec<dim_mod::DimensionEnvProfile>) {
        for env in records {
            if let Some(dim) = DimId::parse_dimension_id(&env.dimension_id) {
                self.registered_dims.insert(env.dimension_id.clone(), dim);
                self.env_by_dim.insert(dim, env.clone());
            }
            self.env_by_name.insert(env.dimension_id.clone(), env);
        }
    }

    /// Convert a validated `PortalTransition` into the `TeleportIntent` the
    /// server should execute, then grant `eid` `ac_expect_teleport` +
    /// `ac_grant_grace` for the rule's grace window so the portal hop cannot
    /// false-flag movement checks. `None` when the transition names an unknown
    /// rule, targets a different dimension than `target_dim`, or the target
    /// has no known `dimension_type`.
    #[cfg(test)]
    fn try_mod_portal_teleport(
        &self,
        eid: i32,
        source_dim: DimId,
        target_dim: DimId,
        source_pos: [f64; 3],
        trigger_result: &dim_mod::PortalTransition,
    ) -> Option<dim_mod::TeleportIntent> {
        let rule = self.portals.find(&trigger_result.rule_name)?;
        if ns_rl(&trigger_result.target_dim) != target_dim.dimension_id() {
            return None;
        }
        let target_type = self.type_desc_for_dim(target_dim)?;
        let intent = dim_mod::build_teleport_intent(
            trigger_result,
            source_pos,
            self.coordinate_scale(source_dim),
            &target_type,
            rule.teleport_grace_ticks,
        );
        ac_expect_teleport(eid);
        ac_grant_grace(
            eid,
            Duration::from_millis(50 * u64::from(intent.expect_teleport_grace_ticks)),
        );
        Some(intent)
    }
}

// ---------- shared helpers ----------

/// `data/<ns>/dimension_type/*.json` or `data/<ns>/dimension/*.json` — the raw
/// entries Track 2's `register_datapack_dimensions` consumes.
#[cfg(test)]
fn adb_is_dimension_json(path: &str) -> bool {
    path.ends_with(".json")
        && path.starts_with("data/")
        && (path.contains("/dimension_type/") || path.contains("/dimension/"))
}

/// Addon namespaces a JAR scan should try `discover_create_addon_profile` on:
/// every namespace owning blockstates, tag files, tag members, or recipe
/// types, minus the conventional shared namespaces (`c`, `forge`, ...) that
/// hold tag registries rather than block inventories, and `create` itself
/// (already in the core registry — re-deriving it would collide).
fn adb_addon_namespaces(data: &mod_data::LoadedModData) -> BTreeSet<String> {
    const SHARED: [&str; 6] = ["minecraft", "c", "forge", "neoforge", "fabric", "create"];
    let mut out = BTreeSet::new();
    let mut push_ns = |id: &str| {
        if let Some(ns) = id.split(':').next() {
            if !SHARED.contains(&ns) {
                out.insert(ns.to_string());
            }
        }
    };
    for id in data.blockstates.keys() {
        push_ns(id);
    }
    for (tag, members) in &data.tags {
        push_ns(tag);
        for member in members {
            push_ns(member.strip_prefix('#').unwrap_or(member));
        }
    }
    for recipe in &data.recipes {
        push_ns(&recipe.recipe_type);
    }
    out
}

/// Wrap `(path, bytes)` JAR entries as a complete stored (uncompressed) ZIP.
fn adb_stored_zip(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    let mut entry_count = 0u16;
    for (name, data) in entries {
        if !name.ends_with(".json")
            || !(name.starts_with("data/") || name.starts_with("assets/"))
            || name.len() > u16::MAX as usize
            || data.len() > u32::MAX as usize
        {
            continue;
        }
        let offset = out.len() as u32;
        let crc = megu_core::hash::crc32_ieee(data);
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes()); // local file header
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // method 0 = stored
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes()); // comp size
        out.extend_from_slice(&(data.len() as u32).to_le_bytes()); // uncomp size
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
        entry_count = entry_count.saturating_add(1);
    }
    let central_offset = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&entry_count.to_le_bytes());
    out.extend_from_slice(&entry_count.to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&central_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn adb_r_u64(bytes: &[u8], cursor: &mut usize) -> Option<u64> {
    let s = bytes.get(*cursor..*cursor + 8)?;
    *cursor += 8;
    Some(u64::from_be_bytes(s.try_into().ok()?))
}

fn adb_r_u32(bytes: &[u8], cursor: &mut usize) -> Option<u32> {
    let s = bytes.get(*cursor..*cursor + 4)?;
    *cursor += 4;
    Some(u32::from_be_bytes(s.try_into().ok()?))
}

// ---------- canonical SW6D v2 frame encoding ----------

const ADB_SW6D_MAGIC: [u8; 4] = *b"SW6D";
const ADB_SW6D_VERSION: u8 = 2;
const ADB_SW6D_MODE_BASELINE: u8 = 0;
const ADB_SW6D_MODE_SPAWN: u8 = 1;
const ADB_SW6D_MODE_POSE: u8 = 2;
const ADB_SW6D_MODE_DESPAWN: u8 = 3;

#[derive(Clone, Debug)]
struct AdbSw6dRecord {
    subworld_id: u64,
    dimension_id: u32,
    revision: u64,
    pos: [f64; 3],
    quat: [f32; 4],
    vel: [f32; 3],
    ang_vel: [f32; 3],
    pivot: [f32; 3],
    flags: u8,
    voxels: Vec<([i16; 3], u32)>,
}

fn adb_encode_sw6d_frame(mode: u8, records: &[AdbSw6dRecord]) -> Result<Vec<u8>, String> {
    if records.len() > 4096 || records.len() > u16::MAX as usize {
        return Err("SW6D record count exceeds limit".into());
    }
    if mode != ADB_SW6D_MODE_BASELINE && records.len() != 1 {
        return Err("SW6D delta frames carry exactly one record".into());
    }
    let allow_voxels = matches!(mode, ADB_SW6D_MODE_BASELINE | ADB_SW6D_MODE_SPAWN);
    for record in records {
        if !allow_voxels && !record.voxels.is_empty() {
            return Err("SW6D pose/despawn records cannot carry voxels".into());
        }
        if record.voxels.len() > create_adapter::aeronautics::MAX_SUBWORLD_VOXELS {
            return Err("SW6D voxel payload exceeds limit".into());
        }
        if !record.pos.iter().all(|v| v.is_finite())
            || !record.quat.iter().all(|v| v.is_finite())
            || !record.vel.iter().all(|v| v.is_finite())
            || !record.ang_vel.iter().all(|v| v.is_finite())
            || !record.pivot.iter().all(|v| v.is_finite())
        {
            return Err("SW6D record contains non-finite pose values".into());
        }
    }
    let voxel_len: usize = records.iter().map(|r| r.voxels.len() * 10).sum();
    let mut out = Vec::with_capacity(8 + records.len() * 93 + voxel_len);
    out.extend_from_slice(&ADB_SW6D_MAGIC);
    out.push(ADB_SW6D_VERSION);
    out.push(mode);
    out.extend_from_slice(&(records.len() as u16).to_be_bytes());
    for record in records {
        out.extend_from_slice(&record.subworld_id.to_be_bytes());
        out.extend_from_slice(&record.dimension_id.to_be_bytes());
        out.extend_from_slice(&record.revision.to_be_bytes());
        for value in record.pos {
            out.extend_from_slice(&value.to_be_bytes());
        }
        for value in record.quat {
            out.extend_from_slice(&value.to_be_bytes());
        }
        for value in record.vel {
            out.extend_from_slice(&value.to_be_bytes());
        }
        for value in record.ang_vel {
            out.extend_from_slice(&value.to_be_bytes());
        }
        for value in record.pivot {
            out.extend_from_slice(&value.to_be_bytes());
        }
        out.push(record.flags);
        out.extend_from_slice(&(record.voxels.len() as u32).to_be_bytes());
        for (offset, state) in &record.voxels {
            for value in offset {
                out.extend_from_slice(&value.to_be_bytes());
            }
            out.extend_from_slice(&state.to_be_bytes());
        }
    }
    Ok(out)
}

fn adb_ship_sw6d_record(
    ship: &RigidBodySubWorld,
    revision: u64,
    include_voxels: bool,
    registry: Option<&CreateBlockRegistry>,
) -> Result<AdbSw6dRecord, String> {
    let mut voxels = Vec::new();
    if include_voxels {
        for (&[x, y, z], canonical) in &ship.blocks {
            if x < i32::from(i16::MIN)
                || x > i32::from(i16::MAX)
                || y < i32::from(i16::MIN)
                || y > i32::from(i16::MAX)
                || z < i32::from(i16::MIN)
                || z > i32::from(i16::MAX)
            {
                return Err("ship block lies outside the SW6D voxel range".into());
            }
            let state = registry
                .and_then(|reg| reg.decode_canonical(canonical))
                .unwrap_or(0);
            voxels.push(([x as i16, y as i16, z as i16], state));
        }
    }
    Ok(AdbSw6dRecord {
        subworld_id: ship.id,
        dimension_id: ship.parent_dim,
        revision,
        pos: ship.pos,
        quat: ship.quat.map(|v| v as f32),
        vel: ship.vel.map(|v| v as f32),
        ang_vel: ship.omega.map(|v| v as f32),
        pivot: ship.center_of_mass.map(|v| v as f32),
        flags: 0,
        voxels,
    })
}

// ---------- global bridges + entry points ----------

/// Fast-path atomic guard so untouched vanilla servers skip acquiring the
/// subworld mutex on every tick. Any call to `aeronautics_bridge()` arms it;
/// per-tick entrypoints park it back to `false` whenever the fleet, helm
/// leases, and pending sync frames are all empty.
static SUBWORLD_BRIDGE_ACTIVE: AtomicBool = AtomicBool::new(false);

fn aeronautics_bridge_raw() -> &'static Mutex<AeronauticsRuntimeBridge> {
    static BRIDGE: OnceLock<Mutex<AeronauticsRuntimeBridge>> = OnceLock::new();
    BRIDGE.get_or_init(|| Mutex::new(AeronauticsRuntimeBridge::new()))
}

/// The process-wide 6-DOF subworld bridge.
fn aeronautics_bridge() -> &'static Mutex<AeronauticsRuntimeBridge> {
    SUBWORLD_BRIDGE_ACTIVE.store(true, Ordering::Release);
    aeronautics_bridge_raw()
}

/// The process-wide dimension-mod bridge.
fn dimension_mod_bridge() -> &'static Mutex<DimensionModRuntimeBridge> {
    static BRIDGE: OnceLock<Mutex<DimensionModRuntimeBridge>> = OnceLock::new();
    BRIDGE.get_or_init(|| Mutex::new(DimensionModRuntimeBridge::new()))
}

/// Ensure a live vanilla or custom dimension is registered with the Create
/// orbital router using its shared dimension and environment descriptors.
#[cfg(feature = "create-offload")]
fn dimension_mod_ensure_orbital_dimension(dim: DimId) -> bool {
    let descriptor = dimension_mod_bridge()
        .lock()
        .ok()
        .and_then(|bridge| bridge.orbital_dimension(dim));
    let Some(descriptor) = descriptor else {
        return false;
    };
    if let Ok(mut bridge) = aeronautics_bridge().lock() {
        bridge
            .orbital_router
            .register_dimension(dim.raw(), descriptor.clone());
    }
    mod_offload_bridge()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .offload
        .register_orbital_dimension(dim.raw(), descriptor);
    true
}

/// One step for every active subworld (`dt` seconds, 0.05 at 20 TPS): each
/// `RigidBodySubWorld` ticks its live embedded kinetic network, then every
/// attached passenger's exact world delta is granted to anti-cheat via
/// `ac_note_carried_motion`. Lock-free no-op on an empty fleet.
#[cfg(test)]
fn aeronautics_bridge_tick(dt: f64, gravity: f64, air_density: f64) {
    if !SUBWORLD_BRIDGE_ACTIVE.load(Ordering::Acquire) {
        return;
    }
    let Ok(mut bridge) = aeronautics_bridge_raw().lock() else {
        return;
    };
    if !bridge.has_work() {
        if bridge.helm_leases.is_empty() && bridge.sync_frames.is_empty() {
            SUBWORLD_BRIDGE_ACTIVE.store(false, Ordering::Release);
        }
        return;
    }
    bridge.step(dt, gravity, air_density);
}

const ADB_BE_MAGIC: &[u8; 4] = b"ABE1";
const ADB_BE_NBT: u8 = 1;
const ADB_BE_CONTAINER: u8 = 2;
const ADB_BE_FURNACE: u8 = 3;
const ADB_BE_SIGN: u8 = 4;

enum AdbCapturedBlockEntity {
    Nbt(nbt::Tag),
    Container(HashMap<i16, Stack>),
    Furnace {
        input: Stack,
        fuel: Stack,
        output: Stack,
        burn_left: i32,
        progress: i32,
        xp: f32,
    },
    Sign {
        front: SignLines,
        back: SignLines,
        meta: SignBlockMeta,
    },
}

fn adb_be_varint(b: &[u8], p: &mut usize) -> Option<i64> {
    let (value, len) = megu_core::varint::read_varlong_i64(b.get(*p..)?).ok()?;
    *p += len;
    Some(value)
}
fn adb_be_w_varint(out: &mut Vec<u8>, value: i64) {
    megu_core::varint::write_varlong_i64(value, out);
}
fn adb_be_u16(b: &[u8], p: &mut usize) -> Option<u16> {
    let bytes = b.get(*p..*p + 2)?;
    *p += 2;
    Some(u16::from_be_bytes(bytes.try_into().ok()?))
}
fn adb_be_u32(b: &[u8], p: &mut usize) -> Option<u32> {
    let bytes = b.get(*p..*p + 4)?;
    *p += 4;
    Some(u32::from_be_bytes(bytes.try_into().ok()?))
}
fn adb_be_w_str(out: &mut Vec<u8>, value: &str) {
    out.extend_from_slice(&(value.len() as u16).to_be_bytes());
    out.extend_from_slice(value.as_bytes());
}
fn adb_be_r_str(b: &[u8], p: &mut usize) -> Option<String> {
    let len = usize::from(adb_be_u16(b, p)?);
    let bytes = b.get(*p..*p + len)?;
    *p += len;
    String::from_utf8(bytes.to_vec()).ok()
}
fn adb_be_w_stack(out: &mut Vec<u8>, (item, count, comps): &Stack) {
    adb_be_w_varint(out, *item);
    out.push(*count);
    adb_be_w_varint(out, comps.len() as i64);
    for (ty, data) in comps {
        adb_be_w_varint(out, *ty);
        out.extend_from_slice(&(data.len() as u16).to_be_bytes());
        out.extend_from_slice(data);
    }
}
fn adb_be_r_stack(b: &[u8], p: &mut usize) -> Option<Stack> {
    let item = adb_be_varint(b, p)?;
    let count = *b.get(*p)?;
    *p += 1;
    let comp_count = adb_be_varint(b, p)?;
    if !(0..=4096).contains(&comp_count) {
        return None;
    }
    let mut comps = Vec::with_capacity(comp_count as usize);
    for _ in 0..comp_count {
        let ty = adb_be_varint(b, p)?;
        let len = usize::from(adb_be_u16(b, p)?);
        let data = b.get(*p..*p + len)?.to_vec();
        *p += len;
        comps.push((ty, data));
    }
    Some((item, count, comps))
}
fn adb_be_record(out: &mut Vec<u8>, kind: u8, body: &[u8]) {
    out.push(kind);
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(body);
}
fn adb_be_w_lines(out: &mut Vec<u8>, lines: &SignLines) {
    for line in lines {
        adb_be_w_str(out, line);
    }
}
fn adb_be_r_lines(b: &[u8], p: &mut usize) -> Option<SignLines> {
    Some([
        adb_be_r_str(b, p)?,
        adb_be_r_str(b, p)?,
        adb_be_r_str(b, p)?,
        adb_be_r_str(b, p)?,
    ])
}
fn adb_be_w_side(out: &mut Vec<u8>, side: &SignSideMeta) {
    adb_be_w_str(out, &side.color);
    out.push(u8::from(side.has_glowing_text));
}
fn adb_be_r_side(b: &[u8], p: &mut usize) -> Option<SignSideMeta> {
    let color = adb_be_r_str(b, p)?;
    let glow = match *b.get(*p)? {
        0 => false,
        1 => true,
        _ => return None,
    };
    *p += 1;
    Some(SignSideMeta {
        color,
        has_glowing_text: glow,
    })
}

/// Capture every independent block-entity store for one world cell into one
/// self-validating payload. Vanilla's typed NBT entities, legacy container
/// inventories, furnace progress/xp, and sign text/dye all live in separate
/// runtime registries; carrying only one of them is exactly the historical
/// lossy path this format replaces.
fn adb_capture_block_entity(dim: DimId, pos: [i32; 3]) -> Option<Vec<u8>> {
    let key = (dim, pos[0], pos[1], pos[2]);
    // Materialize unopened loot-container state before the ownership transfer;
    // otherwise the source-cell destroy hook would roll it after capture and
    // spill a copy into the world.
    unpack_block_loot_if_needed(key);
    let mut records = Vec::new();
    if let Some((_, tag)) = live_block_entity_snapshot(key) {
        let body = nbt::write_network_nbt(&tag).ok()?;
        records.push((ADB_BE_NBT, body));
    }
    if let Some(slots) = chests()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&ContainerKey::at(dim, (pos[0], pos[1], pos[2])))
        .cloned()
    {
        let mut body = Vec::new();
        let mut ordered: Vec<_> = slots.iter().collect();
        ordered.sort_by_key(|(slot, _)| **slot);
        adb_be_w_varint(&mut body, ordered.len() as i64);
        for (slot, stack) in ordered {
            body.extend_from_slice(&slot.to_be_bytes());
            adb_be_w_stack(&mut body, stack);
        }
        records.push((ADB_BE_CONTAINER, body));
    }
    if let Some(furnace) = furnaces()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
    {
        let mut body = Vec::new();
        adb_be_w_stack(&mut body, &furnace.input);
        adb_be_w_stack(&mut body, &furnace.fuel);
        adb_be_w_stack(&mut body, &furnace.output);
        body.extend_from_slice(&furnace.burn_left.to_be_bytes());
        body.extend_from_slice(&furnace.progress.to_be_bytes());
        body.extend_from_slice(&furnace.xp.to_be_bytes());
        records.push((ADB_BE_FURNACE, body));
    }
    let front = signs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(dim, pos[0], pos[1], pos[2], 0))
        .cloned();
    let back = signs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(dim, pos[0], pos[1], pos[2], 1))
        .cloned();
    let meta = sign_meta()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned()
        .unwrap_or_default();
    if front.is_some() || back.is_some() || !sign_meta_is_default(&meta) {
        let mut body = Vec::new();
        adb_be_w_lines(&mut body, &front.clone().unwrap_or_default());
        adb_be_w_lines(&mut body, &back.clone().unwrap_or_default());
        adb_be_w_side(&mut body, &meta.front);
        adb_be_w_side(&mut body, &meta.back);
        body.push(u8::from(meta.is_waxed));
        records.push((ADB_BE_SIGN, body));
    }
    if records.is_empty() {
        return None;
    }
    let mut out = ADB_BE_MAGIC.to_vec();
    adb_be_w_varint(&mut out, records.len() as i64);
    for (kind, body) in records {
        adb_be_record(&mut out, kind, &body);
    }
    Some(out)
}

fn adb_decode_block_entity(payload: &[u8]) -> Option<Vec<AdbCapturedBlockEntity>> {
    if payload.get(..4) != Some(ADB_BE_MAGIC.as_slice()) {
        return None;
    }
    let mut p = 4usize;
    let count = adb_be_varint(payload, &mut p)?;
    if !(0..=16).contains(&count) {
        return None;
    }
    let mut records = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let kind = *payload.get(p)?;
        p += 1;
        let len = adb_be_u32(payload, &mut p)? as usize;
        let body = payload.get(p..p + len)?;
        p += len;
        let mut q = 0usize;
        let record = match kind {
            ADB_BE_NBT => {
                let mut slice = body;
                let tag = nbt::read_network_nbt(&mut slice).ok()?;
                if !slice.is_empty() {
                    return None;
                }
                AdbCapturedBlockEntity::Nbt(tag)
            }
            ADB_BE_CONTAINER => {
                let slots_len = adb_be_varint(body, &mut q)?;
                if !(0..=256).contains(&slots_len) {
                    return None;
                }
                let mut slots = HashMap::new();
                for _ in 0..slots_len {
                    if q + 2 > body.len() {
                        return None;
                    }
                    let slot = i16::from_be_bytes(body[q..q + 2].try_into().ok()?);
                    q += 2;
                    if slots.insert(slot, adb_be_r_stack(body, &mut q)?).is_some() {
                        return None;
                    }
                }
                AdbCapturedBlockEntity::Container(slots)
            }
            ADB_BE_FURNACE => {
                let input = adb_be_r_stack(body, &mut q)?;
                let fuel = adb_be_r_stack(body, &mut q)?;
                let output = adb_be_r_stack(body, &mut q)?;
                let burn_left = adb_be_u32(body, &mut q)? as i32;
                let progress = adb_be_u32(body, &mut q)? as i32;
                let xp_bytes = body.get(q..q + 4)?;
                q += 4;
                AdbCapturedBlockEntity::Furnace {
                    input,
                    fuel,
                    output,
                    burn_left,
                    progress,
                    xp: f32::from_be_bytes(xp_bytes.try_into().ok()?),
                }
            }
            ADB_BE_SIGN => {
                let front = adb_be_r_lines(body, &mut q)?;
                let back = adb_be_r_lines(body, &mut q)?;
                let meta = SignBlockMeta {
                    front: adb_be_r_side(body, &mut q)?,
                    back: adb_be_r_side(body, &mut q)?,
                    is_waxed: match *body.get(q)? {
                        0 => false,
                        1 => true,
                        _ => return None,
                    },
                };
                q += 1;
                AdbCapturedBlockEntity::Sign { front, back, meta }
            }
            _ => return None,
        };
        if q != body.len() {
            return None;
        }
        records.push(record);
    }
    if p != payload.len() {
        return None;
    }
    Some(records)
}

fn adb_restore_block_entity(dim: DimId, pos: [i32; 3], payload: &[u8]) -> bool {
    let Some(records) = adb_decode_block_entity(payload) else {
        return false;
    };
    let key = (dim, pos[0], pos[1], pos[2]);
    for record in records {
        match record {
            AdbCapturedBlockEntity::Nbt(tag) => {
                if !restore_live_block_entity(key, &tag) {
                    return false;
                }
            }
            AdbCapturedBlockEntity::Container(slots) => {
                chests()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(ContainerKey::at(dim, (pos[0], pos[1], pos[2])), slots);
            }
            AdbCapturedBlockEntity::Furnace {
                input,
                fuel,
                output,
                burn_left,
                progress,
                xp,
            } => {
                // Vanilla `b(ub,jo$a)` re-derives litDuration from the fuel
                // stack on load instead of persisting it.
                let lit_duration = fuel_ticks(fuel.0);
                furnaces()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(
                        key,
                        Furnace {
                            input,
                            fuel,
                            output,
                            burn_left,
                            lit_duration,
                            cook_total: 0,
                            progress,
                            dirty: false,
                            xp,
                            recipe_cache: CachedLookup::default(),
                            fuel_cache: CachedLookup::default(),
                        },
                    );
                wake_furnace_at(dim, pos[0], pos[1], pos[2]);
            }
            AdbCapturedBlockEntity::Sign { front, back, meta } => {
                signs()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert((dim, pos[0], pos[1], pos[2], 0), front);
                signs()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert((dim, pos[0], pos[1], pos[2], 1), back);
                if sign_meta_is_default(&meta) {
                    sign_meta()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&key);
                } else {
                    sign_meta()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(key, meta);
                }
            }
        }
    }
    true
}

/// Remove every runtime block-entity record for a source cell before the
/// world edit turns it into air. Doing this first prevents the destruction
/// hooks from spilling chest/furnace contents that now belong to the ship.
fn adb_remove_block_entity_records(dim: DimId, pos: [i32; 3]) {
    let key = (dim, pos[0], pos[1], pos[2]);
    live_block_entities()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove_entry(key);
    chests()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&ContainerKey::at(dim, (pos[0], pos[1], pos[2])));
    furnaces()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&key);
    signs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(dim, pos[0], pos[1], pos[2], 0));
    signs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(dim, pos[0], pos[1], pos[2], 1));
    sign_meta()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&key);
}

/// Exact vanilla argument spelling for a live runtime state. `BReg::name_of`
/// intentionally returns only the block id, while ship assembly must preserve
/// properties such as chest facing or sign rotation bit-for-bit.
fn adb_exact_vanilla_state_arg(reg: &BReg, state: u32) -> Option<String> {
    if (state as usize) >= reg.state_count() {
        return None;
    }
    let name = reg.name_of(state);
    let properties = reg.properties_of(state)?;
    if properties.is_empty() {
        return Some(name.to_string());
    }
    let props = properties
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join(",");
    Some(format!("{name}[{props}]"))
}

/// Canonical state spelling owned by the live mod tables, the Create registry,
/// or the vanilla registry. Assembly keys ship-local cells by this exact
/// spelling rather than trusting a caller's propertyless scan label.
fn adb_exact_world_state_arg(state: u32, registry: &CreateBlockRegistry) -> Option<String> {
    #[cfg(feature = "mod-suite")]
    if let Some(canonical) = live_mod_state_canonical(state) {
        return Some(canonical);
    }
    if let Some(canonical) = registry.encode_canonical(state) {
        return Some(canonical.to_string());
    }
    adb_exact_vanilla_state_arg(breg()?, state)
}

/// Assemble a live airship from world-space block coordinates and queue its
/// complete S2C spawn snapshot. Every input block is a `(position,state_id,id)` tuple.
fn aeronautics_bridge_assemble_ship(
    dim: DimId,
    origin: [i32; 3],
    blocks: &[([i32; 3], u32, &str)],
) -> Result<u64, String> {
    if blocks.is_empty() || blocks.len() > create_adapter::aeronautics::MAX_SUBWORLD_VOXELS {
        return Err("ship assembly must contain 1..=65536 blocks".into());
    }
    let _ = dimension_mod_ensure_orbital_dimension(dim);
    let mut bridge = aeronautics_bridge()
        .lock()
        .map_err(|_| "aeronautics bridge lock poisoned".to_string())?;
    bridge.ensure_registry()?;
    let registry = bridge
        .registry
        .as_ref()
        .expect("ensure_registry just ran")
        .clone();
    let mut cells = BTreeMap::new();
    let mut assembly_cells = Vec::with_capacity(blocks.len());
    let mut voxels = Vec::with_capacity(blocks.len());
    let mut payloads = Vec::new();
    for (world, state, name) in blocks {
        if block_at_dim(dim, world[0], world[1], world[2]) != *state {
            return Err(format!("ship source cell {world:?} changed before assembly"));
        }
        let local = [
            world[0] - origin[0],
            world[1] - origin[1],
            world[2] - origin[2],
        ];
        if local
            .iter()
            .any(|v| *v < i32::from(i16::MIN) || *v > i32::from(i16::MAX))
        {
            return Err("ship block lies outside the wire coordinate range".into());
        }
        if !name.contains(':') || name.len() > 32_767 {
            return Err(format!("invalid block id: {name}"));
        }
        let canonical = adb_exact_world_state_arg(*state, &registry)
            .or_else(|| {
                let addon_state = registry.decode_canonical(name);
                let vanilla_state = state_from_arg(name);
                [addon_state, vanilla_state]
                    .into_iter()
                    .flatten()
                    .any(|resolved| resolved == *state)
                    .then(|| (*name).to_owned())
            })
            .ok_or_else(|| format!("ship source cell {world:?} has unresolved state {state}"))?;
        let input_base = name.split('[').next().unwrap_or(name);
        let canonical_base = canonical.split('[').next().unwrap_or(&canonical);
        if input_base != canonical_base {
            return Err(format!("ship block state {state} does not resolve as {name}"));
        }
        if name.contains('[') {
            let addon_state = registry.decode_canonical(name);
            let vanilla_state = state_from_arg(name);
            if ![addon_state, vanilla_state]
                .into_iter()
                .flatten()
                .any(|resolved| resolved == *state)
            {
                return Err(format!("ship block state {state} does not resolve as {name}"));
            }
        }
        if cells.insert(local, canonical.clone()).is_some() {
            return Err("duplicate ship block position".into());
        }
        let payload = adb_capture_block_entity(dim, *world);
        if let Some(payload) = &payload {
            payloads.push((*world, *state, payload.clone()));
        }
        assembly_cells.push(ShipAssemblyCell {
            pos: *world,
            state_id: *state,
            block_id: canonical,
            block_entity: payload,
        });
        voxels.push(([local[0] as i16, local[1] as i16, local[2] as i16], *state));
    }
    let id = bridge.next_subworld_id.max(1);
    bridge.assemble_ship_atomic(id, dim.raw(), origin, &assembly_cells, None, DEFAULT_BLOCK_MASS)?;
    let Some(sub) = bridge.airships.get(&id) else {
        return Err("assembled ship was not registered".into());
    };
    let ship_pos = sub.pos;
    let ship_quat = sub.quat;
    let ship_pivot = sub.center_of_mass;
    let frame = adb_encode_sw6d_frame(
        ADB_SW6D_MODE_SPAWN,
        &[AdbSw6dRecord {
            subworld_id: id,
            dimension_id: dim.raw(),
            revision: 0,
            pos: ship_pos,
            quat: ship_quat.map(|v| v as f32),
            vel: [0.0; 3],
            ang_vel: [0.0; 3],
            pivot: ship_pivot.map(|v| v as f32),
            flags: 0,
            voxels,
        }],
    )?;

    // Source cells are cleared only after validation, connectivity assembly,
    // pose initialization, block-entity capture, and spawn-frame encoding all
    // succeeded. Remove their runtime entity records first so the block-write
    // destruction hooks cannot spill cargo that the ship now owns. A failed
    // source write rolls back both world blocks and entity records and drops
    // the uncommitted ship registration.
    let mut cleared: Vec<([i32; 3], u32)> = Vec::with_capacity(blocks.len());
    for (world, state, _) in blocks {
        adb_remove_block_entity_records(dim, *world);
        if !set_block_if_dim(dim, world[0], world[1], world[2], 0, Some(*state)) {
            for (old_world, old_state) in cleared.iter().rev() {
                let _ = set_block_if_dim(dim, old_world[0], old_world[1], old_world[2], *old_state, Some(0));
            }
            for (old_world, _, payload) in &payloads {
                let _ = adb_restore_block_entity(dim, *old_world, payload);
            }
            bridge.airships.remove(&id);
            bridge.passengers.retain(|_, (ship, _)| *ship != id);
            bridge.helm_leases.retain(|_, lease| lease.ship_id != id);
            bridge.revisions.remove(&id);
            bridge.assembly_revisions.remove(&id);
            bridge.committed_poses.remove(&id);
            bridge.ship_block_entities.remove(&id);
            return Err(format!("ship source cell {world:?} could not be cleared"));
        }
        cleared.push((*world, *state));
    }
    bridge.sync_frames.push((dim.raw(), frame));
    Ok(id)
}

/// Apply a player helm packet to the addressed live ship. Player identity is
/// authoritative: only an unexpired seated lease in the ship's current
/// dimension and assembly revision may actuate the helm, and destructive
/// disassembly requires its separate permission bit.
fn aeronautics_bridge_apply_helm_input(
    player_eid: u32,
    input: &SubWorldHelmInput,
) -> Result<(), String> {
    input.encode()?;
    let mut bridge = aeronautics_bridge()
        .lock()
        .map_err(|_| "aeronautics bridge lock poisoned".to_string())?;
    bridge.validate_helm_input(player_eid, input)?;
    if input.disassemble {
        let dim_raw = bridge
            .airships
            .get(&input.subworld_id)
            .map(|ship| ship.parent_dim)
            .ok_or_else(|| "unknown subworld".to_string())?;
        let plan = bridge.disassemble_ship_atomic(input.subworld_id, |pos, _| {
            pos[1] >= MIN_Y
                && pos[1] < MIN_Y + 384
                && block_at_dim(DimId::from_raw(dim_raw), pos[0], pos[1], pos[2]) == 0
        })?;
        // Keep the bridge locked across the write/commit transaction. That is
        // what closes the race where a second command or fleet reload removes
        // the ship after preflight but before commit and leaves duplicated
        // world cells. The world-write hooks below do not call back into the
        // aeronautics bridge.
        // Every write and every entity restore must succeed before ship
        // ownership is committed away. Failure rolls back only the partially
        // landed world writes; the ship itself remains fully intact because
        // `commit_ship_disassembly` has not run.
        let mut applied: Vec<&ShipDisassemblyWrite> = Vec::with_capacity(plan.writes.len());
        for write in &plan.writes {
            let edit = create_adapter::contraption_adapter::WorldBlockEdit {
                pos: create_adapter::factory::DimBlockPos::new(
                    plan.dim_id as i32,
                    write.pos[0],
                    write.pos[1],
                    write.pos[2],
                ),
                state_id: Some(write.state_id),
            };
            let write_ok = mob_commit_world_block_edit(&edit);
            let entity_ok = write_ok
                && write
                    .block_entity
                    .as_ref()
                    .is_none_or(|payload| adb_restore_block_entity(DimId::from_raw(plan.dim_id), write.pos, payload));
            if !entity_ok {
                for done in applied.iter().rev() {
                    adb_remove_block_entity_records(DimId::from_raw(plan.dim_id), done.pos);
                    let _ = set_block_if_dim(
                        DimId::from_raw(plan.dim_id),
                        done.pos[0],
                        done.pos[1],
                        done.pos[2],
                        0,
                        Some(done.state_id),
                    );
                }
                if write_ok {
                    adb_remove_block_entity_records(DimId::from_raw(plan.dim_id), write.pos);
                    let _ = set_block_if_dim(
                        DimId::from_raw(plan.dim_id),
                        write.pos[0],
                        write.pos[1],
                        write.pos[2],
                        0,
                        Some(write.state_id),
                    );
                }
                return Err(format!("disassembly write at {:?} failed", write.pos));
            }
            applied.push(write);
        }
        bridge.commit_ship_disassembly(plan)?;
        return Ok(());
    }
    let mut governed = *input;
    let sub = bridge
        .airships
        .get_mut(&input.subworld_id)
        .ok_or_else(|| "unknown subworld".to_string())?;
    // Authority follows installed hardware: no propeller mount means no
    // throttle actuator, and no control/helm/rudder mount means no torque.
    if sub.propellers.is_empty() {
        governed.throttle = 0.0;
    }
    if sub.rudders.is_empty() {
        governed.pitch = 0.0;
        governed.yaw = 0.0;
        governed.roll = 0.0;
    }
    sub.apply_helm_input(&governed)
}

/// Grant or refresh an authoritative helm seat. Returns the lease revision
/// and expiry tick for callers that surface seat state to clients.
#[cfg(test)]
fn aeronautics_bridge_assign_helm_seat(
    player_eid: u32,
    ship_id: u64,
    ttl_ticks: u64,
) -> Result<(u32, u64), String> {
    let mut bridge = aeronautics_bridge()
        .lock()
        .map_err(|_| "aeronautics bridge lock poisoned".to_string())?;
    bridge
        .assign_helm_seat(player_eid, ship_id, ttl_ticks)
        .map(|lease| (lease.revision, lease.expires_tick))
}

/// Permit one seated player to execute ship disassembly.
#[cfg(test)]
fn aeronautics_bridge_permit_ship_disassembly(player_eid: u32, ship_id: u64) -> bool {
    aeronautics_bridge()
        .lock()
        .map(|mut bridge| {
            if bridge.helm_leases.contains_key(&player_eid) {
                bridge.permit_ship_disassembly(player_eid, ship_id);
                true
            } else {
                false
            }
        })
        .unwrap_or(false)
}

/// Absolute-server-tick entry point ready for `main.rs` tick wiring.
fn aeronautics_tick_once_for_server(server_tick: u64) {
    if !SUBWORLD_BRIDGE_ACTIVE.load(Ordering::Acquire) {
        return;
    }
    if let Ok(mut bridge) = aeronautics_bridge_raw().lock() {
        bridge.tick_once_for_server(server_tick);
        if !bridge.has_work() && bridge.helm_leases.is_empty() && bridge.sync_frames.is_empty() {
            SUBWORLD_BRIDGE_ACTIVE.store(false, Ordering::Release);
        }
    }
}

/// Advance active subworlds and return queued `(dimension, encoded frame)` S2C updates.
fn aeronautics_bridge_step_and_drain_sync_frames(dt_secs: f32) -> Vec<(DimId, Vec<u8>)> {
    if !dt_secs.is_finite() || dt_secs <= 0.0 || !SUBWORLD_BRIDGE_ACTIVE.load(Ordering::Acquire) {
        return Vec::new();
    }
    let Ok(mut bridge) = aeronautics_bridge_raw().lock() else {
        return Vec::new();
    };
    if bridge.has_work() {
        bridge.step(f64::from(dt_secs), 9.81, SEA_LEVEL_AIR_DENSITY);
    }
    let drained: Vec<(DimId, Vec<u8>)> = std::mem::take(&mut bridge.sync_frames)
        .into_iter()
        .map(|(dim, bytes)| (DimId::from_raw(dim), bytes))
        .collect();
    if !bridge.has_work() && bridge.helm_leases.is_empty() {
        SUBWORLD_BRIDGE_ACTIVE.store(false, Ordering::Release);
    }
    drained
}

/// Register (or replace) one portal gate the airship fleet crosses against.
///
/// This is the seam the portal/gate registry calls once per aperture it
/// discovers: `link`'s dimension ids are this bridge's dimension slots
/// (`DimId::raw()`), matching `RigidBodySubWorld::parent_dim`. The gate is
/// validated by the kernel before it is accepted — a broken aperture is an
/// error for the caller to log, never a silently degraded gate.
#[cfg(feature = "mod-suite")]
pub fn aeronautics_bridge_upsert_portal_gate(link: PortalGateLink) -> Result<(), String> {
    aeronautics_bridge()
        .lock()
        .map_err(|_| "aeronautics bridge lock poisoned".to_string())?
        .upsert_portal_gate(link)
        .map_err(|error| format!("aeronautics portal gate rejected: {error}"))
}

/// Drop one portal gate, and any straddle it produced; `true` when it was live.
#[cfg(feature = "mod-suite")]
pub fn aeronautics_bridge_remove_portal_gate(gate_id: u64) -> bool {
    aeronautics_bridge()
        .lock()
        .is_ok_and(|mut bridge| bridge.remove_portal_gate(gate_id))
}

/// The live gate table the fleet crosses against, encoded for the client GPU
/// layer (`PLK1`), or `None` while no gate exists.
#[cfg(feature = "mod-suite")]
pub fn aeronautics_bridge_portal_links_encoded() -> Option<Vec<u8>> {
    let bridge = aeronautics_bridge().lock().ok()?;
    (!bridge.portal_links().is_empty()).then(|| bridge.portal_links().encode())
}

/// The straddle record for `ship_id`: both halves' clips plus the mapped pose,
/// for the sync layer to render one hull split across two dimensions.
#[cfg(feature = "mod-suite")]
pub fn aeronautics_bridge_portal_straddle(ship_id: u64) -> Option<AirshipPortalStraddle> {
    let bridge = aeronautics_bridge().lock().ok()?;
    bridge.straddling_ship(ship_id).copied()
}

/// Take the rider camera crossings the last portal pass produced. The caller
/// commits each one as `MSP1 CommitTransfer` + the mount re-attachment for
/// `transfer.ship_id` in the same atomic step; nothing here unmounts a rider.
#[cfg(feature = "mod-suite")]
pub fn aeronautics_bridge_drain_portal_transfers() -> Vec<AirshipPassengerPortalTransfer> {
    aeronautics_bridge()
        .lock()
        .map(|mut bridge| bridge.drain_passenger_portal_transfers())
        .unwrap_or_default()
}

fn aeronautics_bridge_ship_summaries() -> Vec<(u64, DimId, [f64; 3], [f64; 3])> {
    aeronautics_bridge()
        .lock()
        .map(|bridge| {
            bridge
                .airships
                .values()
                .map(|ship| {
                    (
                        ship.id,
                        DimId::from_raw(ship.parent_dim),
                        ship.pos,
                        ship.vel,
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Save v2 bytes for the whole airship fleet (`AERO` v1 snapshots inside the
/// deterministic `MSAE` wrapper).
fn aeronautics_bridge_save_bytes() -> Vec<u8> {
    aeronautics_bridge()
        .lock()
        .map(|b| b.save_bytes())
        .unwrap_or_default()
}

/// Restore `aeronautics_bridge_save_bytes`; `false` on lock failure or a
/// corrupt buffer (the existing fleet is left untouched either way).
fn aeronautics_bridge_load_bytes(bytes: &[u8]) -> bool {
    aeronautics_bridge()
        .lock()
        .map(|mut b| b.load_bytes(bytes).is_ok())
        .unwrap_or(false)
}

/// Whether the aeronautics + dimension-mod bridges hold state Save v2 must
/// persist: a live airship, or at least one discovered (non-builtin) dimension
/// environment. Both empty means zero `AER1` bytes — vanilla saves untouched.
fn aeronautics_bridge_has_state() -> bool {
    let ships = aeronautics_bridge()
        .lock()
        .map(|b| !b.airships.is_empty())
        .unwrap_or(false);
    ships
        || dimension_mod_bridge()
            .lock()
            .map(|b| !b.registered_dims.is_empty())
            .unwrap_or(false)
}

/// Inner body of the `AER1` trailer: the `MSAE` fleet blob plus the
/// environment profiles of every discovered dimension. Dimension/type/portal
/// registrations re-derive from the dimension JARs at boot; what a restart
/// cannot re-derive — the live fleet and the discovered env overrides — is
/// what rides the trailer.
fn aeronautics_state_save_bytes() -> Vec<u8> {
    let msae = aeronautics_bridge_save_bytes();
    let records = dimension_mod_bridge()
        .lock()
        .map(|b| b.persistent_env_records())
        .unwrap_or_default();
    let mut out = Vec::with_capacity(msae.len() + 8 + records.len() * 96);
    mod_wire::write_varint(&mut out, msae.len() as u32);
    out.extend_from_slice(&msae);
    mod_wire::write_varint(&mut out, records.len() as u32);
    for env in &records {
        mod_wire::write_mc_string(&mut out, &env.dimension_id);
        out.extend_from_slice(&env.gravity_multiplier.to_be_bytes());
        out.push(env.requires_oxygen as u8);
        out.push(env.has_skylight as u8);
        out.push(env.has_ceiling as u8);
        out.push(env.supports_underground_occlusion as u8);
        mod_wire::write_mc_string(&mut out, &env.sky_effects);
    }
    out
}

/// Restore `aeronautics_state_save_bytes`; `false` on a corrupt buffer or a
/// lock failure — the fleet and env tables are left untouched either way.
fn aeronautics_state_load_bytes(bytes: &[u8]) -> bool {
    /// Bound on the embedded `MSAE` blob and the env-record count — real
    /// trailers are nowhere near either.
    const AER1_MAX_MSAE: usize = 1 << 26;
    const AER1_MAX_DIMS: usize = 4_096;
    let mut cursor = 0usize;
    let Some(msae_len) = mod_wire::read_varint(bytes, &mut cursor)
        .and_then(|n| usize::try_from(n).ok())
        .filter(|&n| n <= AER1_MAX_MSAE)
    else {
        return false;
    };
    let Some(msae) = bytes.get(cursor..cursor + msae_len) else {
        return false;
    };
    cursor += msae_len;
    let Some(env_count) = mod_wire::read_varint(bytes, &mut cursor)
        .and_then(|n| usize::try_from(n).ok())
        .filter(|&n| n <= AER1_MAX_DIMS)
    else {
        return false;
    };
    let mut records = Vec::with_capacity(env_count);
    for _ in 0..env_count {
        let Some(dimension_id) =
            mod_wire::read_mc_string(bytes, &mut cursor, mod_wire::MAX_REGISTRY_DATA_NAME_LEN)
        else {
            return false;
        };
        let Some(gravity_raw) = bytes.get(cursor..cursor + 8) else {
            return false;
        };
        cursor += 8;
        let gravity_multiplier = f64::from_be_bytes(gravity_raw.try_into().unwrap_or_default());
        if !gravity_multiplier.is_finite() {
            return false;
        }
        let Some(&[requires_oxygen, has_skylight, has_ceiling, occlusion]) =
            bytes.get(cursor..cursor + 4)
        else {
            return false;
        };
        cursor += 4;
        let Some(sky_effects) =
            mod_wire::read_mc_string(bytes, &mut cursor, mod_wire::MAX_REGISTRY_DATA_NAME_LEN)
        else {
            return false;
        };
        records.push(dim_mod::DimensionEnvProfile {
            dimension_id,
            gravity_multiplier,
            requires_oxygen: requires_oxygen != 0,
            has_skylight: has_skylight != 0,
            has_ceiling: has_ceiling != 0,
            supports_underground_occlusion: occlusion != 0,
            sky_effects,
        });
    }
    if cursor != bytes.len() {
        return false;
    }
    if !aeronautics_bridge_load_bytes(msae) {
        return false;
    }
    dimension_mod_bridge()
        .lock()
        .map(|mut b| b.restore_env_records(records))
        .is_ok()
}

/// Forward an external/JVM dirty-node graph batch into the live offload
/// bridge. This is the production-facing counterpart of
/// `live_ingest_external_graph_deltas`, exposed here so the aeronautics bridge
/// owns the create-offload runtime integration surface.
pub fn aeronautics_bridge_ingest_external_graph_deltas(
    deltas: &[create_adapter::offload_bridge::ExternalGraphDelta],
) -> Result<
    create_adapter::offload_bridge::BridgeSyncReport,
    create_adapter::offload_bridge::BridgeError,
> {
    live_ingest_external_graph_deltas(deltas)
}

/// Discover an arbitrary Create addon JAR's profiles and forward its `#c:ores`
/// /`#c:chests` hidden blocks into anti-xray. Returns the number of state ids
/// newly hidden.
fn aeronautics_bridge_discover_addon_jar<I, S, B>(entries: I) -> Result<usize, String>
where
    I: IntoIterator<Item = (S, B)>,
    S: AsRef<str>,
    B: AsRef<[u8]>,
{
    aeronautics_bridge()
        .lock()
        .map_err(|_| "aeronautics bridge lock poisoned".to_string())
        .and_then(|mut b| b.discover_addon_jar(entries))
}

/// Scan a dimension-adding mod's `(path, bytes)` entries: live Track 2
/// `DimId`s for pure data-driven dims, anti-xray hidden blocks, and per-dim
/// `DimensionEnvProfile`s.
#[cfg(test)]
fn dimension_mod_load_entries<I, S, B>(entries: I) -> Result<DimModLoadReport, String>
where
    I: IntoIterator<Item = (S, B)>,
    S: AsRef<str>,
    B: AsRef<[u8]>,
{
    let report = dimension_mod_bridge()
        .lock()
        .map_err(|_| "dimension mod bridge lock poisoned".to_string())
        .and_then(|mut b| b.load_dimension_mod_entries(entries))?;
    #[cfg(feature = "create-offload")]
    for dim in DimId::all_registered()
        .into_iter()
        .filter(|dim| !dim.is_vanilla())
    {
        let _ = dimension_mod_ensure_orbital_dimension(dim);
    }
    Ok(report)
}

/// `generic.gravity` multiplier for `dim` (1.0 when nothing overrides it).
#[cfg(test)]
fn dim_gravity_multiplier(dim: DimId) -> f64 {
    dimension_mod_bridge()
        .lock()
        .map(|b| b.dim_gravity_multiplier(dim))
        .unwrap_or(1.0)
}

/// Whether the 2-lane Underground Occlusion anti-xray lane applies in `dim`.
#[cfg(test)]
fn dim_supports_underground_occlusion(dim: DimId) -> bool {
    dimension_mod_bridge()
        .lock()
        .map(|b| b.dim_supports_underground_occlusion(dim))
        .unwrap_or(false)
}

#[cfg(all(test, feature = "create-offload"))]
mod aeronautics_and_dim_bridge_tests {
    use super::*;
    use create_adapter::aeronautics::{
        SubWorldSyncFrame, SubWorldSyncKind, DEFAULT_BLOCK_MASS, SEA_LEVEL_AIR_DENSITY,
    };
    use create_adapter::factory::DimBlockPos;
    use create_adapter::orbital::{OrbitalTransitionRule, OrbitalTrigger};

    fn adb_lock() -> std::sync::MutexGuard<'static, AeronauticsRuntimeBridge> {
        aeronautics_bridge()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    fn dim_lock() -> std::sync::MutexGuard<'static, DimensionModRuntimeBridge> {
        dimension_mod_bridge()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn empty_fleet_with_stale_passenger_is_zero_work() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        *adb_lock() = AeronauticsRuntimeBridge::new();
        adb_lock().passengers.insert(77, (999, [0.0; 3]));
        aeronautics_bridge_tick(0.05, 9.81, SEA_LEVEL_AIR_DENSITY);
        assert_eq!(
            adb_lock().ticks_stepped,
            0,
            "a passenger whose ship no longer exists must not keep the fleet awake"
        );
    }

    /// Synthetic `Client` (same fixture style as `mod_offload_bridge`'s tests)
    /// — a loopback socket, survival game mode, and an unregistered dimension
    /// slot so `block_at_dim`/`ac_server_supported` read cheap all-air terrain.
    fn mk_client(name: &str, eid: i32, dim: DimId, pos: (f64, f64, f64)) -> Arc<Client> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stream = TcpStream::connect(addr).unwrap();
        let _accepted = listener.accept().unwrap();
        Arc::new(Client {
            eid,
            uuid: [7u8; 16],
            name: name.to_string(),
            pos: Mutex::new((pos.0, pos.1, pos.2, 0.0, 0.0, true)),
            teleport: Mutex::new(Default::default()),
            hp: Mutex::new(20.0),
            sock: Mutex::new(stream),
            inv: Mutex::new(HashMap::new()),
            cursor: Mutex::new((0, 0, Vec::new())),
            drag: Mutex::new((-1, Vec::new())),
            open_chest: Mutex::new(None),
            chest_sync: Mutex::new(None),
            open_furnace: Mutex::new(None),
            craft: Mutex::new(HashMap::new()),
            craft9: Mutex::new(HashMap::new()),
            open_table: Mutex::new(false),
            bow_draw: Mutex::new(None),
            dig: Mutex::new(None),
            eat_start: Mutex::new(None),
            blocking: Mutex::new(false),
            sprinting: Mutex::new(false),
            sneaking: Mutex::new(false),
            last_melee: Mutex::new(Instant::now() - Duration::from_secs(10)),
            fall_fly: Mutex::new(false),
            invulnerable: Mutex::new(0),
            spawn_invulnerable: AtomicI32::new(0),
            last_hurt: Mutex::new(0.0),
            shield_cd: Mutex::new(Instant::now() - Duration::from_secs(10)),
            absorb: Mutex::new(0.0),
            lod_v1_enabled: AtomicBool::new(false),
            underground_revealed: AtomicBool::new(false),
            sleeping: Mutex::new(None),
            inv_state_id: AtomicI32::new(0),
            generic_kill_pending: AtomicBool::new(false),
            use_on_resend: Mutex::new(None),
            chunk_warm: Mutex::new(HashMap::new()),
            pearl_cd: Mutex::new(Instant::now() - Duration::from_secs(10)),
            xp: Mutex::new(0),
            skin: Mutex::new(None),
            seen: Mutex::new(EntityIntSet::default()),
            chunks: Mutex::new(HashSet::new()),
            chunk_ack: Mutex::new(ChunkFeedback::new(1)),
            gen_sources: Mutex::new(GenSources::default()),
            gm: Mutex::new(0),
            fall_from: Mutex::new(pos.1),
            food: Mutex::new(20),
            air: Mutex::new(server_ticks(AIR_SUPPLY_GT) as i32),
            armor_pts: Mutex::new(0),
            sat: Mutex::new(5.0),
            walk_acc: Mutex::new(0.0),
            lastp: Mutex::new(pos),
            spawn_pt: Mutex::new(None),
            dim: Mutex::new(dim),
            spawn_dim: Mutex::new(dim),
            view: Mutex::new(2),
            in_portal: Mutex::new(false),
            portal_at: Mutex::new(None),
            held: Mutex::new(0),
            effs: Mutex::new(Vec::new()),
        })
    }

    fn canonical(reg: &CreateBlockRegistry, id: &str) -> String {
        reg.encode_canonical(reg.default_state(id).unwrap())
            .unwrap()
            .to_string()
    }

    fn canonical_with(reg: &CreateBlockRegistry, id: &str, prop: &str, val: &str) -> String {
        let st = reg
            .with_property(reg.default_state(id).unwrap(), prop, val)
            .unwrap();
        reg.encode_canonical(st).unwrap().to_string()
    }

    fn test_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in entries {
            let offset = out.len() as u32;
            let crc = megu_core::hash::crc32_ieee(data);
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(data);

            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        let central_offset = out.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(central.len() as u32).to_le_bytes());
        out.extend_from_slice(&central_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    /// The proven flying-ship fixture: `propeller_engine[axis=x]` drives
    /// `create:shaft[axis=x]` into `propeller_bearing[facing=east]` (a live
    /// 64-RPM kinetic chain pushing +X), under a single balloon envelope.
    fn powered_airship_cells(reg: &CreateBlockRegistry) -> BTreeMap<[i32; 3], String> {
        let mut cells = BTreeMap::new();
        cells.insert(
            [0, 0, 0],
            canonical_with(reg, "createaeronautics:propeller_engine", "axis", "x"),
        );
        cells.insert([1, 0, 0], canonical_with(reg, "create:shaft", "axis", "x"));
        cells.insert(
            [2, 0, 0],
            canonical_with(reg, "createaeronautics:propeller_bearing", "facing", "east"),
        );
        cells.insert(
            [0, 1, 0],
            canonical(reg, "createaeronautics:balloon_envelope"),
        );
        cells
    }

    #[test]
    fn flying_airship_pilot_carry_passes_anticheat_move_and_fall_checks() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        *adb_lock() = AeronauticsRuntimeBridge::new();
        let dim = DimId::from_raw(9);
        let pilot_eid = 988_001;
        let hack_eid = 988_002;
        let pilot = mk_client("adb_pilot", pilot_eid, dim, (0.5, 80.0, 0.5));
        let hack = mk_client("adb_speed_hacker", hack_eid, dim, (0.5, 80.0, 200.5));
        for c in [&pilot, &hack] {
            ac_test_set_player_preset(&c.name, AcPreset::Standard);
        }

        // Assemble a real 6-DOF airship with a live kinetic propeller network
        // and attach the pilot at a local offset above the deck.
        {
            let mut b = adb_lock();
            let cells = {
                b.ensure_registry().unwrap();
                powered_airship_cells(b.registry.as_ref().unwrap())
            };
            b.assemble_airship(
                1,
                dim.raw(),
                cells,
                Some("createaeronautics"),
                DEFAULT_BLOCK_MASS,
            )
            .unwrap();
            let ship = b.airships.get_mut(&1).unwrap();
            assert_eq!(ship.propellers.len(), 2, "engine + bearing both thrust");
            ship.pos = [0.0, 100.0, 0.0];
            assert!(b.attach_passenger(pilot_eid, 1, [0.0, 1.5, 0.0]));
        }

        // Baseline small legal moves: installs the per-eid anti-cheat entries
        // the carry grants then land in.
        for c in [&pilot, &hack] {
            let v = ac_check_move(c, (0.5, 80.0, 0.5), (0.6, 80.0, 0.5), false);
            assert!(matches!(v, AcMoveVerdict::Accept { .. }));
        }

        // 40 sustained flown ticks: the live propeller network spins up to
        // 64 RPM, the ship accelerates far beyond vanilla's ~0.56 blocks/tick
        // sprint-jump allowance and sinks slightly (one balloon < hull mass) —
        // every carried move, up AND down, must accept with the on-ground
        // claim intact and zero Movement/NoFall flags.
        let mut pos = (0.5, 80.0, 0.5);
        let mut saw_overspeed = false;
        let mut saw_descent = false;
        for _ in 0..40 {
            aeronautics_bridge_tick(0.05, 9.81, SEA_LEVEL_AIR_DENSITY);
            let delta = adb_lock()
                .passenger_delta(pilot_eid, 0.05)
                .expect("pilot is attached");
            if delta[0].hypot(delta[2]) > 0.6 || delta[1] > 0.6 {
                saw_overspeed = true;
            }
            if delta[1] < -0.05 {
                saw_descent = true;
            }
            let to = (pos.0 + delta[0], pos.1 + delta[1], pos.2 + delta[2]);
            let v = ac_check_move(&pilot, pos, to, true);
            assert!(
                matches!(v, AcMoveVerdict::Accept { ground: true }),
                "carried airship move must accept with ground intact, got {v:?} delta {delta:?}"
            );
            pos = to;
        }
        assert!(
            saw_overspeed,
            "ship must exceed vanilla move allowance to prove the carry path"
        );
        assert!(
            saw_descent,
            "one balloon must not lift the hull — descent exercises the NoFall leg"
        );
        assert_eq!(ac_flag_count(pilot_eid, AcCheckId::Movement), 0);
        assert_eq!(ac_flag_count(pilot_eid, AcCheckId::NoFall), 0);
        // The embedded factory is still live: the propeller node solves at the
        // engine's 64 RPM after 40 ticks.
        {
            let b = adb_lock();
            let ship = b.airships.get(&1).unwrap();
            let sol = ship
                .factory()
                .kinetic_solution(DimBlockPos::new(dim.raw() as i32, 2, 0, 0))
                .unwrap();
            assert!((sol.speed - 64.0).abs() < 1e-9, "propeller RPM: {sol:?}");
        }

        // The same sustained speed without a carry grant still trips the check.
        let mut flagged = false;
        let mut hx = 0.5;
        for _ in 0..8 {
            let to = hx + 8.0;
            if matches!(
                ac_check_move(&hack, (hx, 80.0, 200.5), (to, 80.0, 200.5), false),
                AcMoveVerdict::Setback
            ) {
                flagged = true;
            }
            hx = to;
        }
        assert!(flagged, "uncarried speed hack must rubber-band");
        assert!(ac_flag_count(hack_eid, AcCheckId::Movement) > 0);
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn dimension_mod_jar_auto_registers_live_track2_dim_and_portal_teleport_passes_anticheat() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        *dim_lock() = DimensionModRuntimeBridge::new();
        ac_test_set_anti_xray(Some(true));

        // A synthetic data-driven dimension mod: one fully custom dimension
        // (coordinate_scale 4.0 to exercise portal scaling), plus the builtin-
        // profile dims for Ad Astra's Moon and the Undergarden, and a shared
        // `#c:ores` tag declaring a mod ore plus a vanilla block the hidden
        // set does not already cover.
        let entries: Vec<(String, Vec<u8>)> = vec![
            (
                "data/testdim/dimension_type/crystal_caves.json".to_string(),
                br#"{"min_y":-64,"height":384,"coordinate_scale":4.0,"has_skylight":true,"has_ceiling":false,"natural":true,"effects":"minecraft:overworld"}"#.to_vec(),
            ),
            (
                "data/testdim/dimension/crystal_caves.json".to_string(),
                br#"{"type":"testdim:crystal_caves","generator":{"type":"minecraft:noise","settings":"minecraft:overworld"}}"#.to_vec(),
            ),
            (
                "data/ad_astra/dimension_type/moon.json".to_string(),
                br#"{"min_y":-64,"height":384,"has_skylight":true,"has_ceiling":false,"bed_works":false,"respawn_anchor_works":false,"effects":"minecraft:the_end"}"#.to_vec(),
            ),
            (
                "data/ad_astra/dimension/moon.json".to_string(),
                br#"{"type":"ad_astra:moon","generator":{"type":"minecraft:noise","settings":"minecraft:overworld"}}"#.to_vec(),
            ),
            (
                "data/undergarden/dimension_type/undergarden.json".to_string(),
                br#"{"min_y":0,"height":256,"has_skylight":false,"has_ceiling":true,"bed_works":false,"respawn_anchor_works":true,"ambient_light":0.1,"effects":"minecraft:the_nether"}"#.to_vec(),
            ),
            (
                "data/undergarden/dimension/undergarden.json".to_string(),
                br#"{"type":"undergarden:undergarden","generator":{"type":"minecraft:noise","settings":"minecraft:overworld"}}"#.to_vec(),
            ),
            (
                "data/c/tags/block/ores.json".to_string(),
                br#"{"values":["testdim:crystal_ore","minecraft:calcite"]}"#.to_vec(),
            ),
        ];

        let report = dimension_mod_load_entries(entries).unwrap();
        assert!(report.pure_data_driven);
        assert_eq!(report.track2_dims_registered, 3);
        assert!(report.skipped_malformed.is_empty());
        assert!(report
            .discovered_dims
            .iter()
            .any(|d| d == "testdim:crystal_caves"));

        // The mod's dimensions are live Track 2 `DimId`s now.
        let crystal = DimId::parse_dimension_id("testdim:crystal_caves")
            .expect("testdim:crystal_caves registered");
        let moon = DimId::parse_dimension_id("ad_astra:moon").expect("ad_astra:moon registered");
        let undergarden =
            DimId::parse_dimension_id("undergarden:undergarden").expect("undergarden registered");
        for dim in [crystal, moon, undergarden] {
            assert!(
                dim.raw() >= 3,
                "custom dim must own a dynamic slot: {dim:?}"
            );
        }
        assert_eq!(crystal.dimension_id(), "testdim:crystal_caves");

        let orbital = dim_lock()
            .orbital_dimension(crystal)
            .expect("custom dimension derives a Create orbital descriptor");
        assert_eq!(orbital.id, "testdim:crystal_caves");
        assert_eq!((orbital.min_y, orbital.height), (-64, 384));
        assert_eq!(orbital.coordinate_scale, 4.0);
        assert_eq!(orbital.atmosphere.gravity_scale, 1.0);
        // The same descriptor also lands on the subworld bridge's own router —
        // the one `AeronauticsRuntimeBridge::step` resolves atmosphere and
        // dimension transitions through — so a custom dimension flies under
        // its declared physics instead of the per-step Overworld fallback.
        assert_eq!(
            adb_lock()
                .orbital_router
                .dimension(crystal.raw())
                .map(|descriptor| descriptor.id.as_str()),
            Some("testdim:crystal_caves")
        );
        {
            // The bridge guard is scoped to its own assertion so the dimension
            // bridge locked below is never held at the same time as this one.
            let offload_bridge = mod_offload_bridge()
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let live_orbital = offload_bridge
                .offload
                .orbital_router()
                .dimension(crystal.raw())
                .expect("dimension load registers custom orbital route");
            assert_eq!(live_orbital.id, "testdim:crystal_caves");
        }

        // Environment profiles: the builtin Ad Astra physics override lands on
        // the Moon; discovered types derive sane defaults elsewhere.
        assert!((dim_gravity_multiplier(moon) - 0.165).abs() < 1e-9);
        assert!((dim_gravity_multiplier(crystal) - 1.0).abs() < 1e-9);
        assert!(dim_supports_underground_occlusion(crystal));
        assert!(!dim_supports_underground_occlusion(undergarden));

        // Anti-xray: the mod ore is recorded, and the vanilla tag member that
        // was not already hidden is now in the hidden set.
        let calcite = name_to_state("calcite").expect("vanilla block");
        assert!(
            is_hidden(calcite),
            "#c:ores member must be hidden from xray"
        );

        // A custom VerticalFrame portal (the Aether pattern: glowstone frame
        // + water_bucket igniter) registered on the custom dim.
        {
            let mut b = dim_lock();
            b.register_portal_rule(dim_mod::PortalRule::new(
                "testdim:crystal_portal",
                dim_mod::PortalTrigger::VerticalFrame {
                    frame_block: "minecraft:glowstone".to_string(),
                    min_width: 2,
                    min_height: 3,
                    max_width: 8,
                    max_height: 8,
                    igniter_item: "minecraft:water_bucket".to_string(),
                    portal_block: "testdim:crystal_portal".to_string(),
                },
                "testdim:crystal_caves",
            ));
        }
        let rule = {
            let b = dim_lock();
            b.portals.find("testdim:crystal_portal").unwrap().clone()
        };
        // A 2x3 open interior in a glowstone ring, detected in a flat test world.
        let mut world: BTreeMap<(i32, i32, i32), String> = BTreeMap::new();
        for y in 69..=73 {
            for x in 9..=12 {
                world.insert((x, y, 20), "minecraft:glowstone".to_string());
            }
        }
        for y in 70..=72 {
            for x in 10..=11 {
                world.insert((x, y, 20), "minecraft:air".to_string());
            }
        }
        let block_at = |x: i32, y: i32, z: i32| {
            Some(
                world
                    .get(&(x, y, z))
                    .cloned()
                    .unwrap_or_else(|| "minecraft:air".to_string()),
            )
        };
        let transition = dim_mod::detect_vertical_portal(&rule, [10, 70, 20], &block_at)
            .expect("glowstone frame must validate");
        assert_eq!(transition.target_dim, "testdim:crystal_caves");
        assert_eq!(transition.cell_count, 6);

        // The traveller steps through far from the origin: scale 1.0 -> 4.0
        // maps the 3000-block journey through `ac_expect_teleport` + grace.
        let traveller_eid = 988_010;
        let control_eid = 988_011;
        let traveller = mk_client(
            "adb_traveller",
            traveller_eid,
            DimId::Overworld,
            (0.5, 80.0, 0.5),
        );
        let control = mk_client(
            "adb_control",
            control_eid,
            DimId::Overworld,
            (0.5, 80.0, 0.5),
        );
        for c in [&traveller, &control] {
            ac_test_set_player_preset(&c.name, AcPreset::Standard);
            let v = ac_check_move(c, (0.5, 80.0, 0.5), (0.6, 80.0, 0.5), false);
            assert!(matches!(v, AcMoveVerdict::Accept { .. }));
        }
        let source_pos = [4000.5, 70.0, -2000.5];
        let intent = {
            let b = dim_lock();
            b.try_mod_portal_teleport(
                traveller_eid,
                DimId::Overworld,
                crystal,
                source_pos,
                &transition,
            )
            .expect("validated transition must produce a teleport intent")
        };
        assert_eq!(intent.target_dim, "testdim:crystal_caves");
        assert_eq!(intent.expect_teleport_grace_ticks, 20);
        // x/z scale by 1/4; y clamps inside the target's [min_y+4, top-8] band.
        assert!((intent.target_pos[0] - 1000.125).abs() < 1e-9);
        assert!((intent.target_pos[1] - 70.0).abs() < 1e-9);
        assert!((intent.target_pos[2] - (-500.125)).abs() < 1e-9);

        let from = (source_pos[0], source_pos[1], source_pos[2]);
        let to = (
            intent.target_pos[0],
            intent.target_pos[1],
            intent.target_pos[2],
        );
        let v = ac_check_move(&traveller, from, to, false);
        assert!(
            matches!(v, AcMoveVerdict::Accept { .. }),
            "granted portal hop must accept, got {v:?}"
        );
        assert_eq!(ac_flag_count(traveller_eid, AcCheckId::Movement), 0);
        assert_eq!(ac_flag_count(traveller_eid, AcCheckId::NoFall), 0);

        // The identical hop without the portal grant is a plain blink: flagged.
        let v = ac_check_move(&control, from, to, false);
        assert!(
            matches!(v, AcMoveVerdict::Setback),
            "ungranted portal hop must flag"
        );
        assert!(ac_flag_count(control_eid, AcCheckId::Movement) > 0);

        ac_test_set_anti_xray(None);
    }

    #[test]
    fn aeronautics_multi_ship_save_load_roundtrip_and_unknown_addon_discovery() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        *adb_lock() = AeronauticsRuntimeBridge::new();

        // Two airships: a powered flyer and an unpowered deck raft.
        {
            let mut b = adb_lock();
            b.ensure_registry().unwrap();
            let reg = b.registry.as_ref().unwrap().clone();
            let cells = powered_airship_cells(&reg);
            b.assemble_airship(7, 0, cells, Some("createaeronautics"), DEFAULT_BLOCK_MASS)
                .unwrap();
            b.airships.get_mut(&7).unwrap().pos = [3.0, 90.0, -4.0];

            let mut raft = BTreeMap::new();
            raft.insert(
                [0, 0, 0],
                canonical(&reg, "createaeronautics:airship_assembler"),
            );
            raft.insert(
                [1, 0, 0],
                canonical(&reg, "createaeronautics:airship_assembler"),
            );
            raft.insert(
                [0, 1, 0],
                canonical(&reg, "createaeronautics:balloon_envelope"),
            );
            raft.insert(
                [1, 1, 0],
                canonical(&reg, "createaeronautics:balloon_envelope"),
            );
            b.assemble_airship(9, 0, raft, Some("createaeronautics"), DEFAULT_BLOCK_MASS)
                .unwrap();
            b.airships.get_mut(&9).unwrap().pos = [-10.0, 120.0, 6.0];
        }
        for _ in 0..10 {
            aeronautics_bridge_tick(0.05, 9.81, SEA_LEVEL_AIR_DENSITY);
        }

        // Deterministic multi-ship blob: save twice, byte-identical.
        let blob1 = aeronautics_bridge_save_bytes();
        let blob2 = aeronautics_bridge_save_bytes();
        assert_eq!(blob1, blob2);
        assert_eq!(&blob1[..5], b"MSAE\x01");

        // Restore into a fresh bridge: byte-for-byte identical re-save.
        *adb_lock() = AeronauticsRuntimeBridge::new();
        assert!(aeronautics_bridge_load_bytes(&blob1));
        let reblob = aeronautics_bridge_save_bytes();
        assert_eq!(
            reblob, blob1,
            "save -> load -> save must round-trip exactly"
        );
        // The restored fleet keeps flying (the powered ship's live network
        // survived the codec).
        let before = adb_lock().airships[&7].pos;
        for _ in 0..5 {
            aeronautics_bridge_tick(0.05, 9.81, SEA_LEVEL_AIR_DENSITY);
        }
        let after = adb_lock().airships[&7].pos;
        assert!(
            after[0] > before[0],
            "restored ship must keep +X thrust: {before:?} -> {after:?}"
        );

        // Corrupt blobs fail closed and leave the fleet untouched.
        let moved_blob = aeronautics_bridge_save_bytes();
        assert!(!aeronautics_bridge_load_bytes(&blob1[..blob1.len() - 3]));
        let mut padded = moved_blob.clone();
        padded.push(0);
        assert!(!aeronautics_bridge_load_bytes(&padded));
        assert!(aeronautics_bridge_save_bytes() == moved_blob);

        // Unknown Create addon JAR: blockstates confirm the blocks, the `c:ores`
        // tag declares an ore, a chests tag a chest, and the name heuristic
        // classifies a propeller -> a propulsion profile is discovered.
        let jar: Vec<(String, Vec<u8>)> = vec![
            (
                "assets/mysteryaddon/blockstates/flux_ore.json".to_string(),
                br#"{"variants":{"":{}}}"#.to_vec(),
            ),
            (
                "assets/mysteryaddon/blockstates/flux_chest.json".to_string(),
                br#"{"variants":{"":{}}}"#.to_vec(),
            ),
            (
                "assets/mysteryaddon/blockstates/flux_propeller.json".to_string(),
                br#"{"variants":{"facing=east":{},"facing=west":{}}}"#.to_vec(),
            ),
            (
                "data/mysteryaddon/tags/block/ores.json".to_string(),
                br#"{"values":["mysteryaddon:flux_ore"]}"#.to_vec(),
            ),
            (
                "data/mysteryaddon/tags/block/chests.json".to_string(),
                br#"{"values":["mysteryaddon:flux_chest"]}"#.to_vec(),
            ),
        ];
        let hidden = aeronautics_bridge_discover_addon_jar(jar).unwrap();
        // No registry knows `mysteryaddon:*` state ids yet, so nothing new is
        // hidden — but the names are recorded for when the addon registers.
        assert_eq!(hidden, 0);
        let mut b = adb_lock();
        let profile = b
            .addons
            .iter()
            .find(|a| a.mod_id == "mysteryaddon")
            .expect("discovered profile must be kept");
        assert!(
            profile.propulsion.is_some(),
            "flux_propeller must classify as propulsion"
        );
        assert!(profile
            .hidden_blocks
            .contains(&"mysteryaddon:flux_ore".to_string()));
        // The rebuilt shared registry now knows the addon's blocks.
        b.ensure_registry().unwrap();
        let reg = b
            .registry
            .as_ref()
            .expect("registry rebuilt after discovery");
        assert!(reg.default_state("mysteryaddon:flux_propeller").is_some());
        assert!(reg.default_state("mysteryaddon:flux_ore").is_some());
    }

    #[test]
    fn bundled_aeronautics_jarjar_discovers_all_three_real_namespaces() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        *adb_lock() = AeronauticsRuntimeBridge::new();
        let aero = test_stored_zip(&[(
            "assets/aeronautics/blockstates/andesite_propeller.json",
            br#"{"variants":{"":{"model":"aeronautics:block/andesite_propeller"}}}"#,
        )]);
        let simulated = test_stored_zip(&[
            (
                "assets/simulated/blockstates/black_portable_engine.json",
                br#"{"variants":{"":{"model":"simulated:block/black_portable_engine"}}}"#,
            ),
            (
                "assets/simulated/blockstates/small_propeller.json",
                br#"{"variants":{"":{"model":"simulated:block/small_propeller"}}}"#,
            ),
            (
                "assets/simulated/blockstates/white_symmetric_sail.json",
                br#"{"variants":{"":{"model":"simulated:block/white_symmetric_sail"}}}"#,
            ),
        ]);
        let offroad = test_stored_zip(&[(
            "assets/offroad/blockstates/wheel_mount.json",
            br#"{"variants":{"":{"model":"offroad:block/wheel_mount"}}}"#,
        )]);
        let bundled = test_stored_zip(&[
            ("META-INF/jarjar/aeronautics.jar", aero.as_slice()),
            ("META-INF/jarjar/simulated.jar", simulated.as_slice()),
            ("META-INF/jarjar/offroad.jar", offroad.as_slice()),
        ]);
        {
            let mut bridge = adb_lock();
            bridge
                .discover_addon_jar([("create-aeronautics-bundled.jar", bundled.as_slice())])
                .unwrap();
            for namespace in ["aeronautics", "simulated", "offroad"] {
                assert!(
                    bridge
                        .addons
                        .iter()
                        .any(|profile| profile.mod_id == namespace),
                    "missing {namespace}"
                );
            }
            let aero_profile = bridge
                .addons
                .iter()
                .find(|p| p.mod_id == "aeronautics")
                .unwrap();
            assert!(aero_profile
                .propulsion
                .as_ref()
                .unwrap()
                .propeller_blocks
                .contains(&"aeronautics:andesite_propeller".to_string()));
            let simulated_profile = bridge
                .addons
                .iter()
                .find(|p| p.mod_id == "simulated")
                .unwrap();
            let simulated_prop = simulated_profile.propulsion.as_ref().unwrap();
            // `small_propeller` is real propulsion; `black_portable_engine`
            // is a kinetic engine (not a propeller) and `white_symmetric_sail`
            // is a drag-only sail (not lift) — neither may be misclassified.
            assert!(simulated_prop
                .propeller_blocks
                .contains(&"simulated:small_propeller".to_string()));
            assert!(!simulated_prop
                .propeller_blocks
                .contains(&"simulated:black_portable_engine".to_string()));
            assert!(!simulated_prop
                .buoyancy_blocks
                .contains(&"simulated:white_symmetric_sail".to_string()));
            let offroad_profile = bridge
                .addons
                .iter()
                .find(|p| p.mod_id == "offroad")
                .unwrap();
            assert!(offroad_profile
                .propulsion
                .as_ref()
                .unwrap()
                .rudder_blocks
                .contains(&"offroad:wheel_mount".to_string()));
        }
    }

    fn assemble_entity_fixture(
        base: [i32; 3],
    ) -> (u64, u32, u32, u32, String, Stack, SignLines, SignBlockMeta) {
        let reg = {
            let mut probe = AeronauticsRuntimeBridge::new();
            probe.ensure_registry().unwrap();
            probe.registry.as_ref().unwrap().clone()
        };
        let shaft_name = canonical_with(&reg, "create:shaft", "axis", "x");
        let chest_state = name_to_state("chest").unwrap();
        let sign_state = name_to_state("oak_sign").unwrap();
        let (chest_state, sign_state) = breg()
            .map(|reg| {
                (
                    reg.with_prop(chest_state, "facing", "south"),
                    reg.with_prop(sign_state, "rotation", "7"),
                )
            })
            .unwrap_or((chest_state, sign_state));
        let shaft_state = reg.decode_canonical(&shaft_name).unwrap();
        let chest_pos = base;
        let shaft_pos = [base[0] + 1, base[1], base[2]];
        let sign_pos = [base[0], base[1] + 1, base[2]];
        set_block(chest_pos[0], chest_pos[1], chest_pos[2], chest_state);
        set_block(shaft_pos[0], shaft_pos[1], shaft_pos[2], shaft_state);
        set_block(sign_pos[0], sign_pos[1], sign_pos[2], sign_state);
        let stack: Stack = (1, 3, vec![(7, b"component".to_vec())]);
        chests()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                ContainerKey::at(DimId::Overworld, (chest_pos[0], chest_pos[1], chest_pos[2])),
                HashMap::from([(4i16, stack.clone())]),
            );
        let lines: SignLines = [
            "front one".to_string(),
            "front two".to_string(),
            String::new(),
            String::new(),
        ];
        signs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                (
                    DimId::Overworld,
                    sign_pos[0],
                    sign_pos[1],
                    sign_pos[2],
                    0,
                ),
                lines.clone(),
            );
        let meta = SignBlockMeta {
            front: SignSideMeta {
                color: "blue".to_string(),
                has_glowing_text: true,
            },
            back: SignSideMeta::default(),
            is_waxed: true,
        };
        sign_meta()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                (DimId::Overworld, sign_pos[0], sign_pos[1], sign_pos[2]),
                meta.clone(),
            );
        let blocks = [
            (sign_pos, sign_state, "minecraft:oak_sign"),
            (chest_pos, chest_state, "minecraft:chest"),
            (shaft_pos, shaft_state, shaft_name.as_str()),
        ];
        let id = aeronautics_bridge_assemble_ship(DimId::Overworld, base, &blocks).unwrap();
        (id, chest_state, sign_state, shaft_state, shaft_name, stack, lines, meta)
    }

    fn disassemble_fixture_ship(id: u64) -> Result<(), String> {
        aeronautics_bridge_assign_helm_seat(91, id, 200).unwrap();
        assert!(aeronautics_bridge_permit_ship_disassembly(91, id));
        aeronautics_bridge_apply_helm_input(
            91,
            &SubWorldHelmInput {
                subworld_id: id,
                throttle: 0.0,
                pitch: 0.0,
                yaw: 0.0,
                roll: 0.0,
                buoyancy_delta: 0.0,
                disassemble: true,
            },
        )
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn live_airship_assembly_and_disassembly_preserve_vanilla_create_and_block_entities() {
        let _world = world_guard();
        *adb_lock() = AeronauticsRuntimeBridge::new();
        let base = [900, 120, 900];
        let sign_pos = [base[0], base[1] + 1, base[2]];
        let shaft_pos = [base[0] + 1, base[1], base[2]];
        let (id, chest_state, sign_state, shaft_state, _, stack, lines, meta) =
            assemble_entity_fixture(base);

        for pos in [base, shaft_pos, sign_pos] {
            assert_eq!(block_at(pos[0], pos[1], pos[2]), 0, "source cell must be removed");
        }
        assert!(chests()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&ContainerKey::at(DimId::Overworld, (base[0], base[1], base[2])))
            .is_none());
        {
            let bridge = adb_lock();
            let entities = &bridge.ship_block_entities[&id];
            let chest_payload = adb_decode_block_entity(&entities[&[0, 0, 0]]).unwrap();
            assert!(chest_payload.iter().any(|record| matches!(
                record,
                AdbCapturedBlockEntity::Container(slots) if slots.get(&4) == Some(&stack)
            )));
            let sign_payload = adb_decode_block_entity(&entities[&[0, 1, 0]]).unwrap();
            assert!(sign_payload.iter().any(|record| matches!(
                record,
                AdbCapturedBlockEntity::Sign { front, meta: carried, .. }
                    if front == &lines && carried.is_waxed && carried.front.color == "blue"
            )));
            drop(bridge);
        }

        disassemble_fixture_ship(id).unwrap();
        assert_eq!(block_at(base[0], base[1], base[2]), chest_state);
        assert_eq!(block_at(sign_pos[0], sign_pos[1], sign_pos[2]), sign_state);
        assert_eq!(block_at(shaft_pos[0], shaft_pos[1], shaft_pos[2]), shaft_state);
        assert_eq!(
            chests()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&ContainerKey::at(DimId::Overworld, (base[0], base[1], base[2])))
                .and_then(|slots| slots.get(&4)),
            Some(&stack)
        );
        assert_eq!(
            signs()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&(DimId::Overworld, sign_pos[0], sign_pos[1], sign_pos[2], 0)),
            Some(&lines)
        );
        let restored_meta = sign_meta()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(DimId::Overworld, sign_pos[0], sign_pos[1], sign_pos[2]))
            .cloned()
            .unwrap();
        assert!(restored_meta.is_waxed);
        assert_eq!(restored_meta.front.color, meta.front.color);
        assert!(restored_meta.front.has_glowing_text);
        assert!(!adb_lock().airships.contains_key(&id));

        for pos in [base, shaft_pos, sign_pos] {
            adb_remove_block_entity_records(DimId::Overworld, pos);
            set_block(pos[0], pos[1], pos[2], 0);
        }
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn obstructed_live_airship_disassembly_leaves_ship_and_world_untouched() {
        let _world = world_guard();
        *adb_lock() = AeronauticsRuntimeBridge::new();
        let base = [920, 120, 900];
        let shaft_pos = [base[0] + 1, base[1], base[2]];
        let sign_pos = [base[0], base[1] + 1, base[2]];
        let (id, _, _, _, _, stack, _, _) = assemble_entity_fixture(base);
        let obstruction = name_to_state("stone").unwrap();
        set_block(base[0], base[1], base[2], obstruction);

        let err = disassemble_fixture_ship(id).unwrap_err();
        assert!(err.contains("obstructed") || err.contains("protected"));
        assert!(adb_lock().airships.contains_key(&id));
        assert!(adb_lock().ship_block_entities[&id].contains_key(&[0, 0, 0]));
        assert_eq!(block_at(base[0], base[1], base[2]), obstruction);
        assert_eq!(block_at(shaft_pos[0], shaft_pos[1], shaft_pos[2]), 0);
        assert_eq!(block_at(sign_pos[0], sign_pos[1], sign_pos[2]), 0);
        let entities = &adb_lock().ship_block_entities[&id];
        let chest_payload = adb_decode_block_entity(&entities[&[0, 0, 0]]).unwrap();
        assert!(chest_payload.iter().any(|record| matches!(
            record,
            AdbCapturedBlockEntity::Container(slots) if slots.get(&4) == Some(&stack)
        )));

        set_block(base[0], base[1], base[2], 0);
    }

    #[test]
    fn live_world_assembly_helm_flight_and_sync_drain() {
        let _world = world_guard();
        *adb_lock() = AeronauticsRuntimeBridge::new();
        let reg = {
            let mut probe = AeronauticsRuntimeBridge::new();
            probe.ensure_registry().unwrap();
            probe.registry.as_ref().unwrap().clone()
        };
        let envelope = canonical(&reg, "createaeronautics:balloon_envelope");
        let names = [
            canonical_with(&reg, "createaeronautics:propeller_engine", "axis", "x"),
            canonical_with(&reg, "create:shaft", "axis", "x"),
            canonical_with(&reg, "createaeronautics:propeller_bearing", "facing", "east"),
            envelope.clone(),
            envelope.clone(),
            envelope,
            canonical(&reg, "createaeronautics:rudder"),
        ];
        let positions = [
            [10, 100, 10],
            [11, 100, 10],
            [12, 100, 10],
            [10, 101, 10],
            [11, 101, 10],
            [12, 101, 10],
            [11, 100, 11],
        ];
        let mut blocks = Vec::new();
        for (pos, name) in positions.iter().zip(names.iter()) {
            let state = reg.decode_canonical(name).unwrap();
            set_block(pos[0], pos[1], pos[2], state);
            blocks.push((*pos, state, name.as_str()));
        }
        let id =
            aeronautics_bridge_assemble_ship(DimId::Overworld, [10, 100, 10], &blocks).unwrap();
        for (pos, _, _) in &blocks {
            assert_eq!(block_at(pos[0], pos[1], pos[2]), 0);
        }
        aeronautics_bridge()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .orbital_router
            .register_rule(OrbitalTransitionRule::new(
                "test-ascent",
                DimId::Overworld.raw(),
                OrbitalTrigger::AscendCeiling { ceiling_y: 100.1 },
                2,
            ));
        let spawn_frames = aeronautics_bridge_step_and_drain_sync_frames(0.05);
        assert!(spawn_frames
            .iter()
            .any(|(_, bytes)| SubWorldSyncFrame::decode(bytes)
                .is_ok_and(|f| f.kind == SubWorldSyncKind::FullSpawn)));
        let input = SubWorldHelmInput {
            subworld_id: id,
            throttle: 1.0,
            pitch: 0.25,
            yaw: -0.2,
            roll: 0.1,
            buoyancy_delta: 1.0,
            disassemble: false,
        };
        assert!(aeronautics_bridge_apply_helm_input(91, &input).is_err());
        aeronautics_bridge_assign_helm_seat(91, id, 200).unwrap();
        aeronautics_bridge_apply_helm_input(91, &input).unwrap();
        for _ in 0..20 {
            let frames = aeronautics_bridge_step_and_drain_sync_frames(0.05);
            assert!(frames
                .iter()
                .any(|(_, bytes)| SubWorldSyncFrame::decode(bytes)
                    .is_ok_and(|f| f.kind == SubWorldSyncKind::PoseDelta)));
        }
        {
            let bridge = adb_lock();
            let ship = bridge
                .airships
                .get(&id)
                .expect("live ship remains registered");
            assert!(
                ship.pos[1] > 100.0,
                "helium control should increase altitude: {:?}",
                ship.pos
            );
            assert!(
                ship.vel[0] > 0.0,
                "throttle should increase forward velocity: {:?}",
                ship.vel
            );
            assert!(
                ship.omega.iter().any(|v| v.abs() > 0.0),
                "steering should rotate the ship"
            );
            assert_eq!(
                ship.parent_dim, 2,
                "configured orbital ceiling should transfer the ship"
            );
        }
        let despawn = SubWorldHelmInput {
            disassemble: true,
            throttle: 0.0,
            pitch: 0.0,
            yaw: 0.0,
            roll: 0.0,
            buoyancy_delta: 0.0,
            ..input
        };
        // The orbital transfer invalidated the original dimension-bound lease;
        // re-seat the pilot in the destination dimension before permitting
        // the destructive disassembly command.
        aeronautics_bridge_assign_helm_seat(91, id, 200).unwrap();
        assert!(aeronautics_bridge_permit_ship_disassembly(91, id));
        aeronautics_bridge_apply_helm_input(91, &despawn).unwrap();
        let frames = aeronautics_bridge_step_and_drain_sync_frames(0.05);
        assert!(frames
            .iter()
            .any(|(_, bytes)| SubWorldSyncFrame::decode(bytes)
                .is_ok_and(|f| f.kind == SubWorldSyncKind::Despawn)));
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn assembly_pos_is_world_com_so_voxels_stay_cell_exact_on_asymmetric_hulls() {
        let _world = world_guard();
        *adb_lock() = AeronauticsRuntimeBridge::new();
        // Heavily asymmetric hull: a dense obsidian keel two cells out on
        // +x, a wool fin on +y — the mass-weighted COM sits far off the
        // origin cell.
        let stone = name_to_state("stone").unwrap();
        let obsidian = name_to_state("obsidian").unwrap();
        let wool = name_to_state("white_wool").unwrap();
        let blocks = [
            ([10, 100, 10], stone, "minecraft:stone"),
            ([11, 100, 10], stone, "minecraft:stone"),
            ([12, 100, 10], obsidian, "minecraft:obsidian"),
            ([10, 101, 10], wool, "minecraft:white_wool"),
        ];
        let origin = [10, 100, 10];
        for (pos, state, _) in &blocks {
            set_block(pos[0], pos[1], pos[2], *state);
        }
        let id = aeronautics_bridge_assemble_ship(DimId::Overworld, origin, &blocks).unwrap();
        let bridge = adb_lock();
        let sub = bridge.airships.get(&id).expect("ship registered");
        // Every voxel's world-space cell center must equal its source
        // world cell to <1e-12 — the bug this guards against placed `pos`
        // at `origin` instead of `origin + com`, displacing the whole ship.
        for (world, _state, _name) in &blocks {
            let local = [
                world[0] - origin[0],
                world[1] - origin[1],
                world[2] - origin[2],
            ];
            let w = sub.local_to_world([
                local[0] as f64 + 0.5,
                local[1] as f64 + 0.5,
                local[2] as f64 + 0.5,
            ]);
            for i in 0..3 {
                assert!(
                    (w[i] - (world[i] as f64 + 0.5)).abs() < 1e-12,
                    "voxel {world:?} displaced on assembly: {w:?}"
                );
            }
        }
        // Sanity: the COM is genuinely off-origin (the test isn't trivially
        // passing because com ≈ [0.5; 3]).
        assert!(
            (sub.center_of_mass[0] - 0.5).abs() > 0.5,
            "expected an off-origin COM, got {:?}",
            sub.center_of_mass
        );
    }

    fn audit_cells(pos: [i32; 3], block_entity: bool) -> Vec<ShipAssemblyCell> {
        vec![
            ShipAssemblyCell {
                pos,
                state_id: 1,
                block_id: "createaeronautics:propeller_engine".to_string(),
                block_entity: block_entity.then(|| b"chest-contents".to_vec()),
            },
            ShipAssemblyCell {
                pos: [pos[0] + 1, pos[1], pos[2]],
                state_id: 2,
                block_id: "createaeronautics:balloon_envelope".to_string(),
                block_entity: None,
            },
        ]
    }

    #[test]
    fn helm_lease_identity_expiry_disconnect_and_disassembly_permission() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut bridge = AeronauticsRuntimeBridge::new();
        bridge
            .assemble_ship_atomic(42, 0, [0, 64, 0], &audit_cells([0, 64, 0], false), None, 100.0)
            .unwrap();
        let input = SubWorldHelmInput {
            subworld_id: 42,
            throttle: 1.0,
            pitch: 0.0,
            yaw: 0.0,
            roll: 0.0,
            buoyancy_delta: 0.0,
            disassemble: false,
        };
        assert!(bridge.validate_helm_input(91, &input).is_err());
        bridge.assign_helm_seat(91, 42, 10).unwrap();
        bridge.validate_helm_input(91, &input).unwrap();
        // Destructive input is separately permission-gated even for the
        // authorized seated pilot.
        let mut destructive = input;
        destructive.disassemble = true;
        assert!(bridge.validate_helm_input(91, &destructive).is_err());
        bridge.permit_ship_disassembly(91, 42);
        bridge.validate_helm_input(91, &destructive).unwrap();

        // Latch thrust, then expire the lease: validation fails and the ship
        // is neutralized instead of continuing under stale input.
        bridge
            .airships
            .get_mut(&42)
            .unwrap()
            .apply_helm_input(&input)
            .unwrap();
        bridge.server_tick = 10;
        assert!(bridge.validate_helm_input(91, &input).is_err());
        assert!(bridge.helm_leases.is_empty());
        bridge.step(0.05, 9.81, SEA_LEVEL_AIR_DENSITY);
        assert_eq!(
            bridge.airships[&42].vel[0], 0.0,
            "expiry must neutralize latched throttle before the next step"
        );

        // Disconnect cleanup has the same revoke-and-neutralize behavior.
        bridge.assign_helm_seat(91, 42, 100).unwrap();
        bridge
            .airships
            .get_mut(&42)
            .unwrap()
            .apply_helm_input(&input)
            .unwrap();
        assert!(bridge.detach_helm_player(91));
        assert!(!bridge.helm_leases.contains_key(&91));
        bridge.airships.get_mut(&42).unwrap().vel = [0.0; 3];
        bridge.step(0.05, 9.81, SEA_LEVEL_AIR_DENSITY);
        assert_eq!(
            bridge.airships[&42].vel[0], 0.0,
            "disconnect must neutralize latched throttle before the next step"
        );
    }

    #[test]
    fn atomic_ship_transfer_preserves_block_entities_and_rolls_back_blockage() {
        let mut bridge = AeronauticsRuntimeBridge::new();
        let cells = audit_cells([10, 64, 10], true);
        bridge
            .assemble_ship_atomic(77, 0, [10, 64, 10], &cells, None, 100.0)
            .unwrap();
        assert!(bridge.attach_rider(501, 77, [0.0, 1.0, 0.0], true));
        bridge.assign_helm_seat(501, 77, 100).unwrap();
        assert_eq!(
            bridge.ship_block_entities[&77].get(&[0, 0, 0]).map(Vec::as_slice),
            Some(b"chest-contents".as_slice())
        );

        // Total preflight failure mutates nothing: ship, rider, lease, and
        // payload all remain owned by the subworld for a clean retry.
        let err = bridge.disassemble_ship_atomic(77, |_, _| false).unwrap_err();
        assert!(err.contains("obstructed") || err.contains("protected"));
        assert!(bridge.airships.contains_key(&77));
        assert!(bridge.passengers.contains_key(&501));
        assert!(bridge.helm_leases.contains_key(&501));
        assert!(bridge.ship_block_entities[&77].contains_key(&[0, 0, 0]));

        let plan = bridge
            .disassemble_ship_atomic(77, |_, _| true)
            .expect("all targets free");
        assert_eq!(plan.ship_id, 77);
        assert_eq!(plan.detached_riders, Vec::<i32>::new());
        assert_eq!(plan.writes.len(), 2);
        assert!(plan.writes.iter().any(|write| {
            write.block_id == "createaeronautics:propeller_engine"
                && write.block_entity.as_deref() == Some(b"chest-contents".as_slice())
        }));
        assert!(bridge.airships.contains_key(&77));
        assert!(bridge.passengers.contains_key(&501));
        assert!(bridge.helm_leases.contains_key(&501));
        assert!(bridge.ship_block_entities.contains_key(&77));
        bridge.commit_ship_disassembly(plan).unwrap();
        assert!(!bridge.airships.contains_key(&77));
        assert!(!bridge.passengers.contains_key(&501));
        assert!(bridge.helm_leases.is_empty());
        assert!(!bridge.ship_block_entities.contains_key(&77));
    }

    #[test]
    fn late_join_baseline_is_revisioned_full_voxel_sw6d_for_dimension() {
        let mut bridge = AeronauticsRuntimeBridge::new();
        bridge
            .assemble_ship_atomic(88, 7, [0, 64, 0], &audit_cells([0, 64, 0], false), None, 100.0)
            .unwrap();
        let frames = bridge.client_join_baseline(12, 7);
        assert_eq!(frames.len(), 1);
        let frame = &frames[0];
        assert_eq!(&frame[..4], b"SW6D");
        assert_eq!(frame[4], ADB_SW6D_VERSION);
        assert_eq!(frame[5], ADB_SW6D_MODE_BASELINE);
        assert_eq!(u16::from_be_bytes([frame[6], frame[7]]), 1);
        assert_eq!(u64::from_be_bytes(frame[8..16].try_into().unwrap()), 88);
        assert_eq!(u32::from_be_bytes(frame[16..20].try_into().unwrap()), 7);
        assert!(frame.len() > 8 + 93, "baseline includes full voxel payload");
        // Wrong-dimension clients receive no stale baseline from this fleet.
        assert!(bridge.client_join_baseline(13, 8).is_empty());
    }

    // -----------------------------------------------------------------------
    // Portal crossing (`mod_offload::portal_link`)
    // -----------------------------------------------------------------------

    /// A vanilla 2x3 vertical aperture in `source_dim` and the aperture it
    /// opens onto in `target_dim`.
    ///
    /// `u` runs along the width, `v` points up, and `n = u x v` points at the
    /// approaching side, so a frame built from `(u, v)` is the plane the hull
    /// walks into. The destination aperture is built facing the other way —
    /// the hull is seen through it from behind — which is what makes the two
    /// kept half-spaces of a straddle opposite-facing.
    #[cfg(feature = "mod-suite")]
    fn portal_gate(
        gate_id: u64,
        source_dim: i32,
        target_dim: i32,
        source_center: [f64; 3],
        target_center: [f64; 3],
    ) -> PortalGateLink {
        let source =
            PortalPlaneFrame::new(source_center, [0.0, 0.0, 1.0], [0.0, 1.0, 0.0], 1.0, 1.5)
                .expect("a 2x3 vertical aperture is a valid frame");
        let target =
            PortalPlaneFrame::new(target_center, [0.0, 0.0, -1.0], [0.0, 1.0, 0.0], 1.0, 1.5)
                .expect("the mirrored aperture is a valid frame");
        PortalGateLink::new(gate_id, source_dim, target_dim, source, target)
            .expect("a 2x3 aperture pair is a valid link")
    }

    /// The hull set a portal pass trusts: one hull that stepped this tick.
    #[cfg(feature = "mod-suite")]
    fn stepped(ship_id: u64) -> BTreeSet<u64> {
        BTreeSet::from([ship_id])
    }

    /// A two-cell hull under `subworld_id`: it fits a 2x3 aperture and spans a
    /// full block either side of its own center of mass, so a few tenths of a
    /// block of travel takes it from clear to straddling to crossed.
    #[cfg(feature = "mod-suite")]
    fn portal_test_ship(bridge: &mut AeronauticsRuntimeBridge, subworld_id: u64, dim: DimId) {
        bridge.ensure_registry().expect("create registry builds");
        let shaft = {
            let registry = bridge.registry.as_ref().expect("registry just built");
            canonical(registry, "create:shaft")
        };
        let mut cells = BTreeMap::new();
        cells.insert([0, 0, 0], shaft.clone());
        cells.insert([1, 0, 0], shaft);
        bridge
            .assemble_airship(
                subworld_id,
                dim.raw(),
                cells,
                Some("createaeronautics"),
                DEFAULT_BLOCK_MASS,
            )
            .expect("a two-cell hull assembles");
    }

    /// Resets the process-global aeronautics bridge on entry and on drop so
    /// portal gates registered by these tests never leak into later serialized
    /// protocol tests (which call `enter_play_wire` and emit `PLK1` if any
    /// gate remains live).
    #[cfg(feature = "mod-suite")]
    struct ResetAdbGuard;

    #[cfg(feature = "mod-suite")]
    impl ResetAdbGuard {
        fn new() -> Self {
            *adb_lock() = AeronauticsRuntimeBridge::new();
            Self
        }
    }

    #[cfg(feature = "mod-suite")]
    impl std::ops::Drop for ResetAdbGuard {
        fn drop(&mut self) {
            *adb_lock() = AeronauticsRuntimeBridge::new();
        }
    }

    /// `Clear -> Straddling -> Crossed -> Clear` across a Nether aperture, with
    /// both halves' clips recorded and no back-crossing afterwards.
    #[test]
    #[cfg(feature = "mod-suite")]
    fn airship_crossing_a_nether_portal_records_both_halves_then_settles() {
        let _guard = crate::world_guard();
        let _reset_adb = ResetAdbGuard::new();
        let source = [100.0, 70.0, 0.0];
        let target = [500.0, 70.0, 0.0];
        let mut bridge = adb_lock();
        portal_test_ship(&mut bridge, 1, DimId::Overworld);
        bridge
            .upsert_portal_gate(portal_gate(
                41,
                DimId::Overworld.raw() as i32,
                DimId::Nether.raw() as i32,
                source,
                target,
            ))
            .expect("gate accepted");

        // Clear: the whole hull is still six blocks short of the plane.
        {
            let ship = bridge.airships.get_mut(&1).expect("hull assembled");
            ship.pos = [source[0] - 6.0, source[1], source[2]];
            ship.vel = [0.5, 0.0, 0.0];
        }
        bridge.step_portal_crossings(&stepped(1));
        assert!(
            bridge.straddling_ship(1).is_none(),
            "a hull away from every aperture is Clear"
        );

        // Straddling: the hull spans the plane with its center still on the
        // entry side, so both dimensions own half of it.
        bridge.airships.get_mut(&1).expect("hull").pos = [source[0] - 0.3, source[1], source[2]];
        bridge.step_portal_crossings(&stepped(1));
        let straddle = *bridge
            .straddling_ship(1)
            .expect("a hull spanning the aperture straddles it");
        assert_eq!(straddle.gate_id, 41);
        assert!(
            !straddle.reverse,
            "the authoritative half is still on the entry side"
        );
        assert_eq!(straddle.primary_clip.dim, DimId::Overworld.raw() as i32);
        assert_eq!(straddle.mirror_dim, DimId::Nether.raw() as i32);
        assert_eq!(straddle.mirror_clip.dim, DimId::Nether.raw() as i32);
        assert_eq!(straddle.mirror_pose.dim, DimId::Nether.raw() as i32);
        for (primary, mirror) in straddle
            .primary_clip
            .keep_normal
            .iter()
            .zip(straddle.mirror_clip.keep_normal.iter())
        {
            assert!(
                (primary + mirror).abs() < 1e-12,
                "the two halves are kept by opposite-facing planes: {straddle:?}"
            );
        }

        // Crossed: the center is past the plane by more than the hysteresis
        // band, so authority moves with the pose, momentum and orientation.
        {
            let ship = bridge.airships.get_mut(&1).expect("hull");
            ship.pos = [source[0] + 0.06, source[1], source[2]];
            ship.vel = [0.5, 0.0, 0.0];
        }
        bridge.step_portal_crossings(&stepped(1));
        {
            let ship = bridge.airships.get(&1).expect("hull");
            assert_eq!(
                ship.parent_dim,
                DimId::Nether.raw(),
                "the hull's authoritative dimension flips on the crossing tick"
            );
            assert!(
                (ship.pos[0] - (target[0] + 0.06)).abs() < 1e-9,
                "position mapped through the gate: {:?}",
                ship.pos
            );
            assert!(
                (ship.vel[0] - 0.5).abs() < 1e-9,
                "momentum rides through the crossing instead of stalling: {:?}",
                ship.vel
            );
            let heading = adb_quaternion_apply(ship.quat, [0.0, 0.0, 1.0])
                .expect("a unit hull orientation maps");
            assert!(
                (heading[2] + 1.0).abs() < 1e-9,
                "the hull's heading is rotated by the gate, not left stale: {heading:?}"
            );
        }

        // Still moving the way the gate sent it: the arrival aperture can never
        // hand the hull back to the dimension it just left.
        let (mut pos, vel) = {
            let ship = bridge.airships.get(&1).expect("hull");
            (ship.pos, ship.vel)
        };
        for tick in 0..4 {
            pos = [pos[0] + vel[0], pos[1] + vel[1], pos[2] + vel[2]];
            bridge.airships.get_mut(&1).expect("hull").pos = pos;
            bridge.step_portal_crossings(&stepped(1));
            assert_eq!(
                bridge.airships.get(&1).expect("hull").parent_dim,
                DimId::Nether.raw(),
                "tick {tick}: no ping-pong back-crossing"
            );
        }
        assert!(
            bridge.straddling_ship(1).is_none(),
            "a hull fully through the arrival aperture is Clear again"
        );
    }

    /// A committed crossing is a dimension transfer for every viewer: the
    /// source dimension's clients must receive a despawn (its pose stream
    /// moved away) and the destination's clients a voxel-carrying spawn —
    /// SW6D pose deltas cannot mint a render entry, so without these frames
    /// the hull freezes as an unclipped ghost at home and stays invisible
    /// at the destination.
    #[test]
    #[cfg(feature = "mod-suite")]
    fn portal_crossing_commit_emits_source_despawn_and_destination_spawn() {
        let _guard = crate::world_guard();
        let _reset_adb = ResetAdbGuard::new();
        let source = [100.0, 70.0, 0.0];
        let target = [500.0, 70.0, 0.0];
        let mut bridge = adb_lock();
        portal_test_ship(&mut bridge, 1, DimId::Overworld);
        bridge
            .upsert_portal_gate(portal_gate(
                41,
                DimId::Overworld.raw() as i32,
                DimId::Nether.raw() as i32,
                source,
                target,
            ))
            .expect("gate accepted");

        // Same Clear -> Straddling -> Crossed walk as the parity test.
        bridge.airships.get_mut(&1).expect("hull").pos = [source[0] - 0.3, source[1], source[2]];
        bridge.step_portal_crossings(&stepped(1));
        {
            let ship = bridge.airships.get_mut(&1).expect("hull");
            ship.pos = [source[0] + 0.06, source[1], source[2]];
            ship.vel = [0.5, 0.0, 0.0];
        }
        bridge.step_portal_crossings(&stepped(1));
        assert_eq!(
            bridge.airships.get(&1).expect("hull").parent_dim,
            DimId::Nether.raw(),
            "the crossing committed before frame emission is asserted"
        );

        let old_dim = DimId::Overworld.raw();
        let new_dim = DimId::Nether.raw();
        // SW6D layout: magic(4) version(1) mode(1) — despawn is mode 3,
        // spawn is mode 1, each routed under its own dimension slot.
        let despawn = bridge
            .sync_frames
            .iter()
            .find(|(dim, bytes)| *dim == old_dim && bytes.get(5) == Some(&ADB_SW6D_MODE_DESPAWN))
            .expect("the crossing despawns the hull for source-dimension viewers");
        let spawn = bridge
            .sync_frames
            .iter()
            .find(|(dim, bytes)| *dim == new_dim && bytes.get(5) == Some(&ADB_SW6D_MODE_SPAWN))
            .expect("the crossing spawns the hull for destination-dimension viewers");

        let despawn_frame = megu_proto::subworld_wire::decode_sw6d_frame(&despawn.1)
            .expect("despawn frame decodes");
        assert_eq!(despawn_frame.records.len(), 1);
        assert_eq!(despawn_frame.records[0].subworld_id, 1);
        assert_eq!(despawn_frame.records[0].dimension_id, old_dim);
        assert!(
            despawn_frame.records[0].voxels.is_empty(),
            "a despawn never carries a voxel payload"
        );

        let spawn_frame =
            megu_proto::subworld_wire::decode_sw6d_frame(&spawn.1).expect("spawn frame decodes");
        assert_eq!(spawn_frame.records.len(), 1);
        assert_eq!(spawn_frame.records[0].subworld_id, 1);
        assert_eq!(spawn_frame.records[0].dimension_id, new_dim);
        assert_eq!(
            spawn_frame.records[0].voxels.len(),
            2,
            "the destination spawn must carry the hull's voxel payload"
        );
        let ship = bridge.airships.get(&1).expect("hull");
        for value in ship.pos {
            assert!(value.is_finite());
        }
        assert!(
            (spawn_frame.records[0].pos[0] - ship.pos[0]).abs() < 1.0e-6,
            "the spawn pose is the committed post-crossing pose"
        );
    }

    /// A hull wider than the opening hits the obsidian frame and rebounds
    /// instead of clipping through the portal blocks.
    #[test]
    #[cfg(feature = "mod-suite")]
    fn oversized_airship_bounces_off_the_portal_frame() {
        let _guard = crate::world_guard();
        let _reset_adb = ResetAdbGuard::new();
        let source = [100.0, 70.0, 0.0];
        {
            let mut bridge = adb_lock();
            bridge.ensure_registry().expect("create registry builds");
            let shaft = {
                let registry = bridge.registry.as_ref().expect("registry just built");
                canonical(registry, "create:shaft")
            };
            // Four blocks of beam cannot fit a two-block-wide opening; the
            // aperture's own width axis is `u = +Z`.
            let mut cells = BTreeMap::new();
            for z in 0..4 {
                cells.insert([0, 0, z], shaft.clone());
            }
            bridge
                .assemble_airship(
                    2,
                    DimId::Overworld.raw(),
                    cells,
                    Some("createaeronautics"),
                    DEFAULT_BLOCK_MASS,
                )
                .expect("a four-block-wide hull assembles");
            bridge
                .upsert_portal_gate(portal_gate(
                    41,
                    DimId::Overworld.raw() as i32,
                    DimId::Nether.raw() as i32,
                    source,
                    [500.0, 70.0, 0.0],
                ))
                .expect("gate accepted");
            let ship = bridge.airships.get_mut(&2).expect("hull");
            ship.pos = [source[0] - 0.3, source[1], source[2]];
            ship.vel = [0.5, 0.0, 0.0];
        }

        let mut bridge = adb_lock();
        bridge.step_portal_crossings(&stepped(2));
        {
            let ship = bridge.airships.get(&2).expect("hull");
            assert_eq!(
                ship.parent_dim,
                DimId::Overworld.raw(),
                "an oversized hull never crosses"
            );
            assert!(
                ship.vel[0] < 0.0,
                "the frame reflects the approach instead of absorbing it: {:?}",
                ship.vel
            );
            assert!(
                ship.pos[0] < source[0] - 0.3,
                "the hull is pushed back out of the opening: {:?}",
                ship.pos
            );
        }
        assert!(
            bridge.straddling_ship(2).is_none(),
            "a hull rejected by the frame carries no straddle record"
        );

        // Ramming it again never gets it through: the frame is a solid wall,
        // not a slower portal.
        for attempt in 0..8 {
            {
                let ship = bridge.airships.get_mut(&2).expect("hull");
                ship.pos = [source[0] - 0.3, source[1], source[2]];
                ship.vel = [0.5, 0.0, 0.0];
            }
            bridge.step_portal_crossings(&stepped(2));
            assert_eq!(
                bridge.airships.get(&2).expect("hull").parent_dim,
                DimId::Overworld.raw(),
                "attempt {attempt}: the portal frame blocks the hull"
            );
        }
    }

    /// A rider's camera crosses the plane on its own tick and keeps the mount.
    #[test]
    #[cfg(feature = "mod-suite")]
    fn mounted_rider_eye_crossing_transfers_without_unmounting() {
        let _guard = crate::world_guard();
        let _reset_adb = ResetAdbGuard::new();
        let rider = 771_003;
        let mut bridge = adb_lock();
        portal_test_ship(&mut bridge, 1, DimId::Overworld);
        // Put the aperture at the rider's eye level on a hull at y = 0, so the
        // segment the camera sweeps crosses the plane dead center.
        let eye_y = f64::from(player_eye_height_for_pose(PlayerEyePose::Standing));
        let source = [100.0, eye_y, 0.0];
        let target = [500.0, eye_y, 0.0];
        bridge
            .upsert_portal_gate(portal_gate(
                41,
                DimId::Overworld.raw() as i32,
                DimId::Nether.raw() as i32,
                source,
                target,
            ))
            .expect("gate accepted");
        assert!(
            bridge.attach_passenger(rider, 1, [0.0, 0.0, 0.0]),
            "the rider is mounted at the hull's center"
        );

        // A tick where the camera stays on the entry side commits nothing.
        bridge.committed_poses.insert(
            1,
            (
                [99.0, 0.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
                [99.7, 0.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ),
        );
        bridge.airships.get_mut(&1).expect("hull").pos = [99.7, 0.0, 0.0];
        bridge.step_portal_crossings(&stepped(1));
        assert!(
            bridge.drain_passenger_portal_transfers().is_empty(),
            "a camera still on the entry side has not crossed"
        );

        // The tick the camera crosses: one commit, carrying the hull.
        bridge.committed_poses.insert(
            1,
            (
                [99.7, 0.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
                [100.2, 0.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ),
        );
        {
            let ship = bridge.airships.get_mut(&1).expect("hull");
            ship.pos = [100.2, 0.0, 0.0];
            ship.vel = [0.5, 0.0, 0.0];
        }
        bridge.step_portal_crossings(&stepped(1));
        let transfers = bridge.drain_passenger_portal_transfers();
        assert_eq!(
            transfers.len(),
            1,
            "exactly one camera commit on the crossing tick: {transfers:?}"
        );
        let transfer = transfers[0];
        assert_eq!(transfer.player_eid, rider);
        assert_eq!(
            transfer.ship_id, 1,
            "the record names the hull so one atomic step can keep the mount"
        );
        assert_eq!(transfer.gate_id, 41);
        assert_eq!(transfer.target_dim, DimId::Nether.raw() as i32);
        assert!(
            (transfer.target_eye[0] - (target[0] + 0.2)).abs() < 1e-9,
            "the eye is mapped through the gate: {:?}",
            transfer.target_eye
        );
        assert!(
            (transfer.target_forward[2] + 1.0).abs() < 1e-9,
            "the carried heading is the hull's mapped one: {:?}",
            transfer.target_forward
        );
        assert!(
            bridge.passengers.contains_key(&rider),
            "a camera crossing never silently unmounts the rider"
        );
        assert_eq!(
            bridge.airships.get(&1).expect("hull").parent_dim,
            DimId::Nether.raw(),
            "the hull stays authoritative and moves with its rider"
        );
    }

    /// A one-way rift lets a hull in and has no way back out.
    #[test]
    #[cfg(feature = "mod-suite")]
    fn one_way_end_gate_allows_entry_and_blocks_the_return_crossing() {
        let _guard = crate::world_guard();
        let _reset_adb = ResetAdbGuard::new();
        let source = [0.0, 70.0, 0.0];
        let target = [300.0, 70.0, 0.0];
        let mut bridge = adb_lock();
        portal_test_ship(&mut bridge, 1, DimId::Overworld);
        bridge
            .upsert_portal_gate(
                portal_gate(
                    9,
                    DimId::Overworld.raw() as i32,
                    DimId::End.raw() as i32,
                    source,
                    target,
                )
                .with_one_way(true),
            )
            .expect("one-way gate accepted");

        {
            let ship = bridge.airships.get_mut(&1).expect("hull");
            ship.pos = [source[0] + 0.06, source[1], source[2]];
            ship.vel = [0.5, 0.0, 0.0];
        }
        bridge.step_portal_crossings(&stepped(1));
        assert_eq!(
            bridge.airships.get(&1).expect("hull").parent_dim,
            DimId::End.raw(),
            "an End-style rift admits the hull"
        );

        // The return leg: the hull drives at the arrival aperture and stays.
        {
            let ship = bridge.airships.get_mut(&1).expect("hull");
            ship.pos = [target[0] + 0.06, source[1], source[2]];
            ship.vel = [-0.5, 0.0, 0.0];
        }
        bridge.step_portal_crossings(&stepped(1));
        assert_eq!(
            bridge.airships.get(&1).expect("hull").parent_dim,
            DimId::End.raw(),
            "a one-way rift has no reverse crossing"
        );
        assert!(
            bridge.straddling_ship(1).is_none(),
            "the return leg never even straddles the rift"
        );
        // The eye rule is the same one-way rule.
        let eye_y = source[1] + f64::from(player_eye_height_for_pose(PlayerEyePose::Standing));
        assert!(
            PassengerEyeCrossing::evaluate_eye_crossing(
                [target[0] + 0.5, eye_y, source[2]],
                [target[0] - 0.5, eye_y, source[2]],
                DimId::End.raw() as i32,
                bridge.portal_links(),
            )
            .is_none(),
            "a rider cannot cross a one-way rift's camera back either"
        );
    }

    /// The production tick runs the portal pass: this is the path the server
    /// calls every tick, not a helper invoked only by tests.
    #[test]
    #[cfg(feature = "mod-suite")]
    fn portal_pass_runs_inside_the_production_tick() {
        let _guard = crate::world_guard();
        let _reset_adb = ResetAdbGuard::new();
        // A custom slot: the production tick reads terrain, and an
        // unregistered dimension is cheap all-air terrain.
        let dim = DimId::from_raw(9);
        let destination = DimId::from_raw(10);
        let source = [100.0, 70.0, 0.0];
        {
            let mut bridge = adb_lock();
            portal_test_ship(&mut bridge, 1, dim);
            bridge
                .upsert_portal_gate(portal_gate(
                    41,
                    dim.raw() as i32,
                    destination.raw() as i32,
                    source,
                    [500.0, 70.0, 0.0],
                ))
                .expect("gate accepted");
            bridge.airships.get_mut(&1).expect("hull").pos =
                [source[0] - 0.3, source[1], source[2]];
        }

        aeronautics_bridge_tick(0.05, 9.81, SEA_LEVEL_AIR_DENSITY);
        let bridge = adb_lock();
        assert!(
            bridge.straddling_ship(1).is_some(),
            "the physics tick itself records the straddle"
        );
    }
}
