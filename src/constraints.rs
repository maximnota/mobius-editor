//! Roblox's mechanical constraints between loose assemblies (see `physics`): hinges, sliders,
//! cylindrical joints, springs, rods, ropes and ball sockets become rapier joints; its movers
//! (AlignOrientation, AlignPosition, LinearVelocity, AngularVelocity, VectorForce, Torque, and
//! the old Body movers) push the bodies each step; NoCollisionConstraints keep two parts from
//! touching.
//!
//! Scripts change constraints while the game runs (a car's motors every frame), so each frame
//! reads their properties again from the scene.
//!
//! Frames: a constraint works between two attachments; Roblox measures from Attachment0 (its
//! X axis is a hinge's axis and a slider's direction). A joint is built with the parts where they
//! stand, so the pose they're in when built is the one it keeps (Roblox's models are built with
//! their constraints satisfied).
use std::collections::{HashMap, HashSet};

use glam::{Mat3, Mat4, Quat, Vec3};
use rapier3d::dynamics::{GenericJoint, GenericJointBuilder, ImpulseJointHandle, JointAxesMask, JointAxis, MotorModel, RigidBodyHandle};
use rapier3d::geometry::{ColliderHandle, SolverFlags};
use rapier3d::pipeline::{PairFilterContext, PhysicsHooks, PhysicsWorld};

use crate::physics::{gv, matrix, pose, rigid, rv};
use crate::scene::{Entity, EntityId, Scene};

/// Constraints that become joints: the parts they link move apart (each its own assembly).
pub const MECHANICAL: [&str; 9] = [
    "HingeConstraint", "CylindricalConstraint", "PrismaticConstraint", "SpringConstraint", "RodConstraint", "RopeConstraint",
    "BallSocketConstraint", "UniversalConstraint", "TorsionSpringConstraint",
];
/// Movers: they push a part (or pull two together) without holding them.
pub const MOVERS: [&str; 14] = [
    "AlignOrientation", "AlignPosition", "LinearVelocity", "AngularVelocity", "VectorForce", "Torque", "LineForce",
    "BodyVelocity", "BodyGyro", "BodyPosition", "BodyForce", "BodyAngularVelocity", "BodyThrust", "PlaneConstraint",
];

/// A velocity motor's damping: high enough that it holds its speed with whatever force it's
/// allowed (as Roblox's motors do).
const MOTOR_DAMPING: f32 = 1.0e4;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Hinge,
    Cylindrical,
    Prismatic,
    Spring,
    Rod,
    Rope,
    BallSocket,
    TorsionSpring,
}

/// Which way a sliding joint slides in its frame.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Slide {
    X,
    Y,
}

impl Slide {
    fn axis(self) -> JointAxis {
        match self {
            Slide::X => JointAxis::LinX,
            Slide::Y => JointAxis::LinY,
        }
    }
}

struct Link {
    id: EntityId,
    kind: Kind,
    handle: ImpulseJointHandle,
    slide: Slide,
    /// A servo's target, moved toward the asked one at its Speed.
    servo: f32,
    angle_servo: f32,
    /// What was last set, to wake the bodies only when something changed.
    last: [f32; 8],
    /// How far apart its attachments were when built (a rod's or rope's length if it has none).
    apart: f32,
}

struct Mover {
    id: EntityId,
    class: String,
    body: RigidBodyHandle,
    /// Attachment0 (or the part, for the old Body movers) in the body's space.
    frame: Mat4,
    /// Attachment1, for the ones between two attachments: its body and frame (None: anchored
    /// or not loose, at this world matrix).
    other: Option<(Option<RigidBodyHandle>, Mat4)>,
}

/// The joints and movers of a physics world's loose assemblies.
#[derive(Default)]
pub struct Constraints {
    links: Vec<Link>,
    movers: Vec<Mover>,
    /// Bodies standing for anchored parts something's jointed to.
    fixed: Vec<RigidBodyHandle>,
    /// Colliders kept from touching (NoCollisionConstraint), as ordered pairs.
    pub no_collide: HashSet<(ColliderHandle, ColliderHandle)>,
    /// Parts whose friction scripts may change (CustomPhysicalProperties): their colliders.
    friction: Vec<(EntityId, ColliderHandle)>,
}

pub(crate) fn class(e: &Entity) -> &str {
    e.roblox.as_ref().map_or("", |r| r.class.as_str())
}

fn prop<'a>(e: &'a Entity, key: &str) -> Option<&'a serde_json::Value> {
    e.roblox.as_ref()?.props.get(key)
}

pub(crate) fn num(e: &Entity, key: &str) -> Option<f32> {
    let v = prop(e, key)?;
    v.as_f64().or_else(|| v.get("v")?.as_f64()).map(|n| n as f32)
}

pub(crate) fn boolean(e: &Entity, key: &str) -> Option<bool> {
    prop(e, key)?.as_bool()
}

pub(crate) fn enum_name<'a>(e: &'a Entity, key: &str) -> Option<&'a str> {
    let v = prop(e, key)?;
    v.as_str().or_else(|| v.get("v")?.as_str())
}

