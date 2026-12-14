//! Roblox's effects: ParticleEmitter, and the older Fire, Smoke and Sparkles (which are a few
//! emitters with settings of their own) here, Beams and Trails in ribbons.rs. All of them are flat
//! pictures handed to the engine anew each frame (`Engine::effects`).
//!
//! An emitter's settings are its Roblox properties in the scene: read when it's first seen, when
//! a script says it changed one, and now and then in case anything else did.
use std::collections::{HashMap, HashSet};
use std::path::Path;

use glam::{Quat, Vec2, Vec3};
use serde_json::Value;
use mobius_game_engine as w;

use crate::ribbons::Ribbons;
use crate::scripting::CLEAR_PARTICLES as CLEAR;
use crate::scene::{Entity, EntityId, Scene, Shape};

/// At most this many particles at once across every emitter, and in any one of them; but each may
/// always have a few, so that a place full of dust can't keep an exhaust from showing its flames.
const MAX_PARTICLES: usize = 16_000;
const MAX_EACH: usize = 6_000;
const ALWAYS_EACH: usize = 600;
/// Roblox itself makes no more than this many a second, whatever an emitter's Rate says (Racing's
/// dust asks for 10,000, and a few specks are what there is to see).
const MAX_RATE: f32 = 400.0;
/// How often settings are read again without a script saying they changed.
const READ_AGAIN: f32 = 0.5;

/// The classes drawn here and in ribbons.rs.
pub fn is_effect(class: &str) -> bool {
    matches!(class, "ParticleEmitter" | "Fire" | "Smoke" | "Sparkles" | "Beam" | "Trail")
}

/// The pictures effects use unless told otherwise, from Roblox Studio.
pub const BUILT_IN: [&str; 4] = [SPARKLES, SMOKE, FIRE, FIRE_SPARKS];
const SPARKLES: &str = "rbxasset://textures/particles/sparkles_main.dds";
const SMOKE: &str = "rbxasset://textures/particles/smoke_main.dds";
const FIRE: &str = "rbxasset://textures/particles/fire_main.dds";
const FIRE_SPARKS: &str = "rbxasset://textures/particles/fire_sparks_main.dds";

/// Where the view looks from, and how big things show in it.
#[derive(Clone, Copy)]
pub struct View {
    pub eye: Vec3,
    pub forward: Vec3,
    pub right: Vec3,
    pub up: Vec3,
    /// How many pixels one unit covers, one unit away.
    pub pixels: f32,
}

