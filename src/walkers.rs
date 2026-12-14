//! The characters in a place that aren't players': models with a Humanoid and a loose root part.
//! They stand on the ground, fall, walk where scripts tell them (Humanoid:Move and MoveTo), step
//! up small things and slide along walls. The server moves them, or a game played alone does.
use std::collections::{HashMap, HashSet};

use glam::{Mat4, Quat, Vec3};

use crate::constraints::{boolean, class, enabled, num, reference, velocity_impulse};
use crate::physics::{rigid, CHARACTER_MASS, GRAVITY};
use crate::scene::{Entity, EntityId, Scene};
use crate::scripting::queries::{bounds, cast_in, Bounds, Cast, Filter, Hit};
use crate::scripting::{Motion, Push, World};

/// What a step or a kerb may be at most to walk up it.
const STEP: f32 = 1.2;
/// How much of its body is round the middle, and how near a wall it comes.
const GIRTH: f32 = 0.95;
const SKIN: f32 = 0.05;
/// Below this things have fallen out of the world.
const FALLEN: f32 = -500.0;

#[derive(Default)]
pub struct Walker {
    pub model: EntityId,
    pub root: EntityId,
    /// How high the root part's middle is over its feet.
    stand: f32,
    /// How it goes: along the ground, and up.
    speed: Vec3,
    /// What scripts want of it (`walk` lasts until they say otherwise) and how it moves.
    pub motion: Motion,
    pub seat: Option<EntityId>,
    /// Where its floor was, to go along with it.
    floor_at: Mat4,
    /// Standing about: it only looks at the ground now and then.
    still: u32,
    /// What scripts last heard it does, and how fast.
    told: (&'static str, f32),
}

#[derive(Default)]
pub struct Walkers {
    pub list: HashMap<EntityId, Walker>,
    /// What changed for scripts to hear of: whose Humanoid, its state, how fast it goes.
    pub news: Vec<(EntityId, &'static str, f32)>,
    /// The scene's tree as `list` was made from it.
    looked: f32,
}

fn alive(humanoid: &Entity) -> bool {
    num(humanoid, "Health").unwrap_or(100.0) > 0.0
}

/// A model's part by name.
fn part(scene: &Scene, model: EntityId, name: &str) -> Option<EntityId> {
    scene.children(Some(model)).find(|e| e.name == name && crate::physics::is_part(e)).map(|e| e.id)
}

pub fn root_part(scene: &Scene, model: EntityId) -> Option<EntityId> {
    root_among(scene, model, &scene.children(Some(model)).map(|e| e.id).collect::<Vec<_>>())
}

/// The same, of what's in the model.
fn root_among(scene: &Scene, model: EntityId, inside: &[EntityId]) -> Option<EntityId> {
    let part = |name: &str| inside.iter().filter_map(|&id| scene.get(id)).find(|e| e.name == name && crate::physics::is_part(e)).map(|e| e.id);
    let primary = || reference(scene.get(model)?, "PrimaryPart").filter(|&p| scene.get(p).is_some());
    part("HumanoidRootPart").or_else(primary).or_else(|| part("Torso"))
}

impl Walkers {
    /// Finds those there are (a few times a second: they come and go with the rest of the place).
    fn look(&mut self, w: &mut World) {
        if w.time >= self.looked && w.time - self.looked < 0.2 {
            return;
        }
        self.looked = w.time;
        let players: HashSet<EntityId> = w.players.iter().map(|p| p.humanoid).collect();
        let scene = &w.scene;
        let Some(workspace) = scene.entities.iter().find(|e| class(e) == "Workspace").map(|e| e.id) else { return };
        let found: Vec<(EntityId, EntityId)> = scene.entities.iter()
            .filter(|e| class(e) == "Humanoid" && !players.contains(&e.id) && alive(e))
            .filter_map(|e| Some((e.id, e.parent?)))
            .filter(|(_, model)| scene.is_descendant(*model, workspace) && scene.active_in_hierarchy(*model))
            .collect();
        if found.is_empty() {
            return self.list.clear();
        }
        let mut kept = HashSet::new();
        for (humanoid, model) in found {
            let Some(root) = root_among(&w.scene, model, w.kin().children(Some(model))) else { continue };
            let mut parts = w.family(model);
            let scene = &mut w.scene;
            parts.retain(|&p| scene.get(p).is_some_and(crate::physics::is_part));
            if parts.iter().any(|&p| scene.get(p).and_then(|e| e.roblox.as_ref()).is_some_and(|r| r.anchored)) {
                continue; //held where it is
            }
            kept.insert(humanoid);
            if self.list.get(&humanoid).is_some_and(|w| w.root == root) {
                continue;
            }
            let stand = height(scene, humanoid, model, root);
            self.list.insert(humanoid, Walker { model, root, stand, ..Default::default() });
            //a Humanoid's arms and legs go through things, as long as it's alive
            for limb in parts {
                let Some(e) = scene.get_mut(limb) else { continue };
                let solid = matches!(e.name.as_str(), "Head" | "Torso" | "UpperTorso" | "LowerTorso" | "HumanoidRootPart");
                if let Some(r) = e.roblox.as_mut().filter(|r| !solid && r.can_collide) {
                    r.can_collide = false;
                    w.changed.push(limb);
                }
            }
        }
        self.list.retain(|humanoid, _| kept.contains(humanoid));
    }

