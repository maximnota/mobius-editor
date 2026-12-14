//! Imports a Roblox place (.rbxl or .rbxlx) as a Mobius scene: parts become shapes, models and
//! folders become empty parents, lights and the camera come across, Lighting sets the scene's
//! sky and ambient, and every script is written out as a .luau file (they don't run yet).
//!
//! Roblox and Mobius agree on the basics (Y up, -Z forward, 1 stud = 1 unit), so a part is just
//! its CFrame and Size. But Roblox parts don't move with their parents, and in Mobius children
//! do: so each entity's transform is worked out relative to the entity it's put under.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use glam::{EulerRot, Mat3, Mat4, Quat, Vec3, Vec4};
use rbx_dom_weak::types::{ContentType, Variant};
use rbx_dom_weak::{ustr, Instance, WeakDom};

use crate::scene::{CameraComponent, Entity, EntityId, Light, LightKind, Material, RobloxData, Scene, Shading, Shape};

/// What an import made.
pub struct Imported {
    /// The new scene, relative to the project.
    pub scene: String,
    /// Things that didn't come across (or not fully), one line each.
    pub notes: Vec<String>,
}

/// Reads a place file into Roblox's instance tree.
pub fn read_place(path: &Path) -> Result<WeakDom, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("Couldn't read {}: {e}", path.display()))?;
    read_dom(&bytes).map_err(|e| format!("{} isn't a Roblox place Mobius can read: {e}", path.display()))
}

/// What's in a file of Roblox's: binary ones start with "<roblox!", XML ones with "<roblox ".
fn read_dom(bytes: &[u8]) -> Result<WeakDom, String> {
    if bytes.starts_with(b"<roblox!") {
        rbx_binary::from_reader(bytes).map_err(|e| e.to_string())
    } else {
        rbx_xml::from_reader_default(bytes).map_err(|e| e.to_string())
    }
}

/// Where the models are that scripts get from Roblox's website by their number (modules they
/// require, and what they LoadAsset): a folder of this name in ServerStorage, with one for each,
/// named by its number.
const MODELS: &str = "From Roblox";

/// Puts the models a place's scripts get by number (and those that the ones in these do) in it,
/// each as `fetch` has it, a model file. The numbers of those it puts there, and what's wrong
/// with any it can't.
fn add_models(dom: &mut WeakDom, mut fetch: impl FnMut(u64) -> Option<Vec<u8>>) -> (Vec<u64>, Vec<String>) {
    let (mut added, mut failed, mut asked) = (Vec::new(), Vec::new(), HashSet::new());
    loop {
        let sources = dom.descendants().filter_map(|i| match i.properties.get(&ustr("Source")) {
            Some(Variant::String(s)) => Some(s.as_str()),
            _ => None,
        });
        let wanted: BTreeSet<u64> = sources.flat_map(required).filter(|id| !asked.contains(id)).collect();
        if wanted.is_empty() {
            return (added, failed);
        }
        for id in wanted {
            asked.insert(id);
            let named = |r, name: &str| dom.get_by_ref(r).is_some_and(|i: &Instance| i.name == name);
            if dom.descendants().any(|i| i.name == id.to_string() && !i.children().is_empty() && named(i.parent(), MODELS)) {
                continue; //(a place that came with it)
            }
            let Some(bytes) = fetch(id) else { continue };
            let mut model = match read_dom(&bytes) {
                Ok(model) => model,
                Err(e) => {
                    failed.push(format!("model {id}: {e}"));
                    continue;
                }
            };
            let child = |dom: &mut WeakDom, parent, class: &str, name: &str| {
                let kids = dom.get_by_ref(parent).map(|p| p.children().to_vec()).unwrap_or_default();
                let found = kids.into_iter().find(|r| dom.get_by_ref(*r).is_some_and(|i| i.name == name));
                found.unwrap_or_else(|| dom.insert(parent, rbx_dom_weak::InstanceBuilder::new(class).with_name(name)))
            };
            let storage = child(dom, dom.root_ref(), "ServerStorage", "ServerStorage");
            let folder = child(dom, storage, "Folder", MODELS);
            let own = child(dom, folder, "Folder", &id.to_string());
            for r in model.root().children().to_vec() {
                model.transfer(r, dom, own);
            }
            added.push(id);
        }
    }
}

/// The numbers a script gets models by: `require(123456)` or `LoadAsset(123456)`, or by a name it
/// gives one (`local ID = 123456`, `require(ID)`).
fn required(source: &str) -> Vec<u64> {
    numbers_given(source, &["require", "LoadAsset"])
}

/// The groups a place's scripts ask about.
pub fn groups(project: &Path, scene: &Scene) -> Vec<u64> {
    let scripts = scene.entities.iter().filter_map(|e| e.roblox.as_ref()?.source.as_ref());
    let sources = scripts.filter_map(|s| std::fs::read_to_string(project.join(s)).ok());
    let mut all: Vec<u64> = sources.flat_map(|s| numbers_given(&s, &["IsInGroup", "GetRankInGroup", "GetRoleInGroup", "IsInGroupAsync", "GetRankInGroupAsync", "GetRoleInGroupAsync"])).collect();
    all.sort();
    all.dedup();
    all
}

/// The numbers a script calls any of these with.
fn numbers_given(source: &str, calls: &[&str]) -> Vec<u64> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let number = |text: &str| {
        let digits = &text[..text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len())];
        digits.parse().ok().filter(|_| digits.len() >= 5 && !text[digits.len()..].starts_with(word))
    };
    let code: Vec<&str> = source.lines().map(|l| l.split("--").next().unwrap_or(l)).collect();
    let code = code.join("\n");
    let mut out = Vec::new();
    for (at, name) in calls.iter().flat_map(|call| code.match_indices(call)) {
        let rest = code[at + name.len()..].trim_start().trim_start_matches('(').trim_start();
        if code[..at].ends_with(word) {
            continue;
        }
        if let Some(id) = number(rest) {
            out.push(id);
            continue;
        }
        let path = &rest[..rest.find(|c: char| !word(c) && c != '.').unwrap_or(rest.len())];
        let named = path.rsplit('.').next().unwrap_or_default();
        if named.is_empty() {
            continue;
        }
        for (at, _) in code.match_indices(named).filter(|(at, _)| !code[..*at].ends_with(word)) {
            out.extend(code[at + named.len()..].trim_start().strip_prefix('=').and_then(|v| number(v.trim_start())));
        }
    }
    out
}

/// Imports `place` into the project: writes `Roblox/<name>/<name>.wscene` and its scripts.
/// How far an import has got, shared with the editor while it runs on another thread.
#[derive(Default)]
pub struct Progress {
    /// 0..1, as f32 bits.
    fraction: std::sync::atomic::AtomicU32,
    stage: std::sync::Mutex<String>,
}

impl Progress {
    pub fn set(&self, fraction: f32, stage: impl Into<String>) {
        self.fraction.store(fraction.clamp(0.0, 1.0).to_bits(), std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut s) = self.stage.lock() {
            *s = stage.into();
        }
    }

    /// Says what's happening now without moving the bar.
    pub fn say(&self, stage: impl Into<String>) {
        if let Ok(mut s) = self.stage.lock() {
            *s = stage.into();
        }
    }

    pub fn get(&self) -> (f32, String) {
        let fraction = f32::from_bits(self.fraction.load(std::sync::atomic::Ordering::Relaxed));
        (fraction, self.stage.lock().map(|s| s.clone()).unwrap_or_default())
    }
}

/// Imports a place file into a project, telling `progress` how far it's got.
pub fn import(place: &Path, project: &Path, progress: std::sync::Arc<Progress>) -> Result<Imported, String> {
    progress.set(0.0, "Reading the place file");
    let mut dom = read_place(place)?;
    let mut assets = crate::roblox_assets::Assets::new(project);
    assets.progress = Some(progress.clone());
    let (models, failed) = add_models(&mut dom, |id| assets.model(id));
    assets.failed.extend(failed);
    let stem = place.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "Place".into());
    let name = file_safe(&stem);

    //a fresh folder each time, so importing again never writes over a scene that's been worked on
    let roblox_dir = project.join("Roblox");
    let mut folder = roblox_dir.join(&name);
    let mut n = 2;
    while folder.exists() {
        folder = roblox_dir.join(format!("{name} {n}"));
        n += 1;
    }
    std::fs::create_dir_all(&folder).map_err(|e| format!("Couldn't make {}: {e}", folder.display()))?;

    let mut convert = Converter::new(&dom, project, folder.join("Scripts"));
    convert.total = dom.descendants().count().max(1);
    convert.assets = assets;
    if !models.is_empty() {
        let ids: Vec<String> = models.iter().map(u64::to_string).collect();
        convert.errors.push(format!("Scripts use models from Roblox's website: they're in ServerStorage, in \"{MODELS}\" ({})", ids.join(", ")));
    }
    convert.progress = progress.clone();
    let mut scene = convert.run()?;
    convert.progress.set(0.95, "Looking for surfaces in the same place");
    crate::coplanar::settle(&mut scene, convert.project);
    progress.set(0.97, "Saving the scene");
    let scene_path = folder.join(format!("{}.wscene", folder.file_name().unwrap_or_default().to_string_lossy()));
    crate::scene::save_scene(&scene_path, &scene)?;
    progress.set(1.0, "Done");
    Ok(Imported { scene: relative(project, &scene_path), notes: convert.notes() })
}

fn relative(project: &Path, path: &Path) -> String {
    path.strip_prefix(project).unwrap_or(path).to_string_lossy().replace('\\', "/")
}

/// Enum.Material's values.
fn material_name(value: u32) -> Option<&'static str> {
    Some(match value {
        256 => "Plastic",
        272 => "SmoothPlastic",
        288 => "Neon",
        512 => "Wood",
        528 => "WoodPlanks",
        784 => "Marble",
        800 => "Slate",
        816 => "Concrete",
        832 => "Granite",
        848 => "Brick",
        864 => "Pebble",
        880 => "Cobblestone",
        1040 => "CorrodedMetal",
        1056 => "DiamondPlate",
        1072 => "Foil",
        1088 => "Metal",
        1280 => "Grass",
        1296 => "Sand",
        1312 => "Fabric",
        1536 => "Ice",
        1568 => "Glass",
        1584 => "ForceField",
        //newer ones (Asphalt, Salt, the terrain materials parts can use...) from Roblox's API description
        _ => {
            let database = rbx_reflection_database::get().ok()?;
            let materials = database.enums.get("Material")?;
            return materials.items.iter().find(|(_, v)| **v == value).map(|(k, _)| *k);
        }
    })
}

const PART_CLASSES: [&str; 12] = [
    "Part", "WedgePart", "CornerWedgePart", "TrussPart", "SpawnLocation", "Seat", "VehicleSeat", "SkateboardPlatform",
    "MeshPart", "UnionOperation", "IntersectOperation", "PartOperation",
];

/// Parts whose real shape lives on Roblox's servers: shown as boxes for now.
const PLACEHOLDER_CLASSES: [&str; 4] = ["MeshPart", "UnionOperation", "IntersectOperation", "PartOperation"];

/// Things Mobius can't show yet: kept in the hierarchy, counted, and listed after the import.
const NOT_YET: [&str; 5] = ["SpecialMesh", "Sound", "Highlight", "SurfaceAppearance", "NegateOperation"];

/// Top-level services that don't become folders (Workspace and Lighting are handled on their own).
const SKIPPED_SERVICES: [&str; 3] = ["Workspace", "Lighting", "Players"];