struct Particle {
    /// In the emitter's own space if it's locked to its part, else the world's.
    position: Vec3,
    velocity: Vec3,
    age: f32,
    life: f32,
    rotation: f32,
    spin: f32,
    /// Flipbook pictures a second.
    framerate: f32,
    seed: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Facing {
    Camera,
    CameraWorldUp,
    AlongVelocity,
    AcrossVelocity,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Form {
    Box,
    Sphere,
    Cylinder,
    Disc,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Flip {
    Loop,
    OneShot,
    PingPong,
    Random,
}

/// An emitter's settings, read from its Roblox properties.
#[derive(Clone)]
struct Settings {
    enabled: bool,
    rate: f32,
    lifetime: (f32, f32),
    speed: (f32, f32),
    spread: Vec2,
    acceleration: Vec3,
    drag: f32,
    wind: bool,
    inheritance: f32,
    size: Curve,
    squash: Curve,
    transparency: Curve,
    erosion: Curve,
    color: Vec<(f32, Vec3)>,
    rotation: (f32, f32),
    spin: (f32, f32),
    brightness: f32,
    emission: f32,
    influence: f32,
    z_offset: f32,
    facing: Facing,
    /// Enum.NormalId: Right 0, Top 1, Back 2, Left 3, Bottom 4, Front 5.
    direction: u32,
    form: Form,
    /// Only from its surface, not all through it.
    surface: bool,
    inward: bool,
    outward: bool,
    partial: f32,
    locked: bool,
    time_scale: f32,
    /// Columns and rows of pictures in the texture.
    grid: (u32, u32),
    flip: Flip,
    framerate: (f32, f32),
    start_random: bool,
    blend_frames: bool,
    texture: Option<String>,
}

/// A NumberSequence: (time, value, envelope).
#[derive(Clone, Debug, PartialEq)]
pub struct Curve(Vec<(f32, f32, f32)>);

struct Emitter {
    settings: Vec<Settings>,
    read: f32,
    /// Particles owed (fractions carry over between frames) and the particles, for each settings.
    due: Vec<f32>,
    particles: Vec<Vec<Particle>>,
    /// Where it was last frame.
    last: Option<(Quat, Vec3)>,
    seen: bool,
}

#[derive(Default)]
pub struct Particles {
    emitters: HashMap<EntityId, Emitter>,
    ribbons: Ribbons,
    pictures: Pictures,
    /// Bursts scripts asked for: emitter, how many (or `CLEAR`).
    pub bursts: Vec<(EntityId, u32)>,
    /// What scripts changed something of.
    pub changes: HashSet<EntityId>,
    list: Vec<EntityId>,
    list_checked: Option<(usize, f32)>,
}

/// Textures already loaded, with their size in pixels.
#[derive(Default)]
pub struct Pictures(HashMap<String, Option<(w::TextureId, Vec2)>>);

impl Pictures {
    /// An effect's picture: what its Texture names (from the project's copy), or the file it was
    /// imported with.
    fn file(project: &Path, entity: &Entity) -> Option<String> {
        let props = entity.roblox.as_ref().map(|r| &r.props);
        let named = ["Texture", "TextureContent"].iter().find_map(|k| props?.get(*k)?.as_str()).filter(|t| !t.is_empty());
        let path = named.and_then(|t| crate::looks::image_path(project, t));
        let found = path.as_ref().filter(|p| p.exists()).map(|p| p.to_string_lossy().into_owned());
        //(one that isn't there is still what it's called: nothing is drawn, not a blank square)
        found.or_else(|| entity.texture.clone()).or_else(|| path.map(|p| p.to_string_lossy().into_owned()))
    }

    /// The picture a beam or trail shows: plain white if it has none, nothing if it's missing.
    fn of(&mut self, engine: &mut w::Engine, project: &Path, entity: &Entity) -> Option<w::TextureId> {
        match Self::file(project, entity) {
            Some(file) => self.load(engine, project, &file).map(|p| p.0),
            None => Some(engine.white_texture()),
        }
    }

    fn load(&mut self, engine: &mut w::Engine, project: &Path, file: &str) -> Option<(w::TextureId, Vec2)> {
        if let Some(t) = self.0.get(file) {
            return *t;
        }
        let loaded = std::fs::read(project.join(file)).ok().and_then(|bytes| {
            let (width, height, pixels) = crate::roblox_materials::decode_rgba(&bytes).ok()?;
            let texture = engine.add_texture_rgba(width, height, &pixels, false).ok()?;
            Some((texture, Vec2::new(width as f32, height as f32)))
        });
        self.0.insert(file.to_string(), loaded);
        loaded
    }
}

impl Particles {
    /// Moves every effect on by `dt` and hands them to the engine to draw.
    pub fn update(&mut self, engine: &mut w::Engine, project: &Path, scene: &Scene, view: View, dt: f32, time: f32) {
        engine.effects.clear();
        //which entities are effects: looked for again when the scene's size changes, or now and then
        let stale = match self.list_checked {
            Some((n, at)) => n != scene.entities.len() || time - at > READ_AGAIN || time < at,
            None => true,
        } || self.bursts.iter().map(|b| &b.0).chain(&self.changes).any(|id| !self.list.contains(id));
        if stale {
            self.list = scene.entities.iter().filter(|e| e.roblox.as_ref().is_some_and(|r| is_effect(&r.class))).map(|e| e.id).collect();
            self.list_checked = Some((scene.entities.len(), time));
        }
        for e in self.emitters.values_mut() {
            e.seen = false;
        }
        let mut count: usize = self.emitters.values().flat_map(|e| &e.particles).map(Vec::len).sum();
        let mut wind = None;

        let list = std::mem::take(&mut self.list);
        for &id in &list {
            let Some(entity) = scene.get(id) else { continue };
            let class = entity.roblox.as_ref().map_or("", |r| r.class.as_str());
            let in_world = scene.active_in_hierarchy(id) && in_workspace(scene, id);
            let clear = self.bursts.iter().any(|b| *b == (id, CLEAR));
            if matches!(class, "Beam" | "Trail") {
                if in_world {
                    let Some(picture) = self.pictures.of(engine, project, entity) else { continue };
                    let set = self.changes.contains(&id);
                    self.ribbons.update(engine, scene, entity, picture, &view, dt, clear, set);
                }
                continue;
            }
            let Some(source) = entity.parent.and_then(|p| scene.get(p)) else { continue };
            let is_part = source.shape != Shape::None;
            if !is_part && !source.roblox.as_ref().is_some_and(|r| matches!(r.class.as_str(), "Attachment" | "Bone")) {
                continue;
            }
            if !in_world {
                continue; //(its particles go with it, below)
            }
            let (rotation, middle) = facing_and_place(scene, source.id);
            let size = if is_part { source.roblox.as_ref().and_then(|r| r.size).unwrap_or(source.transform.scale) } else { Vec3::ZERO };

            let emitter = self.emitters.entry(id).or_insert_with(|| {
                //(read at different moments, so a place's emitters don't all come due at once)
                Emitter { settings: Vec::new(), read: f32::MIN, due: Vec::new(), particles: Vec::new(), last: None, seen: true }
            });
            emitter.seen = true;
            if self.changes.contains(&id) || time - emitter.read > READ_AGAIN || time < emitter.read {
                emitter.read = if emitter.read == f32::MIN { time - (id % 16) as f32 / 16.0 * READ_AGAIN } else { time };
                emitter.settings = Settings::of(entity, project);
                emitter.due.resize(emitter.settings.len(), 0.0);
                emitter.particles.resize_with(emitter.settings.len(), Vec::new);
            }
            let (last_rotation, last_middle) = emitter.last.replace((rotation, middle)).unwrap_or((rotation, middle));
            let moving = if dt > 1e-5 { (middle - last_middle) / dt } else { Vec3::ZERO };
            let bursts: usize = self.bursts.iter().filter(|(e, n)| *e == id && *n != CLEAR).map(|(_, n)| *n as usize).sum();
            for (k, settings) in emitter.settings.iter().enumerate() {
                let particles = &mut emitter.particles[k];
                if clear {
                    count -= particles.len();
                    particles.clear();
                }
                let step = dt * settings.time_scale.max(0.0);
                let wind = if settings.wind && settings.drag > 0.0 { *wind.get_or_insert_with(|| global_wind(scene)) } else { Vec3::ZERO };
                let before = particles.len();
                particles.retain_mut(|p| p.step(settings, step, rotation, wind));

                //new ones
                if settings.enabled {
                    emitter.due[k] += settings.rate.clamp(0.0, MAX_RATE) * step;
                }
                let steady = emitter.due[k].floor();
                emitter.due[k] -= steady;
                let steady = steady as usize;
                count = count + particles.len() - before;
                //how far off they'd still be big enough to see: no need to make any farther than that
                let reach = settings.size.most() * 2.0 * view.pixels / 1.5 * 1.3;
                for i in 0..steady + bursts {
                    if particles.len() >= MAX_EACH || (count >= MAX_PARTICLES && particles.len() >= ALWAYS_EACH) {
                        break;
                    }
                    //those of a steady stream left at different moments since the last frame
                    let ago = if i < steady { (i as f32 + unit()) / steady as f32 } else { 0.0 };
                    let from = (last_rotation.slerp(rotation, 1.0 - ago), last_middle.lerp(middle, 1.0 - ago));
                    let Some(mut p) = settings.spawn(from, size, moving) else { break };
                    let at = if settings.locked { from.0 * p.position + from.1 } else { p.position };
                    if at.distance_squared(view.eye) > reach * reach {
                        continue;
                    }
                    if p.step(settings, ago * step, rotation, wind) {
                        particles.push(p);
                        count += 1;
                    }
                }
                let picture = settings.texture.as_ref().and_then(|t| self.pictures.load(engine, project, t));
                draw(engine, settings, particles, picture, (rotation, middle), &view);
            }
        }
        self.list = list;
        self.bursts.clear();
        self.changes.clear();
        self.ribbons.finish();
        //emitters gone from the scene take their particles with them
        self.emitters.retain(|_, e| e.seen);
    }

    /// Takes everything away (leaving Play): effects start afresh next time.
    pub fn clear(&mut self, engine: &mut w::Engine) {
        engine.effects.clear();
        self.emitters.clear();
        self.ribbons = Ribbons::default();
        self.bursts.clear();
        self.changes.clear();
        self.list_checked = None;
    }
}

/// Which way an entity faces and where it is. (Its matrix has its parents' stretching in it, which
/// skews the turned ones: the turns alone are multiplied up instead.)
pub fn facing_and_place(scene: &Scene, id: EntityId) -> (Quat, Vec3) {
    let mut rotation = Quat::IDENTITY;
    let mut at = scene.get(id);
    while let Some(e) = at {
        rotation = e.transform.quat() * rotation;
        at = e.parent.and_then(|p| scene.get(p));
    }
    (rotation.normalize(), scene.world_matrix(id).w_axis.truncate())
}

fn in_workspace(scene: &Scene, id: EntityId) -> bool {
    let mut at = scene.get(id).and_then(|e| e.parent);
    while let Some(p) = at {
        let Some(e) = scene.get(p) else { return false };
        match e.roblox.as_ref().map(|r| r.class.as_str()) {
            Some("Workspace") => return true,
            Some("ReplicatedStorage" | "ServerStorage" | "StarterGui" | "StarterPack" | "StarterPlayer" | "Lighting") => return false,
            _ => {}
        }
        if e.parent.is_none() {
            //imported places keep the world's parts under a "Workspace" folder
            return e.name == "Workspace";
        }
        at = e.parent;
    }
    false
}

fn global_wind(scene: &Scene) -> Vec3 {
    let workspace = scene.entities.iter().find_map(|e| e.roblox.as_ref().filter(|r| r.class == "Workspace"));
    vector(workspace.and_then(|r| r.props.get("GlobalWind"))).unwrap_or(Vec3::ZERO)
}

/// A quick random number in 0..1 (looks random; nothing depends on it being good).
fn unit() -> f32 {
    (random_bits() >> 8) as f32 / (1u32 << 24) as f32
}

fn random_bits() -> u32 {
    use std::cell::Cell;
    thread_local!(static STATE: Cell<u64> = const { Cell::new(0x9E37_79B9_7F4A_7C15) });
    STATE.with(|s| {
        let mut x = s.get();
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        s.set(x);
        (x >> 32) as u32
    })
}

/// Always the same number in 0..1 for the same two.
fn hashed(seed: u32, which: u32) -> f32 {
    let mut x = seed ^ which.wrapping_mul(0x9E37_79B9);
    x = (x ^ (x >> 16)).wrapping_mul(0x45D9_F3B);
    x = (x ^ (x >> 16)).wrapping_mul(0x45D9_F3B);
    ((x ^ (x >> 16)) >> 8) as f32 / (1u32 << 24) as f32
}

fn random(range: (f32, f32)) -> f32 {
    range.0 + (range.1 - range.0) * unit()
}

impl Curve {
    fn flat(value: f32) -> Self {
        Self(vec![(0.0, value, 0.0)])
    }

    fn keys(keys: &[(f32, f32)]) -> Self {
        Self(keys.iter().map(|k| (k.0, k.1, 0.0)).collect())
    }

    fn scaled(mut self, by: f32) -> Self {
        for k in &mut self.0 {
            (k.1, k.2) = (k.1 * by, k.2 * by);
        }
        self
    }

    fn most(&self) -> f32 {
        self.0.iter().map(|k| k.1 + k.2).fold(0.0, f32::max)
    }

    fn is_zero(&self) -> bool {
        self.0.iter().all(|k| k.1 == 0.0 && k.2 == 0.0)
    }

    /// Its value at `t` (0..1).
    pub fn at(&self, t: f32) -> f32 {
        self.at_with(t, |_, k| k.1)
    }

    /// The same for one particle: each keypoint is off by its own random part of the envelope.
    fn varied(&self, t: f32, seed: u32) -> f32 {
        self.at_with(t, |i, k| if k.2 == 0.0 { k.1 } else { k.1 + k.2 * (hashed(seed, i as u32) * 2.0 - 1.0) })
    }

    fn at_with(&self, t: f32, value: impl Fn(usize, &(f32, f32, f32)) -> f32) -> f32 {
        let keys = &self.0;
        let Some(next) = keys.iter().position(|k| t <= k.0) else {
            return keys.last().map_or(0.0, |k| value(keys.len() - 1, k));
        };
        if next == 0 {
            return value(0, &keys[0]);
        }
        let (a, b) = (&keys[next - 1], &keys[next]);
        let f = (t - a.0) / (b.0 - a.0).max(1e-6);
        let (from, to) = (value(next - 1, a), value(next, b));
        from + (to - from) * f
    }
}

/// A ColorSequence at `t` (0..1).
pub fn colour_at(keys: &[(f32, Vec3)], t: f32) -> Vec3 {
    let Some(next) = keys.iter().position(|k| t <= k.0) else {
        return keys.last().map_or(Vec3::ONE, |k| k.1);
    };
    if next == 0 {
        return keys[0].1;
    }
    let (a, b) = (keys[next - 1], keys[next]);
    a.1.lerp(b.1, (t - a.0) / (b.0 - a.0).max(1e-6))
}

impl Particle {
    /// Moves on by `step` seconds; false once it's too old. `rotation` is the emitter's now.
    fn step(&mut self, s: &Settings, step: f32, rotation: Quat, wind: Vec3) -> bool {
        self.age += step;
        if self.age >= self.life {
            return false;
        }
        let (mut pull, mut wind) = (s.acceleration, wind);
        if s.locked {
            //which way is down, for something that turns with its part
            let back = rotation.inverse();
            (pull, wind) = (back * pull, back * wind);
        }
        self.velocity += pull * step;
        if s.drag != 0.0 {
            //Drag is how many times a second it halves
            self.velocity = wind + (self.velocity - wind) * (-s.drag * step).exp2();
        }
        self.position += self.velocity * step;
        self.rotation += self.spin * step;
        true
    }
}

impl Settings {
    /// A new particle from an emitter there, `size` big, itself moving at `moving`. None if they'd
    /// not live at all.
    fn spawn(&self, (rotation, middle): (Quat, Vec3), size: Vec3, moving: Vec3) -> Option<Particle> {
        let life = random(self.lifetime);
        if life <= 0.0 {
            return None;
        }
        //the face it comes out of, and the two ways along that face
        let (normal, a, b) = match self.direction {
            0 => (Vec3::X, Vec3::Y, Vec3::Z),
            1 => (Vec3::Y, Vec3::X, Vec3::Z),
            2 => (Vec3::Z, Vec3::X, Vec3::Y),
            3 => (Vec3::NEG_X, Vec3::Y, Vec3::Z),
            4 => (Vec3::NEG_Y, Vec3::X, Vec3::Z),
            _ => (Vec3::NEG_Z, Vec3::X, Vec3::Y),
        };
        let around = unit() * std::f32::consts::TAU;
        let ring = a * around.cos() + b * around.sin();
        let (place, mut direction) = match self.form {
            Form::Box => {
                let depth = if self.surface { 0.5 } else { unit() - 0.5 };
                (normal * depth + a * (unit() - 0.5) + b * (unit() - 0.5), normal)
            }
            Form::Sphere => {
                //ShapePartial: how far down from the pole it goes
                let lowest = (self.partial.clamp(0.0, 1.0) * std::f32::consts::PI).cos();
                let height = random((lowest, 1.0));
                let d = normal * height + ring * (1.0 - height * height).max(0.0).sqrt();
                (d * if self.surface { 0.5 } else { unit().cbrt() * 0.5 }, d)
            }
            Form::Cylinder => {
                //ShapePartial: how wide the far end is
                let height = unit();
                let radius = 1.0 + (self.partial.clamp(0.0, 1.0) - 1.0) * height;
                let out = if self.surface { 0.5 } else { unit().sqrt() * 0.5 };
                (normal * (height - 0.5) + ring * radius * out, ring)
            }
            Form::Disc => {
                //ShapePartial: how big the hole in it is
                let hole = self.partial.clamp(0.0, 1.0);
                let out = if self.surface { 1.0 } else { random((hole * hole, 1.0)).sqrt() };
                (ring * out * 0.5, normal)
            }
        };
        if self.inward && (!self.outward || unit() < 0.5) {
            direction = -direction;
        }
        //off that by up to SpreadAngle, each way
        if self.spread != Vec2::ZERO {
            let side = direction.cross(if direction.cross(a).length_squared() > 0.1 { a } else { b }).normalize();
            let other = side.cross(direction);
            let (x, y) = (random((-self.spread.x, self.spread.x)), random((-self.spread.y, self.spread.y)));
            direction = Quat::from_axis_angle(side, x.to_radians()) * Quat::from_axis_angle(other, y.to_radians()) * direction;
        }
        let (mut position, mut velocity) = (place * size, direction * random(self.speed));
        if !self.locked {
            position = middle + rotation * position;
            velocity = rotation * velocity + moving * self.inheritance;
        }
        Some(Particle {
            position,
            velocity,
            age: 0.0,
            life,
            rotation: random(self.rotation),
            spin: random(self.spin),
            framerate: random(self.framerate),
            seed: random_bits(),
        })
    }

    /// Which flipbook picture a particle shows, the one after it, and how far that has come in.
    fn pictures(&self, p: &Particle) -> (u32, u32, f32) {
        let count = self.grid.0 * self.grid.1;
        if count <= 1 {
            return (0, 0, 0.0);
        }
        let start = if self.start_random { (hashed(p.seed, 101) * count as f32) as u32 } else { 0 };
        let at = match self.flip {
            Flip::OneShot => p.age / p.life * count as f32,
            _ => p.age * p.framerate,
        }
        .max(0.0);
        let step = at.floor() as u32;
        let show = |step: u32| match self.flip {
            Flip::OneShot => (start + step).min(count - 1),
            Flip::Loop => (start + step) % count,
            Flip::PingPong => {
                let there = (start + step) % (2 * count - 2).max(1);
                if there < count { there } else { 2 * count - 2 - there }
            }
            Flip::Random => (hashed(p.seed, 200 + step) * count as f32) as u32 % count,
        };
        (show(step), show(step + 1), if self.blend_frames { at.fract() } else { 0.0 })
    }
}

/// Hands an emitter's particles to the engine.
fn draw(engine: &mut w::Engine, s: &Settings, particles: &mut [Particle], picture: Option<(w::TextureId, Vec2)>, (rotation, middle): (Quat, Vec3), view: &View) {
    if particles.is_empty() || (s.texture.is_some() && picture.is_none()) {
        return;
    }
    let place = |p: &Particle| if s.locked { middle + rotation * p.position } else { p.position };
    //nearer ones over farther ones (it makes no difference to light that's only added, nor anyone
    //could tell among thousands)
    if s.emission < 1.0 && particles.len() <= 1500 {
        particles.sort_by(|a, b| place(b).distance_squared(view.eye).total_cmp(&place(a).distance_squared(view.eye)));
    }
    let centre = particles.iter().map(&place).sum::<Vec3>() / particles.len() as f32;
    let (texture, pixels) = picture.unwrap_or((engine.white_texture(), Vec2::ONE));
    let effects = &mut engine.effects;
    effects.begin(texture, centre);

    let cell = Vec2::ONE / Vec2::new(s.grid.0 as f32, s.grid.1 as f32);
    //not quite to the picture's edge, where the next one (or its other side) would show through
    let margin = (0.5 / pixels).min(cell * 0.25);
    let corner_uvs = |n: u32| {
        let (column, row) = (n % s.grid.0, n / s.grid.0);
        let low = Vec2::new(column as f32, (s.grid.1 - 1 - row) as f32) * cell + margin;
        let high = low + cell - margin * 2.0;
        [[low.x, low.y], [high.x, low.y], [high.x, high.y], [low.x, high.y]]
    };
    let squashed = !s.squash.is_zero();
    let eroding = !s.erosion.is_zero();
    for p in particles {
        let t = p.age / p.life;
        //Roblox's Size is from the middle to the edge (the picture is twice that across)
        let size = s.size.varied(t, p.seed).max(0.0);
        let alpha = (1.0 - s.transparency.varied(t, p.seed ^ 0x55)).clamp(0.0, 1.0);
        let position = place(p);
        let to_eye = view.eye - position;
        let away = to_eye.length();
        let (mut wide, mut tall) = (size, size);
        if squashed {
            //taller and thinner the more it is, wider and flatter below 0
            let by = s.squash.varied(t, p.seed ^ 0xAA).clamp(-8.0, 8.0).exp2();
            (wide, tall) = (size / by, size * by);
        }
        let biggest = wide.max(tall);
        if alpha < 0.004 || biggest * 2.0 * view.pixels < 0.8 * away || to_eye.dot(view.forward) > biggest * 1.5 {
            continue; //can't be seen: clear, tiny, or behind the camera
        }
        let towards = to_eye / away.max(1e-4);
        let velocity = if s.locked { rotation * p.velocity } else { p.velocity };
        let (x, y) = match s.facing {
            Facing::CameraWorldUp => (Vec3::Y.cross(towards).try_normalize().unwrap_or(view.right), Vec3::Y),
            Facing::AlongVelocity if velocity.length_squared() > 1e-8 => {
                let x = velocity.normalize();
                (x, towards.cross(x).try_normalize().unwrap_or(view.up))
            }
            Facing::AcrossVelocity if velocity.length_squared() > 1e-8 => {
                let z = velocity.normalize();
                let x = Vec3::Y.cross(z).try_normalize().unwrap_or(Vec3::X);
                (x, z.cross(x))
            }
            _ => (view.right, view.up),
        };
        //clockwise by its rotation
        let (sin, cos) = p.rotation.to_radians().sin_cos();
        let (x, y) = ((x * cos - y * sin) * wide, (x * sin + y * cos) * tall);
        let colour = colour_at(&s.color, t) * s.brightness_on_screen();
        let (now, next, blend) = s.pictures(p);
        let (uvs, next_uvs) = (corner_uvs(now), corner_uvs(next));
        let erosion = if eroding { s.erosion.varied(t, p.seed ^ 0xFF).clamp(0.0, 1.0) } else { 0.0 };
        let places = [position - x - y, position + x - y, position + x + y, position - x + y];
        effects.quad(std::array::from_fn(|i| w::EffectVertex {
            position: places[i].to_array(),
            uv: uvs[i],
            next_uv: next_uvs[i],
            color: [colour.x, colour.y, colour.z, alpha],
            blend,
            emission: s.emission,
            influence: s.influence,
            nearer: s.z_offset,
            erosion,
        }));
    }
}

/// The numbers in an imported property ({"t": ..., "v": [...]}, or a plain number).
pub fn numbers(v: Option<&Value>) -> Vec<f32> {
    let list = |a: &Vec<Value>| a.iter().filter_map(Value::as_f64).map(|x| x as f32).collect();
    match v {
        Some(Value::Number(n)) => vec![n.as_f64().unwrap_or(0.0) as f32],
        Some(Value::Object(o)) => o.get("v").and_then(Value::as_array).map(list).unwrap_or_default(),
        Some(Value::Array(a)) => list(a),
        _ => Vec::new(),
    }
}

fn vector(v: Option<&Value>) -> Option<Vec3> {
    let n = numbers(v);
    (n.len() == 3).then(|| Vec3::from_slice(&n))
}

/// An instance's properties, with what Roblox takes for those that aren't there.
pub struct Props<'a>(pub &'a Entity);

impl Props<'_> {
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0.roblox.as_ref()?.props.get(key)
    }

