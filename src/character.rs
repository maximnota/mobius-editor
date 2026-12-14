//! A player character for imported Roblox places, so pressing Play feels like Roblox: walk with
//! WASD or the arrows, Space to jump, right-drag to turn the camera, the wheel, a pinch (or I and O) to
//! zoom, all the way in for first person. Falling off the world puts you back at the spawn.
//!
//! The parts are solid (rapier colliders built from the scene when Play starts); the character
//! is a capsule moved by rapier's character controller, which handles slopes, steps and staying
//! on the ground. Its numbers are Roblox's defaults: walk speed 16, jump power 50, gravity 196.2.

use glam::{EulerRot, Mat4, Quat, Vec2, Vec3};
use rapier3d::control::{CharacterAutostep, CharacterLength, KinematicCharacterController};
use rapier3d::geometry::{Capsule, ColliderBuilder, ContactManifold, InteractionGroups, Ray, Shape as _};
use rapier3d::math as rm;
use rapier3d::parry::bounding_volume::BoundingVolume;
use rapier3d::parry::query::{DefaultQueryDispatcher, PersistentQueryDispatcher};
use rapier3d::pipeline::{PhysicsWorld, QueryFilter};

use std::collections::{HashMap, HashSet};

use rapier3d::geometry::ColliderHandle;

use crate::scene::{Entity, EntityId, RobloxData, Scene, Shape};
use crate::{constraints, skeleton};
use crate::physics::{gv, rigid, rv};
use crate::scripting::{PlayerEvent, PlayerState, Push};

const GRAVITY: f32 = 196.2;
const LIMP_GRIP: f32 = 2.0;
/// Roblox's Workspace.FallenPartsDestroyHeight.
const FALL_LIMIT: f32 = -500.0;
/// A floor that moves further than this in a frame was put somewhere else: it isn't ridden.
const RIDE: f32 = 5.0;
/// The capsule: 5 studs tall, 2 across.
const RADIUS: f32 = 1.0;
const HALF_HEIGHT: f32 = 1.5;
const HEIGHT: f32 = 2.0 * (HALF_HEIGHT + RADIUS);
/// The steepest ground it can stand on.
const STEEPEST: f32 = 60.0;
/// A ledge on a wall has to stick out about this far to stand on.
const FOOTING: f32 = 0.5;
/// The camera looks at the head, this far above the capsule's middle.
const HEAD: f32 = 1.5;
const MIN_ZOOM: f32 = 0.5;
const MAX_ZOOM: f32 = 128.0;
/// Zoomed in closer than this is first person.
const FIRST_PERSON: f32 = 1.0;

/// How near and far a game lets the camera go: what scripts set on the Player, else the place's
/// StarterPlayer, else Roblox's own.
pub fn zoom_limits(scene: &Scene, player: Option<EntityId>) -> (f32, f32) {
    let starter = || scene.entities.iter().find(|e| e.roblox.as_ref().is_some_and(|r| r.class == "StarterPlayer"));
    let places = [player.and_then(|id| scene.get(id)), starter()].map(|e| e.and_then(|e| e.roblox.as_ref()).map(|r| &r.props));
    let prop = |name: &str| places.iter().flatten().find_map(|props| props.get(name));
    let number = |name: &str| prop(name).and_then(|v| v.as_f64()).map(|v| v as f32);
    if prop("CameraMode").is_some_and(|v| v["v"] == "LockFirstPerson") {
        return (MIN_ZOOM, MIN_ZOOM);
    }
    (number("CameraMinZoomDistance").unwrap_or(MIN_ZOOM), number("CameraMaxZoomDistance").unwrap_or(MAX_ZOOM))
}

/// What a script takes to keep a gamepad's A button from jumping (see `Asked::sunk`).
pub const PAD_JUMP: usize = 1000;
/// How much nearer one step of the wheel takes the camera.
pub const ZOOM_STEP: f32 = 0.85;

/// What the player is doing this frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct Controls {
    /// x: right, y: forward, each -1 to 1.
    pub walk: Vec2,
    pub jump: bool,
    /// Mouse movement while turning the camera, in pixels.
    pub look: Vec2,
    /// Steps of zoom: positive is closer.
    pub zoom: f32,
}

impl Controls {
    /// Reads the keyboard, mouse and gamepads, but for what scripts have taken. `turning`: the
    /// mouse turns the camera without a button (first person).
    pub fn read(input: &crate::scripting::Input, asked: &crate::scripting::Asked, turning: bool, dt: f32) -> Self {
        let key = |n: &&str| crate::names::key(n).is_ok_and(|k| input.held(k.0 as usize) && !asked.sunk.contains(&(k.0 as usize)));
        let held = |names: &[&str]| !asked.typing && names.iter().any(key);
        let axis = |plus: &[&str], minus: &[&str]| held(plus) as i32 as f32 - held(minus) as i32 as f32;
        let looking = turning || asked.mouse_lock > 0 || input.mouse_held[2];
        let mut read = Self {
            walk: Vec2::new(axis(&["d", "right"], &["a", "left"]), axis(&["w", "up"], &["s", "down"])),
            jump: held(&["space"]),
            look: if looking { input.delta } else { Vec2::ZERO } + asked.look,
            zoom: input.wheel + input.pinch + axis(&["i"], &["o"]) * 0.25 + asked.zoom,
        };
        for pad in &input.pads {
            let stick = |x: usize| {
                let at = Vec2::new(pad.axes[x], pad.axes[x + 1]);
                at * ((at.length() - 0.2).max(0.0) / 0.8 / at.length().max(1e-3)).min(1.0)
            };
            let (walk, look) = (stick(0), stick(2));
            read.walk += Vec2::new(walk.x, -walk.y);
            read.jump |= pad.buttons & 1 != 0 && !asked.sunk.contains(&PAD_JUMP);
            read.look += look * look.length() * 900.0 * dt;
        }
        read.walk = read.walk.clamp_length_max(1.0);
        if asked.still {
            (read.walk, read.jump) = (Vec2::ZERO, false);
        }
        read
    }
}

/// The figure: a Roblox character (R6 or R15, see `skeleton`), a Model in the Workspace, so scripts find what they expect
/// (hit.Parent:FindFirstChild("Humanoid"), character.HumanoidRootPart...).
struct Body {
    model: EntityId,
    humanoid: EntityId,
    root_part: EntityId,
    head: EntityId,
    /// Left arm, right arm, left leg, right leg: the shoulder or hip each swings from (in the
    /// model), and its parts with how far below that their middles are.
    limbs: [(Vec3, Vec<(EntityId, f32)>); 4],
}

/// Marks the models `avatar` draws as a person (in their Roblox properties).
pub const FIGURE: &str = crate::skeleton::FIGURE;

/// Where the middle of the torso is in the model.
const ROOT: Vec3 = Vec3::new(0.0, 3.0, 0.0);
/// Where the head turns from (in the model), and how far above that its middle is.
const NECK: Vec3 = Vec3::new(0.0, 4.05, 0.0);
const HEAD_SIZE: Vec3 = Vec3::new(1.25, 1.2, 1.2);

/// From where the blocks' arm turns to where the stickman's (see `avatar`) would have to for its hand to be
/// in the same place, held out.
pub const HELD: Vec3 = Vec3::new(-0.80, -1.15, 0.62);

/// How much of each pose the figure is in, eased from frame to frame so it never snaps from
/// one to the next (the way an animation blend tree cross-fades).
#[derive(Default)]
struct Blend {
    /// Walking: 0 standing, 1 at full speed.
    walk: f32,
    /// In the air.
    air: f32,
    /// The dip after landing, from 1 (a big drop) down to 0.
    land: f32,
    /// Going up (1, just after jumping) or coming down (0): eased from the vertical speed, so
    /// the jump pose flows from one to the other over the top of the jump instead of flipping.
    rise: f32,
    /// Holding a tool: the right arm out in front (eased).
    hold: f32,
    /// Seconds played, for breathing.
    time: f32,
    /// Sitting: legs out in front.
    sit: f32,
    /// In deep water: lying forwards, as far as it's swimming along.
    swim: f32,
}

/// Game-feel allowances: a jump still works this long after walking off a ledge ("coyote
/// time"), and a jump pressed this long before landing happens on landing (a jump buffer).
const COYOTE_TIME: f32 = 0.1;
const JUMP_BUFFER: f32 = 0.12;
/// How quickly walking speed catches up with the stick, on the ground and in the air (per second).
const GROUND_GRIP: f32 = 30.0;
const AIR_GRIP: f32 = 8.0;

