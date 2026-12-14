//! Play mode's scripts. Every language sees the same small API, implemented once here:
//! read and write an object's transform/colour/active flag, find objects by name, spawn,
//! copy and destroy them, check overlaps, and read input. Each language module only turns
//! these into its own idioms.
//!
//! While scripts run, the world they act on is reached through a thread-local pointer set by
//! `World::enter`, so the language runtimes don't need to own it.

pub mod bridge;
pub mod luau;
pub mod kin;
pub mod host;
pub mod net;
pub mod rbx;
mod paths;
pub(crate) mod queries;
#[cfg(feature = "python")]
pub mod python;
pub mod rust;

use std::cell::Cell;
use std::path::{Path, PathBuf};

use glam::{Vec2, Vec3, Vec4};
#[cfg(not(mobius_server))]
use mobius_game_engine::{Engine, Key, MouseButton};

use crate::scene::{Entity, EntityId, Scene, Shape};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    Info,
    Warning,
    Error,
}

#[derive(Clone)]
pub struct Log {
    pub level: Level,
    pub text: String,
}

#[derive(Clone)]
pub struct Input {
    pub held: Vec<bool>,
    pub pressed: Vec<bool>,
    pub mouse: Vec2,
    /// The game view's size in pixels.
    pub view: Vec2,
    pub mouse_held: [bool; 3],
    pub mouse_pressed: [bool; 3],
    /// How far the mouse wheel turned this frame (up is positive).
    pub wheel: f32,
    /// A trackpad's pinch, in the wheel's steps.
    pub pinch: f32,
    /// How far the mouse moved this frame, in pixels.
    pub delta: Vec2,
    /// What was typed this frame, or pasted (Cmd or Ctrl with V).
    pub typed: String,
    pub pads: Vec<Pad>,
    /// Fingers on a touch screen (`touch`: there is one), by number.
    pub fingers: Vec<(i64, Vec2)>,
    pub touch: bool,
}

/// A gamepad: a bit for each button, and its sticks (x and y, -1 to 1, down is positive) and
/// triggers (see the engine's `Gamepad`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pad {
    pub id: i32,
    pub buttons: u32,
    pub axes: [f32; 6],
}

/// What scripts ask of the keyboard, mouse and gamepads.
#[derive(Clone, Debug, Default)]
pub struct Asked {
    /// A text box has the keyboard: the character doesn't walk by it.
    pub typing: bool,
    /// Scripts turned walking and jumping off (PlayerModule's controls).
    pub still: bool,
    /// The mouse is held still (MouseBehavior): 1 in the middle, 2 where it is.
    pub mouse_lock: u8,
    pub mouse_hidden: bool,
    /// Keys a script's action takes for itself.
    pub sunk: std::collections::HashSet<usize>,
    /// Fingers turning the camera and pinching it closer, this frame.
    pub look: Vec2,
    pub zoom: f32,
    /// For the clipboard.
    pub copy: Option<String>,
    /// Gamepads to shake: which, its large and small motors (0 to 1).
    pub rumble: Vec<(i32, f32, f32)>,
}

impl Input {
    pub fn empty() -> Self {
        Self::unused(Vec2::new(1280.0, 720.0))
    }

    /// No keys or buttons, for a game shown at this size.
    pub fn unused(view: Vec2) -> Self {
        Self { held: vec![false; 512], pressed: vec![false; 512], mouse: Vec2::ZERO, view, mouse_held: [false; 3], mouse_pressed: [false; 3], wheel: 0.0, pinch: 0.0, delta: Vec2::ZERO, typed: String::new(), pads: vec![], fingers: vec![], touch: false }
    }

    pub fn held(&self, key: usize) -> bool {
        self.held.get(key).copied().unwrap_or(false)
    }

    #[cfg(not(mobius_server))]
    /// This frame's keys and buttons; the mouse is measured from `origin` (the game view's corner).
    pub fn read(engine: &Engine, origin: Vec2, view: Vec2) -> Self {
        let held = (0..512).map(|k| engine.key_held(Key(k))).collect();
        let pressed = (0..512).map(|k| engine.key_pressed(Key(k))).collect();
        let buttons = [MouseButton::Left, MouseButton::Middle, MouseButton::Right];
        let modifier = [Key::LEFT_GUI, Key::RIGHT_GUI, Key::LEFT_CTRL, Key::RIGHT_CTRL].into_iter().any(|k| engine.key_held(k));
        Self {
            held,
            pressed,
            mouse: engine.mouse_position() - origin,
            view,
            mouse_held: buttons.map(|b| engine.mouse_held(b)),
            mouse_pressed: buttons.map(|b| engine.mouse_pressed(b)),
            wheel: engine.mouse_wheel().y,
            //(a touch screen's is worked out from its fingers: scripts/rbx/input.luau)
            pinch: if engine.fingers().is_empty() { -engine.pinch().log(crate::character::ZOOM_STEP) } else { 0.0 },
            delta: engine.mouse_delta(),
            typed: if modifier && engine.key_pressed(Key::V) { engine.clipboard_text() } else if modifier { String::new() } else { engine.typed_text().into() },
            pads: engine.gamepads().iter().map(|g| Pad { id: g.id, buttons: g.buttons, axes: g.axes }).collect(),
            fingers: engine.fingers().iter().map(|f| (f.id, f.at - origin)).collect(),
            touch: engine.touch_screen(),
        }
    }
}