    pub fn number(&self, key: &str, default: f32) -> f32 {
        numbers(self.get(key)).first().copied().unwrap_or(default)
    }

    pub fn flag(&self, key: &str, default: bool) -> bool {
        self.get(key).and_then(Value::as_bool).unwrap_or(default)
    }

    pub fn enabled(&self) -> bool {
        crate::constraints::enabled(self.0)
    }

    /// An enum item's name.
    pub fn item(&self, key: &str) -> &str {
        self.get(key).and_then(|v| v.get("v")).and_then(Value::as_str).unwrap_or("")
    }

    fn range(&self, key: &str, default: (f32, f32)) -> (f32, f32) {
        match numbers(self.get(key)).as_slice() {
            [one] => (*one, *one),
            [a, b, ..] => (*a, *b),
            _ => default,
        }
    }

    pub fn curve(&self, key: &str, default: f32) -> Curve {
        let n = numbers(self.get(key));
        match n.len() {
            0 => Curve::flat(default),
            1 | 2 => Curve::flat(n[0]),
            _ => Curve(n.chunks_exact(3).map(|k| (k[0], k[1], k[2])).collect()),
        }
    }

    /// A Color3 or ColorSequence.
    pub fn colours(&self, key: &str) -> Vec<(f32, Vec3)> {
        let n = numbers(self.get(key));
        match n.len() {
            0..3 => vec![(0.0, Vec3::ONE)],
            3 => vec![(0.0, Vec3::from_slice(&n))],
            _ => n.chunks_exact(4).map(|k| (k[0], Vec3::from_slice(&k[1..]))).collect(),
        }
    }