pub struct Character {
    /// The terrain, where there's water in it to swim in.
    pub water: Option<std::sync::Arc<crate::roblox_terrain::Grid>>,
    physics: PhysicsWorld,
    controller: KinematicCharacterController,
    /// The middle of the capsule.
    pub position: Vec3,
    spawn: Vec3,
    /// How big it is, beside the usual (its model's scale).
    size: Vec3,
    fall_speed: f32,
    pub grounded: bool,
    /// Caught on something that isn't ground, like a wall's trim: it slides off.
    slipping: bool,
    /// Camera angles in radians: yaw 0 looks along -Z, pitch below 0 looks down.
    yaw: f32,
    pitch: f32,
    /// How far back the camera goes, easing toward `zoom_to`, and how near and far that may be.
    zoom: f32,
    zoom_to: f32,
    pub zoom_limits: (f32, f32),
    /// Shift lock: the figure faces where the camera does, over its shoulder.
    pub shift_locked: bool,
    /// Which way the figure faces (yaw, radians).
    facing: f32,
    stride: f32,
    /// Sideways speed (the vertical part is `fall_speed`).
    velocity: Vec3,
    /// Seconds since last on the ground, and since jump was last pressed.
    air_time: f32,
    jump_pressed: f32,
    blend: Blend,
    /// Sitting in a seat: which way the seat faces (the figure turns with it).
    seated: Option<Quat>,
    /// Scripts place the camera (CameraType Scriptable): it's left alone.
    pub scripted_camera: bool,
    /// What it follows instead of the character (CameraSubject).
    pub watching: Option<EntityId>,
    /// How far back the camera is: pulled in at once when something's in the way, eased back out.
    camera_distance: f32,
    body: Body,
    camera: Option<EntityId>,
    /// Each solid part's collider, so parts scripts move or remove can be updated.
    colliders: HashMap<EntityId, ColliderHandle>,
    /// Unanchored parts, simulated (see `physics`).
    pub loose: crate::physics::Loose,
    loose_owned: Option<HashSet<EntityId>>,
    /// What's solid to what (see `physics::Groups`), and what's solid to the figure.
    groups: crate::physics::Groups,
    bumps: InteractionGroups,
    /// The scene's tree, kept between frames (see `sync_colliders`): each entity's children, and
    /// each one's parent as it was when this was made.
    children: HashMap<EntityId, Vec<EntityId>>,
    parent_of: HashMap<EntityId, Option<EntityId>>,
    /// On a ladder or truss: which way that is.
    ladder: Option<Vec3>,
    /// Let go of by its Humanoid (PlatformStand, ragdolls): how far it's lying down, 0 to 1.
    lying: f32,
    /// Seconds since dying (the figure topples over).
    dead_for: Option<f32>,
    /// The part it stands on, and where that was then.
    floor: Option<(EntityId, Mat4)>,
}

impl Character {
    /// Whether a scene came from Roblox, and so gets a character when it plays.
    pub fn wanted(scene: &Scene) -> bool {
        scene.entities.iter().any(|e| e.roblox.as_ref().is_some_and(|r| r.class == "Workspace"))
    }

    /// Makes the world solid and puts a character on the spawn point, with a figure that's already
    /// in the scene (`model`, made by a server with `add_figure`), or a new one.
    pub fn spawn(scene: &mut Scene, model: Option<EntityId>) -> Self {
        let mut physics = PhysicsWorld::new();
        let mut colliders = HashMap::new();
        let mut loose = crate::physics::Loose::default();
        loose.build(&mut physics, scene);
        let spawn_point = spawn_point(scene);
        let groups = crate::physics::Groups::of(scene);
        for e in &scene.entities {
            let Some(data) = &e.roblox else { continue };
            if !scene.active_in_hierarchy(e.id) {
                continue; //ReplicatedStorage and friends aren't in the world
            }
            let world = scene.world_matrix(e.id);
            if data.can_collide && !loose.contains(e.id) {
                if let Some(collider) = solid_collider(e, world, &groups) {
                    colliders.insert(e.id, physics.insert_collider(collider, None));
                }
            }
        }
        physics.step(); //puts the colliders where queries can find them

        let spawn = spawn_point.unwrap_or_else(|| {
            //no spawn: drop in at the middle of the world, on whatever is there
            let ray = Ray::new(rv(Vec3::new(0.0, 1000.0, 0.0)), rv(Vec3::NEG_Y));
            let ground = physics.cast_ray(&ray, 2000.0, true, solid()).map_or(0.0, |(_, t)| 1000.0 - t);
            Vec3::new(0.0, ground + HEIGHT / 2.0 + 0.1, 0.0)
        });

        let controller = KinematicCharacterController {
            offset: CharacterLength::Absolute(0.05),
            autostep: Some(CharacterAutostep {
                max_height: CharacterLength::Absolute(1.1),
                min_width: CharacterLength::Absolute(0.4),
                include_dynamic_bodies: false,
            }),
            max_slope_climb_angle: STEEPEST.to_radians(),
            snap_to_ground: Some(CharacterLength::Absolute(0.5)),
            ..Default::default()
        };

        //the camera starts behind the spawn, the way it faces
        let camera = scene.entities.iter().find(|e| e.camera.is_some() && scene.active_in_hierarchy(e.id)).map(|e| e.id);
        let yaw = camera.map_or(0.0, |id| {
            let forward = scene.world_matrix(id).transform_vector3(Vec3::NEG_Z);
            (-forward.x).atan2(-forward.z)
        });
        let r6 = skeleton::r6(scene);
        let body = model.and_then(|m| Body::find(scene, m)).unwrap_or_else(|| add_body(scene, "Player1", r6, workspace(scene)));
        let mut character = Self {
            water: None,
            physics,
            controller,
            position: spawn,
            spawn,
            size: Vec3::ONE,
            fall_speed: 0.0,
            grounded: false,
            slipping: false,
            yaw,
            pitch: -20f32.to_radians(),
            zoom: 12.5,
            zoom_to: 12.5,
            zoom_limits: (MIN_ZOOM, MAX_ZOOM),
            shift_locked: false,
            facing: yaw,
            stride: 0.0,
            velocity: Vec3::ZERO,
            air_time: 0.0,
            jump_pressed: f32::MAX,
            blend: Blend::default(),
            seated: None,
            scripted_camera: false,
            watching: None,
            camera_distance: 12.5,
            body,
            camera,
            colliders,
            loose,
            loose_owned: None,
            groups,
            bumps: InteractionGroups::all(),
            children: HashMap::new(),
            parent_of: HashMap::new(),
            ladder: None,
            lying: 0.0,
            dead_for: None,
            floor: None,
        };
        character.pose(scene, 0.0);
        character
    }

    /// What scripts see of this character: its Humanoid's numbers and the parts they need.
    pub fn player_state(&self) -> PlayerState {
        let mut state = PlayerState::new(self.body.model, self.body.humanoid, self.body.root_part, self.position);
        state.spawn = Some(self.spawn);
        state
    }

    /// Rebuilds the collisions of parts that scripts changed (and of everything under them).
    pub fn sync_colliders(&mut self, scene: &Scene, changed: &[EntityId]) {
        if changed.is_empty() {
            return;
        }
        self.loose.refresh(&mut self.physics, scene, changed);
        //(the collision groups are the Workspace's: everything in it is made again with them)
        let groups = crate::physics::Groups::of(scene);
        let regrouped = groups != self.groups;
        self.groups = groups;
        //the tree is made again only when it changed: anything added, removed or moved to
        //another parent is itself among the changed, so only they need checking
        let stale = self.parent_of.is_empty()
            || changed.iter().any(|&id| self.parent_of.get(&id).copied() != scene.get(id).map(|e| e.parent));
        if stale {
            self.children.clear();
            self.parent_of.clear();
            for e in &scene.entities {
                self.parent_of.insert(e.id, e.parent);
                if let Some(p) = e.parent {
                    self.children.entry(p).or_default().push(e.id);
                }
            }
        }
        let children = &self.children;
        let mut todo: Vec<EntityId> = changed.to_vec();
        if regrouped {
            todo.extend(self.colliders.keys());
        }
        let mut seen = HashSet::new();
        while let Some(id) = todo.pop() {
            if !seen.insert(id) {
                continue;
            }
            if let Some(kids) = children.get(&id) {
                todo.extend(kids);
            }
            if let Some(handle) = self.colliders.remove(&id) {
                self.physics.remove_collider(handle);
            }
            let Some(e) = scene.get(id) else { continue };
            let solid = e.roblox.as_ref().is_some_and(|r| r.can_collide) && !self.loose.contains(id);
            if solid && scene.active_in_hierarchy(id) && !scene.is_descendant(id, self.body.model) {
                if let Some(collider) = solid_collider(e, scene.world_matrix(id), &self.groups) {
                    self.colliders.insert(id, self.physics.insert_collider(collider, None));
                }
            }
        }
        //(puts new colliders where queries find them; with loose parts, their own steps do that,
        //and an extra step here would speed them up)
        if !self.loose.active() {
            self.physics.step();
        }
    }

    /// Which loose assemblies this machine simulates (see `physics`), and what it moved.
    pub fn sync_physics(&mut self, owned: &Option<HashSet<EntityId>>, parts: &mut HashSet<EntityId>, moved: &mut Vec<EntityId>) {
        if !self.loose.active() {
            return;
        }
        if *owned != self.loose_owned {
            self.loose_owned = owned.clone();
            self.loose.set_owned(&mut self.physics, owned.clone());
        }
        *parts = self.loose.owned_parts();
        moved.extend(self.loose.take_moved());
    }