struct Converter<'a> {
    dom: &'a WeakDom,
    /// MaterialService, which has the place's own materials.
    materials: Option<&'a Instance>,
    project: &'a Path,
    scripts_dir: PathBuf,
    scene: Scene,
    used_paths: HashSet<PathBuf>,
    not_yet: BTreeMap<String, usize>,
    /// SpecialMeshes whose shape their part shows.
    shown_meshes: std::collections::HashSet<rbx_dom_weak::types::Ref>,
    unknown_materials: BTreeMap<String, usize>,
    /// Materials whose textures are written into the project already.
    material_textures: HashSet<String>,
    /// Things that went wrong without stopping the import.
    errors: Vec<String>,
    /// The place's images, downloaded into the project.
    assets: crate::roblox_assets::Assets<'a>,
    decals: usize,
    /// Each instance's referent -> its entity, for properties that point at instances.
    refs: HashMap<String, EntityId>,
    /// Parts shown as boxes: unions (their shapes aren't in the file) and MeshParts whose mesh
    /// couldn't be had.
    placeholders: usize,
    union_boxes: usize,
    scripts: usize,
    lights: usize,
    moved_up: usize,
    /// What the terrain became: tiles and triangles, and voxels of water (not shown yet).
    terrain: Option<(usize, usize)>,
    camera: bool,
    spawn: Option<Vec3>,
    /// Images that scripts name ("rbxassetid://123" in their source): fetched too, since
    /// scripts make GUIs and decals at run time.
    script_images: BTreeSet<String>,
    scripts_have_emoji: bool,
    /// The Sky's six skybox images (Ft, Bk, Lf, Rt, Up, Dn), baked after the download.
    sky_faces: Option<Vec<String>>,
    progress: std::sync::Arc<Progress>,
    /// Instances in the place, and how many are done (for the progress bar).
    total: usize,
    done: usize,
}

/// Where an instance goes, worked out from its parent.
#[derive(Clone, Copy)]
struct Place {
    /// The entity it goes under.
    parent: Option<EntityId>,
    /// What Roblox measures its CFrame from: the parent part's CFrame (without its size), an
    /// attachment's world position, or the world for everything else.
    frame: Mat4,
    /// The nearest entity above that isn't stretched, to go under when `parent` can't hold it.
    anchor: Option<EntityId>,
}

impl<'a> Converter<'a> {
    fn new(dom: &'a WeakDom, project: &'a Path, scripts_dir: PathBuf) -> Self {
        Self {
            dom,
            materials: dom.root().children().iter().filter_map(|&r| dom.get_by_ref(r)).find(|s| s.class == "MaterialService"),
            project,
            scripts_dir,
            scene: Scene::default(),
            used_paths: HashSet::new(),
            not_yet: BTreeMap::new(),
            shown_meshes: Default::default(),
            unknown_materials: BTreeMap::new(),
            material_textures: HashSet::new(),
            errors: Vec::new(),
            assets: crate::roblox_assets::Assets::new(project),
            decals: 0,
            refs: HashMap::new(),
            placeholders: 0,
            union_boxes: 0,
            scripts: 0,
            lights: 0,
            moved_up: 0,
            terrain: None,
            camera: false,
            spawn: None,
            script_images: BTreeSet::new(),
            scripts_have_emoji: false,
            sky_faces: None,
            progress: Default::default(),
            total: 1,
            done: 0,
        }
    }

    fn run(&mut self) -> Result<Scene, String> {
        let dom = self.dom;
        let services: Vec<&Instance> = dom.root().children().iter().filter_map(|r| dom.get_by_ref(*r)).collect();
        if !services.iter().any(|s| s.class == "Workspace") {
            return Err("There's no Workspace in this file: is it a model (.rbxm) rather than a place?".into());
        }
        if let Some(lighting) = services.iter().find(|s| s.class == "Lighting") {
            self.lighting(lighting);
            //(its effects stay too, for scripts to find and change)
            let e = Entity { active: false, ..self.entity(lighting, None) };
            let id = self.scene.add(e);
            self.refs.insert(lighting.referent().to_string(), id);
            self.children(lighting, Place { parent: Some(id), frame: Mat4::IDENTITY, anchor: Some(id) }, Path::new("Lighting"))?;
        }
        for service in services {
            let class = service.class.as_str();
            if class != "Workspace" && (SKIPPED_SERVICES.contains(&class) || service.children().is_empty()) {
                continue;
            }
            let mut e = self.entity(service, None);
            self.extra_properties(service, &mut e);
            //storage and starter services aren't in the world, so they're hidden
            e.active = class == "Workspace";
            let id = self.scene.add(e);
            self.refs.insert(service.referent().to_string(), id);
            let place = Place { parent: Some(id), frame: Mat4::IDENTITY, anchor: Some(id) };
            self.children(service, place, &PathBuf::from(file_safe(&service.name)))?;
        }
        if !self.camera {
            self.default_camera();
        }
        self.progress.set(0.75, "Linking objects together");
        self.resolve_refs();
        self.gui_assets();
        self.sky();
        Ok(std::mem::take(&mut self.scene))
    }

    fn notes(&self) -> Vec<String> {
        let mut notes = self.errors.clone();
        if self.scripts > 0 {
            notes.push(format!("{} scripts saved in {}; they run when you press Play", self.scripts, relative(self.project, &self.scripts_dir)));
        }
        if self.union_boxes > 0 {
            notes.push(format!("{} unions are boxes: {}", self.union_boxes, if self.assets.has_key() { "their shapes couldn't be downloaded (see below)" } else { "add a Roblox API key in Settings to download their shapes" }));
        }
        let mesh_boxes = self.placeholders - self.union_boxes;
        if mesh_boxes > 0 {
            let why = if self.assets.has_key() { "their meshes couldn't be downloaded (see below)" } else { "add a Roblox API key in Settings to download their meshes" };
            notes.push(format!("{mesh_boxes} MeshParts are boxes: {why}"));
        }
        if let Some((tiles, triangles)) = self.terrain {
            notes.push(format!("Terrain became {tiles} ground meshes ({}k triangles) in {}", triangles / 1000, relative(self.project, &self.terrain_folder())));
        }
        if self.moved_up > 0 {
            notes.push(format!("{} parts were moved up the hierarchy: in Mobius a stretched part can't hold a turned one", self.moved_up));
        }
        if self.lights > mobius_game_engine::MAX_LIGHTS {
            notes.push(format!("The place has {} lights; the engine lights with the {} nearest the camera at a time", self.lights, mobius_game_engine::MAX_LIGHTS));
        }
        if self.assets.downloaded > 0 {
            notes.push(format!("Downloaded {} images from Roblox into Roblox/Assets", self.assets.downloaded));
        }
        if self.assets.meshes > 0 {
            notes.push(format!("Downloaded {} meshes from Roblox into Roblox/Meshes", self.assets.meshes));
        }
        if self.assets.sounds > 0 {
            notes.push(format!("Downloaded {} sounds from Roblox into Roblox/Sounds", self.assets.sounds));
        }
        if self.assets.animations > 0 {
            notes.push(format!("Downloaded {} animations from Roblox into Roblox/Animations", self.assets.animations));
        }
        if self.assets.need_key > 0 {
            notes.push(format!(
                "{} things (images, sounds, models...) are on Roblox's servers: to download them, add a Roblox API key in \
                 Settings (Roblox section) and import again",
                self.assets.need_key,
            ));
        }
        if let Some(why) = &self.assets.refused {
            notes.push(format!("{why}. Then import again to get the place's images and the rest ({} weren't downloaded).", self.assets.skipped + 1));
        }
        for failed in self.assets.failed.iter().take(5) {
            notes.push(format!("Couldn't get {failed}"));
        }
        if self.assets.failed.len() > 5 {
            notes.push(format!("...and {} more", self.assets.failed.len() - 5));
        }
        for (material, count) in &self.unknown_materials {
            notes.push(format!("{count} parts use an unknown material ({material})"));
        }
        if !self.not_yet.is_empty() {
            let list: Vec<String> = self.not_yet.iter().map(|(class, n)| format!("{n} {class}")).collect();
            notes.push(format!("Not shown yet: {}", list.join(", ")));
        }
        notes
    }

    fn children(&mut self, instance: &Instance, place: Place, path: &Path) -> Result<(), String> {
        let dom = self.dom;
        for &child in instance.children() {
            if let Some(child) = dom.get_by_ref(child) {
                self.instance(child, place, path)?;
            }
        }
        Ok(())
    }

    /// A new entity for an instance, with its name and class.
    fn entity(&self, instance: &Instance, parent: Option<EntityId>) -> Entity {
        let tags = match instance.properties.get(&ustr("Tags")) {
            Some(Variant::Tags(tags)) => tags.iter().map(String::from).collect(),
            _ => Vec::new(),
        };
        Entity {
            name: instance.name.clone(),
            parent,
            roblox: Some(RobloxData { class: instance.class.to_string(), tags, ..Default::default() }),
            ..Default::default()
        }
    }

    /// Adds one instance and everything under it.
    fn instance(&mut self, instance: &Instance, place: Place, path: &Path) -> Result<(), String> {
        let class = instance.class.as_str();
        self.done += 1;
        if self.done % 64 == 0 {
            //converting is most of the work: 5% to 75% of the bar
            let f = self.done as f32 / self.total as f32;
            self.progress.set(0.05 + 0.7 * f, format!("Converting objects ({} of {})", self.done, self.total));
        }
        let mut e = self.entity(instance, place.parent);
        //its CFrame without size (what its children's CFrames are measured from), if it has one
        let mut frame = None;
        //where its mesh, camera or light sits in the world
        let mut world = None;
        //entities that go under this one (the terrain's ground meshes)
        let mut under = Vec::new();

        if PART_CLASSES.contains(&class) {
            let cf = cframe(instance).unwrap_or(Mat4::IDENTITY);
            let scale = self.part(instance, &mut e);
            if class == "SpawnLocation" && self.spawn.is_none() {
                self.spawn = Some(cf.w_axis.truncate());
            }
            frame = Some(cf);
            world = Some(cf * Mat4::from_scale(scale));
        } else if class == "Attachment" || class == "Bone" {
            let cf = place.frame * cframe(instance).unwrap_or(Mat4::IDENTITY);
            frame = Some(cf);
            world = Some(cf);
        } else if class == "Camera" {
            if self.camera {
                return Ok(()); //only the first camera (Workspace.CurrentCamera, the Studio view)
            }
            self.camera = true;
            world = Some(cframe(instance).unwrap_or(Mat4::IDENTITY));
            e.name = "Main Camera".into();
            e.camera = Some(CameraComponent { fov: float(instance, "FieldOfView").unwrap_or(70.0), ..Default::default() });
        } else if let Some(light) = self.light(instance) {
            //spot and surface lights shine out of one face of their part (Front by default)
            let face = enum_value(instance, "Face").unwrap_or(5);
            world = Some(place.frame * Mat4::from_quat(face_rotation(face)));
            e.active = boolean(instance, "Enabled").unwrap_or(true);
            e.light = Some(light);
            if class == "SurfaceLight" && let (Some(light), Some(data)) = (&mut e.light, place.parent.and_then(|p| self.scene.get(p)).and_then(|p| p.roblox.as_ref())) && let Some(size) = data.size {
                //all of the face shines
                let (wide, tall, out) = match face {
                    0 | 3 => (size.z, size.y, size.x),
                    1 | 4 => (size.x, size.z, size.y),
                    _ => (size.x, size.y, size.z),
                };
                light.panel = [wide, tall];
                world = world.map(|w| w * Mat4::from_translation(Vec3::NEG_Z * (out * 0.5 + 0.05)));
            }
        } else if matches!(class, "Decal" | "Texture") {
            world = self.decal(instance, &mut e, place);
        } else if matches!(class, "Script" | "LocalScript" | "ModuleScript") {
            self.script(instance, &mut e, path)?;
        } else if class == "Terrain" {
            self.clouds(instance);
            under = self.terrain(instance);
        } else if class == "Animation" {
            if let Some(id) = content(instance, "AnimationId").or_else(|| content(instance, "AnimationContent")) {
                self.assets.animation(&id);
            }
        } else if crate::particles::is_effect(class) {
            //drawn with its picture from the project
            let texture = content(instance, "Texture").or_else(|| content(instance, "TextureContent"));
            e.texture = texture.and_then(|t| self.assets.image(&t));
        } else if matches!(class, "Sound" | "AudioPlayer")
            && ["SoundId", "AudioContent", "SoundContent", "Asset", "AssetId"].iter().find_map(|p| content(instance, p)).and_then(|c| self.assets.sound(&c)).is_some()
        {
            //played when scripts (or Playing) say, from the project's copy
        } else if NOT_YET.contains(&class) && !self.shown_meshes.contains(&instance.referent()) {
            *self.not_yet.entry(class.to_string()).or_default() += 1;
            if let Some(data) = e.roblox.as_mut() {
                data.asset = ["Texture", "TextureID", "MeshId", "SoundId", "ColorMap"].iter().find_map(|p| content(instance, p));
            }
        }

        self.extra_properties(instance, &mut e);
        let id = self.add(e, world, place);
        self.refs.insert(instance.referent().to_string(), id);
        for mut child in under {
            child.parent = Some(id);
            self.scene.add(child);
        }
        let dom = self.dom;
        if !instance.children().is_empty() {
            let placed = self.scene.world_matrix(id);
            let next = Place {
                parent: Some(id),
                frame: frame.unwrap_or(place.frame),
                anchor: if is_rigid(placed) { Some(id) } else { place.anchor },
            };
            let mut child_path = path.to_path_buf();
            child_path.push(file_safe(&instance.name));
            for &child in instance.children() {
                if let Some(child) = dom.get_by_ref(child) {
                    self.instance(child, next, &child_path)?;
                }
            }
        }
        Ok(())
    }

