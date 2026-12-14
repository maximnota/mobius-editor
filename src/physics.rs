//! Loose parts: Roblox parts that aren't anchored fall, tumble and get pushed around.
//!
//! Parts joined by welds (Weld, WeldConstraint, Motor6D...) or constraints move as one
//! *assembly*; an assembly with any anchored part stays put. Figures (models with a Humanoid)
//! are left to their own code. Each loose assembly is one rapier body in the character's
//! physics world (see `Character`), so the player bumps into it and pushes it.
//!
//! In multiplayer the players' machines do this work, not the server: the server gives each
//! assembly to the nearest player (`owners`), whose machine simulates it and sends where its
//! parts went; everyone else's follows along (as kinematic bodies, moved to where the network
//! says). The owners are trusted. Alone (one world), everything is simulated here.
use std::collections::{HashMap, HashSet};

use glam::{EulerRot, Mat4, Quat, Vec3};
use rapier3d::control::CharacterCollision;
use rapier3d::dynamics::{RigidBodyBuilder, RigidBodyHandle, RigidBodyType};
use rapier3d::geometry::{ColliderBuilder, ColliderHandle, Group, InteractionGroups};
use rapier3d::math as rm;
use rapier3d::pipeline::{PhysicsWorld, QueryFilter};

use crate::scene::{Entity, EntityId, Scene, Shape};

/// Roblox's parts (what can be in an assembly).
const PARTS: [&str; 10] = ["Part", "MeshPart", "UnionOperation", "NegateOperation", "WedgePart", "CornerWedgePart", "TrussPart", "SpawnLocation", "Seat", "VehicleSeat"];
/// Joints holding two parts together (Part0, Part1).
pub(crate) const JOINTS: [&str; 8] = ["Weld", "WeldConstraint", "ManualWeld", "Snap", "Motor6D", "Motor", "Glue", "RigidConstraint"];
/// Constraints that don't hold two parts as one: GUI ones, NoCollisionConstraint, and the
/// mechanical ones and movers, which `constraints` makes joints and forces of. The rest (ones
/// not simulated yet) are taken as holding their parts rigidly, so nothing falls apart.
const NOT_HOLDING: [&str; 5] = ["NoCollisionConstraint", "UIAspectRatioConstraint", "UISizeConstraint", "UITextSizeConstraint", "UIGridStyleLayout"];
/// Roblox's plastic, in its units (g/cm³).
const DENSITY: f32 = 0.7;
/// Roblox's gravity, studs/s².
pub(crate) const GRAVITY: f32 = 196.2;
/// Physics runs at this rate, however fast frames come.
const STEP: f32 = 1.0 / 60.0;
/// ...and at this one with joints and constraints (cars, machines), as Roblox's does always: rapier
/// turns nothing more than an eighth of a turn a step, so at 60 a second no wheel could spin faster
/// than 47 radians a second (a car's 3-stud wheels: 70 studs a second, and sliding rather than
/// gripping when its motors want more), and the joints hold better in smaller steps.
const FINE_STEP: f32 = 1.0 / 240.0;
/// Roblox deletes what falls this far; here it just stops.
const FALLEN: f32 = -500.0;
/// How heavy the player is, pushing things.
pub const CHARACTER_MASS: f32 = 15.0;

/// Parts moving as one.
#[derive(Clone, Debug, PartialEq)]
pub struct Assembly {
    /// Its biggest part: what it's known by.
    pub root: EntityId,
    pub parts: Vec<EntityId>,
}

fn class(e: &Entity) -> &str {
    e.roblox.as_ref().map_or("", |r| r.class.as_str())
}

pub(crate) fn is_part(e: &Entity) -> bool {
    PARTS.contains(&class(e))
}

fn size_of(e: &Entity) -> Vec3 {
    e.roblox.as_ref().and_then(|r| r.size).unwrap_or(e.transform.scale).abs()
}

fn reference(e: &Entity, key: &str) -> Option<EntityId> {
    let v = e.roblox.as_ref()?.props.get(key)?;
    (v.get("t")?.as_str()? == "Ref").then(|| v.get("v")?.as_u64())?
}

fn enabled(e: &Entity) -> bool {
    crate::constraints::enabled(e)
}

/// A constraint that holds its two parts as one assembly.
fn holds(class: &str) -> bool {
    class.ends_with("Constraint")
        && !NOT_HOLDING.contains(&class)
        && !crate::constraints::MECHANICAL.contains(&class)
        && !crate::constraints::MOVERS.contains(&class)
}

/// Models with a Humanoid (till they die and fall apart).
fn figures(scene: &Scene) -> HashSet<EntityId> {
    scene.entities.iter().filter(|e| class(e) == "Humanoid" && crate::constraints::boolean(e, "Dead") != Some(true)).filter_map(|e| e.parent).collect()
}

/// The joints holding a part to others.
pub fn joints_of(scene: &Scene, part: EntityId) -> Vec<EntityId> {
    let holds = |e: &&Entity| JOINTS.contains(&class(e)) && (reference(e, "Part0") == Some(part) || reference(e, "Part1") == Some(part));
    scene.entities.iter().filter(holds).map(|e| e.id).collect()
}