    /// Hands scripts' pushes to the loose parts, before physics runs.
    pub fn push_loose(&mut self, pushes: &mut Vec<(EntityId, crate::scripting::Push)>) {
        self.loose.apply(&mut self.physics, pushes);
        pushes.clear();
    }

    /// How the loose parts are moving, for scripts.
    pub fn read_motion(&mut self, velocities: &mut std::collections::HashMap<EntityId, (Vec3, Vec3)>) {
        if !self.loose.active() {
            velocities.clear();
            return;
        }
        self.loose.velocities(&self.physics, velocities);
    }

    /// Whether the camera is right up against something: first person, or pulled in by a wall.
    /// Puts what's fastened to the figure where its limbs are now.
    pub fn carry(&self, scene: &mut Scene) {
        self.loose.carry(scene);
    }

    pub fn close_up(&self) -> bool {
        self.first_person() || self.camera_distance < self.zoom - 0.01
    }

    pub fn first_person(&self) -> bool {
        self.zoom < FIRST_PERSON
    }

    /// Moves the character and the camera one frame.
    pub fn update(&mut self, scene: &mut Scene, mut controls: Controls, dt: f32, player: Option<&mut PlayerState>) {
        let dt = dt.clamp(0.0, 0.1);
        //loose parts move first: the character then walks into where they are
        self.loose.step(&mut self.physics, scene, dt, self.water.as_deref());
        let mut fallback = PlayerState::new(self.body.model, self.body.humanoid, self.body.root_part, self.position);
        let player = player.unwrap_or(&mut fallback);
        let k = 1.0 - (-dt * 14.0).exp();
        self.blend.hold += ((if player.holding { 1.0 } else { 0.0 }) - self.blend.hold) * k;
        if let Some(spawn) = player.spawn {
            self.spawn = spawn;
        }

        //dying: topple over, then come back at the spawn after the respawn time
        if player.health <= 0.0 && player.respawn_in.is_none() {
            player.health = 0.0;
            player.respawn_in = Some(player.respawn_time);
            player.events.push(PlayerEvent::Died);
            self.dead_for = Some(0.0);
        }
        if let Some(left) = &mut player.respawn_in {
            *left -= dt;
            if *left <= 0.0 {
                player.respawn_in = None;
                player.health = player.max_health;
                player.teleport = Some(self.spawn);
                player.events.push(PlayerEvent::Spawned);
                self.dead_for = None;
            }
        }
        if let Some(t) = &mut self.dead_for {
            *t += dt;
            controls.walk = Vec2::ZERO;
            controls.jump = false;
        }
        let size = size(scene, self.body.model);
        if size != self.size {
            //(its feet stay where they are)
            self.position.y += (size.y - self.size.y) * HEIGHT / 2.0;
            self.size = size;
        }
        if let Some(to) = player.teleport.take() {
            //(a script moved the root part by itself: the whole figure goes, with that in its place)
            if let Some(root) = scene.get_mut(self.body.root_part) {
                root.transform.position = ROOT;
                root.transform.rotation = Vec3::ZERO;
            }
            self.position = to;
            self.fall_speed = 0.0;
            self.velocity = Vec3::ZERO;
        }
        let (walk_speed, jump_power) = (player.walk_speed.max(0.0), player.jump_power.max(0.0));
        self.ride(scene);

        //camera: right-drag turns it, the wheel zooms
        self.yaw -= controls.look.x * 0.005;
        self.pitch = (self.pitch - controls.look.y * 0.005).clamp(-80f32.to_radians(), 80f32.to_radians());
        let (nearest, furthest) = (self.zoom_limits.0.max(MIN_ZOOM), self.zoom_limits.1.min(MAX_ZOOM));
        self.zoom_to = (self.zoom_to * ZOOM_STEP.powf(controls.zoom)).clamp(nearest.min(furthest), furthest.max(MIN_ZOOM));
        let free = self.camera_distance >= self.zoom - 0.01;
        self.zoom += (self.zoom_to - self.zoom) * (1.0 - (-dt * 16.0).exp());
        if free && !self.first_person() {
            self.camera_distance = self.zoom;
        }

        //walking is relative to where the camera looks
        let forward = Vec3::new(-self.yaw.sin(), 0.0, -self.yaw.cos());
        let right = Vec3::new(self.yaw.cos(), 0.0, -self.yaw.sin());
        let keys = (right * controls.walk.x + forward * controls.walk.y).normalize_or_zero();
        //scripts see what the keys ask for, and may have asked for something else
        let asked = std::mem::take(&mut player.motion);
        player.motion.direction = keys;
        player.motion.jumping = controls.jump;
        let alive = player.health > 0.0;
        let humanoid = scene.get(self.body.humanoid);
        let is = |what: fn(&crate::scene::Entity) -> bool| humanoid.is_some_and(what);
        let limp = is(crate::walkers::limp);
        if limp || is(|h| crate::walkers::off(h, "Jumping")) {
            controls.jump = false;
        }
        let climbs = !limp && !is(|h| crate::walkers::off(h, "Climbing"));
        let turns = !is(|h| constraints::boolean(h, "AutoRotate") == Some(false));
        let alive = alive && !limp;
        let wish = asked.walk.filter(|_| alive).unwrap_or(keys).with_y(0.0).clamp_length_max(1.0);
        controls.jump = asked.jump.filter(|_| alive).unwrap_or(controls.jump);

        //sitting: held on the seat (it may be a car's), until jumping out of it
        self.seated = None;
        if let Some(seat) = player.seat {
            let world = scene.get(seat).filter(|_| scene.active_in_hierarchy(seat)).map(|_| scene.world_matrix(seat));
            match world {
                Some(world) if !controls.jump && player.health > 0.0 => {
                    let (size, rotation, at) = world.to_scale_rotation_translation();
                    //(hips on the seat's top)
                    let top = at + rotation * Vec3::new(0.0, size.y.abs() / 2.0, 0.0);
                    self.position = top + rotation * Vec3::Y * (HEIGHT / 2.0 - 2.0) * self.size.y;
                    let ahead = rotation * Vec3::NEG_Z;
                    self.facing = (-ahead.x).atan2(-ahead.z);
                    self.seated = Some(rotation);
                    self.fall_speed = 0.0;
                    self.velocity = Vec3::ZERO;
                    self.grounded = true;
                    player.position = self.position;
                    let ease = 1.0 - (-dt * 12.0).exp();
                    self.blend.sit += (1.0 - self.blend.sit) * ease;
                    self.blend.walk *= 1.0 - ease;
                    self.blend.air *= 1.0 - ease;
                    self.blend.time += dt;
                    self.pose(scene, dt);
                    return;
                }
                _ => {
                    //out (and up, clear of the seat)
                    player.seat = None;
                    player.events.push(PlayerEvent::Stood);
                    self.position += Vec3::Y * 3.0;
                    self.fall_speed = -jump_power * 0.6;
                    self.jump_pressed = f32::MAX;
                }
            }
        }
        self.blend.sit *= (-dt * 12.0).exp();

        //in water over its chest: it swims, whichever way the camera looks
        let level = self.water.as_ref().filter(|_| alive && !is(|h| crate::walkers::off(h, "Swimming")))
            .and_then(|water| crate::ground::Voxels::water(water, self.position + Vec3::Y * 0.4));
        let swims = level.map(|level| {
            let ahead = if asked.walk.is_some() { 0.0 } else { controls.walk.y * self.pitch.sin() };
            let up = if controls.jump { 1.0 } else { ahead };
            //(left alone it floats, its head out)
            let afloat = ((level - 0.9 - self.position.y) * 2.5).clamp(0.0, 12.0);
            if up == 0.0 { afloat } else { (up * walk_speed).min((level - self.position.y) * 8.0) }
        });

        //on a ladder: up it, down it or off it
        let on_ladder = self.ladder.take().filter(|_| alive && climbs);
        if let (Some(_), true) = (on_ladder, controls.jump) {
            self.velocity = -on_ladder.unwrap() * walk_speed;
            self.grounded = true; //(it jumps off as from the ground)
        } else if let Some(way) = on_ladder.or_else(|| self.ladder_ahead(scene, wish)).filter(|w| climbs && (on_ladder.is_some() || wish.dot(*w) > 0.5)) {
            self.ladder = Some(way);
        }

        //ground a script filled in over it: up through it
        let feet = self.position - Vec3::Y * self.middle();
        if self.water.as_ref().is_some_and(|g| g.solid((feet - Vec3::Y * 0.5) / crate::roblox_terrain::VOXEL)) {
            self.position.y += 60.0 * dt;
        }

        self.jump_pressed = if controls.jump { 0.0 } else { self.jump_pressed + dt };
        self.air_time = if self.grounded { 0.0 } else { self.air_time + dt };
        //(from the top of the water it can leap out)
        let can_jump = match level {
            Some(level) => level - self.position.y < 1.2 && self.jump_pressed == 0.0,
            None => self.air_time <= COYOTE_TIME && self.fall_speed >= 0.0,
        };
        if (asked.leap && alive || can_jump && self.jump_pressed <= JUMP_BUFFER) && jump_power > 0.0 {
            self.fall_speed = -jump_power;
            self.jump_pressed = f32::MAX;
            self.air_time = COYOTE_TIME + 1.0; //no second jump off the same ground
        } else if let Some(way) = self.ladder {
            let up = wish.dot(way);
            self.fall_speed = -up * walk_speed * 0.7;
        } else if let Some(up) = swims {
            self.fall_speed += (-up - self.fall_speed) * (1.0 - (-dt * 6.0).exp());
        } else if self.grounded {
            //standing: snapping to the ground holds it down; pushing down too sinks it into
            //the floor, and then it can't step up onto things
            self.fall_speed = 0.0;
        } else {
            self.fall_speed += GRAVITY * dt;
        }
        //speed eases toward what the stick asks for: quickly on the ground, less so in the air
        let grip = if limp { LIMP_GRIP } else if self.grounded { GROUND_GRIP } else { AIR_GRIP };
        if !limp || self.grounded {
            self.velocity += (wish * walk_speed - self.velocity) * (1.0 - (-grip * dt).exp());
        }
        self.push(scene, &asked.pushes, dt);
        let wanted = self.velocity * dt + Vec3::NEG_Y * self.fall_speed * dt;
        let was_falling = (!self.grounded).then_some(self.fall_speed);

        let shape = self.capsule();
        let pose = rm::Pose::from_translation(rv(self.position));
        self.controller.snap_to_ground = (self.grounded && self.ladder.is_none()).then_some(CharacterLength::Absolute(0.5));
        self.controller.min_slope_slide_angle = if self.slipping { 0.0 } else { STEEPEST.to_radians() };
        self.bumps = scene.get(self.body.root_part).map_or(InteractionGroups::all(), |e| self.groups.touch(e));
        let queries = self.physics.query_pipeline_with_filter(QueryFilter::default().groups(self.bumps));
        let mut bumped = Vec::new();
        let moved = self.controller.move_shape(dt, &queries, &shape, &pose, rv(wanted), |c| bumped.push(c));
        //what it walked into gets pushed
        self.loose.push(&mut self.physics, &self.controller, &shape, &bumped, dt);
        let step = gv(moved.translation);
        self.position += step;
        //(rapier calls it grounded on anything that faces up at all)
        self.grounded = moved.grounded && self.on_ground();
        self.slipping = moved.grounded && !self.grounded;
        //wedged between things it can't slide off: that'll do to stand on
        if self.slipping && self.fall_speed > 30.0 && step.length() < 0.01 {
            self.grounded = true;
        }
        //walking into a wall: don't keep the speed up against it
        let (asked, went) = (Vec2::new(wanted.x, wanted.z), Vec2::new(step.x, step.z));
        if dt > 0.0 && went.length() < asked.length() * 0.5 {
            self.velocity = Vec3::new(went.x, 0.0, went.y) / dt;
        }
        //landing from a fall: a dip, deeper the harder it lands
        if let Some(speed) = was_falling.filter(|_| self.grounded) {
            if speed > 20.0 {
                self.blend.land = self.blend.land.max((speed / 120.0).clamp(0.25, 1.0));
            }
        }
        if self.grounded && self.fall_speed > 0.0 {
            self.fall_speed = 0.0;
        }
        if self.fall_speed < 0.0 && step.y < -self.fall_speed * dt * 0.5 {
            self.fall_speed = 0.0; //bumped its head
        }
        if self.position.y < FALL_LIMIT {
            //Roblox kills what falls out of the world
            self.fall_speed = 0.0;
            self.position.y = FALL_LIMIT;
            if player.health > 0.0 {
                player.health = 0.0;
            }
        }
        player.position = self.position;
        self.stand(scene);
        player.motion.velocity = self.velocity - Vec3::Y * self.fall_speed;
        player.motion.airborne = !self.grounded;
        player.motion.floor = self.floor.map(|f| f.0);
        //(off a ladder: at its top or foot, or turned away from it)
        if let Some(way) = self.ladder && (self.ladder_ahead(scene, way).is_none() || self.grounded && wish.dot(way) < 0.5) {
            self.ladder = None;
            self.fall_speed = self.fall_speed.max(0.0);
            if wish.dot(way) > 0.5 && !self.grounded {
                self.fall_speed = -jump_power.min(18.0); //up over the edge
            }
        }
        player.motion.state = match () {
            _ if limp => "Physics",
            _ if self.ladder.is_some() => "Climbing",
            _ if swims.is_some() => "Swimming",
            _ if self.grounded => "Running",
            _ if self.fall_speed < 0.0 => "Jumping",
            _ => "Freefall",
        };
        self.lying += ((if limp { 1.0 } else { 0.0 }) - self.lying) * (1.0 - (-dt * 9.0).exp());

        //face the way it's walking (or the camera's way in first person)
        let target = if self.first_person() || self.shift_locked {
            Some(self.yaw)
        } else {
            let to = self.ladder.unwrap_or(wish);
            (to != Vec3::ZERO).then(|| (-to.x).atan2(-to.z))
        };
        if let Some(target) = target.filter(|_| turns || self.first_person()) {
            let turn = wrap_angle(target - self.facing);
            self.facing += turn * (dt * 14.0).min(1.0);
        }
        let walked = if self.ladder.is_some() { step.y.abs() } else { Vec2::new(step.x, step.z).length() };
        //legs keep in step with the ground covered; standing, they settle back together
        let footing = self.grounded || self.ladder.is_some() || swims.is_some();
        self.stride = if walked > 1e-4 && footing {
            self.stride + walked * 0.5
        } else {
            let settled = (self.stride / std::f32::consts::PI).round() * std::f32::consts::PI;
            settled + (self.stride - settled) * (-dt * 10.0).exp()
        };
        let pace = if dt > 0.0 && footing { walked / dt / walk_speed.max(1.0) } else { 0.0 };
        let ease = |value: &mut f32, target: f32, rate: f32| *value += (target - *value) * (1.0 - (-rate * dt).exp());
        ease(&mut self.blend.walk, pace.min(1.0), 12.0);
        //a moment off the ground (a step down, a bump) isn't a jump
        let airborne = self.dead_for.is_none() && self.ladder.is_none() && swims.is_none() && !limp && (self.air_time > 0.08 || self.fall_speed < 0.0);
        ease(&mut self.blend.air, if airborne { 1.0 } else { 0.0 }, if airborne { 10.0 } else { 18.0 });
        ease(&mut self.blend.swim, if swims.is_some() { 1.0 } else { 0.0 }, 8.0);
        //1 at full jump speed upward, 0 from the top of the jump on down
        let rising = (-self.fall_speed / jump_power.max(1.0)).clamp(0.0, 1.0).sqrt();
        ease(&mut self.blend.rise, if airborne { rising } else { 0.0 }, 8.0);
        self.blend.land *= (-dt * 7.0).exp();
        self.blend.time += dt;
        self.pose(scene, dt);
    }