/// A burst of this many particles means `Clear` instead.
pub const CLEAR_PARTICLES: u32 = u32::MAX;

/// The number of the asset some content is ("rbxassetid://123"), which its file is called.
pub fn sound_number(content: &str) -> Option<&str> {
    content.rsplit(|c: char| !c.is_ascii_digit()).find(|s| !s.is_empty())
}

/// What the player chose in the game's menu (see `menu`).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Choices {
    /// Graphics quality from 1 to 10; 0: whatever runs smoothly.
    pub quality: u32,
    /// How loud everything is, 0 to 1.
    pub volume: f32,
    /// How fast the mouse turns the camera (1: as usual), and whether up is down.
    pub sensitivity: f32,
    pub invert: bool,
    /// Shift holds the mouse still, turning the character with the camera.
    pub shift_lock: bool,
    pub fullscreen: bool,
    pub show_fps: bool,
}

impl Default for Choices {
    fn default() -> Self {
        Self { quality: 0, volume: 1.0, sensitivity: 1.0, invert: false, shift_lock: false, fullscreen: false, show_fps: false }
    }
}

/// The running game: a copy of the scene that scripts change, plus this frame's input.
pub struct World {
    pub scene: Scene,
    /// Where its parts are, when last asked (see `queries::bounds`).
    pub around: std::cell::RefCell<Option<std::rc::Rc<queries::Bounds>>>,
    /// The GUIs that may show.
    guis: kin::Kind,
    /// The instances of each class asked about so far.
    classes: std::collections::HashMap<String, kin::Kind>,
    kin: std::cell::RefCell<kin::Kin>,
    pub input: Input,
    pub time: f32,
    pub logs: Vec<Log>,
    pub project: PathBuf,
    /// The file `save` (and Roblox's data stores) keep values in.
    pub saves: PathBuf,
    /// Which server of the game this is, or this client's on.
    pub here: net::Here,
    /// What scripts (on a client, the server's) set Lighting's properties to.
    pub lit: net::Lit,
    /// Players scripts sent somewhere else in the game, and where.
    pub going: Vec<(EntityId, net::Destination)>,
    /// This machine's player was sent somewhere else.
    pub goes: Option<net::Destination>,
    /// The players of an imported Roblox place and their characters: what each Humanoid says,
    /// shared by the character controller and Roblox scripts. In a client's world (or the one
    /// world of a game played alone) one of them is `mine`; a server has everyone's.
    pub players: Vec<PlayerState>,
    /// Parts that scripts moved, resized, made or destroyed this frame, so collisions can follow.
    pub changed: Vec<EntityId>,
    /// A Roblox place's GUIs this frame, laid out by its scripts runtime, to draw.
    pub gui: Vec<crate::gui_cmds::Cmd>,
    /// Where the game was last seen from (for BillboardGuis).
    pub camera: crate::gui_cmds::CameraInfo,
    /// The mouse is over a scrolling list: the wheel scrolls that, not the game's camera.
    pub gui_mouse: bool,
    /// What scripts asked of sounds this frame.
    pub sounds: Vec<SoundCmd>,
    /// How long the project's sounds are, in seconds, by their file's name (see `sound_number`).
    pub sound_lengths: std::collections::HashMap<String, f32>,
    /// Sound objects that finished playing since scripts last looked.
    pub sounds_ended: Vec<EntityId>,
    /// ParticleEmitter:Emit calls this frame: emitter, how many.
    pub particle_bursts: Vec<(EntityId, u32)>,
    /// Emitter properties scripts set (Enabled, Rate...).
    pub particle_changes: Vec<EntityId>,
    /// Remote calls between the game's server and client scripts (see `net`).
    pub net: net::Network,
    /// Entities the server changed in this (client's) world since its scripts last ran: what
    /// they read of them before is out of date, and they hear about it (see `host`).
    pub replicated: Vec<host::Replicated>,
    /// The attributes this world's own scripts set: a client keeps the ones its server has no
    /// word on, whatever else the server changes about the same object.
    pub own_attributes: std::collections::HashMap<EntityId, std::collections::HashSet<String>>,
    /// Loose parts (see `physics`): the assemblies (by root part) this machine simulates; None:
    /// all of them (playing alone). A client is told by its server.
    pub physics_owned: Option<std::collections::HashSet<EntityId>>,
    /// The parts of those, and the ones its physics moved this frame (to send).
    pub physics_parts: std::collections::HashSet<EntityId>,
    pub physics_moved: Vec<EntityId>,
    /// How each loose part's assembly is moving (linear, angular), as physics last saw it.
    pub velocities: std::collections::HashMap<EntityId, (glam::Vec3, glam::Vec3)>,
    /// What scripts asked of loose parts' motion this frame (see `Push`).
    pub pushes: Vec<(EntityId, Push)>,
    /// Who simulates each loose part (on a server), by Player; and who scripts said should.
    pub owners: std::collections::HashMap<EntityId, EntityId>,
    pub owners_set: std::collections::HashMap<EntityId, EntityId>,
    pub asked: Asked,
    /// Players this one doesn't want to hear from in the chat, by name.
    pub muted: std::collections::HashSet<String>,
    pub animations: crate::animation::Animations,
    /// The characters that aren't players' (a server's, or a game's played alone).
    pub walkers: crate::walkers::Walkers,
    /// Players scripts sent away, and why (None: this machine's).
    pub kicked: Vec<(Option<EntityId>, String)>,
    /// This machine's player was sent away, or lost the server: why.
    pub ended: Option<String>,
    /// Scripts place the camera (CameraType Scriptable): the character's camera leaves it be.
    pub camera_scripted: bool,
    /// What the camera follows instead of this machine's character (CameraSubject).
    pub camera_subject: Option<EntityId>,
    pub choices: Choices,
    /// The terrain's voxels, once there's a use for them (see `ground`).
    pub ground: Option<crate::ground::Voxels>,
    /// What this machine's player chose to look like.
    pub look: Option<crate::person::Look>,
    /// What the game sells, and who owns what.
    pub shop: crate::shop::Shop,
}

