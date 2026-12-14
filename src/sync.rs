//! Keeps the engine's objects matching a `Scene`. The engine can't remove objects, so ones that
//! aren't needed any more are hidden and handed out again to the next entity with the same mesh.

use std::collections::HashMap;
use std::path::Path;

use glam::{Mat4, Vec3, Vec4};
use mobius_game_engine as w;

use crate::scripting::kin::{Kin, Kind};
use crate::scene::{sun_at, Entity, EntityId, LightKind, Mode, Scene, Shading, Shape, ToneMapping};

/// How near a 3D camera sees, in studs. The depth buffer's precision far away is in proportion to
/// this: at 0.1 surfaces 0.02 apart (a road's painted lines) flicker from about 130 studs on.
pub const NEAR: f32 = 0.5;
/// The same in first person, where things are held right in front of the camera.
pub const NEAR_FIRST_PERSON: f32 = 0.1;
/// As far out as that's moved when there's nothing near the camera.
const NEAR_CLEAR: f32 = 2.0;

pub mod clothes;
pub mod extras;
mod streaming;

#[derive(Default)]
pub struct Sync {
    objects: HashMap<EntityId, Shown, IdHash>,
    free: HashMap<String, Vec<w::ObjectId>>,
    lights: HashMap<EntityId, w::ObjectId>,
    free_lights: Vec<w::ObjectId>,
    /// Path -> the texture loaded smooth and pixel-art (looked up by &str: no string made per frame).
    textures: HashMap<String, [Option<Option<w::TextureId>>; 2]>,
    failed_meshes: HashMap<String, ()>,
    /// One mesh per shape or model, shared by every object using it (so they draw together).
    meshes: HashMap<String, w::MeshId>,
    /// The sky last made: whether there is one, and where its sun was (rounded).
    sky: Option<(bool, [i32; 3], Option<std::path::PathBuf>)>,
    /// Problems to show in the console (a missing texture, a broken model...).
    pub errors: Vec<String>,
    /// The scene revision last copied to the engine: when it hasn't changed, neither has
    /// anything to copy, and the frame skips the work.
    shown: Option<u64>,
    /// How many times the objects were copied over (for the test harness).
    pub full_updates: u64,
    /// How much of the scene's `edits` has been copied, and what's in what.
    seen: (u64, usize),
    kin: Kin,
    /// Where everything with something in it was.
    holders: HashMap<EntityId, (Mat4, bool)>,
    /// Whose mesh isn't there yet.
    waiting: Vec<EntityId>,
    /// What moved, or came into sight, since the clearance was found.
    loose: std::collections::HashSet<EntityId>,
    /// Only what's near is shown, where the place says so (not while it's being edited).
    pub streams: bool,
    streaming: streaming::Streaming,
    solids: crate::solids::Solids,
    clearance: crate::clearance::Clearance,
    grass: crate::grass::Grass,
    avatars: crate::avatar::Avatars,
    bending: crate::bending::Bending,
    /// The scene's Bones, and Humanoids.
    bones: Kind,
    humanoids: Kind,
    /// The scene's Highlights, force fields and clothes.
    extras: Kind,
    /// The terrain's meshes made while playing (see `ground`), as each was last copied over.
    made: HashMap<String, u64>,
    /// The same for the pictures scripts draw.
    drawn: HashMap<String, u64>,
    clothes: clothes::Clothes,
}

/// An entity's engine object: its mesh's key, and what it was last given, so an entity that
/// didn't move or change its pictures costs next to nothing when the scene is copied over again
/// (most of them, most frames).
struct Shown {
    key: String,
    id: w::ObjectId,
    world: Option<Mat4>,
    texture: Option<(Option<String>, bool, w::TextureId)>,
    /// Its normal, roughness and metal pictures.
    maps: [Option<(Option<String>, Option<w::TextureId>)>; 3],
    /// A block that can't be seen into (so only its near sides need drawing when it's see-through).
    closed: bool,
    /// The copy that last moved it, or made it show.
    moved: u64,
    /// The copy (`Sync::full_updates`) that last found its entity: any not found is let go.
    pass: u64,
}