    /// How see-through a script made it for this player alone.
    pub fn local_clearness(&self) -> f32 {
        self.number("LocalTransparencyModifier", 0.0).clamp(0.0, 1.0)
    }
}

impl Settings {
    /// What an instance's properties make of it: one emitter, or the two a Fire is.
    fn of(entity: &Entity, project: &Path) -> Vec<Self> {
        let p = Props(entity);
        let built_in = |content: &str| {
            crate::looks::image_path(project, content).map(|file| file.to_string_lossy().into_owned())
        };
        let class = entity.roblox.as_ref().map_or("", |r| r.class.as_str());
        let mut all = match class {
            "Fire" => Self::fire(&p, built_in(FIRE), built_in(FIRE_SPARKS)),
            "Smoke" => vec![Self::smoke(&p, built_in(SMOKE))],
            "Sparkles" => vec![Self::sparkles(&p, built_in(SPARKLES))],
            _ => vec![Self::emitter(&p, Pictures::file(project, entity).or_else(|| {
                //(one whose Texture was cleared shows nothing but its colour)
                p.get("Texture").is_none().then(|| built_in(SPARKLES)).flatten()
            }))],
        };
        let hidden = p.local_clearness();
        for s in &mut all {
            s.enabled = p.enabled();
            s.time_scale = p.number("TimeScale", 1.0);
            if hidden > 0.0 {
                for k in &mut s.transparency.0 {
                    (k.1, k.2) = (1.0 - (1.0 - k.1) * (1.0 - hidden), k.2 * (1.0 - hidden));
                }
            }
        }
        all
    }