/// The loose assemblies in a scene (no anchored part; in the Workspace; not a figure).
pub fn assemblies(scene: &Scene) -> Vec<Assembly> {
    let Some(workspace) = scene.entities.iter().find(|e| class(e) == "Workspace").map(|e| e.id) else { return Vec::new() };
    let figures = figures(scene);
    let in_world = |e: &Entity| {
        let mut p = e.parent;
        let mut guard = 0;
        while let Some(id) = p {
            if figures.contains(&id) {
                return false;
            }
            if id == workspace {
                return scene.active_in_hierarchy(e.id);
            }
            p = scene.get(id).and_then(|x| x.parent);
            guard += 1;
            if guard > 1000 {
                return false;
            }
        }
        false
    };
    let anchored = |e: &Entity| e.roblox.as_ref().is_some_and(|r| r.anchored);
    let parts: Vec<&Entity> = scene.entities.iter().filter(|e| !anchored(e) && is_part(e) && in_world(e)).collect();
    if parts.is_empty() {
        return Vec::new(); //nothing loose at all (most places)
    }
    let index: HashMap<EntityId, usize> = parts.iter().enumerate().map(|(i, e)| (e.id, i)).collect();
    let mut up: Vec<usize> = (0..parts.len()).collect();
    fn find(up: &mut [usize], mut i: usize) -> usize {
        while up[i] != i {
            up[i] = up[up[i]];
            i = up[i];
        }
        i
    }
    //(joined to something anchored)
    let mut held = vec![false; parts.len()];
    let mut join = |a: EntityId, b: EntityId| match (index.get(&a), index.get(&b)) {
        (Some(&a), Some(&b)) => {
            let (ra, rb) = (find(&mut up, a), find(&mut up, b));
            up[ra] = rb;
        }
        (Some(&i), None) if scene.get(b).is_some_and(|e| is_part(e) && in_world(e)) => held[i] = true,
        (None, Some(&i)) if scene.get(a).is_some_and(|e| is_part(e) && in_world(e)) => held[i] = true,
        _ => {}
    };
    for e in &scene.entities {
        let c = class(e);
        let joint = JOINTS.contains(&c);
        if !joint && !holds(c) || !enabled(e) {
            continue;
        }
        if joint {
            if let (Some(a), Some(b)) = (reference(e, "Part0"), reference(e, "Part1")) {
                join(a, b);
            }
        } else {
            //between attachments: the parts they're in
            let part = |key: &str| reference(e, key).and_then(|a| scene.get(a)).and_then(|a| a.parent);
            if let (Some(a), Some(b)) = (part("Attachment0"), part("Attachment1")) {
                join(a, b);
            }
        }
    }
    let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..parts.len() {
        let r = find(&mut up, i);
        groups.entry(r).or_default().push(i);
    }
    let mut out: Vec<Assembly> = groups.into_values()
        .filter(|g| !g.iter().any(|&i| held[i]))
        .map(|g| {
            let volume = |i: usize| { let s = size_of(parts[i]); s.x * s.y * s.z };
            let root = g.iter().copied().max_by(|&a, &b| volume(a).total_cmp(&volume(b)).then(parts[b].id.cmp(&parts[a].id))).unwrap();
            let mut ids: Vec<EntityId> = g.iter().map(|&i| parts[i].id).collect();
            ids.sort();
            Assembly { root: parts[root].id, parts: ids }
        })
        .collect();
    out.sort_by_key(|a| a.root);
    out
}

pub fn rv(v: Vec3) -> rm::Vector {
    rm::Vector::new(v.x, v.y, v.z)
}

pub fn gv(v: rm::Vector) -> Vec3 {
    Vec3::new(v.x, v.y, v.z)
}

pub fn pose(m: Mat4) -> rm::Pose {
    let (_, q, t) = m.to_scale_rotation_translation();
    rm::Pose::from_parts(rv(t), rm::Rotation::from_xyzw(q.x, q.y, q.z, q.w))
}

/// Part of the way from one rigid placement to another.
fn between_poses(a: Mat4, b: Mat4, t: f32) -> Mat4 {
    let (_, qa, pa) = a.to_scale_rotation_translation();
    let (_, qb, pb) = b.to_scale_rotation_translation();
    Mat4::from_rotation_translation(qa.slerp(qb, t), pa.lerp(pb, t))
}

pub fn matrix(p: &rm::Pose) -> Mat4 {
    let (t, q) = (p.translation, p.rotation);
    Mat4::from_rotation_translation(Quat::from_xyzw(q.x, q.y, q.z, q.w), Vec3::new(t.x, t.y, t.z))
}

/// Without scale: where something is and which way it faces.
pub fn rigid(m: Mat4) -> Mat4 {
    let (_, q, t) = m.to_scale_rotation_translation();
    Mat4::from_rotation_translation(q.normalize(), t)
}

/// PhysicsService's collision groups: which are solid to which. Kept on the Workspace, as the
/// place file has them: {"names": [...], "masks": [...]}, a bit in each mask for every group.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Groups {
    pub names: Vec<String>,
    pub masks: Vec<u32>,
}

impl Groups {
    pub const KEY: &str = "CollisionGroups";

    pub fn of(scene: &Scene) -> Groups {
        let saved = scene.entities.iter().find(|e| class(e) == "Workspace").and_then(|e| e.roblox.as_ref()?.props.get(Self::KEY));
        let list = |key: &str| saved.and_then(|s| s.get(key)?.as_array()).into_iter().flatten();
        Groups {
            names: list("names").filter_map(|n| n.as_str()).map(String::from).collect(),
            masks: list("masks").map(|m| m.as_u64().unwrap_or(u32::MAX as u64) as u32).collect(),
        }
    }

    fn index(&self, name: &str) -> usize {
        self.names.iter().position(|n| n == name).filter(|&i| i < 32).unwrap_or(0)
    }

    fn name_of(e: &Entity) -> &str {
        e.roblox.as_ref().and_then(|r| r.props.get("CollisionGroup")).and_then(|g| g.as_str()).unwrap_or("Default")
    }

    /// What a part in its group touches.
    pub fn touch(&self, e: &Entity) -> InteractionGroups {
        let i = self.index(Self::name_of(e));
        InteractionGroups::all().with_memberships(Group::from_bits_retain(1 << i)).with_filter(Group::from_bits_retain(self.masks.get(i).copied().unwrap_or(u32::MAX)))
    }

    /// Whether a group and a part are solid to each other.
    pub fn meet(&self, group: &str, e: &Entity) -> bool {
        let mask = self.masks.get(self.index(group)).copied().unwrap_or(u32::MAX);
        mask & (1 << self.index(Self::name_of(e))) != 0
    }
}