    /// Scripts' pushes, and the movers (LinearVelocity, BodyVelocity) in its root part.
    fn push(&mut self, scene: &Scene, pushes: &[Push], dt: f32) {
        let mut speed = self.velocity - Vec3::Y * self.fall_speed;
        let before = speed;
        let root = self.body.root_part;
        let movers = self.children.get(&root).map_or(&[][..], |c| c.as_slice());
        speed = crate::walkers::pushed(scene, root, Quat::from_rotation_y(self.facing), speed, pushes, movers, dt);
        self.velocity = speed.with_y(0.0);
        //(a push along the ground must stay on it: rising by a rounding error, the ground stops it)
        if (speed.y - before.y).abs() > 0.01 {
            self.fall_speed = -speed.y;
        }
    }

    /// Whether there's a ladder right there when it goes `wish`: a truss, or rungs with gaps between.
    fn ladder_ahead(&self, scene: &Scene, wish: Vec3) -> Option<Vec3> {
        let way = wish.normalize_or_zero();
        if way == Vec3::ZERO {
            return None;
        }
        let filter = QueryFilter::default().groups(self.bumps);
        let feet = self.position.y - self.middle();
        let ahead = |h: f32| self.physics.cast_ray(&Ray::new(rv(self.position.with_y(feet + h)), rv(way)), self.capsule().radius + 0.6, true, filter);
        let is_truss = |c: ColliderHandle| {
            let part = self.physics.colliders.get(c).and_then(|c| scene.get(c.user_data as EntityId));
            part.is_some_and(|e| constraints::class(e) == "TrussPart")
        };
        if ahead(0.2).or_else(|| ahead(2.5)).is_some_and(|(c, _)| is_truss(c)) {
            return Some(way);
        }
        //rungs: at least two, a gap under each, none too far from the next
        let solid: Vec<bool> = (0..22).map(|i| ahead(0.15 + i as f32 * 0.22).is_some()).collect();
        let rungs = solid.windows(2).filter(|w| w[1] && !w[0]).count() + solid[0] as usize;
        let gap = solid.split(|s| *s).map(|g| g.len()).max().unwrap_or(0);
        (rungs >= 2 && solid.iter().filter(|s| !**s).count() >= 4 && gap <= 11).then_some(way)
    }

