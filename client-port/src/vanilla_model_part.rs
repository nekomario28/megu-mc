// SPDX-License-Identifier: LGPL-3.0-or-later
//! Data-driven Vanilla 1.21.1 entity model compiler + setupAnim evaluator.
use crate::entity_rig::{EntityRigPose, EntityRigSpec};
use crate::vanilla_plus_3d::{with_quad_alpha, ExtrudedMesh, ExtrudedQuad, MAX_UPGRADE_QUADS};
use megu_core::json::{parse_json_with_limits, JsonLimits, JsonValue};
use std::collections::BTreeMap;
use std::f32::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PartPose {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub x_rot: f32,
    pub y_rot: f32,
    pub z_rot: f32,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CubeDef {
    pub u: i32,
    pub v: i32,
    pub origin: [f32; 3],
    pub dim: [f32; 3],
    pub grow: [f32; 3],
    pub mirror: bool,
    pub tex_scale: [f32; 2],
    pub visible_faces: u8,
}
#[derive(Clone, Debug, PartialEq)]
pub struct VanillaPart {
    pub pose: PartPose,
    pub cubes: Vec<CubeDef>,
    pub children: BTreeMap<String, VanillaPart>,
    pub visible: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub struct VanillaLayer {
    pub tex_w: u16,
    pub tex_h: u16,
    pub root: VanillaPart,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VanillaEntityModelCatalog {
    pub layers: BTreeMap<String, VanillaLayer>,
}
impl VanillaEntityModelCatalog {
    pub fn parse_json(text: &str) -> Result<Self, String> {
        let doc = parse_json_with_limits(text, JsonLimits::default(), true)
            .map_err(|e| format!("entity model catalog JSON: {e}"))?;
        let listed = doc
            .get("layers")
            .and_then(JsonValue::as_object)
            .ok_or_else(|| "entity model catalog has no layers object".to_owned())?;
        let mut layers = BTreeMap::new();
        for (key, value) in listed {
            layers.insert(key.clone(), parse_layer(value, key)?);
        }
        Ok(Self { layers })
    }
    pub fn load_from_path(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("read entity model catalog {}: {e}", path.display()))?;
        Self::parse_json(&text)
    }
    pub fn layer(&self, key: &str) -> Option<&VanillaLayer> {
        self.layers.get(key)
    }
}
fn required<'a>(node: &'a JsonValue, key: &str, at: &str) -> Result<&'a JsonValue, String> {
    node.get(key).ok_or_else(|| format!("{at}: missing {key}"))
}
fn vector<const N: usize>(node: &JsonValue, key: &str, at: &str) -> Result<[f32; N], String> {
    let items = required(node, key, at)?
        .as_array()
        .ok_or_else(|| format!("{at}: {key}"))?;
    if items.len() != N {
        return Err(format!("{at}: {key} length"));
    }
    let mut out = [0.; N];
    for (i, item) in items.iter().enumerate() {
        out[i] = item.as_f64().ok_or_else(|| format!("{at}: {key}"))? as f32;
        if !out[i].is_finite() {
            return Err(format!("{at}: {key} non-finite"));
        }
    }
    Ok(out)
}
fn parse_layer(value: &JsonValue, key: &str) -> Result<VanillaLayer, String> {
    let dim = |name: &str| -> Result<u16, String> {
        let v = required(value, name, key)?
            .as_u64()
            .ok_or_else(|| format!("{key}: {name}"))?;
        u16::try_from(v)
            .ok()
            .filter(|v| *v > 0)
            .ok_or_else(|| format!("{key}: {name}"))
    };
    Ok(VanillaLayer {
        tex_w: dim("tex_w")?,
        tex_h: dim("tex_h")?,
        root: parse_part(required(value, "root", key)?, key, 0)?,
    })
}
fn parse_cube(value: &JsonValue, at: &str) -> Result<CubeDef, String> {
    let int = |key: &str| -> Result<i32, String> {
        let v = required(value, key, at)?
            .as_i64()
            .ok_or_else(|| format!("{at}: {key}"))?;
        i32::try_from(v).map_err(|_| format!("{at}: {key}"))
    };
    let flag = |key: &str| -> Result<bool, String> {
        required(value, key, at)?
            .as_bool()
            .ok_or_else(|| format!("{at}: {key}"))
    };
    let tex_scale = vector::<2>(value, "tex_scale", at)?;
    if tex_scale.iter().any(|s| *s <= 0.) {
        return Err(format!("{at}: tex_scale"));
    }
    let mask = required(value, "visible_faces", at)?
        .as_u64()
        .ok_or_else(|| format!("{at}: visible_faces"))?;
    if mask > 0x3F {
        return Err(format!("{at}: visible_faces"));
    }
    Ok(CubeDef {
        u: int("u")?,
        v: int("v")?,
        origin: vector::<3>(value, "orig", at)?,
        dim: vector::<3>(value, "dim", at)?,
        grow: vector::<3>(value, "grow", at)?,
        mirror: flag("mirror")?,
        tex_scale,
        visible_faces: mask as u8,
    })
}
fn parse_part(value: &JsonValue, at: &str, d: usize) -> Result<VanillaPart, String> {
    if d > 32 {
        return Err(format!("{at}: part nesting too deep"));
    }
    let p = vector::<6>(value, "pose", at)?;
    let pose = PartPose {
        x: p[0],
        y: p[1],
        z: p[2],
        x_rot: p[3],
        y_rot: p[4],
        z_rot: p[5],
    };
    let cube_values = required(value, "cubes", at)?
        .as_array()
        .ok_or_else(|| format!("{at}: cubes"))?;
    let mut cubes = Vec::with_capacity(cube_values.len());
    for (i, cube) in cube_values.iter().enumerate() {
        cubes.push(parse_cube(cube, &format!("{at}/cube[{i}]"))?);
    }
    let child_map = required(value, "children", at)?
        .as_object()
        .ok_or_else(|| format!("{at}: children"))?;
    let mut children = BTreeMap::new();
    for (name, child) in child_map {
        children.insert(
            name.clone(),
            parse_part(child, &format!("{at}/{name}"), d + 1)?,
        );
    }
    Ok(VanillaPart {
        pose,
        cubes,
        children,
        visible: true,
    })
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VanillaAnimKind {
    Quadruped,
    Sheep,
    Humanoid,
    Zombie,
    Skeleton,
    Creeper,
    Chicken,
    Spider,
    Villager,
    IronGolem,
    Enderman,
    Wolf,
    Cat,
    Horse,
    Slime,
    Bee,
    Ghast,
    Blaze,
    Phantom,
    Breeze,
    Warden,
    Generic,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VanillaModelPose {
    pub limb_swing: f32,
    pub limb_swing_amount: f32,
    pub head_yaw_deg: f32,
    pub head_pitch_deg: f32,
    pub attack_time: f32,
    pub age_ticks: f32,
    pub sneaking: bool,
    pub riding: bool,
    pub sitting: bool,
    pub angry: bool,
    pub on_ground: bool,
    pub baby: bool,
    pub saddled: bool,
    pub eat_position_scale: f32,
    pub eat_angle_scale: f32,
    pub entity_scale: f32,
}
impl Default for VanillaModelPose {
    fn default() -> Self {
        Self {
            limb_swing: 0.0,
            limb_swing_amount: 0.0,
            head_yaw_deg: 0.0,
            head_pitch_deg: 0.0,
            attack_time: 0.0,
            age_ticks: 0.0,
            sneaking: false,
            riding: false,
            sitting: false,
            angry: false,
            on_ground: false,
            baby: false,
            saddled: false,
            eat_position_scale: 0.0,
            eat_angle_scale: 0.0,
            entity_scale: 1.0,
        }
    }
}
impl VanillaModelPose {
    fn sanitized(mut self) -> Self {
        let f = |v: f32| if v.is_finite() { v } else { 0. };
        self.limb_swing = f(self.limb_swing);
        self.limb_swing_amount = f(self.limb_swing_amount).clamp(0., 1.);
        self.head_yaw_deg = f(self.head_yaw_deg).clamp(-180., 180.);
        self.head_pitch_deg = f(self.head_pitch_deg).clamp(-90., 90.);
        self.attack_time = f(self.attack_time).clamp(0., 1.);
        self.age_ticks = f(self.age_ticks).rem_euclid(10_000.);
        self.eat_position_scale = f(self.eat_position_scale).clamp(0., 1.);
        self.eat_angle_scale = f(self.eat_angle_scale);
        if !self.entity_scale.is_finite() {
            self.entity_scale = 1.;
        }
        self
    }
}
#[derive(Clone, Copy, Debug)]
struct Affine {
    m: [[f32; 3]; 3],
    t: [f32; 3],
}
impl Affine {
    fn mul(self, rhs: Self) -> Self {
        let mut m = [[0.0; 3]; 3];
        for (r, row) in m.iter_mut().enumerate() {
            for (c, cell) in row.iter_mut().enumerate() {
                *cell = self.m[r][0] * rhs.m[0][c]
                    + self.m[r][1] * rhs.m[1][c]
                    + self.m[r][2] * rhs.m[2][c];
            }
        }
        let t = [
            self.m[0][0] * rhs.t[0] + self.m[0][1] * rhs.t[1] + self.m[0][2] * rhs.t[2] + self.t[0],
            self.m[1][0] * rhs.t[0] + self.m[1][1] * rhs.t[1] + self.m[1][2] * rhs.t[2] + self.t[1],
            self.m[2][0] * rhs.t[0] + self.m[2][1] * rhs.t[1] + self.m[2][2] * rhs.t[2] + self.t[2],
        ];
        Self { m, t }
    }
    fn point(self, p: [f32; 3]) -> [f32; 3] {
        [
            self.m[0][0] * p[0] + self.m[0][1] * p[1] + self.m[0][2] * p[2] + self.t[0],
            self.m[1][0] * p[0] + self.m[1][1] * p[1] + self.m[1][2] * p[2] + self.t[1],
            self.m[2][0] * p[0] + self.m[2][1] * p[1] + self.m[2][2] * p[2] + self.t[2],
        ]
    }
}
fn mat3_mul(a: [[f32; 3]; 3], b: [[f32; 3]; 3]) -> [[f32; 3]; 3] {
    let mut m = [[0.0; 3]; 3];
    for r in 0..3 {
        for c in 0..3 {
            m[r][c] = a[r][0] * b[0][c] + a[r][1] * b[1][c] + a[r][2] * b[2][c];
        }
    }
    m
}
fn rotation_zyx(x: f32, y: f32, z: f32) -> [[f32; 3]; 3] {
    if x == 0.0 && y == 0.0 && z == 0.0 {
        return [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    }
    let (sx, cx) = x.sin_cos();
    let (sy, cy) = y.sin_cos();
    let (sz, cz) = z.sin_cos();
    let rx = [[1.0, 0.0, 0.0], [0.0, cx, -sx], [0.0, sx, cx]];
    let ry = [[cy, 0.0, sy], [0.0, 1.0, 0.0], [-sy, 0.0, cy]];
    let rz = [[cz, -sz, 0.0], [sz, cz, 0.0], [0.0, 0.0, 1.0]];
    mat3_mul(rz, mat3_mul(ry, rx))
}
fn part_matrix(pose: &PartPose) -> Affine {
    Affine {
        m: rotation_zyx(pose.x_rot, pose.y_rot, pose.z_rot),
        t: [pose.x / 16.0, pose.y / 16.0, pose.z / 16.0],
    }
}
fn outer_matrix(scale: f32) -> Affine {
    Affine {
        m: [[-scale, 0.0, 0.0], [0.0, -scale, 0.0], [0.0, 0.0, scale]],
        t: [0.0, 1.501 * scale, 0.0],
    }
}
fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn emit_cube(mesh: &mut ExtrudedMesh, cube: &CubeDef, world: Affine, tex: [f32; 2], tint: i32) {
    let denom = [tex[0] * cube.tex_scale[0], tex[1] * cube.tex_scale[1]];
    if !denom.iter().all(|v| *v > 0.) {
        return;
    }
    let (w, h, d) = (cube.dim[0], cube.dim[1], cube.dim[2]);
    // ModelPart.Cube.compile divides every vertex by 16 before PoseStack transform.
    let k = 1. / 16.;
    let mut x0 = (cube.origin[0] - cube.grow[0]) * k;
    let mut x1 = (cube.origin[0] + w + cube.grow[0]) * k;
    let y0 = (cube.origin[1] - cube.grow[1]) * k;
    let y1 = (cube.origin[1] + h + cube.grow[1]) * k;
    let z0 = (cube.origin[2] - cube.grow[2]) * k;
    let z1 = (cube.origin[2] + d + cube.grow[2]) * k;
    if cube.mirror {
        std::mem::swap(&mut x0, &mut x1);
    }
    let verts = [
        [x0, y0, z0],
        [x1, y0, z0],
        [x1, y1, z0],
        [x0, y1, z0],
        [x0, y0, z1],
        [x1, y0, z1],
        [x1, y1, z1],
        [x0, y1, z1],
    ];
    let (u, v) = (cube.u as f32, cube.v as f32);
    let (ud, udw, udwd, vd) = (u + d, u + d + w, u + d + w + d, v + d);
    let faces: [(u8, [usize; 4], [f32; 4]); 6] = [
        (1 << 0, [5, 4, 0, 1], [ud, v, udw, vd]),
        (1 << 1, [2, 3, 7, 6], [udw, vd, udw + w, v]),
        (1 << 2, [1, 0, 3, 2], [ud, vd, udw, vd + h]),
        (1 << 3, [4, 5, 6, 7], [udwd, vd, udwd + w, vd + h]),
        (1 << 4, [0, 4, 7, 3], [u, vd, ud, vd + h]),
        (1 << 5, [5, 1, 2, 6], [udw, vd, udwd, vd + h]),
    ];
    for (bit, indices, rect) in faces {
        if cube.visible_faces & bit == 0 || mesh.quads.len() >= MAX_UPGRADE_QUADS {
            continue;
        }
        let mut corners = [
            (verts[indices[0]], [rect[2] / denom[0], rect[1] / denom[1]]),
            (verts[indices[1]], [rect[0] / denom[0], rect[1] / denom[1]]),
            (verts[indices[2]], [rect[0] / denom[0], rect[3] / denom[1]]),
            (verts[indices[3]], [rect[2] / denom[0], rect[3] / denom[1]]),
        ];
        if cube.mirror {
            corners.reverse();
        }
        let mut positions = [[0.; 3]; 4];
        let mut uv = [[0.; 2]; 4];
        for (i, (v, t)) in corners.into_iter().enumerate() {
            positions[i] = world.point(v);
            uv[i] = t;
        }
        let e1 = sub3(positions[1], positions[0]);
        let e2 = sub3(positions[2], positions[0]);
        let n = cross(e1, e2);
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        if !len.is_finite() || len <= 1e-12 {
            continue;
        }
        mesh.quads.push(ExtrudedQuad {
            positions,
            normal: [n[0] / len, n[1] / len, n[2] / len],
            uv,
            tint_index: tint,
        });
    }
}
fn emit_part(
    mesh: &mut ExtrudedMesh,
    part: &VanillaPart,
    parent: Affine,
    tex: [f32; 2],
    tint: i32,
) {
    if !part.visible || mesh.quads.len() >= MAX_UPGRADE_QUADS {
        return;
    }
    let world = parent.mul(part_matrix(&part.pose));
    for cube in &part.cubes {
        emit_cube(mesh, cube, world, tex, tint);
    }
    for child in part.children.values() {
        emit_part(mesh, child, world, tex, tint);
    }
}
fn resolve_tint_index(tint: [f32; 4], tint_index: i32) -> i32 {
    let channel = |v: f32, fallback: f32| {
        if v.is_finite() {
            v.clamp(0.0, 1.0)
        } else {
            fallback
        }
    };
    let rgb = [
        channel(tint[0], 1.0),
        channel(tint[1], 1.0),
        channel(tint[2], 1.0),
    ];
    let alpha = channel(tint[3], 1.0);
    let mut out = tint_index;
    if out < 0 && rgb != [1.0, 1.0, 1.0] {
        out = crate::ber_instancing::ber_packed_rgb(rgb);
    }
    if alpha < 1.0 {
        out = with_quad_alpha(out, (alpha * 255.0).round() as u8);
    }
    out
}
fn with_part(root: &mut VanillaPart, name: &str, f: impl FnOnce(&mut PartPose)) {
    if let Some(part) = root.children.get_mut(name) {
        f(&mut part.pose);
    }
}
fn with_nested(root: &mut VanillaPart, path: &[&str], f: impl FnOnce(&mut PartPose)) {
    let mut current = root;
    for name in path {
        match current.children.get_mut(*name) {
            Some(next) => current = next,
            None => return,
        }
    }
    f(&mut current.pose);
}
fn set_pose(p: &mut PartPose, pos: [f32; 3], rot: [f32; 3]) {
    p.x = pos[0];
    p.y = pos[1];
    p.z = pos[2];
    p.x_rot = rot[0];
    p.y_rot = rot[1];
    p.z_rot = rot[2];
}
fn add_pose(p: &mut PartPose, pos: [f32; 3], rot: [f32; 3]) {
    p.x += pos[0];
    p.y += pos[1];
    p.z += pos[2];
    p.x_rot += rot[0];
    p.y_rot += rot[1];
    p.z_rot += rot[2];
}
fn set(r: &mut VanillaPart, name: &str, pos: [f32; 3], rot: [f32; 3]) {
    if let Some(part) = r.children.get_mut(name) {
        set_pose(&mut part.pose, pos, rot);
    }
}
fn add(r: &mut VanillaPart, name: &str, pos: [f32; 3], rot: [f32; 3]) {
    if let Some(part) = r.children.get_mut(name) {
        add_pose(&mut part.pose, pos, rot);
    }
}
fn set_rot_pose(p: &mut PartPose, rot: [f32; 3]) {
    p.x_rot = rot[0];
    p.y_rot = rot[1];
    p.z_rot = rot[2];
}
fn set_rot(r: &mut VanillaPart, name: &str, rot: [f32; 3]) {
    if let Some(part) = r.children.get_mut(name) {
        set_rot_pose(&mut part.pose, rot);
    }
}
fn add_rot(r: &mut VanillaPart, name: &str, rot: [f32; 3]) {
    add(r, name, [0., 0., 0.], rot);
}
fn set_pos_pose(p: &mut PartPose, pos: [f32; 3]) {
    p.x = pos[0];
    p.y = pos[1];
    p.z = pos[2];
}
fn set_pos(r: &mut VanillaPart, name: &str, pos: [f32; 3]) {
    if let Some(part) = r.children.get_mut(name) {
        set_pos_pose(&mut part.pose, pos);
    }
}
fn set_yz(r: &mut VanillaPart, name: &str, y: f32, z: f32) {
    if let Some(part) = r.children.get_mut(name) {
        part.pose.y = y;
        part.pose.z = z;
    }
}
fn set_nested(r: &mut VanillaPart, path: &[&str], pos: [f32; 3], rot: [f32; 3]) {
    with_nested(r, path, |p| set_pose(p, pos, rot));
}
fn set_nested_rot(r: &mut VanillaPart, path: &[&str], rot: [f32; 3]) {
    with_nested(r, path, |p| set_rot_pose(p, rot));
}
fn set_xz_nested(r: &mut VanillaPart, path: &[&str], x: f32, z: f32) {
    with_nested(r, path, |p| {
        p.x = x;
        p.z = z;
    });
}
fn set_visible_nested(r: &mut VanillaPart, path: &[&str], visible: bool) {
    let mut current = r;
    for name in path {
        match current.children.get_mut(*name) {
            Some(next) => current = next,
            None => return,
        }
    }
    current.visible = visible;
}
fn copy_child_pose(r: &mut VanillaPart, from: &str, to: &str) {
    let Some(ps) = r.children.get(from).map(|part| part.pose) else {
        return;
    };
    if let Some(target) = r.children.get_mut(to) {
        target.pose = ps;
    }
}
fn triangle_wave(x: f32, period: f32) -> f32 {
    ((x % period - period * 0.5).abs() - period * 0.25) / (period * 0.25)
}
fn head_look(r: &mut VanillaPart, ps: &VanillaModelPose) {
    let (pitch, yaw) = (ps.head_pitch_deg.to_radians(), ps.head_yaw_deg.to_radians());
    with_part(r, "head", |p| {
        p.x_rot = pitch;
        p.y_rot = yaw;
    });
}
fn apply_quadruped(r: &mut VanillaPart, ps: &VanillaModelPose) {
    head_look(r, ps);
    let phase = ps.limb_swing * 0.6662;
    let amp = ps.limb_swing_amount;
    let (a, b) = (phase.cos() * 1.4 * amp, (phase + PI).cos() * 1.4 * amp);
    for (name, rot) in [
        ("right_hind_leg", a),
        ("left_hind_leg", b),
        ("right_front_leg", b),
        ("left_front_leg", a),
    ] {
        set_rot(r, name, [rot, 0., 0.]);
    }
}
fn apply_creeper(r: &mut VanillaPart, ps: &VanillaModelPose) {
    head_look(r, ps);
    let phase = ps.limb_swing * 0.6662;
    let amp = ps.limb_swing_amount;
    let (a, b) = (phase.cos() * 1.4 * amp, (phase + PI).cos() * 1.4 * amp);
    for (name, rot) in [
        ("left_hind_leg", a),
        ("right_hind_leg", b),
        ("left_front_leg", b),
        ("right_front_leg", a),
    ] {
        set_rot(r, name, [rot, 0., 0.]);
    }
}
fn bob_arms(r: &mut VanillaPart, age: f32) {
    let z = (age * 0.09).cos() * 0.05 + 0.05;
    let x = (age * 0.067).sin() * 0.05;
    add_rot(r, "right_arm", [x, 0., z]);
    add_rot(r, "left_arm", [-x, 0., -z]);
}
fn apply_humanoid(r: &mut VanillaPart, ps: &VanillaModelPose, zombie: bool, skeleton: bool) {
    let yaw = ps.head_yaw_deg.to_radians();
    let pitch = ps.head_pitch_deg.to_radians();
    set_rot(r, "head", [pitch, yaw, 0.]);
    let phase = ps.limb_swing * 0.6662;
    let amp = ps.limb_swing_amount;
    for (name, x, rot) in [
        ("right_arm", -5., (phase + PI).cos() * amp),
        ("left_arm", 5., phase.cos() * amp),
    ] {
        set(r, name, [x, 2., 0.], [rot, 0., 0.]);
    }
    let (rl, ll) = (phase.cos() * 1.4 * amp, (phase + PI).cos() * 1.4 * amp);
    set_rot(r, "right_leg", [rl, 0.005, 0.005]);
    set_rot(r, "left_leg", [ll, -0.005, -0.005]);
    if ps.riding {
        for name in ["right_arm", "left_arm"] {
            add_rot(r, name, [-0.628_318_55, 0., 0.]);
        }
        for (name, y, z) in [
            ("right_leg", 0.314_159_27, 0.078_539_82),
            ("left_leg", -0.314_159_27, -0.078_539_82),
        ] {
            set_rot(r, name, [-1.413_716_7, y, z]);
        }
    }
    let mut body_yaw = 0.;
    if ps.attack_time > 0. {
        let t = ps.attack_time;
        body_yaw = (t.sqrt() * (PI * 2.)).sin() * 0.2;
        set_rot(r, "body", [0., body_yaw, 0.]);
        let (s, c) = body_yaw.sin_cos();
        set_pos(r, "right_arm", [-c * 5., 2., s * 5.]);
        set_pos(r, "left_arm", [c * 5., 2., -s * 5.]);
        add_rot(r, "right_arm", [0., body_yaw, 0.]);
        add_rot(r, "left_arm", [body_yaw, body_yaw, 0.]);
        let mut eased = 1. - t;
        eased = eased * eased;
        eased = eased * eased;
        eased = 1. - eased;
        let swing = (eased * PI).sin();
        let coupling = (t * PI).sin() * -(pitch - 0.7) * 0.75;
        let add = [
            -swing * 1.2 - coupling,
            body_yaw * 2.,
            (t * PI).sin() * -0.4,
        ];
        add_rot(r, "right_arm", add);
    }
    if ps.sneaking {
        set_pos(r, "body", [0., 3.2, 0.]);
        set_rot(r, "body", [0.5, body_yaw, 0.]);
        for name in ["right_arm", "left_arm"] {
            add(r, name, [0., 3.2, 0.], [0.4, 0., 0.]);
        }
        for name in ["right_leg", "left_leg"] {
            set_yz(r, name, 12.2, 4.);
        }
        with_part(r, "head", |p| p.y = 4.2);
    } else {
        set_pos(r, "body", [0., 0., 0.]);
        set_rot(r, "body", [0., body_yaw, 0.]);
        for name in ["right_leg", "left_leg"] {
            set_yz(r, name, 12., 0.);
        }
        with_part(r, "head", |p| p.y = 0.);
        for name in ["left_arm", "right_arm"] {
            with_part(r, name, |p| p.y = 2.);
        }
    }
    bob_arms(r, ps.age_ticks);
    copy_child_pose(r, "head", "hat");
    copy_child_pose(r, "left_leg", "left_pants");
    copy_child_pose(r, "right_leg", "right_pants");
    copy_child_pose(r, "left_arm", "left_sleeve");
    copy_child_pose(r, "right_arm", "right_sleeve");
    copy_child_pose(r, "body", "jacket");
    if zombie {
        let t = ps.attack_time;
        let s = (t * PI).sin();
        let mut eased = 1. - t;
        eased = eased * eased;
        eased = 1. - eased;
        let s2 = (eased * PI).sin();
        let base = -PI / if ps.angry { 1.5 } else { 2.25 };
        let (ax, ay) = (base + s * 1.2 - s2 * 0.4, 0.1 - s * 0.6);
        set_rot(r, "left_arm", [ax, ay, 0.]);
        set_rot(r, "right_arm", [ax, -ay, 0.]);
        bob_arms(r, ps.age_ticks);
    }
    if skeleton && ps.angry {
        let t = ps.attack_time;
        let s = (t * PI).sin();
        let s2 = ((1. - (1. - t) * (1. - t)) * PI).sin();
        let x = -1.570_796_4 - (s * 1.2 - s2 * 0.4);
        set_rot(r, "right_arm", [x, -(0.1 - s * 0.6), 0.]);
        set_rot(r, "left_arm", [x, 0.1 - s * 0.6, 0.]);
        bob_arms(r, ps.age_ticks);
    }
}
fn apply_chicken(r: &mut VanillaPart, ps: &VanillaModelPose) {
    let pitch = ps.head_pitch_deg.to_radians();
    let yaw = ps.head_yaw_deg.to_radians();
    for name in ["head", "beak", "red_thing"] {
        set_rot(r, name, [pitch, yaw, 0.]);
    }
    let phase = ps.limb_swing * 0.6662;
    let amp = ps.limb_swing_amount;
    set_rot(r, "right_leg", [phase.cos() * 1.4 * amp, 0., 0.]);
    set_rot(r, "left_leg", [(phase + PI).cos() * 1.4 * amp, 0., 0.]);
    set_rot(r, "right_wing", [0., 0., ps.age_ticks]);
    set_rot(r, "left_wing", [0., 0., -ps.age_ticks]);
}
fn apply_spider(r: &mut VanillaPart, ps: &VanillaModelPose) {
    head_look(r, ps);
    let rmf = "right_middle_front_leg";
    use std::f32::consts::{FRAC_PI_4, FRAC_PI_8};
    let legs = [
        ("right_hind_leg", -FRAC_PI_4, FRAC_PI_4, 0.),
        ("left_hind_leg", FRAC_PI_4, -FRAC_PI_4, 0.),
        ("right_middle_hind_leg", -0.581_194_64, FRAC_PI_8, PI),
        ("left_middle_hind_leg", 0.581_194_64, -FRAC_PI_8, PI),
        (rmf, -0.581_194_64, -FRAC_PI_8, PI * 0.5),
        ("left_middle_front_leg", 0.581_194_64, FRAC_PI_8, PI * 0.5),
        ("right_front_leg", -FRAC_PI_4, -FRAC_PI_4, PI * 1.5),
        ("left_front_leg", FRAC_PI_4, FRAC_PI_4, PI * 1.5),
    ];
    let phase = ps.limb_swing * 0.6662 * 2.;
    let amp = ps.limb_swing_amount;
    for (i, (name, z, y, off)) in legs.into_iter().enumerate() {
        let side = if i % 2 == 0 { 1. } else { -1. };
        let swing = (phase + off).cos() * 0.4 * amp;
        let lift = ((phase + off).sin() * 0.4).abs() * amp;
        set_rot(r, name, [0., y - side * swing, z + side * lift]);
    }
}
fn apply_villager(r: &mut VanillaPart, ps: &VanillaModelPose) {
    let (yaw, pitch) = (ps.head_yaw_deg.to_radians(), ps.head_pitch_deg.to_radians());
    let (x, z) = if ps.angry {
        (0.4, 0.3 * (0.45 * ps.age_ticks).sin())
    } else {
        (pitch, 0.)
    };
    set_rot(r, "head", [x, yaw, z]);
    let phase = ps.limb_swing * 0.6662;
    let amp = ps.limb_swing_amount * 0.5;
    set_rot(r, "right_leg", [phase.cos() * 1.4 * amp, 0., 0.]);
    set_rot(r, "left_leg", [(phase + PI).cos() * 1.4 * amp, 0., 0.]);
}
fn apply_iron_golem(r: &mut VanillaPart, ps: &VanillaModelPose) {
    head_look(r, ps);
    let wave = triangle_wave(ps.limb_swing, 13.);
    let amp = ps.limb_swing_amount;
    set_rot(r, "right_leg", [-1.5 * wave * amp, 0., 0.]);
    set_rot(r, "left_leg", [1.5 * wave * amp, 0., 0.]);
    set_rot(r, "right_arm", [(-0.2 + 1.5 * wave) * amp, 0., 0.]);
    set_rot(r, "left_arm", [(-0.2 - 1.5 * wave) * amp, 0., 0.]);
}
fn apply_enderman(r: &mut VanillaPart, ps: &VanillaModelPose) {
    set(r, "body", [0., -14., 0.], [0., 0., 0.]);
    for name in ["right_arm", "left_arm", "right_leg", "left_leg"] {
        with_part(r, name, |p| p.x_rot = (p.x_rot * 0.5).clamp(-0.4, 0.4));
    }
    for name in ["right_leg", "left_leg"] {
        with_part(r, name, |p| {
            p.z = 0.;
            p.y = -5.;
        });
    }
    let y = if ps.angry { -18. } else { -13. };
    with_part(r, "head", |p| {
        p.z = 0.;
        p.y = y;
    });
    copy_child_pose(r, "head", "hat");
    set_pos(r, "right_arm", [-5., -12., 0.]);
    set_pos(r, "left_arm", [5., -12., 0.]);
}
fn apply_wolf(r: &mut VanillaPart, ps: &VanillaModelPose) {
    let phase = ps.limb_swing * 0.6662;
    let amp = ps.limb_swing_amount;
    let tail_y = if ps.angry {
        0.
    } else {
        phase.cos() * 1.4 * amp
    };
    with_part(r, "tail", |p| {
        p.y_rot = tail_y;
        p.x_rot = ps.age_ticks;
    });
    if ps.sitting {
        set(r, "upper_body", [-1., 16., -3.], [1.256_637_1, 0., 0.]);
        set(r, "body", [0., 18., 0.], [std::f32::consts::FRAC_PI_4, 0., 0.]);
        set(r, "tail", [-1., 21., 6.], [ps.age_ticks, tail_y, 0.]);
        for (name, x, y, z, rot) in [
            ("right_hind_leg", -2.5, 22.7, 2., 4.712_389),
            ("left_hind_leg", 0.5, 22.7, 2., 4.712_389),
            ("right_front_leg", -2.49, 17., -4., 5.811_947),
            ("left_front_leg", 0.51, 17., -4., 5.811_947),
        ] {
            set(r, name, [x, y, z], [rot, 0., 0.]);
        }
    } else {
        set(r, "body", [0., 14., 2.], [1.570_796_4, 0., 0.]);
        set(r, "upper_body", [-1., 14., -3.], [1.570_796_4, 0., 0.]);
        set(r, "tail", [-1., 12., 8.], [ps.age_ticks, tail_y, 0.]);
        for (name, x, z, rot) in [
            ("right_hind_leg", -2.5, 7., phase.cos() * 1.4 * amp),
            ("left_hind_leg", 0.5, 7., (phase + PI).cos() * 1.4 * amp),
            ("right_front_leg", -2.5, -4., (phase + PI).cos() * 1.4 * amp),
            ("left_front_leg", 0.5, -4., phase.cos() * 1.4 * amp),
        ] {
            set(r, name, [x, 16., z], [rot, 0., 0.]);
        }
    }
    let (yaw, pitch) = (ps.head_yaw_deg.to_radians(), ps.head_pitch_deg.to_radians());
    set_rot(r, "head", [pitch, yaw, 0.]);
    for path in [
        &["head", "real_head"][..],
        &["upper_body"][..],
        &["body"][..],
        &["tail", "real_tail"][..],
    ] {
        with_nested(r, path, |p| p.z_rot = 0.);
    }
}
fn apply_cat(r: &mut VanillaPart, ps: &VanillaModelPose) {
    if ps.sitting {
        for (name, x, y, z) in [
            ("left_front_leg", -0.157_079_64, 16.1, -7.),
            ("right_front_leg", -0.157_079_64, 16.1, -7.),
            ("left_hind_leg", -1.570_796_4, 21., 1.),
            ("right_hind_leg", -1.570_796_4, 21., 1.),
        ] {
            set_yz(r, name, y, z);
            set_rot(r, name, [x, 0., 0.]);
        }
        set(r, "body", [0., 8., -5.], [std::f32::consts::FRAC_PI_4, 0., 0.]);
        add(r, "head", [0., -3.3, 1.], [0., 0., 0.]);
        set(r, "tail1", [0., 23., 6.], [1.727_876_1, 0., 0.]);
        set(r, "tail2", [0., 22., 13.2], [2.670_354, 0., 0.]);
    }
    head_look(r, ps);
    if !ps.sitting {
        with_part(r, "body", |p| p.x_rot = 1.570_796_4);
        let phase = ps.limb_swing * 0.6662;
        let amp = ps.limb_swing_amount;
        for (name, rot) in [
            ("left_hind_leg", phase.cos() * amp),
            ("right_hind_leg", (phase + PI).cos() * amp),
            ("left_front_leg", (phase + PI).cos() * amp),
            ("right_front_leg", phase.cos() * amp),
        ] {
            set_rot(r, name, [rot, 0., 0.]);
        }
        with_part(r, "tail2", |p| {
            p.x_rot = 1.727_876_1 + std::f32::consts::FRAC_PI_4 * ps.limb_swing.cos() * amp;
        });
    }
}
fn apply_horse(r: &mut VanillaPart, ps: &VanillaModelPose) {
    let amp = ps.limb_swing_amount;
    let mut pitch = ps.head_pitch_deg.to_radians();
    if amp > 0.2 {
        pitch += (ps.limb_swing * 0.8).cos() * 0.15 * amp;
    }
    let yaw = ps.head_yaw_deg.clamp(-20., 20.).to_radians();
    let forward = (ps.limb_swing * 0.6662 + PI).cos();
    let swing = forward * 0.8 * amp;
    let hr = [std::f32::consts::FRAC_PI_6 + pitch, yaw, 0.];
    set(r, "head_parts", [0., 4., -12.], hr);
    with_part(r, "body", |p| p.x_rot = 0.);
    for (name, rot, z) in [
        ("left_front_leg", swing, -10.),
        ("right_front_leg", -swing, -10.),
        ("left_hind_leg", -forward * 0.5 * amp, 7.),
        ("right_hind_leg", forward * 0.5 * amp, 7.),
    ] {
        set_yz(r, name, 14., z);
        set_rot(r, name, [rot, 0., 0.]);
    }
    set_nested(
        r,
        &["body", "tail"],
        [0., -5. + amp, 2. + amp * 2.],
        [std::f32::consts::FRAC_PI_6 + amp * 0.75, 0., 0.],
    );
    for (adult, baby) in [
        ("left_hind_leg", "left_hind_baby_leg"),
        ("right_hind_leg", "right_hind_baby_leg"),
        ("left_front_leg", "left_front_baby_leg"),
        ("right_front_leg", "right_front_baby_leg"),
    ] {
        let source = r.children.get(adult).map(|part| part.pose);
        if let Some(target) = r.children.get_mut(baby) {
            if let Some(source) = source {
                target.pose.x_rot = source.x_rot;
                target.pose.y = source.y;
                target.pose.z = source.z;
            }
            target.visible = ps.baby;
        }
        if let Some(target) = r.children.get_mut(adult) {
            target.visible = !ps.baby;
        }
    }
    let s = ps.saddled;
    set_visible_nested(r, &["body", "saddle"], s);
    set_visible_nested(r, &["head_parts", "left_saddle_mouth"], s);
    set_visible_nested(r, &["head_parts", "right_saddle_mouth"], s);
    set_visible_nested(r, &["head_parts", "head_saddle"], s);
    set_visible_nested(r, &["head_parts", "mouth_saddle_wrap"], s);
    let rs = ps.riding && s;
    set_visible_nested(r, &["head_parts", "left_saddle_line"], rs);
    set_visible_nested(r, &["head_parts", "right_saddle_line"], rs);
    with_part(r, "body", |p| p.y = 11.);
}
fn apply_bee(r: &mut VanillaPart, ps: &VanillaModelPose) {
    let grounded = ps.on_ground;
    let (ry, ly, wing_z, leg_x) = if grounded {
        (-0.2618, 0.2618, 0., 0.)
    } else {
        let wing = (ps.age_ticks * 120.321_13 * (PI / 180.)).cos() * PI * 0.15;
        (0., 0., wing, std::f32::consts::FRAC_PI_4)
    };
    set_nested_rot(r, &["bone"], [0., 0., 0.]);
    set_nested_rot(r, &["bone", "right_wing"], [0., ry, wing_z]);
    set_nested_rot(r, &["bone", "left_wing"], [0., ly, -wing_z]);
    for name in ["front_legs", "middle_legs", "back_legs"] {
        set_nested_rot(r, &["bone", name], [leg_x, 0., 0.]);
    }
    if !ps.angry && !grounded {
        let wave = (ps.age_ticks * 0.18).cos();
        with_nested(r, &["bone"], |p| {
            p.x_rot = 0.1 + wave * PI * 0.025;
            p.y = 19. - wave * 0.9;
        });
        for name in ["left_antenna", "right_antenna"] {
            set_nested_rot(r, &["bone", "body", name], [wave * PI * 0.03, 0., 0.]);
        }
        let f = [-wave * PI * 0.1 + std::f32::consts::FRAC_PI_8, 0., 0.];
        let b = [-wave * PI * 0.05 + std::f32::consts::FRAC_PI_4, 0., 0.];
        set_nested_rot(r, &["bone", "front_legs"], f);
        set_nested_rot(r, &["bone", "back_legs"], b);
    }
}
fn apply_ghast(r: &mut VanillaPart, ps: &VanillaModelPose) {
    for i in 0..9 {
        let name = format!("tentacle{i}");
        let rot = 0.2 * (ps.age_ticks * 0.3 + i as f32).sin() + 0.4;
        set_rot(r, &name, [rot, 0., 0.]);
    }
}
fn apply_blaze(r: &mut VanillaPart, ps: &VanillaModelPose) {
    head_look(r, ps);
    let age = ps.age_ticks;
    let groups = [
        (0..4, -2., 9., 2., 0.25, age * PI * -0.1),
        (4..8, 2., 7., 2., 0.25, std::f32::consts::FRAC_PI_4 + age * PI * 0.03),
        (8..12, 11., 5., 1.5, 0.5, 0.471_238_94 + age * PI * -0.05),
    ];
    for (range, base_y, radius, ym, ys, mut angle) in groups {
        for i in range {
            let name = format!("part{i}");
            let (x, z) = (angle.cos() * radius, angle.sin() * radius);
            let y = base_y + ((i as f32 * ym + age) * ys).cos();
            set(r, &name, [x, y, z], [0., 0., 0.]);
            angle += PI * 0.5;
        }
    }
}
fn apply_phantom(r: &mut VanillaPart, ps: &VanillaModelPose) {
    let flap = ps.age_ticks * 7.448_451 * (PI / 180.);
    let wing = flap.cos() * 16. * (PI / 180.);
    let tail = -(5. + (flap * 2.).cos() * 5.) * (PI / 180.);
    let (lw, rw, tt) = ([0., 0., wing], [0., 0., -wing], [tail, 0., 0.]);
    set_nested_rot(r, &["body", "left_wing_base"], lw);
    set_nested_rot(r, &["body", "left_wing_base", "left_wing_tip"], lw);
    set_nested_rot(r, &["body", "right_wing_base"], rw);
    set_nested_rot(r, &["body", "right_wing_base", "right_wing_tip"], rw);
    set_nested_rot(r, &["body", "tail_base"], tt);
    set_nested_rot(r, &["body", "tail_base", "tail_tip"], tt);
}
fn apply_breeze(r: &mut VanillaPart, ps: &VanillaModelPose) {
    let (sin, cos) = (ps.age_ticks * PI * -0.1).sin_cos();
    set_xz_nested(
        r,
        &["wind_body", "wind_bottom", "wind_mid", "wind_top"],
        cos * 0.6,
        sin * 0.6,
    );
    set_xz_nested(
        r,
        &["wind_body", "wind_bottom", "wind_mid"],
        sin * 0.5 * 0.8,
        cos * 0.8,
    );
    set_xz_nested(r, &["wind_body", "wind_bottom"], cos * -0.25, sin * -0.25);
    with_nested(r, &["body", "head"], |p| p.y = 4. + cos / 4.);
    set_nested_rot(r, &["body", "rods"], [0., ps.age_ticks * PI * 0.1, 0.]);
}
fn apply_warden(r: &mut VanillaPart, ps: &VanillaModelPose) {
    let (pitch, yaw) = (ps.head_pitch_deg.to_radians(), ps.head_yaw_deg.to_radians());
    let amp = (3. * ps.limb_swing_amount).min(0.5);
    let walk = ps.limb_swing * 0.8662;
    let (sin, cos) = walk.sin_cos();
    let bob = amp.min(0.35);
    let (is, ic) = (ps.age_ticks * 0.1).sin_cos();
    let head = [
        pitch + 1.2 * (walk + PI * 0.5).cos() * bob + 0.06 * is,
        yaw,
        0.3 * sin * amp + 0.06 * ic,
    ];
    set_nested_rot(r, &["bone", "body", "head"], head);
    set_nested_rot(
        r,
        &["bone", "body"],
        [cos * bob + 0.025 * ic, 0., 0.1 * sin * amp + 0.025 * is],
    );
    set_nested_rot(r, &["bone", "left_leg"], [cos * amp, 0., 0.]);
    set_nested_rot(r, &["bone", "right_leg"], [(walk + PI).cos() * amp, 0., 0.]);
    set_nested_rot(
        r,
        &["bone", "body", "left_arm"],
        [-(0.8 * cos * amp), 0., 0.],
    );
    set_nested_rot(
        r,
        &["bone", "body", "right_arm"],
        [-(0.8 * sin * amp), 0., 0.],
    );
    for side in ["left_tendril", "right_tendril"] {
        set_nested_rot(r, &["bone", "body", "head", side], [0., 0., 0.]);
    }
}
pub fn apply_vanilla_anim(kind: VanillaAnimKind, r: &mut VanillaPart, ps: &VanillaModelPose) {
    match kind {
        VanillaAnimKind::Quadruped => apply_quadruped(r, ps),
        VanillaAnimKind::Sheep => {
            apply_quadruped(r, ps);
            if ps.eat_position_scale > 0.0 {
                let pos = 6.0 + ps.eat_position_scale * 9.0;
                let angle = ps.eat_angle_scale;
                with_part(r, "head", |p| {
                    p.y = pos;
                    p.x_rot = angle;
                });
            }
        }
        VanillaAnimKind::Humanoid => apply_humanoid(r, ps, false, false),
        VanillaAnimKind::Zombie => apply_humanoid(r, ps, true, false),
        VanillaAnimKind::Skeleton => apply_humanoid(r, ps, false, true),
        VanillaAnimKind::Creeper => apply_creeper(r, ps),
        VanillaAnimKind::Chicken => apply_chicken(r, ps),
        VanillaAnimKind::Spider => apply_spider(r, ps),
        VanillaAnimKind::Villager => apply_villager(r, ps),
        VanillaAnimKind::IronGolem => apply_iron_golem(r, ps),
        VanillaAnimKind::Enderman => {
            apply_humanoid(r, ps, false, false);
            apply_enderman(r, ps);
        }
        VanillaAnimKind::Wolf => apply_wolf(r, ps),
        VanillaAnimKind::Cat => apply_cat(r, ps),
        VanillaAnimKind::Horse => apply_horse(r, ps),
        VanillaAnimKind::Slime => {}
        VanillaAnimKind::Bee => apply_bee(r, ps),
        VanillaAnimKind::Ghast => apply_ghast(r, ps),
        VanillaAnimKind::Blaze => apply_blaze(r, ps),
        VanillaAnimKind::Phantom => apply_phantom(r, ps),
        VanillaAnimKind::Breeze => apply_breeze(r, ps),
        VanillaAnimKind::Warden => apply_warden(r, ps),
        VanillaAnimKind::Generic => {}
    }
}
pub fn build_vanilla_entity_mesh(
    c: &VanillaEntityModelCatalog,
    k: &str,
    a: VanillaAnimKind,
    p: &VanillaModelPose,
    tint: [f32; 4],
    ti: i32,
) -> Option<ExtrudedMesh> {
    let layer = c.layers.get(k)?;
    let p = p.sanitized();
    let mut root = layer.root.clone();
    apply_vanilla_anim(a, &mut root, &p);
    let ti = resolve_tint_index(tint, ti);
    let mut mesh = ExtrudedMesh::new();
    let tex = [f32::from(layer.tex_w), f32::from(layer.tex_h)];
    let base = outer_matrix(p.entity_scale);
    if p.baby {
        // Vanilla `AgeableListModel.renderToBuffer`: separate head vs body scales
        // keeping feet planted at y = 0 (`bodyYOffset = 24 / 16`).
        let is_humanoid = matches!(
            a,
            VanillaAnimKind::Humanoid
                | VanillaAnimKind::Zombie
                | VanillaAnimKind::Skeleton
                | VanillaAnimKind::Villager
        );
        let head_scale = 0.75_f32;
        let head_y_off = if is_humanoid { 1.0 } else { 8.0 / 16.0 };
        let head_z_off = if is_humanoid { 0.0 } else { 4.0 / 16.0 };
        let head_mat = base.mul(Affine {
            m: [[head_scale, 0., 0.], [0., head_scale, 0.], [0., 0., head_scale]],
            t: [0., head_scale * head_y_off, head_scale * head_z_off],
        });
        let body_mat = base.mul(Affine {
            m: [[0.5, 0., 0.], [0., 0.5, 0.], [0., 0., 0.5]],
            t: [0., 0.5 * (24.0 / 16.0), 0.],
        });
        for cube in &root.cubes {
            emit_cube(&mut mesh, cube, body_mat, tex, ti);
        }
        for (name, child) in &root.children {
            let is_head = matches!(
                name.as_str(),
                "head" | "hat" | "real_head" | "head_parts" | "beak" | "red_thing"
            );
            emit_part(&mut mesh, child, if is_head { head_mat } else { body_mat }, tex, ti);
        }
    } else {
        emit_part(&mut mesh, &root, base, tex, ti);
    }
    Some(mesh)
}

const ENTITY_MODELS_ARTIFACT: &str = "entity_models_1211.json";
const ENTITY_MODELS_RELATIVE: &str = "assets/entity_models_1211.json";

fn entity_model_candidates() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Ok(dir) = std::env::var("MEGU_VANILLA_ASSETS_DIR") {
        let dir = PathBuf::from(dir);
        paths.push(dir.join(ENTITY_MODELS_ARTIFACT));
        paths.push(dir.join(ENTITY_MODELS_RELATIVE));
    }
    paths.push(PathBuf::from(ENTITY_MODELS_RELATIVE));
    paths.push(PathBuf::from("../assets").join(ENTITY_MODELS_ARTIFACT));
    paths.push(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../assets")
            .join(ENTITY_MODELS_ARTIFACT),
    );
    if let Ok(executable) = std::env::current_exe() {
        for ancestor in executable.ancestors().skip(1).take(4) {
            paths.push(ancestor.join(ENTITY_MODELS_RELATIVE));
        }
    }
    paths
}

/// Global lazy catalog loaded once from `assets/entity_models_1211.json`.
pub fn global_vanilla_entity_models() -> Option<&'static VanillaEntityModelCatalog> {
    static CATALOG: OnceLock<Option<VanillaEntityModelCatalog>> = OnceLock::new();
    CATALOG
        .get_or_init(|| {
            for candidate in entity_model_candidates() {
                if candidate.is_file() {
                    if let Ok(cat) = VanillaEntityModelCatalog::load_from_path(&candidate) {
                        if !cat.layers.is_empty() {
                            return Some(cat);
                        }
                    }
                }
            }
            None
        })
        .as_ref()
}

/// Data-driven animation family classification purely from the extracted
/// Vanilla `ModelPart` bone topology and live pose flags (zero entity-id tables).
pub fn infer_vanilla_anim_kind(layer: &VanillaLayer, pose: &EntityRigPose) -> VanillaAnimKind {
    let ch = &layer.root.children;
    if let Some(bone) = ch.get("bone") {
        if bone
            .children
            .get("body")
            .is_some_and(|b| b.children.contains_key("head"))
            && bone
                .children
                .get("body")
                .and_then(|b| b.children.get("head"))
                .is_some_and(|h| h.children.contains_key("left_tendril"))
        {
            return VanillaAnimKind::Warden;
        }
        if bone.children.contains_key("stinger")
            || (bone.children.contains_key("left_wing") && bone.children.contains_key("front_legs"))
        {
            return VanillaAnimKind::Bee;
        }
    }
    if ch.contains_key("wind_body") {
        return VanillaAnimKind::Breeze;
    }
    if ch.contains_key("part0") || ch.contains_key("upperBodyParts0") {
        return VanillaAnimKind::Blaze;
    }
    if ch.contains_key("tentacle0") {
        return VanillaAnimKind::Ghast;
    }
    if ch.contains_key("left_wing_base") {
        return VanillaAnimKind::Phantom;
    }
    if ch.contains_key("body0") && ch.contains_key("body1") && ch.contains_key("left_middle_front_leg") {
        return VanillaAnimKind::Spider;
    }
    if ch.contains_key("beak") && ch.contains_key("red_thing") {
        return VanillaAnimKind::Chicken;
    }
    if ch.contains_key("real_head") && ch.contains_key("upper_body") {
        return VanillaAnimKind::Wolf;
    }
    if ch.contains_key("tail1") && ch.contains_key("tail2") {
        return VanillaAnimKind::Cat;
    }
    if ch.contains_key("head_parts") && ch.contains_key("left_hind_leg") {
        return VanillaAnimKind::Horse;
    }
    if ch.contains_key("cube") && ch.contains_key("left_eye") {
        return VanillaAnimKind::Slime;
    }
    if ch.contains_key("arms") && ch.contains_key("head") && ch.contains_key("left_leg") {
        return VanillaAnimKind::Villager;
    }
    if ch.contains_key("head")
        && ch.contains_key("body")
        && ch.contains_key("left_front_leg")
        && ch.contains_key("right_hind_leg")
    {
        let body_horizontal = ch
            .get("body")
            .is_some_and(|b| b.pose.x_rot.abs() > 1.0);
        return if body_horizontal {
            VanillaAnimKind::Sheep
        } else {
            VanillaAnimKind::Creeper
        };
    }
    if ch.contains_key("head")
        && ch.contains_key("body")
        && ch.contains_key("left_arm")
        && ch.contains_key("right_arm")
        && ch.contains_key("left_leg")
        && ch.contains_key("right_leg")
    {
        if !ch.contains_key("hat")
            && ch.get("right_arm").is_some_and(|a| a.pose.y < -4.0)
        {
            return VanillaAnimKind::IronGolem;
        }
        if pose.carried_block || pose.screaming {
            return VanillaAnimKind::Enderman;
        }
        if pose.using_item {
            return VanillaAnimKind::Skeleton;
        }
        return VanillaAnimKind::Humanoid;
    }
    VanillaAnimKind::Generic
}

pub fn pose_from_entity_rig(spec: EntityRigSpec, pose: EntityRigPose) -> VanillaModelPose {
    let base = pose.base;
    VanillaModelPose {
        limb_swing: base.limb_swing,
        limb_swing_amount: base.limb_swing_amount,
        head_yaw_deg: base.head_yaw_deg,
        head_pitch_deg: base.head_pitch_deg,
        attack_time: base.swing_progress,
        age_ticks: base.age_ticks,
        sneaking: base.sneaking,
        riding: false,
        sitting: pose.sitting,
        angry: pose.screaming || pose.using_item,
        on_ground: true,
        baby: base.baby,
        saddled: false,
        eat_position_scale: 0.0,
        eat_angle_scale: 0.0,
        entity_scale: if spec.translucent_shell && spec.width > 0.0 {
            (spec.width / 0.52).max(0.25)
        } else {
            1.0
        },
    }
}

/// Build an entity's `#main` (or named suffix like `#fur`, `#outer`, `#armor`)
/// mesh directly from the extracted Vanilla 1.21.1 `LayerDefinitions` catalog.
pub fn build_vanilla_entity_layer(
    spec: EntityRigSpec,
    layer_suffix: &str,
    pose: EntityRigPose,
) -> Option<ExtrudedMesh> {
    let catalog = global_vanilla_entity_models()?;
    let key = format!("{}#{}", spec.name, layer_suffix);
    let layer = catalog.layer(&key)?;
    let anim = infer_vanilla_anim_kind(layer, &pose);
    let vpose = pose_from_entity_rig(spec, pose);
    let mut mesh = build_vanilla_entity_mesh(catalog, &key, anim, &vpose, [1.0; 4], -1)?;
    if pose.swell_amount > 0.0 && anim == VanillaAnimKind::Creeper {
        let [sx, sy, sz] = crate::ber_vanilla_parity::creeper_swell_scale(pose.swell_amount);
        mesh.affine([[sx, 0.0, 0.0], [0.0, sy, 0.0], [0.0, 0.0, sz]], [0.0; 3], [0.0; 3]);
    }
    Some(mesh)
}
#[cfg(test)]
mod tests {
    use super::*;
    use VanillaAnimKind::*;
    fn load_catalog() -> Option<VanillaEntityModelCatalog> {
        let owned = Path::new(env!("CARGO_MANIFEST_DIR")).join("../assets/entity_models_1211.json");
        let paths = [
            Path::new("assets/entity_models_1211.json"),
            Path::new("../assets/entity_models_1211.json"),
            owned.as_path(),
        ];
        let path = paths.into_iter().find(|p| p.is_file())?;
        let text = std::fs::read_to_string(path).expect("read model catalog");
        Some(VanillaEntityModelCatalog::parse_json(&text).expect("parse model catalog"))
    }
    fn build(
        c: &VanillaEntityModelCatalog,
        k: &str,
        a: VanillaAnimKind,
        p: &VanillaModelPose,
    ) -> ExtrudedMesh {
        build_vanilla_entity_mesh(c, k, a, p, [1.; 4], -1).unwrap_or_else(|| panic!("{k}"))
    }
    fn bounds(mesh: &ExtrudedMesh) -> ([f32; 3], [f32; 3]) {
        assert!(!mesh.quads.is_empty());
        let (mut lo, mut hi) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
        for q in &mesh.quads {
            assert!(q.positions.iter().flatten().all(|v| v.is_finite()));
            assert!(q.uv.iter().flatten().all(|v| (0. ..=1.).contains(v)));
            let n = q.normal.iter().map(|v| v * v).sum::<f32>().sqrt();
            assert!((n - 1.).abs() < 1e-3);
            let cr = cross(
                sub3(q.positions[1], q.positions[0]),
                sub3(q.positions[2], q.positions[0]),
            );
            assert!(cr.iter().zip(q.normal).map(|(a, b)| a * b).sum::<f32>() > 0.);
            for v in &q.positions {
                for i in 0..3 {
                    lo[i] = lo[i].min(v[i]);
                    hi[i] = hi[i].max(v[i]);
                }
            }
        }
        (lo, hi)
    }
    #[test]
    fn sheep_main_and_fur_match_vanilla() {
        let Some(cat) = load_catalog() else {
            return;
        };
        assert_eq!(cat.layers.len(), 213);
        let main_cat = cat.layer("minecraft:sheep#main").expect("main");
        assert_eq!((main_cat.tex_w, main_cat.tex_h), (64, 32));
        assert_eq!(main_cat.root.children.len(), 6);
        assert_eq!(main_cat.root.children["head"].pose.y, 6.);
        let p = VanillaModelPose::default();
        let main = build(&cat, "minecraft:sheep#main", Quadruped, &p);
        let fur = build(&cat, "minecraft:sheep#fur", Sheep, &p);
        let (mlo, mhi) = bounds(&main);
        let (flo, fhi) = bounds(&fur);
        assert_eq!((main.quad_count(), fur.quad_count()), (36, 36));
        assert!(mlo[1] >= 0. && (mlo[1] - 0.001).abs() < 0.002);
        assert!(flo[1] > mlo[1] + 0.2);
        assert!(fhi[0] > mhi[0] + 0.02);
        let fc = cat.layer("minecraft:sheep#fur").expect("fur");
        assert_eq!(fc.root.children["body"].cubes[0].grow, [1.75; 3]);
        let leg = &fc.root.children["right_hind_leg"].cubes[0];
        assert_eq!((leg.dim, leg.grow), ([4., 6., 4.], [0.5; 3]));
    }
    #[test]
    fn box_winding_points_outward() {
        let Some(cat) = load_catalog() else {
            return;
        };
        let mesh = build(
            &cat,
            "minecraft:slime#outer",
            Slime,
            &VanillaModelPose::default(),
        );
        let (lo, hi) = bounds(&mesh);
        let center = [0, 1, 2].map(|i| (lo[i] + hi[i]) * 0.5);
        assert_eq!(mesh.quad_count(), 6);
        for q in &mesh.quads {
            let c = [0, 1, 2].map(|i| q.positions.iter().map(|p| p[i]).sum::<f32>() / 4.);
            let out = [0, 1, 2].map(|i| c[i] - center[i]);
            assert!(out.iter().zip(q.normal).map(|(a, b)| a * b).sum::<f32>() > 0.);
        }
    }
    #[test]
    fn animates_families_and_handles_tint_and_missing() {
        let Some(cat) = load_catalog() else {
            return;
        };
        let rest = VanillaModelPose::default();
        assert!(cat.layer("minecraft:missing#main").is_none());
        assert!(build_vanilla_entity_mesh(
            &cat,
            "minecraft:missing#main",
            Generic,
            &rest,
            [1.; 4],
            -1
        )
        .is_none());
        let walk = VanillaModelPose {
            limb_swing: 1.3,
            limb_swing_amount: 1.,
            ..rest
        };
        let a = bounds(&build(&cat, "minecraft:zombie#main", Zombie, &rest));
        let b = bounds(&build(&cat, "minecraft:zombie#main", Zombie, &walk));
        assert_ne!(a, b);
        let t = build_vanilla_entity_mesh(
            &cat,
            "minecraft:sheep#main",
            Quadruped,
            &rest,
            [1., 0.5, 0.25, 0.5],
            -1,
        )
        .expect("tint");
        assert!(t.quads.iter().all(|q| q.tint_index & 0x0100_0000 != 0));
        assert!(t
            .quads
            .iter()
            .all(|q| crate::vanilla_plus_3d::quad_alpha_byte(q.tint_index) < 255));
    }
}