/// A part's collider, placed by `rel` (its matrix in the body's space, scale and all).
fn part_collider(e: &Entity, rel: Mat4, all_massless: bool, groups: &Groups) -> Option<ColliderBuilder> {
    let (shape, rel) = e.solid(rel);
    let builder = if matches!(shape, Shape::Primitive(_)) {
        crate::character::collider(&shape, rel)
    } else {
        //a mesh: the hull round its shape, or its box if the file can't be read
        crate::terrain::model_collider(e, rel, true).or_else(|| {
            let s = size_of(e);
            (s.min_element() > 1e-4).then(|| ColliderBuilder::cuboid(s.x / 2.0, s.y / 2.0, s.z / 2.0).position(pose(rel)))
        })
    }?;
    let solid = e.roblox.as_ref().is_some_and(|r| r.can_collide);
    //(Massless counts only welded to something with mass, as on Roblox)
    let massless = !all_massless && is_massless(e);
    let (density, friction) = crate::constraints::physical(e).unwrap_or_else(|| material_physics(e));
    let builder = builder.density(if massless { 0.0 } else { density.max(0.01) }).friction(friction).restitution(0.0).user_data(e.id as u128);
    Some(if solid {
        builder.collision_groups(groups.touch(e))
    } else {
        builder.collision_groups(InteractionGroups::none()).solver_groups(InteractionGroups::none())
    })
}

/// A Roblox material's density and friction (Roblox's own numbers; Plastic's for one it hasn't).
pub(crate) fn material_physics(e: &Entity) -> (f32, f32) {
    let m = e.roblox.as_ref().map_or("", |r| r.material.as_str());
    match m {
        "SmoothPlastic" => (0.7, 0.2),
        "Neon" | "Fabric" => (0.7, if m == "Neon" { 0.3 } else { 0.35 }),
        "Wood" | "WoodPlanks" => (0.35, 0.48),
        "Marble" => (2.563, 0.2),
        "Slate" | "Granite" => (2.691, 0.4),
        "Concrete" => (2.403, 0.7),
        "Brick" => (1.922, 0.8),
        "Pebble" => (2.403, 0.4),
        "Cobblestone" | "Rock" | "Limestone" | "Pavement" | "Sandstone" => (2.691, 0.5),
        "Basalt" => (2.691, 0.7),
        "CrackedLava" => (2.691, 0.65),
        "Metal" => (7.85, 0.4),
        "CorrodedMetal" => (7.85, 0.7),
        "DiamondPlate" => (7.85, 0.35),
        "Foil" => (2.7, 0.4),
        "Grass" | "LeafyGrass" => (0.9, 0.4),
        "Ground" => (0.9, 0.45),
        "Mud" | "Snow" => (0.9, 0.3),
        "Ice" => (0.919, 0.02),
        "Glacier" => (0.919, 0.05),
        "Sand" => (1.602, 0.5),
        "Salt" => (2.163, 0.5),
        "Glass" | "ForceField" => (2.4, 0.25),
        "Asphalt" => (2.36, 0.8),
        _ => (DENSITY, 0.3),
    }
}

fn is_massless(e: &Entity) -> bool {
    e.roblox.as_ref().and_then(|r| r.props.get("Massless")).and_then(|v| v.as_bool()) == Some(true)
}

/// What about a part, changed, means its assembly is made again (not just moved).
#[derive(PartialEq)]
struct Key {
    anchored: bool,
    solid: bool,
    size: [u32; 3],
    parent: Option<EntityId>,
    active: bool,
    group: String,
}

fn key(scene: &Scene, e: &Entity) -> Key {
    let s = size_of(e);
    Key {
        anchored: e.roblox.as_ref().is_some_and(|r| r.anchored),
        solid: e.roblox.as_ref().is_some_and(|r| r.can_collide),
        size: [s.x.to_bits(), s.y.to_bits(), s.z.to_bits()],
        parent: e.parent,
        active: scene.active_in_hierarchy(e.id),
        group: Groups::name_of(e).to_string(),
    }
}

struct Body {
    handle: RigidBodyHandle,
    /// Each part, and its matrix in the body's space.
    parts: Vec<(EntityId, Mat4)>,
    /// Where the root part was when last looked at (to see when something else moved it).
    known: Mat4,
    simulated: bool,
    /// Where the body was before the last step (None: it was put somewhere, no gliding from
    /// there): parts are drawn between that and where it is now, as far as the time between
    /// steps has gone, so they move smoothly at any frame rate, not in physics-step jumps.
    before: Option<Mat4>,
}

/// The loose assemblies in a physics world, kept in step with the scene.
#[derive(Default)]
pub struct Loose {
    bodies: HashMap<EntityId, Body>,
    /// Part -> its assembly's root.
    part_of: HashMap<EntityId, EntityId>,
    keys: HashMap<EntityId, Key>,
    /// Which assemblies (roots) this machine simulates; None: all of them.
    owned: Option<HashSet<EntityId>>,
    /// Parts it moved since last asked (to send).
    moved: Vec<EntityId>,
    behind: f32,
    /// Fell out of the world: left alone.
    fallen: HashSet<EntityId>,
    /// There's anything loose at all (the scene is checked again only when parts change).
    any: bool,
    /// Joints and movers between them (see `constraints`).
    constraints: crate::constraints::Constraints,
    /// Each part's collider.
    colliders: HashMap<EntityId, ColliderHandle>,
    /// Parts welded to a figure, which go where it goes: the part, the figure's part and where
    /// the one is from the other.
    worn: Vec<(EntityId, EntityId, Mat4)>,
}

impl Loose {
    /// There are loose parts (being simulated or followed).
    pub fn active(&self) -> bool {
        self.any
    }

