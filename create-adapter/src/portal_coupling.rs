// SPDX-License-Identifier: LGPL-3.0-or-later

//! Create's adapter half of the mod-agnostic portal seam.
//!
//! [`mod_offload::portal_link`] owns the geometry: the gate record, the
//! mirror-window transform, the block-step resolver and the straddling-body
//! classifier. It names no block, no item and no dimension. This module is the
//! other half — the *content-facing* rules that decide which placed Create
//! block a resolved step belongs to, and how much of the rotation sense the
//! gate may keep. See `docs/portal-mod-coupling-architecture.md` for the tier
//! boundary this respects.
//!
//! * A step that leaves an axial face of a kinetic block couples to the block
//!   in the destination cell when that block's own rotation axis is the
//!   transformed face's axis — [`create_portal_kinetic_candidate`].
//! * A pipe couples on any of its six faces; a belt or funnel on the one face
//!   it drives into — [`create_portal_fluid_candidates`],
//!   [`create_portal_logistics_candidates`].
//! * A train or contraption body asks
//!   [`evaluate_contraption_portal_step`] which of the kernel's four crossing
//!   outcomes holds this tick, and gets the clip planes and the mapped pose
//!   from it.
//!
//! ## The one scalar the block graph needs
//!
//! `speed[far] = ratio * speed[near]`, with
//!
//! ```text
//! ratio = gate handedness × splice sign
//! ```
//!
//! The splice sign is the same block-local rule the same-dimension adjacency
//! uses (a powered gearshift inverts, a gearbox port takes its bevel sign), so
//! it is supplied by the factory rather than re-derived here. The handedness
//! is the kernel's `axis_sign`: `-1` means the gate mirrors the rotation sense
//! along the spliced axis, so a coupled gear train must invert on that edge or
//! it visibly counter-rotates across the aperture.
//!
//! ### Why the handedness is always probed on the source side
//!
//! [`PortalLinkTable::resolve_portal_block_neighbor`] reports the sign of
//! `transform_face` on the face it was *entered* through, and the kernel's
//! per-direction probe is not reciprocal: `proper_reading(M⁻¹)` is not
//! `proper_reading(M)⁻¹` when the depth flip does not commute with the frame
//! pair. Enumerating all 576 axis-aligned frame pairs, the two directions
//! disagree on 1 536 of 3 456 probes — 384 of the 576 pairs are affected. A
//! quarter-turned gate is one of them: stepping Overworld → Nether reports
//! `-1` while stepping back through the same pair reports `+1`.
//!
//! Taking each direction's own `axis_sign` would therefore store a different
//! edge scalar depending on which endpoint was placed first, and a save replay
//! (sorted edits) would re-solve to different bits than the live world. This
//! module always re-probes the *source* side through the gate record
//! ([`PortalGateLink::transform_face`]), which is the same expression the
//! forward direction evaluates for the same pair, so both endpoints of an edge
//! compute one scalar by construction.

use mod_offload::portal_link::{
    BodyCrossingOutcome, CardinalAxis, CardinalFace, HalfSpaceClip, PortalBlockNeighbor,
    PortalGateLink, PortalLinkError, PortalLinkTable, RigidBodyPose,
};

use crate::blockstates::CreateBlockRole;
use crate::create_compat::CreateFace;
use crate::factory::{Axis, DimBlockPos};

/// Both ends of one portal-bridged Create cell pair.
///
/// This is the adapter's own vocabulary: a gate id, two cells, and the two
/// faces the step leaves and enters through, so a transport or fluid layer can
/// re-home a crossing line without re-deriving any gate geometry.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PortalCellCoupling {
    /// Gate that bridged the two cells.
    pub gate_id: u64,
    /// Near cell, in the moving block's own dimension.
    pub from: DimBlockPos,
    /// Far cell, in the destination dimension.
    pub to: DimBlockPos,
    /// Face of `from` the step leaves through.
    pub exit_face: CardinalFace,
    /// Face of `to` the step enters through.
    pub entry_face: CardinalFace,
    /// Handedness of the coupling on `to`'s axis; `-1.0` means a coupled gear
    /// train must invert its rotation sense across this edge.
    pub axis_sign: f64,
    /// `true` when the step travelled destination → source.
    pub reverse: bool,
}

/// Everything the cross-gate splice rule needs about one placed Create
/// kinetic block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PortalKineticBlock {
    /// Where the block sits.
    pub pos: DimBlockPos,
    /// The state's rotation axis (`x`/`y`/`z`), as the registry declares it.
    pub axis: Axis,
    /// The block's Create role, which decides how it joins a splice.
    pub role: CreateBlockRole,
    /// The `powered` property (clutch and gearshift read it).
    pub powered: bool,
}

