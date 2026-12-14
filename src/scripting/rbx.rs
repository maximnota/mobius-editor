//! Roblox scripts in imported places: Script, LocalScript and ModuleScript code runs as it is,
//! against Roblox's API (game, workspace, Instance, Vector3, CFrame, Touched, task.wait...).
//!
//! Most of the API is Luau, in `rbx_prelude.luau`. This side gives it a few plain functions
//! (`__native`) over the running scene, finds the scripts to start, and each frame tells it the
//! time, the touches and the input. Every Roblox object is an entity in the scene; the API's
//! `game` is the scene itself, its services are the top-level entities.
//!
//! One Luau state runs both sides of the game, but they're kept apart the way a network would:
//! every thread knows whether it's the server's or the client's (RunService:IsServer, and
//! LocalPlayer, answer by it), each side gets its own copy of every ModuleScript, and
//! RemoteEvents and RemoteFunctions carry plain data through `net::Network`, arriving the next
//! frame. What's still shared is the scene: both sides see one world (replication is next).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use glam::{IVec2, Mat3, Mat4, Quat, Vec2, Vec3, Vec4};
use mlua::{Function, Lua, MultiValue, Table, Value, Variadic};

use super::kin::Kind;
use super::queries::{Cast, Filter, Zone};
use crate::ground::{Change, Solid};
use crate::kept;
use crate::pixels::{Image, Ink, Mix};
use super::{with_world, Language, Level, PlayerEvent, PlayerState, World};
use crate::scene::{Entity, EntityId, RobloxData, Scene, Shape};

const PRELUDE: &str = include_str!("rbx_prelude.luau");
/// The rest of the API, a file for each subject: each gets the prelude's insides (its `return`).
const PARTS: [(&str, &str); 15] = [
    ("world", include_str!("rbx/world.luau")),
    ("animation", include_str!("rbx/animation.luau")),
    ("input", include_str!("rbx/input.luau")),
    ("people", include_str!("rbx/people.luau")),
    ("npc", include_str!("rbx/npc.luau")),
    ("layouts", include_str!("rbx/layouts.luau")),
    ("sound", include_str!("rbx/sound.luau")),
    ("outfits", include_str!("rbx/outfits.luau")),
    ("drag", include_str!("rbx/drag.luau")),
    ("shapes", include_str!("rbx/shapes.luau")),
    ("script", include_str!("rbx/script.luau")),
    ("dialog", include_str!("rbx/dialog.luau")),
    ("online", include_str!("rbx/online.luau")),
    ("editable", include_str!("rbx/editable.luau")),
    ("terrain", include_str!("rbx/terrain.luau")),
];

/// `game` in scripts: the scene itself, not an entity.
const GAME: EntityId = 0;
/// Where things with Parent = nil wait (Instance.new, Clone, removed parts): a hidden entity.
const NIL_NAME: &str = "__nil";

fn fail(e: impl Into<String>) -> mlua::Error {
    mlua::Error::runtime(e.into())
}

pub struct Runtime {
    pub lua: Lua,
    step: Function,
    render: Function,
    start_script: Function,
    make_env: Function,
    /// Scripts already started (or that failed to load).
    started: HashSet<EntityId>,
    /// All the Luau scripts there are.
    scripts: Kind,
    /// Parts with a Touched or TouchEnded connection, and those touching the character now.
    touch: Rc<RefCell<TouchState>>,
    /// How many frames have run; nothing starts until the world is ready.
    frames: u64,
    /// The side it runs (None: both, in one world).
    side: Option<super::net::Side>,
    /// Its world's `nil_holder` (put where the natives find it while it runs, so two runtimes on
    /// one thread each keep their own).
    nil_holder: Option<EntityId>,
    replicated: Function,
}

#[derive(Default)]
struct TouchState {
    listened: HashSet<EntityId>,
    /// (part, root part of the character touching it)
    touching: HashSet<(EntityId, EntityId)>,
    /// Where each loose part was when its touches were last looked for.
    loose: HashMap<EntityId, Mat4>,
}

/// Whether a scene is a Roblox place (it has a Workspace).
pub fn wanted(scene: &Scene) -> bool {
    scene.entities.iter().any(|e| class_of(e) == "Workspace")
}

/// What `Instance.new(class)` makes.
type WebAnswers = std::collections::HashMap<u32, Result<(u16, Vec<u8>), String>>;

/// The answers to scripts' web requests, until they're asked for.
fn web_answers() -> std::sync::MutexGuard<'static, WebAnswers> {
    static ALL: std::sync::OnceLock<std::sync::Mutex<WebAnswers>> = std::sync::OnceLock::new();
    ALL.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
}

/// The language and country this machine is set to ("en-us").
fn locale() -> String {
    let said = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty() && v != "C" && v != "C.UTF-8" && v != "POSIX");
    let mac = || {
        let asked = cfg!(all(target_os = "macos", not(test))).then(|| std::process::Command::new("defaults").args(["read", "-g", "AppleLocale"]).output())?;
        Some(String::from_utf8_lossy(&asked.ok()?.stdout).trim().to_string()).filter(|l| !l.is_empty())
    };
    let name = said("MOBIUS_LANG").or_else(mac).or_else(|| said("LC_ALL")).or_else(|| said("LANG")).unwrap_or_else(|| "en-US".into());
    name.split(['.', '@']).next().unwrap_or("en-US").replace('_', "-").to_lowercase()
}