    pub fn contains(&self, part: EntityId) -> bool {
        self.part_of.contains_key(&part) || self.worn.iter().any(|w| w.0 == part)
    }

    /// Puts what's welded to figures where those are now.
    pub fn carry(&self, scene: &mut Scene) {
        for &(part, on, offset) in &self.worn {
            if scene.get(on).is_none() {
                continue;
            }
            let local = scene.parent_matrix(part).inverse() * rigid(scene.world_matrix(on)) * offset;
            if let Some(e) = scene.get_mut(part) {
                let scale = e.transform.scale;
                e.transform.set_from_matrix(local);
                e.transform.scale = scale;
            }
        }
    }

    /// The parts of what this machine simulates.
    pub fn owned_parts(&self) -> HashSet<EntityId> {
        self.bodies.iter().filter(|(_, b)| b.simulated).flat_map(|(_, b)| b.parts.iter().map(|(id, _)| *id)).collect()
    }

    /// Parts moved since last asked.
    pub fn take_moved(&mut self) -> Vec<EntityId> {
        let mut moved = std::mem::take(&mut self.moved);
        moved.sort();
        moved.dedup();
        moved
    }

    /// Makes every loose assembly a body (again).
    pub fn build(&mut self, physics: &mut PhysicsWorld, scene: &Scene) {
        physics.gravity = rv(Vec3::new(0.0, -GRAVITY, 0.0));
        //keep how things were moving
        let mut motion: HashMap<EntityId, (rm::Vector, rm::Vector)> = HashMap::new();
        self.constraints.clear(physics);
        self.colliders.clear();
        for (root, b) in self.bodies.drain() {
            if let Some(body) = physics.bodies.get(b.handle) {
                motion.insert(root, (body.linvel(), body.angvel()));
            }
            physics.remove_body_with_colliders(b.handle, true);
        }
        self.part_of.clear();
        self.keys.clear();
        let mut found = assemblies(scene);
        self.worn.clear();
        let figures = figures(scene);
        let in_figure = |id: EntityId| figures.iter().any(|&f| scene.is_descendant(id, f));
        for e in scene.entities.iter().filter(|e| JOINTS.contains(&class(e)) && enabled(e)) {
            let (Some(a), Some(b)) = (reference(e, "Part0"), reference(e, "Part1")) else { continue };
            let Some((part, on)) = (match (in_figure(a), in_figure(b)) {
                (true, false) => Some((b, a)),
                (false, true) => Some((a, b)),
                _ => None,
            }) else { continue };
            if scene.get(part).is_some_and(|e| class(e).ends_with("Seat")) {
                continue; //(sitting: the figure goes where the seat goes)
            }
            if let Some(i) = found.iter().position(|f| f.parts.contains(&part)) {
                let from = rigid(scene.world_matrix(on)).inverse();
                self.worn.extend(found.remove(i).parts.into_iter().map(|p| (p, on, from * scene.world_matrix(p))));
            }
        }
        self.any = !found.is_empty();
        let groups = Groups::of(scene);
        for a in found {
            if self.fallen.contains(&a.root) {
                continue;
            }
            if scene.get(a.root).is_none() {
                continue;
            }
            let at = rigid(scene.world_matrix(a.root));
            let simulated = self.owned.as_ref().is_none_or(|o| o.contains(&a.root));
            let mut builder = if simulated { RigidBodyBuilder::dynamic() } else { RigidBodyBuilder::kinematic_position_based() };
            builder = builder.pose(pose(at)).can_sleep(true).ccd_enabled(true);
            if let Some((lin, ang)) = motion.get(&a.root) {
                builder = builder.linvel(*lin).angvel(*ang);
            }
            let handle = physics.insert_body(builder);
            let mut parts = Vec::new();
            let inverse = at.inverse();
            let all_massless = a.parts.iter().all(|id| scene.get(*id).is_none_or(is_massless));
            for &id in &a.parts {
                let Some(e) = scene.get(id) else { continue };
                let rel = inverse * scene.world_matrix(id);
                if let Some(c) = part_collider(e, rel, all_massless, &groups) {
                    self.colliders.insert(id, physics.insert_collider(c, Some(handle)));
                }
                parts.push((id, rel));
                self.part_of.insert(id, a.root);
                self.keys.insert(id, key(scene, e));
            }
            self.bodies.insert(a.root, Body { handle, parts, known: at, simulated, before: None });
        }
        let (bodies, part_of) = (&self.bodies, &self.part_of);
        let locate = |part: EntityId| part_of.get(&part).and_then(|root| bodies.get(root)).map(|b| b.handle);
        self.constraints.build(physics, scene, &locate, &self.colliders);
    }

    /// How a part's assembly is moving (linear, at its centre of mass, and angular).
    #[cfg(test)]
    pub fn velocity(&self, physics: &PhysicsWorld, part: EntityId) -> Option<(Vec3, Vec3)> {
        let body = physics.bodies.get(self.bodies.get(self.part_of.get(&part)?)?.handle)?;
        let (l, a) = (body.linvel(), body.angvel());
        Some((Vec3::new(l.x, l.y, l.z), Vec3::new(a.x, a.y, a.z)))
    }

    /// Scripts set how parts move.
    pub fn apply(&mut self, physics: &mut PhysicsWorld, pushes: &[(EntityId, crate::scripting::Push)]) {
        use crate::scripting::Push;
        for (part, push) in pushes {
            let Some(b) = self.part_of.get(part).and_then(|r| self.bodies.get(r)) else { continue };
            if !b.simulated {
                continue;
            }
            let Some(body) = physics.bodies.get_mut(b.handle) else { continue };
            match *push {
                Push::Velocity(v) => body.set_linvel(rv(v), true),
                Push::Spin(v) => body.set_angvel(rv(v), true),
                Push::Impulse(v) => body.apply_impulse(rv(v), true),
                Push::AngularImpulse(v) => body.apply_torque_impulse(rv(v), true),
            }
        }
    }