/// A script setting how a part moves (AssemblyLinearVelocity = ..., ApplyImpulse...).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Push {
    Velocity(glam::Vec3),
    Spin(glam::Vec3),
    Impulse(glam::Vec3),
    AngularImpulse(glam::Vec3),
}

/// Playing, stopping or changing a Sound object.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum SoundCmd {
    /// `rolloff`: how far it's heard at full volume and at all, for one in a part.
    Play { entity: EntityId, content: String, volume: f32, speed: f32, looped: bool, from: f32, rolloff: (f32, f32) },
    Stop(EntityId),
    Set { entity: EntityId, volume: f32, speed: f32 },
    /// A sound file of the project, played once from start to end (scripts' `play_sound`).
    PlayFile { path: String, volume: f32 },
}

/// A Roblox character's state.
#[derive(Clone, Debug)]
pub struct PlayerState {
    /// What they're called (the Player object's name) and their number (Player.UserId).
    pub name: String,
    pub user_id: u64,
    /// Played on this machine (by its character controller), not somewhere else.
    pub mine: bool,
    /// Left the game: scripts hear PlayerRemoving (with the player still there), then they go.
    pub leaving: bool,
    /// The character Model, its Humanoid, HumanoidRootPart and the Player object.
    pub model: EntityId,
    pub humanoid: EntityId,
    pub root_part: EntityId,
    pub player: Option<EntityId>,
    /// The middle of the character (where the HumanoidRootPart is).
    pub position: Vec3,
    /// On a server, where it's been since the server's last frame (its client plays more frames
    /// than the server does): touches are felt all along it. Empty: only `position`.
    pub path: Vec<Vec3>,
    pub health: f32,
    pub max_health: f32,
    pub walk_speed: f32,
    pub jump_power: f32,
    /// Seconds from dying to coming back (Players.RespawnTime).
    pub respawn_time: f32,
    /// Counting down to respawning, while dead.
    pub respawn_in: Option<f32>,
    /// A script moved the character: put it here.
    pub teleport: Option<Vec3>,
    /// A script chose where it comes back (a SpawnLocation's top).
    pub spawn: Option<Vec3>,
    /// What happened this frame, for scripts: died, spawned.
    pub events: Vec<PlayerEvent>,
    /// Holding a Tool (its right arm is held out).
    pub holding: bool,
    /// Sitting in this Seat or VehicleSeat (the server decides; the character controller holds
    /// the character there until it jumps out).
    pub seat: Option<EntityId>,
    /// The seat scripts last heard about (Seated, Occupant changed).
    pub seat_told: Option<EntityId>,
    pub motion: Motion,
}

/// How the character on this machine moves, as its Humanoid shows it to scripts, and what scripts
/// ask of it for the next frame (a game with its own character controls asks every frame).
#[derive(Clone, Debug, Default)]
pub struct Motion {
    /// Where it's walking: a direction, at most 1 long.
    pub direction: glam::Vec3,
    pub jumping: bool,
    pub velocity: glam::Vec3,
    pub airborne: bool,
    /// Its HumanoidStateType ("" when nothing moves it here).
    pub state: &'static str,
    /// The part it stands on.
    pub floor: Option<EntityId>,
    /// Humanoid:Move, instead of where the keys say.
    pub walk: Option<glam::Vec3>,
    /// Humanoid.Jump set, instead of the jump key.
    pub jump: Option<bool>,
    /// Humanoid:ChangeState(Jumping): jumps wherever it is.
    pub leap: bool,
    pub pushes: Vec<Push>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PlayerEvent {
    Died,
    Spawned,
    /// Jumped out of its seat.
    Stood,
}

impl PlayerState {
    pub fn new(model: EntityId, humanoid: EntityId, root_part: EntityId, position: Vec3) -> Self {
        Self {
            name: "Player1".into(),
            user_id: 1,
            mine: true,
            leaving: false,
            model,
            humanoid,
            root_part,
            player: None,
            position,
            path: Vec::new(),
            health: 100.0,
            max_health: 100.0,
            walk_speed: 16.0,
            holding: false,
            seat: None,
            seat_told: None,
            motion: Motion::default(),
            jump_power: 50.0,
            respawn_time: 5.0,
            respawn_in: None,
            teleport: None,
            spawn: None,
            events: Vec::new(),
        }
    }

    pub fn dead(&self) -> bool {
        self.respawn_in.is_some() || self.health <= 0.0
    }
}

thread_local! {
    static WORLD: Cell<*mut World> = const { Cell::new(std::ptr::null_mut()) };
}

impl World {
    /// What's in what, as it is now.
    pub fn kin(&self) -> std::cell::Ref<'_, kin::Kin> {
        self.kin.borrow_mut().follow(&self.scene);
        self.kin.borrow()
    }