    /// Keeps the properties and attributes scripts might read that Mobius has no field for.
    /// Parts get only their attributes: they have dozens of properties scripts rarely read.
    fn extra_properties(&self, instance: &Instance, e: &mut Entity) {
        let Some(data) = e.roblox.as_mut() else { return };
        let class = instance.class.as_str();
        let part = PART_CLASSES.contains(&class);
        for (name, value) in &instance.properties {
            let name = name.as_str();
            if name == "Attributes" {
                if let Variant::Attributes(attributes) = value {
                    for (key, value) in attributes.iter() {
                        if let Some(json) = variant_json(class, key, value) {
                            data.attributes.insert(key.clone(), json);
                        }
                    }
                }
                continue;
            }
            let spawn_prop = class == "SpawnLocation" && SPAWN_PROPERTIES.contains(&name);
            if part && !spawn_prop && !PART_PROPERTIES.contains(&name) || SKIPPED_PROPERTIES.contains(&name) || kept_in_entity(class, name) {
                continue;
            }
            //how an AudioEmitter fades with distance
            if let ("DistanceAttenuation", Variant::BinaryString(bytes)) = (name, value) {
                let curve = attenuation(bytes.as_ref());
                if !curve.is_empty() {
                    data.props.insert(name.to_string(), serde_json::json!({ "t": "Curve", "v": curve }));
                }
                continue;
            }
            if let ("CollisionGroupData", Variant::BinaryString(bytes)) = (name, value) {
                data.props.insert(crate::physics::Groups::KEY.into(), collision_groups(bytes.as_ref()));
                continue;
            }
            if let Some(json) = variant_json(class, name, value) {
                //Roblox's newer Content properties stand in for the classic ones scripts use
                if let Some(classic) = CLASSIC_NAMES.iter().find(|(new, _)| *new == name).map(|(_, old)| *old) {
                    data.props.entry(classic.to_string()).or_insert_with(|| json.clone());
                }
                data.props.insert(name.to_string(), json);
            }
        }
    }

    /// Downloads the images GUIs show (and those scripts name) into the project, and copies the
    /// fonts GUIs use from Roblox Studio's install, so the game has them without Roblox.
    /// The Sky's images, downloaded and baked into one picture of the sky all round.
    fn sky(&mut self) {
        let Some(faces) = self.sky_faces.take() else { return };
        self.progress.set(0.94, "Making the sky");
        let paths: Vec<Option<String>> = faces.iter().map(|f| self.assets.image(f)).collect();
        let Some(paths) = paths.into_iter().collect::<Option<Vec<String>>>() else {
            *self.not_yet.entry("Sky".into()).or_default() += 1;
            return;
        };
        let full: Vec<PathBuf> = paths.iter().map(|p| self.project.join(p)).collect();
        let faces: [&Path; 6] = std::array::from_fn(|i| full[i].as_path());
        let out = "Roblox/Sky.hdr";
        match crate::roblox_sky::bake(&faces, &self.project.join(out)) {
            Ok(()) => {
                self.scene.settings.sky_image = Some(out.into());
                //Roblox shows skyboxes just as they were painted
                self.scene.settings.sky_as_is = true;
            }
            Err(e) => self.errors.push(format!("The Sky's images couldn't be used: {e}")),
        }
    }

    fn gui_assets(&mut self) {
        let mut images = BTreeSet::new();
        let mut fonts = BTreeSet::new();
        for e in &self.scene.entities {
            let Some(r) = &e.roblox else { continue };
            if matches!(r.class.as_str(), "Decal" | "Texture") {
                continue; //done with their part
            }
            for (key, value) in &r.props {
                match (key.as_str(), value) {
                    ("Image" | "HoverImage" | "PressedImage" | "ShirtTemplate" | "PantsTemplate" | "Graphic", serde_json::Value::String(uri)) if !uri.is_empty() => {
                        images.insert(uri.clone());
                    }
                    ("FontFace", serde_json::Value::Object(o)) => {
                        if let Some(family) = o.get("f").and_then(|f| f.as_str()) {
                            fonts.insert((family.to_string(), o.get("w").and_then(|w| w.as_u64()).unwrap_or(400) as u16));
                        }
                    }
                    _ => {}
                }
            }
        }
        //what effects use unless told otherwise, for those that scripts make
        images.extend(crate::particles::BUILT_IN.map(String::from));
        let script_images = std::mem::take(&mut self.script_images);
        let count = (images.len() + script_images.len()).max(1);
        for (i, uri) in images.iter().enumerate() {
            self.progress.set(0.75 + 0.18 * i as f32 / count as f32, format!("Getting GUI images ({} of {count})", i + 1));
            self.assets.image(uri);
        }
        for (i, uri) in script_images.iter().filter(|u| !images.contains(*u)).enumerate() {
            let n = images.len() + i;
            self.progress.set(0.75 + 0.18 * n as f32 / count as f32, format!("Getting what scripts use ({} of {count})", n + 1));
            self.assets.image_if_any(uri);
        }
        self.progress.set(0.93, "Copying fonts");
        //the usual ones too, for text scripts make
        for family in ["SourceSansPro", "FredokaOne", "GothamSSm", "Arimo"] {
            fonts.insert((format!("rbxasset://fonts/families/{family}.json"), 400));
        }
        for (family, weight) in fonts {
            crate::roblox_fonts::copy_into(self.project, &family, weight);
        }
        //emoji in GUI text, or in text scripts write
        let has_emoji = |t: &str| t.chars().any(crate::emoji::is_emoji);
        let in_gui = self.scene.entities.iter().any(|e| e.roblox.as_ref().is_some_and(|r| r.props.get("Text").and_then(|t| t.as_str()).is_some_and(has_emoji)));
        if in_gui || self.scripts_have_emoji {
            crate::roblox_fonts::copy_emoji_font(self.project);
        }
    }

    /// Properties that point at an instance (an ObjectValue's Value, a Model's PrimaryPart...)
    /// were stored with the instance's referent: now that everything's imported, its entity.
    fn resolve_refs(&mut self) {
        for e in &mut self.scene.entities {
            let Some(data) = e.roblox.as_mut() else { continue };
            for value in data.props.values_mut().chain(data.attributes.values_mut()) {
                if value.get("t").and_then(|t| t.as_str()) == Some("Ref") {
                    let target = value.get("r").and_then(|r| r.as_str()).and_then(|r| self.refs.get(r)).copied();
                    *value = match target {
                        Some(id) => serde_json::json!({ "t": "Ref", "v": id }),
                        None => serde_json::Value::Null,
                    };
                }
            }
            data.props.retain(|_, v| !v.is_null());
        }
    }

    /// A Decal or Texture: a picture on one face of its part, as a quad just off that face.
    /// Returns where the quad goes, or None when it isn't on a part.
    fn decal(&mut self, instance: &Instance, e: &mut Entity, place: Place) -> Option<Mat4> {
        let content = content(instance, "Texture").or_else(|| content(instance, "TextureContent"));
        if let Some(data) = e.roblox.as_mut() {
            data.asset = content.clone();
        }
        let part = self.dom.get_by_ref(instance.parent())?;
        if !PART_CLASSES.contains(&part.class.as_str()) {
            return None;
        }
        let size = vector3(part, "Size").unwrap_or(Vec3::new(4.0, 1.0, 2.0));
        const FACES: [&str; 6] = ["Right", "Top", "Back", "Left", "Bottom", "Front"];
        let face = enum_value(instance, "Face").unwrap_or(5) as usize;
        let local = crate::looks::decal_place(size, FACES.get(face).unwrap_or(&"Front"));

        self.decals += 1;
        e.shape = Shape::Primitive("quad".into());
        e.cast_shadows = false;
        e.material = Material { shading: Shading::Pbr, roughness: 0.8, ..Default::default() };
        if instance.class.as_str() == "Texture" {
            e.material.tile = float(instance, "StudsPerTileU").unwrap_or(2.0).max(0.05);
        }
        let transparency = float(instance, "Transparency").unwrap_or(0.0).clamp(0.0, 1.0);
        let rgb = color(instance, "Color3").unwrap_or(Vec3::ONE);
        let image = content.and_then(|c| self.assets.image(&c));
        //without its picture a decal would be a blank white sheet: hide it instead
        let alpha = if image.is_none() || transparency >= 0.95 { 0.0 } else { 1.0 - transparency };
        e.color = Vec4::new(rgb.x, rgb.y, rgb.z, alpha);
        e.texture = image;
        Some(place.frame * local)
    }

    /// Adds an entity whose mesh, light or camera should end up at `world` (None: just follow
    /// its parent). Under a stretched part a turned child would come out skewed, so then it
    /// goes under the anchor instead.
    fn add(&mut self, mut e: Entity, world: Option<Mat4>, place: Place) -> EntityId {
        if let Some(world) = world {
            let parent_world = self.scene.matrix_for(&e, place.parent);
            e.transform.set_from_matrix(parent_world.inverse() * world);
            if !close(parent_world * e.transform.matrix(), world) {
                let anchor_world = place.anchor.map_or(Mat4::IDENTITY, |a| self.scene.world_matrix(a));
                e.parent = place.anchor;
                e.transform.set_from_matrix(anchor_world.inverse() * world);
                self.moved_up += 1;
            }
        }
        self.scene.add(e)
    }