    /// Every loose part's velocities (see `velocity`).
    pub fn velocities(&self, physics: &PhysicsWorld, out: &mut HashMap<EntityId, (Vec3, Vec3)>) {
        out.clear();
        for b in self.bodies.values() {
            let Some(body) = physics.bodies.get(b.handle) else { continue };
            let (l, a) = (body.linvel(), body.angvel());
            let v = (Vec3::new(l.x, l.y, l.z), Vec3::new(a.x, a.y, a.z));
            for (id, _) in &b.parts {
                out.insert(*id, v);
            }
        }
    }

    /// Which assemblies this machine simulates (None: all); the rest follow the scene.
    pub fn set_owned(&mut self, physics: &mut PhysicsWorld, owned: Option<HashSet<EntityId>>) {
        if owned == self.owned {
            return;
        }
        self.owned = owned;
        for (root, b) in &mut self.bodies {
            let simulated = self.owned.as_ref().is_none_or(|o| o.contains(root));
            if simulated != b.simulated {
                b.simulated = simulated;
                if let Some(body) = physics.bodies.get_mut(b.handle) {
                    let kind = if simulated { RigidBodyType::Dynamic } else { RigidBodyType::KinematicPositionBased };
                    body.set_body_type(kind, true);
                }
            }
        }
    }

    /// Scripts or the network changed these: anything that changes an assembly makes them
    /// again; moves are picked up by `step`.
    pub fn refresh(&mut self, physics: &mut PhysicsWorld, scene: &Scene, changed: &[EntityId]) {
        let rebuild = changed.iter().any(|&id| match scene.get(id) {
            None => self.part_of.contains_key(&id),
            Some(e) if is_part(e) => match self.keys.get(&id) {
                Some(k) => *k != key(scene, e),
                //a new loose part (or one that was anchored, or out of the world)
                None => !e.roblox.as_ref().is_some_and(|r| r.anchored),
            },
            Some(e) if class(e) == "Workspace" => true, //(the collision groups)
            Some(e) => JOINTS.contains(&class(e)) || class(e).ends_with("Constraint") || crate::constraints::MOVERS.contains(&class(e)),
        });
        if rebuild {
            self.build(physics, scene);
        }
    }

    /// Water pushes up whatever's in it by as much as it's pushed aside (so wood floats, and
    /// metal sinks), and slows it down.
    fn float(&self, physics: &mut PhysicsWorld, scene: &Scene, water: &crate::roblox_terrain::Grid, dt: f32) {
        for b in self.bodies.values().filter(|b| b.simulated) {
            let Some(body) = physics.bodies.get_mut(b.handle).filter(|body| !body.is_sleeping()) else { continue };
            let at = matrix(body.position());
            for (id, rel) in &b.parts {
                let Some(e) = scene.get(*id).filter(|e| e.roblox.as_ref().is_some_and(|r| r.can_collide)) else { continue };
                let size = size_of(e);
                let place = at * *rel;
                let volume = size.element_product() * if matches!(&e.shape, Shape::Primitive(p) if p == "sphere") { 0.52 } else { 1.0 };
                //(an eighth of it at each corner, so it's turned level)
                for i in 0..8 {
                    let corner = Vec3::new((i & 1) as f32, (i >> 1 & 1) as f32, (i >> 2) as f32) - 0.5;
                    let point = place.transform_point3(corner * size * 0.5);
                    let Some(level) = crate::ground::Voxels::water(water, point) else { continue };
                    let deep = ((level - point.y) / (size.min_element() * 0.25).max(0.1)).min(1.0);
                    let pushed = volume / 8.0 * deep;
                    let speed = gv(body.velocity_at_point(rv(point)));
                    let drag = speed * pushed.min(body.mass() / 8.0) * 1.5;
                    body.apply_impulse_at_point(rv((Vec3::Y * GRAVITY * pushed - drag) * dt), rv(point), true);
                }
            }
        }
    }

    /// Runs the physics for a frame: what moved it elsewhere moves its body, what it simulates
    /// moves its parts.
    pub fn step(&mut self, physics: &mut PhysicsWorld, scene: &mut Scene, dt: f32, water: Option<&crate::roblox_terrain::Grid>) {
        if !self.any {
            return;
        }
        //moved by something else (a script, the network): the body goes there
        for (root, b) in &mut self.bodies {
            let now = rigid(scene.world_matrix(*root));
            if now.abs_diff_eq(b.known, 1e-3) {
                continue;
            }
            b.known = now;
            //(the body's at the root part's place, by how it was built)
            let at = now * b.parts.iter().find(|(id, _)| id == root).map_or(Mat4::IDENTITY, |(_, rel)| rigid(*rel).inverse());
            b.before = None;
            if let Some(body) = physics.bodies.get_mut(b.handle) {
                if b.simulated {
                    body.set_position(pose(at), true);
                } else {
                    body.set_next_kinematic_position(pose(at));
                }
            }
        }
        self.behind = (self.behind + dt).min(STEP * 4.0);
        let mut stepped = false;
        let joints = !self.constraints.is_empty();
        let step = if joints { FINE_STEP } else { STEP };
        if joints && self.behind >= step {
            self.constraints.update(physics, scene, dt);
        }
        while self.behind >= step {
            self.behind -= step;
            for b in self.bodies.values_mut().filter(|b| b.simulated) {
                b.before = physics.bodies.get(b.handle).map(|body| matrix(body.position()));
            }
            if let Some(water) = water {
                self.float(physics, scene, water, step);
            }
            physics.integration_parameters.dt = step;
            if joints {
                self.constraints.push(physics, scene, step);
                physics.step_with_events(&self.constraints.hooks(), &());
            } else {
                physics.step();
            }
            stepped = true;
        }
        //(how far from the last step to the next the time is)
        let between = (self.behind / step).clamp(0.0, 1.0);
        if !stepped && !self.bodies.values().any(|b| b.simulated && b.before.is_some()) {
            return;
        }
        //where the simulated ones went
        let mut fell = Vec::new();
        for (root, b) in &mut self.bodies {
            if !b.simulated {
                continue;
            }
            let Some(body) = physics.bodies.get(b.handle) else { continue };
            if body.is_sleeping() {
                continue;
            }
            let real = matrix(body.position());
            if real.w_axis.y < FALLEN {
                fell.push(*root);
            }
            let at = match b.before {
                Some(before) => between_poses(before, real, between),
                None => real,
            };
            for (id, rel) in &b.parts {
                let world = at * *rel;
                let parent = scene.get(*id).and_then(|e| e.parent).map_or(Mat4::IDENTITY, |p| scene.world_matrix(p));
                let local = parent.inverse() * world;
                if let Some(t) = scene.place_mut(*id) {
                    let (_, q, p) = local.to_scale_rotation_translation();
                    let (x, y, z) = q.to_euler(EulerRot::XYZ);
                    t.position = p;
                    t.rotation = Vec3::new(x.to_degrees(), y.to_degrees(), z.to_degrees());
                }
                self.moved.push(*id);
            }
            b.known = rigid(scene.world_matrix(*root));
        }
        for root in fell {
            if let Some(b) = self.bodies.remove(&root) {
                physics.remove_body_with_colliders(b.handle, true);
                for (id, _) in b.parts {
                    self.part_of.remove(&id);
                }
            }
            self.fallen.insert(root);
        }
    }