    fn emitter(p: &Props, texture: Option<String>) -> Self {
        let spread = numbers(p.get("SpreadAngle"));
        let in_out = p.item("ShapeInOut");
        let grid = match p.item("FlipbookLayout") {
            "Grid2x2" => (2, 2),
            "Grid4x4" => (4, 4),
            "Grid8x8" => (8, 8),
            "Custom" => (p.number("FlipbookSizeX", 1.0).clamp(1.0, 64.0) as u32, p.number("FlipbookSizeY", 1.0).clamp(1.0, 64.0) as u32),
            _ => (1, 1),
        };
        let (slow, fast) = p.range("FlipbookFramerate", (1.0, 1.0));
        Settings {
            rate: p.number("Rate", 20.0),
            lifetime: p.range("Lifetime", (5.0, 10.0)),
            speed: p.range("Speed", (5.0, 5.0)),
            spread: if spread.len() == 2 { Vec2::from_slice(&spread) } else { Vec2::ZERO },
            acceleration: vector(p.get("Acceleration")).unwrap_or(Vec3::ZERO),
            drag: p.number("Drag", 0.0),
            wind: p.flag("WindAffectsDrag", false),
            inheritance: p.number("VelocityInheritance", 0.0),
            size: p.curve("Size", 1.0),
            squash: p.curve("Squash", 0.0),
            transparency: p.curve("Transparency", 0.0),
            erosion: p.curve("AlphaErosion", 0.0),
            color: p.colours("Color"),
            rotation: p.range("Rotation", (0.0, 0.0)),
            spin: p.range("RotSpeed", (0.0, 0.0)),
            brightness: p.number("Brightness", 1.0),
            emission: p.number("LightEmission", 0.0).clamp(0.0, 1.0),
            influence: p.number("LightInfluence", 0.0).clamp(0.0, 1.0),
            z_offset: p.number("ZOffset", 0.0),
            facing: match p.item("Orientation") {
                "FacingCameraWorldUp" => Facing::CameraWorldUp,
                "VelocityParallel" => Facing::AlongVelocity,
                "VelocityPerpendicular" => Facing::AcrossVelocity,
                _ => Facing::Camera,
            },
            direction: match p.item("EmissionDirection") {
                "Right" => 0,
                "Back" => 2,
                "Left" => 3,
                "Bottom" => 4,
                "Front" => 5,
                _ => 1,
            },
            form: match p.item("Shape") {
                "Sphere" => Form::Sphere,
                "Cylinder" => Form::Cylinder,
                "Disc" => Form::Disc,
                _ => Form::Box,
            },
            surface: p.item("ShapeStyle") == "Surface",
            inward: matches!(in_out, "Inward" | "InAndOut"),
            outward: in_out != "Inward",
            partial: p.number("ShapePartial", 1.0),
            locked: p.flag("LockedToPart", false),
            grid,
            flip: match p.item("FlipbookMode") {
                "OneShot" => Flip::OneShot,
                "PingPong" => Flip::PingPong,
                "Random" => Flip::Random,
                _ => Flip::Loop,
            },
            framerate: (slow.clamp(0.0, 30.0), fast.clamp(0.0, 30.0)),
            start_random: p.flag("FlipbookStartRandom", false),
            blend_frames: p.flag("FlipbookBlendFrames", true),
            texture,
            enabled: true,
            time_scale: 1.0,
        }
    }