    /// Fills in a part's shape, colour and Roblox properties; returns the scale for its mesh.
    fn part(&mut self, instance: &Instance, e: &mut Entity) -> Vec3 {
        let class = instance.class.as_str();
        let size = vector3(instance, "Size").unwrap_or(Vec3::new(4.0, 1.0, 2.0));
        //Enum.PartType: Ball, Block, Cylinder, Wedge, CornerWedge
        let part_type = if class == "Part" { enum_value(instance, "Shape").unwrap_or(1) } else { 1 };
        let truss = crate::shapes::truss_name(size);
        let (shape, scale) = match (class, part_type) {
            ("WedgePart", _) | (_, 3) => ("wedge", size),
            ("CornerWedgePart", _) | (_, 4) => ("corner wedge", size),
            ("TrussPart", _) => (truss.as_str(), size),
            (_, 0) => ("sphere", Vec3::splat(size.min_element())),
            (_, 2) => {
                let across = size.y.min(size.z);
                ("cylinder", Vec3::new(size.x, across, across))
            }
            _ => ("cube", size),
        };
        e.shape = Shape::Primitive(shape.into());
        let mut scale = scale;
        let mut real_shape = false;
        let mut mesh_texture = None;
        let mut union_color = None;
        //a SurfaceAppearance's pictures: its normal map, whether its colour map's alpha lets the
        //part's colour show through (Overlay) rather than making it see-through, and its tint
        let mut mesh_normal = None;
        let mut mesh_surface = None;
        let mut overlay = true;
        let mut tint = Vec3::ONE;
        if class == "MeshPart" {
            let mesh = content(instance, "MeshId").or_else(|| content(instance, "MeshContent"));
            if let Some((obj, _)) = mesh.and_then(|m| self.assets.mesh(&m, self.bends(instance))) {
                //the mesh is stretched to fill the part, as Roblox does
                e.shape = Shape::Model(obj);
                scale = size;
                real_shape = true;
                let texture = content(instance, "TextureID").or_else(|| content(instance, "TextureContent"));
                mesh_texture = texture.and_then(|t| self.assets.image(&t));
                if let Some(look) = self.surface_appearance(instance) {
                    //(the colour map takes the place of TextureID, as in Roblox)
                    let color_map = content(look, "ColorMapContent").or_else(|| content(look, "ColorMap"));
                    if let Some(image) = color_map.and_then(|c| self.assets.image(&c)) {
                        mesh_texture = Some(image);
                        //Enum.AlphaMode: Overlay 0, Transparency 1
                        overlay = enum_value(look, "AlphaMode").unwrap_or(0) == 0;
                    }
                    let normal_map = content(look, "NormalMapContent").or_else(|| content(look, "NormalMap"));
                    mesh_normal = normal_map.and_then(|c| self.assets.image(&c));
                    let mut picture = |now: &str, old: &str| content(look, now).or_else(|| content(look, old)).and_then(|c| self.assets.image(&c));
                    let metalness = picture("MetalnessMapContent", "MetalnessMap");
                    mesh_surface = Some((picture("RoughnessMapContent", "RoughnessMap"), metalness.map(|m| crate::roblox_assets::metalness(self.project, &m).unwrap_or(m))));
                    tint = color(look, "Color").unwrap_or(Vec3::ONE);
                    self.shown_meshes.insert(look.referent());
                }
            }
        } else if matches!(class, "UnionOperation" | "IntersectOperation" | "PartOperation") {
            //it has the colours of the parts it was made from, unless UsePartColor is on
            let plain = boolean(instance, "UsePartColor").unwrap_or(false);
            let data = crate::roblox_assets::union_data(instance);
            let asset = content(instance, "Content").or_else(|| content(instance, "AssetId"));
            if let Some((obj, color)) = self.assets.union(asset.as_deref(), data.as_deref(), plain) {
                e.shape = Shape::Model(obj);
                real_shape = true;
                if !plain {
                    union_color = Some(color.map_or(Vec3::ONE, |c| Vec3::from(c.map(|c| c as f32 / 255.0))));
                }
            }
        } else if let Some(special) = self.special_mesh(instance) {
            let mesh_scale = vector3(special, "Scale").unwrap_or(Vec3::ONE);
            let mut look = crate::scene::MeshLook { solid: shape.into(), scale: mesh_scale, offset: vector3(special, "Offset").unwrap_or(Vec3::ZERO), file: None };
            const TYPES: [&str; 7] = ["Head", "Torso", "Wedge", "Sphere", "Cylinder", "FileMesh", "Brick"];
            let kind = enum_value(special, "MeshType").unwrap_or(5) as usize;
            let kind = crate::looks::mesh_shape(special.class.as_str(), TYPES.get(kind).unwrap_or(&"FileMesh"));
            if let Some(kind) = kind {
                e.shape = Shape::Primitive(kind.into());
                real_shape = true;
            } else {
                let file = content(special, "MeshId").or_else(|| content(special, "MeshContent"));
                if let Some((obj, real)) = file.and_then(|m| self.assets.mesh(&m, false)) {
                    //it keeps the mesh's own size, times its Scale
                    e.shape = Shape::Model(obj);
                    look.file = Some(real);
                    real_shape = true;
                }
            }
            if real_shape {
                scale = look.drawn_size(size);
                e.roblox.get_or_insert_with(Default::default).mesh = Some(look);
                self.shown_meshes.insert(special.referent());
                let texture = content(special, "TextureId").or_else(|| content(special, "TextureContent"));
                mesh_texture = texture.and_then(|t| self.assets.image(&t));
            }
        }

        let material = match enum_value(instance, "Material") {
            None => "Plastic".to_string(),
            Some(v) => match material_name(v) {
                Some(m) => m.to_string(),
                None => {
                    let name = format!("Enum.Material value {v}");
                    *self.unknown_materials.entry(name.clone()).or_default() += 1;
                    name
                }
            },
        };
        if crate::roblox_materials::tile(&material).is_some() && !self.material_textures.contains(&material) {
            if let Err(err) = crate::roblox_materials::write(self.project, &material) {
                self.errors.push(format!("Couldn't make the {material} texture: {err}"));
            }
            self.material_textures.insert(material.clone());
        }
        crate::roblox_materials::apply(e, &material, self.project);
        let variant = match get(instance, "MaterialVariantSerialized").or_else(|| get(instance, "MaterialVariant")) {
            Some(Variant::String(name)) => name.as_str(),
            _ => "",
        };
        //(a variant made for another material is ignored, as Roblox does)
        let variant = self.variant_for(&material, variant).or_else(|| self.variant_for(&material, ""));
        if let Some(look) = variant.and_then(|v| self.variant_pictures(v)) {
            //(a material's picture is solid, whatever its alpha says: without this it has holes)
            e.texture = Some(crate::roblox_assets::solid(self.project, &look.color).unwrap_or(look.color));
            e.material.normal_map = look.normal;
            e.material.roughness_map = look.roughness;
            //with no picture of where it's metal, it isn't, whatever it's called
            e.material.metallic = 0.0;
            e.material.metallic_map = look.metalness;
            e.material.tile = look.tile;
        }

        let transparency = float(instance, "Transparency").unwrap_or(0.0).clamp(0.0, 1.0);
        let rgb = union_color.or_else(|| color(instance, "Color")).unwrap_or(Vec3::new(163.0, 162.0, 165.0) / 255.0);
        //see-through parts are blended; nearly invisible ones are simply hidden
        let alpha = if transparency >= 0.95 { 0.0 } else { 1.0 - transparency };
        e.color = Vec4::new(rgb.x, rgb.y, rgb.z, alpha);
        e.cast_shadows = transparency < 0.5 && boolean(instance, "CastShadow").unwrap_or(true);
        if let Some(texture) = mesh_texture {
            //a mesh's own picture shows over the part's colour, untouched by its material
            let texture = if overlay { crate::roblox_assets::over_color(self.project, &texture, rgb).unwrap_or(texture) } else { texture };
            e.texture = Some(texture);
            e.material.normal_map = None;
            e.material.roughness_map = None;
            e.material.metallic_map = None;
            e.material.tile = Default::default();
            e.color = Vec4::new(tint.x, tint.y, tint.z, alpha);
        }
        if mesh_normal.is_some() {
            e.material.normal_map = mesh_normal;
            e.material.tile = Default::default();
            e.material.shading = Shading::Pbr;
        }

        if let Some((roughness, metalness)) = mesh_surface {
            //its own pictures say where it's shiny and metal, not the part's material
            e.material.shading = Shading::Pbr;
            e.material.metallic = 0.0;
            e.material.roughness = 0.7;
            e.material.roughness_map = roughness;
            e.material.metallic_map = metalness;
        }

        let placeholder = PLACEHOLDER_CLASSES.contains(&class) && !real_shape;
        if placeholder {
            self.placeholders += 1;
            if class != "MeshPart" {
                self.union_boxes += 1;
            }
        }
        let data = e.roblox.get_or_insert_with(Default::default);
        data.size = Some(size);
        data.anchored = boolean(instance, "Anchored").unwrap_or(false);
        data.can_collide = boolean(instance, "CanCollide").unwrap_or(true);
        data.can_touch = boolean(instance, "CanTouch").unwrap_or(true);
        data.transparency = transparency;
        data.material = material;
        if placeholder {
            data.asset = content(instance, "MeshId").or_else(|| content(instance, "MeshContent")).or_else(|| content(instance, "Content")).or_else(|| content(instance, "AssetId"));
        }
        scale
    }

    /// Where the terrain's meshes and textures go: next to the scene.
    fn terrain_folder(&self) -> PathBuf {
        self.scripts_dir.parent().unwrap_or(self.project).join("Terrain")
    }

    /// The terrain's voxels as ground meshes, with blended ground layers (see roblox_terrain).
    fn terrain(&mut self, instance: &Instance) -> Vec<Entity> {
        use crate::roblox_terrain as t;
        let Some(Variant::BinaryString(bytes)) = get(instance, "SmoothGrid") else { return Vec::new() };
        let grid = match t::decode(bytes.as_ref()) {
            Ok(grid) => grid,
            Err(e) => {
                self.errors.push(format!("The terrain couldn't be read: {e}"));
                return Vec::new();
            }
        };
        let counts = grid.counts();
        let colors = match get(instance, "MaterialColors") {
            Some(Variant::MaterialColors(c)) => Some(c),
            _ => None,
        };
        //how each ground looks: the place's own materials in place of Roblox's, where it has them
        let mut grounds: Vec<(u8, t::Ground)> = Vec::new();
        for material in (2..64u8).filter(|&m| counts[m as usize] > 0) {
            let mut ground = t::Ground::new(material, colors);
            if let Some(variant) = self.variant_for(&ground.name.clone(), "") {
                if let Some(look) = self.variant_pictures(variant) {
                    self.dress(&mut ground, look);
                }
                //its looks from above and on cliffs, where they're different
                let dom = self.dom;
                for detail in variant.children().iter().filter_map(|&c| dom.get_by_ref(c)).filter(|c| c.class == "TerrainDetail") {
                    //Enum.TerrainFace: Top 0, Side 1, Bottom 2
                    let face = enum_value(detail, "Face").unwrap_or(1);
                    if face > 1 {
                        continue;
                    }
                    let Some(look) = self.variant_pictures(detail) else { continue };
                    if face == 0 {
                        self.dress(&mut ground, look);
                    } else {
                        let mut side = ground.clone();
                        side.side = None;
                        self.dress(&mut side, look);
                        ground.side = Some(Box::new(side));
                    }
                }
            }
            grounds.push((material, ground));
        }
        //blades of grass, the colour of the ground they're on (a little lighter: they catch the sun)
        if boolean(instance, "Decoration").unwrap_or(false) {
            if let Some((_, ground)) = grounds.iter().find(|(_, g)| g.name == "Grass") {
                let own = ground.pictures.as_ref().and_then(|(color, _)| crate::roblox_materials::average_color(color)).unwrap_or(Vec3::ONE);
                let s = &mut self.scene.settings;
                s.grass = 1.1 + float(instance, "GrassLength").unwrap_or(0.1).clamp(0.1, 1.0) * 2.0;
                //(lighter than the ground, and more of its colour)
                let own = own * Vec3::from(ground.tint) * 1.35;
                let grey = Vec3::splat(own.element_sum() / 3.0);
                s.grass_color = (grey + (own - grey) * 1.35).clamp(Vec3::ZERO, Vec3::ONE);
            }
        }
        self.progress.say("Building the terrain");
        let tiles = t::tiles(&grid);
        //water: a flat mesh for each square of it
        let mut pools = Vec::new();
        if let Some((lo, hi)) = grid.bounds().filter(|_| counts[1] > 0) {
            let tile = |v: i32| v.div_euclid(t::TILE);
            for x in tile(lo.x)..=tile(hi.x - 1) {
                for z in tile(lo.z)..=tile(hi.z - 1) {
                    pools.extend(t::water(&grid, glam::IVec2::new(x, z)));
                }
            }
        }
        let digs = self.mentions_terrain();
        if tiles.is_empty() && pools.is_empty() && digs.is_none() {
            return Vec::new();
        }
        //any ground its scripts may fill in with
        for name in digs.iter().flatten() {
            let m = crate::ground::material(name);
            if m > 1 && !grounds.iter().any(|(g, _)| *g == m) {
                grounds.push((m, t::Ground::new(m, colors)));
            }
        }
        let folder = self.terrain_folder();
        let folder_name = relative(self.project, &folder);
        //one pair of textures for all of it: every ground the tiles use
        let used: HashSet<u8> = tiles.iter().flat_map(|t| t.layers).collect();
        grounds.retain(|(m, g)| used.contains(m) || digs.iter().flatten().any(|d| *d == g.name));
        self.progress.say("Making the terrain's textures");
        let pictures = t::cells(&grounds);
        let (texture, normal_map) = match t::write_atlases(self.project, &folder_name, &pictures) {
            _ if pictures.is_empty() => Default::default(),
            Ok(paths) => paths,
            Err(e) => {
                self.errors.push(format!("Couldn't make the terrain's textures: {e}"));
                return Vec::new();
            }
        };
        //what's in them, for the terrain painter
        let kinds: Vec<_> = grounds.iter().enumerate().map(|(i, (_, g))| crate::terrain_paint::Kind { name: g.name.clone(), cell: i as u32, tile: g.tile, roughness: g.roughness, side: t::side(&grounds, i) }).collect();
        if !kinds.is_empty() && let Err(e) = crate::terrain_paint::save_list(self.project, &texture, &kinds) {
            self.errors.push(e);
        }
        let voxels = folder.join("voxels.bin");
        let kept = std::fs::create_dir_all(&folder).and_then(|_| std::fs::write(&voxels, bytes.as_ref() as &[u8]));
        if let Err(e) = kept {
            self.errors.push(format!("{}: {e}", voxels.display()));
        }
        let water = crate::ground::Saved::default();
        let saved = crate::ground::Saved {
            voxels: Some(relative(self.project, &voxels)),
            texture: texture.clone(),
            normal_map: normal_map.clone(),
            grounds: grounds.iter().map(|(m, _)| t::layers([*m; 4], &grounds)).collect(),
            water_color: color(instance, "WaterColor").unwrap_or(water.water_color),
            water_clear: float(instance, "WaterTransparency").unwrap_or(water.water_clear),
        };
        let mut out = Vec::new();
        for (i, pool) in pools.iter().enumerate() {
            let file = folder.join(format!("Water {}.obj", i + 1));
            if let Err(e) = t::write_obj(pool, &file) {
                self.errors.push(format!("Couldn't write the water: {e}"));
                continue;
            }
            let mut e = crate::ground::water_entity(&saved);
            e.shape = Shape::Model(relative(self.project, &file));
            if let Some(r) = &mut e.roblox {
                r.props.insert("Tile".into(), format!("{} {}", pool.origin.x.div_euclid(t::TILE), pool.origin.z.div_euclid(t::TILE)).into());
            }
            out.push(e);
        }
        self.scene.settings.voxels = Some(saved);
        let mut triangles = 0;
        for (i, tile) in tiles.iter().enumerate() {
            self.progress.say(format!("Saving the terrain ({} of {})", i + 1, tiles.len()));
            let file = folder.join(format!("Ground {}.obj", i + 1));
            if let Err(e) = t::write_obj(tile, &file) {
                self.errors.push(format!("Couldn't write the terrain: {e}"));
                return Vec::new();
            }
            triangles += tile.triangles.len();
            let layers = t::layers(tile.layers, &grounds);
            out.push(Entity {
                name: format!("Ground {}", i + 1),
                shape: Shape::Model(relative(self.project, &file)),
                texture: Some(texture.clone()),
                material: Material {
                    shading: Shading::Pbr,
                    roughness: layers.roughness[0],
                    normal_map: Some(normal_map.clone()),
                    terrain: Some(layers),
                    ..Default::default()
                },
                roblox: Some(RobloxData {
                    class: "TerrainRegion".into(),
                    anchored: true,
                    can_collide: true,
                    props: [("Tile".to_string(), format!("{} {}", tile.origin.x.div_euclid(t::TILE), tile.origin.z.div_euclid(t::TILE)).into())].into(),
                    ..Default::default()
                }),
                ..Default::default()
            });
        }
        self.terrain = Some((tiles.len(), triangles));
        out
    }

