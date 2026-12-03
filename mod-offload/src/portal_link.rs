// SPDX-License-Identifier: LGPL-3.0-or-later

//! Mod-agnostic portal coupling: cross-dimensional block-graph edges and
//! straddling rigid-body transfers.
//!
//! A portal is a *spatial link* between two dimensions: a rectangular aperture
//! with an orthonormal plane frame at each end. Everything that needs to reason
//! about "what is on the other side of this rectangle" — a Create shaft that
//! runs into a portal plane, a cog pair straddling it, an Aeronautics airship
//! hull wider than the frame, a passenger whose camera crosses the plane a tick
//! after the ship does — reduces to the two primitives this module owns:
//!
//! * [`PortalLinkTable`] resolves a step across a gate plane
//!   ([`PortalLinkTable::resolve_portal_block_neighbor`]) and enumerates the
//!   portal-bridged cell pairs a block-network rebuild has to add
//!   ([`PortalLinkTable::coupled_block_pairs`]).
//! * [`PortalLinkTable::evaluate_body_crossing`] classifies a rigid body as
//!   [`BodyCrossingOutcome::Clear`], [`BodyCrossingOutcome::Straddling`],
//!   [`BodyCrossingOutcome::Crossed`] or
//!   [`BodyCrossingOutcome::BlockedByPortalFrame`], with the half-space clip
//!   planes and the mirrored pose both the server's two-sided collision and the
//!   client's two-sided GPU clip plane consume directly.
//!
//! ## Transform convention
//!
//! The point/vector map is the mirror-window map `MSP1` renders through: with
//! `B = [u | v | n]` the frame basis and `F_n = diag(1, 1, -1)` the depth flip,
//!
//! ```text
//! L = B_target · F_n · B_sourceᵀ
//! p_target = c_target + scale · L · (p_source − c_source)
//! ```
//!
//! so a point `d` in front of the source plane lands `scale·d` behind the target
//! plane, exactly like `megu-proto`'s `gate_point_to_destination`, and the
//! destination geometry a client draws through the aperture stays
//! depth-consistent with the body the server moves through it. `L` is improper
//! (`det L = −1`) because the aperture is seen from its other side; a body is
//! never mirrored, so the *rigid* rotation used for quaternions and angular
//! velocity is the unique proper rotation that agrees with `L` on the up and
//! forward axes,
//!
//! ```text
//! R = L · diag(−1, 1, 1)
//! ```
//!
//! i.e. the body's lateral axis is re-labelled. [`PortalGateLink::transform_face`]
//! reports both halves of that: the face the axis points at after the crossing
//! (from `L`) and the handedness sign (`+1` when `R` agrees with `L` along that
//! axis, `−1` when the crossing reverses the rotation sense, which is exactly
//! the two lateral faces).
//!
//! ## Scope
//!
//! This module is `mod-offload` code: platform tier, feature-gated out of the
//! vanilla-clean engine, zero dependencies (`mod-offload` has no
//! `[dependencies]`), and free of any mod's vocabulary. It names no block, item,
//! entity or dimension — dimensions are opaque `i32` ids its embedder assigns —
//! so a Create adapter, an Aeronautics sub-world, a Mekanism or AE2 portal, a
//! custom vehicle mod or a WASM mod can all use it without linking each other.
//! See `docs/portal-mod-coupling-architecture.md`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Frame magic for the persisted link table: `b"PLK1"`.
pub const PORTAL_LINK_MAGIC: [u8; 4] = *b"PLK1";

/// Wire version. Only `1` is defined; anything else fails closed.
pub const PORTAL_LINK_VERSION: u8 = 1;

/// Hard cap on live gate links. A link table is rebuilt from the world's own
/// portal frames on load, so a forged frame can never make the decoder allocate
/// an unbounded map.
pub const MAX_PORTAL_LINKS: usize = 1024;

/// Depth, in blocks, a body's centre must travel past a gate plane before the
/// authoritative dimension swap commits. The band is what stops a body that
/// grazes the plane from ping-ponging between dimensions.
pub const DEFAULT_CROSSING_HYSTERESIS: f64 = 0.05;

/// Tolerance for "this axis has unit length", in absolute units.
const UNIT_TOLERANCE: f64 = 1e-6;

/// Tolerance for "these two axes are perpendicular", in absolute units.
const ORTHO_TOLERANCE: f64 = 1e-6;

/// Tolerance for "this vector is axis-aligned", in absolute units. Anything
/// further off answers `None` instead of being rounded onto a neighbour.
const FACE_TOLERANCE: f64 = 1e-9;

/// Tolerance on the aperture edge, so a cell centre exactly on the frame line
/// counts as inside the opening (edge-inclusive, like the gate rectangle in the
/// `MSP1` codec).
const APERTURE_TOLERANCE: f64 = 1e-9;

/// Below this quaternion length the rotation is degenerate.
const QUATERNION_EPSILON: f64 = 1e-9;

/// Half a block: the offset from a cell corner to its centre.
const CELL_HALF: f64 = 0.5;

/// Body-frame convention: `+X` lateral, `+Y` up, `+Z` forward. Re-labelling the
/// lateral axis is the minimal correction that turns the improper portal map
/// into a rigid rotation.
const LATERAL_FLIP: [[f64; 3]; 3] = [[-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// The depth flip `F_n` of the mirror-window map.
const DEPTH_FLIP: [[f64; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]];

/// The clip-plane tuple of a body that is still straddling after its centre
/// crossed: `(arrival clip, mirror dim, mirror pose, entry clip)`.
pub type PostCrossStraddle = (HalfSpaceClip, i32, RigidBodyPose, HalfSpaceClip);

/// Every failure a frame, a link or the `PLK1` codec can produce. Nothing here
/// is recoverable by retrying the same input: all of them mean the caller's
/// portal description is wrong and must not be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortalLinkError {
    /// A field was `NaN` or infinite.
    NonFinite(&'static str),
    /// An axis of a plane frame or of a linear map is not unit length.
    NonUnitAxis(&'static str),
    /// Two axes that must be perpendicular are not.
    NonOrthogonalAxes(&'static str),
    /// `n` is not `u × v`, so the frame is left-handed and the depth flip would
    /// not be a mirror of it.
    LeftHandedFrame,
    /// An aperture half extent or a body half extent is zero, negative or not
    /// finite.
    InvalidExtent(&'static str),
    /// `scale` is not finite and positive.
    InvalidScale,
    /// A clip plane's `keep_normal` is not unit length, so its signed distance
    /// would not be a metric distance.
    InvalidClipNormal,
    /// The table already holds [`MAX_PORTAL_LINKS`] gates.
    TooManyGates {
        /// Links already live.
        count: usize,
        /// The cap.
        max: usize,
    },
    /// The frame did not start with [`PORTAL_LINK_MAGIC`].
    BadMagic,
    /// The frame version byte is not [`PORTAL_LINK_VERSION`].
    UnsupportedVersion(u8),
    /// The frame ended before a declared field did.
    Truncated,
    /// Bytes were left over after the last declared gate record.
    TrailingBytes,
}

impl fmt::Display for PortalLinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NonFinite(field) => write!(f, "non-finite float in {field}"),
            Self::NonUnitAxis(field) => write!(f, "{field} is not unit length"),
            Self::NonOrthogonalAxes(field) => write!(f, "{field} are not perpendicular"),
            Self::LeftHandedFrame => write!(f, "frame axes are left-handed (n != u x v)"),
            Self::InvalidExtent(field) => write!(f, "{field} must be finite and positive"),
            Self::InvalidScale => write!(f, "portal scale must be finite and positive"),
            Self::InvalidClipNormal => write!(f, "clip keep_normal must be unit length"),
            Self::TooManyGates { count, max } => {
                write!(f, "{count} portal links exceeds the {max} link cap")
            }
            Self::BadMagic => write!(f, "bad PLK1 magic"),
            Self::UnsupportedVersion(version) => {
                write!(f, "unsupported PLK1 version {version}")
            }
            Self::Truncated => write!(f, "truncated PLK1 frame"),
            Self::TrailingBytes => write!(f, "trailing bytes after the last PLK1 gate"),
        }
    }
}

impl std::error::Error for PortalLinkError {}

/// One of the three world axes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CardinalAxis {
    /// `+X`.
    X,
    /// `+Y`.
    Y,
    /// `+Z`.
    Z,
}

impl CardinalAxis {
    /// All three axes in canonical order.
    pub const ALL: [Self; 3] = [Self::X, Self::Y, Self::Z];

    /// Index of this axis in a `[f64; 3]`.
    pub fn index(self) -> usize {
        match self {
            Self::X => 0,
            Self::Y => 1,
            Self::Z => 2,
        }
    }

    /// Exact unit vector of the axis.
    pub fn unit(self) -> [f64; 3] {
        match self {
            Self::X => [1.0, 0.0, 0.0],
            Self::Y => [0.0, 1.0, 0.0],
            Self::Z => [0.0, 0.0, 1.0],
        }
    }

    /// The face that points along `+axis`.
    pub fn positive_face(self) -> CardinalFace {
        match self {
            Self::X => CardinalFace::PosX,
            Self::Y => CardinalFace::PosY,
            Self::Z => CardinalFace::PosZ,
        }
    }

    /// The face that points along `-axis`.
    pub fn negative_face(self) -> CardinalFace {
        match self {
            Self::X => CardinalFace::NegX,
            Self::Y => CardinalFace::NegY,
            Self::Z => CardinalFace::NegZ,
        }
    }
}

/// One of the six block faces, with its exact unit vector.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CardinalFace {
    /// `+X`.
    PosX,
    /// `-X`.
    NegX,
    /// `+Y`.
    PosY,
    /// `-Y`.
    NegY,
    /// `+Z`.
    PosZ,
    /// `-Z`.
    NegZ,
}

impl CardinalFace {
    /// All six faces in canonical order.
    pub const ALL: [Self; 6] = [
        Self::PosX,
        Self::NegX,
        Self::PosY,
        Self::NegY,
        Self::PosZ,
        Self::NegZ,
    ];

    /// Exact unit vector of the face.
    pub fn unit(self) -> [f64; 3] {
        let axis = self.axis().unit();
        let sign = f64::from(self.sign());
        [axis[0] * sign, axis[1] * sign, axis[2] * sign]
    }

    /// The axis this face belongs to.
    pub fn axis(self) -> CardinalAxis {
        match self {
            Self::PosX | Self::NegX => CardinalAxis::X,
            Self::PosY | Self::NegY => CardinalAxis::Y,
            Self::PosZ | Self::NegZ => CardinalAxis::Z,
        }
    }

    /// `+1` for a positive face, `-1` for a negative one.
    pub fn sign(self) -> i8 {
        match self {
            Self::PosX | Self::PosY | Self::PosZ => 1,
            Self::NegX | Self::NegY | Self::NegZ => -1,
        }
    }

    /// The face on the other side of the cell.
    pub fn opposite(self) -> Self {
        match self {
            Self::PosX => Self::NegX,
            Self::NegX => Self::PosX,
            Self::PosY => Self::NegY,
            Self::NegY => Self::PosY,
            Self::PosZ => Self::NegZ,
            Self::NegZ => Self::PosZ,
        }
    }
}

/// A 3×3 orthonormal linear map, row-major. Its determinant is `±1`: `+1` for a
/// rotation, `-1` for a rotation composed with one axis reflection (which is
/// what a portal crossing is).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AxisMap {
    rows: [[f64; 3]; 3],
}

impl AxisMap {
    /// The identity map.
    pub const IDENTITY: Self = Self {
        rows: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
    };