/// A number nothing in this program has had before.
fn unique() -> u32 {
    static NUMBER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    NUMBER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// The model file a mesh's address is kept in, or one made while playing.
fn mesh_file(content: &str) -> Option<String> {
    if content.starts_with(crate::ground::MADE) || content.ends_with(".obj") {
        return Some(content.to_string());
    }
    Some(format!("Roblox/Meshes/{}.obj", crate::looks::asset_id(content)?))
}

pub fn new_instance(class: &str) -> Entity {
    let data = RobloxData { class: class.into(), can_touch: true, ..Default::default() };
    let mut e = Entity { name: class.into(), ..Default::default() };
    if !is_part_class(class) {
        return Entity { roblox: Some(data), ..e };
    }
    let size = Vec3::new(4.0, 1.0, 2.0);
    let shape = match class {
        "WedgePart" => "wedge",
        "CornerWedgePart" => "corner wedge",
        _ => "cube",
    };
    e.shape = Shape::Primitive(shape.into());
    e.transform.scale = size;
    e.color = Vec4::new(163.0, 162.0, 165.0, 255.0) / 255.0;
    e.roblox = Some(RobloxData { size: Some(size), can_collide: true, material: "Plastic".into(), ..data });
    e
}

pub fn class_of(e: &Entity) -> &str {
    match &e.roblox {
        Some(r) if !r.class.is_empty() => &r.class,
        _ if e.camera.is_some() => "Camera",
        _ if e.light.is_some() => "PointLight",
        _ if e.shape != Shape::None => "Part",
        _ => "Folder",
    }
}

fn is_part_class(class: &str) -> bool {
    matches!(class, "Part" | "SpawnLocation" | "WedgePart" | "CornerWedgePart" | "TrussPart" | "MeshPart" | "UnionOperation" | "Seat" | "VehicleSeat" | "NegateOperation")
}

impl Runtime {
    pub fn new(side: Option<super::net::Side>) -> Result<Self, String> {
        let lua = Lua::new();
        let touch = Rc::new(RefCell::new(TouchState::default()));
        install(&lua, touch.clone()).map_err(|e| format!("Couldn't set up the Roblox API: {e}"))?;
        let failed = |e| format!("The Roblox API failed to load: {e}");
        let inside: Table = lua.load(PRELUDE).set_name("@roblox").eval().map_err(failed)?;
        for (name, source) in PARTS {
            lua.load(source).set_name(format!("@roblox {name}")).call::<()>(&inside).map_err(failed)?;
        }
        let get = |name: &str| lua.globals().get::<Function>(name).map_err(|e| format!("Roblox API: {e}"));
        let (step, render, start_script, make_env, replicated) = (get("__step")?, get("__render")?, get("__start_script")?, get("__make_env")?, get("__replicated")?);
        if let Some(side) = side {
            get("__run_side")?.call::<()>(side.name()).map_err(|e| format!("Roblox API: {e}"))?;
        }
        Ok(Self { lua, step, render, start_script, make_env, started: HashSet::new(), scripts: Kind::default(), touch, frames: 0, side, nil_holder: None, replicated })
    }

    /// The frame up to physics (see `frame`): input, Stepped... `others` runs the scripts in
    /// other languages, once the world is ready for this frame's.
    pub fn before_physics(&mut self, dt: f32, others: impl FnOnce(&Lua)) {
        self.with_state(|s| s.frame(dt, others));
    }

    /// ...and after it: Heartbeat, RenderStepped (which places cameras by what physics moved),
    /// waits, and the GUI.
    pub fn after_physics(&mut self, dt: f32) {
        self.with_state(|s| {
            if let Err(e) = s.render.call::<()>(dt) {
                super::log(Level::Error, format!("Roblox scripts: {e}"));
            }
        });
    }

    /// The game is closing: what it gave BindToClose runs.
    pub fn close(&mut self) {
        self.with_state(|s| {
            if let Err(e) = s.lua.globals().get::<Function>("__close").and_then(|f| f.call::<()>(())) {
                super::log(Level::Error, format!("Roblox scripts: {e}"));
            }
        });
    }

    /// Runs something with this runtime's own kept state in place.
    fn with_state(&mut self, run: impl FnOnce(&mut Self)) {
        super::bridge::enter(&self.lua);
        NIL_HOLDER.set(self.nil_holder);
        run(self);
        self.nil_holder = NIL_HOLDER.get();
    }

    /// One frame: starts scripts that can run now, then runs everything waiting on time,
    /// touches and input. Call inside `World::enter`.
    fn frame(&mut self, dt: f32, others: impl FnOnce(&Lua)) {
        self.frames += 1;
        ensure_nil_holder();
        //the server makes each player's Player object; a client gets them from the server
        if self.side != Some(super::net::Side::Client) {
            ensure_players();
        }
        let replicated = with_world(|w| std::mem::take(&mut w.replicated)).unwrap_or_default();
        if !replicated.is_empty() {
            let result = (|| -> mlua::Result<()> {
                let list = self.lua.create_table()?;
                for (i, r) in replicated.into_iter().enumerate() {
                    let t = self.lua.create_table()?;
                    t.set("id", r.id)?;
                    t.set("added", r.added)?;
                    t.set("gone", r.gone)?;
                    t.set("moved", r.moved)?;
                    t.set("parent", r.parent)?;
                    if !r.props.is_empty() {
                        t.set("props", self.lua.create_sequence_from(r.props)?)?;
                    }
                    if !r.attributes.is_empty() {
                        t.set("attributes", self.lua.create_sequence_from(r.attributes)?)?;
                    }
                    list.raw_set(i + 1, t)?;
                }
                self.replicated.call::<()>(list)
            })();
            if let Err(e) = result {
                super::log(Level::Error, format!("Roblox scripts: {e}"));
            }
        }
        self.start_scripts();
        others(&self.lua);

        let (began, ended) = self.touches();
        //what happened to whom: (player, "died", "spawned", "seated" or "unseated", the seat)
        let events: Vec<(EntityId, &str, Option<EntityId>)> = with_world(|w| {
            let mut list: Vec<(EntityId, &str, Option<EntityId>)> = Vec::new();
            for p in &mut w.players {
                let Some(who) = p.player else {
                    p.events.clear();
                    continue;
                };
                for e in p.events.drain(..) {
                    match e {
                        PlayerEvent::Died => list.push((who, "died", None)),
                        PlayerEvent::Spawned => list.push((who, "spawned", None)),
                        PlayerEvent::Stood => {}
                    }
                }
                if p.seat != p.seat_told {
                    if let Some(old) = p.seat_told {
                        list.push((who, "unseated", Some(old)));
                    }
                    if let Some(new) = p.seat {
                        list.push((who, "seated", Some(new)));
                    }
                    p.seat_told = p.seat;
                }
            }
            list
        })
        .unwrap_or_default();
        let time = with_world(|w| w.time).unwrap_or(0.0);
        let result = (|| -> mlua::Result<()> {
            let pairs = |list: Vec<(EntityId, EntityId)>| -> mlua::Result<Table> {
                let t = self.lua.create_table()?;
                for (i, (a, b)) in list.into_iter().enumerate() {
                    t.raw_set(i + 1, self.lua.create_sequence_from([a, b])?)?;
                }
                Ok(t)
            };
            let began = pairs(began)?;
            let ended = pairs(ended)?;
            let list = self.lua.create_table()?;
            for (i, (who, what, seat)) in events.into_iter().enumerate() {
                let t = self.lua.create_table()?;
                t.set("player", who)?;
                t.set("event", what)?;
                t.set("seat", seat)?;
                list.raw_set(i + 1, t)?;
            }
            let events = list;
            self.step.call::<()>((dt, time, began, ended, events))
        })();
        if let Err(e) = result {
            super::log(Level::Error, format!("Roblox scripts: {e}"));
        }
    }

    /// Scripts whose place lets them run (a Script in the Workspace or ServerScriptService, a
    /// LocalScript in PlayerScripts, the character or ReplicatedFirst...), that haven't
    /// started yet. Scripts parented into those places later start then, like Roblox's.
    fn start_scripts(&mut self) {
        //a client's scripts wait for the server to make its Player, so LocalPlayer is always there
        if self.side == Some(super::net::Side::Client) && with_world(|w| w.me().and_then(|p| p.player)).flatten().is_none() {
            return;
        }
        let wanted: Vec<(EntityId, String, String, bool)> = with_world(|w| {
            //a client runs LocalScripts of its own player and character only, not everyone's
            let mine = w.me().map(|p| (p.player, p.model));
            let scripts = self.scripts.follow(&w.scene, |e| matches!(class_of(e), "Script" | "LocalScript"));
            scripts.iter().filter(|id| !self.started.contains(id))
                .filter_map(|&id| {
                    let e = w.scene.get(id)?;
                    let r = e.roblox.as_ref().filter(|r| !r.disabled)?;
                    let path = r.source.clone().filter(|p| Language::of(p) == Some(Language::Luau))?;
                    let client = runs_on(e) == super::net::Side::Client;
                    if self.side.is_some_and(|s| s != runs_on(e)) {
                        return None;
                    }
                    let full = w.project.join(&path).to_string_lossy().into_owned();
                    runs_here(&w.scene, e.id, client, r.class == "LocalScript", mine).then(|| (e.id, e.name.clone(), full, client))
                })
                .collect()
        })
        .unwrap_or_default();
        for (id, name, full, client) in wanted {
            self.started.insert(id);
            let source = match std::fs::read_to_string(&full) {
                Ok(s) => s,
                Err(e) => {
                    super::log(Level::Error, format!("{name}: couldn't read {full}: {e}"));
                    continue;
                }
            };
            let result = (|| -> mlua::Result<()> {
                let side = if client { "client" } else { "server" };
                let env: Table = self.make_env.call((id, side))?;
                let chunk = self.lua.load(&source).set_name(format!("@{name}")).set_environment(env).into_function()?;
                self.start_script.call::<()>((chunk, id, side))
            })();
            if let Err(e) = result {
                super::log(Level::Error, format!("{name}: {e}"));
            }
        }
    }

    /// Which listened-to parts started and stopped touching a character this frame: (part,
    /// the limb that touched it) and (part, the character's root part). A client feels its own
    /// character's touches; a server, everyone's.
    fn touches(&mut self) -> (Vec<(EntityId, EntityId)>, Vec<(EntityId, EntityId)>) {
        let mut touch = self.touch.borrow_mut();
        let client = self.side == Some(super::net::Side::Client);
        //(part, root part of whose character) -> the limb touching it
        let now: HashMap<(EntityId, EntityId), EntityId> = with_world(|w| {
            let mut now = HashMap::new();
            if touch.listened.is_empty() {
                return now;
            }
            //(whose model and root part, and everywhere it's been since last asked)
            let players = w.players.iter().filter(|p| (!client || p.mine) && !p.dead())
                .map(|p| (p.model, p.root_part, if p.path.is_empty() { vec![p.position] } else { p.path.clone() }));
            let walkers = w.walkers.list.values().filter(|k| w.scene.get(k.root).is_some())
                .map(|k| (k.model, k.root, vec![w.scene.world_matrix(k.root).w_axis.truncate()]));
            for (model, root, path) in players.chain(walkers) {
                let limb = |name: &str| w.scene.children(Some(model)).find(|c| c.name == name).map(|c| c.id).unwrap_or(root);
                let either = |six: &str, fifteen: &str| Some(limb(six)).filter(|id| *id != root).unwrap_or_else(|| limb(fifteen));
                let (leg, torso) = (either("Left Leg", "LeftFoot"), either("Torso", "UpperTorso"));
                for &id in &touch.listened {
                    let Some(r) = w.scene.get(id).and_then(|e| e.roblox.as_ref()) else { continue };
                    if !r.can_touch || !w.scene.active_in_hierarchy(id) || w.scene.is_descendant(id, model) {
                        continue;
                    }
                    let matrix = w.scene.world_matrix(id);
                    for &position in &path {
                        if let Some(contact) = capsule_touches(matrix, position) {
                            let feet = position.y - 2.5;
                            now.insert((id, root), if contact.y < feet + 2.0 { leg } else { torso });
                            break;
                        }
                    }
                }
            }
            loose_touches(w, &mut touch, &mut now);
            now
        })
        .unwrap_or_default();
        //every part of a character that overlaps fires Touched on Roblox: scripts often check for
        //the HumanoidRootPart (race checkpoints), others for any limb
        let mut began: Vec<(EntityId, EntityId)> = now
            .iter()
            .filter(|(k, _)| !touch.touching.contains(k))
            .flat_map(|(k, limb)| std::iter::once((k.0, *limb)).chain((*limb != k.1).then_some((k.0, k.1))))
            .collect();
        let mut ended: Vec<(EntityId, EntityId)> = touch.touching.iter().filter(|k| !now.contains_key(k)).copied().collect();
        began.sort();
        ended.sort();
        touch.touching = now.into_keys().collect();
        (began, ended)
    }
}

/// What the loose parts that moved are touching, of what's listened to: bullets, balls, bricks.
/// (Those that stay put go on touching what they did.)
fn loose_touches(w: &World, touch: &mut TouchState, now: &mut HashMap<(EntityId, EntityId), EntityId>) {
    let loose: HashSet<EntityId> = w.velocities.keys().chain(w.owners.keys()).copied().collect();
    let mut places = HashMap::new();
    //(one nobody listens to only matters to those somebody does)
    let any = Filter { margin: 0.06, most: 16, ..Default::default() };
    let heard = Filter { margin: 0.06, most: 16, list: touch.listened.clone(), include: true, ..Default::default() };
    let touchable = |id: EntityId| w.scene.get(id).and_then(|e| e.roblox.as_ref()).is_some_and(|r| r.can_touch);
    for id in loose {
        if !touchable(id) || !w.scene.active_in_hierarchy(id) {
            continue;
        }
        let at = w.scene.world_matrix(id);
        let moved = touch.loose.get(&id).is_none_or(|was| !was.abs_diff_eq(at, 1e-4));
        places.insert(id, at);
        if !moved {
            now.extend(touch.touching.iter().filter(|(a, b)| *a == id || *b == id).map(|&(a, b)| ((a, b), b)));
            continue;
        }
        let filter = if touch.listened.contains(&id) { &any } else { &heard };
        for other in super::queries::inside(w, &Zone::Loose(id), filter).into_iter().filter(|&o| touchable(o)) {
            for (a, b) in [(id, other), (other, id)] {
                if touch.listened.contains(&a) {
                    now.insert((a, b), b);
                }
            }
        }
    }
    touch.loose = places;
}

/// Where the character's capsule (5 studs tall, 2 across, centred on `centre`) touches a box
/// part, if it does.
fn capsule_touches(world: Mat4, centre: Vec3) -> Option<Vec3> {
    let (scale, rotation, position) = world.to_scale_rotation_translation();
    let half = scale.abs() * 0.5;
    let inverse = rotation.inverse();
    let mut best: Option<(f32, Vec3)> = None;
    for i in 0..=8 {
        let p = centre + Vec3::Y * (-1.5 + 3.0 * i as f32 / 8.0);
        let local = inverse * (p - position);
        let closest = local.clamp(-half, half);
        let d = (local - closest).length();
        if best.is_none_or(|(b, _)| d < b) {
            best = Some((d, position + rotation * closest));
        }
    }
    best.filter(|(d, _)| *d <= 1.0 + 0.15).map(|(_, at)| at)
}

/// The side a Script or LocalScript object's code runs on.
fn runs_on(e: &Entity) -> super::net::Side {
    let source = e.roblox.as_ref().and_then(|r| r.source.as_deref()).unwrap_or("");
    let stem = source.rsplit_once('.').map_or("", |(stem, _)| stem);
    if class_of(e) == "LocalScript" || stem.ends_with(".client") { super::net::Side::Client } else { super::net::Side::Server }
}

/// Whether a Script or LocalScript object in another language than Luau should be running now:
/// on this side, in a place scripts run, and not disabled.
pub fn wants_script(w: &World, e: &Entity, side: Option<super::net::Side>) -> bool {
    let Some(r) = &e.roblox else { return false };
    let on = runs_on(e);
    let client = on == super::net::Side::Client;
    let mine = w.me().map(|p| (p.player, p.model));
    //(a client's wait for its Player, as in `start_scripts`)
    let ready = side != Some(super::net::Side::Client) || mine.is_some_and(|(player, _)| player.is_some());
    ready && !r.disabled && side.is_none_or(|s| s == on) && runs_here(&w.scene, e.id, client, r.class == "LocalScript", mine)
}

/// Whether a script at `id` runs: Roblox only runs scripts in certain places.
/// A client's LocalScripts run in its own Player (Backpack, PlayerGui...) and its own character,
/// as on Roblox: `mine` is its (Player, character). (A Script set to run on clients runs anywhere
/// in the Workspace, like a server one.)
fn runs_here(scene: &Scene, id: EntityId, client: bool, local_script: bool, mine: Option<(Option<EntityId>, EntityId)>) -> bool {
    let mut at = scene.get(id).and_then(|e| e.parent);
    let mut in_mine = false;
    let mut found = false;
    while let Some(p) = at {
        let Some(e) = scene.get(p) else { return false };
        if e.name == NIL_NAME && e.parent.is_none() {
            return false;
        }
        let class = class_of(e);
        if client && class == "Player" && mine.and_then(|(player, _)| player) != Some(p) {
            return false; //someone else's
        }
        in_mine |= mine.is_some_and(|(_, model)| model == p);
        let place = if client {
            //(the player's own copies of the StarterPlayer's scripts run, not those)
            matches!(class, "ReplicatedFirst" | "PlayerScripts" | "PlayerGui" | "Backpack")
                || class == "Workspace" && (in_mine || !local_script)
                //(a Script set to run on clients runs in these too)
                || matches!(class, "ReplicatedStorage" | "SoundService") && !local_script
        } else {
            matches!(class, "Workspace" | "ServerScriptService")
        };
        if !found {
            if place {
                //(a client goes on up: it may be in someone else's Player)
                if !client {
                    return true;
                }
                found = true;
            } else if matches!(class, "ReplicatedStorage" | "ServerStorage" | "Lighting") {
                return false;
            }
        }
        at = e.parent;
    }
    found
}

// ---- the native functions ----

thread_local! {
    static NIL_HOLDER: std::cell::Cell<Option<EntityId>> = const { std::cell::Cell::new(None) };
}

fn nil_holder(scene: &Scene) -> Option<EntityId> {
    let is_holder = |e: &Entity| e.parent.is_none() && e.name == NIL_NAME && !e.active;
    if let Some(id) = NIL_HOLDER.get() {
        if scene.get(id).is_some_and(is_holder) {
            return Some(id);
        }
    }
    let found = scene.entities.iter().find(|e| is_holder(e)).map(|e| e.id);
    NIL_HOLDER.set(found);
    found
}

fn ensure_nil_holder() {
    with_world(|w| {
        if nil_holder(&w.scene).is_none() {
            w.scene.add(Entity { name: NIL_NAME.into(), active: false, ..Default::default() });
        }
    });
}

/// A Player object (with its Backpack and PlayerGui) for each player who hasn't one yet: the
/// ones who joined since last frame.
fn ensure_players() {
    with_world(|w| {
        for i in 0..w.players.len() {
            if w.players[i].player.is_none() {
                let name = w.players[i].name.clone();
                let player = make_player(w, &name);
                w.players[i].player = Some(player);
            }
        }
    });
}

/// Players.<name> with its Backpack, PlayerGui (a copy of the StarterGui) and PlayerScripts.
fn make_player(w: &mut World, name: &str) -> EntityId {
    let players = service(&mut w.scene, "Players");
    let mut add = |name: &str, parent, class: &str| {
        let data = RobloxData { class: class.into(), ..Default::default() };
        w.scene.add(Entity { name: name.into(), parent: Some(parent), roblox: Some(data), ..Default::default() })
    };
    let player = add(name, players, "Player");
    let [_, player_gui, scripts] = ["Backpack", "PlayerGui", "PlayerScripts"].map(|folder| add(folder, player, folder));
    //like Roblox, the player gets a copy of the StarterGui's GUIs and of the StarterPlayerScripts
    for (class, to) in [("StarterGui", player_gui), ("StarterPlayerScripts", scripts)] {
        let starter = w.scene.entities.iter().find(|e| class_of(e) == class).map(|e| e.id);
        let inside: Vec<_> = w.scene.entities.iter().filter(|e| starter.is_some() && e.parent == starter).map(|e| (e.id, e.name.clone())).collect();
        for (id, name) in inside {
            let copy = w.scene.duplicate(id);
            if let Some(e) = copy.and_then(|c| w.scene.get_mut(c)) {
                e.name = name;
                e.parent = Some(to);
            }
        }
    }
    //and Roblox's own scripts, for those that look for them, unless the place has its own (what
    //requiring these gives: input.luau)
    let mut own = |name: &str, parent, class: &str| {
        let has = w.scene.entities.iter().find(|e| e.parent == Some(parent) && e.name == name).map(|e| e.id);
        has.unwrap_or_else(|| {
            let data = RobloxData { class: class.into(), ..Default::default() };
            w.scene.add(Entity { name: name.into(), parent: Some(parent), roblox: Some(data), ..Default::default() })
        })
    };
    own("RbxCharacterSounds", scripts, "LocalScript");
    let module = own("PlayerModule", scripts, "ModuleScript");
    for part in ["ControlModule", "CameraModule"] {
        own(part, module, "ModuleScript");
    }
    player
}

/// The top-level service of this class, made (hidden, like Roblox's storage) if it isn't there.
fn service(scene: &mut Scene, class: &str) -> EntityId {
    if let Some(e) = scene.entities.iter().find(|e| e.parent.is_none() && class_of(e) == class) {
        return e.id;
    }
    let active = class == "Workspace";
    scene.add(Entity { name: class.into(), active, roblox: Some(RobloxData { class: class.into(), ..Default::default() }), ..Default::default() })
}

/// A part's real size (balls and cylinders keep it apart from their scale).
fn part_size(e: &Entity, world: Mat4) -> Vec3 {
    e.roblox.as_ref().and_then(|r| r.size).unwrap_or_else(|| world.to_scale_rotation_translation().0.abs())
}

/// A part's world transform as Roblox's CFrame numbers: x y z, then the rotation by rows.
fn cframe(world: Mat4) -> [f32; 12] {
    let (_, rotation, p) = world.to_scale_rotation_translation();
    let m = Mat3::from_quat(rotation);
    let r = |i: usize, j: usize| m.col(j)[i];
    [p.x, p.y, p.z, r(0, 0), r(0, 1), r(0, 2), r(1, 0), r(1, 1), r(1, 2), r(2, 0), r(2, 1), r(2, 2)]
}

/// Moves an entity to a world transform (keeping its size), whatever its parents are.
fn place(scene: &mut Scene, id: EntityId, rotation: Quat, position: Vec3) {
    let (scale, _, _) = scene.world_matrix(id).to_scale_rotation_translation();
    put(scene, id, scale, rotation, position);
}

/// Brings a mesh, decal or texture up to date with its properties.
fn show(w: &mut World, id: EntityId) {
    if w.scene.get(id).is_some_and(|e| crate::looks::shown_by(class_of(e))) {
        crate::looks::refresh(&mut w.scene, &w.project, id);
    }
}

fn resize(scene: &mut Scene, id: EntityId, size: Vec3) {
    let (_, rotation, position) = scene.world_matrix(id).to_scale_rotation_translation();
    let Some(e) = scene.get(id) else { return };
    let drawn = match (e.roblox.as_ref().and_then(|r| r.mesh.as_ref()), &e.shape) {
        (Some(mesh), _) => mesh.drawn_size(size),
        //(balls and cylinders stay round)
        (None, Shape::Primitive(p)) if p == "sphere" => Vec3::splat(size.min_element()),
        (None, Shape::Primitive(p)) if p == "cylinder" => Vec3::new(size.x, size.y.min(size.z), size.y.min(size.z)),
        _ => size,
    };
    put(scene, id, drawn.max(Vec3::splat(0.001)), rotation, position);
    if let Some(r) = scene.get_mut(id).and_then(|e| e.roblox.as_mut()) {
        r.size = Some(size);
    }
}

fn put(scene: &mut Scene, id: EntityId, scale: Vec3, rotation: Quat, position: Vec3) {
    let parent = scene.parent_matrix(id);
    if let Some(e) = scene.get_mut(id) {
        e.transform.set_from_matrix(parent.inverse() * Mat4::from_scale_rotation_translation(scale, rotation, position));
    }
}

/// After cloning `original` as `copy`: references between the copied objects (a weld's parts,
/// a constraint's attachments) point at the copies, as Roblox's Clone does.
fn repoint_copies(scene: &mut Scene, original: EntityId, copy: EntityId) {
    //(the copy's children were made in the original's order)
    let mut map: HashMap<u64, u64> = HashMap::new();
    let mut todo = vec![(original, copy)];
    while let Some((a, b)) = todo.pop() {
        map.insert(a as u64, b as u64);
        let from: Vec<EntityId> = scene.children(Some(a)).map(|e| e.id).collect();
        let to: Vec<EntityId> = scene.children(Some(b)).map(|e| e.id).collect();
        todo.extend(from.into_iter().zip(to));
    }
    let copies: HashSet<EntityId> = map.values().map(|&v| v as EntityId).collect();
    for e in scene.entities.iter_mut().filter(|e| copies.contains(&e.id)) {
        //(only what their properties point at: `add` noted them)
        let Some(r) = &mut e.roblox else { continue };
        for v in r.props.values_mut().chain(r.attributes.values_mut()) {
            if v.get("t").and_then(|t| t.as_str()) != Some("Ref") {
                continue;
            }
            if let Some(to) = v.get("v").and_then(|v| v.as_u64()).and_then(|old| map.get(&old)) {
                v["v"] = serde_json::json!(to);
            }
        }
    }
}

/// A number kept in the scene, where the largest there is stands for infinity.
fn unbounded(n: Option<f64>) -> f64 {
    match n.unwrap_or(0.0) {
        f64::MAX => f64::INFINITY,
        f64::MIN => f64::NEG_INFINITY,
        n => n,
    }
}

/// The parts in a model, however deep, parents before children.
fn parts_in(w: &World, model: EntityId) -> Vec<EntityId> {
    let mut parts = Vec::new();
    let mut stack = vec![model];
    let kin = w.kin();
    while let Some(at) = stack.pop() {
        let kids = kin.children(Some(at));
        parts.extend(kids.iter().copied().filter(|&k| w.scene.get(k).is_some_and(|e| is_part_class(class_of(e)))));
        stack.extend(kids);
    }
    parts
}

/// What a native was called with, when that depends on its first argument.
type Args = Variadic<Value>;

/// (Luau's whole numbers come apart from the others.)
fn to_number(value: &Value) -> Option<f64> {
    value.as_number().or(value.as_integer().map(|n| n as f64))
}

fn number(args: &Args, i: usize) -> f32 {
    args.get(i).and_then(to_number).unwrap_or(0.0) as f32
}

fn boolean(args: &Args, i: usize) -> bool {
    args.get(i).and_then(|v| v.as_boolean()).unwrap_or(false)
}

fn text(args: &Args, i: usize) -> String {
    args.get(i).and_then(|v| v.as_string()).map(|s| s.to_string_lossy()).unwrap_or_default()
}

fn vec3(args: &Args, i: usize) -> Vec3 {
    Vec3::new(number(args, i), number(args, i + 1), number(args, i + 2))
}

/// A CFrame's rotation, from the rows of its matrix.
fn rotation(args: &Args, i: usize) -> Quat {
    let rows = Mat3::from_cols(vec3(args, i), vec3(args, i + 3), vec3(args, i + 6));
    Quat::from_mat3(&rows.transpose()).normalize()
}

/// When a script moves the character's root part, the character goes there.
fn moved(w: &mut World, id: EntityId) {
    w.changed.push(id);
    if let Some(i) = w.players.iter().position(|p| id == p.root_part || id == p.model) {
        let at = w.scene.world_matrix(w.players[i].root_part).w_axis.truncate();
        let tall = w.scene.get(w.players[i].model).map_or(1.0, |e| e.transform.scale.y);
        w.players[i].teleport = Some(at - Vec3::Y * 0.5 * tall);
    }
}

fn install(lua: &Lua, touch: Rc<RefCell<TouchState>>) -> mlua::Result<()> {
    let n = lua.create_table()?;
    macro_rules! native {
        ($name:literal, $f:expr) => {
            n.set($name, lua.create_function($f)?)?;
        };
    }
    //one that only needs the world (nil, 0, false... when there is none)
    macro_rules! on_world {
        ($name:literal, |$w:ident, $args:tt $(: $type:ty)?| $body:expr) => {
            native!($name, |_, $args $(: $type)?| Ok(with_world(|$w| $body).unwrap_or_default()))
        };
    }

    n.set("character_mass", crate::physics::CHARACTER_MASS)?;
    native!("log", |_, (level, text): (String, String)| {
        let level = match level.as_str() {
            "error" => Level::Error,
            "warn" => Level::Warning,
            _ => Level::Info,
        };
        super::log(level, text);
        Ok(())
    });

    // ---- the tree ----
    //move_parts(model, delta CFrame as 12 numbers): moves every part in a model by `delta` (in
    //the world) in one go, for PivotTo; far quicker than part by part from Luau
    native!("move_parts", |_, (id, c): (EntityId, Args)| {
        if c.len() < 12 {
            return Ok(());
        }
        let delta = Mat4::from_rotation_translation(rotation(&c, 3), vec3(&c, 0));
        with_world(|w| {
            //where each goes, worked out before any moves (a part under another moves with it)
            let targets: Vec<(EntityId, Mat4)> = parts_in(w, id).into_iter().map(|p| (p, delta * w.scene.world_matrix(p))).collect();
            for (p, target) in targets {
                let (_, rotation, position) = target.to_scale_rotation_translation();
                place(&mut w.scene, p, rotation, position);
                moved(w, p);
            }
        });
        Ok(())
    });
    //the middle of a model's parts (x, y, z), or nothing if it has none
    on_world!("parts_middle", |w, id: EntityId| {
        let parts = parts_in(w, id);
        let sum: Vec3 = parts.iter().map(|&p| w.scene.world_matrix(p).w_axis.truncate()).sum();
        let middle = sum / parts.len() as f32;
        Variadic::from_iter(middle.to_array().into_iter().filter(|_| !parts.is_empty()))
    });
    on_world!("children", |w, id: EntityId| {
        let holder = nil_holder(&w.scene);
        let parent = if id == GAME { None } else { Some(id) };
        w.kin().children(parent).iter().copied().filter(|&c| Some(c) != holder).collect::<Vec<_>>()
    });
    on_world!("parent", |w, id: EntityId| {
        let e = w.scene.get(id)?;
        match e.parent {
            None => (Some(e.id) != nil_holder(&w.scene)).then_some(GAME),
            Some(p) if Some(p) == nil_holder(&w.scene) => None,
            Some(p) => Some(p),
        }
    });
    on_world!("set_parent", |w, (id, parent): (EntityId, Option<EntityId>)| {
        let target = match parent {
            None => nil_holder(&w.scene),
            Some(GAME) => None,
            Some(p) => Some(p),
        };
        let old = w.scene.get(id).and_then(|e| e.parent);
        //an Attachment's (or Bone's) CFrame is its parent's: it goes along to where that is
        let local = w.scene.get(id).filter(|e| matches!(class_of(e), "Attachment" | "Bone")).map(|e| e.transform.clone());
        w.scene.set_parent(id, target);
        if let (Some(local), Some(e)) = (local, w.scene.get_mut(id)) {
            if e.parent == target {
                e.transform = local;
            }
        }
        //collisions follow, but a character put somewhere else in the tree (a script setting
        //Character.Parent) stays where it is: that's not a teleport
        w.changed.push(id);
        show(w, id);
        if let Some(old) = old.filter(|_| w.scene.get(id).is_some_and(|e| crate::looks::shown_by(class_of(e)))) {
            crate::looks::wear(&mut w.scene, &w.project, old);
        }
    });
    native!("exists", |_, id: EntityId| Ok(id == GAME || with_world(|w| w.scene.get(id).is_some()).unwrap_or(false)));
    native!("class", |_, id: EntityId| {
        if id == GAME {
            return Ok("DataModel".to_string());
        }
        Ok(with_world(|w| w.scene.get(id).map(|e| class_of(e).to_string())).flatten().unwrap_or_default())
    });
    native!("name", |_, id: EntityId| {
        if id == GAME {
            return Ok("Game".to_string());
        }
        Ok(with_world(|w| w.scene.get(id).map(|e| e.name.clone())).flatten().unwrap_or_default())
    });
    on_world!("set_name", |w, (id, name): (EntityId, String)| {
        if let Some(e) = w.scene.get_mut(id) {
            e.name = name;
        }
    });
    on_world!("service", |w, class: String| {
        service(&mut w.scene, &class)
    });
    on_world!("create", |w, class: String| {
        let holder = nil_holder(&w.scene);
        w.scene.add(Entity { parent: holder, ..new_instance(&class) })
    });
    on_world!("destroy", |w, id: EntityId| {
        if id != GAME && Some(id) != nil_holder(&w.scene) {
            w.changed.push(id);
            let part = w.scene.get(id).filter(|e| crate::looks::shown_by(class_of(e))).and_then(|e| e.parent);
            let light = w.scene.get(id).is_some_and(|e| crate::looks::is_light(class_of(e)));
            let all = w.family(id);
            w.scene.remove_all(all);
            if light {
                crate::looks::relight(&mut w.scene);
            }
            if let Some(part) = part {
                crate::looks::wear(&mut w.scene, &w.project, part);
            }
        }
    });
    on_world!("clone", |w, id: EntityId| {
        let copy = w.scene.duplicate(id)?;
        let name = w.scene.get(id)?.name.clone();
        w.scene.get_mut(copy)?.name = name;
        repoint_copies(&mut w.scene, id, copy);
        let holder = nil_holder(&w.scene);
        w.scene.set_parent(copy, holder);
        Some(copy)
    });
    //a property or attribute stored at import: (kind, values...), see RobloxData::props
    native!("prop", |lua, (id, name, attribute): (EntityId, String, bool)| {
        let value = with_world(|w| {
            let r = w.scene.get(id)?.roblox.as_ref()?;
            let value = if attribute { r.attributes.get(&name) } else { r.props.get(&name) }?.clone();
            //an instance it points at must still be there
            let gone = value.get("t").and_then(|t| t.as_str()) == Some("Ref")
                && value.get("v").and_then(|v| v.as_u64()).is_none_or(|v| w.scene.get(v as EntityId).is_none());
            (!gone).then_some(value)
        })
        .flatten();
        let Some(value) = value else { return Ok(MultiValue::new()) };
        let text = |s: &str| lua.create_string(s).map(Value::String);
        let mut out = Vec::new();
        match &value {
            serde_json::Value::Object(o) => {
                let kind = o.get("t").and_then(|t| t.as_str()).unwrap_or_default();
                out.push(text(if kind == "Ref" { "Instance" } else { kind })?);
                if kind == "Enum" {
                    out.push(text(o.get("e").and_then(|e| e.as_str()).unwrap_or_default())?);
                    out.push(text(o.get("v").and_then(|v| v.as_str()).unwrap_or_default())?);
                } else if kind == "Font" {
                    out.push(text(o.get("f").and_then(|f| f.as_str()).unwrap_or_default())?);
                    out.push(Value::Number(o.get("w").and_then(|w| w.as_f64()).unwrap_or(400.0)));
                    out.push(text(o.get("s").and_then(|s| s.as_str()).unwrap_or("Normal"))?);
                } else if let Some(list) = o.get("v").and_then(|v| v.as_array()) {
                    out.extend(list.iter().map(|n| Value::Number(unbounded(n.as_f64()))));
                } else if let Some(n) = o.get("v").and_then(|v| v.as_f64()) {
                    out.push(Value::Number(n));
                }
            }
            serde_json::Value::String(s) => {
                out.push(text("value")?);
                out.push(text(s)?);
            }
            serde_json::Value::Bool(b) => {
                out.push(text("value")?);
                out.push(Value::Boolean(*b));
            }
            serde_json::Value::Number(n) => {
                out.push(text("value")?);
                out.push(Value::Number(unbounded(n.as_f64())));
            }
            _ => {}
        }
        Ok(MultiValue::from_vec(out))
    });
    //stores a property or attribute a script set, the way "prop" reads it: (id, name, attribute,
    //kind, values...); no kind removes it. Kept in the scene, it goes wherever the scene goes.
    native!("set_prop", |_, (id, name, attribute, kind, values): (EntityId, String, bool, Option<String>, Args)| {
        //(JSON has no infinity, which a constraint's MaxForce often is: see `unbounded`)
        let number = |v: &Value| to_number(v).map(|n| n.clamp(f64::MIN, f64::MAX));
        let value = match kind.as_deref() {
            None => None,
            Some("value") => Some(match values.first() {
                Some(Value::Boolean(b)) => serde_json::json!(b),
                Some(Value::String(s)) => serde_json::json!(s.to_string_lossy()),
                Some(v) => number(v).map_or(serde_json::Value::Null, |n| serde_json::json!(n)),
                None => serde_json::Value::Null,
            }),
            Some("Instance") => values.first().and_then(number).map(|n| serde_json::json!({"t": "Ref", "v": n as u64})),
            Some("Enum") => Some(serde_json::json!({"t": "Enum", "e": text(&values, 0), "v": text(&values, 1)})),
            Some("Font") => Some(serde_json::json!({
                "t": "Font",
                "f": text(&values, 0),
                "w": values.get(1).and_then(number).unwrap_or(400.0),
                "s": text(&values, 2),
            })),
            Some(kind) => {
                let list: Vec<f64> = values.iter().filter_map(number).collect();
                Some(serde_json::json!({"t": kind, "v": list}))
            }
        };
        with_world(|w| {
            let Some(e) = w.scene.get_mut(id) else { return };
            if attribute {
                w.own_attributes.entry(id).or_default().insert(name.clone());
            }
            let r = e.roblox.get_or_insert_with(Default::default);
            let map = if attribute { &mut r.attributes } else { &mut r.props };
            match value {
                Some(v) if !v.is_null() => {
                    map.insert(name, v);
                }
                _ => {
                    map.remove(&name);
                }
            }
            if !attribute {
                show(w, id);
            }
        });
        Ok(())
    });
    //grow_figure(model, x, y, z, head): makes a player's figure (whatever's in its model) so many
    //times bigger, and its head. False: it isn't one
    on_world!("grow_figure", |w, (model, x, y, z, head): (EntityId, f32, f32, f32, f32)| {
        let by = Vec3::new(x, y, z);
        let Some(figure) = w.scene.get_mut(model).filter(|e| e.roblox.as_ref().is_some_and(|r| r.props.contains_key(crate::skeleton::FIGURE))) else { return false };
        figure.transform.scale *= by;
        for id in w.family(model) {
            let Some(e) = w.scene.get_mut(id) else { continue };
            let heads = e.parent == Some(model) && e.name == "Head";
            if heads {
                e.transform.scale *= head / by;
            }
            if let Some(size) = e.roblox.as_mut().and_then(|r| r.size.as_mut()) {
                *size *= if heads { Vec3::splat(head) } else { by };
            }
        }
        w.changed.push(model);
        true
    });
    //every instance of a class
    on_world!("instances_of", |w, class: String| {
        let found = w.classes.entry(class.clone()).or_default();
        found.follow(&w.scene, |e| class_of(e) == class).iter().copied().collect::<Vec<_>>()
    });
    on_world!("attribute_names", |w, id: EntityId| {
        w.scene.get(id).and_then(|e| e.roblox.as_ref()).map(|r| r.attributes.keys().cloned().collect::<Vec<_>>())
    });
    on_world!("tags", |w, id: EntityId| {
        w.scene.get(id).and_then(|e| e.roblox.as_ref()).map(|r| r.tags.clone())
    });
    on_world!("all_tags", |w, ()| w.kin().tagged.iter().filter(|(_, on)| !on.is_empty()).map(|(tag, _)| tag.clone()).collect::<Vec<_>>());
    on_world!("set_tag", |w, (id, tag, on): (EntityId, String, bool)| {
        if let Some(r) = w.scene.get_mut(id).and_then(|e| e.roblox.as_mut()) {
            r.tags.retain(|t| *t != tag);
            if on {
                r.tags.push(tag);
            }
        }
    });
    on_world!("tagged", |w, tag: String| {
        w.kin().tagged.get(&tag).cloned().unwrap_or_default()
    });
    native!("source", |_, id: EntityId| {
        Ok(with_world(|w| {
            let e = w.scene.get(id)?;
            let path = e.roblox.as_ref()?.source.clone()?;
            let text = std::fs::read_to_string(w.project.join(&path)).ok()?;
            Some((text, e.name.clone()))
        })
        .flatten()
        .map_or((None, None), |(t, n)| (Some(t), Some(n))))
    });

    // ---- loose parts' motion, and what constraints measure ----
    native!("velocity", |_, (id, angular): (EntityId, bool)| {
        Ok(with_world(|w| {
            let walker = w.walkers.of(id).map(|k| (k.motion.velocity, Vec3::ZERO));
            let character = walker.or_else(|| w.player_of(id).filter(|p| p.mine && p.seat.is_none()).map(|p| (p.motion.velocity, Vec3::ZERO)));
            let (l, a) = character.or_else(|| w.velocities.get(&id).copied())?;
            let v = if angular { a } else { l };
            Some((v.x, v.y, v.z))
        })
        .flatten()
        .map_or((None, None, None), |(x, y, z)| (Some(x), Some(y), Some(z))))
    });
    native!("push", |_, (id, kind, x, y, z): (EntityId, String, f32, f32, f32)| {
        use super::Push;
        let v = Vec3::new(x, y, z);
        let push = match kind.as_str() {
            "Velocity" => Push::Velocity(v),
            "Spin" => Push::Spin(v),
            "Impulse" => Push::Impulse(v),
            _ => Push::AngularImpulse(v),
        };
        if v.is_finite() {
            with_world(|w| match w.motion_of(id) {
                Some(m) => m.pushes.push(push),
                None => w.pushes.push((id, push)),
            });
        }
        Ok(())
    });
    on_world!("camera_set", |w, (id, scripted, fov): (EntityId, bool, f32)| {
        w.camera_scripted = scripted;
        if let Some(c) = w.scene.get_mut(id).and_then(|e| e.camera.as_mut()) {
            c.fov = fov.clamp(1.0, 120.0);
        }
    });
    // ---- seats ----
    native!("sit", |_, (seat, humanoid): (EntityId, Option<EntityId>)| {
        Ok(with_world(|w| match humanoid {
            Some(h) => {
                if w.players.iter().any(|p| p.seat == Some(seat)) || w.walkers.list.values().any(|k| k.seat == Some(seat)) {
                    return false;
                }
                if let Some(walker) = w.walkers.list.get_mut(&h) {
                    walker.seat = Some(seat);
                    return true;
                }
                match w.players.iter_mut().find(|p| p.humanoid == h && p.health > 0.0) {
                    Some(p) => {
                        p.seat = Some(seat);
                        true
                    }
                    None => false,
                }
            }
            None => {
                for k in w.walkers.list.values_mut().filter(|k| k.seat == Some(seat)) {
                    k.seat = None;
                }
                for p in w.players.iter_mut().filter(|p| p.seat == Some(seat)) {
                    p.seat = None;
                    if p.mine {
                        p.events.push(PlayerEvent::Stood); //(a client tells its server)
                    }
                }
                true
            }
        })
        .unwrap_or(false))
    });
    on_world!("occupant", |w, seat: EntityId| {
        let walker = || w.walkers.list.iter().find(|(_, k)| k.seat == Some(seat)).map(|(h, _)| *h);
        w.players.iter().find(|p| p.seat == Some(seat)).map(|p| p.humanoid).or_else(walker)
    });
    on_world!("seat_of", |w, humanoid: EntityId| {
        if let Some(walker) = w.walkers.list.get(&humanoid) {
            return walker.seat;
        }
        w.players.iter().find(|p| p.humanoid == humanoid)?.seat
    });
    on_world!("measure", |w, (id, key): (EntityId, String)| {
        crate::constraints::measure(&w.scene, w.scene.get(id)?, &key)
    });

    // ---- properties the scene holds ----
    native!("get", |lua, (id, prop): (EntityId, String)| {
        let values: Option<Vec<Value>> = with_world(|w| -> Option<Vec<Value>> {
            let e = w.scene.get(id)?;
            let world = || w.scene.world_matrix(id);
            let r = e.roblox.as_ref();
            let num = |v: f32| Value::Number(v as f64);
            Some(match prop.as_str() {
                "Position" => world().w_axis.truncate().to_array().map(num).to_vec(),
                "Size" => part_size(e, world()).to_array().map(num).to_vec(),
                "CFrame" => cframe(world()).map(num).to_vec(),
                "Color" => e.color.truncate().to_array().map(num).to_vec(),
                "Transparency" => vec![num(r.map_or(0.0, |r| r.transparency))],
                "Anchored" => vec![Value::Boolean(r.is_some_and(|r| r.anchored))],
                "CanCollide" => vec![Value::Boolean(r.is_some_and(|r| r.can_collide))],
                "Shape" => {
                    let shape = match (r.and_then(|r| r.mesh.as_ref()), &e.shape) {
                        (Some(mesh), _) => mesh.solid.as_str(),
                        (None, Shape::Primitive(p)) => p.as_str(),
                        _ => "cube",
                    };
                    let kind = match shape { "sphere" => "Ball", "cylinder" => "Cylinder", "wedge" => "Wedge", "cornerwedge" | "corner wedge" => "CornerWedge", _ => "Block" };
                    vec![Value::String(lua.create_string(kind).ok()?)]
                }
                "CanTouch" => vec![Value::Boolean(r.is_none_or(|r| r.can_touch))],
                "CastShadow" => vec![Value::Boolean(e.cast_shadows)],
                "Material" => vec![Value::String(lua.create_string(r.map_or("Plastic", |r| if r.material.is_empty() { "Plastic" } else { &r.material })).ok()?)],
                "Disabled" => vec![Value::Boolean(r.is_some_and(|r| r.disabled))],
                "Enabled" => match &e.light {
                    Some(_) => vec![Value::Boolean(e.active)],
                    None => vec![Value::Boolean(!r.is_some_and(|r| r.disabled))],
                },
                "Brightness" => vec![num(e.light.as_ref()?.intensity)],
                "Range" => vec![num(e.light.as_ref()?.range)],
                _ => return None,
            })
        })
        .flatten();
        Ok(MultiValue::from_vec(values.unwrap_or_default()))
    });
    native!("set", |_, (id, prop, args): (EntityId, String, Args)| {
        with_world(|w| {
            if w.scene.get(id).is_none() {
                return;
            }
            match prop.as_str() {
                "Position" => {
                    let (_, rotation, _) = w.scene.world_matrix(id).to_scale_rotation_translation();
                    place(&mut w.scene, id, rotation, vec3(&args, 0));
                    moved(w, id);
                }
                "CFrame" => {
                    place(&mut w.scene, id, rotation(&args, 3), vec3(&args, 0));
                    moved(w, id);
                }
                "Shape" => {
                    let shape = match text(&args, 0).as_str() {
                        "Ball" => "sphere",
                        "Cylinder" => "cylinder",
                        "Wedge" => "wedge",
                        "CornerWedge" => "cornerwedge",
                        _ => "cube",
                    };
                    let Some(e) = w.scene.get_mut(id) else { return };
                    match e.roblox.as_mut().and_then(|r| r.mesh.as_mut()) {
                        Some(mesh) => mesh.solid = shape.into(),
                        None => e.shape = Shape::Primitive(shape.into()),
                    }
                    if let Some(size) = w.scene.get(id).and_then(|e| e.roblox.as_ref()?.size) {
                        resize(&mut w.scene, id, size);
                    }
                    moved(w, id);
                }
                "Size" => {
                    resize(&mut w.scene, id, vec3(&args, 0));
                    moved(w, id);
                }
                _ => {
                    let Some(e) = w.scene.get_mut(id) else { return };
                    let r = e.roblox.get_or_insert_with(Default::default);
                    let (amount, on) = (number(&args, 0), boolean(&args, 0));
                    match prop.as_str() {
                        "Color" => e.color = vec3(&args, 0).extend(e.color.w),
                        "Transparency" => {
                            let t = amount.clamp(0.0, 1.0);
                            r.transparency = t;
                            e.color.w = if t >= 0.95 { 0.0 } else { 1.0 - t };
                            e.cast_shadows = t < 0.5;
                        }
                        "Anchored" => r.anchored = on,
                        "CanCollide" => {
                            r.can_collide = on;
                            w.changed.push(id);
                        }
                        "CanTouch" => r.can_touch = on,
                        "CastShadow" => e.cast_shadows = on,
                        "Material" => {
                            let (project, material) = (w.project.clone(), text(&args, 0));
                            r.material = material.clone();
                            //the editor makes textures the place didn't use yet; exported games
                            //have the ones made at import
                            #[cfg(feature = "editor")]
                            let _ = crate::roblox_materials::write(&project, &material);
                            crate::roblox_materials::apply(e, &material, &project);
                        }
                        "Disabled" => r.disabled = on,
                        "Enabled" => match &mut e.light {
                            Some(_) => e.active = on,
                            None => r.disabled = !on,
                        },
                        "Brightness" | "Range" => if let Some(l) = &mut e.light {
                            let to = if prop == "Range" { &mut l.range } else { &mut l.intensity };
                            *to = amount;
                        },
                        _ => {}
                    }
                }
            }
        });
        Ok(())
    });

    // ---- the player ----
    //this machine's player, once it has a Player object
    on_world!("player", |w, ()| {
        w.me().and_then(|p| p.player)
    });
    //everyone with a Player object: { player, model, humanoid, root, user, name, mine }
    native!("players", |lua, ()| {
        let list = lua.create_table()?;
        let players: Vec<PlayerState> = with_world(|w| w.players.clone()).unwrap_or_default();
        for p in players.into_iter().filter(|p| p.player.is_some()) {
            let t = lua.create_table()?;
            t.set("player", p.player)?;
            t.set("model", p.model)?;
            t.set("humanoid", p.humanoid)?;
            t.set("root", p.root_part)?;
            t.set("user", p.user_id)?;
            t.set("name", p.name)?;
            t.set("mine", p.mine)?;
            t.set("leaving", p.leaving)?;
            list.raw_set(list.raw_len() + 1, t)?;
        }
        Ok(list)
    });
    //a character's Humanoid (by any id of theirs; nil: this machine's player, else the first)
    //how a player's character moves: which way, jumping, off the ground, how fast up, on what
    native!("humanoid_motion", |_, id: EntityId| {
        Ok(with_world(|w| {
            let m = match w.walkers.of(id) {
                Some(walker) => walker.motion.clone(),
                None => w.player_of(id)?.motion.clone(),
            };
            let floor = m.floor.and_then(|f| w.scene.get(f)).and_then(|e| e.roblox.as_ref()).map(|r| r.material.clone());
            Some((m.direction.x, m.direction.y, m.direction.z, m.jumping, m.airborne, m.velocity.y, floor, m.state))
        })
        .flatten()
        .unwrap_or_default())
    });
    native!("humanoid_walk", |_, (id, x, y, z): (EntityId, f32, f32, f32)| {
        let to = Vec3::new(x, y, z);
        with_world(|w| if let Some(m) = w.motion_of(id).filter(|_| to.is_finite()) {
            m.direction = to;
            m.walk = Some(to);
        });
        Ok(())
    });
    on_world!("humanoid_jump", |w, (id, jump): (EntityId, bool)| {
        if let Some(m) = w.motion_of(id) {
            m.jumping = jump;
            m.jump = Some(jump);
        }
    });
    on_world!("humanoid_leap", |w, id: EntityId| {
        if let Some(m) = w.motion_of(id) {
            m.leap = true;
        }
    });
    on_world!("is_walker", |w, id: EntityId| w.walkers.list.contains_key(&id));
    //which NPCs do something else now: (Humanoid, its state, how fast), and those who fell out of
    //the world
    native!("walker_news", |lua, _: ()| {
        let list = lua.create_table()?;
        for (id, state, pace) in with_world(|w| std::mem::take(&mut w.walkers.news)).unwrap_or_default() {
            list.raw_push(id)?;
            list.raw_push(state)?;
            list.raw_push(pace)?;
        }
        Ok(list)
    });
    on_world!("camera_subject", |w, part: Option<EntityId>| w.camera_subject = part);
    on_world!("walkers_fallen", |w, _: ()| w.walkers.list.values().filter(|k| k.fell(&w.scene)).map(|k| k.model).collect::<Vec<_>>());
    on_world!("root_part", |w, model: EntityId| crate::walkers::root_part(&w.scene, model));
    //find_path(from, to, agent): whether it gets there, and the way: x, y, z, how, label...
    native!("find_path", |lua, (x, y, z, to_x, to_y, to_z, agent, costs): (f32, f32, f32, f32, f32, f32, Table, HashMap<String, f32>)| {
        let agent = super::paths::agent(|key| agent.get(key).ok().flatten(), costs);
        let (way, whole) = with_world(|w| super::paths::find(w, &agent, Vec3::new(x, y, z), Vec3::new(to_x, to_y, to_z))).unwrap_or_default();
        let list = lua.create_table()?;
        for p in way {
            for v in [p.at.x, p.at.y, p.at.z] {
                list.raw_push(v)?;
            }
            list.raw_push(format!("{:?}", p.how))?;
            list.raw_push(p.label)?;
        }
        Ok((whole, list))
    });
    on_world!("humanoid_get", |w, (who, prop): (Option<EntityId>, String)| {
        let p = match who {
            Some(id) => w.player_of(id).map(|p| &*p),
            None => w.me().or(w.players.first()),
        }?;
        Some(match prop.as_str() {
            "Health" => p.health,
            "MaxHealth" => p.max_health,
            "WalkSpeed" => p.walk_speed,
            "JumpPower" => p.jump_power,
            "RespawnTime" => p.respawn_time,
            _ => return None,
        })
    });
    on_world!("humanoid_set", |w, (who, prop, value): (Option<EntityId>, String, f32)| {
        //Players.RespawnTime is everyone's
        if who.is_none() && prop == "RespawnTime" {
            for p in &mut w.players {
                p.respawn_time = value.max(0.0);
            }
            return;
        }
        let p = match who {
            Some(id) => w.player_of(id),
            None => w.me_mut(),
        };
        let Some(p) = p else { return };
        match prop.as_str() {
            "Health" => {
                if p.respawn_in.is_none() {
                    p.health = value.clamp(0.0, p.max_health);
                }
            }
            "MaxHealth" => {
                p.max_health = value.max(0.0);
                p.health = p.health.min(p.max_health);
            }
            "WalkSpeed" => p.walk_speed = value,
            "JumpPower" => p.jump_power = value,
            "RespawnTime" => p.respawn_time = value.max(0.0),
            _ => {}
        }
    });
    on_world!("set_spawn", |w, (player, id): (EntityId, EntityId)| {
        let top = w.scene.world_matrix(id).transform_point3(Vec3::new(0.0, 0.5, 0.0));
        if let Some(p) = w.player_of(player) {
            p.spawn = Some(top + Vec3::Y * 2.6);
        }
    });
    on_world!("set_holding", |w, (player, holding): (EntityId, bool)| {
        if let Some(p) = w.player_of(player) {
            p.holding = holding;
        }
    });
    on_world!("respawn", |w, player: EntityId| {
        if let Some(p) = w.player_of(player) {
            p.health = 0.0;
            p.respawn_in = Some(0.0);
        }
    });

    // ---- touches, rays, input, lighting ----
    let listened = touch.clone();
    native!("listen_touch", move |_, id: EntityId| {
        listened.borrow_mut().listened.insert(id);
        Ok(())
    });
    //cast(what, from, size, way, filter): the first thing a ray, "ball", "box" or "part" flying
    //along hits: (part, where, which way its side faces, how far)
    native!("cast", |_, (what, from, size, way, filter): (String, Table, Value, Table, Table)| {
        let cast = match what.as_str() {
            "ball" => Cast::Ball(to_number(&size).unwrap_or(0.0) as f32),
            "box" => Cast::Box(size.as_table().map_or(Ok(Vec3::ONE), xyz)?),
            "part" => Cast::Part(size.as_integer().unwrap_or(0) as EntityId),
            _ => Cast::Ray,
        };
        let (from, way, own) = (cframe_of(&from)?, xyz(&way)?, filter.get::<Option<EntityId>>("own")?);
        let filter = filter_of(&filter)?;
        Ok(with_world(|w| super::queries::cast(w, &cast, from, way, &filter, own)).flatten().map(|h| {
            Variadic::from_iter([h.part as f64, h.at.x as f64, h.at.y as f64, h.at.z as f64, h.normal.x as f64, h.normal.y as f64, h.normal.z as f64, h.distance as f64])
        }).unwrap_or_default())
    });
    //the parts in a box, a ball, or where another part is
    native!("inside", |_, (what, from, size, filter): (String, Value, Value, Table)| {
        let zone = match (what.as_str(), &from, &size) {
            ("box", Value::Table(at), Value::Table(size)) => Zone::Box(cframe_of(at)?, xyz(size)?),
            ("ball", Value::Table(at), radius) => Zone::Ball(xyz(at)?, to_number(radius).unwrap_or(0.0) as f32),
            _ => Zone::Part(to_number(&from).unwrap_or(0.0) as EntityId),
        };
        let filter = filter_of(&filter)?;
        Ok(with_world(|w| super::queries::inside(w, &zone, &filter)).unwrap_or_default())
    });
    // ---- the terrain (see ground.rs): each change made is returned, to send ----
    let changed = |change: Change| {
        with_world(|w| w.ground().change(&change));
        serde_json::to_string(&change).ok()
    };
    native!("terrain_fill", move |_, (shape, at, size, material): (String, Table, Table, String)| {
        let shape = match shape.as_str() {
            "Ball" => Solid::Ball,
            "Cylinder" => Solid::Cylinder,
            "Wedge" => Solid::Wedge,
            _ => Solid::Block,
        };
        Ok(changed(Change::Fill { shape, at: cframe_of(&at)?, size: xyz(&size)?, material: crate::ground::material(&material) }))
    });
    native!("terrain_replace", move |_, (min, size, from, to): (Table, Table, String, String)| {
        let [from, to] = [from, to].map(|m| crate::ground::material(&m));
        Ok(changed(Change::Replace { min: xyz(&min)?.as_ivec3(), size: xyz(&size)?.as_ivec3(), from, to }))
    });
    native!("terrain_write", move |_, (min, size, materials, full): (Table, Table, Vec<String>, Vec<f32>)| {
        let mut voxels: Vec<(u8, u8, u32)> = Vec::new();
        for (m, f) in materials.iter().zip(&full) {
            let (m, f) = (crate::ground::material(m), (f.clamp(0.0, 1.0) * 255.0).round() as u8);
            match voxels.last_mut() {
                Some(last) if (last.0, last.1) == (m, f) => last.2 += 1,
                _ => voxels.push((m, f, 1)),
            }
        }
        Ok(changed(Change::Write { min: xyz(&min)?.as_ivec3(), size: xyz(&size)?.as_ivec3(), voxels }))
    });
    native!("terrain_clear", move |_, ()| Ok(changed(Change::Clear)));
    native!("terrain_apply", |_, change: String| {
        if let Ok(change) = serde_json::from_str::<Change>(&change) {
            with_world(|w| w.ground().change(&change));
        }
        Ok(())
    });
    native!("terrain_read", |_, (min, size): (Table, Table)| {
        let (min, size) = (xyz(&min)?.as_ivec3(), xyz(&size)?.as_ivec3());
        Ok(with_world(|w| {
            let grid = &w.ground().grid;
            crate::ground::each(min, size).map(|p| {
                let v = grid.get(p);
                (crate::roblox_terrain::MATERIALS[v.material as usize % crate::roblox_terrain::MATERIALS.len()], v.occupancy as f32 / 255.0)
            }).unzip::<_, _, Vec<_>, Vec<_>>()
        }).unwrap_or_default())
    });
    on_world!("terrain_news", |w, _a: ()| w.ground.as_ref().map(|g| g.news().iter().filter_map(|c| serde_json::to_string(c).ok()).collect::<Vec<_>>()).unwrap_or_default());
    on_world!("terrain_count", |w, _a: ()| w.ground().grid.counts().iter().skip(1).sum::<usize>());
    //a part cut by others, joined to them, or what they have in common: its id (none: nothing's left)
    on_world!("carve", |w, (op, parts): (String, Vec<EntityId>)| {
        use crate::carve::{Op, Recipe, piece};
        let op = match op.as_str() {
            "Subtract" => Op::Subtract,
            "Intersect" => Op::Intersect,
            _ => Op::Union,
        };
        let first = w.scene.get(*parts.first()?)?.clone();
        let (_, turn, at) = w.scene.world_matrix(first.id).to_scale_rotation_translation();
        let from = Mat4::from_rotation_translation(turn, at);
        let pieces = parts.iter().filter_map(|&id| piece(w.scene.get(id)?, w.scene.world_matrix(id), from)).collect();
        let recipe = Recipe { op, pieces };
        let (mesh, size, middle) = recipe.make()?;
        let path = recipe.path();
        crate::terrain::make(&path, mesh);
        let holder = nil_holder(&w.scene);
        let mut e = Entity { name: "Union".into(), parent: holder, shape: Shape::Model(path), ..first };
        if recipe.colorful() {
            e.color = glam::Vec3::ONE.extend(e.color.w);
        }
        e.transform.set_from_matrix(Mat4::from_scale_rotation_translation(size, turn, from.transform_point3(middle)));
        if let Some(r) = &mut e.roblox {
            (r.class, r.size, r.mesh) = ("UnionOperation".into(), Some(size), None);
        }
        let id = w.scene.add(e);
        Some(id)
    });
    // ---- what a game keeps, and its servers (see kept.rs) ----
    fn kept() -> Option<std::sync::Arc<std::sync::Mutex<kept::Kept>>> {
        with_world(|w| kept::of(&w.saves))
    }
    fn entry_table(lua: &Lua, key: &str, e: &kept::Entry) -> mlua::Result<Table> {
        let t = lua.create_table()?;
        t.set("key", key)?;
        t.set("value", from_json(lua, &e.value)?)?;
        t.set("extra", from_json(lua, &e.extra)?)?;
        t.set("version", e.version)?;
        t.set("created", e.created)?;
        t.set("updated", e.updated)?;
        t.set("expires", e.expires)?;
        Ok(t)
    }
    //its value, version, when it was made and changed, and what's kept beside it
    native!("kept_get", |lua, (store, key): (String, String)| {
        let found = kept().and_then(|k| kept::lock(&k).get(&store, &key, kept::now()).cloned());
        let Some(e) = found else { return Ok(Default::default()) };
        Ok(Variadic::from_iter([from_json(lua, &e.value)?, Value::Number(e.version as f64), Value::Number(e.created), Value::Number(e.updated), from_json(lua, &e.extra)?]))
    });
    //its new version, or nil if it isn't at the version it was expected to be any more
    native!("kept_put", |_, (store, key, value, extra, expires, expected): (String, String, Value, Value, Option<f64>, Option<u64>)| {
        let (value, extra) = (to_json(&value, 0).map_err(fail)?, to_json(&extra, 0).map_err(fail)?);
        let Some(k) = kept() else { return Ok(None) };
        kept::put(&k, &store, &key, value, extra, expires, expected).map_err(fail)
    });
    native!("kept_list", |lua, (store, there): (String, bool)| {
        let list = lua.create_table()?;
        let Some(k) = kept() else { return Ok(list) };
        for (key, e) in kept::lock(&k).entries(&store, kept::now()).filter(|(_, e)| !there || !e.value.is_null()) {
            list.push(entry_table(lua, key, e)?)?;
        }
        Ok(list)
    });
    native!("kept_count", |_, store: String| Ok(kept().map_or(0, |k| kept::lock(&k).entries(&store, kept::now()).count())));
    //what a key was before
    native!("kept_before", |lua, (store, key): (String, String)| {
        let before = kept().and_then(|k| kept::lock(&k).get(&store, &key, kept::now()).map(|e| e.before.clone())).unwrap_or_default();
        before.iter().map(|e| entry_table(lua, &key, e)).collect::<mlua::Result<Vec<_>>>()
    });
    native!("kept_names", |_, ()| Ok(kept().map(|k| kept::lock(&k).names().cloned().collect::<Vec<_>>())));
    native!("kept_say", |_, (topic, message): (String, Value)| {
        let message = to_json(&message, 0).map_err(fail)?;
        if let Some(k) = kept() {
            kept::lock(&k).say(&topic, message);
        }
        Ok(())
    });
    native!("kept_heard", |lua, after: f64| {
        let (last, said) = kept().map(|k| kept::lock(&k).heard(after as u64)).unwrap_or_default();
        let list = lua.create_table()?;
        for (topic, message) in said {
            let t = lua.create_table()?;
            t.set("topic", topic)?;
            t.set("message", from_json(lua, &message)?)?;
            list.push(t)?;
        }
        Ok((last as f64, list))
    });
    //bytes that aren't text, as text
    native!("hex", |_, bytes: mlua::LuaString| Ok(crate::online::hex(&bytes.as_bytes())));
    native!("unhex", |lua, text: String| lua.create_string(crate::online::unhex(&text).unwrap_or_default()));
    //the server's in this program, or run by whoever is playing: not a hub's
    native!("own_server", |_, ()| Ok(!cfg!(mobius_server)));
    native!("locale", |_, ()| Ok(locale()));
    native!("hashed", |_, code: String| Ok(crate::online::hashed(&code)));
    native!("here", |lua, ()| {
        let here = with_world(|w| w.here.clone()).unwrap_or_default();
        from_json(lua, &serde_json::to_value(here).map_err(|e| fail(e.to_string()))?)
    });
    on_world!("places", |w, ()| crate::project::ProjectSettings::load(&w.project).places);
    native!("badges", |lua, ()| {
        let file = with_world(|w| w.project.join("badges.json")).unwrap_or_default();
        let list: serde_json::Value = std::fs::read(file).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_else(|| serde_json::json!([]));
        from_json(lua, &list)
    });
    on_world!("go", |w, (player, place, server, code): (EntityId, String, String, String)| {
        w.going.push((player, crate::scripting::net::Destination { place, server, code, ticket: String::new() }));
    });
    //asks a site something, on a thread: the question's number, to ask for the answer with
    native!("web_ask", |_, (method, url, headers, body): (String, String, std::collections::HashMap<String, String>, mlua::LuaString)| {
        let project = with_world(|w| w.project.clone()).unwrap_or_default();
        let sites = crate::project::ProjectSettings::load(&project).web;
        let rest = url.split_once("://").map_or(url.as_str(), |(_, rest)| rest);
        let site = rest.split(['/', '?', '#']).next().unwrap_or_default();
        if !sites.iter().any(|s| s.eq_ignore_ascii_case(site)) {
            return Err(fail(format!("This game may not ask {site} anything: add it to \"web\" in project.json")));
        }
        let plain = |t: &str| !t.contains(['\r', '\n', '\0']);
        if !plain(&method) || !plain(&url) || url.contains(' ') || headers.iter().any(|(k, v)| !plain(k) || !plain(v) || k.contains([':', ' '])) {
            return Err(fail("That isn't a request that can be sent"));
        }
        //(a hub's games never get at what's on its own network)
        let public = cfg!(mobius_server) || !(site == "localhost" || site.starts_with("localhost:"));
        let (id, body) = (unique(), body.as_bytes().to_vec());
        std::thread::spawn(move || {
            let headers: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            let answer = crate::transport::http_at(&method, &url, &headers, &body, std::time::Duration::from_secs(30), public);
            web_answers().insert(id, answer);
        });
        Ok(id)
    });
    //whether it's answered, then the status and the body, or nil and what went wrong
    native!("web_answer", |lua, id: u32| {
        Ok(match web_answers().remove(&id) {
            None => (false, None, None),
            Some(Ok((status, body))) => (true, Some(status), Some(lua.create_string(body)?)),
            Some(Err(why)) => (true, None, Some(lua.create_string(why)?)),
        })
    });
    // ---- pictures and meshes scripts make (see pixels.rs and terrain::Mesh) ----
    native!("unique", |_, ()| Ok(unique()));
    native!("image_new", |_, (w, h): (i32, i32)| {
        let name = format!("{}{}", crate::pixels::NAME, unique());
        crate::pixels::all().insert(name.clone(), Image::new(IVec2::new(w, h)));
        Ok(name)
    });
    on_world!("image_from", |w, content: String| {
        let path = w.project.join(crate::looks::image_name(&content)?);
        let (width, height, pixels) = crate::roblox_materials::decode_rgba(&std::fs::read(path).ok()?).ok()?;
        let name = format!("{}{}", crate::pixels::NAME, unique());
        crate::pixels::all().insert(name.clone(), Image { version: 1, size: IVec2::new(width as i32, height as i32), pixels });
        Some(name)
    });
    native!("image_size", |_, name: String| Ok(crate::pixels::all().get(&name).map(|i| Variadic::from_iter([i.size.x, i.size.y])).unwrap_or_default()));
    native!("image_draw", |_, (name, kind, x, y, a, b, red, green, blue, alpha, mix, other, turn): (String, String, f32, f32, f32, f32, f32, f32, f32, f32, String, Option<String>, Option<f32>)| {
        let mut images = crate::pixels::all();
        let other = other.and_then(|o| images.get(&o).cloned()).unwrap_or_default();
        let Some(image) = images.get_mut(&name) else { return Ok(()) };
        let (at, size) = (Vec2::new(x, y), Vec2::new(a, b));
        let ink = match kind.as_str() {
            "Rect" => Ink::Rect { at, size },
            "Circle" => Ink::Circle { at, radius: a },
            "Line" => Ink::Line { from: at, to: size },
            _ => Ink::Picture { image: &other, at, turn: turn.unwrap_or(0.0), scale: size },
        };
        let mix = match mix.as_str() {
            "Replace" => Mix::Replace,
            "Add" => Mix::Add,
            _ => Mix::Over,
        };
        image.draw(ink, glam::Vec4::new(red, green, blue, alpha), mix);
        Ok(())
    });
    native!("image_read", |lua, (name, x, y, w, h): (String, i32, i32, i32, i32)| {
        let bytes = crate::pixels::all().get(&name).and_then(|i| i.read(IVec2::new(x, y), IVec2::new(w, h)));
        bytes.map(|b| lua.create_buffer(b)).transpose()
    });
    native!("image_write", |_, (name, x, y, w, h, pixels): (String, i32, i32, i32, i32, mlua::Buffer)| {
        Ok(crate::pixels::all().get_mut(&name).is_some_and(|i| i.write(IVec2::new(x, y), IVec2::new(w, h), &pixels.to_vec())))
    });
    //a mesh's corners (three numbers each) and triangles (from 0)
    native!("mesh_read", |_, content: String| {
        let Some(surface) = mesh_file(&content).and_then(|f| crate::terrain::surface(&f)) else { return Ok((None, None)) };
        let points: Vec<f32> = surface.0.iter().flat_map(|p| p.to_array()).collect();
        Ok((Some(points), Some(surface.1.as_flattened().to_vec())))
    });
    native!("mesh_set", |_, (name, points, normals, uvs, colors): (String, Vec<f32>, Vec<f32>, Vec<f32>, Vec<f32>)| {
        let threes = |list: &[f32]| list.chunks_exact(3).map(Vec3::from_slice).collect::<Vec<_>>();
        let positions = threes(&points);
        crate::terrain::make(&name, crate::terrain::Mesh {
            normals: threes(&normals).into_iter().map(|n| n.normalize_or(Vec3::Y)).collect(),
            uvs: uvs.chunks_exact(2).map(Vec2::from_slice).collect(),
            colors: colors.chunks_exact(4).map(|c| std::array::from_fn(|i| (c[i].clamp(0.0, 1.0) * 255.0) as u8)).collect(),
            triangles: (0..positions.len() as u32 / 3).map(|i| [i * 3, i * 3 + 1, i * 3 + 2]).collect(),
            positions,
            ..Default::default()
        });
        with_world(|w| {
            let shown: Vec<EntityId> = w.scene.entities.iter().filter(|e| matches!(&e.shape, Shape::Model(p) if *p == name)).map(|e| e.id).collect();
            //(it's the same model as before, so the scene is told it changed)
            if !shown.is_empty() {
                w.scene.revision = Default::default();
            }
            w.changed.extend(shown);
        });
        Ok(())
    });
    //shows a part as this mesh. False: there's no such mesh
    on_world!("set_mesh", |w, (id, content): (EntityId, String)| {
        let Some(path) = mesh_file(&content).filter(|p| crate::terrain::surface(p).is_some()) else { return false };
        let Some(e) = w.scene.get_mut(id) else { return false };
        e.shape = Shape::Model(path);
        w.changed.push(id);
        true
    });
    on_world!("mesh_name", |w, id: EntityId| w.scene.get(id).and_then(|e| match &e.shape {
        Shape::Model(path) => Some(path.clone()),
        _ => None,
    }));
    //what ground there is at a place
    on_world!("terrain_at", |w, at: Table| w.ground().ground_at(xyz(&at).unwrap_or_default()));
    // ---- animations (see animation.rs) ----
    native!("anim_play", |_, (animator, content, fade): (EntityId, String, f32)| {
        Ok(with_world(|w| w.animations.play(&w.scene, &w.project, animator, &content, fade)).flatten())
    });
    on_world!("anim_stop", |w, (id, fade): (u32, f32)| w.animations.stop(id, fade));
    on_world!("anim_weight", |w, (id, weight, fade): (u32, f32, f32)| w.animations.weigh(id, weight, fade));
    on_world!("anim_set", |w, (id, what, value): (u32, String, f32)| {
        let Some(t) = w.animations.get(id) else { return };
        match what.as_str() {
            "Speed" => t.speed = value,
            "TimePosition" => t.time = value.clamp(0.0, t.length),
            "Looped" => t.looped = value > 0.0,
            "Priority" => t.priority = value as i32,
            _ => {}
        }
    });
    //(time, weight, wanted weight, speed), or nothing once it's over
    native!("anim_get", |_, id: u32| {
        let found = with_world(|w| w.animations.get(id).map(|t| [t.time, t.weight, t.wanted, t.speed])).flatten();
        Ok(Variadic::from_iter(found.into_iter().flatten()))
    });
    //(length, looped, priority) of a content
    native!("anim_about", |_, content: String| {
        Ok(with_world(|w| w.animations.about(&w.scene, &w.project, &content)).flatten().map_or((None, None, None), |(a, b, c)| (Some(a), Some(b), Some(c))))
    });
    on_world!("anim_keyframe", |w, (id, name): (u32, String)| w.animations.keyframe(id, &name));
    on_world!("anim_forget", |w, content: String| w.animations.forget(&content));
    on_world!("anim_tell", |w, animator: EntityId| w.animations.tell(&mut w.scene, animator));
    on_world!("anim_touch", |w, model: EntityId| w.animations.touched.push(model));
    native!("anim_priority", |_, name: String| Ok(crate::animation::priority(&name)));
    //what's happened to tracks since last asked: {track, what, name, value} each
    native!("anim_happened", |lua, ()| {
        let list = with_world(|w| std::mem::take(&mut w.animations.happened)).unwrap_or_default();
        let out = lua.create_table()?;
        for (id, what, name, value) in list {
            out.push(lua.create_sequence_from([Value::Integer(id as _), Value::String(lua.create_string(what)?), Value::String(lua.create_string(&name)?), Value::String(lua.create_string(&value)?)])?)?;
        }
        Ok(out)
    });
    //a Bone's Transform, or where that has it in the world
    native!("bone", |_, (id, world): (EntityId, bool)| {
        let at = with_world(|w| {
            let bone = w.scene.get(id)?;
            Some(if world { crate::animation::bone(&w.scene, bone, &mut HashMap::new()) } else { crate::animation::bone_transform(&w.scene, bone) })
        });
        Ok(Variadic::from_iter(cframe(at.flatten().unwrap_or_default())))
    });
    on_world!("rejoin", |w, joint: EntityId| crate::animation::rejoined(&mut w.scene, joint));
    //the collision groups: (name, what it collides with) each
    native!("groups", |lua, ()| {
        let groups = with_world(|w| crate::physics::Groups::of(&w.scene)).unwrap_or_default();
        let list = lua.create_table()?;
        for (name, mask) in groups.names.into_iter().zip(groups.masks) {
            let pair = lua.create_table()?;
            pair.raw_set(1, name)?;
            pair.raw_set(2, mask)?;
            list.push(pair)?;
        }
        Ok(list)
    });
    on_world!("set_groups", |w, (names, masks): (Vec<String>, Vec<u32>)| {
        let Some(id) = w.scene.entities.iter().find(|e| class_of(e) == "Workspace").map(|e| e.id) else { return };
        if let Some(r) = w.scene.get_mut(id).and_then(|e| e.roblox.as_mut()) {
            r.props.insert(crate::physics::Groups::KEY.into(), serde_json::json!({ "t": "Groups", "names": names, "masks": masks }));
        }
        w.changed.push(id);
    });
    on_world!("part_changed", |w, id: EntityId| w.changed.push(id));
    native!("unix_time", |_, ()| Ok(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())));
    //the welds, motors... that hold a part to others
    on_world!("joints", |w, id: EntityId| crate::physics::joints_of(&w.scene, id));
    //sends a player away, saying why (a client: its own)
    on_world!("kick", |w, (player, why): (Option<EntityId>, String)| w.kicked.push((player, why)));
    //who simulates a loose part: chosen by a script, or (nil) whoever's nearest
    on_world!("set_owner", |w, (part, player): (EntityId, Option<EntityId>)| {
        w.owners_set.remove(&part);
        if let Some(player) = player {
            w.owners_set.insert(part, player);
        }
    });
    on_world!("owner", |w, part: EntityId| w.owners.get(&part).copied());
    native!("key", |_, name: String| {
        let Ok(key) = crate::names::key(&name) else { return Ok((false, false, false)) };
        Ok(with_world(|w| {
            let held = w.input.held.get(key.0 as usize).copied().unwrap_or(false);
            let pressed = w.input.pressed.get(key.0 as usize).copied().unwrap_or(false);
            (held, pressed, false)
        })
        .unwrap_or((false, false, false)))
    });
    on_world!("mouse", |w, ()| {
        (w.input.mouse.x, w.input.mouse.y, w.input.mouse_held[0], w.input.mouse_pressed[0], w.input.mouse_held[2], w.input.mouse_pressed[2], w.input.wheel)
    });
    native!("text_size", |_, (text, family, weight, size, wrap): (String, String, u16, f32, Option<f32>)| {
        let at = crate::gui_cmds::measure(&text, (&family, weight), size, wrap);
        Ok((at.x, at.y))
    });
    //(more each time another font's letters are known)
    native!("fonts_known", |_, ()| Ok(crate::gui_cmds::LETTERS.lock().unwrap().as_ref().map_or(0, |l| l.len())));
    on_world!("muted", |w, name: String| w.muted.contains(&name));
    on_world!("mute", |w, (name, on): (String, bool)| {
        if on { w.muted.insert(name) } else { w.muted.remove(&name) };
    });
    //how far the mouse moved, whether its middle button is held, and whether there's a touch screen
    on_world!("pointer", |w, ()| (w.input.delta.x, w.input.delta.y, w.input.mouse_held[1], w.input.touch, w.input.pinch));
    on_world!("typed", |w, ()| w.input.typed.clone());
    on_world!("typing", |w, on: bool| w.asked.typing = on);
    on_world!("copy", |w, text: String| w.asked.copy = Some(text));
    on_world!("mouse_lock", |w, how: u8| w.asked.mouse_lock = how);
    on_world!("still", |w, on: bool| w.asked.still = on);
    on_world!("mouse_hidden", |w, hidden: bool| w.asked.mouse_hidden = hidden);
    native!("sink", |_, (name, on): (String, bool)| {
        let key = if name == "ButtonA" { Some(crate::character::PAD_JUMP) } else { crate::names::key(&name).ok().map(|k| k.0 as usize) };
        if let Some(key) = key {
            with_world(|w| if on { w.asked.sunk.insert(key) } else { w.asked.sunk.remove(&key) });
        }
        Ok(())
    });
    on_world!("rumble", |w, (pad, large, small): (i32, f32, f32)| w.asked.rumble.push((pad, large, small)));
    //each gamepad: {id, buttons, then six axes}; each finger: {id, x, y}
    on_world!("pads", |w, ()| w.input.pads.iter().map(|p| {
        let mut all = vec![p.id as f32, p.buttons as f32];
        all.extend(p.axes);
        all
    }).collect::<Vec<_>>());
    on_world!("fingers", |w, ()| w.input.fingers.iter().map(|(id, at)| vec![*id as f64, at.x as f64, at.y as f64]).collect::<Vec<_>>());
    on_world!("turn_camera", |w, (x, y, zoom): (f32, f32, f32)| {
        w.asked.look += glam::Vec2::new(x, y);
        w.asked.zoom += zoom;
    });
    native!("viewport", |_, ()| Ok(with_world(|w| (w.input.view.x, w.input.view.y)).unwrap_or((1280.0, 720.0))));

    // ---- GUIs: the prelude lays them out each frame and leaves what to draw ----
    //(the scene's camera may have moved since the frame began)
    on_world!("camera_refresh", |w, ()| w.refresh_camera());
    on_world!("camera", |w, ()| {
        let c = w.camera;
        (c.position.x, c.position.y, c.position.z, c.forward.x, c.forward.y, c.forward.z, c.up.x, c.up.y, c.up.z, c.fov, c.view.y)
    });
    //the ScreenGuis, SurfaceGuis and BillboardGuis that can be seen: in the PlayerGui, or world
    //ones in the Workspace
    on_world!("gui_roots", |w, ()| {
        let scene = &w.scene;
        let holder = nil_holder(scene);
        w.guis.follow(scene, |e| e.roblox.as_ref().is_some_and(|r| matches!(r.class.as_str(), "ScreenGui" | "SurfaceGui" | "BillboardGui")))
            .iter()
            .filter_map(|id| scene.get(*id))
            .filter(|e| {
                let screen = e.roblox.as_ref().is_some_and(|r| r.class == "ScreenGui");
                let mut at = e.parent;
                while let Some(p) = at {
                    if Some(p) == holder {
                        return false;
                    }
                    let Some(parent) = scene.get(p) else { return false };
                    match class_of(parent) {
                        "PlayerGui" => return true,
                        "Workspace" => return !screen,
                        "StarterGui" | "ReplicatedStorage" | "ServerStorage" | "Lighting" | "StarterPack" | "StarterPlayer" => return false,
                        _ => at = parent.parent,
                    }
                }
                false
            })
            .map(|e| e.id)
            .collect::<Vec<_>>()
    });
    on_world!("sound_play", |w, (id, content, volume, speed, looped, from, near, far): (EntityId, String, f32, f32, bool, f32, f32, f32)| w.sounds.push(super::SoundCmd::Play { entity: id, content, volume, speed, looped, from, rolloff: (near, far) }));
    on_world!("sound_stop", |w, id: EntityId| w.sounds.push(super::SoundCmd::Stop(id)));
    on_world!("sound_set", |w, (id, volume, speed): (EntityId, f32, f32)| w.sounds.push(super::SoundCmd::Set { entity: id, volume, speed }));
    on_world!("particle_emit", |w, (id, count): (EntityId, u32)| w.particle_bursts.push((id, count.min(1000))));
    on_world!("particle_clear", |w, id: EntityId| w.particle_bursts.push((id, crate::scripting::CLEAR_PARTICLES)));
    //an effect's properties were changed: they're read from the scene again
    on_world!("particle_set", |w, id: EntityId| {
        if w.particle_changes.last() != Some(&id) {
            w.particle_changes.push(id);
        }
    });
    on_world!("sound_length", |w, content: String| {
        let name = match content.strip_prefix("rbxasset://") {
            Some(builtin) => builtin.replace(['/', '\\'], "_").rsplit_once('.').map(|(stem, _)| stem.to_string()),
            None => super::sound_number(&content).map(String::from),
        };
        name.and_then(|name| w.sound_lengths.get(&name).copied())
    });
    on_world!("sound_ended", |w, ()| {
        std::mem::take(&mut w.sounds_ended)
    });
    //what the player chose in the menu, as UserGameSettings says it
    on_world!("choice", |w, name: String| match name.as_str() {
        "MasterVolume" => w.choices.volume,
        "SavedQualityLevel" => w.choices.quality as f32,
        "GetCameraYInvertValue" => if w.choices.invert { -1.0 } else { 1.0 },
        _ => w.choices.sensitivity,
    });
    //a character of either kind, not in the world yet
    on_world!("figure", |w, (name, r6): (String, bool)| {
        let holder = nil_holder(&w.scene);
        crate::character::add_model(&mut w.scene, &name, r6, holder)
    });
    //the look this machine's player chose, as text
    on_world!("my_look", |w, ()| w.look.map(|l| l.to_string()));
    //dresses a figure: its blocks take the look's colours, but for those a script has coloured
    on_world!("set_look", |w, (figure, text): (EntityId, String)| {
        use crate::person::{Look, LOOK};
        let Some(look) = Look::parse(&text) else { return };
        let Some(e) = w.scene.get_mut(figure) else { return };
        let name = e.name.clone();
        let Some(r) = &mut e.roblox else { return };
        let before = r.props.get(LOOK).and_then(|t| Look::parse(t.as_str()?)).unwrap_or_else(|| Look::of(&name)).color();
        r.props.insert(LOOK.into(), text.into());
        let blocks: Vec<EntityId> = w.scene.children(Some(figure)).map(|e| e.id).collect();
        for id in blocks {
            let Some(e) = w.scene.get_mut(id) else { continue };
            if crate::skeleton::has(&e.name) && e.color.truncate().abs_diff_eq(before, 0.01) {
                e.color = look.color().extend(e.color.w);
            }
        }
    });
    on_world!("gui_mouse", |w, taken: bool| w.gui_mouse = taken);
    native!("gui", |_, args: Variadic<Value>| {
        use crate::gui_cmds::{Cmd, ImageStyle, Rect, Space, TextStyle};
        let n = |i| number(&args, i);
        let v2 = |i| glam::Vec2::new(n(i), n(i + 1));
        let v4 = |i| vec3(&args, i).extend(n(i + 3));
        let id = |i: usize| args.get(i).and_then(to_number).map(|id| id as EntityId);
        let kind = text(&args, 0);
        let clip = args.get(1).is_some_and(|v| !v.is_nil()).then(|| Rect::new(n(1), n(2), n(3), n(4)));
        let rect = Rect::new(n(5), n(6), n(7), n(8));
        let cmd = match kind.as_str() {
            "begin" => {
                with_world(|w| w.gui.clear());
                return Ok(());
            }
            "screen" => Cmd::Space(Space::Screen),
            "plane" => Cmd::Space(Space::Plane { origin: vec3(&args, 1), right: vec3(&args, 4), down: vec3(&args, 7), normal: vec3(&args, 10), part: id(13), size: v2(14) }),
            "billboard" => Cmd::Space(Space::Billboard { anchor: vec3(&args, 1), offset: v2(4), size: v2(6), on_top: boolean(&args, 8), part: id(9) }),
            "rect" => Cmd::Rect { rect, clip, color: v4(9), radius: n(13), corners: None },
            "scene" => Cmd::Scene { rect, clip, color: v4(9), frame: id(13).unwrap_or(0), camera: id(14).unwrap_or(0), fov: n(15) },
            "grad" => Cmd::Rect { rect, clip, color: v4(10), radius: n(9), corners: Some([v4(10), v4(14), v4(18), v4(22)]) },
            "stroke" => Cmd::Stroke { rect, clip, color: v4(9), radius: n(13), thickness: n(14) },
            "image" => Cmd::Image {
                rect,
                clip,
                color: v4(9),
                image: text(&args, 13),
                style: ImageStyle {
                    scale_type: n(14) as u8,
                    slice: [n(15), n(16), n(17), n(18)],
                    slice_scale: n(19),
                    tile: v2(20),
                    rect_offset: v2(22),
                    rect_size: v2(24),
                },
            },
            "text" => {
                //(its size as drawn over its size as set: the tags' sizes grow with it)
                let scale = if n(31) > 0.0 { n(31) } else { 1.0 };
                let (plain, mut spans) = if boolean(&args, 28) { crate::gui_cmds::rich(&text(&args, 13)) } else { (text(&args, 13), vec![]) };
                for s in &mut spans {
                    s.size = s.size.map(|size| size * scale);
                }
                let style = TextStyle {
                    family: text(&args, 14),
                    weight: n(15) as u16,
                    italic: boolean(&args, 16),
                    size: n(17),
                    align: (n(18) as u8, n(19) as u8),
                    wrapped: boolean(&args, 20),
                    scaled: boolean(&args, 21),
                    stroke: (n(26) > 0.0).then(|| (v4(22), n(26))),
                    line_height: if n(27) > 0.0 { n(27) } else { 1.0 },
                    spans,
                    caret: args.get(29).and_then(to_number).map(|at| (at as usize, n(30) as usize)),
                    visible: (args.len() > 32 && n(32) >= 0.0).then(|| n(32) as usize),
                    cut: boolean(&args, 33),
                };
                Cmd::Text { rect, clip, color: v4(9), text: plain, style }
            }
            _ => return Err(fail(format!("unknown GUI command {kind}"))),
        };
        with_world(|w| w.gui.push(cmd));
        Ok(())
    });
    native!("lighting_get", |_, prop: String| {
        Ok(with_world(|w| -> Option<Vec<Value>> {
            let s = &w.scene.settings;
            let num = |v: f32| Value::Number(v as f64);
            Some(match prop.as_str() {
                "ClockTime" => vec![num(s.time_of_day)],
                "GeographicLatitude" => vec![num(s.latitude)],
                "FogEnd" => vec![num(if s.fog_density > 0.0 { s.fog_start + 3.0 / s.fog_density } else { 100000.0 })],
                "FogStart" => vec![num(s.fog_start)],
                "FogColor" => s.fog_color.unwrap_or(s.background).to_array().map(num).to_vec(),
                "Ambient" | "OutdoorAmbient" => (s.ambient / 0.6).to_array().map(num).to_vec(),
                "GlobalShadows" => vec![Value::Boolean(s.shadows)],
                "ExposureCompensation" => vec![num(s.exposure.max(0.001).log2())],
                _ => return None,
            })
        })
        .flatten()
        .map(MultiValue::from_vec)
        .unwrap_or_default())
    });
    native!("lighting_set", |_, (prop, args): (String, Variadic<f64>)| {
        with_world(|w| {
            let value: Vec<f32> = args.iter().map(|v| *v as f32).collect();
            crate::looks::set_lighting(&mut w.scene.settings, &prop, &value);
            //(players hear what the server sets)
            if !w.net.split || w.me().is_none() {
                w.lit.insert(prop, value);
            }
        });
        Ok(())
    });
    //what the game sells (see `shop`); players go by UserId
    native!("shop_list", |lua, ()| {
        let list = lua.create_table()?;
        for p in with_world(|w| w.shop.products.clone()).unwrap_or_default() {
            let t = lua.create_table()?;
            t.set("robux", p.in_robux())?;
            t.set("id", p.id)?;
            t.set("name", p.name)?;
            t.set("description", p.description)?;
            t.set("pass", p.pass)?;
            t.set("days", p.days)?;
            t.set("on_sale", p.on_sale)?;
            list.raw_push(t)?;
        }
        Ok(list)
    });
    native!("shop_owns", |_, (user, pass): (u64, u64)| Ok(with_world(|w| w.shop.owns(user, pass)).flatten()));
    native!("shop_offer", |_, (user, product): (u64, u64)| {
        with_world(|w| if !w.shop.offers.contains(&(user, product)) { w.shop.offers.push((user, product)) });
        Ok(())
    });
    //one thing that came of an offer (user, product, bought); user 0: nothing more
    native!("shop_answer", |_, ()| Ok(with_world(|w| w.shop.answers.pop()).flatten().unwrap_or_default()));
    //the nth thing that's been paid for and not handed out (purchase, user, product)
    native!("shop_receipt", |_, n: usize| {
        let receipt = with_world(|w| w.shop.receipts.get(n - 1).cloned()).flatten();
        Ok(receipt.map(|r| (r.purchase, r.user, r.product)).unwrap_or_default())
    });
    native!("shop_granted", |_, purchase: String| {
        with_world(|w| {
            w.shop.receipts.retain(|r| r.purchase != purchase);
            w.shop.granted.push(purchase);
        });
        Ok(())
    });
    //a data store, kept between runs (its values as `net_value` made them)
    native!("save", |_, (key, value): (String, Value)| super::save(&key, to_json(&value, 0).map_err(fail)?).map_err(fail));
    native!("load", |lua, key: String| super::load(&key).map_or(Ok(Value::Nil), |v| from_json(lua, &v)));
    native!("json_encode", |_, value: Value| {
        let json = to_json(&value, 0).map_err(fail)?;
        Ok(json.to_string())
    });
    native!("json_decode", |lua, text: String| {
        let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| fail(format!("Can't parse JSON: {e}")))?;
        from_json(lua, &json)
    });
    //remote calls between the server and client sides (see net.rs): sent as plain data,
    //delivered next frame
    native!("net_send", |_, (remote, to, player, kind, call, args): (EntityId, String, Option<EntityId>, String, u64, Value)| {
        let to = super::net::Side::from_name(&to).ok_or_else(|| fail(format!("No side called {to}")))?;
        let kind = match kind.as_str() {
            "invoke" => super::net::Kind::Invoke(call),
            own if own.starts_with('+') => super::net::Kind::Other(own.into()),
            "prompt" => super::net::Kind::Prompt,
            "tool" => super::net::Kind::Tool,
            "reply" => super::net::Kind::Reply(call),
            _ => super::net::Kind::Event,
        };
        let args = to_json(&args, 0).map_err(fail)?;
        with_world(|w| w.net.send(super::net::Message { to, player, remote, kind, args }));
        Ok(())
    });
    native!("net_take", |lua, ()| {
        let messages = with_world(|w| w.net.take()).unwrap_or_default();
        let list = lua.create_table()?;
        for (i, m) in messages.into_iter().enumerate() {
            let t = lua.create_table()?;
            t.set("to", m.to.name())?;
            t.set("player", m.player)?;
            t.set("remote", m.remote)?;
            let (kind, call) = match &m.kind {
                super::net::Kind::Other(kind) => (kind.as_str(), 0),
                super::net::Kind::Event => ("event", 0),
                super::net::Kind::Prompt => ("prompt", 0),
                super::net::Kind::Tool => ("tool", 0),
                super::net::Kind::Invoke(c) => ("invoke", *c),
                super::net::Kind::Reply(c) => ("reply", *c),
            };
            t.set("kind", kind)?;
            t.set("call", call)?;
            t.set("args", from_json(lua, &m.args)?)?;
            list.raw_set(i + 1, t)?;
        }
        Ok(list)
    });
    native!("guid", |_, ()| {
        use std::time::{SystemTime, UNIX_EPOCH};
        let t = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let a = (t as u64).wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let b = a.rotate_left(17) ^ (t >> 64) as u64 ^ 0x9e3779b97f4a7c15;
        Ok(format!("{:08X}-{:04X}-4{:03X}-{:04X}-{:012X}", a >> 32, (a >> 16) & 0xffff, a & 0xfff, (b >> 48) & 0x3fff | 0x8000, b & 0xffff_ffff_ffff))
    });

    lua.globals().set("__native", n)?;
    Ok(())
}