impl PortalKineticBlock {
    /// `true` when the block carries rotation through a face at all: a powered
    /// clutch is the only block that refuses, exactly as the same-dimension
    /// adjacency rule has it.
    fn carries_axial(self) -> bool {
        !matches!(self.role, CreateBlockRole::Clutch if self.powered)
    }

    /// `true` when the block is a powered gearshift, which inverts a splice.
    fn inverts(self) -> bool {
        matches!(self.role, CreateBlockRole::Gearshift) && self.powered
    }
}

/// One cross-gate kinetic splice: the cell pair plus the graph scalar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PortalKineticEdge {
    /// The bridged cells.
    pub coupling: PortalCellCoupling,
    /// `speed[to] = ratio * speed[from]`, handedness and splice sign applied.
    pub ratio: f64,
}

impl PortalKineticEdge {
    /// The `(neighbouring cell, edge ratio)` pair the kinetic graph consumes.
    pub fn into_pair(self) -> (DimBlockPos, f64) {
        (self.coupling.to, self.ratio)
    }
}

/// A Create train or contraption body as the portal seam needs it.
///
/// Positions are the block-centre frame the rest of the adapter uses, half
/// extents are the body's own box, and `quat` is `[x, y, z, w]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContraptionPortalBody {
    /// Dimension the body is authoritative in.
    pub dim: i32,
    /// Body centre.
    pub pos: [f64; 3],
    /// Linear velocity, blocks per tick.
    pub vel: [f64; 3],
    /// Angular velocity, radians per tick.
    pub omega: [f64; 3],
    /// Orientation, `[x, y, z, w]`, unit length.
    pub quat: [f64; 4],
    /// Half extents of the body's box in its own frame.
    pub half_extents: [f64; 3],
}

impl ContraptionPortalBody {
    /// The kernel pose for this body, rejected rather than repaired when any
    /// field is out of contract.
    pub fn pose(&self) -> Result<RigidBodyPose, PortalLinkError> {
        let pose = RigidBodyPose {
            dim: self.dim,
            pos: self.pos,
            vel: self.vel,
            omega: self.omega,
            quat: self.quat,
            half_extents: self.half_extents,
        };
        pose.validate()?;
        Ok(pose)
    }
}

/// The cross-gate splice a step from `near` through `face` forms, if any.
///
/// `face` must be one of the two faces along `near.axis` — an axial splice
/// never leaves sideways. `far` answers the block in the destination cell, and
/// `gearbox_sign` is the adapter's existing bevel-port rule
/// (`create_compat::create_gearbox_transfer_sign`), passed in so this module
/// does not own a second copy of it.
///
/// `None` covers every way the step is not a splice: the block refuses axial
/// rotation, no gate plane is crossed, the destination cell is empty or not
/// aligned with the transformed face, or two bevel ports face each other
/// across the gate (which has no order-independent port rule).
pub fn create_portal_kinetic_candidate<F, G>(
    links: &PortalLinkTable,
    near: PortalKineticBlock,
    face: CardinalFace,
    far: F,
    gearbox_sign: G,
) -> Option<PortalKineticEdge>
where
    F: Fn(DimBlockPos) -> Option<PortalKineticBlock>,
    G: Fn(Axis, CreateFace) -> f64,
{
    if face.axis() != cardinal_axis(near.axis) || !near.carries_axial() {
        return None;
    }
    let neighbor = links.resolve_portal_block_neighbor(
        near.pos.dim,
        [near.pos.x, near.pos.y, near.pos.z],
        face,
    )?;
    let [x, y, z] = neighbor.target_pos;
    let far_block = far(DimBlockPos::new(neighbor.target_dim, x, y, z))?;
    // The destination block has to rotate about the axis the gate turned the
    // step into; anything else is a different network that merely shares a
    // cell.
    if cardinal_axis(far_block.axis) != neighbor.entry_face.axis() || !far_block.carries_axial() {
        return None;
    }
    let gate_sign = canonical_gate_sign(links, &neighbor)?;
    let splice = splice_sign(near, far_block, face, neighbor.entry_face, gearbox_sign)?;
    Some(PortalKineticEdge {
        coupling: PortalCellCoupling {
            gate_id: neighbor.gate_id,
            from: near.pos,
            to: far_block.pos,
            exit_face: face,
            entry_face: neighbor.entry_face,
            axis_sign: gate_sign,
            reverse: neighbor.reverse,
        },
        ratio: gate_sign * splice,
    })
}

/// Every cross-gate splice `near` forms, in `+axis` then `-axis` order.
pub fn create_portal_kinetic_candidates<F, G>(
    links: &PortalLinkTable,
    near: PortalKineticBlock,
    far: F,
    gearbox_sign: G,
) -> Vec<PortalKineticEdge>
where
    F: Fn(DimBlockPos) -> Option<PortalKineticBlock>,
    G: Fn(Axis, CreateFace) -> f64,
{
    let axis = cardinal_axis(near.axis);
    let mut edges = Vec::new();
    for face in [axis.positive_face(), axis.negative_face()] {
        if let Some(edge) = create_portal_kinetic_candidate(links, near, face, &far, &gearbox_sign)
        {
            edges.push(edge);
        }
    }
    edges
}