    /// A map from its three columns, rejected unless they are orthonormal.
    pub fn from_columns(u: [f64; 3], v: [f64; 3], n: [f64; 3]) -> Result<Self, PortalLinkError> {
        check_unit(u, "map u")?;
        check_unit(v, "map v")?;
        check_unit(n, "map n")?;
        check_orthogonal(u, v, "map u/v")?;
        check_orthogonal(u, n, "map u/n")?;
        check_orthogonal(v, n, "map v/n")?;
        Ok(Self {
            rows: std::array::from_fn(|row| [u[row], v[row], n[row]]),
        })
    }

    /// The identity map.
    pub fn identity() -> Self {
        Self::IDENTITY
    }

    /// The map with `rows` as written. Not validated: for maps composed from
    /// factors that were validated already.
    pub fn layout(rows: [[f64; 3]; 3]) -> Self {
        Self { rows }
    }

    /// The depth flip `F_n = diag(1, 1, -1)`, in frame coordinates.
    pub fn depth_flip() -> Self {
        Self { rows: DEPTH_FLIP }
    }

    /// The body lateral re-label `diag(-1, 1, 1)`.
    pub fn lateral_flip() -> Self {
        Self { rows: LATERAL_FLIP }
    }

    /// The matrix rows.
    pub fn rows(self) -> [[f64; 3]; 3] {
        self.rows
    }

    /// `M · vector`.
    pub fn apply(self, vector: [f64; 3]) -> [f64; 3] {
        std::array::from_fn(|row| {
            self.rows[row][0] * vector[0]
                + self.rows[row][1] * vector[1]
                + self.rows[row][2] * vector[2]
        })
    }

    /// `Mᵀ`, which for an orthonormal map is also `M⁻¹`.
    pub fn transpose(self) -> Self {
        let rows = self.rows;
        Self {
            rows: std::array::from_fn(|row| std::array::from_fn(|column| rows[column][row])),
        }
    }

    /// `self · rhs`.
    pub fn multiply(self, rhs: Self) -> Self {
        let lhs = self.rows;
        let right = rhs.rows;
        Self {
            rows: std::array::from_fn(|row| {
                std::array::from_fn(|column| {
                    (0..3)
                        .map(|inner| lhs[row][inner] * right[inner][column])
                        .sum::<f64>()
                })
            }),
        }
    }

    /// `det(M)`, which is `±1` for an orthonormal map.
    pub fn determinant(self) -> f64 {
        let rows = self.rows;
        rows[0][0] * (rows[1][1] * rows[2][2] - rows[1][2] * rows[2][1])
            - rows[0][1] * (rows[1][0] * rows[2][2] - rows[1][2] * rows[2][0])
            + rows[0][2] * (rows[1][0] * rows[2][1] - rows[1][1] * rows[2][0])
    }

    /// `true` for a rotation, `false` for a rotation composed with a reflection.
    pub fn is_proper(self) -> bool {
        self.determinant() > 0.0
    }

    /// The unique proper rotation that agrees with this map on the up and
    /// forward axes: an improper map has its lateral image re-labelled. This is
    /// the "a body is never mirrored" correction.
    pub fn proper_reading(self) -> Self {
        if self.is_proper() {
            self
        } else {
            self.multiply(Self::lateral_flip())
        }
    }

    /// The axis-aligned image of `face`, plus the axial handedness sign.
    ///
    /// The returned face is where the face's unit vector points after the map.
    /// `None` means the image is not axis-aligned: a shaft turned 45° by a gate
    /// cannot be expressed as a block-graph edge, and rounding it onto the
    /// nearest axis would silently join two unrelated components, so the query
    /// fails closed instead.
    ///
    /// The sign is `+1` when the map's [`Self::proper_reading`] sends the face
    /// the same way as the direction map does, and `-1` when it reverses it. For
    /// a proper map that is always `+1`; for a portal crossing it is `-1` on the
    /// two lateral faces and `+1` on the four up/forward ones, which is exactly
    /// the edge property a gear train has to be told about.
    pub fn transform_face(self, face: CardinalFace) -> Option<(CardinalFace, i8)> {
        let image = self.apply(face.unit());
        let (axis, orientation) = axis_aligned(image)?;
        let target = if orientation > 0 {
            axis.positive_face()
        } else {
            axis.negative_face()
        };
        let axial = self.proper_reading().apply(face.unit());
        let sign = if dot3(axial, image) < 0.0 { -1 } else { 1 };
        Some((target, sign))
    }
}

/// A portal aperture: its centre, an orthonormal in-plane `(u, v)` basis, the
/// outward normal `n = u × v`, and the half extents.
///
/// Every field is public so an embedder can build one straight from the frames
/// it already stores, but nothing inside this module trusts an unvalidated
/// frame: [`Self::validate`] is strict and the link table calls it before it
/// accepts a link.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PortalPlaneFrame {
    /// Aperture centre in the frame's own dimension.
    pub origin: [f64; 3],
    /// Unit in-plane axis; `u × v == n`.
    pub u: [f64; 3],
    /// Unit in-plane axis pointing at the top of the aperture.
    pub v: [f64; 3],
    /// Unit outward normal; `+n` is the approaching side.
    pub n: [f64; 3],
    /// Half the aperture width along `u`, in blocks.
    pub half_u: f64,
    /// Half the aperture height along `v`, in blocks.
    pub half_v: f64,
}

impl PortalPlaneFrame {
    /// A frame whose normal is derived as `u × v`, then validated.
    pub fn new(
        origin: [f64; 3],
        u: [f64; 3],
        v: [f64; 3],
        half_u: f64,
        half_v: f64,
    ) -> Result<Self, PortalLinkError> {
        let frame = Self {
            origin,
            u,
            v,
            n: cross3(u, v),
            half_u,
            half_v,
        };
        frame.validate()?;
        Ok(frame)
    }

    /// Strict validation: finite origin, unit and mutually perpendicular axes,
    /// right-handed `n == u × v`, positive finite half extents.
    pub fn validate(&self) -> Result<(), PortalLinkError> {
        if !self.origin.iter().all(|component| component.is_finite()) {
            return Err(PortalLinkError::NonFinite("frame origin"));
        }
        check_unit(self.u, "frame u")?;
        check_unit(self.v, "frame v")?;
        check_unit(self.n, "frame n")?;
        check_orthogonal(self.u, self.v, "frame u/v")?;
        check_orthogonal(self.u, self.n, "frame u/n")?;
        check_orthogonal(self.v, self.n, "frame v/n")?;
        if dot3(cross3(self.u, self.v), self.n) < 1.0 - UNIT_TOLERANCE {
            return Err(PortalLinkError::LeftHandedFrame);
        }
        check_extent(self.half_u, "half_u")?;
        check_extent(self.half_v, "half_v")?;
        Ok(())
    }

    /// Signed distance of `point` from the plane: positive on the approaching
    /// side, i.e. the side `+n` points at.
    pub fn signed_distance(&self, point: [f64; 3]) -> f64 {
        dot3(sub3(point, self.origin), self.n)
    }

    /// The in-plane `(u, v)` offsets of `point`.
    pub fn offsets(&self, point: [f64; 3]) -> [f64; 2] {
        let local = sub3(point, self.origin);
        [dot3(local, self.u), dot3(local, self.v)]
    }

    /// `true` when an in-plane offset pair is inside the aperture rectangle.
    /// Edge-inclusive, so a cell centred exactly on the frame line counts.
    pub fn contains_offsets(&self, u_offset: f64, v_offset: f64) -> bool {
        u_offset.abs() <= self.half_u + APERTURE_TOLERANCE
            && v_offset.abs() <= self.half_v + APERTURE_TOLERANCE
    }

    /// `true` when `point` lies in the aperture rectangle (at any depth).
    pub fn contains(&self, point: [f64; 3]) -> bool {
        let [u_offset, v_offset] = self.offsets(point);
        self.contains_offsets(u_offset, v_offset)
    }

    /// The `[u | v | n]` basis of this frame.
    pub fn axis_map(&self) -> AxisMap {
        AxisMap::layout(std::array::from_fn(|row| {
            [self.u[row], self.v[row], self.n[row]]
        }))
    }

    /// Where the segment `from → to` crosses the plane, when it crosses from the
    /// approaching side to the far side inside the aperture.
    ///
    /// This is the single crossing predicate the block-neighbour resolver, the
    /// eye-crossing helper and the body evaluator share: a crossing is
    /// `+n → -n` (the direction "walking into the gate") and edge-inclusive in
    /// `(u, v)`.
    pub fn segment_crossing(&self, from: [f64; 3], to: [f64; 3]) -> Option<[f64; 3]> {
        let start = self.signed_distance(from);
        let end = self.signed_distance(to);
        if !start.is_finite() || !end.is_finite() {
            return None;
        }
        let span = start - end;
        if span <= 0.0 {
            return None;
        }
        let t = start / span;
        if !(0.0..=1.0).contains(&t) {
            return None;
        }
        let crossing = [
            from[0] + (to[0] - from[0]) * t,
            from[1] + (to[1] - from[1]) * t,
            from[2] + (to[2] - from[2]) * t,
        ];
        self.contains(crossing).then_some(crossing)
    }
}

/// One gate link: a source aperture, the destination aperture it opens onto, the
/// traversal policy and the size ratio between the two rectangles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PortalGateLink {
    /// Stable gate identity, the key of [`PortalLinkTable`].
    pub gate_id: u64,
    /// Dimension the source aperture lives in.
    pub source_dim: i32,
    /// Dimension seen through the source aperture.
    pub target_dim: i32,
    /// Source aperture plane.
    pub source_frame: PortalPlaneFrame,
    /// Destination aperture plane.
    pub target_frame: PortalPlaneFrame,
    /// `true` for a gate that cannot be traversed back (an End-style rift).
    pub one_way: bool,
    /// Destination size / source size. `1.0` keeps the aperture identical.
    pub scale: f64,
}

impl PortalGateLink {
    /// A validated bidirectional link at `scale == 1.0`.
    pub fn new(
        gate_id: u64,
        source_dim: i32,
        target_dim: i32,
        source_frame: PortalPlaneFrame,
        target_frame: PortalPlaneFrame,
    ) -> Result<Self, PortalLinkError> {
        Self {
            gate_id,
            source_dim,
            target_dim,
            source_frame,
            target_frame,
            one_way: false,
            scale: 1.0,
        }
        .validated()
    }

    fn validated(self) -> Result<Self, PortalLinkError> {
        self.validate()?;
        Ok(self)
    }

    /// The same link with the traversal policy replaced.
    pub fn with_one_way(self, one_way: bool) -> Self {
        Self { one_way, ..self }
    }

    /// The same link with the size ratio replaced, re-validated.
    pub fn with_scale(self, scale: f64) -> Result<Self, PortalLinkError> {
        Self { scale, ..self }.validated()
    }

    /// Both frames, the size ratio, and the dimension pair.
    pub fn validate(&self) -> Result<(), PortalLinkError> {
        self.source_frame.validate()?;
        self.target_frame.validate()?;
        if !self.scale.is_finite() || self.scale <= 0.0 {
            return Err(PortalLinkError::InvalidScale);
        }
        Ok(())
    }

    /// The source aperture basis.
    pub fn source_basis(&self) -> AxisMap {
        self.source_frame.axis_map()
    }

    /// The destination aperture basis.
    pub fn target_basis(&self) -> AxisMap {
        self.target_frame.axis_map()
    }

    /// The mirror-window direction map `L = B_target · F_n · B_sourceᵀ` that the
    /// point and vector transforms use, and that the destination camera math
    /// matches.
    pub fn direction_map(&self) -> AxisMap {
        self.target_basis()
            .multiply(AxisMap::depth_flip())
            .multiply(self.source_basis().transpose())
    }