    /// An entity and everything in it.
    pub fn family(&self, id: EntityId) -> Vec<EntityId> {
        let kin = self.kin();
        let mut all = vec![id];
        let mut next = 0;
        while let Some(&id) = all.get(next) {
            all.extend(kin.children(Some(id)));
            next += 1;
        }
        all
    }

    /// A game starting in `scene`, from the project at `project`.
    pub fn new(scene: Scene, project: PathBuf) -> Self {
        World {
            scene,
            around: Default::default(),
            kin: Default::default(),
            guis: Default::default(),
            classes: Default::default(),
            input: Input::empty(),
            time: 0.0,
            logs: Vec::new(),
            saves: save_file(&project),
            here: if cfg!(feature = "editor") { net::Here { groups: crate::project::ProjectSettings::load(&project).groups, maker: "*".into(), ..Default::default() } } else { Default::default() },
            lit: Default::default(),
            going: Vec::new(),
            goes: None,
            shop: crate::shop::Shop::of(&project),
            project,
            players: Vec::new(),
            changed: Vec::new(),
            gui: Vec::new(),
            camera: Default::default(),
            gui_mouse: false,
            sounds: Vec::new(),
            sounds_ended: Vec::new(),
            particle_bursts: Vec::new(),
            particle_changes: Vec::new(),
            net: Default::default(),
            own_attributes: Default::default(),
            replicated: Vec::new(),
            physics_owned: None,
            physics_parts: Default::default(),
            physics_moved: Vec::new(),
            velocities: Default::default(),
            pushes: Vec::new(),
            owners: Default::default(),
            owners_set: Default::default(),
            asked: Default::default(),
            muted: Default::default(),
            animations: Default::default(),
            walkers: Default::default(),
            kicked: Vec::new(),
            ended: None,
            camera_scripted: false,
            camera_subject: None,
            choices: Choices::default(),
            ground: None,
            look: None,
            sound_lengths: Default::default(),
        }
    }

    /// Brings `camera` up to date with the scene's camera, which physics and scripts may have
    /// moved since the frame began (labels in the world are placed by it).
    /// The place's terrain, loaded the first time it's wanted.
    pub fn ground(&mut self) -> &mut crate::ground::Voxels {
        self.ground.get_or_insert_with(|| crate::ground::Voxels::of(&self.scene, &self.project))
    }

    /// Loads the terrain if there's water in it, and shows what scripts changed. Once a frame.
    pub fn tend_ground(&mut self) {
        if self.ground.is_none() {
            let saved = self.time < 1.0 && self.scene.settings.voxels.is_some();
            if !saved || !self.scene.entities.iter().any(|e| crate::constraints::class(e) == "TerrainWater") {
                return;
            }
            self.ground();
        }
        if let Some(ground) = &mut self.ground {
            ground.update(&mut self.scene, &mut self.changed);
        }
    }

    pub fn refresh_camera(&mut self) {
        let Some(e) = self.scene.entities.iter().find(|e| e.camera.is_some() && self.scene.active_in_hierarchy(e.id)) else { return };
        let Some(settings) = e.camera.as_ref().filter(|c| !c.orthographic) else { return };
        let world = self.scene.world_matrix(e.id);
        let c = &mut self.camera;
        let look = |c: &crate::gui_cmds::CameraInfo| glam::camera::rh::view::look_at_mat4(c.position, c.position + c.forward, c.up);
        let (fov, before) = (settings.fov, look(c));
        let zoom = (c.fov.to_radians() / 2.0).tan() / (fov.to_radians() / 2.0).tan();
        //(the lens is the engine's: kept, but for how wide it sees)
        let lens = glam::Mat4::from_scale(Vec3::new(zoom, zoom, 1.0)) * c.view_proj * before.inverse();
        c.position = world.w_axis.truncate();
        c.forward = world.transform_vector3(Vec3::NEG_Z).normalize_or(Vec3::NEG_Z);
        c.up = world.transform_vector3(Vec3::Y).normalize_or(Vec3::Y);
        c.fov = fov;
        c.view_proj = lens * look(c);
    }

    /// This machine's player (None on a server).
    pub fn me(&self) -> Option<&PlayerState> {
        self.players.iter().find(|p| p.mine)
    }

    pub fn me_mut(&mut self) -> Option<&mut PlayerState> {
        self.players.iter_mut().find(|p| p.mine)
    }

    /// The player whose Player object, character, Humanoid or root part this is.
    pub fn player_of(&mut self, id: EntityId) -> Option<&mut PlayerState> {
        self.players.iter_mut().find(|p| p.player == Some(id) || p.model == id || p.humanoid == id || p.root_part == id)
    }

    /// What scripts ask of how a Humanoid, its model or its root part goes: a player's or an NPC's.
    pub fn motion_of(&mut self, id: EntityId) -> Option<&mut Motion> {
        if self.walkers.of(id).is_some() {
            return self.walkers.of(id).map(|w| &mut w.motion);
        }
        self.player_of(id).map(|p| &mut p.motion)
    }

    /// Makes this world the one script calls act on while `f` runs.
    pub fn enter<R>(&mut self, f: impl FnOnce() -> R) -> R {
        let previous = WORLD.with(|w| w.replace(self));
        let result = f();
        WORLD.with(|w| w.set(previous));
        result
    }
}