/// Every fluid cell coupled to `pos` through a gate aperture.
///
/// A Create pipe carries no per-face property — it connects on each open face
/// — so all six are queried. `accepts` is the caller's "is the destination cell
/// a pipe of mine" predicate; a gate that lands on anything else couples
/// nothing.
pub fn create_portal_fluid_candidates(
    links: &PortalLinkTable,
    pos: DimBlockPos,
    accepts: impl Fn(DimBlockPos) -> bool,
) -> Vec<PortalCellCoupling> {
    cell_couplings(links, pos, &CardinalFace::ALL, accepts)
}

/// The logistics cell coupled to `pos` through a gate aperture on `facing`.
///
/// A belt moves items into one face and a funnel acts on one face, so unlike a
/// pipe only the face the block drives into is queried.
pub fn create_portal_logistics_candidates(
    links: &PortalLinkTable,
    pos: DimBlockPos,
    facing: CardinalFace,
    accepts: impl Fn(DimBlockPos) -> bool,
) -> Vec<PortalCellCoupling> {
    cell_couplings(links, pos, &[facing], accepts)
}

/// Classify a train or contraption body against every gate it could be
/// interacting with this tick.
///
/// [`BodyCrossingOutcome::Straddling`] carries both half-space clips and the
/// mirrored pose — one body, two dimensions — and
/// [`BodyCrossingOutcome::Crossed`] carries the authoritative pose with the
/// dimension, position, velocity, angular velocity and orientation already
/// switched, plus the arrival-side clips while part of the body still spans
/// the plane. `Err` means the caller handed in a degenerate body; there is
/// nothing to couple and no repaired pose is invented.
pub fn evaluate_contraption_portal_step(
    links: &PortalLinkTable,
    body: &ContraptionPortalBody,
    hysteresis: f64,
) -> Result<BodyCrossingOutcome, PortalLinkError> {
    Ok(links.evaluate_body_crossing(&body.pose()?, hysteresis))
}

/// The one or two half-space clips `outcome` contributes this tick.
///
/// Empty for [`BodyCrossingOutcome::Clear`] and
/// [`BodyCrossingOutcome::BlockedByPortalFrame`], one for a body that crossed
/// without straddling the arrival plane, two while it still spans a plane.
pub fn contraption_clip_planes(outcome: &BodyCrossingOutcome) -> Vec<HalfSpaceClip> {
    match outcome {
        BodyCrossingOutcome::Clear | BodyCrossingOutcome::BlockedByPortalFrame { .. } => Vec::new(),
        BodyCrossingOutcome::Straddling {
            primary_clip,
            mirror_clip,
            ..
        } => vec![*primary_clip, *mirror_clip],
        BodyCrossingOutcome::Crossed {
            post_cross_straddling,
            ..
        } => match post_cross_straddling {
            Some((arrival_clip, _, _, entry_clip)) => vec![*arrival_clip, *entry_clip],
            None => Vec::new(),
        },
    }
}

/// The sign every direction of a coupling agrees on: the kernel probe on the
/// gate's source side. See the module doc for why the per-direction sign is
/// not used directly.
fn canonical_gate_sign(links: &PortalLinkTable, neighbor: &PortalBlockNeighbor) -> Option<f64> {
    if !neighbor.reverse {
        return Some(f64::from(neighbor.axis_sign));
    }
    let gate: &PortalGateLink = links.gate(neighbor.gate_id)?;
    // `entry_face` is the face of the source-side block the step entered
    // through, which is also the face it leaves through — the aperture and the
    // far cell are on the same side of it.
    gate.transform_face(neighbor.entry_face.opposite())
        .map(|(_, sign)| f64::from(sign))
}

/// The block-local scalar two spliced blocks contribute, matching the
/// same-dimension adjacency rule.
fn splice_sign<G>(
    near: PortalKineticBlock,
    far: PortalKineticBlock,
    exit_face: CardinalFace,
    entry_face: CardinalFace,
    gearbox_sign: G,
) -> Option<f64>
where
    G: Fn(Axis, CreateFace) -> f64,
{
    match (
        near.role == CreateBlockRole::Gearbox,
        far.role == CreateBlockRole::Gearbox,
    ) {
        // Two bevel ports facing each other across a gate have no port rule
        // that survives swapping which one was placed first, so the pair fails
        // closed instead of picking one.
        (true, true) => None,
        (true, false) => Some(gearbox_sign(near.axis, create_face(exit_face))),
        (false, true) => Some(gearbox_sign(far.axis, create_face(entry_face))),
        (false, false) => Some(if near.inverts() != far.inverts() {
            -1.0
        } else {
            1.0
        }),
    }
}