    /// The proper rigid rotation `R = L · diag(-1, 1, 1)` used for quaternions
    /// and angular velocity, so a body crosses without being mirrored.
    pub fn rigid_map(&self) -> AxisMap {
        self.direction_map().proper_reading()
    }

    /// `point` mapped from the source dimension into the destination one.
    pub fn map_point_forward(&self, point: [f64; 3]) -> [f64; 3] {
        let local = self
            .direction_map()
            .apply(sub3(point, self.source_frame.origin));
        add3(self.target_frame.origin, mul3(local, self.scale))
    }

    /// `point` mapped from the destination dimension back into the source one.
    /// `None` on a one-way gate, which has no reverse.
    pub fn map_point_reverse(&self, point: [f64; 3]) -> Option<[f64; 3]> {
        if self.one_way {
            return None;
        }
        let local = self
            .direction_map()
            .transpose()
            .apply(sub3(point, self.target_frame.origin));
        Some(add3(
            self.source_frame.origin,
            mul3(local, 1.0 / self.scale),
        ))
    }

    /// A direction or velocity mapped into the destination dimension. Lengths
    /// scale with the gate, exactly like point offsets do.
    pub fn map_vector_forward(&self, vector: [f64; 3]) -> [f64; 3] {
        mul3(self.direction_map().apply(vector), self.scale)
    }

    /// A direction or velocity mapped back into the source dimension.
    pub fn map_vector_reverse(&self, vector: [f64; 3]) -> Option<[f64; 3]> {
        if self.one_way {
            return None;
        }
        Some(mul3(
            self.direction_map().transpose().apply(vector),
            1.0 / self.scale,
        ))
    }

    /// An angular velocity transported through the gate. Rotation rates are the
    /// same on both sides (a similarity transform does not change them); the
    /// axis is carried by the proper rigid rotation, so a gear train keeps its
    /// sense across the link.
    pub fn map_angular_velocity_forward(&self, omega: [f64; 3]) -> [f64; 3] {
        self.rigid_map().apply(omega)
    }

    /// An angular velocity carried back through the gate.
    pub fn map_angular_velocity_reverse(&self, omega: [f64; 3]) -> Option<[f64; 3]> {
        if self.one_way {
            return None;
        }
        Some(self.rigid_map().transpose().apply(omega))
    }

    /// An orientation `[x, y, z, w]` carried through the gate and re-normalized.
    /// `None` for a non-finite or zero-length input.
    pub fn map_quaternion_forward(&self, quaternion: [f64; 4]) -> Option<[f64; 4]> {
        let rotation = quat_of_map(self.rigid_map())?;
        let normalized = normalize_quat(quaternion)?;
        normalize_quat(quat_mul(rotation, normalized))
    }

    /// An orientation carried back through the gate.
    pub fn map_quaternion_reverse(&self, quaternion: [f64; 4]) -> Option<[f64; 4]> {
        if self.one_way {
            return None;
        }
        let rotation = quat_of_map(self.rigid_map().transpose())?;
        let normalized = normalize_quat(quaternion)?;
        normalize_quat(quat_mul(rotation, normalized))
    }

    /// The axis-aligned image of `face` plus its handedness sign. See
    /// [`AxisMap::transform_face`].
    pub fn transform_face(&self, face: CardinalFace) -> Option<(CardinalFace, i8)> {
        self.direction_map().transform_face(face)
    }

    /// Project `pose`'s own footprint onto the aperture plane on the requested
    /// side and compare it with the aperture extents.
    ///
    /// The footprint is offset-independent — it is the body's own projected half
    /// extent, not its placement — so the answer says "this hull is wider than
    /// the opening", which is what decides whether it hits the frame.
    pub fn aperture_fit(&self, pose: &RigidBodyPose, reverse: bool) -> ApertureFit {
        let frame = if reverse {
            &self.target_frame
        } else {
            &self.source_frame
        };
        let corners = pose.corners();
        let footprint_u = projected_half_extent(&corners, pose.pos, frame.u);
        let footprint_v = projected_half_extent(&corners, pose.pos, frame.v);
        let excess_u = (footprint_u - frame.half_u).max(0.0);
        let excess_v = (footprint_v - frame.half_v).max(0.0);
        if excess_u > 0.0 || excess_v > 0.0 {
            ApertureFit::BlockedByFrame { excess_u, excess_v }
        } else {
            ApertureFit::Fits
        }
    }
}

/// A rigid body pose in one dimension: where it is, how it moves, which way it
/// faces, and how big it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RigidBodyPose {
    /// Dimension the pose is authoritative in.
    pub dim: i32,
    /// Centre position.
    pub pos: [f64; 3],
    /// Linear velocity, blocks per tick.
    pub vel: [f64; 3],
    /// Angular velocity, radians per tick about the world axes.
    pub omega: [f64; 3],
    /// Orientation as `[x, y, z, w]`, unit length.
    pub quat: [f64; 4],
    /// Half extents of the body's box in its own frame.
    pub half_extents: [f64; 3],
}

impl RigidBodyPose {
    /// An upright, unrotated body with a symmetric box.
    pub fn new(dim: i32, pos: [f64; 3], half_extents: [f64; 3]) -> Result<Self, PortalLinkError> {
        Self {
            dim,
            pos,
            vel: [0.0; 3],
            omega: [0.0; 3],
            quat: [0.0, 0.0, 0.0, 1.0],
            half_extents,
        }
        .validated()
    }

    fn validated(self) -> Result<Self, PortalLinkError> {
        self.validate()?;
        Ok(self)
    }

    /// Finite position/velocity/angular velocity, a unit orientation and
    /// positive finite half extents.
    pub fn validate(&self) -> Result<(), PortalLinkError> {
        for (label, vector) in [
            ("body pos", self.pos),
            ("body vel", self.vel),
            ("body omega", self.omega),
        ] {
            if !vector.iter().all(|component| component.is_finite()) {
                return Err(PortalLinkError::NonFinite(label));
            }
        }
        check_extent(self.half_extents[0], "body half_extents x")?;
        check_extent(self.half_extents[1], "body half_extents y")?;
        check_extent(self.half_extents[2], "body half_extents z")?;
        let quat = normalize_quat(self.quat).ok_or(PortalLinkError::NonFinite("body quat"))?;
        if !close_to(quat[0], self.quat[0], UNIT_TOLERANCE)
            || !close_to(quat[1], self.quat[1], UNIT_TOLERANCE)
            || !close_to(quat[2], self.quat[2], UNIT_TOLERANCE)
            || !close_to(quat[3], self.quat[3], UNIT_TOLERANCE)
        {
            return Err(PortalLinkError::NonUnitAxis("body quat"));
        }
        Ok(())
    }

    /// The eight world-space corners of the oriented box. A degenerate
    /// orientation yields `NaN` corners rather than a silently un-rotated box.
    pub fn corners(&self) -> [[f64; 3]; 8] {
        let signs = [-1.0, 1.0];
        std::array::from_fn(|index| {
            let local = [
                signs[index & 1] * self.half_extents[0],
                signs[(index >> 1) & 1] * self.half_extents[1],
                signs[(index >> 2) & 1] * self.half_extents[2],
            ];
            let rotated = quaternion_apply(self.quat, local).unwrap_or([f64::NAN; 3]);
            add3(self.pos, rotated)
        })
    }

    /// The pose carried through `gate`, with the authoritative dimension, pose,
    /// velocity, angular velocity and orientation all switched atomically.
    pub fn transfer(&self, gate: &PortalGateLink, reverse: bool) -> Option<Self> {
        if reverse {
            Some(Self {
                dim: gate.source_dim,
                pos: gate.map_point_reverse(self.pos)?,
                vel: gate.map_vector_reverse(self.vel)?,
                omega: gate.map_angular_velocity_reverse(self.omega)?,
                quat: gate.map_quaternion_reverse(self.quat)?,
                half_extents: mul3(self.half_extents, 1.0 / gate.scale),
            })
        } else {
            Some(Self {
                dim: gate.target_dim,
                pos: gate.map_point_forward(self.pos),
                vel: gate.map_vector_forward(self.vel),
                omega: gate.map_angular_velocity_forward(self.omega),
                quat: gate.map_quaternion_forward(self.quat)?,
                half_extents: mul3(self.half_extents, gate.scale),
            })
        }
    }
}

/// One side of a two-sided clip: the half space `dot(p - plane_point,
/// keep_normal) >= 0`, in a named dimension.
///
/// The same record feeds the server's half-space collision response and the
/// client's oblique near-plane clip: both want a plane point and a unit normal,
/// and nothing else.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HalfSpaceClip {
    /// Dimension the plane lives in.
    pub dim: i32,
    /// A point on the plane, in `dim`.
    pub plane_point: [f64; 3],
    /// Unit normal of the kept half; `>= 0` along it is kept.
    pub keep_normal: [f64; 3],
}

impl HalfSpaceClip {
    /// A clip preserving the `keep_normal` side of the plane at `plane_point`.
    pub fn new(
        dim: i32,
        plane_point: [f64; 3],
        keep_normal: [f64; 3],
    ) -> Result<Self, PortalLinkError> {
        let clip = Self {
            dim,
            plane_point,
            keep_normal,
        };
        clip.validate()?;
        Ok(clip)
    }

    /// Finite plane point and a unit `keep_normal`.
    pub fn validate(&self) -> Result<(), PortalLinkError> {
        if !self
            .plane_point
            .iter()
            .all(|component| component.is_finite())
        {
            return Err(PortalLinkError::NonFinite("clip plane_point"));
        }
        check_unit(self.keep_normal, "clip keep_normal")
            .map_err(|_| PortalLinkError::InvalidClipNormal)
    }

    /// Metric signed distance; positive on the kept side.
    pub fn signed_distance(&self, point: [f64; 3]) -> f64 {
        dot3(sub3(point, self.plane_point), self.keep_normal)
    }

    /// `true` when `point` is on, or in front of, the plane.
    pub fn keeps(&self, point: [f64; 3]) -> bool {
        self.signed_distance(point) >= 0.0
    }
}

/// Whether a body's own footprint fits through an aperture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ApertureFit {
    /// The projected body fits inside `(half_u, half_v)`.
    Fits,
    /// The body is wider and/or taller than the opening, by exactly this much.
    BlockedByFrame {
        /// How far past `half_u` the body's `u` footprint reaches.
        excess_u: f64,
        /// How far past `half_v` the body's `v` footprint reaches.
        excess_v: f64,
    },
}

/// What a rigid body is doing relative to the gates it overlaps, this tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BodyCrossingOutcome {
    /// Not touching any aperture: no gate constrains this body.
    Clear,
    /// The body spans a gate plane but is wider or taller than the opening, so
    /// it hits the frame instead of clipping through the portal block.
    BlockedByPortalFrame {
        /// Gate the body ran into.
        gate_id: u64,
        /// Extra width past the aperture's `u` half extent.
        excess_u: f64,
        /// Extra height past the aperture's `v` half extent.
        excess_v: f64,
    },
    /// The body spans a gate plane; its centre is still on the entry side, so
    /// both dimensions own half of it.
    Straddling {
        /// Gate the body is caught in.
        gate_id: u64,
        /// `true` when the body is in the gate's destination dimension.
        reverse: bool,
        /// Entry-side clip: keeps the half the body's centre is on.
        primary_clip: HalfSpaceClip,
        /// Dimension the mirrored half lives in.
        mirror_dim: i32,
        /// The body pose mapped into `mirror_dim`.
        mirror_pose: RigidBodyPose,
        /// Mirror-side clip: keeps the mapped half.
        mirror_clip: HalfSpaceClip,
    },
    /// The body's centre crossed the plane by more than the hysteresis margin,
    /// so authority moves to the other dimension now.
    Crossed {
        /// Gate the body crossed.
        gate_id: u64,
        /// `true` when the body travelled destination → source.
        reverse: bool,
        /// The pose with dimension, position, velocity, angular velocity and
        /// orientation already switched.
        new_pose: RigidBodyPose,
        /// Present while part of the body still spans the arrival plane.
        post_cross_straddling: Option<PostCrossStraddle>,
    },
}