    /// An emitter with nothing set, to build the older effects from.
    fn plain(texture: Option<String>) -> Self {
        Self { texture, ..Self::emitter(&Props(&Entity::default()), None) }
    }

    fn fire(p: &Props, flames: Option<String>, sparks: Option<String>) -> Vec<Self> {
        let size = p.number("Size", 5.0).clamp(2.0, 30.0);
        let heat = p.number("Heat", 9.0).clamp(-25.0, 25.0);
        let colour = |key: &str, default: Vec3| vec![(0.0, vector(p.get(key)).unwrap_or(default))];
        let fire = Settings {
            rate: 35.0,
            lifetime: (0.8, 1.4),
            speed: (heat * 0.55, heat * 0.75),
            spread: Vec2::splat(10.0),
            size: Curve::keys(&[(0.0, 0.2), (0.2, 0.42), (1.0, 0.05)]).scaled(size),
            transparency: Curve::keys(&[(0.0, 1.0), (0.12, 0.35), (0.6, 0.5), (1.0, 1.0)]),
            color: colour("Color", Vec3::new(0.925, 0.545, 0.275)),
            rotation: (0.0, 360.0),
            spin: (-90.0, 90.0),
            emission: 0.85,
            brightness: 8.0, //(the picture is dark smoke, which only its light makes fire)
            ..Self::plain(flames)
        };
        let inner = Settings {
            rate: 30.0,
            lifetime: (0.4, 0.9),
            speed: (heat * 0.7, heat),
            acceleration: Vec3::Y * heat * 0.5,
            size: Curve::keys(&[(0.0, 0.16), (0.3, 0.24), (1.0, 0.02)]).scaled(size),
            transparency: Curve::keys(&[(0.0, 1.0), (0.15, 0.2), (1.0, 1.0)]),
            color: colour("SecondaryColor", Vec3::new(0.545, 0.314, 0.216)),
            emission: 1.0,
            z_offset: 0.1,
            ..fire.clone()
        };
        vec![fire, Settings { texture: sparks, ..inner }]
    }