fn cell_couplings(
    links: &PortalLinkTable,
    pos: DimBlockPos,
    faces: &[CardinalFace],
    accepts: impl Fn(DimBlockPos) -> bool,
) -> Vec<PortalCellCoupling> {
    let mut out = Vec::new();
    for &face in faces {
        let Some(neighbor) =
            links.resolve_portal_block_neighbor(pos.dim, [pos.x, pos.y, pos.z], face)
        else {
            continue;
        };
        let [x, y, z] = neighbor.target_pos;
        let to = DimBlockPos::new(neighbor.target_dim, x, y, z);
        if !accepts(to) {
            continue;
        }
        let Some(axis_sign) = canonical_gate_sign(links, &neighbor) else {
            continue;
        };
        out.push(PortalCellCoupling {
            gate_id: neighbor.gate_id,
            from: pos,
            to,
            exit_face: face,
            entry_face: neighbor.entry_face,
            axis_sign,
            reverse: neighbor.reverse,
        });
    }
    out
}

fn cardinal_axis(axis: Axis) -> CardinalAxis {
    match axis {
        Axis::X => CardinalAxis::X,
        Axis::Y => CardinalAxis::Y,
        Axis::Z => CardinalAxis::Z,
    }
}

fn create_face(face: CardinalFace) -> CreateFace {
    match face.axis() {
        CardinalAxis::X if face.sign() > 0 => CreateFace::East,
        CardinalAxis::X => CreateFace::West,
        CardinalAxis::Y if face.sign() > 0 => CreateFace::Up,
        CardinalAxis::Y => CreateFace::Down,
        CardinalAxis::Z if face.sign() > 0 => CreateFace::South,
        CardinalAxis::Z => CreateFace::North,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blockstates::{core_create_registry, CreateBlockRegistry, DEFAULT_BASE_STATE_ID};
    use crate::factory::CreateFactory;
    use mod_offload::kinetic_graph::NetworkStatus;
    use mod_offload::portal_link::{PortalPlaneFrame, DEFAULT_CROSSING_HYSTERESIS};
    use mod_offload::recipe_processor::{Recipe, Resource, ResourceKind, Stack};

    const STRAIGHT_GATE: u64 = 7;
    const ROTATED_GATE: u64 = 8;

    fn approx(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-9,
            "expected {expected}, got {actual}"
        );
    }

    /// A `+Z`/`+Y` aperture basis: `n = u × v = -X`, so a step from the `-X`
    /// side into the plane is the `+n → -n` crossing the resolver requires.
    fn westward_frame(origin: [f64; 3]) -> PortalPlaneFrame {
        PortalPlaneFrame::new(origin, [0.0, 0.0, 1.0], [0.0, 1.0, 0.0], 1.0, 1.5)
            .expect("axis-aligned aperture basis")
    }

    /// Both apertures share one frame, so the depth-mirror map is
    /// `diag(-1, 1, 1)`: an `x` shaft stays an `x` shaft with its rotation
    /// sense inverted.
    fn straight_gate() -> PortalGateLink {
        PortalGateLink::new(
            STRAIGHT_GATE,
            0,
            -1,
            westward_frame([2.0, 64.5, 0.5]),
            westward_frame([2.0, 64.5, 0.5]),
        )
        .expect("valid straight gate")
    }

    /// The same source aperture opening onto a `+Z` aperture in the Nether:
    /// the map swaps `x` and `z`, so an `x` shaft leaves as a `z` shaft.
    fn rotated_gate() -> PortalGateLink {
        let target =
            PortalPlaneFrame::new([0.5, 64.5, 2.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], 1.0, 1.5)
                .expect("axis-aligned aperture basis");
        PortalGateLink::new(
            ROTATED_GATE,
            0,
            -1,
            westward_frame([2.0, 64.5, 0.5]),
            target,
        )
        .expect("valid rotated gate")
    }

    fn water_wheel(registry: &CreateBlockRegistry) -> u32 {
        registry
            .with_property(
                registry
                    .default_state("create:water_wheel")
                    .expect("water wheel state"),
                "facing",
                "east",
            )
            .expect("facing east")
    }

    fn shaft(registry: &CreateBlockRegistry, axis: &str) -> u32 {
        registry
            .with_property(
                registry.default_state("create:shaft").expect("shaft state"),
                "axis",
                axis,
            )
            .expect("shaft axis")
    }

    fn mechanical_press(registry: &CreateBlockRegistry) -> u32 {
        registry
            .with_property(
                registry
                    .default_state("create:mechanical_press")
                    .expect("press state"),
                "facing",
                "east",
            )
            .expect("facing east")
    }

    fn pressing_recipe() -> Recipe {
        Recipe {
            id: 31,
            base_ticks: 4,
            inputs: vec![Stack {
                resource: Resource {
                    kind: ResourceKind::Item,
                    id: 41,
                },
                amount: 1,
            }],
            outputs: vec![Stack {
                resource: Resource {
                    kind: ResourceKind::Item,
                    id: 42,
                },
                amount: 1,
            }],
        }
    }

    /// Overworld water wheel → shaft → gate → Nether shaft → mechanical press.
    struct PortalLine {
        factory: CreateFactory,
        wheel: DimBlockPos,
        overworld_shaft: DimBlockPos,
        nether_shaft: DimBlockPos,
        nether_press: DimBlockPos,
    }

    fn portal_line(gate: Option<PortalGateLink>) -> PortalLine {
        let registry = core_create_registry(DEFAULT_BASE_STATE_ID);
        let (wheel_state, shaft_state, press_state) = (
            water_wheel(&registry),
            shaft(&registry, "x"),
            mechanical_press(&registry),
        );
        let mut factory = CreateFactory::new(registry);
        if let Some(gate) = gate {
            factory.upsert_portal_gate(gate).expect("gate registers");
        }
        let mut line = PortalLine {
            wheel: DimBlockPos::new(0, 0, 64, 0),
            overworld_shaft: DimBlockPos::new(0, 1, 64, 0),
            nether_shaft: DimBlockPos::new(-1, 1, 64, 0),
            nether_press: DimBlockPos::new(-1, 0, 64, 0),
            factory,
        };
        line.factory.place_block(line.wheel, wheel_state);
        line.factory.place_block(line.overworld_shaft, shaft_state);
        line.factory.place_block(line.nether_shaft, shaft_state);
        line.factory.place_block(line.nether_press, press_state);
        line
    }

    #[test]
    fn water_wheel_drives_a_nether_press_through_a_portal() {
        let mut line = portal_line(Some(straight_gate()));

        let overworld = line
            .factory
            .kinetic_solution(line.overworld_shaft)
            .expect("overworld shaft");
        assert_eq!(overworld.status, NetworkStatus::Running);
        assert_eq!(overworld.speed, 8.0, "the wheel drives its own side");

        let nether = line
            .factory
            .kinetic_solution(line.nether_press)
            .expect("nether press");
        assert_eq!(
            nether.status,
            NetworkStatus::Running,
            "the gate carries rotation into the Nether"
        );
        assert_eq!(
            nether.speed, -8.0,
            "a mirror gate inverts the spliced rotation sense"
        );
        assert_eq!(nether.capacity, 256.0, "the wheel's capacity crosses too");
        assert_eq!(nether.load, 64.0, "8 SU/RPM press load at 8 RPM");
        assert_eq!(
            nether.component,
            line.factory
                .kinetic_solution(line.wheel)
                .expect("wheel")
                .component,
            "one component spans both dimensions"
        );

        // A real pressing cycle completes on the far side of the gate.
        let recipe = pressing_recipe();
        let (input, output) = (recipe.inputs[0], recipe.outputs[0]);
        let press = line.nether_press;
        line.factory
            .add_processor(press, 20, 4, 4, vec![recipe])
            .expect("press registers");
        line.factory
            .insert_processor_ingredient(press, 20, input)
            .expect("ingot loads");
        for tick in 1..=16 {
            line.factory.step_tick(tick, 16, None).expect("clean tick");
        }
        assert_eq!(
            line.factory
                .extract_processor_product(press, 20, output)
                .expect("product extracts"),
            1,
            "the Nether press pressed a plate on cross-gate RPM"
        );
    }

    #[test]
    fn ninety_degree_gate_turns_an_x_shaft_into_a_z_shaft() {
        let registry = core_create_registry(DEFAULT_BASE_STATE_ID);
        let (wheel_state, shaft_x, shaft_z) = (
            water_wheel(&registry),
            shaft(&registry, "x"),
            shaft(&registry, "z"),
        );
        let mut factory = CreateFactory::new(registry);
        factory
            .upsert_portal_gate(rotated_gate())
            .expect("rotated gate registers");
        let wheel = DimBlockPos::new(0, 0, 64, 0);
        let overworld_shaft = DimBlockPos::new(0, 1, 64, 0);
        let nether_shaft = DimBlockPos::new(-1, 0, 64, 2);
        factory.place_block(wheel, wheel_state);
        factory.place_block(overworld_shaft, shaft_x);
        factory.place_block(nether_shaft, shaft_z);

        assert_eq!(
            factory
                .kinetic_solution(overworld_shaft)
                .expect("overworld shaft")
                .speed,
            8.0
        );
        let far = factory
            .kinetic_solution(nether_shaft)
            .expect("nether shaft");
        assert_eq!(
            far.status,
            NetworkStatus::Running,
            "the destination cell rotates about the transformed face's axis"
        );
        assert_eq!(
            far.speed, -8.0,
            "the gate's handedness survives the quarter turn"
        );

        // Same cell, same gate, a `z`-gate's destination holding an `x` shaft
        // instead: the axes do not meet, so nothing couples.
        let registry = core_create_registry(DEFAULT_BASE_STATE_ID);
        let (wheel_state, shaft_x) = (water_wheel(&registry), shaft(&registry, "x"));
        let mut crossed = CreateFactory::new(registry);
        crossed
            .upsert_portal_gate(rotated_gate())
            .expect("rotated gate registers");
        crossed.place_block(wheel, wheel_state);
        crossed.place_block(overworld_shaft, shaft_x);
        crossed.place_block(nether_shaft, shaft_x);
        assert_eq!(
            crossed
                .kinetic_solution(nether_shaft)
                .expect("nether shaft")
                .status,
            NetworkStatus::Unpowered,
            "an axis that does not match the transformed face never links"
        );
    }

    #[test]
    fn cross_gate_handedness_does_not_depend_on_placement_order() {
        // The edge scalar is stored by whichever endpoint was placed second, so
        // the two directions have to agree. With the kernel's per-direction
        // `axis_sign` they do not for a quarter-turned gate — `-1` on the way
        // out, `+1` on the way back — and this is the test that catches it.
        let registry = core_create_registry(DEFAULT_BASE_STATE_ID);
        let (wheel_state, shaft_x, shaft_z) = (
            water_wheel(&registry),
            shaft(&registry, "x"),
            shaft(&registry, "z"),
        );
        let wheel = DimBlockPos::new(0, 0, 64, 0);
        let overworld_shaft = DimBlockPos::new(0, 1, 64, 0);
        let nether_shaft = DimBlockPos::new(-1, 0, 64, 2);

        let mut out_first = CreateFactory::new(registry.clone());
        out_first
            .upsert_portal_gate(rotated_gate())
            .expect("gate registers");
        out_first.place_block(wheel, wheel_state);
        out_first.place_block(overworld_shaft, shaft_x);
        out_first.place_block(nether_shaft, shaft_z);

        let mut back_first = CreateFactory::new(registry);
        back_first
            .upsert_portal_gate(rotated_gate())
            .expect("gate registers");
        back_first.place_block(wheel, wheel_state);
        back_first.place_block(nether_shaft, shaft_z);
        back_first.place_block(overworld_shaft, shaft_x);

        for factory in [&out_first, &back_first] {
            let far = factory
                .kinetic_solution(nether_shaft)
                .expect("nether shaft");
            assert_eq!(far.status, NetworkStatus::Running);
            assert_eq!(
                far.speed, -8.0,
                "both edit orders store the same edge scalar"
            );
            assert_eq!(
                factory
                    .kinetic_solution(overworld_shaft)
                    .expect("overworld shaft")
                    .speed,
                8.0
            );
        }
    }

    #[test]
    fn removing_the_gate_unlinks_the_nether_machine() {
        let mut line = portal_line(Some(straight_gate()));
        let press = line.nether_press;
        assert_eq!(
            line.factory.kinetic_solution(press).expect("press").speed,
            -8.0
        );

        let diffs = line.factory.remove_portal_gate(STRAIGHT_GATE);
        let press_diff = diffs
            .iter()
            .find(|tag| tag.pos == press)
            .expect("the far machine reports its unpowering");
        assert_eq!(press_diff.speed_rpm, 0.0);
        assert!(!press_diff.overstressed);

        assert_eq!(
            line.factory.kinetic_solution(press).expect("press").status,
            NetworkStatus::Unpowered
        );
        assert_eq!(
            line.factory
                .kinetic_solution(line.nether_shaft)
                .expect("nether shaft")
                .status,
            NetworkStatus::Unpowered
        );
        let wheel = line.factory.kinetic_solution(line.wheel).expect("wheel");
        assert_eq!(
            wheel.status,
            NetworkStatus::Running,
            "the wheel keeps turning on its own side"
        );
        assert_eq!(wheel.speed, 8.0);

        // Re-registering the same gate relinks the two sides exactly once.
        line.factory
            .upsert_portal_gate(straight_gate())
            .expect("gate re-registers");
        assert_eq!(
            line.factory.kinetic_solution(press).expect("press").speed,
            -8.0
        );
    }

    #[test]
    fn registering_a_gate_after_placement_links_both_sides() {
        let mut line = portal_line(None);
        let press = line.nether_press;
        assert_eq!(
            line.factory.kinetic_solution(press).expect("press").status,
            NetworkStatus::Unpowered,
            "without a gate the Nether half is its own network"
        );
        assert!(line.factory.portal_links().is_empty());

        let diffs = line
            .factory
            .upsert_portal_gate(straight_gate())
            .expect("gate registers");
        assert!(
            diffs.iter().any(|tag| tag.pos == press),
            "the newly linked machine reports its new RPM"
        );
        assert_eq!(
            line.factory.kinetic_solution(press).expect("press").speed,
            -8.0,
            "registering the gate powers the blocks already standing there"
        );
        assert_eq!(line.factory.portal_links().len(), 1);
        assert!(line.factory.portal_links().gate(STRAIGHT_GATE).is_some());
    }

    #[test]
    fn without_a_gate_coincident_coordinates_never_link() {
        let line = portal_line(None);
        let overworld = line
            .factory
            .kinetic_solution(line.overworld_shaft)
            .expect("overworld shaft");
        let nether = line
            .factory
            .kinetic_solution(line.nether_shaft)
            .expect("nether shaft");
        assert_eq!(
            nether.status,
            NetworkStatus::Unpowered,
            "rotation does not cross dimensions on its own"
        );
        assert_ne!(
            nether.component, overworld.component,
            "a foreign dimension is its own network"
        );
        assert_eq!(overworld.speed, 8.0);
    }

    #[test]
    fn pipes_and_belts_couple_through_a_gate_aperture() {
        let mut links = PortalLinkTable::new();
        links.upsert_gate(straight_gate()).expect("gate registers");
        let overworld_pipe = DimBlockPos::new(0, 1, 64, 0);
        let nether_pipe = DimBlockPos::new(-1, 1, 64, 0);

        let pipes =
            create_portal_fluid_candidates(&links, overworld_pipe, |cell| cell == nether_pipe);
        assert_eq!(pipes.len(), 1, "a pipe probes all six faces, one crosses");
        let pipe = pipes[0];
        assert_eq!(pipe.gate_id, STRAIGHT_GATE);
        assert_eq!(pipe.to, nether_pipe);
        assert_eq!(pipe.exit_face, CardinalFace::PosX);
        assert_eq!(pipe.entry_face, CardinalFace::PosX);
        assert_eq!(pipe.axis_sign, -1.0);
        assert!(!pipe.reverse);
        assert!(
            create_portal_fluid_candidates(&links, overworld_pipe, |_| false).is_empty(),
            "a gate landing on a non-pipe couples nothing"
        );

        assert_eq!(
            create_portal_logistics_candidates(
                &links,
                overworld_pipe,
                CardinalFace::PosX,
                |cell| { cell == nether_pipe }
            )
            .len(),
            1,
            "a belt or funnel couples on the face it drives into"
        );
        assert!(create_portal_logistics_candidates(
            &links,
            overworld_pipe,
            CardinalFace::NegX,
            |cell| { cell == nether_pipe }
        )
        .is_empty());

        // The reverse side normalises onto the handedness the forward side
        // computes, so a line rebuilt from either endpoint stores one scalar.
        // A quarter-turned gate is the discriminating case: its own reverse
        // probe reports `+1` for this pair.
        let mut rotated = PortalLinkTable::new();
        rotated.upsert_gate(rotated_gate()).expect("gate registers");
        let far_cell = DimBlockPos::new(0, 1, 64, 0);
        let back =
            create_portal_fluid_candidates(&rotated, DimBlockPos::new(-1, 0, 64, 2), |cell| {
                cell == far_cell
            });
        assert_eq!(back.len(), 1);
        assert!(back[0].reverse);
        assert_eq!(
            back[0].axis_sign, -1.0,
            "the source-side probe, not the reverse direction's own sign"
        );
        assert_eq!(back[0].to, far_cell);
    }

    #[test]
    fn a_contraption_straddles_then_crosses_the_gate() {
        let mut links = PortalLinkTable::new();
        links.upsert_gate(straight_gate()).expect("gate registers");
        let body = ContraptionPortalBody {
            dim: 0,
            pos: [1.6, 64.5, 0.5],
            vel: [0.4, 0.0, 0.0],
            omega: [0.0, 0.0, 0.0],
            quat: [0.0, 0.0, 0.0, 1.0],
            half_extents: [0.5, 0.5, 0.5],
        };

        let outcome = evaluate_contraption_portal_step(&links, &body, DEFAULT_CROSSING_HYSTERESIS)
            .expect("valid body");
        let BodyCrossingOutcome::Straddling {
            gate_id,
            reverse,
            primary_clip,
            mirror_dim,
            mirror_pose,
            mirror_clip,
        } = outcome
        else {
            panic!("expected a straddling body, got {outcome:?}");
        };
        assert_eq!(gate_id, STRAIGHT_GATE);
        assert!(!reverse);
        assert_eq!(primary_clip.dim, 0);
        assert!(
            primary_clip.keeps(body.pos),
            "the entry clip keeps the half the centre is on"
        );
        assert_eq!(mirror_dim, -1);
        assert_eq!(mirror_clip.dim, -1);
        approx(mirror_pose.pos[0], 2.4);
        approx(mirror_pose.pos[1], 64.5);
        approx(mirror_pose.pos[2], 0.5);
        assert!(
            !mirror_clip.keeps(mirror_pose.pos),
            "the arrival clip drops the mirrored bulk and keeps the crossed sliver"
        );
        assert_eq!(
            contraption_clip_planes(&outcome).len(),
            2,
            "a straddling body needs both clip planes"
        );

        // The centre travels past the plane by more than the hysteresis band,
        // so authority moves to the destination dimension.
        let crossing = ContraptionPortalBody {
            pos: [2.3, 64.5, 0.5],
            ..body
        };
        let outcome =
            evaluate_contraption_portal_step(&links, &crossing, DEFAULT_CROSSING_HYSTERESIS)
                .expect("valid body");
        let BodyCrossingOutcome::Crossed {
            gate_id,
            reverse,
            new_pose,
            post_cross_straddling,
        } = outcome
        else {
            panic!("expected a crossing body, got {outcome:?}");
        };
        assert_eq!(gate_id, STRAIGHT_GATE);
        assert!(!reverse);
        assert_eq!(new_pose.dim, -1, "authority moves to the Nether");
        approx(new_pose.pos[0], 1.7);
        approx(new_pose.pos[1], 64.5);
        approx(new_pose.pos[2], 0.5);
        approx(new_pose.vel[0], -0.4);
        assert_eq!(new_pose.half_extents, [0.5, 0.5, 0.5]);

        let (arrival_clip, mirror_dim, mirror_pose, entry_clip) =
            post_cross_straddling.expect("the body still spans the arrival plane");
        assert_eq!(arrival_clip.dim, -1);
        assert_eq!(mirror_dim, 0);
        approx(mirror_pose.pos[0], 2.3);
        assert_eq!(entry_clip.dim, 0);

        // A body nowhere near the aperture touches no gate at all.
        let clear = ContraptionPortalBody {
            pos: [12.0, 64.5, 0.5],
            ..body
        };
        let outcome = evaluate_contraption_portal_step(&links, &clear, DEFAULT_CROSSING_HYSTERESIS)
            .expect("valid body");
        assert_eq!(outcome, BodyCrossingOutcome::Clear);
        assert!(contraption_clip_planes(&outcome).is_empty());
    }

    #[test]
    fn a_degenerate_contraption_body_is_rejected_not_repaired() {
        let mut links = PortalLinkTable::new();
        links.upsert_gate(straight_gate()).expect("gate registers");
        let broken = ContraptionPortalBody {
            dim: 0,
            pos: [f64::NAN, 64.5, 0.5],
            vel: [0.0; 3],
            omega: [0.0; 3],
            quat: [0.0, 0.0, 0.0, 1.0],
            half_extents: [0.5, 0.5, 0.5],
        };
        assert!(
            evaluate_contraption_portal_step(&links, &broken, DEFAULT_CROSSING_HYSTERESIS).is_err()
        );
    }

    #[test]
    fn a_powered_clutch_refuses_the_splice_across_a_gate() {
        let mut links = PortalLinkTable::new();
        links.upsert_gate(straight_gate()).expect("gate registers");
        let overworld = DimBlockPos::new(0, 1, 64, 0);
        let nether = DimBlockPos::new(-1, 1, 64, 0);
        let clutch = PortalKineticBlock {
            pos: overworld,
            axis: Axis::X,
            role: CreateBlockRole::Clutch,
            powered: true,
        };
        let shaft = PortalKineticBlock {
            pos: nether,
            axis: Axis::X,
            role: CreateBlockRole::Shaft,
            powered: false,
        };
        assert!(!clutch.carries_axial());
        assert!(
            create_portal_kinetic_candidate(
                &links,
                clutch,
                CardinalFace::PosX,
                |_| Some(shaft),
                |_, _| { 1.0 }
            )
            .is_none(),
            "a powered clutch carries no rotation through the gate"
        );
        assert!(
            create_portal_kinetic_candidate(
                &links,
                shaft,
                CardinalFace::PosX,
                |_| Some(clutch),
                |_, _| { 1.0 }
            )
            .is_none(),
            "and a clutch on the far side refuses it just the same"
        );
        let near_shaft = PortalKineticBlock {
            pos: overworld,
            ..shaft
        };
        let edge = create_portal_kinetic_candidate(
            &links,
            near_shaft,
            CardinalFace::PosX,
            |_| Some(shaft),
            |_, _| 1.0,
        )
        .expect("two shafts never refuse");
        assert_eq!(edge.into_pair(), (nether, -1.0));
    }
}