/// Runs `f` on the current world. Script calls outside play mode get None.
pub fn with_world<R>(f: impl FnOnce(&mut World) -> R) -> Option<R> {
    let ptr = WORLD.with(Cell::get);
    // Safety: the pointer is only set inside `World::enter`, which holds `&mut World` for as long
    // as it stays set, and the scripts it calls run on this thread.
    unsafe { ptr.as_mut() }.map(f)
}

pub fn log(level: Level, text: impl Into<String>) {
    let text = text.into();
    if with_world(|w| w.logs.push(Log { level, text: text.clone() })).is_none() {
        eprintln!("{text}");
    }
}

// ---- the API every language shares ----

#[derive(Clone, Copy)]
pub enum Field {
    Position,
    Rotation,
    Scale,
    Color,
    Active,
}

impl Field {
    pub fn from_index(i: u32) -> Option<Field> {
        Some(match i {
            0 => Field::Position,
            1 => Field::Rotation,
            2 => Field::Scale,
            3 => Field::Color,
            4 => Field::Active,
            _ => return None,
        })
    }
}

/// Reads a field into up to 4 numbers. None if the object is gone.
pub fn get(id: EntityId, field: Field) -> Option<Vec4> {
    with_world(|w| {
        let e = w.scene.get(id)?;
        Some(match field {
            Field::Position => e.transform.position.extend(0.0),
            Field::Rotation => e.transform.rotation.extend(0.0),
            Field::Scale => e.transform.scale.extend(0.0),
            Field::Color => e.color,
            Field::Active => Vec4::splat(if e.active { 1.0 } else { 0.0 }),
        })
    })
    .flatten()
}

pub fn set(id: EntityId, field: Field, v: Vec4) -> bool {
    with_world(|w| {
        let Some(e) = w.scene.get_mut(id) else { return false };
        match field {
            Field::Position => e.transform.position = v.truncate(),
            Field::Rotation => e.transform.rotation = v.truncate(),
            Field::Scale => e.transform.scale = v.truncate(),
            Field::Color => e.color = v,
            Field::Active => e.active = v.x != 0.0,
        }
        true
    })
    .unwrap_or(false)
}

pub fn name(id: EntityId) -> Option<String> {
    with_world(|w| w.scene.get(id).map(|e| e.name.clone())).flatten()
}

pub fn set_name(id: EntityId, name: &str) {
    with_world(|w| {
        if let Some(e) = w.scene.get_mut(id) {
            e.name = name.to_string();
        }
    });
}

pub fn exists(id: EntityId) -> bool {
    with_world(|w| w.scene.get(id).is_some()).unwrap_or(false)
}

pub fn find(name: &str) -> Option<EntityId> {
    with_world(|w| w.scene.find_by_name(name)).flatten()
}

/// A new object with a built-in shape ("cube", "sphere", "quad"...), or an empty one for "".
pub fn spawn(shape: &str) -> Result<EntityId, String> {
    let shape = if shape.is_empty() {
        Shape::None
    } else if crate::shapes::known(shape) {
        Shape::Primitive(shape.to_lowercase())
    } else {
        return Err(format!("Unknown shape {shape:?}"));
    };
    with_world(|w| {
        let unlit = w.scene.settings.mode == crate::scene::Mode::TwoD;
        let mut e = Entity { name: crate::scene::capitalise(shape_name(&shape)), shape, ..Default::default() };
        if unlit {
            e.material.shading = crate::scene::Shading::Unlit;
        }
        w.scene.add(e)
    })
    .ok_or_else(|| "Not playing".into())
}

fn shape_name(shape: &Shape) -> &str {
    match shape {
        Shape::Primitive(p) => p,
        _ => "object",
    }
}

/// A copy of an object and everything under it (its script runs too, like a prefab).
pub fn instantiate(id: EntityId) -> Option<EntityId> {
    with_world(|w| {
        let copy = w.scene.duplicate(id)?;
        let name = w.scene.get(id)?.name.clone();
        w.scene.get_mut(copy)?.name = name;
        Some(copy)
    })
    .flatten()
}

pub fn destroy(id: EntityId) {
    with_world(|w| w.scene.remove(id));
}

/// Whether two objects' boxes overlap, using their world position and scale
/// (a unit cube/quad scaled by the object, which matches the built-in shapes).
pub fn overlaps(a: EntityId, b: EntityId) -> bool {
    with_world(|w| {
        let bounds = |id| {
            let m = w.scene.world_matrix(id);
            let (scale, _, position) = m.to_scale_rotation_translation();
            let half = scale.abs() / 2.0;
            (position - half, position + half)
        };
        if w.scene.get(a).is_none() || w.scene.get(b).is_none() {
            return false;
        }
        let ((amin, amax), (bmin, bmax)) = (bounds(a), bounds(b));
        let two_d = w.scene.settings.mode == crate::scene::Mode::TwoD;
        let axes = if two_d { 2 } else { 3 };
        (0..axes).all(|i| amin[i] <= bmax[i] && bmin[i] <= amax[i])
    })
    .unwrap_or(false)
}

pub fn key(name: &str, pressed: bool) -> Result<bool, String> {
    let key = crate::names::key(name)?;
    Ok(with_world(|w| {
        let list = if pressed { &w.input.pressed } else { &w.input.held };
        list.get(key.0 as usize).copied().unwrap_or(false)
    })
    .unwrap_or(false))
}