    /// The player walked into things: they get pushed.
    pub fn push(&self, physics: &mut PhysicsWorld, controller: &rapier3d::control::KinematicCharacterController, shape: &dyn rapier3d::geometry::Shape, collisions: &[CharacterCollision], dt: f32) {
        if collisions.is_empty() || !self.any {
            return;
        }
        let PhysicsWorld { broad_phase, narrow_phase, bodies, colliders, .. } = physics;
        let mut queries = broad_phase.as_query_pipeline_mut(narrow_phase.query_dispatcher(), bodies, colliders, QueryFilter::default());
        controller.solve_character_collision_impulses(dt, &mut queries, shape, CHARACTER_MASS, collisions);
    }
}

#[cfg(all(test, feature = "roblox"))]
mod tests {
    use std::f32::consts::FRAC_PI_2;

    use serde_json::json;

    use super::*;
    use crate::scripting::Push;
    use crate::testing::{Place, Yard};

    #[test]
    fn welded_parts_are_one_assembly_and_anchoring_holds_them() {
        let mut place = Place::new("assemblies");
        let a = place.loose("Big", Vec3::new(0.0, 5.0, 0.0), Vec3::new(4.0, 2.0, 4.0));
        let b = place.loose("Small", Vec3::new(0.0, 6.5, 0.0), Vec3::ONE);
        place.weld(a, b);
        let lone = place.loose("Lone", Vec3::new(10.0, 5.0, 0.0), Vec3::ONE);
        let held = place.loose("Held", Vec3::new(20.0, 5.0, 0.0), Vec3::ONE);
        let post = place.part("Post", "Part", Vec3::new(20.0, 2.0, 0.0), Vec3::ONE);
        place.weld(held, post);
        //a figure's parts are left to it
        let model = place.add("Npc", "Model", Some(place.workspace));
        place.add("Humanoid", "Humanoid", Some(model));
        let leg = place.loose("Leg", Vec3::new(30.0, 5.0, 0.0), Vec3::ONE);
        place.scene.set_parent(leg, Some(model));

        let found = assemblies(&place.scene);
        assert_eq!(found, vec![Assembly { root: a, parts: vec![a, b] }, Assembly { root: lone, parts: vec![lone] }]);
    }

    /// At 144 frames a second (physics steps 60 times), a falling part moves every frame, by about
    /// as much as its speed says: drawn between steps, not jumping a step at a time.
    #[test]
    fn falling_parts_move_smoothly_between_steps() {
        let mut place = Place::new("falling");
        let block = place.loose("Block", Vec3::new(0.0, 200.0, 0.0), Vec3::splat(2.0));
        let mut yard = Yard::new(place);
        let dt = 1.0 / 144.0;
        let mut last = yard.at(block).w_axis.y;
        for frame in 0..144 {
            yard.step(dt);
            let y = yard.at(block).w_axis.y;
            if frame > 20 {
                let fell = last - y;
                let expected = -yard.velocity(block).0.y * dt;
                assert!((fell - expected).abs() < expected * 0.35, "frame {frame}: fell {fell:.3}, at its speed {expected:.3}");
            }
            last = y;
        }
    }

    #[test]
    fn loose_parts_fall_and_land_together() {
        let mut place = Place::new("landing");
        place.part("Ground", "Part", Vec3::new(0.0, -0.5, 0.0), Vec3::new(100.0, 1.0, 100.0));
        let a = place.loose("Big", Vec3::new(0.0, 10.0, 0.0), Vec3::new(4.0, 2.0, 4.0));
        let b = place.loose("Small", Vec3::new(0.0, 11.5, 0.0), Vec3::ONE);
        place.weld(a, b);
        let mut yard = Yard::new(place);
        yard.run(3.0);
        let (ya, yb) = (yard.at(a).w_axis.y, yard.at(b).w_axis.y);
        assert!((ya - 1.0).abs() < 0.1, "the big part rests on the ground: {ya}");
        assert!((yb - ya - 1.5).abs() < 0.05, "the welded part stays on top: {yb} {ya}");
        assert!(yard.loose.take_moved().contains(&b));

        //someone else simulates it: it follows the scene instead
        yard.loose.set_owned(&mut yard.physics, Some(HashSet::new()));
        for part in [a, b] {
            yard.place.scene.get_mut(part).unwrap().transform.position.x = 5.0;
        }
        yard.run(0.2);
        assert_eq!(yard.at(a).w_axis.x, 5.0);
        assert!(yard.loose.take_moved().is_empty());
    }