/// The neighbouring block a step across a gate plane lands in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PortalBlockNeighbor {
    /// Gate the step crossed.
    pub gate_id: u64,
    /// Dimension the neighbour lives in.
    pub target_dim: i32,
    /// Neighbour cell in `target_dim`.
    pub target_pos: [i32; 3],
    /// Face of `target_pos` the step enters through.
    pub entry_face: CardinalFace,
    /// Handedness of the coupling along the exit axis; `-1` means the block
    /// network has to invert the rotation sense across this edge.
    pub axis_sign: i8,
    /// `true` when the step travelled destination → source.
    pub reverse: bool,
}

/// One portal-bridged cell pair a block-network rebuild must add as an edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PortalBlockCoupling {
    /// Gate bridging the two cells.
    pub gate_id: u64,
    /// Dimension of the near cell.
    pub from_dim: i32,
    /// The near cell.
    pub from_pos: [i32; 3],
    /// Dimension of the far cell.
    pub to_dim: i32,
    /// The far cell.
    pub to_pos: [i32; 3],
    /// Face of `from_pos` the coupling leaves through.
    pub exit_face: CardinalFace,
    /// Face of `to_pos` the coupling enters through.
    pub entry_face: CardinalFace,
    /// Handedness of the coupling along the exit axis.
    pub axis_sign: i8,
    /// `true` when `from_pos` is in the gate's destination dimension.
    pub reverse: bool,
}

/// Where a passenger's camera should be after its crossing tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EyeTransferTarget {
    /// Gate the eye crossed.
    pub gate_id: u64,
    /// Dimension the eye is now in.
    pub target_dim: i32,
    /// The eye position mapped into `target_dim`.
    pub eye: [f64; 3],
    /// `true` when the eye travelled destination → source.
    pub reverse: bool,
}

/// The passenger-side seam of a straddling body.
///
/// A player riding an airship or a train is not part of the vehicle's rigid
/// pose: their camera can cross the gate plane a tick before or after the hull's
/// centre does. This helper answers the one question a `CommitTransfer` needs —
/// "did this eye cross a gate plane this tick, and where does it come out" —
/// without touching the mount attachment, so the vehicle stays authoritative and
/// the passenger's own dimension swap commits on the exact tick that matters.
pub struct PassengerEyeCrossing;

impl PassengerEyeCrossing {
    /// The gate plane `prev_eye → curr_eye` crossed this tick, if any.
    ///
    /// `None` for a segment that crosses no gate of `dim` in the `+n → -n`
    /// direction, crosses outside every aperture, or crosses a one-way gate from
    /// its destination side.
    pub fn evaluate_eye_crossing(
        prev_eye: [f64; 3],
        curr_eye: [f64; 3],
        dim: i32,
        table: &PortalLinkTable,
    ) -> Option<EyeTransferTarget> {
        if !prev_eye.iter().all(|component| component.is_finite())
            || !curr_eye.iter().all(|component| component.is_finite())
        {
            return None;
        }
        for gate in table.gates.values() {
            let forward = gate.source_dim == dim;
            let reverse = !forward && !gate.one_way && gate.target_dim == dim;
            if !forward && !reverse {
                continue;
            }
            let frame = if forward {
                &gate.source_frame
            } else {
                &gate.target_frame
            };
            if frame.segment_crossing(prev_eye, curr_eye).is_none() {
                continue;
            }
            let (target_dim, eye) = if forward {
                (gate.target_dim, gate.map_point_forward(curr_eye))
            } else {
                let Some(mapped) = gate.map_point_reverse(curr_eye) else {
                    continue;
                };
                (gate.source_dim, mapped)
            };
            return Some(EyeTransferTarget {
                gate_id: gate.gate_id,
                target_dim,
                eye,
                reverse,
            });
        }
        None
    }
}

/// The set of live gates, keyed by gate id.
///
/// The backing map is a `BTreeMap` on purpose: every query here answers
/// deterministically regardless of insertion order, so a graph rebuilt from the
/// same cells in a different order produces the same edges.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PortalLinkTable {
    gates: BTreeMap<u64, PortalGateLink>,
}

impl PortalLinkTable {
    /// An empty table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert or replace one gate, validated.
    pub fn upsert_gate(&mut self, link: PortalGateLink) -> Result<(), PortalLinkError> {
        link.validate()?;
        if !self.gates.contains_key(&link.gate_id) && self.gates.len() >= MAX_PORTAL_LINKS {
            return Err(PortalLinkError::TooManyGates {
                count: self.gates.len(),
                max: MAX_PORTAL_LINKS,
            });
        }
        self.gates.insert(link.gate_id, link);
        Ok(())
    }

    /// Drop one gate; `true` when it existed.
    pub fn remove_gate(&mut self, gate_id: u64) -> bool {
        self.gates.remove(&gate_id).is_some()
    }

    /// Drop every gate, e.g. when the world unloads.
    pub fn clear(&mut self) {
        self.gates.clear();
    }

    /// The gate with this id.
    pub fn gate(&self, gate_id: u64) -> Option<&PortalGateLink> {
        self.gates.get(&gate_id)
    }

    /// Every live gate, ascending by gate id.
    pub fn gates(&self) -> impl Iterator<Item = &PortalGateLink> + '_ {
        self.gates.values()
    }

    /// Number of live gates.
    pub fn len(&self) -> usize {
        self.gates.len()
    }

    /// `true` when no gate is live.
    pub fn is_empty(&self) -> bool {
        self.gates.is_empty()
    }

    /// Where one step from `pos` across `exit_face` lands, if that step crosses
    /// an active gate plane inside its aperture.
    ///
    /// The step is the segment between the two block centres, so a gate plane on
    /// a block boundary is crossed exactly once and a plane that misses the
    /// aperture links nothing. Gates are tried in gate-id order and the first
    /// match wins.
    pub fn resolve_portal_block_neighbor(
        &self,
        dim: i32,
        pos: [i32; 3],
        exit_face: CardinalFace,
    ) -> Option<PortalBlockNeighbor> {
        let from = block_center(pos);
        let to = block_center(step_pos(pos, exit_face));
        for gate in self.gates.values() {
            let forward = gate.source_dim == dim;
            let reverse = !forward && !gate.one_way && gate.target_dim == dim;
            if !forward && !reverse {
                continue;
            }
            let frame = if forward {
                &gate.source_frame
            } else {
                &gate.target_frame
            };
            if frame.segment_crossing(from, to).is_none() {
                continue;
            }
            let map = if forward {
                gate.direction_map()
            } else {
                gate.direction_map().transpose()
            };
            let Some((entry_face, axis_sign)) = map.transform_face(exit_face.opposite()) else {
                continue;
            };
            let (target_dim, mapped) = if forward {
                (gate.target_dim, gate.map_point_forward(to))
            } else {
                let Some(mapped) = gate.map_point_reverse(to) else {
                    continue;
                };
                (gate.source_dim, mapped)
            };
            let Some(target_pos) = floor_pos(mapped) else {
                continue;
            };
            return Some(PortalBlockNeighbor {
                gate_id: gate.gate_id,
                target_dim,
                target_pos,
                entry_face,
                axis_sign,
                reverse,
            });
        }
        None
    }

    /// Every portal-bridged pair among `cells`, once each, deterministically.
    ///
    /// `cells` is the graph rebuild's own candidate set: a coupling is emitted
    /// only when both endpoints are cells the caller is rebuilding, so the
    /// result never names a block the graph does not own. Pairs are de-duplicated
    /// by unordered cell pair and returned ascending by `(gate_id, from, to)`.
    pub fn coupled_block_pairs(&self, cells: &[(i32, [i32; 3])]) -> Vec<PortalBlockCoupling> {
        let mut known: BTreeSet<(i32, [i32; 3])> = BTreeSet::new();
        let mut ordered: Vec<(i32, [i32; 3])> = Vec::with_capacity(cells.len());
        for cell in cells {
            if known.insert(*cell) {
                ordered.push(*cell);
            }
        }
        ordered.sort();
        type PortalCellPair = (u64, (i32, [i32; 3]), (i32, [i32; 3]));
        let mut seen: BTreeSet<PortalCellPair> = BTreeSet::new();
        let mut couplings = Vec::new();
        for &(dim, pos) in &ordered {
            for face in CardinalFace::ALL {
                let Some(neighbor) = self.resolve_portal_block_neighbor(dim, pos, face) else {
                    continue;
                };
                let far = (neighbor.target_dim, neighbor.target_pos);
                if !known.contains(&far) {
                    continue;
                }
                let near = (dim, pos);
                let key = if near <= far {
                    (neighbor.gate_id, near, far)
                } else {
                    (neighbor.gate_id, far, near)
                };
                if !seen.insert(key) {
                    continue;
                }
                couplings.push(PortalBlockCoupling {
                    gate_id: neighbor.gate_id,
                    from_dim: dim,
                    from_pos: pos,
                    to_dim: neighbor.target_dim,
                    to_pos: neighbor.target_pos,
                    exit_face: face,
                    entry_face: neighbor.entry_face,
                    axis_sign: neighbor.axis_sign,
                    reverse: neighbor.reverse,
                });
            }
        }
        couplings.sort_by_key(|coupling| {
            (
                coupling.gate_id,
                coupling.from_dim,
                coupling.from_pos,
                coupling.to_dim,
                coupling.to_pos,
            )
        });
        couplings
    }

    /// Classify `pose` against every gate it could be interacting with.
    ///
    /// `hysteresis` is the depth a body's centre must travel past a plane before
    /// the authoritative dimension swap commits; pass
    /// [`DEFAULT_CROSSING_HYSTERESIS`] unless the embedder has its own band. Gates
    /// are tried in gate-id order and the first interaction wins.
    ///
    /// An invalid pose answers [`BodyCrossingOutcome::Clear`]: there is nothing to
    /// couple, and the caller is expected to have run [`RigidBodyPose::validate`]
    /// on the way in.
    pub fn evaluate_body_crossing(
        &self,
        pose: &RigidBodyPose,
        hysteresis: f64,
    ) -> BodyCrossingOutcome {
        if pose.validate().is_err() {
            return BodyCrossingOutcome::Clear;
        }
        let margin = if hysteresis.is_finite() && hysteresis > 0.0 {
            hysteresis
        } else {
            DEFAULT_CROSSING_HYSTERESIS
        };
        let corners = pose.corners();
        for gate in self.gates.values() {
            let forward = pose.dim == gate.source_dim;
            let reverse = !forward && !gate.one_way && pose.dim == gate.target_dim;
            if !forward && !reverse {
                continue;
            }
            let frame = if forward {
                &gate.source_frame
            } else {
                &gate.target_frame
            };
            let depth = depth_bounds(&corners, frame);
            if !depth.spans_plane() || !depth.overlaps_aperture(frame) {
                continue;
            }
            if let ApertureFit::BlockedByFrame { excess_u, excess_v } =
                gate.aperture_fit(pose, reverse)
            {
                return BodyCrossingOutcome::BlockedByPortalFrame {
                    gate_id: gate.gate_id,
                    excess_u,
                    excess_v,
                };
            }
            let arrival_frame = if forward {
                &gate.target_frame
            } else {
                &gate.source_frame
            };
            let center_depth = frame.signed_distance(pose.pos);
            let approach = dot3(pose.vel, frame.n);
            if center_depth <= -margin && approach <= 0.0 {
                let Some(new_pose) = pose.transfer(gate, reverse) else {
                    continue;
                };
                let arrival_depth = depth_bounds(&new_pose.corners(), arrival_frame);
                let post_cross = match new_pose.transfer(gate, !reverse) {
                    Some(mirror_pose) if arrival_depth.spans_plane() => Some((
                        HalfSpaceClip {
                            dim: new_pose.dim,
                            plane_point: arrival_frame.origin,
                            keep_normal: arrival_frame.n,
                        },
                        pose.dim,
                        mirror_pose,
                        HalfSpaceClip {
                            dim: pose.dim,
                            plane_point: frame.origin,
                            keep_normal: frame.n,
                        },
                    )),
                    _ => None,
                };
                return BodyCrossingOutcome::Crossed {
                    gate_id: gate.gate_id,
                    reverse,
                    new_pose,
                    post_cross_straddling: post_cross,
                };
            }
            let Some(mirror_pose) = pose.transfer(gate, reverse) else {
                continue;
            };
            return BodyCrossingOutcome::Straddling {
                gate_id: gate.gate_id,
                reverse,
                primary_clip: HalfSpaceClip {
                    dim: pose.dim,
                    plane_point: frame.origin,
                    keep_normal: frame.n,
                },
                mirror_dim: mirror_pose.dim,
                mirror_pose,
                mirror_clip: HalfSpaceClip {
                    dim: mirror_pose.dim,
                    plane_point: arrival_frame.origin,
                    keep_normal: arrival_frame.n,
                },
            };
        }
        BodyCrossingOutcome::Clear
    }

    /// Serialize every live gate as a `PLK1` frame.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(9 + self.gates.len() * 250);
        out.extend_from_slice(&PORTAL_LINK_MAGIC);
        out.push(PORTAL_LINK_VERSION);
        out.extend_from_slice(&(self.gates.len() as u32).to_be_bytes());
        for gate in self.gates.values() {
            encode_gate(&mut out, gate);
        }
        out
    }

    /// Decode a `PLK1` frame, failing closed on any malformed or out-of-bounds
    /// field.
    pub fn decode(bytes: &[u8]) -> Result<Self, PortalLinkError> {
        let mut cursor = Cursor::new(bytes);
        let magic = cursor.take(4)?;
        if magic != PORTAL_LINK_MAGIC.as_slice() {
            return Err(PortalLinkError::BadMagic);
        }
        let version = cursor.u8()?;
        if version != PORTAL_LINK_VERSION {
            return Err(PortalLinkError::UnsupportedVersion(version));
        }
        let count = cursor.u32()? as usize;
        if count > MAX_PORTAL_LINKS {
            return Err(PortalLinkError::TooManyGates {
                count,
                max: MAX_PORTAL_LINKS,
            });
        }
        let mut table = Self::new();
        for _ in 0..count {
            table.upsert_gate(decode_gate(&mut cursor)?)?;
        }
        if !cursor.is_empty() {
            return Err(PortalLinkError::TrailingBytes);
        }
        Ok(table)
    }
}