pub fn mouse_button(name: &str) -> Result<usize, String> {
    match name.to_lowercase().as_str() {
        "left" => Ok(0),
        "middle" => Ok(1),
        "right" => Ok(2),
        _ => Err(format!("Unknown mouse button {name:?}, use \"left\", \"middle\" or \"right\"")),
    }
}

pub fn mouse(button: usize, pressed: bool) -> bool {
    with_world(|w| if pressed { w.input.mouse_pressed[button] } else { w.input.mouse_held[button] }).unwrap_or(false)
}

pub fn mouse_position() -> Vec2 {
    with_world(|w| w.input.mouse).unwrap_or(Vec2::ZERO)
}

/// The point of the game world under the mouse, on the z = 0 plane (where a 2D game is).
pub fn mouse_world() -> Vec3 {
    with_world(|w| {
        //the mouse is in window points, the view's size too
        w.camera.on_ground_plane(w.input.mouse * (w.camera.view / w.input.view.max(Vec2::ONE)))
    })
    .flatten()
    .unwrap_or(Vec3::ZERO)
}

pub fn time() -> f32 {
    with_world(|w| w.time).unwrap_or(0.0)
}

/// Plays a sound file from the project ("sounds/jump.wav"), 0-1 volume. Many can play at once.
pub fn play_sound(path: &str, volume: f32) {
    with_world(|w| w.sounds.push(SoundCmd::PlayFile { path: path.to_string(), volume: volume.max(0.0) }));
}

/// Where a game's saved values live: `~/.mobius/saves/<project name>.json`, outside the project
/// so an exported game (and its read-only app bundle) keeps them too.
fn save_file(project: &Path) -> PathBuf {
    if cfg!(test) {
        return project.join("saves.json");
    }
    let name = std::fs::read_to_string(project.join("project.json")).ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.get("name")?.as_str().map(String::from))
        .or_else(|| project.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "game".into());
    let name: String = name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' || c == ' ' { c } else { '_' }).collect();
    crate::project::mobius_folder().join("saves").join(format!("{name}.json"))
}

fn read_saves(file: &Path) -> serde_json::Map<String, serde_json::Value> {
    std::fs::read_to_string(file).ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| match v {
            serde_json::Value::Object(m) => Some(m),
            _ => None,
        })
        .unwrap_or_default()
}

/// Keeps a value (a number, text or true/false; null forgets it) between runs of the game.
pub fn save(key: &str, value: serde_json::Value) -> Result<(), String> {
    let file = with_world(|w| w.saves.clone()).ok_or("Not playing")?;
    let mut saves = read_saves(&file);
    if value.is_null() {
        saves.remove(key);
    } else {
        saves.insert(key.to_string(), value);
    }
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("Couldn't save {key}: {e}"))?;
    }
    let text = serde_json::to_string_pretty(&serde_json::Value::Object(saves)).map_err(|e| e.to_string())?;
    //(written beside it first: closing the game halfway can't leave half a file)
    let fresh = file.with_extension("tmp");
    std::fs::write(&fresh, text).and_then(|_| std::fs::rename(&fresh, &file)).map_err(|e| format!("Couldn't save {key}: {e}"))
}

/// A value kept with `save`, or None if there isn't one.
pub fn load(key: &str) -> Option<serde_json::Value> {
    let file = with_world(|w| w.saves.clone())?;
    read_saves(&file).remove(key)
}

// ---- running scripts ----

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Language {
    Python,
    Luau,
    Rust,
}

impl Language {
    pub fn of(path: &str) -> Option<Language> {
        match Path::new(path).extension()?.to_str()? {
            "py" => Some(Language::Python),
            "luau" | "lua" => Some(Language::Luau),
            "rs" => Some(Language::Rust),
            _ => None,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Language::Python => "py",
            Language::Luau => "luau",
            Language::Rust => "rs",
        }
    }

    pub fn named(name: &str) -> Option<Language> {
        [Language::Python, Language::Luau, Language::Rust].into_iter().find(|l| format!("{l:?}") == name)
    }

    /// A new script to put on an object.
    pub fn template(self) -> &'static str {
        match self {
            Language::Python => include_str!("templates/script.py"),
            Language::Luau => include_str!("templates/script.luau"),
            Language::Rust => include_str!("templates/script.rs"),
        }
    }

    /// A new Script or LocalScript of a Roblox place.
    pub fn roblox_template(self) -> &'static str {
        match self {
            Language::Python => include_str!("templates/roblox.py"),
            Language::Luau => include_str!("templates/roblox.luau"),
            Language::Rust => include_str!("templates/roblox.rs"),
        }
    }
}

/// A script attached to one object.
struct Instance {
    entity: EntityId,
    language: Language,
    /// Index into that language's own list of loaded scripts.
    handle: usize,
    started: bool,
    failed: bool,
}

/// The script of an object that isn't Roblox Luau: one given to it, or the code of a Script or
/// LocalScript object when that's Python or Rust.
pub fn script_of(e: &Entity) -> Option<&str> {
    let source = || {
        let r = e.roblox.as_ref().filter(|r| matches!(r.class.as_str(), "Script" | "LocalScript"))?;
        r.source.as_deref().filter(|s| matches!(Language::of(s), Some(Language::Python | Language::Rust)))
    };
    e.script.as_deref().or_else(source)
}