    /// Goes along with the part it stands on (a moving platform).
    fn ride(&mut self, scene: &Scene) {
        let Some((floor, was)) = self.floor.filter(|f| scene.get(f.0).is_some()) else { return };
        let now = rigid(scene.world_matrix(floor));
        if now == was {
            return;
        }
        let moved = now * was.inverse();
        let to = moved.transform_point3(self.position);
        if to.distance(self.position) < RIDE {
            self.position = to;
            let ahead = moved.transform_vector3(Vec3::new(-self.facing.sin(), 0.0, -self.facing.cos()));
            self.facing = (-ahead.x).atan2(-ahead.z);
        }
    }

    /// Whether what it touches holds it up: something under its middle, or with room to step onto
    /// (the edge of a platform or a stair, but not the trim of a wall or too steep a slope).
    fn on_ground(&self) -> bool {
        const REACH: f32 = 0.1;
        let shape = self.capsule();
        let pose = rm::Pose::from_translation(rv(self.position));
        let queries = self.physics.query_pipeline_with_filter(QueryFilter::default().groups(self.bumps));
        let mut touching: Vec<ContactManifold> = Vec::new();
        for (_, collider) in queries.intersect_aabb_conservative(shape.compute_aabb(&pose).loosened(REACH)) {
            let mut found = Vec::new();
            let _ = DefaultQueryDispatcher.contact_manifolds(&pose.inv_mul(collider.position()), &shape, collider.shape(), REACH, &mut found, &mut None);
            touching.append(&mut found);
        }
        touching.iter().filter(|m| -m.local_n1.y > 0.01).any(|m| {
            m.points.iter().filter(|c| c.dist <= REACH).any(|c| {
                let at = gv(c.local_p1 + m.local_n1 * c.dist); //(on the part, not on itself)
                let over = at.with_y(0.0);
                if over.length() <= FOOTING {
                    return true;
                }
                let onto = self.position + over - over.normalize() * FOOTING + Vec3::Y * (at.y + self.middle() + 0.2);
                let body = Capsule { radius: shape.radius * 0.95, ..shape };
                queries.intersect_shape(rm::Pose::from_translation(rv(onto)), &body).next().is_none()
            })
        })
    }

    /// How far its middle is over its feet.
    fn middle(&self) -> f32 {
        HEIGHT / 2.0 * self.size.y
    }

    fn capsule(&self) -> Capsule {
        let radius = (RADIUS * self.size.x.max(self.size.z)).min(self.middle() - 0.01);
        Capsule::new_y(self.middle() - radius, radius)
    }

    /// Finds the part it stands on, and where that is now.
    fn stand(&mut self, scene: &Scene) {
        let down = Ray::new(rv(self.position), rv(Vec3::NEG_Y));
        let hit = self.grounded.then(|| self.physics.cast_ray(&down, self.middle() + 0.5, true, QueryFilter::default().groups(self.bumps))).flatten();
        self.floor = hit.and_then(|(collider, _)| {
            let part = self.physics.colliders.get(collider)?.user_data as EntityId;
            Some((part, rigid(scene.world_matrix(scene.get(part)?.id))))
        });
    }

    /// Puts the figure and the camera where the character is.
    fn pose(&mut self, scene: &mut Scene, dt: f32) {
        let feet = self.position - Vec3::Y * self.middle();
        let first_person = self.first_person();
        let Blend { walk, air, land, rise, time, hold, sit, swim } = self.blend;
        let alive = if self.dead_for.is_some() { 0.0 } else { 1.0 };
        let idle = (1.0 - walk) * (1.0 - air) * alive;
        let breath = (time * 1.9).sin();
        let side = self.stride.sin();

        //the whole figure: bobbing with each step, leaning into the walk, dipping on landing,
        //and toppling over (forwards) when it dies
        let topple = self.dead_for.map_or(0.0, |t| {
            let t = (t * 2.5).min(1.0);
            1.0 - (1.0 - t) * (1.0 - t) //eases out, like falling under its own weight
        }).max(self.lying) * -90.0;
        let bob = walk * (1.0 - side.abs()) * 0.14 * (1.0 - swim) + idle * breath * (0.025 + 0.1 * swim) - land * 0.35;
        let lean = -(8.0 + 62.0 * swim) * walk * (1.0 - air) + topple;
        let parent = scene.parent_matrix(self.body.model);
        if let Some(model) = scene.get_mut(self.body.model) {
            let world = match self.seated {
                //(turned with the seat, about the hips)
                Some(turn) => {
                    let hips = feet + Vec3::Y * 2.0 * self.size.y;
                    Mat4::from_translation(hips) * Mat4::from_quat(turn) * Mat4::from_translation(feet - hips)
                }
                None => {
                    //(swimming, it lies over its middle, not its feet)
                    let pivot = Vec3::Y * self.middle() * swim;
                    Mat4::from_translation(feet + pivot + Vec3::Y * bob) * Mat4::from_rotation_y(self.facing) * Mat4::from_rotation_x(lean.to_radians()) * Mat4::from_translation(-pivot)
                }
            };
            model.transform.set_from_matrix(parent.inverse() * world * Mat4::from_scale(self.size));
            model.active = !first_person;
        }

        //arms and legs: a walk cycle, a jump pose and a little sway standing, mixed by the blend
        let swing = side * 42.0 * walk * alive;
        //in the air: going up, the arms swing forward and up and one knee leads; over the top
        //they drift down and out for balance and both legs reach down for the landing.
        //(Positive turns swing a limb forward, toward -Z where the face is.)
        let arm_up = (60.0 + 60.0 * rise) * air;
        let arm_out = (8.0 + 14.0 * (1.0 - rise)) * air;
        let (lead_leg, trail_leg) = ((30.0 * rise + 12.0 * (1.0 - rise)) * air, (-12.0 * rise + 4.0 * (1.0 - rise)) * air);
        let limbs: [(f32, f32); 4] = [
            //(forward/back, out to the side), in degrees
            (swing * (1.0 - air) + arm_up + breath * 3.0 * idle, -(4.0 + 3.0 * idle * breath) * (1.0 - air) - arm_out),
            ((-swing * (1.0 - air) + arm_up - breath * 3.0 * idle) * (1.0 - hold) + 90.0 * hold * alive,
                ((4.0 + 3.0 * idle * breath) * (1.0 - air) + arm_out) * (1.0 - hold)),
            ((-swing * (1.0 - air) + lead_leg + land * 25.0) * (1.0 - sit) + 90.0 * sit, -2.0 * air),
            ((swing * (1.0 - air) + trail_leg + land * 25.0) * (1.0 - sit) + 90.0 * sit, 2.0 * air),
        ];
        //swimming: a front crawl, arm over arm, legs fluttering; still, it treads water
        let stroke = |phase: f32| {
            let round = (self.stride * 0.6 + phase).rem_euclid(std::f32::consts::TAU).to_degrees();
            (90.0 + 25.0 * (time * 2.5 + phase).sin()) * (1.0 - walk) + round * walk
        };
        let kick = (time * 11.0).sin() * 22.0 * walk + (time * 3.0).sin() * 18.0 * (1.0 - walk);
        let water: [(f32, f32); 4] = [(stroke(0.0), -35.0 * (1.0 - walk)), (stroke(std::f32::consts::PI), 35.0 * (1.0 - walk)), (kick, -2.0), (-kick, 2.0)];
        let swim = swim * alive;
        //(what a stickman holds is nearer, as its arms are)
        let nearer = HELD * hold * alive;
        for (i, (((pivot, parts), dry), wet)) in self.body.limbs.iter().zip(limbs).zip(water).enumerate() {
            let pivot = if i == 1 { *pivot + nearer } else { *pivot };
            let (x, z) = (dry.0 * (1.0 - swim) + wet.0 * swim, dry.1 * (1.0 - swim) + wet.1 * swim);
            let turn = Quat::from_euler(EulerRot::XYZ, x.to_radians(), 0.0, z.to_radians());
            //swung about the shoulder or hip
            for (part, reach) in parts {
                if let Some(e) = scene.get_mut(*part) {
                    e.transform.position = pivot + turn * Vec3::new(0.0, *reach, 0.0);
                    e.transform.rotation = Vec3::new(x, 0.0, z);
                }
            }
        }

        //the head looks round toward where the camera looks, as far as a neck goes
        let (look_yaw, look_pitch) = if first_person || self.dead_for.is_some() {
            (0.0, 0.0)
        } else {
            (wrap_angle(self.yaw - self.facing).clamp(-1.0, 1.0) * 0.6, self.pitch.clamp(-0.6, 0.6) * 0.4)
        };
        if let Some(head) = scene.get_mut(self.body.head) {
            let turn = Quat::from_euler(EulerRot::YXZ, look_yaw, look_pitch + breath * 0.015 * idle, 0.0);
            let target = NECK + turn * Vec3::new(0.0, head.transform.scale.y / 2.0, 0.0);
            //eased, so it follows the camera rather than snapping with it
            let k = if dt > 0.0 { 1.0 - (-dt * 10.0).exp() } else { 1.0 };
            let now = Quat::from_euler(EulerRot::XYZ, head.transform.rotation.x.to_radians(), head.transform.rotation.y.to_radians(), head.transform.rotation.z.to_radians());
            let turn = now.slerp(turn, k);
            let (x, y, z) = turn.to_euler(EulerRot::XYZ);
            head.transform.rotation = Vec3::new(x.to_degrees(), y.to_degrees(), z.to_degrees());
            head.transform.position = head.transform.position.lerp(target, k);
        }

        //third person: back from the head, closer if something's in the way
        let offset = scene.get(self.body.humanoid).and_then(|h| constraints::vec3(h, "CameraOffset")).unwrap_or_default();
        let watched = self.watching.filter(|&w| scene.get(w).is_some()).map(|w| scene.world_matrix(w).w_axis.truncate() + Vec3::Y * 1.5);
        let head = watched.unwrap_or(self.position + Vec3::Y * HEAD * self.size.y) + Quat::from_rotation_y(self.facing) * offset;
        let rotation = Quat::from_euler(EulerRot::YXZ, self.yaw, self.pitch, 0.0);
        let back = rotation * Vec3::Z;
        let mut distance = self.zoom;
        if !first_person {
            let ray = Ray::new(rv(head), rv(back));
            if let Some((_, t)) = self.physics.cast_ray(&ray, distance, true, solid()) {
                distance = (t - 0.3).max(0.3);
            }
        } else {
            distance = 0.0;
        }
        //a wall in the way pulls the camera in at once (it mustn't see through it); it eases
        //back out once clear, rather than jumping
        if distance < self.camera_distance || dt <= 0.0 {
            self.camera_distance = distance;
        } else {
            self.camera_distance += (distance - self.camera_distance) * (1.0 - (-dt * 6.0).exp());
        }
        let shoulder = if self.shift_locked && !first_person { rotation * Vec3::X * 1.75 } else { Vec3::ZERO };
        let eye = head + back * self.camera_distance + shoulder;
        if let Some(camera) = self.camera.filter(|_| !self.scripted_camera) {
            let parent = scene.parent_matrix(camera);
            if let Some(c) = scene.get_mut(camera) {
                c.transform.set_from_matrix(parent.inverse() * Mat4::from_rotation_translation(rotation, eye));
            }
        }
        self.loose.carry(scene);
    }
}