    /// The grounds the place's scripts may fill the terrain with (None: they leave it alone).
    fn mentions_terrain(&self) -> Option<Vec<String>> {
        let uses = ["FillBlock", "FillBall", "FillCylinder", "FillWedge", "FillRegion", "WriteVoxels", "ReplaceMaterial"];
        let sources = self.dom.descendants().filter_map(|i| match get(i, "Source") {
            Some(Variant::String(s)) => Some(s.as_str()),
            _ => None,
        });
        let digging: Vec<&str> = sources.filter(|s| uses.iter().any(|u| s.contains(u))).collect();
        let named = |m: &&&str| digging.iter().any(|s| s.contains(&format!("Material.{m}")));
        (!digging.is_empty()).then(|| crate::roblox_terrain::MATERIALS.iter().filter(named).map(|m| m.to_string()).collect())
    }

    /// The place's own material (a MaterialVariant) shown for `material`: the one called `name`,
    /// or with no name, the one MaterialService has standing in for that material everywhere.
    fn variant_for(&self, material: &str, name: &str) -> Option<&'a Instance> {
        let service = self.materials?;
        let name = if name.is_empty() {
            match get(service, &format!("{material}Name"))? {
                Variant::String(s) => s.as_str(),
                _ => return None,
            }
        } else {
            name
        };
        let dom = self.dom;
        dom.descendants_of(service.referent()).find(|v| {
            v.class == "MaterialVariant" && v.name == name && enum_value(v, "BaseMaterial").and_then(material_name) == Some(material)
        })
    }

    /// Gives a terrain ground a material's own pictures.
    fn dress(&self, ground: &mut crate::roblox_terrain::Ground, look: Pictures) {
        ground.pictures = Some((self.project.join(look.color), look.normal.map(|n| self.project.join(n))));
        ground.tile = look.tile;
        //terrain has one roughness for each ground: the picture's average
        if let Some(average) = look.roughness.and_then(|r| crate::roblox_materials::average_color(&self.project.join(r))) {
            ground.roughness = average.x.max(0.2);
        }
    }

    /// A MaterialVariant's (or TerrainDetail's) pictures, in the project.
    fn variant_pictures(&mut self, variant: &Instance) -> Option<Pictures> {
        let mut picture = |now: &str, old: &str| {
            let id = content(variant, now).or_else(|| content(variant, old))?;
            self.assets.image(&id)
        };
        let color = picture("ColorMapContent", "ColorMap")?;
        let normal = picture("NormalMapContent", "NormalMap");
        let roughness = picture("RoughnessMapContent", "RoughnessMap");
        let metalness = picture("MetalnessMapContent", "MetalnessMap").map(|m| crate::roblox_assets::metalness(self.project, &m).unwrap_or(m));
        Some(Pictures { color, normal, roughness, metalness, tile: float(variant, "StudsPerTile").unwrap_or(10.0).max(0.1) })
    }

    /// A MeshPart's SurfaceAppearance child: its PBR pictures.
    fn surface_appearance(&self, instance: &Instance) -> Option<&'a Instance> {
        let dom = self.dom;
        instance.children().iter().filter_map(|&c| dom.get_by_ref(c)).find(|c| c.class == "SurfaceAppearance")
    }

    /// A part's old-style mesh child, which changes the shape it shows.
    fn special_mesh(&self, instance: &Instance) -> Option<&'a Instance> {
        let dom = self.dom;
        instance.children().iter().filter_map(|&c| dom.get_by_ref(c)).find(|c| matches!(c.class.as_str(), "SpecialMesh" | "BlockMesh" | "CylinderMesh"))
    }

    /// Whether a MeshPart may bend: it has Bones, it's layered clothing, or it's of a character.
    fn bends(&self, instance: &Instance) -> bool {
        let of_character = || self.dom.get_by_ref(instance.parent()).is_some_and(|model| {
            crate::skeleton::has(&instance.name) && model.children().iter().any(|r| self.dom.get_by_ref(*r).is_some_and(|i| i.class == "Humanoid"))
        });
        self.dom.descendants_of(instance.referent()).any(|i| i.class == "Bone" || i.class == "WrapLayer") || of_character()
    }

    fn light(&mut self, instance: &Instance) -> Option<Light> {
        let kind = match instance.class.as_str() {
            "PointLight" => LightKind::Point,
            "SpotLight" | "SurfaceLight" => LightKind::Spot,
            _ => return None,
        };
        self.lights += 1;
        let half = float(instance, "Angle").unwrap_or(90.0).clamp(1.0, 179.0) / 2.0;
        Some(Light {
            kind,
            color: color(instance, "Color").unwrap_or(Vec3::ONE),
            intensity: float(instance, "Brightness").unwrap_or(1.0),
            range: float(instance, "Range").unwrap_or(8.0),
            shadows: boolean(instance, "Shadows").unwrap_or(false),
            inner_angle: half * 0.8,
            outer_angle: half,
            panel: [0.0; 2],
        })
    }

    /// Writes a script's source next to the scene, named the way Rojo names them.
    fn script(&mut self, instance: &Instance, e: &mut Entity, path: &Path) -> Result<(), String> {
        let source = match instance.properties.get(&ustr("Source")) {
            Some(Variant::String(s)) => s.clone(),
            Some(Variant::BinaryString(b)) => String::from_utf8_lossy(AsRef::<[u8]>::as_ref(b)).to_string(),
            _ => String::new(),
        };
        let suffix = match instance.class.as_str() {
            "LocalScript" => ".client.luau",
            "Script" if enum_value(instance, "RunContext") == Some(2) => ".client.luau",
            "Script" => ".server.luau",
            _ => ".luau",
        };
        let dir = self.scripts_dir.join(path);
        let base = file_safe(&instance.name);
        let mut file = dir.join(format!("{base}{suffix}"));
        let mut n = 2;
        while self.used_paths.contains(&file) {
            file = dir.join(format!("{base} {n}{suffix}"));
            n += 1;
        }
        std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn't make {}: {e}", dir.display()))?;
        self.script_images.extend(asset_uris(&source));
        self.scripts_have_emoji |= source.chars().any(crate::emoji::is_emoji);
        std::fs::write(&file, source).map_err(|e| format!("Couldn't write {}: {e}", file.display()))?;
        self.used_paths.insert(file.clone());
        self.scripts += 1;
        let disabled = boolean(instance, "Disabled").unwrap_or(false) || boolean(instance, "Enabled") == Some(false);
        let data = e.roblox.get_or_insert_with(Default::default);
        data.source = Some(relative(self.project, &file));
        data.disabled = disabled;
        Ok(())
    }

    /// Lighting's time of day, brightness, ambient, fog and post effects become the scene's sun
    /// and Lighting settings.
    fn lighting(&mut self, lighting: &Instance) {
        let s = &mut self.scene.settings;
        s.sky = true;
        s.shadows = boolean(lighting, "GlobalShadows").unwrap_or(true);
        let ambient = color(lighting, "Ambient").unwrap_or(Vec3::ZERO);
        let outdoor = color(lighting, "OutdoorAmbient").unwrap_or(Vec3::splat(0.5));
        //the more of the surroundings' light there is, the less of the flat light
        let diffuse = float(lighting, "EnvironmentDiffuseScale").unwrap_or(0.0).clamp(0.0, 1.0);
        s.ambient = ambient.max(outdoor) * (0.6 - 0.4 * diffuse);
        s.indoor_ambient = Some(ambient * INDOOR);
        let fog_end = float(lighting, "FogEnd").unwrap_or(100_000.0);
        if fog_end < 5_000.0 {
            let fog_start = float(lighting, "FogStart").unwrap_or(0.0).clamp(0.0, fog_end);
            s.fog_start = fog_start;
            s.fog_density = 3.0 / (fog_end - fog_start).max(1.0);
            s.fog_color = Some(color(lighting, "FogColor").unwrap_or(Vec3::splat(0.75)));
        }
        s.exposure = 2f32.powf(float(lighting, "ExposureCompensation").unwrap_or(0.0).clamp(-3.0, 3.0));
        let specular = float(lighting, "EnvironmentSpecularScale").unwrap_or(0.0);
        s.environment_intensity = (0.4 + diffuse.max(specular) * 0.6).clamp(0.0, 1.5);
        //Roblox's 0-1 softness (0.2 by default) as shadow-map texels of blur
        s.shadow_softness = 0.5 + float(lighting, "ShadowSoftness").unwrap_or(0.2).clamp(0.0, 1.0) * 4.0;

        let clock = float(lighting, "ClockTime")
            .or_else(|| match lighting.properties.get(&ustr("TimeOfDay")) {
                Some(Variant::String(t)) => parse_time(t),
                _ => None,
            })
            .unwrap_or(14.0);
        let latitude = float(lighting, "GeographicLatitude").unwrap_or(41.73);
        s.sun_from_time = true;
        s.time_of_day = clock.rem_euclid(24.0);
        s.latitude = latitude;

        //the sun light itself; while "Time of day" is on, the clock aims it
        let (direction, height) = crate::scene::sun_at(clock, latitude);
        let direction = if height < 0.05 { -direction } else { direction };
        let intensity = (float(lighting, "Brightness").unwrap_or(2.0) * 1.07).clamp(0.3, 5.0);
        let rotation = Quat::from_rotation_arc(Vec3::NEG_Z, direction);
        let mut sun = Entity {
            name: "Sun".into(),
            light: Some(Light { kind: LightKind::Directional, intensity, shadows: true, ..Default::default() }),
            ..Default::default()
        };
        sun.transform.set_from_matrix(Mat4::from_quat(rotation));
        self.scene.add(sun);

        //post effects and Atmosphere live inside Lighting
        let dom = self.dom;
        for child in lighting.children().iter().filter_map(|r| dom.get_by_ref(*r)) {
            if boolean(child, "Enabled") == Some(false) {
                continue;
            }
            let s = &mut self.scene.settings;
            match child.class.as_str() {
                "Sky" => {
                    if boolean(child, "CelestialBodiesShown") != Some(false) {
                        s.sun_disc = float(child, "SunAngularSize").unwrap_or(21.0).clamp(0.0, 60.0);
                    }
                    //newer places name them SkyboxFrontContent and so on
                    let faces: Vec<String> = crate::roblox_sky::FACES.iter().zip(crate::roblox_sky::FACES_NOW)
                        .filter_map(|(old, now)| content(child, now).filter(|c| !c.is_empty()).or_else(|| content(child, old)))
                        .filter(|c| !c.is_empty())
                        .collect();
                    if faces.len() == 6 {
                        self.sky_faces = Some(faces);
                    } else {
                        *self.not_yet.entry("Sky".into()).or_default() += 1;
                    }
                }
                class => crate::looks::light(s, class, |name| float(child, name), |name| color(child, name)),
            }
        }
    }

    /// The Clouds in a place's Terrain.
    fn clouds(&mut self, terrain: &Instance) {
        let dom = self.dom;
        let Some(clouds) = terrain.children().iter().filter_map(|&c| dom.get_by_ref(c)).find(|c| c.class == "Clouds") else { return };
        if boolean(clouds, "Enabled") == Some(false) {
            return;
        }
        let s = &mut self.scene.settings;
        s.cloud_cover = float(clouds, "Cover").unwrap_or(0.5).clamp(0.0, 1.0);
        s.cloud_density = float(clouds, "Density").unwrap_or(0.7).clamp(0.0, 1.0);
        s.cloud_color = color(clouds, "Color").unwrap_or(Vec3::ONE);
    }

    /// No camera in the file: look at the spawn point (or the middle of the world) from above.
    fn default_camera(&mut self) {
        let target = self.spawn.unwrap_or(Vec3::ZERO);
        let eye = target + Vec3::new(0.0, 12.0, 24.0);
        let mut camera = Entity { name: "Main Camera".into(), camera: Some(CameraComponent { fov: 70.0, ..Default::default() }), ..Default::default() };
        let forward = (target - eye).normalize();
        let right = forward.cross(Vec3::Y).normalize();
        let up = right.cross(forward);
        let rotation = Mat3::from_cols(right, up, -forward);
        camera.transform.set_from_matrix(Mat4::from_rotation_translation(Quat::from_mat3(&rotation), eye));
        self.scene.add(camera);
    }
}