    fn smoke(p: &Props, texture: Option<String>) -> Self {
        let size = p.number("Size", 1.0).clamp(0.1, 100.0);
        let rise = p.number("RiseVelocity", 1.0).clamp(-25.0, 25.0);
        let thin = 1.0 - p.number("Opacity", 0.5).clamp(0.0, 1.0) * 0.8;
        Settings {
            rate: 8.0,
            lifetime: (4.0, 6.0),
            speed: (rise * 0.8, rise * 1.2),
            spread: Vec2::splat(12.0),
            size: Curve::keys(&[(0.0, 0.5), (1.0, 2.2)]).scaled(size),
            transparency: Curve::keys(&[(0.0, 1.0), (0.1, thin), (0.5, (1.0 + thin) / 2.0), (1.0, 1.0)]),
            color: p.colours("Color"),
            rotation: (0.0, 360.0),
            spin: (-25.0, 25.0),
            influence: 1.0,
            ..Self::plain(texture)
        }
    }

    fn sparkles(p: &Props, texture: Option<String>) -> Self {
        let colour = vector(p.get("SparkleColor").or_else(|| p.get("Color"))).unwrap_or(Vec3::new(0.565, 0.098, 1.0));
        Settings {
            rate: 30.0,
            lifetime: (0.8, 1.5),
            speed: (3.0, 6.0),
            spread: Vec2::splat(180.0),
            acceleration: Vec3::NEG_Y * 4.0,
            size: Curve::keys(&[(0.0, 0.0), (0.2, 0.35), (1.0, 0.0)]),
            transparency: Curve::keys(&[(0.0, 0.0), (0.7, 0.1), (1.0, 1.0)]),
            //a faint hint of green, then red, over a sparkle's life
            color: vec![(0.0, colour), (0.4, colour * Vec3::new(0.85, 1.0, 0.85)), (1.0, colour * Vec3::new(1.0, 0.85, 0.85))],
            rotation: (0.0, 360.0),
            spin: (-120.0, 120.0),
            emission: 0.8,
            ..Self::plain(texture)
        }
    }

    /// Brightness counts for as much as the scene's own light doesn't. It scales light, and
    /// colours are sRGB until the engine draws them.
    fn brightness_on_screen(&self) -> f32 {
        brightness_on_screen(self.brightness, self.influence)
    }
}