/// Only what's solid: loose parts that aren't (CanCollide off) are in the physics world too.
fn solid() -> QueryFilter<'static> {
    QueryFilter::default().groups(InteractionGroups::all())
}

/// A solid copy of a part, where `world` puts it.
/// What makes a solid entity solid: its shape; a terrain's or a mesh's surface (the hull round
/// a mesh that isn't anchored, as it may move).
fn solid_collider(e: &crate::scene::Entity, world: Mat4, groups: &crate::physics::Groups) -> Option<ColliderBuilder> {
    let (shape, world) = e.solid(world);
    let solid = if crate::terrain::is_terrain(e) {
        crate::terrain::collider(e, world)
    } else if matches!(shape, Shape::Model(_)) {
        let anchored = e.roblox.as_ref().is_none_or(|r| r.anchored);
        //(a mesh whose file can't be read is still solid: the box it fills)
        let mesh = crate::terrain::model_collider(e, world, !anchored).or_else(|| collider(&Shape::Primitive("cube".into()), world));
        mesh.map(|c| c.friction(friction_of(e)))
    } else {
        collider(&shape, world).map(|c| c.friction(friction_of(e)))
    };
    solid.map(|c| c.user_data(e.id as u128).collision_groups(groups.touch(e)))
}

/// How grippy a still part is: its own CustomPhysicalProperties, else its material's (a road's
/// Asphalt holds a car's tyres better than Plastic).
fn friction_of(e: &crate::scene::Entity) -> f32 {
    crate::constraints::physical(e).map_or_else(|| crate::physics::material_physics(e).1, |(_, f)| f)
}

pub(crate) fn collider(shape: &Shape, world: Mat4) -> Option<ColliderBuilder> {
    let Shape::Primitive(name) = shape else { return None };
    let (scale, rotation, position) = world.to_scale_rotation_translation();
    if scale.min_element() <= 1e-4 {
        return None;
    }
    let (builder, turn) = match crate::shapes::corners(name) {
        Some(corners) if name != "cube" => {
            let points: Vec<rm::Vector> = corners.iter().map(|p| rv(*p * scale)).collect();
            (ColliderBuilder::convex_hull(&points)?, Quat::IDENTITY)
        }
        _ => match name.as_str() {
            "cube" => (ColliderBuilder::cuboid(scale.x / 2.0, scale.y / 2.0, scale.z / 2.0), Quat::IDENTITY),
            "sphere" => (ColliderBuilder::ball(scale.max_element() / 2.0), Quat::IDENTITY),
            //rapier's cylinders stand up along Y; the editor's lie along X
            "cylinder" => (ColliderBuilder::cylinder(scale.x / 2.0, scale.y.min(scale.z) / 2.0), Quat::from_rotation_z(90f32.to_radians())),
            _ => return None,
        },
    };
    let q = rotation * turn;
    Some(builder.position(rm::Pose::from_parts(rv(position), rm::Rotation::from_xyzw(q.x, q.y, q.z, q.w))))
}

/// A player's figure, named after them, in the Workspace: (model, humanoid, root part, middle). A server
/// makes one for each player who joins; their own machine moves it (`Character::spawn`).
///
/// It stands on the spawn point, where the player's own machine will put it too: the server's
/// idea of where it is is right from the start (a script moving it before the player's first
/// moves arrive would otherwise send them to the middle of the world). Gives back where its
/// middle is (as `Character::position`).
pub fn add_figure(scene: &mut Scene, name: &str) -> (EntityId, EntityId, EntityId, Vec3) {
    let at = spawn_point(scene).unwrap_or(Vec3::Y * (HEIGHT / 2.0 + 0.1));
    let body = add_body(scene, name, skeleton::r6(scene), workspace(scene));
    //(the parts sit in the model, which the character controller moves)
    let feet = at - Vec3::Y * (HEIGHT / 2.0 + 0.1);
    let parent = scene.parent_matrix(body.model);
    if let Some(model) = scene.get_mut(body.model) {
        model.transform.position = parent.inverse().transform_point3(feet);
    }
    (body.model, body.humanoid, body.root_part, at)
}

/// Where a character starts (its middle): on top of the first SpawnLocation in the world.
pub fn spawn_point(scene: &Scene) -> Option<Vec3> {
    let spawn = scene.entities.iter().find(|e| {
        e.roblox.as_ref().is_some_and(|r| r.class == "SpawnLocation") && scene.active_in_hierarchy(e.id) //(not in ReplicatedStorage and friends)
    })?;
    let top = scene.world_matrix(spawn.id).transform_point3(Vec3::new(0.0, 0.5, 0.0));
    Some(top + Vec3::Y * (HEIGHT / 2.0 + 0.1))
}

/// The arms and legs: the shoulder or hip they swing from, and their parts (R6's one, R15's three).
const LIMBS: [(Vec3, &str, [&str; 3]); 4] = [
    (Vec3::new(-1.5, 3.9, 0.0), "Left Arm", ["LeftUpperArm", "LeftLowerArm", "LeftHand"]),
    (Vec3::new(1.5, 3.9, 0.0), "Right Arm", ["RightUpperArm", "RightLowerArm", "RightHand"]),
    (Vec3::new(-0.5, 2.0, 0.0), "Left Leg", ["LeftUpperLeg", "LeftLowerLeg", "LeftFoot"]),
    (Vec3::new(0.5, 2.0, 0.0), "Right Leg", ["RightUpperLeg", "RightLowerLeg", "RightFoot"]),
];

/// What an R6 figure's arm, a leg or the head turns about, from the middle of the torso, and how far past that
/// its own middle is.
pub fn limb(name: &str) -> Option<(Vec3, f32)> {
    if name == "Head" {
        return Some((NECK - ROOT, HEAD_SIZE.y / 2.0));
    }
    LIMBS.iter().find(|(_, n, _)| *n == name).map(|(pivot, ..)| (*pivot - ROOT, skeleton::rest(name).y - pivot.y))
}

/// How big a character is, beside the usual.
fn size(scene: &Scene, model: EntityId) -> Vec3 {
    scene.get(model).map_or(Vec3::ONE, |e| e.transform.scale).max(Vec3::splat(0.05))
}