/// All the scripts of one play session.
#[derive(Default)]
pub struct Scripts {
    instances: Vec<Instance>,
    /// All the entities with a script these run.
    scripted: kin::Kind,
    /// The Luau state every script shares, with Roblox's API in it; made once something needs it.
    #[cfg(feature = "roblox")]
    roblox: Option<rbx::Runtime>,
    #[cfg(feature = "roblox")]
    roblox_failed: bool,
    #[cfg(feature = "roblox")]
    luau: Option<luau::Luau>,
    #[cfg(feature = "python")]
    python: Option<python::PyScripts>,
    rust: Option<rust::RustScripts>,
    /// The side of a Roblox place these scripts run (None: both, in one world).
    side: Option<net::Side>,
}

impl Scripts {
    /// Only one side of a Roblox place's scripts (see `host`).
    pub fn for_side(side: net::Side) -> Self {
        Self { side: Some(side), ..Self::default() }
    }

    /// Rust scripts must be compiled first; see `rust::build`.
    pub fn with_rust(mut self, rust: Option<rust::RustScripts>) -> Self {
        self.rust = rust;
        self
    }

    /// Loads scripts for objects that don't have one running yet (new ones from instantiate
    /// too), then calls their start and update.
    pub fn update(&mut self, world: &mut World, dt: f32) {
        self.before_physics(world, dt);
        self.after_physics(world, dt);
    }

    /// The second half of a frame, once physics has moved things (a Roblox place's Heartbeat,
    /// RenderStepped and GUIs; other scripts do everything in the first).
    pub fn after_physics(&mut self, world: &mut World, dt: f32) {
        #[cfg(feature = "roblox")]
        if let Some(runtime) = &mut self.roblox {
            world.enter(|| runtime.after_physics(dt));
        }
    }

    /// The game is closing (see `rbx::Runtime::close`).
    pub fn close(&mut self, world: &mut World) {
        #[cfg(feature = "roblox")]
        if let Some(runtime) = &mut self.roblox {
            world.enter(|| runtime.close());
        }
    }

    /// The first half: all of `update` that comes before physics.
    #[cfg(not(feature = "roblox"))]
    pub fn before_physics(&mut self, world: &mut World, dt: f32) {
        world.enter(|| {
            self.attach_new(None);
            self.run(dt);
        });
    }

    /// The first half: all of `update` that comes before physics.
    #[cfg(feature = "roblox")]
    pub fn before_physics(&mut self, world: &mut World, dt: f32) {
        world.enter(|| {
            let needed = || with_world(|w| rbx::wanted(&w.scene) || w.scene.entities.iter().any(|e| script_of(e).is_some()));
            if self.roblox.is_none() && !self.roblox_failed && needed() == Some(true) {
                match rbx::Runtime::new(self.side) {
                    Ok(runtime) => self.roblox = Some(runtime),
                    Err(e) => {
                        log(Level::Error, format!("Scripts couldn't start: {e}"));
                        self.roblox_failed = true;
                    }
                }
            }
            let Some(mut runtime) = self.roblox.take() else { return };
            runtime.before_physics(dt, |lua| {
                self.attach_new(Some(lua));
                self.run(dt);
            });
            self.roblox = Some(runtime);
        });
    }

    /// Calls every script's update, after its start the first time.
    fn run(&mut self, dt: f32) {
        for i in 0..self.instances.len() {
            let inst = &self.instances[i];
            let (entity, language, handle, started) = (inst.entity, inst.language, inst.handle, inst.started);
            //(a Script object runs in places that aren't drawn, such as ServerScriptService)
            let runs = |w: &mut World| w.scene.get(entity).is_some_and(|e| e.script.is_none()) || w.scene.active_in_hierarchy(entity);
            if inst.failed || !with_world(runs).unwrap_or(false) {
                continue;
            }
            self.instances[i].started = true;
            let start = if started { Ok(()) } else { self.call(language, handle, entity, None) };
            if let Err(e) = start.and_then(|_| self.call(language, handle, entity, Some(dt))) {
                log(Level::Error, e);
                self.instances[i].failed = true;
            }
        }
        self.instances.retain(|i| exists(i.entity));
    }

    fn attach_new(&mut self, lua: Option<&mlua::Lua>) {
        let side = self.side;
        let wanted: Vec<(EntityId, String, PathBuf)> = with_world(|w| {
            self.scripted.follow(&w.scene, |e| script_of(e).is_some()).iter()
                .filter_map(|&id| w.scene.get(id).and_then(|e| Some((e, script_of(e)?))))
                .filter(|(e, _)| !self.instances.iter().any(|i| i.entity == e.id))
                //an object's own script runs where its player is (so it can read the keyboard)
                .filter(|(e, _)| if e.script.is_some() { side != Some(net::Side::Server) } else { rbx::wants_script(w, e, side) })
                .map(|(e, script)| (e.id, script.to_string(), w.project.clone()))
                .collect()
        })
        .unwrap_or_default();
        for (entity, script, project) in wanted {
            let path = project.join(&script);
            let language = Language::of(&script);
            let loaded = match language {
                None => Err(format!("{script}: scripts must end in .py, .luau or .rs")),
                #[cfg(feature = "roblox")]
                Some(Language::Luau) if lua.is_some() => self.luau.get_or_insert_with(|| luau::Luau::new(lua.unwrap())).load(&path),
                Some(Language::Luau) => Err(format!("{script}: this build of Mobius has no Luau")),
                #[cfg(feature = "python")]
                Some(Language::Python) => {
                    if self.python.is_none() {
                        self.python = python::PyScripts::new().inspect_err(|e| log(Level::Error, e)).ok();
                    }
                    self.python.as_mut().map_or(Err("Python couldn't start".into()), |py| py.load(&path))
                }
                #[cfg(not(feature = "python"))]
                Some(Language::Python) => Err(format!("{script}: this build of Mobius has no Python")),
                Some(Language::Rust) => match &mut self.rust {
                    Some(rust) => rust.load(&script),
                    None => Err(format!("{script}: the Rust scripts weren't compiled")),
                },
            };
            let language = language.unwrap_or(Language::Luau);
            match loaded {
                Ok(handle) => self.instances.push(Instance { entity, language, handle, started: false, failed: false }),
                Err(e) => {
                    log(Level::Error, e);
                    self.instances.push(Instance { entity, language, handle: 0, started: true, failed: true });
                }
            }
        }
    }