    /// A part's own density is what it weighs: something heavy knocks a light ball aside, where one
    /// of plain plastic would stop it (Racing's tumbleweeds stopped the car dead).
    #[test]
    fn a_light_ball_is_knocked_aside() {
        let kept = |density: f32| {
            let mut place = Place::new("density");
            let block = place.loose("Block", Vec3::new(0.0, 100.0, 0.0), Vec3::new(6.0, 3.0, 12.0));
            let ball = place.ball("Ball", Vec3::new(0.0, 100.0, -12.0), 7.0);
            place.set(ball, "CustomPhysicalProperties", json!({"t": "PhysicalProperties", "v": [density, 0.3, 0.5, 1.0, 1.0]}));
            let mut yard = Yard::new(place);
            yard.push(block, Push::Velocity(Vec3::new(0.0, 0.0, -65.0)));
            yard.run(0.5);
            yard.velocity(block).0.z / -65.0
        };
        let (light, plain) = (kept(0.1), kept(0.7));
        assert!(light > 0.85, "a light one hardly slows it: {light}");
        assert!(plain < 0.7, "one of plastic does: {plain}");
    }

    /// A constraint the place saved switched off does nothing, until a script turns it on (Racing's
    /// car has one that rights it when it's flipped: left on, it fought the steering).
    #[test]
    fn a_constraint_saved_off_does_nothing() {
        let turned = |on: bool| {
            let mut place = Place::new("saved-off");
            let body = place.loose("Body", Vec3::new(0.0, 100.0, 0.0), Vec3::new(4.0, 1.0, 8.0));
            let align = place.constraint("AlignOrientation", (body, body), [Mat4::from_translation(Vec3::Y * 100.0); 2], json!({
                "Mode": {"t": "Enum", "e": "OrientationAlignmentMode", "v": "OneAttachment"},
                //(a quarter turn about Y)
                "CFrame": {"t": "CFrame", "v": [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, -1.0, 0.0, 0.0]},
                "MaxTorque": 500000.0, "Responsiveness": 10.0,
            }));
            place.set(align, "Enabled", json!(on));
            let mut yard = Yard::new(place);
            yard.run(0.5);
            yard.at(body).x_axis.truncate().angle_between(Vec3::X)
        };
        assert!(turned(false) < 1e-3, "saved off, it leaves the part alone: turned {}", turned(false));
        assert!(turned(true) > 0.5, "on, it turns it: {}", turned(true));
    }

    /// The whole Racing car, as built there (sizes and joints from the place): ball wheels on
    /// cylindrical motors, the front ones on knuckles a rack steers through rods, springs from the
    /// chassis's mounts. It drives forward, turns when steered, and each wheel turns about its
    /// axle only (its tire shows any wobble).
    #[test]
    fn the_racing_car_drives_and_steers() {
        let mut place = Place::new("car");
        let actuator = |kind: &str| json!({"t": "Enum", "e": "ActuatorType", "v": kind});
        place.part("Ground", "Part", Vec3::new(0.0, -0.5, 0.0), Vec3::new(1000.0, 1.0, 1000.0));
        //(the wheels carry the chassis, and the rack and knuckles go through it)
        let chassis = place.ghost("Chassis", Vec3::new(0.0, 2.1, 0.0), Vec3::new(5.0, 1.0, 13.0));
        let middle = Vec3::new(0.0, 2.1, -3.3);
        let rack = place.ghost("SteeringRack", middle, Vec3::new(2.0, 0.4, 0.4));
        let slider = place.constraint("PrismaticConstraint", (chassis, rack), [Mat4::from_translation(middle); 2], json!({
            "ActuatorType": actuator("Servo"), "TargetPosition": 0.0, "Speed": 10.0, "ServoMaxForce": 500000.0,
            "LinearResponsiveness": 30.0, "LimitsEnabled": true, "LowerLimit": -1.0, "UpperLimit": 1.0,
        }));
        //(Attachment0 X up; Y outward on the left, inward on the right, as in the place)
        let up = Quat::from_rotation_z(FRAC_PI_2);
        let up_left = Quat::from_mat3(&glam::Mat3::from_cols(Vec3::Y, Vec3::X, Vec3::NEG_Z));
        let (mut wheels, mut motors, mut springs, mut hinges) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for (side, z) in [(1.0, -5.3), (-1.0, -5.3), (1.0, 5.6), (-1.0, 5.6)] {
            let hub = Vec3::new(4.0 * side, 1.5, z);
            let turned = Mat4::from_rotation_translation(if side > 0.0 { up } else { up_left }, hub);
            let wheel = place.ball("Wheel", hub, 3.0);
            wheels.push(wheel);
            let mut carrier = chassis;
            if z < 0.0 {
                let knuckle = place.ghost("Knuckle", hub + Vec3::Z, Vec3::new(0.5, 0.5, 2.5));
                hinges.push(place.constraint("HingeConstraint", (chassis, knuckle), [turned; 2], json!({
                    "ActuatorType": actuator("None"), "LimitsEnabled": true, "LowerAngle": -60.0, "UpperAngle": 60.0,
                })));
                let ends = [Vec3::new(side, 2.1, -3.3), Vec3::new(4.0 * side, 1.5, -3.3)].map(Mat4::from_translation);
                place.constraint("RodConstraint", (rack, knuckle), ends, json!({"Length": 3.0594}));
                carrier = knuckle;
            }
            motors.push(place.constraint("CylindricalConstraint", (carrier, wheel), [turned, Mat4::from_translation(hub)], json!({
                "InclinationAngle": 90.0, "AngularActuatorType": actuator("Motor"), "ActuatorType": actuator("None"),
                "LimitsEnabled": true, "LowerLimit": -1.0, "UpperLimit": 1.0, "AngularVelocity": 0.0, "MotorMaxTorque": 10000.0,
            })));
            let ends = [Vec3::new(4.5 * side, 4.5, z), hub].map(Mat4::from_translation);
            springs.push(place.constraint("SpringConstraint", (chassis, wheel), ends, json!({"FreeLength": 3.8, "Stiffness": 6000.0, "Damping": 200.0})));
        }
        let mut car = Yard::new(place);
        car.run(1.5);
        let start = car.at(chassis);
        let length = car.measure(springs[0], "CurrentLength");
        assert!(length > 2.5 && length < 3.8, "its springs carry it: {length}");

        //forward (the script's signs: + on the right, - on the left)
        let drive = |car: &mut Yard, speed: f32, torque: f32| {
            for (i, &m) in motors.iter().enumerate() {
                car.place.set(m, "AngularVelocity", json!(if i % 2 == 0 { speed } else { -speed }));
                car.place.set(m, "MotorMaxTorque", json!(torque));
            }
        };
        let check_axles = |car: &Yard, when: &str| {
            for &w in &wheels {
                //(steering turns an axle about the chassis' up; nothing should spin a wheel about it)
                let local = car.at(chassis).inverse().transform_vector3(car.velocity(w).1 - car.velocity(chassis).1);
                assert!(local.y.abs() < 2.0, "{when}: a wheel turns about its axle only: {local} (chassis' frame)");
            }
        };
        drive(&mut car, 16.0, 10000.0);
        for _ in 0..4 {
            car.run(0.5);
            check_axles(&car, "driving");
        }
        let moved = start.inverse().transform_point3(car.at(chassis).w_axis.truncate());
        assert!(moved.z < -20.0 && moved.x.abs() < moved.z.abs() * 0.2, "drove forward and straight: {moved}");
        //at its motors' speed (the place's: 52.6 radians a second, 79 studs a second), not held
        //back by how fast the physics lets things turn
        drive(&mut car, 52.6, 11850.0);
        car.run(4.0);
        let speed = car.velocity(chassis).0.length();
        assert!(speed > 52.6 * 1.5 * 0.9, "up to its wheels' speed: {speed:.1} studs a second");
        check_axles(&car, "fast");
        //steer right (the script puts the rack at its lower limit): both knuckles turn, about 30°
        //(a 1 stud pull on a 2 stud arm)
        car.place.set(slider, "TargetPosition", json!(-1.0));
        let before = car.at(chassis).z_axis.truncate();
        for _ in 0..3 {
            car.run(0.5);
            check_axles(&car, "steering");
        }
        for &hinge in &hinges {
            let angle = car.measure(hinge, "CurrentAngle");
            assert!(angle.abs() > 20.0 && angle.abs() < 40.0, "the rack turned the knuckle: {angle}");
        }
        let now = car.at(chassis);
        //(turning right, seen from above: the back's direction swings clockwise)
        let turned = before.cross(now.z_axis.truncate()).y;
        assert!(turned < -0.2, "turned right: {turned}");
        assert!(now.y_axis.y > 0.9, "upright");
    }