/// A Vector3 of the prelude's.
fn xyz(t: &Table) -> mlua::Result<Vec3> {
    Ok(Vec3::new(t.get("X")?, t.get("Y")?, t.get("Z")?))
}

/// A CFrame of the prelude's: a position, and the rotation by rows.
fn cframe_of(t: &Table) -> mlua::Result<Mat4> {
    let r = |i: usize| t.raw_get::<f32>(i);
    let turn = glam::Mat3::from_cols(Vec3::new(r(1)?, r(4)?, r(7)?), Vec3::new(r(2)?, r(5)?, r(8)?), Vec3::new(r(3)?, r(6)?, r(9)?));
    Ok(Mat4::from_rotation_translation(Quat::from_mat3(&turn).normalize(), xyz(t)?))
}

fn filter_of(t: &Table) -> mlua::Result<Filter> {
    let list: Option<Vec<EntityId>> = t.get("list")?;
    Ok(Filter {
        list: list.into_iter().flatten().collect(),
        include: t.get::<Option<bool>>("include")?.unwrap_or(false),
        solid: t.get::<Option<bool>>("solid")?.unwrap_or(false),
        group: t.get::<Option<String>>("group")?.unwrap_or_default(),
        most: t.get::<Option<usize>>("most")?.unwrap_or(0),
        margin: t.get::<Option<f32>>("margin")?.unwrap_or(0.0),
        water: t.get::<Option<bool>>("water")?.unwrap_or(false),
    })
}