    /// `dt` None calls start, Some calls update.
    fn call(&mut self, language: Language, handle: usize, entity: EntityId, dt: Option<f32>) -> Result<(), String> {
        match language {
            #[cfg(feature = "roblox")]
            Language::Luau => self.luau.as_mut().map_or(Ok(()), |luau| luau.call(handle, entity, dt)),
            #[cfg(feature = "python")]
            Language::Python => self.python.as_mut().map_or(Ok(()), |py| py.call(handle, entity, dt)),
            Language::Rust => self.rust.as_mut().map_or(Ok(()), |r| r.call(handle, entity, dt)),
            #[allow(unreachable_patterns)]
            _ => Ok(()), //(a language this build doesn't have)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An exported game whose scripts are all Rust has no Luau in it, and plays the same.
    #[test]
    #[cfg(not(feature = "roblox"))]
    fn rust_scripts_run_without_luau() {
        let project = std::env::temp_dir().join(format!("mobius-rust-test-{}", std::process::id()));
        let code = "use crate::mobius::*;\npub fn update(ctx: &mut Ctx) {\n    let me = ctx.me();\n    let mut p = ctx.position(me);\n    p.x += ctx.dt();\n    ctx.set_position(me, p);\n}\n";
        crate::project::write_file(&project.join("move.rs"), code).unwrap();
        let mut scene = Scene::default();
        let id = scene.add(Entity { script: Some("move.rs".into()), ..Default::default() });
        let used = rust::used(&scene);
        let library = rust::build(&project, used.clone()).recv().unwrap().unwrap();
        let mut scripts = Scripts::default().with_rust(Some(rust::RustScripts::open(&library, &used).unwrap()));
        let mut world = World::new(scene, project.clone());
        for _ in 0..4 {
            scripts.update(&mut world, 0.25);
        }
        std::fs::remove_dir_all(&project).unwrap();
        assert!(world.logs.is_empty(), "{:?}", world.logs.iter().map(|l| &l.text).collect::<Vec<_>>());
        assert_eq!(world.scene.get(id).unwrap().transform.position, Vec3::X);
    }

    /// Scripts in a scene that isn't a Roblox place: Luau and Python move their own object, keep
    /// values, and have Roblox's API too. `wrath` is `mobius` by its old name.
    #[cfg(all(feature = "roblox", feature = "python"))]
    #[test]
    fn plain_scripts_run_in_any_scene() {
        let project = std::env::temp_dir().join(format!("mobius-plain-test-{}", std::process::id()));
        std::fs::create_dir_all(&project).unwrap();
        let mut scene = Scene::default();
        let mut add = |name: &str, file: &str, code: &str| {
            std::fs::write(project.join(file), code).unwrap();
            scene.add(Entity { name: name.into(), shape: Shape::Primitive("cube".into()), script: Some(file.into()), ..Default::default() })
        };
        let luau = add("A", "a.luau", r#"
            local script = {}
            function script.start(obj)
                mobius.save("best", { 3, 4 })
                print("luau", obj.name, wrath.load("best")[2], mobius.load("none", 7), mobius.instance(obj).ClassName)
                game:GetService("RunService").Heartbeat:Once(function() mobius.instance(obj).Transparency = 0.25 end)
            end
            function script.update(obj, dt) obj.position += vector.create(dt, 0, 0) end
            return script
        "#);
        let python = add("B", "b.py", concat!(
            "import mobius, wrath\ndef start(obj):\n    mobius.save('name', 'Ana')\n    print('python', obj.name, wrath.load('name'), mobius.load('none', 7))\n",
            "def update(obj, dt):\n    x, y, z = obj.position\n    obj.position = (x, y + dt, z)\n",
        ));
        let mut world = World::new(scene, project.clone());
        let mut scripts = Scripts::default();
        for _ in 0..4 {
            scripts.update(&mut world, 0.25);
        }
        std::fs::remove_dir_all(&project).unwrap();
        let said: Vec<&str> = world.logs.iter().map(|l| l.text.trim()).collect();
        assert!(said.contains(&"luau A 4 7 Part"), "{said:?}");
        let at = |id| world.scene.get(id).unwrap().transform.position;
        assert_eq!(at(luau), Vec3::X);
        assert_eq!(world.scene.get(luau).unwrap().color.w, 0.75);
        if cfg!(feature = "python") {
            assert!(said.contains(&"python B Ana 7"), "{said:?}");
            assert_eq!(at(python), Vec3::Y);
        }
    }
}