pub fn brightness_on_screen(brightness: f32, influence: f32) -> f32 {
    let brightness = brightness.max(0.0);
    if brightness == 1.0 {
        return 1.0;
    }
    (brightness + (1.0 - brightness) * influence).powf(1.0 / 2.2)
}

impl View {
    pub fn new(engine: &w::Engine, camera: &crate::gui::CameraInfo) -> Self {
        let right = camera.forward.cross(camera.up).normalize_or(Vec3::X);
        let up = right.cross(camera.forward).normalize_or(Vec3::Y);
        let pixels = match engine.camera.orthographic {
            Some(_) => 1e9, //nothing gets smaller with distance
            None => camera.view.y * 0.5 / (engine.camera.fov.to_radians() * 0.5).tan().max(1e-4),
        };
        Self { eye: camera.position, forward: camera.forward, right, up, pixels }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::RobloxData;
    use serde_json::json;

    fn effect(class: &str, parent: EntityId, props: Value) -> Entity {
        let props = props.as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        Entity { name: class.into(), parent: Some(parent), roblox: Some(RobloxData { class: class.into(), props, ..Default::default() }), ..Default::default() }
    }

    fn item(name: &str) -> Value {
        json!({"t": "Enum", "v": name})
    }

    fn of(props: Value) -> Settings {
        Settings::of(&effect("ParticleEmitter", 0, props), Path::new("/nowhere")).remove(0)
    }

    #[test]
    fn sequences() {
        let keys = Curve::keys(&[(0.0, 1.0), (1.0, 3.0)]);
        assert_eq!(keys.at(0.5), 2.0);
        assert_eq!(keys.at(2.0), 3.0);
        let s = of(json!({"Size": {"t": "NumberSequence", "v": [0.0, 1.0, 0.5, 1.0, 1.0, 0.5]}, "Lifetime": {"t": "NumberRange", "v": [0.5, 0.9]}}));
        assert_eq!(s.lifetime, (0.5, 0.9));
        //each particle its own size within the envelope, and always the same one
        let sizes: Vec<f32> = (0..200).map(|seed| s.size.varied(0.0, seed)).collect();
        assert!(sizes.iter().all(|s| (0.5..=1.5).contains(s)));
        assert!(sizes.iter().any(|s| *s < 0.7) && sizes.iter().any(|s| *s > 1.3));
        assert_eq!(s.size.varied(0.0, 7), s.size.varied(0.0, 7));
    }

    #[test]
    fn shapes() {
        let size = Vec3::new(2.0, 4.0, 6.0);
        let spawn = |s: &Settings| s.spawn((Quat::IDENTITY, Vec3::ZERO), size, Vec3::ZERO).unwrap();
        for (form, style) in [("Box", "Volume"), ("Box", "Surface"), ("Sphere", "Volume"), ("Sphere", "Surface"), ("Cylinder", "Volume"), ("Cylinder", "Surface"), ("Disc", "Volume"), ("Disc", "Surface")] {
            let s = of(json!({"Shape": item(form), "ShapeStyle": item(style), "Speed": 1.0}));
            for _ in 0..200 {
                let p = spawn(&s);
                let at = p.position / (size * 0.5);
                assert!(at.abs().max_element() <= 1.001, "{form} {at}");
                assert!((p.velocity.length() - 1.0).abs() < 1e-3);
                match (form, style) {
                    ("Box", "Surface") => assert!((at.y - 1.0).abs() < 1e-3),
                    ("Sphere", "Surface") => assert!((at.length() - 1.0).abs() < 1e-3),
                    ("Cylinder", "Surface") => assert!((at.with_y(0.0).length() - 1.0).abs() < 1e-3),
                    ("Disc", _) => assert!(at.y.abs() < 1e-3),
                    _ => {}
                }
            }
        }
        //half a sphere stays on its own side; inward comes back in
        let s = of(json!({"Shape": item("Sphere"), "ShapePartial": 0.5, "ShapeInOut": item("Inward")}));
        for _ in 0..100 {
            let p = spawn(&s);
            assert!(p.position.y >= -1e-3 && p.velocity.dot(p.position) <= 0.0);
        }
    }

    #[test]
    fn flipbooks() {
        let s = of(json!({"FlipbookLayout": item("Grid2x2"), "FlipbookMode": item("PingPong"), "FlipbookFramerate": 10.0}));
        let mut p = s.spawn((Quat::IDENTITY, Vec3::ZERO), Vec3::ZERO, Vec3::ZERO).unwrap();
        let mut shown = |age: f32| { p.age = age; s.pictures(&p) };
        assert_eq!((0..8).map(|i| shown(i as f32 * 0.1 + 0.01).0).collect::<Vec<_>>(), [0, 1, 2, 3, 2, 1, 0, 1]);
        let (now, next, blend) = shown(0.15);
        assert!((now, next) == (1, 2) && (blend - 0.5).abs() < 1e-3);
    }

    #[test]
    fn locked_particles_turn_with_their_part() {
        let s = of(json!({"LockedToPart": true, "Speed": 1.0, "Acceleration": {"t": "Vector3", "v": [0.0, -2.0, 0.0]}}));
        let mut p = s.spawn((Quat::IDENTITY, Vec3::ZERO), Vec3::ZERO, Vec3::ZERO).unwrap();
        assert_eq!(p.velocity, Vec3::Y);
        //upside down, gravity still pulls down in the world: up, for it
        let turned = Quat::from_rotation_z(std::f32::consts::PI);
        p.step(&s, 1.0, turned, Vec3::ZERO);
        assert!((p.velocity - Vec3::Y * 3.0).length() < 1e-4);
    }

}