fn list(e: &Entity, key: &str) -> Option<Vec<f32>> {
    Some(prop(e, key)?.get("v")?.as_array()?.iter().filter_map(|n| n.as_f64()).map(|n| n as f32).collect())
}

pub(crate) fn vec3(e: &Entity, key: &str) -> Option<Vec3> {
    let v = list(e, key)?;
    (v.len() >= 3).then(|| Vec3::new(v[0], v[1], v[2]))
}

/// A CFrame property (position, then the rotation matrix's rows).
pub(crate) fn cframe(e: &Entity, key: &str) -> Option<Mat4> {
    let v = list(e, key)?;
    (v.len() >= 12).then(|| {
        let m = Mat3::from_cols(Vec3::new(v[3], v[6], v[9]), Vec3::new(v[4], v[7], v[10]), Vec3::new(v[5], v[8], v[11]));
        Mat4::from_rotation_translation(Quat::from_mat3(&m).normalize(), Vec3::new(v[0], v[1], v[2]))
    })
}

pub(crate) fn reference(e: &Entity, key: &str) -> Option<EntityId> {
    let v = prop(e, key)?;
    (v.get("t")?.as_str()? == "Ref").then(|| v.get("v")?.as_u64())?
}

/// Whether it's on. A place keeps an off one's Enabled as a property (what scripts read), until a
/// script sets it: then it's the flag, and the property goes.
pub(crate) fn enabled(e: &Entity) -> bool {
    !e.roblox.as_ref().is_some_and(|r| r.disabled) && boolean(e, "Enabled") != Some(false)
}

/// A part's density and friction, when the place (or a script) gave it its own.
pub(crate) fn physical(e: &Entity) -> Option<(f32, f32)> {
    let v = list(e, "CustomPhysicalProperties")?;
    (v.len() >= 2).then(|| (v[0], v[1]))
}

/// Where a part is in the physics world: its body, and the body's world matrix.
pub(crate) type Locate<'a> = dyn Fn(EntityId) -> Option<RigidBodyHandle> + 'a;

impl Constraints {
    /// Makes the joints and movers of the scene's constraints between `locate`d parts (those of
    /// loose assemblies). Constraints to an anchored part hold to a fixed body standing for it.
    pub fn build(&mut self, physics: &mut PhysicsWorld, scene: &Scene, locate: &Locate, colliders: &HashMap<EntityId, ColliderHandle>) {
        self.clear(physics);
        let anchored = |id: EntityId| scene.get(id).and_then(|e| e.roblox.as_ref()).is_some_and(|r| r.anchored);
        let mut fixed_of: HashMap<EntityId, RigidBodyHandle> = HashMap::new();
        let attachment_part = |att: EntityId| scene.get(att).and_then(|a| a.parent);
        for e in &scene.entities {
            let c = class(e);
            if c == "NoCollisionConstraint" {
                if !enabled(e) {
                    continue;
                }
                if let (Some(a), Some(b)) = (reference(e, "Part0"), reference(e, "Part1")) {
                    if let (Some(&ca), Some(&cb)) = (colliders.get(&a), colliders.get(&b)) {
                        self.no_collide.insert(pair(ca, cb));
                    }
                }
                continue;
            }
            if MOVERS.contains(&c) {
                let (part, frame_world) = if c.starts_with("Body") {
                    let Some(p) = e.parent else { continue };
                    (p, rigid(scene.world_matrix(p)))
                } else {
                    let Some(att) = reference(e, "Attachment0") else { continue };
                    let Some(p) = attachment_part(att) else { continue };
                    (p, rigid(scene.world_matrix(att)))
                };
                let Some(body) = locate(part) else { continue };
                let Some(b) = physics.bodies.get(body) else { continue };
                let frame = matrix(b.position()).inverse() * frame_world;
                let other = reference(e, "Attachment1").and_then(|att| {
                    let p = attachment_part(att)?;
                    let world = rigid(scene.world_matrix(att));
                    Some(match locate(p) {
                        Some(h) => (Some(h), matrix(physics.bodies.get(h)?.position()).inverse() * world),
                        None => (None, world),
                    })
                });
                self.movers.push(Mover { id: e.id, class: c.to_string(), body, frame, other });
                continue;
            }
            let kind = match c {
                "HingeConstraint" => Kind::Hinge,
                "CylindricalConstraint" => Kind::Cylindrical,
                "PrismaticConstraint" => Kind::Prismatic,
                "SpringConstraint" => Kind::Spring,
                "RodConstraint" => Kind::Rod,
                "RopeConstraint" => Kind::Rope,
                "BallSocketConstraint" | "UniversalConstraint" => Kind::BallSocket,
                "TorsionSpringConstraint" => Kind::TorsionSpring,
                _ => continue,
            };
            let (Some(att0), Some(att1)) = (reference(e, "Attachment0"), reference(e, "Attachment1")) else { continue };
            let (Some(p0), Some(p1)) = (attachment_part(att0), attachment_part(att1)) else { continue };
            //each end: a loose assembly's body, or a fixed one for an anchored part
            let mut end = |p: EntityId, physics: &mut PhysicsWorld| -> Option<RigidBodyHandle> {
                if let Some(h) = locate(p) {
                    return Some(h);
                }
                if !anchored(p) {
                    return None;
                }
                Some(*fixed_of.entry(p).or_insert_with(|| {
                    let h = physics.insert_body(rapier3d::dynamics::RigidBodyBuilder::fixed().pose(pose(rigid(scene.world_matrix(p)))));
                    self.fixed.push(h);
                    h
                }))
            };
            let (Some(b0), Some(b1)) = (end(p0, physics), end(p1, physics)) else { continue };
            if b0 == b1 {
                continue;
            }
            let (Some(w0), Some(w1)) = (physics.bodies.get(b0).map(|b| matrix(b.position())), physics.bodies.get(b1).map(|b| matrix(b.position()))) else {
                continue;
            };
            let (a0, a1) = (rigid(scene.world_matrix(att0)), rigid(scene.world_matrix(att1)));
            let (joint, slide) = joint(kind, e, a0, a1, w0, w1);
            let handle = physics.insert_impulse_joint(b0, b1, joint);
            let apart = (a1.w_axis - a0.w_axis).truncate().length();
            self.links.push(Link { id: e.id, kind, handle, slide, servo: 0.0, angle_servo: 0.0, last: [f32::NAN; 8], apart });
        }
        self.steady_light_links(physics);
        for (&part, &collider) in colliders {
            if scene.get(part).is_some_and(|e| class(e) == "Part" || class(e) == "MeshPart" || physical(e).is_some()) {
                self.friction.push((part, collider));
            }
        }
        let hooked: HashSet<ColliderHandle> = self.no_collide.iter().flat_map(|(a, b)| [*a, *b]).collect();
        for h in hooked {
            if let Some(c) = physics.colliders.get_mut(h) {
                c.set_active_hooks(rapier3d::pipeline::ActiveHooks::FILTER_CONTACT_PAIRS);
            }
        }
    }