/// A material's pictures (paths in the project), and studs per repeat of them.
struct Pictures {
    color: String,
    normal: Option<String>,
    roughness: Option<String>,
    metalness: Option<String>,
    tile: f32,
}

fn get<'i>(instance: &'i Instance, name: &str) -> Option<&'i Variant> {
    instance.properties.get(&ustr(name))
}

fn cframe(instance: &Instance) -> Option<Mat4> {
    match get(instance, "CFrame")? {
        Variant::CFrame(cf) => {
            let o = &cf.orientation;
            //Roblox stores the rotation by rows
            let rows = Mat3::from_cols(vec3(o.x), vec3(o.y), vec3(o.z));
            let rotation = rows.transpose();
            let mut m = Mat4::from_mat3(rotation);
            m.w_axis = vec3(cf.position).extend(1.0);
            Some(m)
        }
        _ => None,
    }
}

fn vec3(v: rbx_dom_weak::types::Vector3) -> Vec3 {
    Vec3::new(v.x, v.y, v.z)
}

fn vector3(instance: &Instance, name: &str) -> Option<Vec3> {
    match get(instance, name)? {
        Variant::Vector3(v) => Some(vec3(*v)),
        _ => None,
    }
}

fn float(instance: &Instance, name: &str) -> Option<f32> {
    match get(instance, name)? {
        Variant::Float32(f) => Some(*f),
        Variant::Float64(f) => Some(*f as f32),
        Variant::Int32(i) => Some(*i as f32),
        _ => None,
    }
}

fn boolean(instance: &Instance, name: &str) -> Option<bool> {
    match get(instance, name)? {
        Variant::Bool(b) => Some(*b),
        _ => None,
    }
}

fn enum_value(instance: &Instance, name: &str) -> Option<u32> {
    match get(instance, name)? {
        Variant::Enum(e) => Some(e.to_u32()),
        _ => None,
    }
}

/// A colour, 0 to 1 (Roblox colours are sRGB, like Mobius's).
fn color(instance: &Instance, name: &str) -> Option<Vec3> {
    match get(instance, name)? {
        Variant::Color3(c) => Some(Vec3::new(c.r, c.g, c.b)),
        Variant::Color3uint8(c) => Some(Vec3::new(c.r as f32, c.g as f32, c.b as f32) / 255.0),
        Variant::BrickColor(b) => {
            let c = b.to_color3uint8();
            Some(Vec3::new(c.r as f32, c.g as f32, c.b as f32) / 255.0)
        }
        _ => None,
    }
}

/// Roblox's newer Content properties and the classic names scripts still use for them.
const CLASSIC_NAMES: [(&str, &str); 10] = [
    ("AnimationContent", "AnimationId"),
    ("MeshContent", "MeshId"),
    ("TextureContent", "Texture"),
    ("ImageContent", "Image"),
    ("HoverImageContent", "HoverImage"),
    ("PressedImageContent", "PressedImage"),
    ("ColorMapContent", "ColorMap"),
    ("NormalMapContent", "NormalMap"),
    ("SoundContent", "SoundId"),
    ("AudioContent", "SoundId"),
];

/// The few part properties (besides those Mobius has fields for) kept for the inspector and scripts.
/// A SpawnLocation's own properties (which team it's for).
const SPAWN_PROPERTIES: [&str; 5] = ["TeamColor", "Neutral", "AllowTeamChangeOnTouch", "Enabled", "Duration"];
/// (CustomPhysicalProperties: its own weight and grip. Without it a tumbleweed made ten times
/// lighter than plastic stopped a car dead.)
const PART_PROPERTIES: [&str; 7] = ["Reflectance", "CanQuery", "Massless", "Locked", "CollisionGroup", "RootPriority", "CustomPhysicalProperties"];

/// How bright Roblox's Ambient is indoors, as a Mobius light.
const INDOOR: f32 = 0.25;

/// Properties scripts can't read, or that every entity already has.
const SKIPPED_PROPERTIES: [&str; 12] = [
    "Name", "Parent", "Archivable", "Tags", "AttributesSerialize", "Source", "LinkedSource", "ScriptGuid", "UniqueId",
    "HistoryId", "SourceAssetId", "Capabilities",
];

/// The animation in a file of Roblox's (a KeyframeSequence).
pub fn clip_of(bytes: &[u8]) -> Result<crate::animation::Clip, String> {
    use crate::animation::{priority, At, Clip, Key, Mark};
    let dom = read_dom(bytes)?;
    if dom.descendants().any(|i| i.class == "CurveAnimation") {
        return Err("it's one of the curve editor's, which Mobius can't play yet: export it as a KeyframeSequence".into());
    }
    let sequence = dom.descendants().find(|i| i.class == "KeyframeSequence").ok_or("there's no animation in it")?;
    let item = |i: &Instance, key: &str| match i.properties.get(&key.into()) {
        Some(Variant::Enum(e)) => enum_item(i.class.as_str(), key, e.to_u32()).map(|(_, name)| name.to_string()),
        _ => None,
    };
    let number = |i: &Instance, key: &str| match i.properties.get(&key.into()) {
        Some(Variant::Float32(f)) => Some(*f),
        _ => None,
    };
    let looped = matches!(sequence.properties.get(&"Loop".into()), Some(Variant::Bool(true)));
    let mut clip = Clip { looped, priority: item(sequence, "Priority").map_or(2, |p| priority(&p)), ..Default::default() };
    for frame in sequence.children().iter().filter_map(|r| dom.get_by_ref(*r)).filter(|i| i.class == "Keyframe") {
        let time = number(frame, "Time").unwrap_or(0.0);
        let mut mark = Mark { time, name: frame.name.clone(), markers: vec![] };
        for i in dom.descendants_of(frame.referent()) {
            if i.class == "KeyframeMarker" {
                let value = match i.properties.get(&"Value".into()) { Some(Variant::String(s)) => s.clone(), _ => String::new() };
                mark.markers.push((i.name.clone(), value));
            } else if i.class == "Pose" && number(i, "Weight") != Some(0.0) && let Some(at) = cframe(i) {
                let pose = At::of(at);
                let (style, way) = (item(i, "EasingStyle").unwrap_or_default(), item(i, "EasingDirection").unwrap_or_default());
                clip.parts.entry(i.name.clone()).or_default().push(Key { time, pose, style, way });
            }
        }
        clip.marks.push(mark);
    }
    Ok(clip.in_order())
}

/// The place's collision groups: a version, how many, then for each its number, what it collides
/// with (a length, then that many bytes of a bit for each group) and its name (the same way).
fn collision_groups(bytes: &[u8]) -> serde_json::Value {
    let (mut names, mut masks) = (vec![], vec![]);
    let mut rest = bytes.get(2..).unwrap_or_default();
    let mut field = |skip: usize| {
        let length = *rest.get(skip)? as usize;
        let found = rest.get(skip + 1..skip + 1 + length)?;
        let first = rest[0] as usize;
        rest = &rest[skip + 1 + length..];
        Some((first, found))
    };
    for _ in 0..bytes.get(1).copied().unwrap_or(0) {
        let (Some((index, mask)), Some((_, name))) = (field(1), field(0)) else { break };
        if index < 32 {
            names.resize(names.len().max(index + 1), String::new());
            masks.resize(masks.len().max(index + 1), u32::MAX);
            masks[index] = mask.iter().take(4).enumerate().fold(0, |m, (i, b)| m | (*b as u32) << (8 * i));
            names[index] = String::from_utf8_lossy(name).to_string();
        }
    }
    serde_json::json!({ "t": "Groups", "names": names, "masks": masks })
}

/// Properties of a class that Mobius keeps in the entity itself (a light's Color is the light's).
fn kept_in_entity(class: &str, name: &str) -> bool {
    match class {
        "PointLight" | "SpotLight" | "SurfaceLight" => matches!(name, "Color" | "Brightness" | "Range" | "Enabled" | "Face"),
        "Attachment" | "Bone" | "Camera" => name == "CFrame",
        "Script" | "LocalScript" | "ModuleScript" => matches!(name, "Disabled" | "Enabled" | "DefinesCapabilities"),
        "Decal" | "Texture" => matches!(name, "Color3" | "Transparency" | "Face"),
        _ => false,
    }
}