impl Body {
    /// The figure made by `add_body` under `model`, found by its parts' names.
    fn find(scene: &Scene, model: EntityId) -> Option<Body> {
        let child = |name: &str| scene.children(Some(model)).find(|c| c.name == name).map(|c| c.id);
        let mut limbs = [const { (Vec3::ZERO, Vec::new()) }; 4];
        for (limb, (pivot, six, fifteen)) in limbs.iter_mut().zip(&LIMBS) {
            let names = if child(six).is_some() { &[*six][..] } else { fifteen };
            let parts = names.iter().map(|n| Some((child(n)?, skeleton::rest(n).y - pivot.y))).collect::<Option<_>>()?;
            *limb = (*pivot, parts);
        }
        Some(Body { model, humanoid: child("Humanoid")?, root_part: child("HumanoidRootPart")?, head: child("Head")?, limbs })
    }
}

/// Adds the figure under `parent`: a Roblox character, a Model with a HumanoidRootPart, its body's
/// parts (all straight under the model, like Roblox) and a Humanoid. What's seen of it is
/// `avatar`'s, which bends as these do.
fn add_body(scene: &mut Scene, name: &str, r6: bool, parent: Option<EntityId>) -> Body {
    let mut data = RobloxData { class: "Model".into(), can_touch: true, ..Default::default() };
    data.props.insert(FIGURE.into(), true.into());
    let model = scene.add(Entity { name: name.into(), parent, roblox: Some(data), ..Default::default() });
    skeleton::build(scene, model, r6, crate::person::Look::of(name).color().extend(1.0));
    Body::find(scene, model).expect("it has every part")
}

/// The same for scripts, to put where they like.
pub fn add_model(scene: &mut Scene, name: &str, r6: bool, parent: Option<EntityId>) -> EntityId {
    add_body(scene, name, r6, parent).model
}

fn workspace(scene: &Scene) -> Option<EntityId> {
    scene.entities.iter().find(|e| e.roblox.as_ref().is_some_and(|r| r.class == "Workspace")).map(|e| e.id)
}

fn wrap_angle(a: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    (a + PI).rem_euclid(TAU) - PI
}