    #[test]
    fn hinges_swing_and_servos_slide() {
        let mut place = Place::new("servos");
        let servo = json!({"t": "Enum", "e": "ActuatorType", "v": "Servo"});
        let up = |x, y| Mat4::from_rotation_translation(Quat::from_rotation_z(FRAC_PI_2), Vec3::new(x, y, 0.0));
        //a door hinged on an anchored post (hinge axis up)
        let post = place.part("Post", "Part", Vec3::new(0.0, 5.0, 0.0), Vec3::new(1.0, 10.0, 1.0));
        let door = place.loose("Door", Vec3::new(3.0, 5.0, 0.0), Vec3::new(4.0, 8.0, 0.5));
        let hinge = place.constraint("HingeConstraint", (post, door), [up(0.75, 5.0); 2], json!({
            "ActuatorType": servo, "TargetAngle": 60.0, "AngularSpeed": 3.0, "ServoMaxTorque": 1.0e6,
            "AngularResponsiveness": 45.0, "LimitsEnabled": true, "LowerAngle": -90.0, "UpperAngle": 90.0,
        }));
        //a lift: a block on a servo slider over an anchored base, sliding up
        let base = place.part("Base", "Part", Vec3::new(20.0, 0.5, 0.0), Vec3::new(4.0, 1.0, 4.0));
        let lift = place.loose("Lift", Vec3::new(20.0, 2.0, 0.0), Vec3::new(4.0, 1.0, 4.0));
        let slider = place.constraint("PrismaticConstraint", (base, lift), [up(20.0, 1.0); 2], json!({
            "ActuatorType": servo, "TargetPosition": 6.0, "Speed": 10.0, "ServoMaxForce": 1.0e6,
            "LimitsEnabled": true, "LowerLimit": 0.0, "UpperLimit": 8.0,
        }));
        let mut yard = Yard::new(place);
        yard.run(3.0);
        let angle = yard.measure(hinge, "CurrentAngle");
        assert!((angle - 60.0).abs() < 5.0, "the servo turned the door to 60°: {angle}");
        let edge = yard.at(door).transform_point3(Vec3::new(-2.25, 0.0, 0.0));
        assert!((edge - Vec3::new(0.75, 5.0, 0.0)).length() < 0.1, "on its hinge: {edge}");
        let at = yard.measure(slider, "CurrentPosition");
        assert!((at - 6.0).abs() < 0.3, "the servo lifted it: {at}");
        assert!((yard.at(lift).w_axis.x - 20.0).abs() < 0.1, "straight up");

        //off: the lift drops to its lower limit
        yard.place.set(slider, "ActuatorType", json!({"t": "Enum", "e": "ActuatorType", "v": "None"}));
        yard.run(2.0);
        let at = yard.measure(slider, "CurrentPosition");
        assert!(at.abs() < 0.3, "fell back down: {at}");
    }
}