/// The projected extent of a body along `axis`, measured from its own centre so
/// it does not depend on where the body sits in the aperture.
fn projected_half_extent(corners: &[[f64; 3]; 8], center: [f64; 3], axis: [f64; 3]) -> f64 {
    corners
        .iter()
        .map(|corner| dot3(sub3(*corner, center), axis).abs())
        .fold(0.0, f64::max)
}

/// A set of corners expressed against one aperture plane.
struct DepthBounds {
    min: f64,
    max: f64,
    u_min: f64,
    u_max: f64,
    v_min: f64,
    v_max: f64,
}

impl DepthBounds {
    /// `true` when the corners straddle the plane.
    fn spans_plane(&self) -> bool {
        self.min < 0.0 && self.max > 0.0
    }

    /// `true` when the corners overlap the aperture rectangle in `(u, v)`.
    fn overlaps_aperture(&self, frame: &PortalPlaneFrame) -> bool {
        self.u_max >= -frame.half_u
            && self.u_min <= frame.half_u
            && self.v_max >= -frame.half_v
            && self.v_min <= frame.half_v
    }
}

fn depth_bounds(corners: &[[f64; 3]; 8], frame: &PortalPlaneFrame) -> DepthBounds {
    let mut bounds = DepthBounds {
        min: f64::INFINITY,
        max: f64::NEG_INFINITY,
        u_min: f64::INFINITY,
        u_max: f64::NEG_INFINITY,
        v_min: f64::INFINITY,
        v_max: f64::NEG_INFINITY,
    };
    for corner in corners {
        let depth = frame.signed_distance(*corner);
        let [u_offset, v_offset] = frame.offsets(*corner);
        bounds.min = bounds.min.min(depth);
        bounds.max = bounds.max.max(depth);
        bounds.u_min = bounds.u_min.min(u_offset);
        bounds.u_max = bounds.u_max.max(u_offset);
        bounds.v_min = bounds.v_min.min(v_offset);
        bounds.v_max = bounds.v_max.max(v_offset);
    }
    bounds
}

/// The centre of a block cell.
fn block_center(pos: [i32; 3]) -> [f64; 3] {
    std::array::from_fn(|axis| f64::from(pos[axis]) + CELL_HALF)
}

/// The neighbouring cell across `face`.
fn step_pos(pos: [i32; 3], face: CardinalFace) -> [i32; 3] {
    let unit = face.unit();
    std::array::from_fn(|axis| pos[axis] + unit[axis] as i32)
}

/// The block cell containing `point`. `None` when it does not exist in the
/// integer lattice this game uses.
fn floor_pos(point: [f64; 3]) -> Option<[i32; 3]> {
    let mut out = [0i32; 3];
    for (slot, component) in out.iter_mut().zip(point) {
        if !component.is_finite() {
            return None;
        }
        let floored = component.floor();
        if floored < f64::from(i32::MIN) || floored > f64::from(i32::MAX) {
            return None;
        }
        *slot = floored as i32;
    }
    Some(out)
}

/// The dominant axis of an axis-aligned vector, with its orientation.
fn axis_aligned(vector: [f64; 3]) -> Option<(CardinalAxis, i8)> {
    if !vector.iter().all(|component| component.is_finite()) {
        return None;
    }
    let mut dominant = CardinalAxis::X;
    for axis in CardinalAxis::ALL {
        if vector[axis.index()].abs() > vector[dominant.index()].abs() {
            dominant = axis;
        }
    }
    let residual = CardinalAxis::ALL
        .iter()
        .filter(|axis| **axis != dominant)
        .map(|axis| vector[axis.index()].abs())
        .fold(0.0, f64::max);
    if residual > FACE_TOLERANCE {
        return None;
    }
    let magnitude = vector[dominant.index()];
    if (magnitude.abs() - 1.0).abs() > FACE_TOLERANCE {
        return None;
    }
    Some((dominant, if magnitude > 0.0 { 1 } else { -1 }))
}

/// A unit-length `[x, y, z, w]` quaternion, or `None` when degenerate.
fn normalize_quat(quaternion: [f64; 4]) -> Option<[f64; 4]> {
    if !quaternion.iter().all(|component| component.is_finite()) {
        return None;
    }
    let length = (quaternion[0] * quaternion[0]
        + quaternion[1] * quaternion[1]
        + quaternion[2] * quaternion[2]
        + quaternion[3] * quaternion[3])
        .sqrt();
    if !(length.is_finite() && length > QUATERNION_EPSILON) {
        return None;
    }
    Some([
        quaternion[0] / length,
        quaternion[1] / length,
        quaternion[2] / length,
        quaternion[3] / length,
    ])
}

/// Hamilton product, `[x, y, z, w]` layout.
fn quat_mul(lhs: [f64; 4], rhs: [f64; 4]) -> [f64; 4] {
    let [ax, ay, az, aw] = lhs;
    let [bx, by, bz, bw] = rhs;
    [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ]
}

/// The rotation quaternion of a proper orthonormal map.
fn quat_of_map(map: AxisMap) -> Option<[f64; 4]> {
    if !map.is_proper() {
        return None;
    }
    let rows = map.rows();
    let trace = rows[0][0] + rows[1][1] + rows[2][2];
    let quaternion = if trace > 0.0 {
        let scale = (trace + 1.0).sqrt() * 2.0;
        [
            (rows[2][1] - rows[1][2]) / scale,
            (rows[0][2] - rows[2][0]) / scale,
            (rows[1][0] - rows[0][1]) / scale,
            0.25 * scale,
        ]
    } else if rows[0][0] > rows[1][1] && rows[0][0] > rows[2][2] {
        let scale = (1.0 + rows[0][0] - rows[1][1] - rows[2][2]).sqrt() * 2.0;
        [
            0.25 * scale,
            (rows[0][1] + rows[1][0]) / scale,
            (rows[0][2] + rows[2][0]) / scale,
            (rows[2][1] - rows[1][2]) / scale,
        ]
    } else if rows[1][1] > rows[2][2] {
        let scale = (1.0 + rows[1][1] - rows[0][0] - rows[2][2]).sqrt() * 2.0;
        [
            (rows[0][1] + rows[1][0]) / scale,
            0.25 * scale,
            (rows[1][2] + rows[2][1]) / scale,
            (rows[0][2] - rows[2][0]) / scale,
        ]
    } else {
        let scale = (1.0 + rows[2][2] - rows[0][0] - rows[1][1]).sqrt() * 2.0;
        [
            (rows[0][2] + rows[2][0]) / scale,
            (rows[1][2] + rows[2][1]) / scale,
            0.25 * scale,
            (rows[1][0] - rows[0][1]) / scale,
        ]
    };
    normalize_quat(quaternion)
}

/// Rotate `vector` by the unit quaternion `quaternion`. `None` when the
/// quaternion is degenerate.
pub fn quaternion_apply(quaternion: [f64; 4], vector: [f64; 3]) -> Option<[f64; 3]> {
    let q = normalize_quat(quaternion)?;
    let axis = [q[0], q[1], q[2]];
    let crossed = cross3(axis, vector);
    let doubled = mul3(crossed, 2.0);
    Some(add3(
        add3(vector, mul3(doubled, q[3])),
        cross3(axis, doubled),
    ))
}

fn check_unit(axis: [f64; 3], label: &'static str) -> Result<(), PortalLinkError> {
    if !axis.iter().all(|component| component.is_finite()) {
        return Err(PortalLinkError::NonFinite(label));
    }
    if (norm3(axis) - 1.0).abs() > UNIT_TOLERANCE {
        return Err(PortalLinkError::NonUnitAxis(label));
    }
    Ok(())
}

fn check_orthogonal(
    first: [f64; 3],
    second: [f64; 3],
    label: &'static str,
) -> Result<(), PortalLinkError> {
    if dot3(first, second).abs() > ORTHO_TOLERANCE {
        return Err(PortalLinkError::NonOrthogonalAxes(label));
    }
    Ok(())
}

fn check_extent(value: f64, label: &'static str) -> Result<(), PortalLinkError> {
    if !value.is_finite() || value <= 0.0 {
        return Err(PortalLinkError::InvalidExtent(label));
    }
    Ok(())
}

fn close_to(left: f64, right: f64, tolerance: f64) -> bool {
    (left - right).abs() <= tolerance
}