/// Hashing for entity ids (plain numbers): a multiply, rather than SipHash's many rounds, as
/// the objects are looked up thousands of times a frame.
#[derive(Default, Clone, Copy)]
pub struct IdHasher(u64);
impl std::hash::Hasher for IdHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0.rotate_left(5) ^ b as u64).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
        }
    }
    fn write_u64(&mut self, n: u64) {
        self.0 = (n ^ (n >> 29)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
}
pub type IdHash = std::hash::BuildHasherDefault<IdHasher>;

fn mesh_key(shape: &Shape) -> Option<String> {
    match shape {
        Shape::None => None,
        Shape::Primitive(p) => Some(format!("primitive:{p}")),
        Shape::Model(path) => Some(format!("model:{path}")),
    }
}

/// Whether `shape` is the mesh `mesh_key` called `key` (without making a new string every frame).
fn same_mesh(shape: &Shape, key: &str) -> bool {
    match shape {
        Shape::None => false,
        Shape::Primitive(p) => key.strip_prefix("primitive:") == Some(p.as_str()),
        Shape::Model(path) => key.strip_prefix("model:") == Some(path.as_str()),
    }
}

/// The direction an entity faces: its -Z axis, like cameras.
pub fn forward(world: Mat4) -> Vec3 {
    world.transform_vector3(Vec3::NEG_Z).normalize_or(Vec3::NEG_Z)
}

/// Where the time of day puts the sun, if the scene's Lighting drives it.
fn sun(scene: &Scene) -> Option<(Vec3, f32)> {
    let s = &scene.settings;
    (s.sun_from_time && s.mode == Mode::ThreeD).then(|| sun_at(s.time_of_day, s.latitude))
}

/// A sky for the sun going this way: blue by day, orange around sunrise and sunset, dark at night.
fn sky_for(sun_direction: Vec3) -> w::Sky {
    let day = w::Sky { sun_direction, ..Default::default() };
    let height = -sun_direction.y;
    let dusk = (1.0 - (height - 0.02).abs() / 0.25).clamp(0.0, 1.0);
    let light = ((height + 0.12) / 0.3).clamp(0.0, 1.0);
    let mix = |a: Vec3, b: Vec3, t: f32| a.lerp(b, t);
    let night = |c: Vec3| c * 0.04 + Vec3::new(0.005, 0.008, 0.02);
    w::Sky {
        zenith: mix(night(day.zenith), mix(day.zenith, Vec3::new(0.25, 0.3, 0.6), dusk * 0.6), light),
        horizon: mix(night(day.horizon), mix(day.horizon, Vec3::new(1.0, 0.5, 0.25), dusk), light),
        ground: mix(night(day.ground), day.ground, light),
        sun_color: if height > -0.02 { mix(day.sun_color, Vec3::new(40.0, 20.0, 8.0), dusk) } else { Vec3::ZERO },
        ..day
    }
}

impl Sync {
    pub fn texture(&mut self, engine: &mut w::Engine, project: &Path, path: &str, pixel_art: bool) -> Option<w::TextureId> {
        Self::load_texture(&mut self.textures, &mut self.errors, engine, project, path, pixel_art)
    }

    /// `texture`, with only the parts of `Sync` it uses (so it can run while an object is borrowed).
    fn load_texture(textures: &mut HashMap<String, [Option<Option<w::TextureId>>; 2]>, errors: &mut Vec<String>, engine: &mut w::Engine, project: &Path, path: &str, pixel_art: bool) -> Option<w::TextureId> {
        if let Some(Some(t)) = textures.get(path).map(|t| t[pixel_art as usize]) {
            return t;
        }
        if path.starts_with(crate::pixels::NAME) {
            let image = crate::pixels::all().get(path)?.clone();
            let id = engine.add_texture_rgba(image.size.x as u32, image.size.y as u32, &image.pixels, pixel_art).ok();
            textures.entry(path.to_string()).or_default()[pixel_art as usize] = Some(id);
            return id;
        }
        let full = project.join(path);
        let loaded = std::fs::read(&full)
            .map_err(|e| e.to_string())
            .and_then(|bytes| engine.add_texture_png(&bytes, path, pixel_art));
        let id = match loaded {
            Ok(id) => Some(id),
            Err(e) => {
                errors.push(format!("Couldn't load texture {path}: {e}"));
                None
            }
        };
        textures.entry(path.to_string()).or_default()[pixel_art as usize] = Some(id);
        id
    }

    /// Shows a model file as this mesh, whatever the file has (or if there's no file yet): for
    /// terrain while it's being painted.
    pub fn set_mesh(&mut self, engine: &mut w::Engine, path: &str, vertices: Vec<w::Vertex>, indices: Vec<u32>) -> Result<(), String> {
        let Some(key) = mesh_key(&Shape::Model(path.to_string())) else { return Ok(()) };
        match self.meshes.get(&key) {
            Some(&mesh) => engine.update_mesh(mesh, &vertices, &indices),
            None => {
                let mesh = engine.add_mesh(w::MeshSource::Custom(vertices, indices))?;
                self.meshes.insert(key.to_string(), mesh);
                Ok(())
            }
        }
    }

    /// A shape's mesh (None: it has none, or it couldn't be read, which is said once).
    fn mesh(&mut self, engine: &mut w::Engine, project: &Path, shape: &Shape) -> Option<w::MeshId> {
        let key = mesh_key(shape)?;
        if let Some(mesh) = self.meshes.get(&key) {
            return Some(*mesh);
        }
        if self.failed_meshes.contains_key(&key) {
            return None;
        }
        let made = match shape {
            Shape::None => return None,
            Shape::Primitive(p) => match crate::shapes::mesh(p) {
                Some(mesh) => engine.add_mesh(mesh),
                None => Err(format!("Unknown shape {p:?}")),
            },
            Shape::Model(path) if path.starts_with(crate::ground::MADE) => {
                let made = crate::terrain::made(path)?;
                self.made.insert(path.clone(), made.version);
                let (vertices, indices) = made.mesh.vertices();
                engine.add_mesh(w::MeshSource::Custom(vertices, indices))
            }
            Shape::Model(path) => engine.add_mesh(project.join(path).to_string_lossy().as_ref()),
        };
        match made {
            Ok(mesh) => {
                self.meshes.insert(key, mesh);
                Some(mesh)
            }
            Err(e) => {
                self.errors.push(e);
                self.failed_meshes.insert(key, ());
                None
            }
        }
    }

    fn take_object(&mut self, engine: &mut w::Engine, project: &Path, key: &str, shape: &Shape) -> Option<w::ObjectId> {
        if let Some(id) = self.free.get_mut(key).and_then(Vec::pop) {
            return Some(id);
        }
        if self.failed_meshes.contains_key(key) {
            return None;
        }
        let mesh = self.mesh(engine, project, shape)?;
        let white = engine.white_texture();
        let made = engine.add_object(mesh, white, None);
        match made {
            Ok(id) => Some(id),
            Err(e) => {
                self.errors.push(e);
                self.failed_meshes.insert(key.to_string(), ());
                None
            }
        }
    }

    fn release(&mut self, engine: &mut w::Engine, entity: EntityId) {
        if let Some(Shown { key, id, .. }) = self.objects.remove(&entity) {
            engine.object(id).visible = false;
            self.free.entry(key).or_default().push(id);
        }
    }

    fn release_light(&mut self, engine: &mut w::Engine, entity: EntityId) {
        if let Some(id) = self.lights.remove(&entity) {
            engine.object(id).visible = false;
            engine.object(id).light = false;
            self.free_lights.push(id);
        }
    }

    /// Makes the engine show `scene`.
    pub fn apply(&mut self, engine: &mut w::Engine, project: &Path, scene: &Scene) {
        self.apply_settings(engine, project, scene);
        self.redraw(engine);
        self.show(engine, project, scene);
        self.highlight(engine, scene);
    }

    /// Copies over the pictures scripts drew on since (see `pixels`).
    fn redraw(&mut self, engine: &mut w::Engine) {
        let shown = self.textures.iter().filter(|(path, _)| path.starts_with(crate::pixels::NAME));
        for (path, ids) in shown {
            let images = crate::pixels::all();
            let Some(image) = images.get(path) else { continue };
            let drawn = self.drawn.entry(path.clone()).or_insert(0);
            if std::mem::replace(drawn, image.version) == image.version {
                continue;
            }
            for (pixel_art, id) in ids.iter().enumerate() {
                if let Some(Some(id)) = id && let Err(e) = engine.update_texture_rgba(*id, image.size.x as u32, image.size.y as u32, &image.pixels, pixel_art == 1) {
                    self.errors.push(e);
                }
            }
        }
    }

    fn show(&mut self, engine: &mut w::Engine, project: &Path, scene: &Scene) {
        self.solids.update(engine, project, scene);
        self.grass.update(engine, project, scene, &self.solids);
        let (near, far) = self.streaming.look(engine.camera.position);
        if self.shown == Some(scene.revision.0) && near.is_empty() && far.is_empty() {
            self.apply_time_of_day(engine, scene);
            return;
        }
        self.shown = Some(scene.revision.0);
        self.full_updates += 1;
        let newer = |(path, version): (&String, &u64)| Some((path.clone(), crate::terrain::made(path).filter(|m| m.version != *version)?));
        for (path, made) in self.made.iter().filter_map(newer).collect::<Vec<_>>() {
            let (vertices, indices) = made.mesh.vertices();
            if let Err(e) = self.set_mesh(engine, &path, vertices, indices) {
                self.errors.push(e);
            }
            self.made.insert(path, made.version);
        }

        self.kin.follow(scene);
        self.extras.follow(scene, |e| matches!(crate::constraints::class(e), "Highlight" | "ForceField" | "Shirt" | "Pants" | "ShirtGraphic"));
        self.bones.follow(scene, |e| crate::constraints::class(e) == "Bone");
        self.humanoids.follow(scene, |e| crate::constraints::class(e) == "Humanoid");
        let hidden = match self.avatars.update(engine, scene, &self.kin) {
            Ok(changed) => changed,
            Err(e) => {
                self.errors.push(e);
                Vec::new()
            }
        };
        let edited = scene.edits.since(std::mem::replace(&mut self.seen, scene.edits.mark())).map(|edits| {
            let mut edited: std::collections::HashSet<EntityId> = edits.iter().copied().chain(hidden).chain(near).chain(std::mem::take(&mut self.waiting)).collect();
            //(what's in something that moved, moved)
            let mut todo: Vec<EntityId> = edited.iter().copied().collect();
            while let Some(id) = todo.pop() {
                let kids = self.kin.children(Some(id));
                let now = (scene.world_matrix(id), scene.active_in_hierarchy(id));
                if !kids.is_empty() && self.holders.insert(id, now) != Some(now) {
                    todo.extend(kids.iter().filter(|kid| edited.insert(**kid)));
                }
            }
            edited
        });
        if edited.is_none() {
            self.holders.clear();
        }
        let any_bent = self.bending.any();
        match edited.filter(|edited| edited.len() < scene.entities.len() / 4) {
            Some(edited) => {
                far.into_iter().for_each(|id| self.release(engine, id));
                for id in edited {
                    self.copy(engine, project, scene, id, any_bent);
                }
            }
            None => self.copy_all(engine, project, scene, any_bent),
        }
        self.bend(engine, project, scene);
        if any_bent && !self.bending.any() {
            self.seen = Default::default(); //(what bent is shown as it is again, the next time)
        }
        self.dress(engine, project, scene);
        self.apply_time_of_day(engine, scene);
    }

    /// Copies over one entity that changed, or lets go of it.
    fn copy(&mut self, engine: &mut w::Engine, project: &Path, scene: &Scene, id: EntityId, any_bent: bool) {
        let entity = scene.get(id);
        let gone = entity.is_none();
        if entity.is_none_or(|e| e.light.is_none()) {
            self.release_light(engine, id);
        }
        let Some(entity) = entity.filter(|e| e.shape != Shape::None || e.light.is_some()) else {
            self.release(engine, id);
            self.streaming.forget(id);
            if gone {
                self.holders.remove(&id);
            }
            return;
        };
        let (world, active) = (scene.world_matrix(id), scene.active_in_hierarchy(id) && !self.avatars.hides(id));
        let near = self.streaming.shows(id, world);
        if entity.shape == Shape::None || !near {
            self.release(engine, id);
        } else if !(any_bent && self.bending.bends(id)) {
            self.apply_mesh(engine, project, entity, entity.drawn(world), active);
        }
        self.apply_light(engine, entity, world, active && near);
    }

    fn copy_all(&mut self, engine: &mut w::Engine, project: &Path, scene: &Scene, any_bent: bool) {
        if self.streams {
            self.streaming.start(scene, engine.camera.position);
        } else {
            self.streaming = Default::default();
        }
        let stale_lights: Vec<EntityId> = self.lights.keys().filter(|id| scene.get(**id).is_none_or(|e| e.light.is_none())).copied().collect();
        for id in stale_lights {
            self.release_light(engine, id);
        }
        //only what's drawn or lights needs its place worked out (not a place's thousands of
        //folders, keyframes and values)
        let resolved = scene.resolve_where(|e| e.shape != Shape::None || e.light.is_some());
        for (i, entity) in scene.entities.iter().enumerate() {
            if entity.shape == Shape::None && entity.light.is_none() {
                continue;
            }
            let (world, active) = (resolved.world[i], resolved.active[i] && !self.avatars.hides(entity.id));
            let near = self.streaming.shows(entity.id, world);
            if near && !(any_bent && self.bending.bends(entity.id)) {
                self.apply_mesh(engine, project, entity, entity.drawn(world), active);
            }
            self.apply_light(engine, entity, world, active && near);
        }
        //let go of objects whose entity is gone, or has no mesh now
        let pass = self.full_updates;
        let stale: Vec<EntityId> = self.objects.iter().filter(|(_, shown)| shown.pass != pass).map(|(id, _)| *id).collect();
        for id in stale {
            self.release(engine, id);
        }
    }

    /// Shows the parts whose meshes bend (see `bending`).
    fn bend(&mut self, engine: &mut w::Engine, project: &Path, scene: &Scene) {
        if self.bones.ids().is_empty() && self.humanoids.ids().is_empty() && !self.bending.any() {
            return;
        }
        let mut made = Vec::new();
        let bent = self.bending.update(scene, &self.kin, project, [self.bones.ids(), self.humanoids.ids()], |name, corners, indices| made.push((name.to_string(), corners, indices.to_vec())));
        for (name, corners, indices) in made {
            if let Err(e) = self.set_mesh(engine, &name, corners, indices) {
                self.errors.push(e);
            }
        }
        for part in &bent {
            let active = scene.active_in_hierarchy(part.id) && !self.avatars.hides(part.id);
            self.apply_mesh(engine, project, part, part.drawn(scene.world_matrix(part.id)), active);
        }
    }

    /// Moves the near side of what the camera sees out towards the nearest surface. How well far
    /// away surfaces can be told apart is in proportion to it: at the usual half a stud, a sign
    /// and its backing board flicker through each other from 400 studs. Call once the camera is
    /// in place and the scene has been applied.
    pub fn clear_near(&mut self, engine: &mut w::Engine, project: &Path, scene: &Scene) {
        if engine.camera.orthographic.is_some() || scene.settings.mode != Mode::ThreeD {
            return;
        }
        let eye = engine.camera.position;
        let since = self.clearance.pass;
        self.loose.retain(|id| self.objects.get(id).is_some_and(|s| s.moved > since));
        let mut nearest = crate::clearance::REACH;
        for shown in self.loose.iter().filter_map(|id| self.objects.get(id)) {
            let object = engine.object(shown.id);
            if object.visible {
                nearest = nearest.min(object.distance_to(eye));
            }
        }
        for id in self.avatars.objects() {
            let object = engine.object(id);
            if object.visible {
                nearest = nearest.min(object.distance_to(eye));
            }
        }
        let Some(clear) = self.clearance.distance(project, scene, &self.solids.meshes, eye, self.full_updates, self.loose.len()) else { return };
        //(blades stand up to one and a half times the height set)
        let grass = scene.settings.grass.max(0.0) * 1.5;
        //(the view's corners are up to twice as far off as its middle; and not far enough out to cut
        //into particles drifting by, which aren't looked at here)
        engine.camera.near = engine.camera.near.max(((clear.min(nearest) - grass) * 0.45).min(NEAR_CLEAR));
    }

    /// The first sun, where the time of day puts it (when the Lighting says so): warmer near the
    /// horizon, and a dim blue moon at night.
    fn apply_time_of_day(&mut self, engine: &mut w::Engine, scene: &Scene) {
        let Some((direction, height)) = sun(scene) else { return };
        let Some(entity) = scene.entities.iter().find(|e| e.light.as_ref().is_some_and(|l| l.kind == LightKind::Directional)) else { return };
        let (Some(light), Some(&id)) = (&entity.light, self.lights.get(&entity.id)) else { return };
        let smooth = |a: f32, b: f32, x: f32| {
            let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        //light skimming along the ground would leave every surface flat and every shadow endless,
        //so it always comes from at least a little above the horizon
        let lifted = |d: Vec3| {
            let toward = -d;
            Vec3::new(toward.x, toward.y.max(0.2), toward.z).normalize() * -1.0
        };
        const DUSK: f32 = -0.1; //the sun's light lasts through twilight, until it's this far down
        let (direction, tint) = if height > DUSK {
            let low = (1.0 - height.max(0.0) / 0.35).clamp(0.0, 1.0);
            (lifted(direction), Vec3::ONE.lerp(Vec3::new(1.0, 0.62, 0.35), low * low) * smooth(DUSK, 0.05, height))
        } else {
            //then the moon, opposite the sun
            (lifted(-direction), Vec3::new(0.55, 0.65, 1.0) * 0.25 * smooth(DUSK, DUSK - 0.1, height))
        };
        let object = engine.object(id);
        object.color = (light.color * light.intensity * tint).extend(1.0);
        object.light_kind = w::LightKind::Directional { direction };
    }

    fn apply_settings(&mut self, engine: &mut w::Engine, project: &Path, scene: &Scene) {
        let s = &scene.settings;
        let three_d = s.mode == Mode::ThreeD;
        engine.set_background_color(s.background.x, s.background.y, s.background.z);
        engine.ambient_color = s.ambient.extend(1.0);
        engine.fog_color = s.fog_color.unwrap_or(s.background);
        engine.fog_density = s.fog_density;
        let r = &mut engine.render;
        r.hdr = s.hdr;
        r.gamma_correction = s.hdr;
        r.exposure = s.exposure.max(0.0);
        r.tone_mapping = match s.tone_mapping {
            ToneMapping::Aces => w::ToneMapping::Aces,
            ToneMapping::Reinhard => w::ToneMapping::Reinhard,
            ToneMapping::Exposure => w::ToneMapping::Exposure,
        };
        r.environment_intensity = s.environment_intensity.max(0.0);
        r.fog_start = s.fog_start.max(0.0);
        r.fog_height_falloff = s.fog_height_falloff.max(0.0);
        r.fog_sun_scatter = s.fog_sun_scatter.max(0.0);
        r.indoor_ambient = s.indoor_ambient.filter(|_| three_d);
        r.haze = if three_d { s.haze.max(0.0) } else { 0.0 };
        r.haze_glow = s.haze_glow;
        r.cloud_cover = s.cloud_cover;
        r.cloud_density = s.cloud_density;
        r.cloud_color = s.cloud_color;
        r.sun_disc = s.sun_disc.clamp(0.0, 90.0);
        r.skybox_as_is = s.sky_as_is && s.sky_image.is_some();
        r.shadows = s.shadows;
        r.shadow_distance = s.shadow_distance.max(1.0);
        r.shadow_softness = s.shadow_softness.max(0.0);
        r.shadow_map_size = s.shadow_resolution.clamp(256, 8192);
        r.shadow_cascades = s.shadow_cascades.clamp(1, 4);
        r.bloom = s.bloom;
        r.bloom_threshold = s.bloom_threshold.max(0.0);
        r.bloom_strength = s.bloom_intensity.max(0.0);
        r.bloom_blur_passes = s.bloom_size.clamp(2, 20);
        r.ssao = s.ssao && three_d;
        r.ssao_radius = s.ssao_radius.max(0.01);
        r.ssao_power = s.ssao_intensity.max(0.0);
        r.antialiasing = s.antialiasing;
        r.temporal_aa = s.antialiasing && s.temporal_aa;
        r.contrast = s.contrast.max(0.0);
        r.saturation = s.saturation.max(0.0);
        r.brightness = s.brightness;
        r.tint = s.tint;
        r.vignette = s.vignette.clamp(0.0, 1.0);
        r.sun_rays = if three_d { s.sun_rays.clamp(0.0, 2.0) } else { 0.0 };
        r.sun_rays_spread = s.sun_rays_spread.clamp(0.0, 1.0);
        r.depth_of_field = s.depth_of_field && three_d;
        r.focus_distance = s.focus_distance.max(0.0);
        r.in_focus_radius = s.in_focus_radius.max(0.0);
        r.far_blur = s.far_blur.clamp(0.0, 1.0);
        r.near_blur = s.near_blur.clamp(0.0, 1.0);
        r.resolution_scale = s.resolution_scale.clamp(0.25, 1.0);
        r.dynamic_resolution = s.dynamic_resolution;
        //3D worlds can be big (Roblox maps are thousands of studs across); 2D needs no more
        //than the engine's own range
        let (near, far) = if three_d { (NEAR, 5000.0) } else { (0.1, 1000.0) };
        engine.camera.near = near;
        engine.camera.far = far;

        //the sky, remade when the sun moves noticeably
        let sky = s.sky && three_d;
        let sun_direction = sun(scene).map(|(d, _)| d).or_else(|| {
            scene.entities.iter()
                .find(|e| e.light.as_ref().is_some_and(|l| l.kind == LightKind::Directional))
                .map(|e| forward(scene.world_matrix(e.id)))
        });
        let sun_direction = sun_direction.unwrap_or(w::Sky::default().sun_direction).normalize_or(Vec3::NEG_Y);
        engine.render.sun_rays_direction = -sun_direction;
        let image = s.sky_image.as_ref().filter(|_| sky).map(|p| project.join(p)).filter(|p| p.is_file());
        let key = (sky, (sun_direction * 60.0).round().as_ivec3().to_array(), image.clone());
        if self.sky != Some(key.clone()) {
            self.sky = Some(key);
            if let Some(image) = image {
                if let Err(e) = engine.load_environment_hdr(&image.to_string_lossy()) {
                    self.errors.push(e);
                }
                engine.render.skybox = true;
            } else if sky {
                if let Err(e) = engine.set_environment_sky(sky_for(sun_direction)) {
                    self.errors.push(e);
                }
                engine.render.skybox = true;
            } else {
                engine.clear_environment();
            }
        }
    }

    fn apply_mesh(&mut self, engine: &mut w::Engine, project: &Path, entity: &Entity, world: Mat4, active: bool) {
        if entity.shape == Shape::None {
            return;
        }
        //a new mesh: the old one's object goes back to be used again
        if self.objects.get(&entity.id).is_some_and(|shown| !same_mesh(&entity.shape, &shown.key)) {
            self.release(engine, entity.id);
        }
        if !self.objects.contains_key(&entity.id) {
            let Some(key) = mesh_key(&entity.shape) else { return };
            let Some(id) = self.take_object(engine, project, &key, &entity.shape) else {
                if !self.failed_meshes.contains_key(&key) {
                    self.waiting.push(entity.id);
                }
                return;
            };
            let closed = matches!(&entity.shape, Shape::Primitive(p) if matches!(p.as_str(), "cube" | "sphere" | "cylinder" | "wedge" | "cornerwedge"));
            self.objects.insert(entity.id, Shown { closed, moved: 0, key, id, world: None, texture: None, maps: Default::default(), pass: 0 });
        }
        let m = &entity.material;
        let white = engine.white_texture();
        let pass = self.full_updates;
        let Self { objects, textures, errors, loose, .. } = self;
        let Some(shown) = objects.get_mut(&entity.id) else { return };
        //pictures are found by path: only looked up again when the path changed
        let texture = match &shown.texture {
            Some((path, pixel_art, t)) if path.as_deref() == entity.texture.as_deref() && *pixel_art == m.pixel_art => *t,
            _ => {
                let t = entity.texture.as_deref().and_then(|path| Self::load_texture(textures, errors, engine, project, path, m.pixel_art)).unwrap_or(white);
                shown.texture = Some((entity.texture.clone(), m.pixel_art, t));
                t
            }
        };
        let mut maps = [None; 3];
        for ((map, shown), now) in maps.iter_mut().zip(&mut shown.maps).zip([&m.normal_map, &m.roughness_map, &m.metallic_map]) {
            *map = match shown {
                Some((path, t)) if path == now => *t,
                _ => {
                    let t = now.as_deref().and_then(|path| Self::load_texture(textures, errors, engine, project, path, false));
                    *shown = Some((now.clone(), t));
                    t
                }
            };
        }
        let id = shown.id;
        let moved = shown.world != Some(world);
        shown.world = Some(world);
        if moved {
            shown.moved = pass;
            loose.insert(entity.id);
        }
        shown.pass = pass;

        let object = engine.object(id);
        //fully see-through (alpha 0) hides it; anything between is blended
        let visible = active && entity.color.w > 0.0;
        if visible && !object.visible {
            //(what was hidden isn't in the clearance's grid)
            shown.moved = pass;
            loose.insert(entity.id);
        }
        object.visible = visible;
        object.light = false;
        if moved {
            let (scale, rotation, position) = world.to_scale_rotation_translation();
            object.transform.position = position;
            object.transform.rotation = rotation;
            object.transform.scale = scale;
        }
        object.color = entity.color;
        object.texture = texture;
        object.cast_shadows = entity.cast_shadows;
        //Roblox's pictures on faces: blended into the part's colour before lighting
        object.decal = entity.roblox.as_ref().is_some_and(|r| matches!(r.class.as_str(), "Decal" | "Texture"));
        let object = engine.object(id);
        object.material = match m.shading {
            Shading::Lit => w::Material { shading: w::Shading::Phong, shininess: m.shininess, specular: Vec3::splat(0.4), ..Default::default() },
            Shading::Pbr => w::Material::pbr(m.metallic, m.roughness),
            Shading::Unlit => w::Material { shading: w::Shading::Unlit, ..Default::default() },
        };
        [object.material.normal_map, object.material.roughness_map, object.material.metallic_map] = maps;
        if entity.roblox.as_ref().is_some_and(|r| r.material == "Neon") && m.shading == Shading::Unlit {
            //neon shines: nearly twice as bright as the same colour lit
            let glow = object.color.truncate() * 1.3;
            object.color = glow.extend(object.color.w);
        }
        object.material.uv_tile = m.tile.max(0.0);
        //a see-through block shows its near sides only
        object.material.one_sided = object.color.w < 1.0 && shown.closed;
        object.material.depth_order = m.depth_order;
        object.material.terrain = m.terrain.as_ref().map(|t| w::Terrain {
            cells: t.cells,
            grid: t.grid,
            tiles: Vec4::from(t.tiles),
            side_cells: std::array::from_fn(|i| t.sides[i].map_or(t.cells[i], |s| s.cell)),
            side_tiles: Vec4::from(std::array::from_fn::<f32, 4, _>(|i| t.sides[i].map_or(t.tiles[i], |s| s.tile))),
            roughness: Vec4::from(t.roughness),
        });
    }

    fn apply_light(&mut self, engine: &mut w::Engine, entity: &Entity, world: Mat4, active: bool) {
        let Some(light) = &entity.light else { return };
        let id = match self.lights.get(&entity.id) {
            Some(id) => *id,
            None => {
                let id = match self.free_lights.pop() {
                    Some(id) => id,
                    None => match engine.add_light(w::LightKind::Point, Vec3::ONE) {
                        Ok(id) => id,
                        Err(e) => {
                            self.errors.push(e);
                            return;
                        }
                    },
                };
                self.lights.insert(entity.id, id);
                id
            }
        };
        let direction = forward(world);
        let object = engine.object(id);
        object.visible = active;
        object.light = true;
        object.transform.position = world.w_axis.truncate();
        //(a Roblox light's Brightness is what reaches a surface; ours is spread over all ways first)
        let brightness = if entity.roblox.is_some() { light.intensity * std::f32::consts::PI } else { light.intensity };
        object.color = (light.color * brightness).extend(1.0);
        object.light_panel = (light.kind == LightKind::Spot && light.panel != [0.0; 2]).then(|| {
            let half = |axis: Vec3, size: f32| world.transform_vector3(axis).normalize_or_zero() * size * 0.5;
            (half(Vec3::X, light.panel[0]), half(Vec3::Y, light.panel[1]))
        });
        object.light_range = if light.kind == LightKind::Directional { f32::INFINITY } else { light.range.max(0.01) };
        object.light_shadows = light.shadows;
        object.light_kind = match light.kind {
            LightKind::Point => w::LightKind::Point,
            LightKind::Directional => w::LightKind::Directional { direction },
            LightKind::Spot => w::LightKind::Spot { direction, inner_angle: light.inner_angle, outer_angle: light.outer_angle.max(light.inner_angle) },
        };
    }
}

/// Points the engine's camera like a scene camera entity.
pub fn apply_camera(engine: &mut w::Engine, scene: &Scene, camera: &Entity) {
    let world = scene.world_matrix(camera.id);
    let settings = camera.camera.clone().unwrap_or_default();
    let front = forward(world);
    let cam = &mut engine.camera;
    cam.position = world.w_axis.truncate();
    cam.front = front;
    cam.up = world.transform_vector3(Vec3::Y).normalize_or(Vec3::Y);
    cam.fov = settings.fov;
    cam.orthographic = settings.orthographic.then_some(settings.size);
    cam.pitch = front.y.asin().to_degrees();
    cam.yaw = front.z.atan2(front.x).to_degrees();
}


#[cfg(all(test, target_os = "macos", feature = "editor"))]
mod tests {
    /// Draws a scene to a PNG, with no window: for comparing how Mobius and Roblox look.
    /// PHOTO_PROJECT, PHOTO_SCENE (in it), PHOTO_OUT, PHOTO_SIZE ("1567 1080"), and PHOTO_VIEWS:
    /// "x y z lookx looky lookz" for each picture, with ";" between.
    #[test]
    #[ignore]
    fn photo() {
        let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("no {name}"));
        let numbers = |text: &str| text.split_whitespace().map(|n| n.parse().unwrap()).collect::<Vec<f32>>();
        let project = std::path::PathBuf::from(var("PHOTO_PROJECT"));
        let scene: crate::scene::Scene = serde_json::from_str(&std::fs::read_to_string(project.join(var("PHOTO_SCENE"))).unwrap()).unwrap();
        let size = numbers(&var("PHOTO_SIZE"));
        let mut engine = super::w::Engine::offscreen(size[0] as i32, size[1] as i32, glam::Vec4::ONE).unwrap();
        let mut sync = super::Sync::default();
        let (mut preview, mut gui) = (crate::gui_preview::Preview::default(), crate::gui::Gui::default());
        let font = crate::ui::load_font(&mut engine).unwrap();
        for (i, view) in var("PHOTO_VIEWS").split(';').enumerate() {
            let v = numbers(view);
            engine.camera.position = glam::Vec3::new(v[0], v[1], v[2]);
            let front = (glam::Vec3::new(v[3], v[4], v[5]) - engine.camera.position).normalize();
            engine.camera.front = front;
            engine.camera.fov = 70.0;
            sync.apply(&mut engine, &project, &scene);
            for _ in 0..200 {
                std::thread::sleep(std::time::Duration::from_millis(if sync.grass.growing() || sync.solids.working() { 50 } else { 0 }));
                sync.apply(&mut engine, &project, &scene);
            }
            if let Ok(near) = std::env::var("PHOTO_NEAR") {
                engine.camera.near = near.parse().unwrap();
            }
            while sync.clearance.working() || sync.clearance.pass == 0 {
                std::thread::sleep(std::time::Duration::from_millis(20));
                sync.clear_near(&mut engine, &project, &scene);
            }
            sync.clear_near(&mut engine, &project, &scene);
            let start = std::time::Instant::now();
            sync.clear_near(&mut engine, &project, &scene);
            println!("near {} found in {:?}", engine.camera.near, start.elapsed());
            engine.picture(&format!("{}{i}.png", var("PHOTO_OUT")), 12).unwrap();
            //how long frames take, drawn one after another as fast as they'll go
            let start = std::time::Instant::now();
            engine.picture(&format!("{}{i}.png", var("PHOTO_OUT")), 120).unwrap();
            println!("view {i}: {:.2} ms a frame", start.elapsed().as_secs_f64() * 1000.0 / 120.0);
            //then with the signs and labels on it
            let camera = crate::gui::camera_info(&engine, glam::Vec2::new(size[0], size[1]));
            if let Some((shown, commands)) = preview.update(&project, &scene, camera, 0.016) {
                println!("{} GUI commands", commands.len());
                sync.little_scenes(&mut engine, &project, shown, commands, &mut gui.scenes);
                gui.draw(&mut engine, &project, shown, super::w::Rect::new(0.0, 0.0, size[0], size[1]), commands, font);
            }
            engine.picture(&format!("{}{i}.png", var("PHOTO_OUT")), 1).unwrap();
        }
        println!("{:?}", sync.errors);
    }

    /// Copying only what changed shows just what copying everything does, whatever's done to the
    /// scene.
    #[test]
    #[ignore]
    fn changes_are_all_copied() {
        use crate::scene::{Entity, EntityId, RobloxData, Scene, Shape};
        use glam::Vec3;
        let mut engine = super::w::Engine::offscreen(64, 64, glam::Vec4::ONE).unwrap();
        let project = std::path::Path::new(".");
        let mut seed = 7u64;
        let mut random = move |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        let data = |class: &str| Some(RobloxData { class: class.into(), ..Default::default() });
        let mut scene = Scene::default();
        let top = scene.add(Entity { roblox: data("Workspace"), ..Default::default() });
        let mut ids: Vec<EntityId> = vec![top];
        for i in 0..400 {
            let parent = Some(ids[random(ids.len())]);
            ids.push(scene.add(Entity { parent, shape: if i % 3 == 0 { Shape::None } else { Shape::Primitive("cube".into()) }, roblox: data(if i % 3 == 0 { "Model" } else { "Part" }), ..Default::default() }));
        }
        let near = |v: Vec3| (v * 50.0).round().as_ivec3();
        let state = |sync: &super::Sync, engine: &mut super::w::Engine| {
            let mut all: Vec<_> = sync.objects.iter().filter_map(|(id, shown)| {
                let o = engine.object(shown.id);
                o.visible.then(|| format!("{id} {} {} {:?} {}", near(o.transform.position), near(o.transform.rotation * Vec3::new(1.0, 2.0, 3.0)), o.color, shown.key))
            }).collect();
            all.extend(sync.lights.iter().filter_map(|(id, light)| {
                let o = engine.object(*light);
                o.visible.then(|| format!("light {id} {}", near(o.transform.position)))
            }));
            all.sort();
            all
        };
        let mut sync = super::Sync::default();
        for round in 0..300 {
            for _ in 0..1 + random(4) {
                let id = ids[random(ids.len())];
                let Some(i) = scene.position(id) else { continue };
                let (class, parent) = (crate::constraints::class(&scene.entities[i]).to_string(), scene.entities[i].parent);
                match random(9) {
                    0 | 1 => scene.get_mut(id).unwrap().transform.position += Vec3::new(1.0, random(5) as f32, 0.0),
                    2 => scene.place_mut(id).unwrap().rotation.y += 30.0,
                    3 => scene.get_mut(id).unwrap().active ^= true,
                    4 => scene.get_mut(id).unwrap().color.x = random(10) as f32 / 10.0,
                    5 if class != "Workspace" && random(4) == 0 => scene.remove(id),
                    6 if class == "Part" => scene.get_mut(id).unwrap().shape = Shape::Primitive(["cube", "sphere", "wedge"][random(3)].into()),
                    7 => {
                        let to = ids[random(ids.len())];
                        if parent.is_some() && scene.get(to).is_some() && !scene.is_descendant(to, id) {
                            scene.set_parent(id, Some(to));
                        }
                    }
                    8 => {
                        let light = scene.get(id).unwrap().light.is_none().then(Default::default);
                        scene.get_mut(id).unwrap().light = light;
                    }
                    _ => ids.push(scene.add(Entity { parent: Some(id), shape: Shape::Primitive("cube".into()), roblox: data("Part"), ..Default::default() })),
                }
            }
            scene.touch();
            sync.apply(&mut engine, project, &scene);
            let mut fresh = super::Sync::default();
            fresh.apply(&mut engine, project, &scene);
            let (got, want) = (state(&sync, &mut engine), state(&fresh, &mut engine));
            for id in fresh.objects.keys().copied().collect::<Vec<_>>() {
                fresh.release(&mut engine, id);
            }
            for id in fresh.lights.keys().copied().collect::<Vec<_>>() {
                fresh.release_light(&mut engine, id);
            }
            assert!(got == want, "round {round}: {:?} only in one", got.iter().filter(|g| !want.contains(g)).chain(want.iter().filter(|w| !got.contains(w))).collect::<Vec<_>>());
        }
    }

    /// How long a frame of a huge map takes to copy over and to draw (no window): MAP_PARTS of
    /// them, twenty moving, as far as the eye sees and then with StreamingEnabled.
    #[test]
    #[ignore]
    fn huge_map() {
        use crate::scene::{Entity, RobloxData, Shape, Transform};
        use glam::Vec3;
        let parts: usize = std::env::var("MAP_PARTS").ok().and_then(|n| n.parse().ok()).unwrap_or(100_000);
        let mut engine = super::w::Engine::offscreen(1280, 720, glam::Vec4::ONE).unwrap();
        let data = |class: &str, props| Some(RobloxData { class: class.into(), props: serde_json::from_value(props).unwrap(), anchored: true, ..Default::default() });
        for streams in [false, true] {
            let mut scene = crate::scene::Scene::new_3d();
            let workspace = scene.add(Entity { name: "Workspace".into(), roblox: data("Workspace", serde_json::json!({ "StreamingEnabled": streams, "StreamingTargetRadius": 1024 })), ..Default::default() });
            let side = (parts as f32).sqrt().ceil() as usize;
            let mut moving = Vec::new();
            let mut model = None;
            for i in 0..parts {
                if i % 10 == 0 {
                    model = Some(scene.add(Entity { name: "Model".into(), parent: Some(workspace), roblox: data("Model", serde_json::json!({})), ..Default::default() }));
                }
                let at = Vec3::new((i % side) as f32 - side as f32 / 2.0, 0.0, (i / side) as f32 - side as f32 / 2.0) * 24.0;
                let shape = Shape::Primitive(["cube", "sphere", "cylinder", "wedge"][i % 4].into());
                let color = Vec3::new((i % 7) as f32 / 7.0, (i % 5) as f32 / 5.0, 0.5).extend(1.0);
                let id = scene.add(Entity { parent: model, shape, color, transform: Transform { position: at, scale: Vec3::new(8.0, 4.0 + (i % 13) as f32, 8.0), ..Default::default() }, roblox: data("Part", serde_json::json!({})), ..Default::default() });
                if i % (parts / 20) == 0 {
                    moving.push(id);
                }
            }
            let mut sync = super::Sync { streams: true, ..Default::default() };
            engine.camera.position = Vec3::new(0.0, 40.0, 0.0);
            engine.camera.front = Vec3::new(0.0, -0.2, -1.0).normalize();
            let start = std::time::Instant::now();
            sync.apply(&mut engine, std::path::Path::new("."), &scene);
            println!("streams {streams}: first {:.1} ms", start.elapsed().as_secs_f64() * 1000.0);
            let (mut copied, mut worst) = (0.0f64, 0.0f64);
            for i in 0..200 {
                for &id in &moving {
                    scene.get_mut(id).unwrap().transform.position.y = (i as f32 * 0.1).sin() * 3.0;
                }
                engine.camera.position.x += 2.0;
                let start = std::time::Instant::now();
                sync.apply(&mut engine, std::path::Path::new("."), &scene);
                let took = start.elapsed().as_secs_f64() * 1000.0;
                (copied, worst) = (copied + took / 200.0, worst.max(took));
            }
            let out = std::env::temp_dir().join("mobius-huge-map.png");
            engine.picture(&out.to_string_lossy(), 12).unwrap();
            let start = std::time::Instant::now();
            engine.picture(&out.to_string_lossy(), 60).unwrap();
            println!("streams {streams}: copied in {copied:.2} ms ({worst:.2} at worst), drawn in {:.2} ms, {} objects", start.elapsed().as_secs_f64() * 1000.0 / 60.0, sync.objects.len());
            sync.objects.keys().copied().collect::<Vec<_>>().into_iter().for_each(|id| sync.release(&mut engine, id));
        }
    }
}