/// A property's value as JSON for `RobloxData::props`: plain values as they are, the rest as
/// {"t": type, "v": numbers}. None for types scripts don't get yet.
fn variant_json(class: &str, name: &str, value: &Variant) -> Option<serde_json::Value> {
    use serde_json::json;
    Some(match value {
        Variant::String(s) if s.len() <= 100_000 => json!(s),
        Variant::Bool(b) => json!(b),
        Variant::Float32(f) => json!(f),
        Variant::Float64(f) => json!(f),
        Variant::Int32(i) => json!(i),
        Variant::Int64(i) => json!(i),
        Variant::ContentId(c) => json!(c.as_str()),
        Variant::Content(c) => match c.value() {
            ContentType::Uri(uri) => json!(uri),
            _ => return None,
        },
        Variant::Vector3(v) => json!({ "t": "Vector3", "v": [v.x, v.y, v.z] }),
        Variant::Vector2(v) => json!({ "t": "Vector2", "v": [v.x, v.y] }),
        Variant::Color3(c) => json!({ "t": "Color3", "v": [c.r, c.g, c.b] }),
        Variant::Color3uint8(c) => json!({ "t": "Color3", "v": [c.r as f32 / 255.0, c.g as f32 / 255.0, c.b as f32 / 255.0] }),
        Variant::BrickColor(b) => {
            let c = b.to_color3uint8();
            json!({ "t": "BrickColor", "v": [c.r as f32 / 255.0, c.g as f32 / 255.0, c.b as f32 / 255.0] })
        }
        Variant::CFrame(cf) => {
            let (p, m) = (cf.position, cf.orientation);
            json!({ "t": "CFrame", "v": [p.x, p.y, p.z, m.x.x, m.x.y, m.x.z, m.y.x, m.y.y, m.y.z, m.z.x, m.z.y, m.z.z] })
        }
        Variant::UDim(u) => json!({ "t": "UDim", "v": [u.scale, u.offset] }),
        Variant::UDim2(u) => json!({ "t": "UDim2", "v": [u.x.scale, u.x.offset, u.y.scale, u.y.offset] }),
        Variant::NumberRange(r) => json!({ "t": "NumberRange", "v": [r.min, r.max] }),
        Variant::Enum(e) => {
            let (enum_name, item) = enum_item(class, name, e.to_u32())?;
            json!({ "t": "Enum", "e": enum_name, "v": item })
        }
        //(an attribute holding an Enum: it says which enum itself)
        Variant::EnumItem(item) => {
            let database = rbx_reflection_database::get().ok()?;
            let descriptor = database.enums.get(item.ty.as_str())?;
            let name = descriptor.items.iter().find(|(_, v)| **v == item.value).map(|(k, _)| *k)?;
            json!({ "t": "Enum", "e": descriptor.name, "v": name })
        }
        Variant::Ref(r) if r.is_some() => json!({ "t": "Ref", "r": r.to_string() }),
        Variant::Font(f) => json!({
            "t": "Font",
            "f": f.family,
            "w": f.weight.as_u16(),
            "s": if matches!(f.style, rbx_dom_weak::types::FontStyle::Italic) { "Italic" } else { "Normal" },
        }),
        //flattened: time, r, g, b for each keypoint
        Variant::ColorSequence(c) => json!({
            "t": "ColorSequence",
            "v": c.keypoints.iter().flat_map(|k| [k.time, k.color.r, k.color.g, k.color.b]).collect::<Vec<f32>>(),
        }),
        //time, value, envelope for each keypoint
        Variant::NumberSequence(n) => json!({
            "t": "NumberSequence",
            "v": n.keypoints.iter().flat_map(|k| [k.time, k.value, k.envelope]).collect::<Vec<f32>>(),
        }),
        Variant::Rect(r) => json!({ "t": "Rect", "v": [r.min.x, r.min.y, r.max.x, r.max.y] }),
        //density, friction, elasticity (and their weights): physics reads them
        Variant::PhysicalProperties(rbx_dom_weak::types::PhysicalProperties::Custom(p)) => json!({
            "t": "PhysicalProperties",
            "v": [p.density(), p.friction(), p.elasticity(), p.friction_weight(), p.elasticity_weight()],
        }),
        _ => return None,
    })
}

/// An enum property's type and item names (Material, "Plastic"), from Roblox's API description.
fn enum_item(class: &str, property: &str, value: u32) -> Option<(&'static str, &'static str)> {
    let database = rbx_reflection_database::get().ok()?;
    let mut class = database.classes.get(class)?;
    loop {
        if let Some(descriptor) = class.properties.get(property) {
            let rbx_reflection::DataType::Enum(enum_name) = descriptor.data_type else { return None };
            let descriptor = database.enums.get(enum_name)?;
            let item = descriptor.items.iter().find(|(_, v)| **v == value).map(|(k, _)| *k)?;
            return Some((descriptor.name, item));
        }
        class = database.classes.get(class.superclass?)?;
    }
}

/// The "rbxassetid://123" (and "rbxasset://textures/...") references in a script's source.
fn asset_uris(source: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (prefix, digits) in [("rbxassetid://", true), ("rbxasset://", false)] {
        let mut rest = source;
        while let Some(at) = rest.find(prefix) {
            let tail = &rest[at + prefix.len()..];
            let len = tail.find(|c: char| if digits { !c.is_ascii_digit() } else { matches!(c, '"' | '\'' | ']' | ' ' | '\n' | ')') }).unwrap_or(tail.len());
            if len > 0 && (digits || tail[..len].ends_with(".png") || tail[..len].ends_with(".jpg")) {
                out.push(format!("{prefix}{}", &tail[..len]));
            }
            rest = &tail[len..];
        }
    }
    //bare numbers kept to build ids from later ("rbxassetid://" .. Config.Music.id): `id = 123...`
    let bytes = source.as_bytes();
    let mut at = 0;
    while let Some(found) = source[at..].find(|c: char| c == '=' || c == ':') {
        let sign = at + found;
        at = sign + 1;
        let before = source[..sign].trim_end();
        let name: String = before.chars().rev().take_while(|c| c.is_alphanumeric() || *c == '_').collect::<Vec<_>>().into_iter().rev().collect();
        if !name.to_ascii_lowercase().ends_with("id") {
            continue;
        }
        let after = source[at..].trim_start();
        let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        let next = after[digits.len()..].chars().next();
        if digits.len() >= 6 && !matches!(next, Some('.' | 'x' | 'e')) && bytes.get(sign + 1) != Some(&b'=') {
            out.push(format!("rbxassetid://{digits}"));
        }
    }
    out
}

/// An asset reference ("rbxassetid://123"), if it's set.
/// An AudioEmitter's distance curve as places keep it: a version, then each point's distance and
/// volume. They come out one after another.
fn attenuation(bytes: &[u8]) -> Vec<f32> {
    let Some((0, points)) = bytes.split_first().map(|(version, rest)| (*version, rest)) else { return Vec::new() };
    let numbers: Vec<f32> = points.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    if numbers.len() % 2 != 0 || numbers.iter().any(|n| !n.is_finite()) { Vec::new() } else { numbers }
}

fn content(instance: &Instance, name: &str) -> Option<String> {
    let s = match get(instance, name)? {
        Variant::ContentId(c) => c.as_str().to_string(),
        Variant::Content(c) => match c.value() {
            ContentType::Uri(uri) => uri.clone(),
            _ => return None,
        },
        Variant::String(s) => s.clone(),
        _ => return None,
    };
    (!s.is_empty()).then_some(s)
}

/// The turn that points -Z (a light's forward) out of a part's face (Enum.NormalId).
fn face_rotation(face: u32) -> Quat {
    let (x, y) = match face {
        0 => (0.0, -90.0), // Right: +X
        1 => (90.0, 0.0),  // Top: +Y
        2 => (0.0, 180.0), // Back: +Z
        3 => (0.0, 90.0),  // Left: -X
        4 => (-90.0, 0.0), // Bottom: -Y
        _ => (0.0, 0.0),   // Front: -Z
    };
    Quat::from_euler(EulerRot::XYZ, f32::to_radians(x), f32::to_radians(y), 0.0)
}

/// "14:30:00" -> 14.5
fn parse_time(text: &str) -> Option<f32> {
    let mut parts = text.split(':').map(|p| p.trim().parse::<f32>());
    let h = parts.next()?.ok()?;
    let m = parts.next().and_then(Result::ok).unwrap_or(0.0);
    let s = parts.next().and_then(Result::ok).unwrap_or(0.0);
    Some(h + m / 60.0 + s / 3600.0)
}

/// A name that's safe as a file or folder name everywhere.
pub fn file_safe(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c })
        .take(100)
        .collect();
    let cleaned = cleaned.trim().trim_end_matches('.').to_string();
    if cleaned.is_empty() { "_".into() } else { cleaned }
}

/// Whether two placements are the same, to within rounding. How far off each side may be goes by
/// how long that side is, and not by how far from the middle of the world it all is (far out,
/// that once let parts through a stud out of place).
fn close(a: Mat4, b: Mat4) -> bool {
    let sides = [(a.x_axis, b.x_axis), (a.y_axis, b.y_axis), (a.z_axis, b.z_axis)]
        .iter().all(|(x, y)| (*x - *y).truncate().length() <= 1e-3 + 2e-4 * y.truncate().length());
    sides && a.w_axis.distance(b.w_axis) <= 2e-3 + 2e-6 * b.w_axis.truncate().length()
}