    /// The one a Humanoid, its model or one of the model's own parts is.
    pub fn of(&mut self, id: EntityId) -> Option<&mut Walker> {
        if self.list.contains_key(&id) {
            return self.list.get_mut(&id);
        }
        self.list.values_mut().find(|w| w.model == id || w.root == id)
    }
}

/// How high a root part's middle is over the feet: as its Humanoid says (HipHeight), or else as
/// far as its model goes down.
fn height(scene: &Scene, humanoid: EntityId, model: EntityId, root: EntityId) -> f32 {
    let half = |e: &Entity, m: Mat4| {
        let size = e.roblox.as_ref().and_then(|r| r.size).unwrap_or(e.transform.scale).abs() / 2.0;
        let m = glam::Mat3::from_mat4(rigid(m));
        m.x_axis.y.abs() * size.x + m.y_axis.y.abs() * size.y + m.z_axis.y.abs() * size.z
    };
    let Some(e) = scene.get(root) else { return 3.0 };
    let at = scene.world_matrix(root);
    let legs = part(scene, model, "Left Leg").or(part(scene, model, "Right Leg")).and_then(|l| scene.get(l));
    let hip = scene.get(humanoid).and_then(|h| num(h, "HipHeight")).unwrap_or(0.0);
    if let Some(leg) = legs {
        return half(e, at) + half(leg, scene.world_matrix(leg.id)) * 2.0 + hip;
    }
    if hip > 0.0 {
        return half(e, at) + hip;
    }
    let lowest = scene.entities.iter().filter(|e| crate::physics::is_part(e) && e.parent == Some(model)).map(|e| {
        let m = scene.world_matrix(e.id);
        m.w_axis.y - half(e, m)
    });
    (at.w_axis.y - lowest.fold(f32::INFINITY, f32::min)).clamp(0.1, 100.0)
}

/// Scripts' pushes, and the movers (LinearVelocity, BodyVelocity) among a root part's children.
pub fn pushed(scene: &Scene, root: EntityId, facing: Quat, mut speed: Vec3, pushes: &[Push], movers: &[EntityId], dt: f32) -> Vec3 {
    for push in pushes {
        match *push {
            Push::Velocity(v) => speed = v,
            Push::Impulse(v) => speed += v / CHARACTER_MASS,
            Push::Spin(_) | Push::AngularImpulse(_) => {}
        }
    }
    let turn = |id: EntityId| Quat::from_mat4(&rigid(scene.world_matrix(id)));
    for e in movers.iter().filter_map(|&id| scene.get(id)).filter(|e| matches!(class(e), "LinearVelocity" | "BodyVelocity") && enabled(e)) {
        //(the way it faces, without the figure's leaning)
        let facing = facing * turn(root).inverse();
        let attachment = |key| reference(e, key).filter(|&a| scene.get(a).is_some()).map(turn);
        let rotation = facing * attachment("Attachment0").unwrap_or(turn(root));
        speed += velocity_impulse(e, speed, CHARACTER_MASS, rotation, attachment("Attachment1"), dt) / CHARACTER_MASS;
    }
    speed
}

/// Up at which speed a jump goes: by JumpPower, or JumpHeight.
fn jump_speed(humanoid: &Entity) -> f32 {
    if boolean(humanoid, "UseJumpPower") == Some(false) {
        return (2.0 * GRAVITY * num(humanoid, "JumpHeight").unwrap_or(7.2).max(0.0)).sqrt();
    }
    num(humanoid, "JumpPower").unwrap_or(50.0).max(0.0)
}

/// Whether scripts turned a HumanoidStateType off for it (SetStateEnabled).
pub fn off(humanoid: &Entity, state: &str) -> bool {
    let list = humanoid.roblox.as_ref().and_then(|r| r.props.get("StatesOff")).and_then(|v| v.as_str());
    list.is_some_and(|l| l.split(',').any(|s| s == state))
}

/// Lying about, its Humanoid not in charge: PlatformStand, or ChangeState(Physics, Ragdoll...).
pub fn limp(humanoid: &Entity) -> bool {
    boolean(humanoid, "PlatformStand") == Some(true) || boolean(humanoid, "Limp") == Some(true)
}

/// Moves them all a frame on.
pub fn step(world: &mut World, dt: f32) {
    let mut walkers = std::mem::take(&mut world.walkers);
    walkers.look(world);
    if !walkers.list.is_empty() {
        let around = bounds(world);
        //(all of them work out where they go, then go there: what's where stays as it is meanwhile)
        let moves: Vec<_> = walkers.list.iter_mut().filter_map(|(&humanoid, w)| Some((humanoid, w.model, w.step(world, &around, humanoid, dt)?))).collect();
        for (_, model, to) in moves {
            let parent = world.scene.parent_matrix(model);
            let Some(e) = world.scene.get_mut(model) else { continue };
            let scale = e.transform.scale;
            e.transform.set_from_matrix(parent.inverse() * to);
            e.transform.scale = scale;
            world.changed.push(model);
        }
        let Walkers { list, news, .. } = &mut walkers;
        for (&humanoid, w) in list {
            let state = if !world.scene.get(humanoid).is_some_and(alive) { "Dead" } else { w.motion.state };
            let pace = if state == "Running" { (w.motion.velocity.with_y(0.0).length() * 2.0).round() / 2.0 } else { 0.0 };
            if w.told != (state, pace) {
                w.told = (state, pace);
                news.push((humanoid, state, pace));
            }
        }
    }
    world.walkers = walkers;
}

impl Walker {
    /// Where its model goes this frame, if anywhere.
    fn step(&mut self, world: &World, around: &Bounds, id: EntityId, dt: f32) -> Option<Mat4> {
        let scene = &world.scene;
        let humanoid = scene.get(id).filter(|h| alive(h))?;
        let was = rigid(scene.get(self.root).map(|_| scene.world_matrix(self.root))?);
        let model = scene.world_matrix(self.model);
        let dt = dt.min(0.1);
        let level = world.ground.as_ref().filter(|_| !off(humanoid, "Swimming")).and_then(|g| crate::ground::Voxels::water(&g.grid, was.w_axis.truncate() + Vec3::Y * 0.4));

        if let Some(seat) = self.seat {
            let (size, turn, at) = scene.get(seat).map(|_| scene.world_matrix(seat))?.to_scale_rotation_translation();
            self.motion.state = "Seated";
            if !std::mem::take(&mut self.motion.jump).unwrap_or(false) {
                let to = Mat4::from_rotation_translation(turn, at + turn * Vec3::Y * (size.y.abs() / 2.0 + 1.5));
                return (!to.abs_diff_eq(was, 1e-3)).then(|| to * was.inverse() * model);
            }
            self.seat = None;
            self.speed.y = jump_speed(humanoid);
        }

        let limp = limp(humanoid);
        let wish = self.motion.walk.filter(|_| !limp && !off(humanoid, "Running")).unwrap_or_default().with_y(0.0).clamp_length_max(1.0);
        let jump = std::mem::take(&mut self.motion.jump).unwrap_or(false) || std::mem::take(&mut self.motion.leap);
        let pushes = std::mem::take(&mut self.motion.pushes);
        let standing = !self.motion.airborne;
        let floor = self.motion.floor.filter(|&f| scene.get(f).is_some()).map(|f| rigid(scene.world_matrix(f)));
        let rides = floor.is_some_and(|f| !f.abs_diff_eq(self.floor_at, 1e-4));
        let mover = |&id: &EntityId| scene.get(id).is_some_and(|e| crate::constraints::MOVERS.contains(&class(e)));
        let movers: Vec<EntityId> = world.kin().children(Some(self.root)).iter().copied().filter(mover).collect();
        self.still = if standing && wish == Vec3::ZERO && !jump && pushes.is_empty() && movers.is_empty() && !rides && self.speed.length() < 0.01 { self.still + 1 } else { 0 };
        if self.still > 5 && (self.still + id as u32) % 12 != 0 {
            return None;
        }

        let (_, turn, mut at) = was.to_scale_rotation_translation();
        let ahead = turn * Vec3::NEG_Z;
        let mut yaw = (-ahead.x).atan2(-ahead.z);
        if let Some(floor) = floor.filter(|_| rides && standing) {
            at = (floor * self.floor_at.inverse()).transform_point3(at);
        }
        let walk_speed = num(humanoid, "WalkSpeed").unwrap_or(16.0).max(0.0);
        let grip = if limp { 3.0 } else if standing { 14.0 } else { 5.0 };
        let mut speed = self.speed;
        if standing || !limp {
            speed += ((wish * walk_speed - speed) * (1.0 - (-grip * dt).exp())).with_y(0.0);
        }
        let surface = level.is_some_and(|level| level - at.y < 1.2);
        if jump && (standing || surface) && !off(humanoid, "Jumping") && !limp {
            speed.y = jump_speed(humanoid);
        } else if let Some(level) = level {
            //(it floats, and has all of a swimmer's grip)
            let up = ((level - 0.9 - at.y) * 2.5).clamp(0.0, 12.0);
            speed.y += (up - speed.y) * (1.0 - (-dt * 6.0).exp());
        } else if !standing {
            speed.y -= GRAVITY * dt;
        }
        speed = pushed(scene, self.root, Quat::from_rotation_y(yaw), speed, &pushes, &movers, dt);

        //sideways: as far as there's room, then along what's in the way
        let filter = Filter { solid: true, group: group(scene, self.root), ..Default::default() };
        let hit = |from: Vec3, way: Vec3, radius: f32| cast_in(world, around, &Cast::Ball(radius), Mat4::from_translation(from), way, &filter, Some(self.model));
        let feet = |at: Vec3| at.y - self.stand;
        let tall = (self.stand + 1.0).max(STEP + GIRTH * 2.0);
        let mut climbing = false;
        let mut left = speed.with_y(0.0) * dt;
        for _ in 0..3 {
            let far = left.length();
            if far < 1e-5 {
                break;
            }
            let way = left / far;
            let heights = [STEP + GIRTH, tall - GIRTH];
            let near = heights.iter()
                .filter_map(|h| hit(at.with_y(feet(at) + h), way * (far + SKIN), GIRTH))
                .min_by(|a, b| a.distance.total_cmp(&b.distance));
            let Some(Hit { part, normal, distance, .. }) = near else {
                at += left;
                break;
            };
            climbing |= scene.get(part).is_some_and(|e| class(e) == "TrussPart") && wish.dot(way) > 0.5;
            at += way * (distance - SKIN).clamp(0.0, far);
            left -= way * distance.min(far);
            let face = normal.with_y(0.0).normalize_or_zero();
            left -= face * left.dot(face).min(0.0);
            if speed.dot(face) < 0.0 {
                speed -= face * speed.dot(face);
            }
            if face == Vec3::ZERO {
                break;
            }
        }
        climbing &= !limp && !off(humanoid, "Climbing");
        if climbing {
            speed.y = walk_speed * 0.7;
        }

        //up and down: the ground holds it, at its height
        let foot = GIRTH * 0.7;
        let rise = speed.y * dt;
        if rise > 0.0 && hit(at.with_y(feet(at) + tall - foot), Vec3::Y * rise, foot).is_some() {
            speed.y = 0.0;
        }
        let drop = (-speed.y * dt).max(0.0) + if standing && speed.y <= 0.0 { STEP } else { 0.0 };
        let under = (speed.y <= 0.0).then(|| hit(at.with_y(feet(at) + STEP + foot), Vec3::NEG_Y * (STEP + drop + 0.01), foot)).flatten().filter(|h| h.normal.y > 0.3);
        let state = match &under {
            Some(ground) => {
                at.y = feet(at) + STEP - ground.distance + self.stand;
                speed.y = 0.0;
                if limp { "Physics" } else { "Running" }
            }
            None => {
                at.y += speed.y * dt;
                if limp { "Physics" } else if climbing { "Climbing" } else if level.is_some() { "Swimming" } else if speed.y > 0.0 { "Jumping" } else { "Freefall" }
            }
        };
        self.motion.floor = under.map(|h| h.part);
        self.floor_at = self.motion.floor.map_or(Mat4::IDENTITY, |f| rigid(scene.world_matrix(f)));
        if wish != Vec3::ZERO && boolean(humanoid, "AutoRotate") != Some(false) {
            let turn = (-wish.x).atan2(-wish.z) - yaw;
            yaw += turn.sin().atan2(turn.cos()) * (dt * 14.0).min(1.0);
        }
        self.speed = speed;
        (self.motion.direction, self.motion.velocity, self.motion.airborne, self.motion.state) = (wish, speed, self.motion.floor.is_none(), state);
        let turn = if limp { turn } else { Quat::from_rotation_y(yaw) };
        let to = Mat4::from_rotation_translation(turn, at);
        (!to.abs_diff_eq(was, 1e-4)).then(|| to * was.inverse() * model)
    }

    /// Fell out of the world.
    pub fn fell(&self, scene: &Scene) -> bool {
        scene.get(self.root).is_some() && scene.world_matrix(self.root).w_axis.y < FALLEN
    }
}

fn group(scene: &Scene, part: EntityId) -> String {
    let group = scene.get(part).and_then(|e| e.roblox.as_ref()?.props.get("CollisionGroup")?.as_str());
    group.unwrap_or_default().to_string()
}