/// glam 0.34 (the editor's) to rapier's glam.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::RobloxData;

    /// (anchored, as a place's buildings are: unanchored parts fall, see `physics`)
    fn roblox(class: &str) -> Option<RobloxData> {
        Some(RobloxData { class: class.into(), can_collide: true, anchored: true, ..Default::default() })
    }

    /// Ground, a spawn on it, a 1-stud step, a 6-stud wall, and a wedge ramp up onto a ledge.
    fn world() -> Scene {
        let mut scene = Scene::default();
        let ws = scene.add(Entity { name: "Workspace".into(), roblox: roblox("Workspace"), ..Default::default() });
        let add = |scene: &mut Scene, name: &str, class: &str, shape: &str, at: Vec3, size: Vec3| {
            let mut e = Entity { name: name.into(), parent: Some(ws), shape: Shape::Primitive(shape.into()), roblox: roblox(class), ..Default::default() };
            e.transform.position = at;
            e.transform.scale = size;
            scene.add(e)
        };
        add(&mut scene, "Baseplate", "Part", "cube", Vec3::new(0.0, -0.5, 0.0), Vec3::new(200.0, 1.0, 200.0));
        add(&mut scene, "Spawn", "SpawnLocation", "cube", Vec3::new(0.0, 0.5, 0.0), Vec3::new(6.0, 1.0, 6.0));
        add(&mut scene, "Step", "Part", "cube", Vec3::new(0.0, 0.5, -10.0), Vec3::new(10.0, 1.0, 4.0));
        add(&mut scene, "Wall", "Part", "cube", Vec3::new(20.0, 3.0, 0.0), Vec3::new(1.0, 6.0, 20.0));
        //a wedge is tallest at +Z; turned so it's tallest at -X, against the ledge
        let ramp = add(&mut scene, "Ramp", "WedgePart", "wedge", Vec3::new(-15.0, 2.0, 0.0), Vec3::new(8.0, 4.0, 8.0));
        scene.get_mut(ramp).unwrap().transform.rotation.y = -90.0;
        add(&mut scene, "Ledge", "Part", "cube", Vec3::new(-25.0, 2.0, 0.0), Vec3::new(12.0, 4.0, 8.0));
        scene
    }

    fn run(c: &mut Character, scene: &mut Scene, controls: Controls, seconds: f32) {
        for _ in 0..(seconds * 60.0) as i32 {
            c.update(scene, controls, 1.0 / 60.0, None);
        }
    }

    fn walk(x: f32, y: f32) -> Controls {
        Controls { walk: Vec2::new(x, y), ..Default::default() }
    }

    /// Up a truss and a ladder of rungs, and off the top; not up a plain wall, nor when told not to.
    #[test]
    fn climbs_ladders() {
        let mut scene = world();
        let ws = scene.entities[0].id;
        let mut add = |name: &str, class: &str, at: Vec3, size: Vec3| {
            let mut e = Entity { name: name.into(), parent: Some(ws), shape: Shape::Primitive("cube".into()), roblox: roblox(class), ..Default::default() };
            (e.transform.position, e.transform.scale) = (at, size);
            scene.add(e)
        };
        add("Truss", "TrussPart", Vec3::new(0.0, 7.0, 30.0), Vec3::new(2.0, 14.0, 2.0));
        add("Roof", "Part", Vec3::new(0.0, 13.5, 35.0), Vec3::new(8.0, 1.0, 8.0));
        for i in 0..10 {
            add("Rung", "Part", Vec3::new(50.0, 1.0 + i as f32 * 1.4, 30.0), Vec3::new(3.0, 0.3, 0.3));
        }
        let mut c = Character::spawn(&mut scene, None);
        c.yaw = std::f32::consts::PI; //looking along +Z
        let mut climb = |scene: &mut Scene, x: f32, seconds: f32| {
            c.position = Vec3::new(x, HEIGHT / 2.0 + 0.05, 25.0);
            (c.velocity, c.fall_speed) = (Vec3::ZERO, 0.0);
            run(&mut c, scene, walk(0.0, 1.0), seconds);
            c.position
        };
        assert!(climb(&mut scene, 0.0, 1.0).y > 8.0, "up the truss");
        let top = climb(&mut scene, 0.0, 2.3);
        assert!(top.y > 15.0 && top.z > 31.0, "on the roof: {top}");
        assert!(climb(&mut scene, 50.0, 1.0).y > 8.0, "up the rungs");
        assert!(climb(&mut scene, 20.0, 1.0).y < 3.0, "nothing to climb");
        let humanoid = scene.find_by_name("Humanoid").unwrap();
        scene.get_mut(humanoid).unwrap().roblox.as_mut().unwrap().props.insert("StatesOff".into(), "Climbing".into());
        assert!(climb(&mut scene, 0.0, 1.0).y < 3.0, "told not to");
    }

    /// MeshParts and terrain are solid as their own shapes: a mesh wall stops it, and it stands
    /// on a terrain mesh's sloping ground rather than the box round it.
    #[test]
    fn collides_with_meshes_and_terrain() {
        let _one = crate::terrain::TEST_PROJECT.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("mobius-character-mesh-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        //ground sloping up 10 studs over 100 in +x (its box would be 10 studs tall everywhere)
        std::fs::write(dir.join("ground.obj"), "o terrain\nv -50 0 -50 1 0 0\nv 50 10 -50 1 0 0\nv 50 10 50 1 0 0\nv -50 0 50 1 0 0\nf 1 4 3 2\n").unwrap();
        std::fs::write(dir.join("wall.obj"), "v -0.5 -0.5 -0.5\nv 0.5 -0.5 -0.5\nv 0.5 0.5 -0.5\nv -0.5 0.5 -0.5\nv -0.5 -0.5 0.5\nv 0.5 -0.5 0.5\nv 0.5 0.5 0.5\nv -0.5 0.5 0.5\nf 1 2 3 4\nf 5 8 7 6\nf 1 5 6 2\nf 4 3 7 8\nf 1 4 8 5\nf 2 6 7 3\n").unwrap();
        crate::terrain::set_project(&dir);
        let mut scene = Scene::default();
        let ws = scene.add(Entity { name: "Workspace".into(), roblox: roblox("Workspace"), ..Default::default() });
        let mut ground = Entity { name: "Ground".into(), parent: Some(ws), shape: Shape::Model("ground.obj".into()), roblox: roblox("TerrainRegion"), ..Default::default() };
        ground.material.terrain = Some(Default::default());
        scene.add(ground);
        let mut wall = Entity { name: "Wall".into(), parent: Some(ws), shape: Shape::Model("wall.obj".into()), roblox: roblox("MeshPart"), ..Default::default() };
        wall.transform.position = Vec3::new(0.0, 5.0, -15.0);
        wall.transform.scale = Vec3::new(90.0, 30.0, 1.0);
        scene.add(wall);
        let mut spawn = Entity { name: "Spawn".into(), parent: Some(ws), shape: Shape::Primitive("cube".into()), roblox: roblox("SpawnLocation"), ..Default::default() };
        spawn.transform.position = Vec3::new(0.0, 5.5, 0.0);
        spawn.transform.scale = Vec3::new(2.0, 1.0, 2.0);
        scene.add(spawn);

        let mut c = Character::spawn(&mut scene, None);
        c.yaw = 0.0;
        //walk off the spawn sideways, down onto the slope at x = -20 (ground there is 3 up)
        run(&mut c, &mut scene, walk(-1.0, 0.0), 1.4);
        run(&mut c, &mut scene, Controls::default(), 1.0);
        let ground_y = (c.position.x + 50.0) * 0.1;
        let feet = c.position.y - HEIGHT / 2.0;
        assert!(c.grounded && (feet - ground_y).abs() < 0.4, "stands on the slope: feet {feet}, ground {ground_y}, at {}", c.position);
        //forward into the mesh wall
        run(&mut c, &mut scene, walk(0.0, 1.0), 3.0);
        assert!(c.position.z > -15.0 + 0.5, "went through the mesh wall: {}", c.position);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Trims, sills and blocks that stick out of a wall a little aren't floors: it slides off them
    /// and can't jump again from them. A proper ledge and the edge of a platform are.
    #[test]
    fn slides_off_the_parts_of_a_wall() {
        //a wall facing +Z at z = 0, with something 4 studs up that sticks out this far
        let scene_with = |out: f32, wall: bool| {
            let mut scene = Scene::default();
            let ws = scene.add(Entity { name: "Workspace".into(), roblox: roblox("Workspace"), ..Default::default() });
            let mut block = |name: &str, class: &str, at: Vec3, size: Vec3| {
                let mut e = Entity { name: name.into(), parent: Some(ws), shape: Shape::Primitive("cube".into()), roblox: roblox(class), ..Default::default() };
                (e.transform.position, e.transform.scale) = (at, size);
                scene.add(e);
            };
            block("Floor", "Part", Vec3::new(0.0, -0.5, 0.0), Vec3::new(100.0, 1.0, 100.0));
            block("Spawn", "SpawnLocation", Vec3::new(0.0, -0.4, 20.0), Vec3::new(4.0, 1.0, 4.0));
            if wall {
                block("Wall", "Part", Vec3::new(0.0, 10.0, -1.0), Vec3::new(40.0, 20.0, 2.0));
            }
            block("Trim", "Part", Vec3::new(0.0, 3.5, out / 2.0 - 1.0), Vec3::new(40.0, 1.0, out + 2.0));
            scene
        };
        let into = walk(0.0, 1.0);
        for (out, wall, from, stands) in [(0.02, true, 1.05, false), (0.2, true, 1.05, false), (0.4, true, 1.05, false), (1.5, true, 1.05, true), (0.0, false, 0.7, true)] {
            for held in [Controls::default(), into, Controls { jump: true, ..into }] {
                let mut scene = scene_with(out, wall);
                let mut c = Character::spawn(&mut scene, None);
                c.yaw = 0.0;
                c.position = Vec3::new(0.0, 4.0 + HEIGHT / 2.0 + 1.0, from);
                c.air_time = 1.0; //(it can't jump from where it starts)
                let (mut landed, mut highest) = (false, 0.0f32);
                for _ in 0..90 {
                    c.update(&mut scene, held, 1.0 / 60.0, None);
                    landed |= c.grounded && c.position.y > 5.0;
                    highest = highest.max(c.position.y);
                }
                assert_eq!(landed, stands, "{out} out, wall {wall}, {held:?}: at {}", c.position);
                if !stands {
                    //(no higher than a jump from the floor)
                    assert!(highest < 9.5, "climbed the wall: {highest}");
                    assert!(held.jump || c.grounded && c.position.y < 3.0, "got down to the floor: {}", c.position);
                }
            }
        }
    }

    /// Stairs, slopes up to 60 degrees and the gap between two steep ones hold it up anywhere.
    #[test]
    fn stands_on_stairs_and_slopes() {
        for (name, angles) in [("stairs", vec![]), ("slope", vec![30.0]), ("steep", vec![55.0]), ("ditch", vec![70.0, -70.0])] {
            for i in 0..8 {
                let mut scene = Scene::default();
                let ws = scene.add(Entity { name: "Workspace".into(), roblox: roblox("Workspace"), ..Default::default() });
                let mut block = |at: Vec3, size: Vec3, turn: f32| {
                    let mut e = Entity { parent: Some(ws), shape: Shape::Primitive("cube".into()), roblox: roblox("Part"), ..Default::default() };
                    (e.transform.position, e.transform.scale, e.transform.rotation.x) = (at, size, turn);
                    scene.add(e);
                };
                for step in (0..20).filter(|_| angles.is_empty()) {
                    block(Vec3::new(0.0, step as f32 * 0.8 - 8.0, -step as f32), Vec3::new(10.0, 0.8, 1.0), 0.0);
                }
                for &angle in &angles {
                    //(its top goes through the middle of the world)
                    let turn = Quat::from_rotation_x(f32::to_radians(angle));
                    block(turn * Vec3::NEG_Y, Vec3::new(10.0, 2.0, 40.0), angle);
                }
                let mut c = Character::spawn(&mut scene, None);
                let z = if angles.is_empty() { -10.0 } else { 0.0 } + i as f32 * 0.13;
                c.position = Vec3::new(0.0, 6.0, z);
                run(&mut c, &mut scene, Controls::default(), 1.5);
                let held = (0..30).filter(|_| {
                    c.update(&mut scene, Controls::default(), 1.0 / 60.0, None);
                    c.grounded
                }).count();
                assert!(held == 30 || name == "ditch" && held > 0, "{name} {i}: grounded {held} of 30, at {}", c.position);
            }
        }
    }

    #[test]
    fn stands_walks_jumps_and_collides() {
        let mut scene = world();
        let mut c = Character::spawn(&mut scene, None);
        c.yaw = 0.0; //looking along -Z
        run(&mut c, &mut scene, Controls::default(), 1.0);
        assert!(c.grounded, "landed on the spawn");
        let feet = c.position.y - HEIGHT / 2.0;
        assert!((feet - 1.0).abs() < 0.2, "standing on the spawn's top, feet at {feet}");

        //walk off the spawn and up the 1-stud step (Roblox walks up small steps); speed takes
        //a moment to build up
        run(&mut c, &mut scene, walk(0.0, 1.0), 0.75);
        assert!(c.position.z < -8.0 && c.position.z > -12.0, "walked forward to the step: {}", c.position);
        assert!(c.position.y - HEIGHT / 2.0 > 0.8, "on top of the step: {}", c.position);

        //back down and jump: Roblox's jump reaches about 6.4 studs
        run(&mut c, &mut scene, walk(0.0, -1.0), 0.7);
        run(&mut c, &mut scene, Controls::default(), 0.5);
        let ground = c.position.y;
        let mut top = ground;
        c.update(&mut scene, Controls { jump: true, ..Default::default() }, 1.0 / 60.0, None);
        for _ in 0..60 {
            c.update(&mut scene, Controls::default(), 1.0 / 60.0, None);
            top = top.max(c.position.y);
        }
        assert!((top - ground - 6.4).abs() < 0.8, "jumped {} studs", top - ground);
        assert!(c.grounded);

        //the wall stops it
        run(&mut c, &mut scene, walk(1.0, 0.0), 3.0);
        assert!(c.position.x < 20.0 - 0.5 - RADIUS + 0.2, "went through the wall: {}", c.position);

        //up the ramp onto the 4-stud ledge
        run(&mut c, &mut scene, walk(-1.0, 0.0), 2.9);
        assert!(c.position.x < -20.0, "got to the ledge: {}", c.position);
        assert!(c.position.y - HEIGHT / 2.0 > 3.5, "climbed the ramp: {}", c.position);

        //the wheel zooms, smoothly, all the way in to first person and no further out than allowed
        let far = c.zoom;
        c.update(&mut scene, Controls { zoom: 3.0, ..Default::default() }, 1.0 / 60.0, None);
        assert!(c.zoom < far && c.zoom > far * 0.7, "eases in: {}", c.zoom);
        run(&mut c, &mut scene, Controls { zoom: 1.0, ..Default::default() }, 1.0);
        assert!(c.first_person());
        c.zoom_limits = (5.0, 20.0);
        run(&mut c, &mut scene, Controls { zoom: -1.0, ..Default::default() }, 2.0);
        assert!((c.zoom - 20.0).abs() < 0.1, "{}", c.zoom);

        //falling off the world kills it, and it comes back on the spawn
        c.position = Vec3::new(500.0, 10.0, 500.0);
        let mut player = c.player_state();
        player.respawn_time = 1.0;
        for _ in 0..(4.0 * 60.0) as i32 {
            c.update(&mut scene, Controls::default(), 1.0 / 60.0, Some(&mut player));
        }
        assert!(player.health > 0.0, "came back to life");
        assert!(c.position.distance(Vec3::new(0.0, 1.0 + HEIGHT / 2.0, 0.0)) < 1.0, "respawned: {}", c.position);
    }
}