/// No stretch: children placed under it keep their shape.
fn is_rigid(m: Mat4) -> bool {
    let (scale, _, _) = m.to_scale_rotation_translation();
    (scale - Vec3::ONE).abs().max_element() < 1e-3
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbx_dom_weak::types::{CFrame, Color3uint8, Enum, Matrix3, Vector3};
    use rbx_dom_weak::InstanceBuilder;

    fn part(name: &str, position: Vec3, size: Vec3) -> InstanceBuilder {
        InstanceBuilder::new("Part")
            .with_name(name)
            .with_property("CFrame", CFrame::new(Vector3::new(position.x, position.y, position.z), Matrix3::identity()))
            .with_property("Size", Vector3::new(size.x, size.y, size.z))
            .with_property("Color", Color3uint8::new(255, 0, 0))
            .with_property("Anchored", true)
    }

    /// A small place written with rbx_binary, the way Studio would save it.
    fn place() -> Vec<u8> {
        let turned = CFrame::new(Vector3::new(0.0, 5.0, 0.0), Matrix3::from_angles_ish(0.0, 45.0));
        let workspace = InstanceBuilder::new("Workspace")
            .with_name("Workspace")
            .with_child(part("Baseplate", Vec3::new(0.0, -0.5, 0.0), Vec3::new(64.0, 1.0, 64.0)))
            .with_child(
                InstanceBuilder::new("Model").with_name("House").with_child(
                    part("Wall", Vec3::new(10.0, 3.0, 0.0), Vec3::new(1.0, 6.0, 8.0))
                        .with_child(part("Turned", Vec3::ZERO, Vec3::ONE).with_property("CFrame", turned))
                        .with_child(InstanceBuilder::new("PointLight").with_name("Lamp")),
                ),
            )
            .with_child(part("Ball", Vec3::new(0.0, 2.0, 0.0), Vec3::splat(3.0)).with_property("Shape", Enum::from_u32(0))
                .with_property("CustomPhysicalProperties", rbx_dom_weak::types::PhysicalProperties::Custom(rbx_dom_weak::types::CustomPhysicalProperties::new(0.1, 0.3, 0.5, 1.0, 1.0, 1.0))))
            .with_child(InstanceBuilder::new("WedgePart").with_name("Ramp"));
        let script = InstanceBuilder::new("Script").with_name("Main").with_property("Source", "print('hi')");
        let storage = InstanceBuilder::new("ServerScriptService").with_name("ServerScriptService").with_child(script);
        let lighting = InstanceBuilder::new("Lighting").with_name("Lighting").with_property("ClockTime", 14.0f32);
        let dom = WeakDom::new(InstanceBuilder::new("DataModel").with_children([workspace, storage, lighting]));
        let mut bytes = Vec::new();
        rbx_binary::to_writer(&mut bytes, &dom, dom.root().children()).unwrap();
        bytes
    }

    trait AnglesIsh {
        fn from_angles_ish(x: f32, y: f32) -> Matrix3;
    }
    impl AnglesIsh for Matrix3 {
        fn from_angles_ish(x: f32, y: f32) -> Matrix3 {
            let m = Mat3::from_euler(EulerRot::XYZ, x.to_radians(), y.to_radians(), 0.0).transpose();
            let v = |c: Vec3| Vector3::new(c.x, c.y, c.z);
            Matrix3::new(v(m.x_axis), v(m.y_axis), v(m.z_axis))
        }
    }

    #[test]
    fn imports_a_place() {
        let dir = std::env::temp_dir().join(format!("mobius-rbx-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Test Place.rbxl");
        std::fs::write(&file, place()).unwrap();

        let imported = import(&file, &dir, Default::default()).unwrap();
        assert_eq!(imported.scene, "Roblox/Test Place/Test Place.wscene");
        let scene = crate::scene::load_scene(&dir.join(&imported.scene)).unwrap();
        let find = |name: &str| scene.entities.iter().find(|e| e.name == name).unwrap_or_else(|| panic!("no {name}"));

        let wall = find("Wall");
        assert_eq!(wall.shape, Shape::Primitive("cube".into()));
        assert!((wall.color.x - 1.0).abs() < 1e-3);
        assert!(wall.roblox.as_ref().unwrap().anchored);
        let world = scene.world_matrix(wall.id);
        assert!(close(world, Mat4::from_scale_rotation_translation(Vec3::new(1.0, 6.0, 8.0), Quat::IDENTITY, Vec3::new(10.0, 3.0, 0.0))));

        //a turned part under a stretched one can't stay under it, but must land in the same place
        let turned = find("Turned");
        assert_eq!(turned.parent, Some(find("House").id));
        let want = Mat4::from_rotation_translation(Quat::from_rotation_y(45f32.to_radians()), Vec3::new(0.0, 5.0, 0.0));
        assert!(close(scene.world_matrix(turned.id), want));

        //the lamp sits on the wall, not stretched with it in a way that moves it
        let lamp = find("Lamp");
        assert!(lamp.light.is_some());
        assert!(scene.world_matrix(lamp.id).w_axis.truncate().distance(Vec3::new(10.0, 3.0, 0.0)) < 1e-3);

        assert_eq!(find("Ball").shape, Shape::Primitive("sphere".into()));
        //its own weight and grip come too (others go by their material)
        let (density, friction) = crate::constraints::physical(find("Ball")).expect("the ball's own weight");
        assert!((density - 0.1).abs() < 1e-4 && (friction - 0.3).abs() < 1e-4, "{density} {friction}");
        assert!(crate::constraints::physical(find("Wall")).is_none());
        assert_eq!(find("Ramp").shape, Shape::Primitive("wedge".into()));
        assert!(!find("ServerScriptService").active);
        let main = find("Main").roblox.clone().unwrap();
        let source = main.source.unwrap();
        assert_eq!(source, "Roblox/Test Place/Scripts/ServerScriptService/Main.server.luau");
        assert_eq!(std::fs::read_to_string(dir.join(source)).unwrap(), "print('hi')");
        assert!(scene.entities.iter().any(|e| e.camera.is_some()));
        assert!(scene.entities.iter().any(|e| e.light.as_ref().is_some_and(|l| l.kind == LightKind::Directional)));

        //importing again makes a new folder rather than writing over the first
        assert_eq!(import(&file, &dir, Default::default()).unwrap().scene, "Roblox/Test Place 2/Test Place 2.wscene");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What scripts require by number comes along, and what that requires, and they run.
    #[test]
    fn models_by_number() {
        let code = "local ID = 222222\nlocal m = require(111111)\n-- require(333333)\nrequire( ID ).go() require(script.Kit) prerequire(444444)";
        assert_eq!(required(code), [111111, 222222]);

        let model = |name: &str, source: &str, kid: Option<(&str, &str)>| {
            let module = |name: &str, source: &str| InstanceBuilder::new("ModuleScript").with_name(name).with_property("Source", source);
            let root = module(name, source).with_children(kid.map(|(name, source)| module(name, source)));
            let dom = WeakDom::new(InstanceBuilder::new("DataModel").with_child(root));
            let mut bytes = Vec::new();
            rbx_binary::to_writer(&mut bytes, &dom, dom.root().children()).unwrap();
            bytes
        };
        let mut dom = read_dom(&place()).unwrap();
        let service = dom.root().children().iter().copied().find(|r| dom.get_by_ref(*r).unwrap().class == "ServerScriptService").unwrap();
        let main = r#"
            print("sum", require(111111).add(2, 3), require(111111) == require(111111))
            local asset = game:GetService("InsertService"):LoadAsset(111111)
            print("asset", asset.ClassName, asset.MainModule.Kit.Name, asset.Parent)
            print("missing", select(2, pcall(function() return require(555555) end)))
        "#;
        dom.insert(service, InstanceBuilder::new("Script").with_name("Uses").with_property("Source", main));
        let (added, failed) = add_models(&mut dom, |id| match id {
            111111 => Some(model("MainModule", "local more = require(222222) return { add = function(a, b) return a + b + more + require(script.Kit) end }", Some(("Kit", "return 100")))),
            222222 => Some(model("MainModule", "return 1000", None)),
            _ => None,
        });
        assert_eq!((added, failed.len()), (vec![111111, 222222], 0));
        //(what it came with already isn't asked for again)
        assert!(add_models(&mut dom, |id| { assert_eq!(id, 555555); None }).0.is_empty());

        let dir = std::env::temp_dir().join(format!("mobius-modules-test-{}", std::process::id()));
        let mut convert = Converter::new(&dom, &dir, dir.join("Scripts"));
        let scene = convert.run().unwrap();
        let mut game = crate::testing::Game::start(&scene, &dir);
        for _ in 0..10 {
            game.step(1.0 / 60.0, Default::default());
        }
        let said: Vec<&str> = game.server.world.logs.iter().map(|l| l.text.as_str()).collect();
        assert!(said.contains(&"sum 1105 true"), "{said:?}");
        assert!(said.contains(&"asset Model Kit nil"), "{said:?}");
        assert!(said.iter().any(|l| l.contains("555555") && l.contains("import the place again")), "{said:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BlockMesh, CylinderMesh and SpecialMesh: what's drawn is their size, shape and place,
    /// what's solid is still the part.
    #[test]
    fn old_style_meshes() {
        let dir = std::env::temp_dir().join(format!("mobius-rbx-mesh-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let with = |name: &str, class: &str, kind: Option<u32>| {
            let mut mesh = InstanceBuilder::new(class).with_property("Scale", Vector3::new(0.5, 1.0, 2.0)).with_property("Offset", Vector3::new(0.0, 1.0, 0.0));
            if let Some(kind) = kind {
                mesh = mesh.with_property("MeshType", Enum::from_u32(kind));
            }
            part(name, Vec3::new(0.0, 5.0, 0.0), Vec3::new(4.0, 2.0, 2.0)).with_child(mesh)
        };
        let truss = InstanceBuilder::new("TrussPart").with_name("Truss").with_property("Size", Vector3::new(2.0, 12.0, 2.0));
        let parts = [with("Block", "BlockMesh", None), with("Can", "CylinderMesh", None), with("Head", "SpecialMesh", Some(0)), with("Wedge", "SpecialMesh", Some(2)), truss];
        let dom = WeakDom::new(InstanceBuilder::new("DataModel").with_child(InstanceBuilder::new("Workspace").with_name("Workspace").with_children(parts)));
        let mut bytes = Vec::new();
        rbx_binary::to_writer(&mut bytes, &dom, dom.root().children()).unwrap();
        let file = dir.join("Old.rbxl");
        std::fs::write(&file, bytes).unwrap();
        let imported = import(&file, &dir, Default::default()).unwrap();
        let scene = crate::scene::load_scene(&dir.join(&imported.scene)).unwrap();
        let find = |name: &str| scene.entities.iter().find(|e| e.name == name).unwrap_or_else(|| panic!("no {name}"));
        for (name, shape) in [("Block", "cube"), ("Can", "pillar"), ("Head", "head"), ("Wedge", "wedge")] {
            let e = find(name);
            assert_eq!(e.shape, Shape::Primitive(shape.into()), "{name}");
            let (size, _, at) = e.drawn(scene.world_matrix(e.id)).to_scale_rotation_translation();
            assert!(size.distance(Vec3::new(2.0, 2.0, 4.0)) < 1e-3 && at.distance(Vec3::new(0.0, 6.0, 0.0)) < 1e-3, "{name}: {size} {at}");
            let (solid, world) = e.solid(scene.world_matrix(e.id));
            let (size, _, at) = world.to_scale_rotation_translation();
            assert_eq!(solid, Shape::Primitive("cube".into()));
            assert!(size.distance(Vec3::new(4.0, 2.0, 2.0)) < 1e-3 && at.distance(Vec3::new(0.0, 5.0, 0.0)) < 1e-3, "{name}: {size} {at}");
        }
        assert_eq!(find("Truss").shape, Shape::Primitive("truss 1x6x1".into()));
        assert!(crate::shapes::mesh("truss 1x6x1").is_some());
        assert!(!imported.notes.iter().any(|n| n.contains("Mesh")), "{:?}", imported.notes);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn surface_appearance_and_newer_materials() {
        let dir = std::env::temp_dir().join(format!("mobius-rbx-sa-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        //the mesh and pictures already in the project, so nothing is downloaded
        std::fs::create_dir_all(dir.join("Roblox/Meshes")).unwrap();
        std::fs::create_dir_all(dir.join("Roblox/Assets")).unwrap();
        std::fs::write(dir.join("Roblox/Meshes/123.obj"), "# from a Roblox mesh, size 4 2 8\nv -0.5 -0.5 -0.5\nv 0.5 -0.5 -0.5\nv 0.5 0.5 0.5\nvt 0 0\nvt 1 0\nvt 1 1\nf 1/1 2/2 3/3\n").unwrap();
        for id in [456, 789] {
            crate::roblox_materials::save_png(&dir.join(format!("Roblox/Assets/{id}.png")), &[200; 16], 2, 2).unwrap();
        }
        let look = InstanceBuilder::new("SurfaceAppearance")
            .with_property("ColorMap", rbx_dom_weak::types::ContentId::from("rbxassetid://456"))
            .with_property("NormalMap", rbx_dom_weak::types::ContentId::from("rbxassetid://789"))
            .with_property("AlphaMode", Enum::from_u32(1));
        let mesh = InstanceBuilder::new("MeshPart")
            .with_name("Car")
            .with_property("MeshId", rbx_dom_weak::types::ContentId::from("rbxassetid://123"))
            .with_property("Size", Vector3::new(4.0, 2.0, 8.0))
            .with_child(look);
        let road = part("Road", Vec3::ZERO, Vec3::new(20.0, 1.0, 20.0)).with_property("Material", Enum::from_u32(1376));
        let salt = part("Salt", Vec3::ZERO, Vec3::ONE).with_property("Material", Enum::from_u32(1392));
        let workspace = InstanceBuilder::new("Workspace").with_name("Workspace").with_children([mesh, road, salt]);
        let dom = WeakDom::new(InstanceBuilder::new("DataModel").with_child(workspace));
        let mut bytes = Vec::new();
        rbx_binary::to_writer(&mut bytes, &dom, dom.root().children()).unwrap();
        let file = dir.join("Cars.rbxl");
        std::fs::write(&file, bytes).unwrap();

        let imported = import(&file, &dir, Default::default()).unwrap();
        let scene = crate::scene::load_scene(&dir.join(&imported.scene)).unwrap();
        let find = |name: &str| scene.entities.iter().find(|e| e.name == name).unwrap_or_else(|| panic!("no {name}"));
        let car = find("Car");
        assert_eq!(car.shape, Shape::Model("Roblox/Meshes/123.obj".into()));
        assert_eq!(car.texture.as_deref(), Some("Roblox/Assets/456.png"));
        assert_eq!(car.material.normal_map.as_deref(), Some("Roblox/Assets/789.png"));
        assert!(!imported.notes.iter().any(|n| n.contains("SurfaceAppearance")), "{:?}", imported.notes);
        assert_eq!(find("Road").roblox.as_ref().unwrap().material, "Asphalt");
        assert_eq!(find("Salt").roblox.as_ref().unwrap().material, "Salt");
        assert!(!imported.notes.iter().any(|n| n.contains("unknown material")), "{:?}", imported.notes);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Imports a real place without the editor: MOBIUS_TEST_PLACE=<.rbxl> MOBIUS_TEST_PROJECT=<folder>
    #[test]
    fn reads_distance_curves() {
        let mut bytes = vec![0u8];
        for n in [10.0f32, 1.0, 110.0, 0.09] {
            bytes.extend(n.to_le_bytes());
        }
        assert_eq!(attenuation(&bytes), [10.0, 1.0, 110.0, 0.09]);
        assert!(attenuation(&[0]).is_empty() && attenuation(&[]).is_empty() && attenuation(&bytes[..9][..5]).is_empty());
    }

    /// cargo test --release -- --ignored import_place_from_env --nocapture
    #[test]
    #[ignore]
    fn import_place_from_env() {
        let (Ok(place), Ok(project)) = (std::env::var("MOBIUS_TEST_PLACE"), std::env::var("MOBIUS_TEST_PROJECT")) else { return };
        let started = std::time::Instant::now();
        let imported = import(Path::new(&place), Path::new(&project), Default::default()).unwrap();
        println!("{} in {:.1}s", imported.scene, started.elapsed().as_secs_f32());
        for note in imported.notes {
            println!("  {note}");
        }
    }
}