pub(super) fn to_json(value: &Value, depth: u32) -> Result<serde_json::Value, String> {
    use serde_json::Value as J;
    if depth > 64 {
        return Err("Can't encode: the table is nested too deep (or contains itself)".into());
    }
    Ok(match value {
        Value::Nil => J::Null,
        Value::Boolean(b) => J::Bool(*b),
        Value::Integer(i) => J::from(*i),
        Value::Number(n) => serde_json::Number::from_f64(*n).map(J::Number).unwrap_or(J::Null),
        Value::String(s) => J::String(s.to_string_lossy()),
        Value::Table(t) => {
            let len = t.raw_len();
            if len > 0 {
                J::Array(t.clone().sequence_values::<Value>().map(|v| v.map_err(|e| e.to_string()).and_then(|v| to_json(&v, depth + 1))).collect::<Result<_, _>>()?)
            } else {
                let mut map = serde_json::Map::new();
                for pair in t.clone().pairs::<Value, Value>() {
                    let (k, v) = pair.map_err(|e| e.to_string())?;
                    let key = match &k {
                        Value::String(s) => s.to_string_lossy(),
                        Value::Integer(i) => i.to_string(),
                        Value::Number(n) => n.to_string(),
                        _ => return Err("Can't encode: keys must be strings or numbers".into()),
                    };
                    map.insert(key, to_json(&v, depth + 1)?);
                }
                J::Object(map)
            }
        }
        other => return Err(format!("Can't encode a {}", other.type_name())),
    })
}