    /// Roblox's solver holds a near-massless link (a steering knuckle, a rack) between heavy
    /// parts; rapier's can't, with mass or inertia hundreds of times smaller on one side of a joint
    /// (a spinning wheel tips on its knuckle). So a body joined (rigidly, not by a spring) to a
    /// much heavier one gets at least a small share of that one's mass and turning inertia, at its
    /// own centre of mass: it moves the same, and the joints hold. Only as much as that takes: at a
    /// quarter, a car's wheels and steering parts doubled its weight, and it sagged and turned late.
    fn steady_light_links(&self, physics: &mut PhysicsWorld) {
        /// No more than this many times lighter than what it's joined to, and easier to turn.
        const LIGHTEST: f32 = 20.0;
        const EASIEST: f32 = 40.0;
        //each dynamic body's (mass, largest turning inertia), raised along the links a few times
        //(a rack's rods pull on knuckles that pull on wheels)
        let mut now: HashMap<RigidBodyHandle, (f32, f32)> = HashMap::new();
        let mut pairs = Vec::new();
        for l in &self.links {
            if matches!(l.kind, Kind::Spring | Kind::Rope | Kind::TorsionSpring) {
                continue;
            }
            let Some(j) = physics.impulse_joints.get(l.handle) else { continue };
            pairs.push((j.body1(), j.body2()));
            for h in [j.body1(), j.body2()] {
                if let Some(b) = physics.bodies.get(h).filter(|b| b.is_dynamic()) {
                    now.insert(h, (b.mass(), gv(b.mass_properties().local_mprops.principal_inertia()).max_element()));
                }
            }
        }
        for _ in 0..4 {
            let mut changed = false;
            for &(a, b) in &pairs {
                for (light, heavy) in [(a, b), (b, a)] {
                    let (Some(&(m, i)), Some(&(hm, hi))) = (now.get(&light), now.get(&heavy)) else { continue };
                    if m < hm / LIGHTEST - 1e-3 || i < hi / EASIEST - 1e-3 {
                        now.insert(light, (m.max(hm / LIGHTEST), i.max(hi / EASIEST)));
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        for (h, (mass, inertia)) in now {
            let Some(b) = physics.bodies.get_mut(h) else { continue };
            let mp = b.mass_properties().local_mprops;
            let least = gv(mp.principal_inertia()).min_element();
            let (add_mass, add_inertia) = ((mass - b.mass()).max(0.0), (inertia - least).max(0.0));
            if add_mass > 0.0 || add_inertia > 0.0 {
                b.set_additional_mass_properties(rapier3d::dynamics::MassProperties::new(mp.local_com, add_mass, rv(Vec3::splat(add_inertia))), true);
            }
        }
    }

    /// Takes them all out of the physics world.
    pub fn clear(&mut self, physics: &mut PhysicsWorld) {
        for l in self.links.drain(..) {
            physics.remove_impulse_joint(l.handle);
        }
        for h in self.fixed.drain(..) {
            physics.remove_body(h);
        }
        self.movers.clear();
        self.no_collide.clear();
        self.friction.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.links.is_empty() && self.movers.is_empty() && self.no_collide.is_empty()
    }

    /// Reads what scripts set this frame (motors, servos, springs, friction, on or off).
    pub fn update(&mut self, physics: &mut PhysicsWorld, scene: &Scene, dt: f32) {
        for l in &mut self.links {
            let Some(e) = scene.get(l.id) else { continue };
            let n = |key: &str, default: f32| num(e, key).unwrap_or(default);
            let on = enabled(e);
            //where a servo is now, to move its target toward the asked one at its speed
            let (position, angle) = match physics.impulse_joints.get(l.handle) {
                Some(j) => current(physics, j.body1(), j.body2(), &j.data, l.slide),
                None => continue,
            };
            let mut set = [if on { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
            let linear = enum_name(e, "ActuatorType").unwrap_or("None");
            let angular = if l.kind == Kind::Cylindrical { enum_name(e, "AngularActuatorType").unwrap_or("None") } else { linear };
            match l.kind {
                Kind::Hinge | Kind::Cylindrical => {
                    match angular {
                        "Motor" => set[1..4].copy_from_slice(&[1.0, n("AngularVelocity", 0.0), n("MotorMaxTorque", 0.0)]),
                        "Servo" => {
                            let target = n("TargetAngle", 0.0).to_radians();
                            let speed = n("AngularSpeed", 0.0); //(radians a second)
                            l.angle_servo = angle + (target - angle).clamp(-speed * dt * 4.0, speed * dt * 4.0);
                            set[1..5].copy_from_slice(&[2.0, l.angle_servo, n("ServoMaxTorque", 0.0), n("AngularResponsiveness", 45.0)]);
                        }
                        _ => {}
                    }
                    if l.kind == Kind::Cylindrical {
                        set[5..8].copy_from_slice(&slider(e, linear, position, &mut l.servo, dt));
                    }
                }
                Kind::Prismatic => set[5..8].copy_from_slice(&slider(e, linear, position, &mut l.servo, dt)),
                Kind::Spring => set[1..5].copy_from_slice(&[n("FreeLength", 1.0), n("Stiffness", 0.0), n("Damping", 0.0), n("MaxForce", f32::MAX)]),
                Kind::Rod => set[1] = n("Length", l.apart),
                Kind::Rope => set[1] = n("Length", l.apart),
                Kind::TorsionSpring => set[1..3].copy_from_slice(&[n("Stiffness", 0.0), n("Damping", 0.0)]),
                Kind::BallSocket => {}
            }
            if set == l.last {
                continue;
            }
            let wake = set[1..] != l.last[1..] || set[0] != l.last[0];
            l.last = set;
            let Some(j) = physics.impulse_joints.get_mut(l.handle, wake) else { continue };
            let d = &mut j.data;
            d.set_enabled(on);
            match l.kind {
                Kind::Hinge | Kind::Cylindrical => {
                    let axis = JointAxis::AngX;
                    match set[1] as i32 {
                        1 => motor_velocity(d, axis, set[2], set[3]),
                        2 => motor_position(d, axis, set[2], set[3], set[4]),
                        _ => motor_off(d, axis),
                    }
                    if l.kind == Kind::Cylindrical {
                        apply_slider(d, l.slide.axis(), &set[5..8]);
                    }
                }
                Kind::Prismatic => apply_slider(d, l.slide.axis(), &set[5..8]),
                Kind::Spring => {
                    d.set_motor_model(JointAxis::LinX, MotorModel::ForceBased);
                    d.set_motor_position(JointAxis::LinX, set[1], set[2], set[3]);
                    d.set_motor_max_force(JointAxis::LinX, set[4]);
                }
                Kind::Rod => rod(d, set[1]),
                Kind::Rope => {
                    d.set_limits(JointAxis::LinX, [0.0, set[1]]);
                }
                Kind::TorsionSpring => {
                    d.set_motor_model(JointAxis::AngX, MotorModel::ForceBased);
                    d.set_motor_position(JointAxis::AngX, 0.0, set[1], set[2]);
                }
                Kind::BallSocket => {}
            }
        }
        for (part, collider) in &self.friction {
            let Some(e) = scene.get(*part) else { continue };
            if let Some((_, friction)) = physical(e) {
                if let Some(c) = physics.colliders.get_mut(*collider) {
                    if c.friction() != friction {
                        c.set_friction(friction);
                    }
                }
            }
        }
    }

    /// Pushes the movers' bodies for one physics step.
    pub fn push(&self, physics: &mut PhysicsWorld, scene: &Scene, dt: f32) {
        for m in &self.movers {
            let Some(e) = scene.get(m.id) else { continue };
            if !enabled(e) {
                continue;
            }
            let other_world = m.other.and_then(|(h, frame)| match h {
                Some(h) => Some(matrix(physics.bodies.get(h)?.position()) * frame),
                None => Some(frame),
            });
            let Some(body) = physics.bodies.get_mut(m.body) else { continue };
            if !body.is_dynamic() {
                continue;
            }
            let at = matrix(body.position()) * m.frame;
            let rotation = Quat::from_mat4(&at).normalize();
            let point = at.w_axis.truncate();
            let mass = body.mass();
            let lin = gv(body.velocity_at_point(rv(point)));
            let ang = gv(body.angvel());
            let inv_inertia = body.mass_properties().effective_world_inv_inertia;
            let n = |key: &str, default: f32| num(e, key).unwrap_or(default);
            let v = |key: &str| vec3(e, key).unwrap_or(Vec3::ZERO);
            //relative to the attachment, or the world
            let relative = |value: Vec3, key: &str| match enum_name(e, key).unwrap_or("World") {
                "Attachment0" => rotation * value,
                "Attachment1" => other_world.map_or(value, |w| Quat::from_mat4(&w).normalize() * value),
                _ => value,
            };
            //the angular impulse that changes the spin by `change`, at most `limit`
            let spin = |change: Vec3, limit: f32| -> Vec3 {
                let len = change.length();
                if len < 1e-6 {
                    return Vec3::ZERO;
                }
                let d = change / len;
                let per = d.dot(gv(inv_inertia * rv(d))).max(1e-9);
                d * (len / per).min(limit)
            };
            let clamp = |impulse: Vec3, limit: f32| if impulse.length() > limit { impulse.normalize() * limit } else { impulse };
            let mut impulse = Vec3::ZERO;
            let mut angular = Vec3::ZERO;
            //(pushed through the centre of mass: a hold that pulls at one point of a body tips it over)
            let mut at_centre = false;
            match m.class.as_str() {
                "VectorForce" => impulse = relative(v("Force"), "RelativeTo") * dt,
                "BodyForce" => impulse = v("Force") * dt,
                "BodyThrust" => impulse = rotation * v("Force") * dt,
                "Torque" => angular = relative(v("Torque"), "RelativeTo") * dt,
                "LineForce" => {
                    if let Some(to) = other_world {
                        let d = to.w_axis.truncate() - point;
                        if d.length() > 1e-4 {
                            impulse = d.normalize() * n("Magnitude", 0.0) * dt;
                        }
                    }
                }
                "LinearVelocity" | "BodyVelocity" => {
                    let other = other_world.map(|w| Quat::from_mat4(&w).normalize());
                    impulse = velocity_impulse(e, lin, mass, rotation, other, dt);
                }
                "AngularVelocity" => {
                    let target = relative(v("AngularVelocity"), "RelativeTo");
                    angular = spin(target - ang, n("MaxTorque", 0.0) * dt);
                }
                "BodyAngularVelocity" => {
                    let max = v("MaxTorque") * dt;
                    angular = spin(v("AngularVelocity") - ang, f32::MAX).clamp(-max, max);
                }
                "AlignOrientation" | "BodyGyro" => {
                    let gyro = m.class == "BodyGyro";
                    let target = if gyro || enum_name(e, "Mode") != Some("TwoAttachment") {
                        cframe(e, "CFrame").map(|c| Quat::from_mat4(&c).normalize())
                    } else {
                        other_world.map(|w| Quat::from_mat4(&w).normalize())
                    };
                    let Some(target) = target else { continue };
                    let primary_only = boolean(e, "PrimaryAxisOnly") == Some(true)
                        || matches!(enum_name(e, "AlignType"), Some("PrimaryAxisParallel" | "PrimaryAxisPerpendicular" | "PrimaryAxisLookAt"));
                    let error = if primary_only {
                        //only the X axes lined up
                        Quat::from_rotation_arc(rotation * Vec3::X, target * Vec3::X)
                    } else {
                        target * rotation.inverse()
                    };
                    let (axis, mut angle) = error.normalize().to_axis_angle();
                    if angle > std::f32::consts::PI {
                        angle -= std::f32::consts::TAU;
                    }
                    let (rate, limit) = if gyro {
                        (n("P", 3000.0).sqrt().min(60.0), vec3(e, "MaxTorque").map_or(0.0, |t| t.max_element()) * dt)
                    } else {
                        let rigid = boolean(e, "RigidityEnabled") == Some(true);
                        (n("Responsiveness", 10.0), if rigid { f32::MAX } else { n("MaxTorque", 0.0) * dt })
                    };
                    let want = axis * angle * rate;
                    angular = spin((want - ang) * (rate * dt).min(1.0), limit);
                }
                "AlignPosition" | "BodyPosition" => {
                    let target = if m.class == "BodyPosition" || enum_name(e, "Mode") == Some("OneAttachment") {
                        vec3(e, "Position")
                    } else {
                        other_world.map(|w| w.w_axis.truncate())
                    };
                    let Some(target) = target else { continue };
                    let (rate, limit) = if m.class == "BodyPosition" {
                        (n("P", 10000.0).sqrt().min(60.0), vec3(e, "MaxForce").map_or(0.0, |f| f.max_element()) * dt)
                    } else {
                        let rigid = boolean(e, "RigidityEnabled") == Some(true);
                        (n("Responsiveness", 10.0), if rigid { f32::MAX } else { n("MaxForce", 0.0) * dt })
                    };
                    let mut want = (target - point) * rate;
                    let max_speed = n("MaxVelocity", f32::MAX);
                    if want.length() > max_speed {
                        want = want.normalize() * max_speed;
                    }
                    //(and hold it up against gravity)
                    let hold = Vec3::Y * crate::physics::GRAVITY * dt * mass;
                    let wanted = (want - gv(body.linvel())) * mass * (rate * dt).min(1.0) + hold;
                    at_centre = true;
                    //PerAxis: a force limit on each world axis (0 leaves that axis free)
                    let per_axis = m.class == "AlignPosition" && enum_name(e, "ForceLimitMode") == Some("PerAxis") && boolean(e, "RigidityEnabled") != Some(true);
                    impulse = if per_axis {
                        let most = vec3(e, "MaxAxesForce").unwrap_or(Vec3::ZERO).abs() * dt;
                        wanted.clamp(-most, most)
                    } else {
                        clamp(wanted, limit)
                    };
                }
                _ => {}
            }
            if impulse != Vec3::ZERO {
                if at_centre {
                    body.apply_impulse(rv(impulse), true);
                } else {
                    body.apply_impulse_at_point(rv(impulse), rv(point), true);
                }
            }
            if angular != Vec3::ZERO {
                body.apply_torque_impulse(rv(angular), true);
            }
        }
    }

    /// Keeps NoCollisionConstraint pairs apart (rapier asks for pairs with the hook flag).
    pub fn hooks(&self) -> NoCollide<'_> {
        NoCollide(&self.no_collide)
    }
}

/// The same pair of colliders whichever way round.
fn pair(a: ColliderHandle, b: ColliderHandle) -> (ColliderHandle, ColliderHandle) {
    if a.into_raw_parts() < b.into_raw_parts() { (a, b) } else { (b, a) }
}

/// What a LinearVelocity or BodyVelocity pushes with, for `dt`: toward the speed it wants, as hard
/// as it's allowed to. `rotation` and `other` are its attachments'.
pub(crate) fn velocity_impulse(e: &Entity, speed: Vec3, mass: f32, rotation: Quat, other: Option<Quat>, dt: f32) -> Vec3 {
    let v = |key: &str| vec3(e, key).unwrap_or(Vec3::ZERO);
    if class(e) == "BodyVelocity" {
        let max = v("MaxForce") * dt;
        return ((v("Velocity") - speed) * mass).clamp(-max, max);
    }
    let relative = match enum_name(e, "RelativeTo") {
        Some("Attachment0") => rotation,
        Some("Attachment1") => other.unwrap_or_default(),
        _ => Quat::IDENTITY,
    };
    let change = match enum_name(e, "VelocityConstraintMode") {
        Some("Line") => {
            let along = relative * v("LineDirection").normalize_or_zero();
            along * (num(e, "LineVelocity").unwrap_or(0.0) - speed.dot(along))
        }
        Some("Plane") => {
            let (x, y) = vec3_2(e, "PlaneVelocity");
            //(a new one's plane is the attachment's X and Y)
            let axis = |key, default| relative * vec3(e, key).unwrap_or(default);
            let (a, b) = (axis("PrimaryTangentAxis", Vec3::X), axis("SecondaryTangentAxis", Vec3::Y));
            a * (x - speed.dot(a)) + b * (y - speed.dot(b))
        }
        _ => relative * v("VectorVelocity") - speed,
    };
    let limit = if boolean(e, "ForceLimitsEnabled") == Some(false) { f32::MAX } else { num(e, "MaxForce").unwrap_or(0.0) * dt };
    (change * mass).clamp_length_max(limit)
}

fn vec3_2(e: &Entity, key: &str) -> (f32, f32) {
    let v = list(e, key).unwrap_or_default();
    (v.first().copied().unwrap_or(0.0), v.get(1).copied().unwrap_or(0.0))
}

/// A slider's motor: [kind (1 motor, 2 servo), speed or target, max force].
fn slider(e: &Entity, actuator: &str, position: f32, servo: &mut f32, dt: f32) -> [f32; 3] {
    let n = |key: &str, default: f32| num(e, key).unwrap_or(default);
    match actuator {
        "Motor" => [1.0, n("Velocity", 0.0), n("MotorMaxForce", 0.0)],
        "Servo" => {
            let target = n("TargetPosition", 0.0);
            let speed = n("Speed", 0.0);
            //(a few frames ahead, so it keeps moving at its speed)
            *servo = position + (target - position).clamp(-speed * dt * 4.0, speed * dt * 4.0);
            [2.0, *servo, n("ServoMaxForce", 0.0)]
        }
        _ => [0.0, 0.0, 0.0],
    }
}

fn apply_slider(d: &mut GenericJoint, axis: JointAxis, s: &[f32]) {
    match s[0] as i32 {
        1 => motor_velocity(d, axis, s[1], s[2]),
        2 => motor_position(d, axis, s[1], s[2], 30.0),
        _ => motor_off(d, axis),
    }
}

fn motor_velocity(d: &mut GenericJoint, axis: JointAxis, speed: f32, max: f32) {
    d.set_motor_model(axis, MotorModel::AccelerationBased);
    d.set_motor_velocity(axis, speed, MOTOR_DAMPING);
    d.set_motor_max_force(axis, max.max(0.0));
}

/// A servo: pushes toward the target with up to `max` (all of it a little way off: 0.1 stud,
/// or 0.05 radians), damped so it settles in about 2 / responsiveness seconds, whatever it
/// carries (as Roblox's do: a steering rack holds its wheels straight).
fn motor_position(d: &mut GenericJoint, axis: JointAxis, target: f32, max: f32, responsiveness: f32) {
    let r = responsiveness.clamp(1.0, 200.0);
    let angular = matches!(axis, JointAxis::AngX | JointAxis::AngY | JointAxis::AngZ);
    let max = max.max(0.0);
    let stiffness = (max / if angular { 0.05 } else { 0.1 }).min(1.0e9);
    d.set_motor_model(axis, MotorModel::ForceBased);
    d.set_motor_position(axis, target, stiffness, stiffness * 2.0 / r);
    d.set_motor_max_force(axis, max);
}

/// A rod: its attachments stay `length` apart. Rapier's limit on a distance only holds the far
/// side (a rope's), so a stiff spring at that length pushes them apart when they get closer.
fn rod(d: &mut GenericJoint, length: f32) {
    d.set_limits(JointAxis::LinX, [length, length]);
    d.set_motor_model(JointAxis::LinX, MotorModel::AccelerationBased);
    d.set_motor_position(JointAxis::LinX, length, 200.0 * 200.0, 2.0 * 200.0);
    d.set_motor_max_force(JointAxis::LinX, f32::MAX);
}

fn motor_off(d: &mut GenericJoint, axis: JointAxis) {
    d.set_motor(axis, 0.0, 0.0, 0.0, 0.0);
    d.set_motor_max_force(axis, 0.0);
}

/// How far a joint has slid and turned now.
fn current(physics: &PhysicsWorld, b1: RigidBodyHandle, b2: RigidBodyHandle, d: &GenericJoint, slide: Slide) -> (f32, f32) {
    let (Some(a), Some(b)) = (physics.bodies.get(b1), physics.bodies.get(b2)) else { return (0.0, 0.0) };
    let f1 = matrix(a.position()) * matrix(&d.local_frame1);
    let f2 = matrix(b.position()) * matrix(&d.local_frame2);
    let local = f1.inverse() * f2;
    let p = local.w_axis.truncate();
    let position = match slide {
        Slide::X => p.x,
        Slide::Y => p.y,
    };
    let y = local.transform_vector3(Vec3::Y);
    (position, y.z.atan2(y.y))
}

/// A constraint's joint, from its attachments' world matrices (`a0`, `a1`) and its bodies'
/// (`w0`, `w1`).
fn joint(kind: Kind, e: &Entity, a0: Mat4, a1: Mat4, w0: Mat4, w1: Mat4) -> (GenericJoint, Slide) {
    let n = |key: &str, default: f32| num(e, key).unwrap_or(default);
    let limits = boolean(e, "LimitsEnabled") == Some(true);
    let p1 = a1.w_axis.truncate();
    //frame 1 in the world (Attachment0, or turned to the joint's axes); frame 2 the same, where
    //Attachment1 is
    let at = |world: Mat4, body: Mat4| pose(body.inverse() * world);
    let both = |f: Mat4| {
        let mut f2 = f;
        f2.w_axis = p1.extend(1.0);
        (at(f, w0), at(f2, w1))
    };
    let mut slide = Slide::X;
    let joint = match kind {
        Kind::Hinge | Kind::TorsionSpring => {
            //Attachment1's own frame when its axis lines up (so angles count from where Roblox
            //counts them), else Attachment0's
            let r0 = Quat::from_mat4(&a0).normalize();
            let r1 = Quat::from_mat4(&a1).normalize();
            let f2 = if (r0 * Vec3::X).dot(r1 * Vec3::X) > 0.99 { Mat4::from_rotation_translation(r1, p1) } else { Mat4::from_rotation_translation(r0, p1) };
            let mut j = GenericJointBuilder::new(JointAxesMask::LOCKED_REVOLUTE_AXES).build();
            j.set_local_frame1(at(a0, w0));
            j.set_local_frame2(at(f2, w1));
            if limits && kind == Kind::Hinge {
                j.set_limits(JointAxis::AngX, [n("LowerAngle", -45.0).to_radians(), n("UpperAngle", 45.0).to_radians()]);
            }
            j
        }
        Kind::Cylindrical => {
            //slides along Attachment0's X; turns about its X tilted by InclinationAngle toward Y
            let r0 = Mat3::from_mat4(a0);
            let tilt = n("InclinationAngle", 0.0).to_radians();
            let axis = (r0 * Vec3::new(tilt.cos(), tilt.sin(), 0.0)).normalize();
            let along = r0 * Vec3::X;
            let off = along - axis * along.dot(axis);
            let (y, locked) = if off.length() > 0.2 {
                slide = Slide::Y;
                (off.normalize(), JointAxesMask::LIN_X | JointAxesMask::LIN_Z | JointAxesMask::ANG_Y | JointAxesMask::ANG_Z)
            } else {
                (r0 * Vec3::Y, JointAxesMask::LIN_Y | JointAxesMask::LIN_Z | JointAxesMask::ANG_Y | JointAxesMask::ANG_Z)
            };
            let z = axis.cross(y).normalize();
            let y = z.cross(axis);
            let f = Mat4::from_cols(axis.extend(0.0), y.extend(0.0), z.extend(0.0), a0.w_axis);
            let (f1, f2) = both(f);
            let mut j = GenericJointBuilder::new(locked).build();
            j.set_local_frame1(f1);
            j.set_local_frame2(f2);
            if limits {
                j.set_limits(slide.axis(), [n("LowerLimit", -5.0), n("UpperLimit", 5.0)]);
            }
            if boolean(e, "AngularLimitsEnabled") == Some(true) {
                j.set_limits(JointAxis::AngX, [n("LowerAngle", -45.0).to_radians(), n("UpperAngle", 45.0).to_radians()]);
            }
            j
        }
        Kind::Prismatic => {
            let (f1, f2) = both(a0);
            let mut j = GenericJointBuilder::new(JointAxesMask::LOCKED_PRISMATIC_AXES).build();
            j.set_local_frame1(f1);
            j.set_local_frame2(f2);
            if limits {
                j.set_limits(JointAxis::LinX, [n("LowerLimit", -5.0), n("UpperLimit", 5.0)]);
            }
            j
        }
        Kind::Spring | Kind::Rod | Kind::Rope => {
            let mut j = GenericJointBuilder::new(JointAxesMask::empty()).coupled_axes(JointAxesMask::LIN_AXES).build();
            j.set_local_anchor1(rv(w0.inverse().transform_point3(a0.w_axis.truncate())));
            j.set_local_anchor2(rv(w1.inverse().transform_point3(p1)));
            match kind {
                Kind::Spring => {
                    j.set_motor_model(JointAxis::LinX, MotorModel::ForceBased);
                    j.set_motor_position(JointAxis::LinX, n("FreeLength", 1.0), n("Stiffness", 0.0), n("Damping", 0.0));
                    if limits {
                        j.set_limits(JointAxis::LinX, [n("MinLength", 0.0), n("MaxLength", 5.0)]);
                    }
                }
                Kind::Rod => rod(&mut j, n("Length", (p1 - a0.w_axis.truncate()).length())),
                _ => {
                    j.set_limits(JointAxis::LinX, [0.0, n("Length", (p1 - a0.w_axis.truncate()).length())]);
                }
            }
            j
        }
        Kind::BallSocket => {
            let (f1, f2) = both(a0);
            let mut j = GenericJointBuilder::new(JointAxesMask::LOCKED_SPHERICAL_AXES).build();
            j.set_local_frame1(f1);
            j.set_local_frame2(f2);
            j
        }
    };
    (joint, slide)
}

/// Rapier's contact filter: NoCollisionConstraint pairs don't touch; the rest as rapier would
/// (nothing between two bodies that don't move).
pub struct NoCollide<'a>(&'a HashSet<(ColliderHandle, ColliderHandle)>);

impl PhysicsHooks for NoCollide<'_> {
    fn filter_contact_pair(&self, context: &PairFilterContext) -> Option<SolverFlags> {
        let (a, b) = (context.collider1, context.collider2);
        if self.0.contains(&pair(a, b)) {
            return None;
        }
        let dynamic = |h: Option<RigidBodyHandle>| h.and_then(|h| context.bodies.get(h)).is_some_and(|b| b.is_dynamic());
        (dynamic(context.rigid_body1) || dynamic(context.rigid_body2)).then_some(SolverFlags::COMPUTE_RIGID_IMPULSES)
    }
}

/// What a constraint measures now (CurrentLength, CurrentPosition, CurrentAngle), from where its
/// attachments are: for scripts.
pub fn measure(scene: &Scene, e: &Entity, key: &str) -> Option<f32> {
    let a0 = rigid(scene.world_matrix(reference(e, "Attachment0")?));
    let a1 = rigid(scene.world_matrix(reference(e, "Attachment1")?));
    let (p0, p1) = (a0.w_axis.truncate(), a1.w_axis.truncate());
    match key {
        "CurrentLength" => Some((p1 - p0).length()),
        "CurrentDistance" => Some((p1 - p0).length()),
        "CurrentPosition" => Some((p1 - p0).dot(a0.x_axis.truncate().normalize())),
        "CurrentAngle" => {
            //Attachment1's Y from Attachment0's, about Attachment0's X
            let local = a0.inverse() * a1;
            let y = local.transform_vector3(Vec3::Y);
            Some(y.z.atan2(y.y).to_degrees())
        }
        _ => None,
    }
}

#[cfg(all(test, feature = "roblox"))]
mod tests {
    use super::*;
    use crate::testing::{Place, Yard};

    #[test]
    fn measures_what_scripts_read() {
        let mut place = Place::new("measures");
        let a = place.part("A", "Part", Vec3::ZERO, Vec3::new(4.0, 1.0, 2.0));
        let b = place.loose("B", Vec3::new(0.0, 3.0, 0.0), Vec3::ONE);
        let ends = [Mat4::from_translation(Vec3::X), Mat4::from_rotation_translation(Quat::from_rotation_x(0.5), Vec3::new(4.0, 4.0, 0.0))];
        let spring = place.constraint("SpringConstraint", (a, b), ends, serde_json::json!({}));
        let yard = Yard::new(place);
        assert!((yard.measure(spring, "CurrentLength") - 5.0).abs() < 1e-4);
        assert!((yard.measure(spring, "CurrentPosition") - 3.0).abs() < 1e-4);
        assert!((yard.measure(spring, "CurrentAngle") - 0.5f32.to_degrees()).abs() < 1e-3);
    }
}