fn add3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn mul3(vector: [f64; 3], scale: f64) -> [f64; 3] {
    [vector[0] * scale, vector[1] * scale, vector[2] * scale]
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn norm3(vector: [f64; 3]) -> f64 {
    dot3(vector, vector).sqrt()
}

fn encode_gate(out: &mut Vec<u8>, gate: &PortalGateLink) {
    put_u64(out, gate.gate_id);
    put_i32(out, gate.source_dim);
    put_i32(out, gate.target_dim);
    out.push(u8::from(gate.one_way));
    put_f64(out, gate.scale);
    encode_frame(out, &gate.source_frame);
    encode_frame(out, &gate.target_frame);
}

fn encode_frame(out: &mut Vec<u8>, frame: &PortalPlaneFrame) {
    for value in frame
        .origin
        .iter()
        .chain(&frame.u)
        .chain(&frame.v)
        .chain(&frame.n)
    {
        put_f64(out, *value);
    }
    put_f64(out, frame.half_u);
    put_f64(out, frame.half_v);
}

fn decode_gate(cursor: &mut Cursor<'_>) -> Result<PortalGateLink, PortalLinkError> {
    let gate_id = cursor.u64()?;
    let source_dim = cursor.i32()?;
    let target_dim = cursor.i32()?;
    let one_way = cursor.u8()? != 0;
    let scale = cursor.f64()?;
    let source_frame = decode_frame(cursor)?;
    let target_frame = decode_frame(cursor)?;
    Ok(PortalGateLink {
        gate_id,
        source_dim,
        target_dim,
        source_frame,
        target_frame,
        one_way,
        scale,
    })
}

fn decode_frame(cursor: &mut Cursor<'_>) -> Result<PortalPlaneFrame, PortalLinkError> {
    let origin = cursor.f64x3("frame origin")?;
    let u = cursor.f64x3("frame u")?;
    let v = cursor.f64x3("frame v")?;
    let n = cursor.f64x3("frame n")?;
    let half_u = cursor.f64()?;
    let half_v = cursor.f64()?;
    Ok(PortalPlaneFrame {
        origin,
        u,
        v,
        n,
        half_u,
        half_v,
    })
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn put_i32(out: &mut Vec<u8>, value: i32) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn put_f64(out: &mut Vec<u8>, value: f64) {
    out.extend_from_slice(&value.to_be_bytes());
}

/// Big-endian reader over a `PLK1` frame body.
struct Cursor<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], PortalLinkError> {
        let end = self
            .offset
            .checked_add(count)
            .ok_or(PortalLinkError::Truncated)?;
        let slice = self
            .bytes
            .get(self.offset..end)
            .ok_or(PortalLinkError::Truncated)?;
        self.offset = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, PortalLinkError> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, PortalLinkError> {
        let mut raw = [0u8; 4];
        raw.copy_from_slice(self.take(4)?);
        Ok(u32::from_be_bytes(raw))
    }

    fn u64(&mut self) -> Result<u64, PortalLinkError> {
        let mut raw = [0u8; 8];
        raw.copy_from_slice(self.take(8)?);
        Ok(u64::from_be_bytes(raw))
    }

    fn i32(&mut self) -> Result<i32, PortalLinkError> {
        let mut raw = [0u8; 4];
        raw.copy_from_slice(self.take(4)?);
        Ok(i32::from_be_bytes(raw))
    }

    fn f64(&mut self) -> Result<f64, PortalLinkError> {
        let mut raw = [0u8; 8];
        raw.copy_from_slice(self.take(8)?);
        let value = f64::from_be_bytes(raw);
        if !value.is_finite() {
            return Err(PortalLinkError::NonFinite("decoded float"));
        }
        Ok(value)
    }

    fn f64x3(&mut self, label: &'static str) -> Result<[f64; 3], PortalLinkError> {
        let mut out = [0.0f64; 3];
        for slot in &mut out {
            *slot = self.f64().map_err(|error| match error {
                PortalLinkError::NonFinite(_) => PortalLinkError::NonFinite(label),
                other => other,
            })?;
        }
        Ok(out)
    }

    fn is_empty(&self) -> bool {
        self.offset >= self.bytes.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAC_1_SQRT_2: f64 = std::f64::consts::FRAC_1_SQRT_2;

    fn frame(
        origin: [f64; 3],
        u: [f64; 3],
        v: [f64; 3],
        half_u: f64,
        half_v: f64,
    ) -> PortalPlaneFrame {
        PortalPlaneFrame::new(origin, u, v, half_u, half_v).expect("valid test frame")
    }

    /// A vertical Nether-style gate: source plane `z = 0`, destination `z = 100`,
    /// both framed `u = +X`, `v = +Y`.
    fn vertical_gate() -> PortalGateLink {
        PortalGateLink::new(
            7,
            0,
            1,
            frame([0.5, 0.5, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], 2.0, 3.0),
            frame(
                [0.5, 0.5, 100.0],
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                2.0,
                3.0,
            ),
        )
        .expect("valid gate")
    }

    /// A gate whose destination aperture is turned 90° about `Y`, so `+X` on the
    /// source side frames the destination's `+Z` axis.
    fn rotated_gate() -> PortalGateLink {
        PortalGateLink::new(
            11,
            0,
            2,
            frame([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], 2.0, 3.0),
            frame(
                [0.0, 0.0, 100.0],
                [0.0, 0.0, 1.0],
                [0.0, 1.0, 0.0],
                2.0,
                3.0,
            ),
        )
        .expect("valid gate")
    }

    /// A floor-to-upright one-way End-style gate: `+Y` normal at the source,
    /// upright `-X` normal at the destination.
    fn floor_gate() -> PortalGateLink {
        PortalGateLink::new(
            23,
            0,
            3,
            frame([0.0, 4.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0], 2.0, 2.0),
            frame(
                [100.5, 48.0, 0.5],
                [0.0, 0.0, 1.0],
                [0.0, 1.0, 0.0],
                2.0,
                2.0,
            ),
        )
        .expect("valid gate")
        .with_one_way(true)
    }

    fn body(dim: i32, pos: [f64; 3], vel: [f64; 3]) -> RigidBodyPose {
        RigidBodyPose {
            dim,
            pos,
            vel,
            omega: [0.0, 0.0, 0.0],
            quat: [0.0, 0.0, 0.0, 1.0],
            half_extents: [0.4, 0.4, 0.4],
        }
    }

    fn table_with(gate: PortalGateLink) -> PortalLinkTable {
        let mut table = PortalLinkTable::new();
        table.upsert_gate(gate).expect("valid gate");
        table
    }

    #[test]
    fn vertical_gate_maps_points_vectors_faces_and_spin_both_ways() {
        let gate = vertical_gate();
        assert_eq!(gate.map_point_forward([1.5, 1.5, 0.5]), [1.5, 1.5, 99.5]);
        assert_eq!(
            gate.map_point_reverse([1.5, 1.5, 99.5]),
            Some([1.5, 1.5, 0.5])
        );
        assert_eq!(gate.map_vector_forward([0.0, 0.0, -1.0]), [0.0, 0.0, 1.0]);
        assert_eq!(
            gate.map_vector_reverse([0.0, 0.0, 1.0]),
            Some([0.0, 0.0, -1.0])
        );
        // A vertical shaft keeps its axis and its sense: the mirror reverses the
        // depth axis only, and that is never this shaft's axis.
        assert_eq!(
            gate.map_angular_velocity_forward([0.0, 4.0, 0.0]),
            [0.0, 4.0, 0.0]
        );
        assert_eq!(
            gate.transform_face(CardinalFace::PosY),
            Some((CardinalFace::PosY, 1))
        );
        assert_eq!(
            gate.transform_face(CardinalFace::NegY),
            Some((CardinalFace::NegY, 1))
        );
        assert_eq!(
            gate.transform_face(CardinalFace::PosZ),
            Some((CardinalFace::NegZ, 1))
        );
        assert_eq!(
            gate.transform_face(CardinalFace::NegZ),
            Some((CardinalFace::PosZ, 1))
        );
        // The lateral axis is the one the rigid correction re-labels.
        assert_eq!(
            gate.transform_face(CardinalFace::PosX),
            Some((CardinalFace::PosX, -1))
        );
        assert_eq!(
            gate.transform_face(CardinalFace::NegX),
            Some((CardinalFace::NegX, -1))
        );
        // Identical frames differ by a 180° turn about the up axis.
        let quat = gate
            .map_quaternion_forward([0.0, 0.0, 0.0, 1.0])
            .expect("unit quaternion");
        assert_eq!(quat, [0.0, 1.0, 0.0, 0.0]);
        assert_eq!(
            quaternion_apply(quat, [1.0, 0.0, 0.0]),
            Some([-1.0, 0.0, 0.0])
        );
        assert_eq!(
            quaternion_apply(quat, [0.0, 1.0, 0.0]),
            Some([0.0, 1.0, 0.0])
        );
        assert_eq!(
            quaternion_apply(quat, [0.0, 0.0, 0.0]),
            Some([0.0, 0.0, 0.0])
        );
    }

    #[test]
    fn one_way_gate_keeps_the_forward_map_and_refuses_every_reverse() {
        let gate = vertical_gate().with_one_way(true);
        assert_eq!(gate.map_point_forward([1.5, 1.5, 0.5]), [1.5, 1.5, 99.5]);
        assert_eq!(gate.map_vector_forward([0.0, 0.0, -1.0]), [0.0, 0.0, 1.0]);
        assert_eq!(gate.map_point_reverse([1.5, 1.5, 99.5]), None);
        assert_eq!(gate.map_vector_reverse([0.0, 0.0, 1.0]), None);
        assert_eq!(gate.map_angular_velocity_reverse([0.0, 4.0, 0.0]), None);
        assert_eq!(gate.map_quaternion_reverse([0.0, 0.0, 0.0, 1.0]), None);
        assert_eq!(
            gate.map_quaternion_forward([0.0, 0.0, 0.0, 0.0]),
            None,
            "a zero-length orientation is not a rotation"
        );
    }

    #[test]
    fn rotated_gate_turns_a_posx_shaft_onto_posz_with_exact_orientation() {
        let gate = rotated_gate();
        assert_eq!(
            gate.transform_face(CardinalFace::PosX),
            Some((CardinalFace::PosZ, -1))
        );
        assert_eq!(
            gate.transform_face(CardinalFace::NegX),
            Some((CardinalFace::NegZ, -1))
        );
        assert_eq!(
            gate.transform_face(CardinalFace::PosY),
            Some((CardinalFace::PosY, 1))
        );
        assert_eq!(
            gate.transform_face(CardinalFace::PosZ),
            Some((CardinalFace::PosX, 1))
        );
        assert_eq!(
            gate.map_vector_forward([1.0, 0.0, 0.0]),
            [0.0, 0.0, 1.0],
            "+X carries onto +Z"
        );
        assert_eq!(gate.map_vector_forward([0.0, 0.0, 1.0]), [1.0, 0.0, 0.0]);
        assert_eq!(gate.map_point_forward([0.5, 0.5, 1.0]), [1.0, 0.5, 100.5]);
        // A right-handed spin about +Y stays a right-handed spin about +Y.
        assert_eq!(
            gate.map_angular_velocity_forward([0.0, 2.0, 0.0]),
            [0.0, 2.0, 0.0]
        );
        // The rigid rotation is exactly +90° about +Y.
        let quat = gate
            .map_quaternion_forward([0.0, 0.0, 0.0, 1.0])
            .expect("unit quaternion");
        assert!(close_to(quat[0], 0.0, 1e-12));
        assert!(close_to(quat[1], FRAC_1_SQRT_2, 1e-12));
        assert!(close_to(quat[2], 0.0, 1e-12));
        assert!(close_to(quat[3], FRAC_1_SQRT_2, 1e-12));
        let rotated = quaternion_apply(quat, [1.0, 0.0, 0.0]).expect("unit quaternion");
        assert!(close_to(rotated[0], 0.0, 1e-12));
        assert!(close_to(rotated[1], 0.0, 1e-12));
        assert!(close_to(rotated[2], -1.0, 1e-12));
    }

    #[test]
    fn floor_to_upright_one_way_gate_rotates_gravity_and_rejects_the_return() {
        let gate = floor_gate();
        // Falling straight down into a horizontal rift comes out moving -X.
        assert_eq!(
            gate.map_vector_forward([0.0, -10.0, 0.0]),
            [-10.0, 0.0, 0.0]
        );
        assert_eq!(gate.map_point_forward([0.0, 4.5, 0.0]), [101.0, 48.0, 0.5]);
        assert_eq!(
            gate.transform_face(CardinalFace::PosX),
            Some((CardinalFace::PosZ, -1))
        );
        assert_eq!(
            gate.transform_face(CardinalFace::PosZ),
            Some((CardinalFace::NegY, 1))
        );
        let quat = gate
            .map_quaternion_forward([0.0, 0.0, 0.0, 1.0])
            .expect("unit quaternion");
        let gravity = quaternion_apply(quat, [0.0, -1.0, 0.0]).expect("unit quaternion");
        assert!(close_to(gravity[0], -1.0, 1e-12));
        assert!(close_to(gravity[1], 0.0, 1e-12));
        assert!(close_to(gravity[2], 0.0, 1e-12));
        // One-way: the rift has no return.
        assert_eq!(gate.map_point_reverse([101.0, 48.0, 0.5]), None);
        let table = table_with(gate);
        assert_eq!(
            table.resolve_portal_block_neighbor(3, [0, 0, 0], CardinalFace::NegZ),
            None,
            "the destination dimension has no reverse link"
        );
    }

    #[test]
    fn block_neighbors_link_across_the_plane_and_reject_outside_the_aperture() {
        let table = table_with(vertical_gate());
        let forward = table
            .resolve_portal_block_neighbor(0, [0, 0, 0], CardinalFace::NegZ)
            .expect("the step crosses the source plane");
        assert_eq!(
            forward,
            PortalBlockNeighbor {
                gate_id: 7,
                target_dim: 1,
                target_pos: [0, 0, 100],
                entry_face: CardinalFace::NegZ,
                axis_sign: 1,
                reverse: false,
            }
        );
        // A cell far outside the 2-block half width links nothing.
        assert_eq!(
            table.resolve_portal_block_neighbor(0, [3, 0, 0], CardinalFace::NegZ),
            None
        );
        // A step that does not approach the plane from the front links nothing.
        assert_eq!(
            table.resolve_portal_block_neighbor(0, [0, 0, 0], CardinalFace::PosZ),
            None
        );
        // The reverse traversal lands back in the source dimension.
        let reverse = table
            .resolve_portal_block_neighbor(1, [0, 0, 100], CardinalFace::NegZ)
            .expect("the step crosses the destination plane");
        assert_eq!(
            reverse,
            PortalBlockNeighbor {
                gate_id: 7,
                target_dim: 0,
                target_pos: [0, 0, 0],
                entry_face: CardinalFace::NegZ,
                axis_sign: 1,
                reverse: true,
            }
        );
        // ... and a one-way gate refuses it.
        let one_way = table_with(vertical_gate().with_one_way(true));
        assert_eq!(
            one_way.resolve_portal_block_neighbor(1, [0, 0, 100], CardinalFace::NegZ),
            None
        );
    }

    #[test]
    fn coupled_block_pairs_enumerate_each_bridge_once() {
        let table = table_with(vertical_gate());
        let cells = [(0, [0, 0, 0]), (1, [0, 0, 100])];
        let couplings = table.coupled_block_pairs(&cells);
        assert_eq!(couplings.len(), 1, "one bridge, not one per direction");
        assert_eq!(
            couplings[0],
            PortalBlockCoupling {
                gate_id: 7,
                from_dim: 0,
                from_pos: [0, 0, 0],
                to_dim: 1,
                to_pos: [0, 0, 100],
                exit_face: CardinalFace::NegZ,
                entry_face: CardinalFace::NegZ,
                axis_sign: 1,
                reverse: false,
            }
        );
        // Reversed input order is the same answer: the table is order-free.
        assert_eq!(
            table.coupled_block_pairs(&[(1, [0, 0, 100]), (0, [0, 0, 0])]),
            couplings
        );
        // A cell the graph does not own is not a coupling.
        assert!(table.coupled_block_pairs(&[(0, [0, 0, 0])]).is_empty());
    }

    #[test]
    fn straddling_progression_is_clear_then_dual_clip_then_crossed_then_clear() {
        let table = table_with(vertical_gate());
        // Clear: entirely in front of the plane.
        assert_eq!(
            table.evaluate_body_crossing(&body(0, [0.5, 0.5, 2.0], [0.0, 0.0, -1.0]), 0.05),
            BodyCrossingOutcome::Clear
        );
        // Straddling: the box spans the plane, the centre has not crossed it.
        let straddling =
            table.evaluate_body_crossing(&body(0, [0.5, 0.5, 0.3], [0.0, 0.0, -1.0]), 0.05);
        let BodyCrossingOutcome::Straddling {
            gate_id,
            reverse,
            primary_clip,
            mirror_dim,
            mirror_pose,
            mirror_clip,
        } = straddling
        else {
            panic!("expected a straddling body");
        };
        assert_eq!((gate_id, reverse, mirror_dim), (7, false, 1));
        assert_eq!(primary_clip.dim, 0);
        assert_eq!(primary_clip.plane_point, [0.5, 0.5, 0.0]);
        assert_eq!(primary_clip.keep_normal, [0.0, 0.0, 1.0]);
        assert_eq!(mirror_clip.dim, 1);
        assert_eq!(mirror_clip.plane_point, [0.5, 0.5, 100.0]);
        assert_eq!(mirror_clip.keep_normal, [0.0, 0.0, 1.0]);
        assert_eq!(mirror_pose.dim, 1);
        assert_eq!(mirror_pose.pos, [0.5, 0.5, 99.7]);
        assert_eq!(mirror_pose.vel, [0.0, 0.0, 1.0]);
        // Both clips keep the front half of their own plane and the crossing
        // flips depth, so together they keep complementary halves of the body.
        assert!(primary_clip.keeps([0.5, 0.5, 0.1]));
        assert!(!primary_clip.keeps([0.5, 0.5, -0.1]));
        let gate = *table.gate(7).expect("gate");
        assert!(mirror_clip.keeps(gate.map_point_forward([0.5, 0.5, -0.1])));
        assert!(!mirror_clip.keeps(gate.map_point_forward([0.5, 0.5, 0.1])));

        // Crossed: the centre is past the plane by more than the margin.
        let mut pose = body(0, [0.5, 0.5, -0.0625], [0.0, 0.0, -1.0]);
        pose.omega = [0.0, 3.0, 0.0];
        let crossed = table.evaluate_body_crossing(&pose, 0.05);
        let BodyCrossingOutcome::Crossed {
            gate_id,
            reverse,
            new_pose,
            post_cross_straddling,
        } = crossed
        else {
            panic!("expected a crossing");
        };
        assert_eq!((gate_id, reverse), (7, false));
        assert_eq!(new_pose.dim, 1);
        assert_eq!(new_pose.pos, [0.5, 0.5, 100.0625]);
        assert_eq!(new_pose.vel, [0.0, 0.0, 1.0]);
        assert_eq!(new_pose.omega, [0.0, 3.0, 0.0]);
        assert_eq!(new_pose.quat, [0.0, 1.0, 0.0, 0.0]);
        assert_eq!(new_pose.half_extents, [0.4, 0.4, 0.4]);
        let (arrival_clip, mirror_dim, mirror_pose, entry_clip) =
            post_cross_straddling.expect("the tail is still in the entry dimension");
        assert_eq!(arrival_clip.dim, 1);
        assert_eq!(arrival_clip.plane_point, [0.5, 0.5, 100.0]);
        assert_eq!(arrival_clip.keep_normal, [0.0, 0.0, 1.0]);
        assert_eq!(mirror_dim, 0);
        assert_eq!(mirror_pose.pos, [0.5, 0.5, -0.0625]);
        assert_eq!(entry_clip.dim, 0);
        assert!(arrival_clip.keeps(new_pose.pos));

        // Clear again once the whole body left the entry dimension.
        assert_eq!(
            table.evaluate_body_crossing(&body(1, [0.5, 0.5, 100.6], [0.0, 0.0, 1.0]), 0.05),
            BodyCrossingOutcome::Clear
        );
    }

    #[test]
    fn hysteresis_stops_the_freshly_crossed_body_from_bouncing_back() {
        let table = table_with(vertical_gate());
        let crossed =
            table.evaluate_body_crossing(&body(0, [0.5, 0.5, -0.0625], [0.0, 0.0, -1.0]), 0.05);
        let BodyCrossingOutcome::Crossed { new_pose, .. } = crossed else {
            panic!("expected a crossing");
        };
        // The same body on the next tick must be reported as straddling the
        // arrival plane, never as a second crossing back into the source.
        match table.evaluate_body_crossing(&new_pose, 0.05) {
            BodyCrossingOutcome::Straddling {
                gate_id, reverse, ..
            } => assert_eq!((gate_id, reverse), (7, true)),
            other => panic!("expected straddling, got {other:?}"),
        }
        // A body genuinely walking back in does cross.
        let returning =
            table.evaluate_body_crossing(&body(1, [0.5, 0.5, 99.875], [0.0, 0.0, -1.0]), 0.05);
        let BodyCrossingOutcome::Crossed {
            gate_id,
            reverse,
            new_pose,
            ..
        } = returning
        else {
            panic!("expected a reverse crossing");
        };
        assert_eq!((gate_id, reverse), (7, true));
        assert_eq!(new_pose.dim, 0);
        assert_eq!(new_pose.pos, [0.5, 0.5, 0.125]);
        assert_eq!(new_pose.vel, [0.0, 0.0, 1.0]);
    }

    #[test]
    fn oversized_body_hits_the_portal_frame_with_exact_excess() {
        let gate = vertical_gate();
        let table = table_with(gate);
        let mut wide = body(0, [0.5, 0.5, 0.0], [0.0, 0.0, -1.0]);
        wide.half_extents = [3.0, 1.0, 0.5];
        assert_eq!(
            gate.aperture_fit(&wide, false),
            ApertureFit::BlockedByFrame {
                excess_u: 1.0,
                excess_v: 0.0,
            }
        );
        assert_eq!(
            table.evaluate_body_crossing(&wide, 0.05),
            BodyCrossingOutcome::BlockedByPortalFrame {
                gate_id: 7,
                excess_u: 1.0,
                excess_v: 0.0,
            }
        );
        let mut tall = body(0, [0.5, 0.5, 0.0], [0.0, 0.0, -1.0]);
        tall.half_extents = [1.0, 4.0, 0.5];
        assert_eq!(
            table.evaluate_body_crossing(&tall, 0.05),
            BodyCrossingOutcome::BlockedByPortalFrame {
                gate_id: 7,
                excess_u: 0.0,
                excess_v: 1.0,
            }
        );
        // A ship that fits passes, and an oversized one still far from the plane
        // is simply clear of it.
        assert_eq!(
            gate.aperture_fit(&body(0, [0.5, 0.5, 0.0], [0.0; 3]), false),
            ApertureFit::Fits
        );
        assert_eq!(
            table.evaluate_body_crossing(&body(0, [0.5, 0.5, 40.0], [0.0, 0.0, -1.0]), 0.05),
            BodyCrossingOutcome::Clear
        );
    }

    #[test]
    fn passenger_eye_crossing_fires_on_the_exact_plane_intersection() {
        let table = table_with(vertical_gate());
        let forward = PassengerEyeCrossing::evaluate_eye_crossing(
            [0.5, 0.5, 0.25],
            [0.5, 0.5, -0.25],
            0,
            &table,
        )
        .expect("the eye crossed the source plane");
        assert_eq!(
            forward,
            EyeTransferTarget {
                gate_id: 7,
                target_dim: 1,
                eye: [0.5, 0.5, 100.25],
                reverse: false,
            }
        );
        // Nothing crossed: both samples are on the same side.
        assert_eq!(
            PassengerEyeCrossing::evaluate_eye_crossing(
                [0.5, 0.5, 0.5],
                [0.5, 0.5, 0.25],
                0,
                &table
            ),
            None
        );
        // The eye crossed the plane, but outside the aperture.
        assert_eq!(
            PassengerEyeCrossing::evaluate_eye_crossing(
                [5.5, 0.5, 0.25],
                [5.5, 0.5, -0.25],
                0,
                &table
            ),
            None
        );
        // Reverse: the passenger is riding back out of the destination.
        let reverse = PassengerEyeCrossing::evaluate_eye_crossing(
            [0.5, 0.5, 100.25],
            [0.5, 0.5, 99.75],
            1,
            &table,
        )
        .expect("the eye crossed the destination plane");
        assert_eq!(
            reverse,
            EyeTransferTarget {
                gate_id: 7,
                target_dim: 0,
                eye: [0.5, 0.5, 0.25],
                reverse: true,
            }
        );
        // A one-way gate has no passenger return either.
        let one_way = table_with(vertical_gate().with_one_way(true));
        assert_eq!(
            PassengerEyeCrossing::evaluate_eye_crossing(
                [0.5, 0.5, 100.25],
                [0.5, 0.5, 99.75],
                1,
                &one_way
            ),
            None
        );
    }

    #[test]
    fn degenerate_frames_and_links_are_rejected_fail_closed() {
        assert_eq!(
            PortalPlaneFrame::new(
                [f64::NAN, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                1.0,
                1.0
            ),
            Err(PortalLinkError::NonFinite("frame origin"))
        );
        assert_eq!(
            PortalPlaneFrame::new([0.0; 3], [2.0, 0.0, 0.0], [0.0, 1.0, 0.0], 1.0, 1.0),
            Err(PortalLinkError::NonUnitAxis("frame u"))
        );
        assert_eq!(
            PortalPlaneFrame::new([0.0; 3], [1.0, 0.0, 0.0], [0.0, f64::NAN, 0.0], 1.0, 1.0),
            Err(PortalLinkError::NonFinite("frame v"))
        );
        // Zero, negative and non-finite half extents.
        for extent in [0.0, -1.0, f64::INFINITY] {
            assert_eq!(
                PortalPlaneFrame::new([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], extent, 1.0),
                Err(PortalLinkError::InvalidExtent("half_u")),
                "half extent {extent} must be rejected"
            );
        }
        // A frame assembled field by field is validated on every seam.
        let non_orthogonal = PortalPlaneFrame {
            origin: [0.0; 3],
            u: [1.0, 0.0, 0.0],
            v: [0.0, 1.0, 0.0],
            n: [0.0, 1.0, 0.0],
            half_u: 1.0,
            half_v: 1.0,
        };
        assert_eq!(
            non_orthogonal.validate(),
            Err(PortalLinkError::NonOrthogonalAxes("frame v/n"))
        );
        let left_handed = PortalPlaneFrame {
            origin: [0.0; 3],
            u: [1.0, 0.0, 0.0],
            v: [0.0, 1.0, 0.0],
            n: [0.0, 0.0, -1.0],
            half_u: 1.0,
            half_v: 1.0,
        };
        assert_eq!(
            left_handed.validate(),
            Err(PortalLinkError::LeftHandedFrame)
        );
        // Scale, on a link that is otherwise fine.
        let valid = vertical_gate();
        for scale in [0.0, -2.0, f64::NAN] {
            assert_eq!(
                valid.with_scale(scale),
                Err(PortalLinkError::InvalidScale),
                "scale {scale} must be rejected"
            );
        }
        assert!(valid.with_scale(2.0).is_ok());
        // A rejected gate never reaches the table.
        let mut table = PortalLinkTable::new();
        let broken = PortalGateLink {
            scale: 0.0,
            ..valid
        };
        assert_eq!(
            table.upsert_gate(broken),
            Err(PortalLinkError::InvalidScale)
        );
        assert!(table.is_empty());
        // A non-unit clip normal would stop the signed distance being a metric
        // distance, which is what a GPU clip plane needs.
        assert_eq!(
            HalfSpaceClip::new(0, [0.0; 3], [0.0, 2.0, 0.0]),
            Err(PortalLinkError::InvalidClipNormal)
        );
        assert!(HalfSpaceClip::new(0, [0.0; 3], [0.0, 1.0, 0.0]).is_ok());
        // A body with a non-unit orientation is not a rigid pose.
        let mut tilted = body(0, [0.5, 0.5, 0.0], [0.0; 3]);
        tilted.quat = [0.0, 0.0, 0.0, 2.0];
        assert_eq!(
            table.evaluate_body_crossing(&tilted, 0.05),
            BodyCrossingOutcome::Clear,
            "an invalid pose couples with nothing"
        );
    }

    #[test]
    fn plk1_round_trip_and_malformed_frames_fail_closed() {
        let mut table = PortalLinkTable::new();
        table.upsert_gate(vertical_gate()).expect("valid");
        table
            .upsert_gate(rotated_gate().with_one_way(true))
            .expect("valid");
        table.upsert_gate(floor_gate()).expect("valid");
        let bytes = table.encode();
        assert!(bytes.starts_with(b"PLK1"));
        assert_eq!(bytes[4], PORTAL_LINK_VERSION);
        assert_eq!(PortalLinkTable::decode(&bytes), Ok(table.clone()));

        assert_eq!(
            PortalLinkTable::decode(b""),
            Err(PortalLinkError::Truncated)
        );
        assert_eq!(
            PortalLinkTable::decode(b"PLK2\x01\x00\x00\x00\x00"),
            Err(PortalLinkError::BadMagic)
        );
        let mut wrong_version = bytes.clone();
        wrong_version[4] = 2;
        assert_eq!(
            PortalLinkTable::decode(&wrong_version),
            Err(PortalLinkError::UnsupportedVersion(2))
        );
        let mut truncated = bytes.clone();
        truncated.pop();
        assert_eq!(
            PortalLinkTable::decode(&truncated),
            Err(PortalLinkError::Truncated)
        );
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert_eq!(
            PortalLinkTable::decode(&trailing),
            Err(PortalLinkError::TrailingBytes)
        );
        let mut too_many = bytes.clone();
        too_many[5..9].copy_from_slice(&(MAX_PORTAL_LINKS as u32 + 1).to_be_bytes());
        assert_eq!(
            PortalLinkTable::decode(&too_many),
            Err(PortalLinkError::TooManyGates {
                count: MAX_PORTAL_LINKS + 1,
                max: MAX_PORTAL_LINKS,
            })
        );
        // The first gate record starts at byte 9; its source-frame origin is the
        // first float after gate_id (8) + source_dim (4) + target_dim (4) +
        // one_way (1) + scale (8).
        let mut forged = bytes.clone();
        forged[34..42].copy_from_slice(&f64::NAN.to_be_bytes());
        assert_eq!(
            PortalLinkTable::decode(&forged),
            Err(PortalLinkError::NonFinite("frame origin"))
        );
        // ... and the frame axes are validated after decoding, not trusted.
        let mut sheared = bytes.clone();
        sheared[58..66].copy_from_slice(&2.0f64.to_be_bytes());
        assert_eq!(
            PortalLinkTable::decode(&sheared),
            Err(PortalLinkError::NonUnitAxis("frame u"))
        );
    }

    #[test]
    fn upsert_remove_and_clear_keep_the_table_deterministic() {
        let mut table = PortalLinkTable::new();
        assert!(table.is_empty());
        for gate in [floor_gate(), vertical_gate(), rotated_gate()] {
            table.upsert_gate(gate).expect("valid gate");
        }
        assert_eq!(table.len(), 3);
        let ids: Vec<u64> = table.gates().map(|gate| gate.gate_id).collect();
        assert_eq!(ids, [7, 11, 23], "insertion order must not leak out");
        // Upsert replaces in place.
        table
            .upsert_gate(vertical_gate().with_one_way(true))
            .expect("valid gate");
        assert_eq!(table.len(), 3);
        assert_eq!(table.gate(7).map(|gate| gate.one_way), Some(true));
        assert!(table.remove_gate(11));
        assert!(!table.remove_gate(11));
        assert_eq!(table.len(), 2);
        table.clear();
        assert!(table.is_empty());
        assert_eq!(
            table.encode(),
            vec![b'P', b'L', b'K', b'1', PORTAL_LINK_VERSION, 0, 0, 0, 0]
        );
        assert_eq!(
            PortalLinkTable::decode(&table.encode()),
            Ok(PortalLinkTable::new())
        );
    }

    #[test]
    fn link_capacity_is_bounded_and_replacement_still_works_at_the_cap() {
        let mut table = PortalLinkTable::new();
        let template = vertical_gate();
        for gate_id in 1..=MAX_PORTAL_LINKS as u64 {
            table
                .upsert_gate(PortalGateLink {
                    gate_id,
                    ..template
                })
                .expect("within the cap");
        }
        assert_eq!(table.len(), MAX_PORTAL_LINKS);
        assert_eq!(
            table.upsert_gate(PortalGateLink {
                gate_id: MAX_PORTAL_LINKS as u64 + 1,
                ..template
            }),
            Err(PortalLinkError::TooManyGates {
                count: MAX_PORTAL_LINKS,
                max: MAX_PORTAL_LINKS,
            })
        );
        assert!(table
            .upsert_gate(PortalGateLink {
                gate_id: 1,
                one_way: true,
                ..template
            })
            .is_ok());
        assert_eq!(table.gate(1).map(|gate| gate.one_way), Some(true));
    }

    #[test]
    fn non_axis_aligned_face_answers_none_instead_of_rounding() {
        // A gate whose destination basis is turned 45° about the normal: no
        // block-graph edge can express that, so the query must fail closed.
        let turned = PortalGateLink::new(
            5,
            0,
            1,
            frame([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], 2.0, 2.0),
            frame(
                [0.0, 0.0, 50.0],
                [FRAC_1_SQRT_2, FRAC_1_SQRT_2, 0.0],
                [0.0, 0.0, 1.0],
                2.0,
                2.0,
            ),
        )
        .expect("a turned frame is still orthonormal");
        assert_eq!(turned.transform_face(CardinalFace::PosX), None);
        assert_eq!(turned.transform_face(CardinalFace::PosZ), None);
        // The axis the turn leaves alone still answers.
        assert_eq!(
            turned.transform_face(CardinalFace::PosY),
            Some((CardinalFace::PosZ, 1))
        );
        // A proper map never reverses a face's sense; the depth flip always does
        // on the lateral axis, and the proper reading repairs it.
        assert_eq!(
            AxisMap::identity().transform_face(CardinalFace::NegY),
            Some((CardinalFace::NegY, 1))
        );
        assert!(!AxisMap::depth_flip().is_proper());
        assert!(AxisMap::depth_flip().proper_reading().is_proper());
        assert_eq!(AxisMap::depth_flip().proper_reading().determinant(), 1.0);
        // A 45° turned direction has no cardinal image at all.
        assert_eq!(
            AxisMap::layout([
                [FRAC_1_SQRT_2, -FRAC_1_SQRT_2, 0.0],
                [FRAC_1_SQRT_2, FRAC_1_SQRT_2, 0.0],
                [0.0, 0.0, 1.0],
            ])
            .transform_face(CardinalFace::PosX),
            None
        );
    }
}