pub(super) fn from_json(lua: &Lua, value: &serde_json::Value) -> mlua::Result<Value> {
    use serde_json::Value as J;
    Ok(match value {
        J::Null => Value::Nil,
        J::Bool(b) => Value::Boolean(*b),
        J::Number(n) => Value::Number(n.as_f64().unwrap_or(0.0)),
        J::String(s) => Value::String(lua.create_string(s)?),
        J::Array(items) => {
            let t = lua.create_table()?;
            for (i, item) in items.iter().enumerate() {
                t.set(i + 1, from_json(lua, item)?)?;
            }
            Value::Table(t)
        }
        J::Object(map) => {
            let t = lua.create_table()?;
            for (k, v) in map {
                t.set(k.as_str(), from_json(lua, v)?)?;
            }
            Value::Table(t)
        }
    })
}

#[cfg(all(test, feature = "roblox"))]
#[path = "rbx/tests.rs"]
mod api_tests;

#[cfg(all(test, feature = "roblox"))]
mod tests {
    use super::*;
    use crate::scripting::net::Side;
    use crate::testing::{play, Place, said};
    use serde_json::json;

    /// A script that places the camera by a car sees where physics put the car in this frame, not
    /// the last one (which shook it on screen), Camera's step comes before later ones and
    /// RenderStepped, and they see the camera where it's just been put.
    #[test]
    fn cameras_follow_after_physics() {
        let mut place = Place::new("order");
        let car = place.add("Car", "Part", Some(place.workspace));
        let camera = place.add("Camera", "Camera", None);
        place.scene.get_mut(camera).unwrap().camera = Some(Default::default());
        place.script(Side::Client, r#"
            local run, car, camera = game:GetService("RunService"), workspace.Car, workspace.CurrentCamera
            camera.CameraType = Enum.CameraType.Scriptable
            run.RenderStepped:Connect(function()
                print("seen", camera:WorldToViewportPoint(car.Position).Z)
            end)
            run:BindToRenderStep("Last", Enum.RenderPriority.Last.Value, function() print("last", camera.CFrame.X) end)
            run:BindToRenderStep("Follow", Enum.RenderPriority.Camera.Value, function()
                camera.CFrame = CFrame.new(car.Position + Vector3.new(0, 0, 10))
            end)
            run.Stepped:Connect(function() print("stepped", car.Position.X) end)
        "#);
        let world = play(&mut place, 4, |frame, w| w.scene.get_mut(car).unwrap().transform.position.x = frame as f32 * 5.0);
        let said = said(&world, "");
        assert_eq!(said[said.len() - 3..], ["stepped 10", "last 15", "seen 10"]);
    }

    /// The strip at the top is the menu's: GUIs start below it unless they ignore it, the mouse and
    /// the places scripts are told of count from there, and a button is clicked where it's drawn.
    #[test]
    fn guis_keep_clear_of_the_menu_button() {
        let mut place = Place::new("inset");
        place.script(Side::Client, r#"
            local function gui(ignores)
                local screen = Instance.new("ScreenGui")
                screen.IgnoreGuiInset = ignores
                local button = Instance.new("TextButton")
                button.Size = UDim2.new(0, 100, 1, 0)
                button.Position = UDim2.fromOffset(ignores and 200 or 0, 0)
                button.Parent = screen
                button.MouseButton1Click:Connect(function() print("clicked", ignores) end)
                screen.Parent = game.Players.LocalPlayer:WaitForChild("PlayerGui")
                return button
            end
            local below, whole = gui(false), gui(true)
            task.wait(0.1)
            print("below", below.AbsolutePosition.Y, below.AbsoluteSize.Y)
            print("whole", whole.AbsolutePosition.Y, whole.AbsoluteSize.Y)
            local mouse = game.Players.LocalPlayer:GetMouse()
            print("mouse", mouse.Y, game:GetService("UserInputService"):GetMouseLocation().Y, game:GetService("GuiService"):GetGuiInset().Y)
        "#);
        let world = play(&mut place, 40, |frame, w| {
            w.input.view = glam::Vec2::new(800.0, 600.0);
            //clicks in the strip over each, then just below it
            let (x, y) = [(50.0, 30.0), (250.0, 30.0), (50.0, 70.0)][(frame as usize / 10).min(2)];
            w.input.mouse = glam::Vec2::new(x, y);
            (w.input.mouse_held[0], w.input.mouse_pressed[0]) = ((3..6).contains(&(frame % 10)) && frame < 30, frame % 10 == 3 && frame < 30);
        });
        let said = said(&world, "");
        for line in ["below 0 542", "whole -58 600", "clicked true", "clicked false"] {
            assert_eq!(said.iter().filter(|l| *l == line).count(), 1, "{line}: {said:?}");
        }
        assert!(said.iter().any(|l| l == "mouse -28 30 58"), "{said:?}");
    }

    /// Everything a script changes of an effect is there in the scene for the editor to draw, which
    /// hears of it at once, and of bursts and clearing too.
    #[test]
    fn effects_change() {
        let mut place = Place::new("effects");
        let emitter = place.add("Emitter", "ParticleEmitter", Some(place.workspace));
        place.set(emitter, "Enabled", json!(false));
        place.set(emitter, "Rate", json!(80.0));
        place.set(emitter, "Size", json!({"t": "NumberSequence", "v": [0.0, 2.0, 0.0, 1.0, 1.0, 0.0]}));
        let end = place.add("A", "Attachment", Some(place.workspace));
        place.script(Side::Server, r#"
            local e = workspace.Emitter
            print("before", e.Enabled, e.Rate, e.Size.Keypoints[1].Value)
            e.Enabled = true
            e.Color = ColorSequence.new(Color3.new(1, 0, 0), Color3.new(0, 0, 1))
            e.Orientation = Enum.ParticleOrientation.VelocityParallel
            e.Acceleration = Vector3.new(0, -3, 0)
            e.Rotation = NumberRange.new(10, 20)
            e.Texture = "rbxassetid://5"
            e.Brightness = 3
            e:Emit(12)
            e:Clear()
            print("after", e.Enabled, e.Brightness, e.Rotation.Max, e.Orientation == Enum.ParticleOrientation.VelocityParallel)
            local made = Instance.new("ParticleEmitter")
            print("made", made.Enabled, made.Lifetime.Max, made.Speed.Min, made.Shape == Enum.ParticleEmitterShape.Box)
            made.Name = "Made"
            made.Parent = workspace
            local beam = Instance.new("Beam")
            beam.Attachment0 = workspace.A
            beam.Width0 = 4
            beam:SetTextureOffset(0.5)
            beam.Parent = workspace
            local fire = Instance.new("Fire")
            fire.Color = Color3.new(0, 1, 0)
            fire.Size = 9
            fire.Enabled = false
            fire.Parent = workspace
        "#);
        let world = play(&mut place, 1, |_, _| {});
        assert_eq!(said(&world, ""), ["before false 80 2", "after true 3 20 true", "made true 10 5 true"]);
        assert_eq!(world.particle_bursts, [(emitter, 12), (emitter, super::super::CLEAR_PARTICLES)]);
        assert!(world.particle_changes.contains(&emitter));
        let find = |class: &str| world.scene.entities.iter().rev().find(|e| e.roblox.as_ref().is_some_and(|r| r.class == class)).unwrap();
        let prop = |e: &Entity, key: &str| e.roblox.as_ref().unwrap().props.get(key).cloned().unwrap_or_default();
        let e = world.scene.get(emitter).unwrap();
        assert!(crate::constraints::enabled(e));
        assert_eq!(prop(e, "Color")["v"], json!([0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0]));
        assert_eq!(prop(e, "Orientation")["v"], "VelocityParallel");
        assert_eq!(prop(e, "Texture"), "rbxassetid://5");
        assert_eq!(prop(find("Beam"), "Attachment0")["v"], end);
        assert_eq!(prop(find("Beam"), "SetTextureOffset")["v"][0], 0.5);
        assert!(!crate::constraints::enabled(find("Fire")));
        assert_eq!(prop(find("Fire"), "Color")["v"], json!([0.0, 1.0, 0.0]));
    }

    /// The newer audio objects: Play goes on from TimePosition, which Stop leaves alone; changes
    /// to what's playing reach the editor; and a Script for clients runs in SoundService.
    #[test]
    fn audio_players_play() {
        let mut place = Place::new("audio");
        let service = place.add("SoundService", "SoundService", None);
        let player = place.add("Player", "AudioPlayer", Some(service));
        for (key, value) in [("AudioContent", json!("rbxassetid://7")), ("SoundId", json!("rbxassetid://7")), ("Volume", json!(0.8)), ("Looping", json!(true))] {
            place.set(player, key, value);
        }
        let script = place.script(Side::Client, r#"
            local p = script.Parent.Player
            p:Play()
            p.Volume = 0.3
            p.PlaybackSpeed = 2
            task.wait(0.5)
            p:Stop()
            print("stopped", p.IsPlaying, p.TimePosition > 0.8)
            p.TimePosition = 0
            local copy = p:Clone()
            copy.Ended:Once(function() print("ended", copy.IsPlaying, copy.TimePosition) end)
            copy.Parent = p.Parent
            copy:Play()
            print("copy", copy.Volume, copy.IsPlaying)
        "#);
        place.scene.set_parent(script, Some(service));
        place.scene.get_mut(script).unwrap().roblox.as_mut().unwrap().class = "Script".into();
        let mut asked = Vec::new();
        let world = play(&mut place, 60, |frame, w| {
            asked.append(&mut w.sounds);
            if frame == 50 {
                w.sounds_ended = w.scene.entities.iter().filter(|e| e.name == "Player" && e.id != player).map(|e| e.id).collect();
            }
        });
        assert_eq!(said(&world, ""), ["stopped false true", "copy 0.3 true", "ended false 0"]);
        use crate::scripting::SoundCmd;
        assert!(matches!(&asked[0], SoundCmd::Play { entity, content, volume, looped: true, from, .. } if *entity == player && content == "rbxassetid://7" && (*volume - 0.8).abs() < 1e-5 && *from == 0.0), "{asked:?}");
        assert!(asked.iter().any(|c| matches!(c, SoundCmd::Set { entity, volume, speed } if *entity == player && (*volume - 0.3).abs() < 1e-5 && *speed == 2.0)), "{asked:?}");
        assert!(asked.iter().any(|c| matches!(c, SoundCmd::Stop(e) if *e == player)), "{asked:?}");
        assert!(asked.iter().any(|c| matches!(c, SoundCmd::Play { entity, from, .. } if *entity != player && *from == 0.0)), "{asked:?}");
    }

    /// A server Script and a client LocalScript talk through a RemoteEvent and a RemoteFunction,
    /// and share a ModuleScript: each side has its own copy of the module, knows which side it
    /// is, and gets plain copies of what the other sends, a frame later.
    #[test]
    fn server_and_client_are_kept_apart() {
        let mut place = Place::new("net");
        let storage = place.add("ReplicatedStorage", "ReplicatedStorage", None);
        let ping = place.add("Ping", "RemoteEvent", Some(storage));
        let status = place.add("Status", "StringValue", Some(storage));
        place.add("Ask", "RemoteFunction", Some(storage));
        let shared = place.add("Shared", "ModuleScript", Some(storage));
        std::fs::write(place.project.join("shared.luau"), "return { count = 0 }").unwrap();
        place.scene.get_mut(shared).unwrap().roblox.as_mut().unwrap().source = Some("shared.luau".into());
        place.script(Side::Server, r#"
            local rs = game:GetService("ReplicatedStorage")
            local run = game:GetService("RunService")
            print("server", run:IsServer(), run:IsClient(), game:GetService("Players").LocalPlayer == nil)
            local shared = require(rs.Shared)
            shared.count += 1
            rs.Ping.OnServerEvent:Connect(function(player, v, t)
                print("ping", player.Name, v.Y, t.a, t[1], typeof(t.f))
                rs.Ping:FireClient(player, "pong")
            end)
            rs.Ask.OnServerInvoke = function(player, n) return n * 2, run:IsServer() end
            rs.Status.Value = "ready"
            rs.Ping:SetAttribute("Speed", 32)
            rs.Ping:SetAttribute("Where", Vector3.new(1, 2, 3))
            rs.Ping:SetAttribute("Gone", true)
            rs.Ping:SetAttribute("Gone", nil)
            print("kept", rs.Status.Value, rs.Ping:GetAttribute("Where").Y)
        "#);
        place.script(Side::Client, r#"
            local rs = game:GetService("ReplicatedStorage")
            local run = game:GetService("RunService")
            print("client", run:IsServer(), run:IsClient(), game:GetService("Players").LocalPlayer ~= nil)
            task.wait()
            print("module", require(rs.Shared).count)
            rs.Ping.OnClientEvent:Connect(function(s) print("got", s) end)
            local sent = { a = 5, f = function() end }
            sent[1] = 7
            rs.Ping:FireServer(Vector3.new(1, 2, 3), sent)
            print("answer", rs.Ask:InvokeServer(21))
            local label = Instance.new("TextLabel")
            label.Text = "0"
            label.Text = "3"
            local n = Instance.new("NumberValue")
            n.Value = 5
            print("label", label.Text, n.Value)
        "#);
        let world = play(&mut place, 10, |_, _| {});
        let said = said(&world, "");
        for line in [
            "server true false true",
            "client false true true",
            "module 0",
            "ping Player1 2 5 7 nil",
            "got pong",
            "answer 42 true",
            "kept ready 2",
            "label 3 5",
        ] {
            assert!(said.iter().any(|s| s == line), "expected {line:?} in {said:#?}");
        }
        assert!(world.net.sent >= 4, "remotes went through the network queue");
        //what scripts set is in the scene, where it can be replicated
        let roblox = |id| world.scene.get(id).unwrap().roblox.clone().unwrap();
        assert_eq!(roblox(status).props.get("Value"), Some(&json!("ready")));
        let attributes = roblox(ping).attributes;
        assert_eq!(attributes.get("Speed"), Some(&json!(32.0)));
        assert_eq!(attributes.get("Where"), Some(&json!({"t": "Vector3", "v": [1.0, 2.0, 3.0]})));
        assert!(!attributes.contains_key("Gone"));
    }
}
