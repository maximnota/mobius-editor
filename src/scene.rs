//! What the editor edits: a scene of entities, saved as JSON. The engine only ever sees a copy
//! of this (see `sync.rs`), so undo, play mode and saving are all just copies of a `Scene`.

use glam::{EulerRot, Mat4, Quat, Vec3, Vec4};
use serde::{Deserialize, Serialize};

pub type EntityId = u64;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Transform {
    pub position: Vec3,
    /// Euler angles in degrees, applied X then Y then Z.
    pub rotation: Vec3,
    pub scale: Vec3,
}

impl Default for Transform {
    fn default() -> Self {
        Self { position: Vec3::ZERO, rotation: Vec3::ZERO, scale: Vec3::ONE }
    }
}

impl Transform {
    pub fn quat(&self) -> Quat {
        let r = self.rotation;
        Quat::from_euler(EulerRot::XYZ, r.x.to_radians(), r.y.to_radians(), r.z.to_radians())
    }

    pub fn matrix(&self) -> Mat4 {
        Mat4::from_scale_rotation_translation(self.scale, self.quat(), self.position)
    }

    pub fn set_from_matrix(&mut self, matrix: Mat4) {
        let (scale, rotation, position) = matrix.to_scale_rotation_translation();
        let (x, y, z) = rotation.to_euler(EulerRot::XYZ);
        self.position = position;
        self.scale = scale;
        self.rotation = Vec3::new(x.to_degrees(), y.to_degrees(), z.to_degrees());
    }
}

/// What an entity looks like.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Shape {
    #[default]
    None,
    /// "cube", "sphere", "plane", "pyramid", "circle", "triangle", "quad", "mobius"
    Primitive(String),
    /// A .obj file in the project.
    Model(String),
}

impl Shape {
    pub fn label(&self) -> String {
        match self {
            Shape::None => "None".into(),
            Shape::Primitive(p) => capitalise(p),
            Shape::Model(path) => path.clone(),
        }
    }
}

pub fn capitalise(s: &str) -> String {
    let mut chars = s.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Shading {
    #[default]
    Lit,
    Pbr,
    Unlit,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Material {
    pub shading: Shading,
    pub metallic: f32,
    pub roughness: f32,
    pub shininess: f32,
    /// Keeps the texture blocky (for pixel art) instead of smoothing it.
    pub pixel_art: bool,
    /// A normal map (project-relative path) for bumps.
    pub normal_map: Option<String>,
    /// Pictures of how rough and how metal each spot is (PBR), in place of the numbers above.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roughness_map: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metallic_map: Option<String>,
    /// Studs per repeat of the texture, laid onto each face so it tiles instead of stretching
    /// (Roblox's materials); 0 stretches it over each face.
    pub tile: f32,
    /// A terrain (see `crate::terrain`): the texture and normal map are atlases of its ground
    /// layers, blended by weights in the model's vertex colours.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terrain: Option<TerrainLayers>,
    /// Where two surfaces lie in exactly the same place, the one with the higher order shows
    /// (instead of the two flickering). The Roblox importer sets it; 0 to 6.
    #[serde(skip_serializing_if = "unordered")]
    pub depth_order: u8,
}

fn unordered(order: &u8) -> bool {
    *order == 0
}

/// A terrain's four ground layers (Unity's terrain layers): how they repeat and how rough they are.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TerrainLayers {
    /// The cell of the texture atlases each layer uses (counted from the bottom left, across
    /// then up), and how many cells across the atlases are.
    pub cells: [u32; 4],
    pub grid: u32,
    /// Studs per repeat of each layer's texture.
    pub tiles: [f32; 4],
    pub roughness: [f32; 4],
    /// What the layers look like on cliffs, where that's something else.
    #[serde(skip_serializing_if = "no_sides")]
    pub sides: [Option<Side>; 4],
    /// What each layer is ("Grass", "Rock"...), for the inspector.
    pub names: [String; 4],
}

fn no_sides(sides: &[Option<Side>; 4]) -> bool {
    sides.iter().all(|s| s.is_none())
}

/// A ground's look on steep slopes: its cell in the atlases, and studs per repeat.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Side {
    pub cell: u32,
    pub tile: f32,
}

impl Default for TerrainLayers {
    fn default() -> Self {
        Self { cells: [0, 1, 2, 3], grid: 2, tiles: [8.0; 4], roughness: [0.9; 4], sides: [None; 4], names: Default::default() }
    }
}

impl Default for Material {
    fn default() -> Self {
        Self { shading: Shading::Lit, metallic: 0.0, roughness: 0.5, shininess: 32.0, pixel_art: false, normal_map: None, roughness_map: None, metallic_map: None, tile: 0.0, terrain: None, depth_order: 0 }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LightKind {
    #[default]
    Point,
    Directional,
    Spot,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Light {
    pub kind: LightKind,
    pub color: Vec3,
    pub intensity: f32,
    pub range: f32,
    pub shadows: bool,
    /// Spot lights: the full-brightness and fade-out cone angles, in degrees.
    pub inner_angle: f32,
    pub outer_angle: f32,
    /// Spot lights: how wide and tall the glowing face is, in studs (Roblox's SurfaceLight); it
    /// all shines, not just the middle. 0 = a lamp.
    #[serde(skip_serializing_if = "no_panel")]
    pub panel: [f32; 2],
}

fn no_panel(panel: &[f32; 2]) -> bool {
    *panel == [0.0; 2]
}

impl Default for Light {
    fn default() -> Self {
        Self { kind: LightKind::Point, color: Vec3::ONE, intensity: 1.0, range: 10.0, shadows: false, inner_angle: 15.0, outer_angle: 22.0, panel: [0.0; 2] }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CameraComponent {
    pub fov: f32,
    /// Orthographic (2D) cameras show this many units top to bottom.
    pub orthographic: bool,
    pub size: f32,
}

impl Default for CameraComponent {
    fn default() -> Self {
        Self { fov: 60.0, orthographic: false, size: 10.0 }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Entity {
    pub id: EntityId,
    pub name: String,
    pub parent: Option<EntityId>,
    pub active: bool,
    pub transform: Transform,
    pub shape: Shape,
    pub color: Vec4,
    /// A PNG in the project.
    pub texture: Option<String>,
    pub material: Material,
    pub cast_shadows: bool,
    pub light: Option<Light>,
    pub camera: Option<CameraComponent>,
    /// A .py, .luau or .rs file in the project.
    pub script: Option<String>,
    /// What this was in an imported Roblox place, kept for running its scripts later.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roblox: Option<RobloxData>,
}

/// The Roblox side of an imported instance: the things a Mobius entity has no field for.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RobloxData {
    /// "Part", "Model", "Script", "SpawnLocation"...
    pub class: String,
    #[serde(skip_serializing_if = "is_false")]
    pub anchored: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub can_collide: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub can_touch: bool,
    /// 0 (solid) to 1 (invisible).
    #[serde(skip_serializing_if = "is_zero")]
    pub transparency: f32,
    /// "Plastic", "Wood", "Neon"...
    #[serde(skip_serializing_if = "String::is_empty")]
    pub material: String,
    /// The part's real size in studs (a ball or cylinder's scale can differ from it).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<Vec3>,
    /// The old-style mesh inside it that changes how it looks, not what's solid.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mesh: Option<MeshLook>,
    /// MeshPart, SpecialMesh and Decal asset ids ("rbxassetid://...").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset: Option<String>,
    /// Scripts: their source, written out as a .luau file in the project.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub disabled: bool,
    /// CollectionService tags.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Properties scripts can read that Mobius has no field for (a StringValue's Value, an
    /// Animation's AnimationId...). Plain values as they are; others as {"t": type, "v": ...}.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub props: std::collections::BTreeMap<String, serde_json::Value>,
    /// Instance attributes (GetAttribute), stored the same way.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub attributes: std::collections::BTreeMap<String, serde_json::Value>,
}

/// A SpecialMesh, BlockMesh or CylinderMesh: its part shows another shape than it has.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MeshLook {
    /// The part's own shape ("cube"...), which is what's solid.
    pub solid: String,
    pub scale: Vec3,
    /// How far from the middle of the part it's drawn, in studs.
    pub offset: Vec3,
    /// A mesh file has its own size; the others are as big as their part.
    pub file: Option<Vec3>,
}

impl MeshLook {
    /// How big it's drawn, in a part this big.
    pub fn drawn_size(&self, part: Vec3) -> Vec3 {
        self.file.unwrap_or(part) * self.scale
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_zero(f: &f32) -> bool {
    *f == 0.0
}

impl Entity {
    /// Attachments and Bones: their place is measured from their part without its size, as on
    /// Roblox (everything else is stretched with what it's in).
    pub fn fastened(&self) -> bool {
        self.roblox.as_ref().is_some_and(|r| matches!(r.class.as_str(), "Attachment" | "Bone"))
    }

    /// What its transform is measured from, when its parent is at `parent`.
    fn measured_from(&self, parent: Mat4) -> Mat4 {
        if !self.fastened() {
            return parent;
        }
        let (_, turn, at) = parent.to_scale_rotation_translation();
        Mat4::from_rotation_translation(turn.normalize(), at)
    }

    /// Where its shape is drawn, when it is at `world`: a little off with a mesh's Offset.
    pub fn drawn(&self, world: Mat4) -> Mat4 {
        match self.roblox.as_ref().and_then(|r| r.mesh.as_ref()) {
            Some(mesh) if mesh.offset != Vec3::ZERO => {
                let (scale, _, _) = world.to_scale_rotation_translation();
                world * Mat4::from_translation(mesh.offset / scale.max(Vec3::splat(1e-4)))
            }
            _ => world,
        }
    }

    /// What's solid of it and where, when it is at `world`.
    pub fn solid(&self, world: Mat4) -> (Shape, Mat4) {
        let own = self.roblox.as_ref().and_then(|r| Some((r.mesh.as_ref()?, r.size?)));
        let Some((mesh, size)) = own else { return (self.shape.clone(), world) };
        let (_, rotation, position) = world.to_scale_rotation_translation();
        (Shape::Primitive(mesh.solid.clone()), Mat4::from_scale_rotation_translation(size, rotation, position))
    }
}

impl Default for Entity {
    fn default() -> Self {
        Self {
            id: 0,
            name: "Entity".into(),
            parent: None,
            active: true,
            transform: Transform::default(),
            shape: Shape::None,
            color: Vec4::ONE,
            texture: None,
            material: Material::default(),
            cast_shadows: true,
            light: None,
            camera: None,
            script: None,
            roblox: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    #[default]
    #[serde(rename = "3D", alias = "ThreeD")]
    ThreeD,
    #[serde(rename = "2D", alias = "TwoD")]
    TwoD,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub mode: Mode,
    pub background: Vec3,
    pub ambient: Vec3,
    pub sky: bool,
    pub fog_density: f32,
    pub hdr: bool,
    pub bloom: bool,
    pub shadows: bool,
    pub ssao: bool,

    // ---- the rest of the Lighting object ----
    /// The sun follows `time_of_day` (hours, 0-24) instead of the sun light's own rotation, like
    /// Roblox's ClockTime. At night it becomes a dim moon.
    pub sun_from_time: bool,
    pub time_of_day: f32,
    /// Degrees north: how high the sun gets at noon.
    pub latitude: f32,
    /// Brightness before tone mapping, as a factor (Roblox's ExposureCompensation n is 2^n).
    pub exposure: f32,
    pub tone_mapping: ToneMapping,
    /// How much the sky lights PBR materials (Roblox's EnvironmentDiffuse/SpecularScale).
    pub environment_intensity: f32,
    /// A picture of the sky all round (an equirectangular .hdr in the project), shown instead
    /// of the made-up sky and lighting the scene: an imported Roblox Sky's skybox.
    pub sky_image: Option<String>,

    /// None: the fog is the background colour.
    pub fog_color: Option<Vec3>,
    pub fog_start: f32,
    pub fog_height_falloff: f32,
    pub fog_sun_scatter: f32,
    /// Over 0, the fog is haze: lit by the sky, and lying over it along the horizon (higher up
    /// the bigger this is), as in Roblox's Atmosphere.
    pub haze: f32,
    /// The colour of the haze around the sun.
    pub haze_glow: Vec3,
    /// Clouds: how much of the sky they cover, how solid they are, and their colour.
    pub cloud_cover: f32,
    pub cloud_density: f32,
    pub cloud_color: Vec3,
    /// The light where there's no sky to be seen, under a roof (Roblox's Ambient), in place of
    /// the sky's own. None: the sky lights everywhere alike.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub indoor_ambient: Option<Vec3>,
    /// How tall the blades on "Grass" terrain are, in studs (0 = none), and their colour.
    pub grass: f32,
    pub grass_color: Vec3,
    /// A place's terrain, for games to swim in and dig up (see `ground`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voxels: Option<crate::ground::Saved>,
    /// Degrees across of the sun shown in the sky; 0 = none (the made-up sky has its own).
    pub sun_disc: f32,
    /// Show `sky_image` in its own colours, instead of toning it down like real light.
    pub sky_as_is: bool,

    /// How far from the camera the sun's shadows reach.
    pub shadow_distance: f32,
    /// Edge blur, 0 = hard.
    pub shadow_softness: f32,
    /// Shadow map size in pixels (1024, 2048, 4096): bigger is sharper.
    pub shadow_resolution: u32,
    /// 1-4: more cascades keep near shadows sharp over a long distance.
    pub shadow_cascades: u32,

    pub bloom_threshold: f32,
    pub bloom_intensity: f32,
    /// Blur passes: bigger glow.
    pub bloom_size: u32,
    pub ssao_radius: f32,
    pub ssao_intensity: f32,

    pub antialiasing: bool,
    /// Antialias over several frames (TAA) rather than within one (FXAA): smoother, and it
    /// fills a lowered resolution back in.
    pub temporal_aa: bool,
    pub contrast: f32,
    pub saturation: f32,
    pub brightness: f32,
    pub tint: Vec3,
    pub vignette: f32,
    /// Light streaming from the sun past what's in front of it (Roblox's SunRaysEffect), 0 = none.
    pub sun_rays: f32,
    pub sun_rays_spread: f32,
    /// Blurring what's out of focus (Roblox's DepthOfFieldEffect).
    pub depth_of_field: bool,
    pub focus_distance: f32,
    pub in_focus_radius: f32,
    pub far_blur: f32,
    pub near_blur: f32,

    /// The 3D view's resolution as a fraction of the screen's pixels (0.25-1): lower is faster
    /// but blurrier. High-DPI (Retina) screens have pixels to spare, so 0.75 there looks nearly the same.
    pub resolution_scale: f32,
    /// Lowers the resolution a little while frames take too long to keep up with the screen,
    /// and raises it again when they don't (with temporal antialiasing, which fills it back in).
    pub dynamic_resolution: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToneMapping {
    /// Filmic, with contrast.
    #[default]
    Aces,
    /// Soft and flat.
    Reinhard,
    Exposure,
}

impl ToneMapping {
    pub const ALL: [ToneMapping; 3] = [ToneMapping::Aces, ToneMapping::Reinhard, ToneMapping::Exposure];
    pub fn name(self) -> &'static str {
        match self {
            ToneMapping::Aces => "Filmic (ACES)",
            ToneMapping::Reinhard => "Reinhard",
            ToneMapping::Exposure => "Exposure",
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            mode: Mode::ThreeD,
            background: Vec3::new(0.18, 0.2, 0.24),
            ambient: Vec3::splat(0.25),
            sky: true,
            fog_density: 0.0,
            hdr: true,
            bloom: false,
            shadows: true,
            ssao: false,
            sun_from_time: false,
            time_of_day: 14.0,
            latitude: 41.7,
            exposure: 1.0,
            tone_mapping: ToneMapping::Aces,
            environment_intensity: 1.0,
            sky_image: None,
            fog_color: None,
            fog_start: 0.0,
            fog_height_falloff: 0.0,
            fog_sun_scatter: 0.0,
            haze: 0.0,
            haze_glow: Vec3::new(0.6, 0.4, 0.1),
            cloud_cover: 0.0,
            cloud_density: 0.5,
            cloud_color: Vec3::ONE,
            indoor_ambient: None,
            grass: 0.0,
            grass_color: Vec3::new(0.42, 0.55, 0.25),
            voxels: None,
            sun_disc: 0.0,
            sky_as_is: false,
            shadow_distance: 250.0,
            shadow_softness: 1.0,
            shadow_resolution: 2048,
            shadow_cascades: 4,
            bloom_threshold: 1.0,
            bloom_intensity: 0.5,
            bloom_size: 6,
            ssao_radius: 0.5,
            ssao_intensity: 1.5,
            antialiasing: true,
            temporal_aa: true,
            contrast: 1.0,
            saturation: 1.0,
            brightness: 0.0,
            tint: Vec3::ONE,
            vignette: 0.0,
            sun_rays: 0.0,
            sun_rays_spread: 0.5,
            depth_of_field: false,
            focus_distance: 50.0,
            in_focus_radius: 25.0,
            far_blur: 0.5,
            near_blur: 0.0,
            resolution_scale: 1.0,
            dynamic_resolution: true,
        }
    }
}

/// Where the sun is at `hours` (0-24) at `latitude` degrees: the way its light travels, and
/// how high it is (1 straight up, below 0 under the horizon).
pub fn sun_at(hours: f32, latitude: f32) -> (Vec3, f32) {
    let hour = (hours - 12.0) / 24.0 * std::f32::consts::TAU;
    //it rises in the east (+X) and sets in the west, leaning south or north by how far the
    //latitude is from where it's straight overhead in summer (23.5 degrees), as in Roblox
    let lean = (latitude - 23.5).to_radians();
    let toward_sun = Vec3::new(-hour.sin() * lean.cos(), hour.cos() * lean.cos(), lean.sin());
    (-toward_sun, toward_sun.y)
}

/// `Scene::resolve`'s answer: by position in `entities`.
pub struct Resolved {
    pub world: Vec<Mat4>,
    pub active: Vec<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Scene {
    pub settings: Settings,
    pub entities: Vec<Entity>,
    pub next_id: EntityId,
    /// Changes whenever the scene may have (see `touch`), so work that only depends on the
    /// scene (like copying it to the renderer) can be skipped on frames where nothing changed.
    #[serde(skip)]
    pub revision: Revision,
    /// Which entities changed, when something wants to know (see `track_changes`): a server
    /// sends only those to its clients instead of comparing every entity every frame.
    #[serde(skip)]
    pub changes: Changes,
    #[serde(skip)]
    pub edits: Edits,
    /// How animations have the Bones that they move now (see `bending`).
    #[serde(skip)]
    pub poses: std::collections::HashMap<EntityId, Mat4>,
}

/// What changed or moved, in order, so what's worked out from the scene (see `queries::bounds`)
/// can be kept in step with it instead of made again.
#[derive(Debug)]
pub struct Edits {
    /// A new number whenever anything may have changed.
    of: u64,
    ids: Vec<EntityId>,
    /// How many older ones were forgotten.
    forgotten: usize,
}

impl Edits {
    pub fn note(&mut self, id: EntityId) {
        if self.ids.len() >= 1 << 16 {
            self.ids.drain(..1 << 15);
            self.forgotten += 1 << 15;
        }
        self.ids.push(id);
    }

    /// A place in it to come back to with `since`.
    pub fn mark(&self) -> (u64, usize) {
        (self.of, self.forgotten + self.ids.len())
    }

    /// What was noted since `mark`. None: anything may have changed.
    pub fn since(&self, mark: (u64, usize)) -> Option<&[EntityId]> {
        (mark.0 == self.of && mark.1 >= self.forgotten).then(|| &self.ids[mark.1 - self.forgotten..])
    }
}

impl Default for Edits {
    fn default() -> Self {
        Edits { of: Revision::default().0, ids: Vec::new(), forgotten: 0 }
    }
}

impl Clone for Edits {
    /// (A copy goes its own way.)
    fn clone(&self) -> Self {
        Edits::default()
    }
}

impl PartialEq for Edits {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// The entities changed since `Scene::take_changes` (added, changed or removed: whichever it was
/// is in the scene). Never makes two scenes unequal.
#[derive(Clone, Debug, Default)]
pub struct Changes {
    pub on: bool,
    pub ids: std::collections::BTreeSet<EntityId>,
    /// Everything may have changed (something had all the entities to change).
    pub all: bool,
}

impl Changes {
    fn note(&mut self, id: EntityId) {
        if self.on && !self.all {
            self.ids.insert(id);
        }
    }
}

impl PartialEq for Changes {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// A number no other scene state has had: a new one is taken from a counter shared by every
/// scene, so a scene put back by undo never looks like the one it replaced. It never makes two
/// scenes unequal.
#[derive(Clone, Copy, Debug)]
pub struct Revision(pub u64);

impl Default for Revision {
    /// A fresh number, so two scenes made or loaded separately never share one.
    fn default() -> Self {
        Revision(REVISIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

impl PartialEq for Revision {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

static REVISIONS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Undoing one step: what to put back for each entity that changed (None: it didn't exist),
/// and the settings and id counter from before. Only what changed is kept, not the whole scene.
#[derive(Clone, Debug, Default)]
pub struct Change {
    pub entities: Vec<(EntityId, Option<Entity>)>,
    pub settings: Option<Settings>,
    pub next_id: EntityId,
}

impl Change {
    pub fn is_empty(&self) -> bool {
        self.entities.is_empty() && self.settings.is_none()
    }
}

impl Scene {
    pub fn new_3d() -> Self {
        let mut scene = Scene::default();
        let mut camera = Entity { name: "Main Camera".into(), camera: Some(CameraComponent::default()), ..Default::default() };
        camera.transform.position = Vec3::new(0.0, 2.0, 8.0);
        camera.transform.rotation = Vec3::new(-10.0, 0.0, 0.0);
        scene.add(camera);
        let mut sun = Entity { name: "Sun".into(), light: Some(Light { kind: LightKind::Directional, intensity: 2.5, shadows: true, ..Default::default() }), ..Default::default() };
        sun.transform.rotation = Vec3::new(-50.0, 30.0, 0.0);
        scene.add(sun);
        let mut ground = Entity { name: "Ground".into(), shape: Shape::Primitive("plane".into()), color: Vec4::new(0.55, 0.57, 0.6, 1.0), ..Default::default() };
        ground.transform.scale = Vec3::new(20.0, 1.0, 20.0);
        scene.add(ground);
        let mut cube = Entity { name: "Cube".into(), shape: Shape::Primitive("cube".into()), color: Vec4::new(0.9, 0.5, 0.2, 1.0), ..Default::default() };
        cube.transform.position.y = 0.5;
        scene.add(cube);
        scene
    }

    pub fn new_2d() -> Self {
        let mut scene = Scene::default();
        scene.settings.mode = Mode::TwoD;
        scene.settings.sky = false;
        scene.settings.shadows = false;
        scene.settings.ambient = Vec3::ONE;
        scene.settings.background = Vec3::new(0.25, 0.4, 0.6);
        let mut camera = Entity {
            name: "Main Camera".into(),
            camera: Some(CameraComponent { orthographic: true, size: 10.0, ..Default::default() }),
            ..Default::default()
        };
        camera.transform.position = Vec3::new(0.0, 0.0, 10.0);
        scene.add(camera);
        let mut ground = Entity { name: "Ground".into(), shape: Shape::Primitive("quad".into()), color: Vec4::new(0.3, 0.7, 0.3, 1.0), ..Default::default() };
        ground.material.shading = Shading::Unlit;
        ground.transform.position.y = -3.0;
        ground.transform.scale = Vec3::new(16.0, 1.0, 1.0);
        scene.add(ground);
        let mut player = Entity { name: "Player".into(), shape: Shape::Primitive("quad".into()), color: Vec4::new(1.0, 0.8, 0.2, 1.0), ..Default::default() };
        player.material.shading = Shading::Unlit;
        scene.add(player);
        scene
    }

    /// Adds an entity with a fresh id and returns that id.
    /// A scene of just these entities of this one, with the ids they have here.
    pub fn with_only(&self, entities: Vec<Entity>) -> Scene {
        Scene { entities, next_id: self.next_id, settings: self.settings.clone(), ..Default::default() }
    }

    pub fn add(&mut self, mut entity: Entity) -> EntityId {
        self.touch();
        self.next_id += 1;
        entity.id = self.next_id;
        self.changes.note(entity.id);
        self.edits.note(entity.id);
        self.entities.push(entity);
        self.next_id
    }

    /// Where an entity is in `entities`: they're in the order of their ids, which are handed out
    /// in order (and `load_scene` sees to it for a file edited by hand).
    pub fn position(&self, id: EntityId) -> Option<usize> {
        self.entities.binary_search_by_key(&id, |e| e.id).ok()
    }

    pub fn get(&self, id: EntityId) -> Option<&Entity> {
        self.position(id).map(|i| &self.entities[i])
    }

    pub fn get_mut(&mut self, id: EntityId) -> Option<&mut Entity> {
        self.touch();
        self.changes.note(id);
        self.edits.note(id);
        self.position(id).map(|i| &mut self.entities[i])
    }

    /// An entity's place, to move it without that counting as a change (physics and the network do).
    pub fn place_mut(&mut self, id: EntityId) -> Option<&mut Transform> {
        self.edits.note(id);
        self.position(id).map(|i| &mut self.entities[i].transform)
    }

    /// Starts (or stops) keeping `changes`.
    pub fn track_changes(&mut self, on: bool) {
        self.changes = Changes { on, ..Default::default() };
    }

    /// The changes kept since the last call, and a fresh start.
    pub fn take_changes(&mut self) -> Changes {
        let on = self.changes.on;
        std::mem::replace(&mut self.changes, Changes { on, ..Default::default() })
    }

    /// Notes that the scene changed (or may have).
    pub fn touch(&mut self) {
        self.revision = Revision(REVISIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    }

    /// All the entities, to change: counts as a change.
    pub fn entities_mut(&mut self) -> &mut Vec<Entity> {
        self.touch();
        if self.changes.on {
            self.changes.all = true;
        }
        self.edits = Edits::default();
        &mut self.entities
    }

    /// What it takes to turn `self` back into `before`: only the entities that differ.
    pub fn diff_back_to(&self, before: &Scene) -> Change {
        let mut change = Change { next_id: before.next_id, ..Default::default() };
        for e in &before.entities {
            if self.get(e.id) != Some(e) {
                change.entities.push((e.id, Some(e.clone())));
            }
        }
        for e in &self.entities {
            if before.get(e.id).is_none() {
                change.entities.push((e.id, None));
            }
        }
        if self.settings != before.settings {
            change.settings = Some(before.settings.clone());
        }
        change
    }

    /// Applies a `Change` and returns the one that undoes it.
    pub fn apply_change(&mut self, change: Change) -> Change {
        self.touch();
        self.edits = Edits::default();
        let mut back = Change { next_id: self.next_id, ..Default::default() };
        for (id, state) in change.entities {
            let now = self.position(id);
            self.changes.note(id);
            back.entities.push((id, now.map(|i| self.entities[i].clone())));
            match (now, state) {
                (Some(i), Some(e)) => self.entities[i] = e,
                (Some(i), None) => {
                    self.entities.remove(i);
                }
                (None, Some(e)) => {
                    //back where its id puts it (entities are kept in id order)
                    let at = self.entities.partition_point(|x| x.id < id);
                    self.entities.insert(at, e);
                }
                (None, None) => {}
            }
        }
        if let Some(settings) = change.settings {
            back.settings = Some(std::mem::replace(&mut self.settings, settings));
        }
        self.next_id = change.next_id;
        back
    }

    pub fn children(&self, id: Option<EntityId>) -> impl Iterator<Item = &Entity> {
        self.entities.iter().filter(move |e| e.parent == id)
    }

    /// Every wanted entity's world matrix and whether it's active (and their parents'), worked
    /// out in one go, each parent once, rather than walking up the hierarchy for every entity.
    /// Same order as `entities`; the ones not wanted are left at the identity and inactive.
    pub fn resolve_where(&self, wanted: impl Fn(&Entity) -> bool) -> Resolved {
        let n = self.entities.len();
        let mut world: Vec<Option<(Mat4, bool)>> = vec![None; n];
        let mut chain = Vec::new();
        for start in (0..n).filter(|&i| wanted(&self.entities[i])) {
            //walk up to the first entity that's already worked out (or the top), then back down
            let mut at = Some(start);
            while let Some(i) = at {
                if world[i].is_some() || chain.len() > n {
                    break;
                }
                chain.push(i);
                at = self.entities[i].parent.and_then(|p| self.position(p));
            }
            let mut above = at.and_then(|i| world[i]).unwrap_or((Mat4::IDENTITY, true));
            while let Some(i) = chain.pop() {
                let e = &self.entities[i];
                above = (e.measured_from(above.0) * e.transform.matrix(), above.1 && e.active);
                world[i] = Some(above);
            }
        }
        let (world, active) = world.into_iter().map(|w| w.unwrap_or((Mat4::IDENTITY, false))).unzip();
        Resolved { world, active }
    }

    /// True if `id` is `ancestor` or sits somewhere under it.
    pub fn is_descendant(&self, id: EntityId, ancestor: EntityId) -> bool {
        let mut current = Some(id);
        let mut guard = 0;
        while let Some(c) = current {
            if c == ancestor {
                return true;
            }
            current = self.get(c).and_then(|e| e.parent);
            guard += 1;
            if guard > 10_000 {
                return false;
            }
        }
        false
    }

    /// The parent's world matrix (identity for top-level entities).
    pub fn parent_matrix(&self, id: EntityId) -> Mat4 {
        let Some(e) = self.get(id) else { return Mat4::IDENTITY };
        self.matrix_for(e, e.parent)
    }

    /// What an entity's transform is measured from, under `parent`.
    pub fn matrix_for(&self, e: &Entity, parent: Option<EntityId>) -> Mat4 {
        parent.map_or(Mat4::IDENTITY, |p| e.measured_from(self.world_matrix(p)))
    }

    pub fn world_matrix(&self, id: EntityId) -> Mat4 {
        let mut matrix = Mat4::IDENTITY;
        let mut current = self.get(id);
        let mut guard = 0;
        while let Some(e) = current {
            matrix = e.transform.matrix() * matrix;
            if e.fastened() {
                return self.matrix_for(e, e.parent) * matrix;
            }
            current = e.parent.and_then(|p| self.get(p));
            guard += 1;
            if guard > 10_000 {
                break;
            }
        }
        matrix
    }

    /// Whether the entity and all its parents are active.
    pub fn active_in_hierarchy(&self, id: EntityId) -> bool {
        let mut current = self.get(id);
        while let Some(e) = current {
            if !e.active {
                return false;
            }
            current = e.parent.and_then(|p| self.get(p));
        }
        true
    }

    /// Removes an entity and everything under it.
    pub fn remove(&mut self, id: EntityId) {
        let doomed = self.entities.iter().filter(|e| self.is_descendant(e.id, id)).map(|e| e.id).collect::<Vec<_>>();
        self.remove_all(doomed);
    }

    /// Removes just these entities.
    pub fn remove_all(&mut self, mut ids: Vec<EntityId>) {
        self.touch();
        for &gone in &ids {
            self.changes.note(gone);
            self.edits.note(gone);
        }
        if ids.len() < 4 {
            for at in ids.iter().filter_map(|id| self.position(*id)).collect::<std::collections::BTreeSet<_>>().into_iter().rev() {
                self.entities.remove(at);
            }
            return;
        }
        ids.sort_unstable();
        self.entities.retain(|e| ids.binary_search(&e.id).is_err());
    }

    /// Copies an entity and everything under it, next to the original. Returns the copy's id.
    pub fn duplicate(&mut self, id: EntityId) -> Option<EntityId> {
        let source = self.get(id)?.clone();
        let mut copy = source.clone();
        copy.name = format!("{} (copy)", source.name);
        let new_id = self.add(copy);
        let children: Vec<EntityId> = self.children(Some(id)).map(|e| e.id).collect();
        for child in children {
            if let Some(child_copy) = self.duplicate(child) {
                let name = self.get(child).map(|c| c.name.clone()).unwrap_or_default();
                let e = self.get_mut(child_copy).unwrap();
                e.parent = Some(new_id);
                e.name = name;
            }
        }
        Some(new_id)
    }

    /// Moves an entity under a new parent (or to the top) without moving it in the world.
    pub fn set_parent(&mut self, id: EntityId, parent: Option<EntityId>) {
        if let Some(p) = parent {
            if self.is_descendant(p, id) {
                return; //can't go under itself
            }
        }
        let world = self.world_matrix(id);
        let parent_world = self.get(id).map_or(Mat4::IDENTITY, |e| self.matrix_for(e, parent));
        if let Some(e) = self.get_mut(id) {
            e.parent = parent;
            e.transform.set_from_matrix(parent_world.inverse() * world);
        }
    }

    /// Entities in hierarchy order (parents before children), with their depth.
    pub fn tree(&self) -> Vec<(EntityId, usize)> {
        //each entity's children, in scene order, found in one pass
        let mut children: std::collections::HashMap<Option<EntityId>, Vec<EntityId>> = std::collections::HashMap::new();
        for e in &self.entities {
            children.entry(e.parent).or_default().push(e.id);
        }
        let mut out = Vec::with_capacity(self.entities.len());
        let mut stack: Vec<(EntityId, usize)> = children.get(&None).map(|c| c.iter().rev().map(|&id| (id, 0)).collect()).unwrap_or_default();
        while let Some((id, depth)) = stack.pop() {
            out.push((id, depth));
            if depth < 64 {
                if let Some(c) = children.get(&Some(id)) {
                    stack.extend(c.iter().rev().map(|&child| (child, depth + 1)));
                }
            }
        }
        out
    }

    pub fn find_by_name(&self, name: &str) -> Option<EntityId> {
        self.entities.iter().find(|e| e.name == name).map(|e| e.id)
    }
}

/// Reads a scene file, repairing parents that don't exist.
pub fn load_scene(path: &std::path::Path) -> Result<Scene, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("Couldn't open {}: {e}", path.display()))?;
    let mut scene: Scene = serde_json::from_str(&text).map_err(|e| format!("{} isn't a scene file: {e}", path.display()))?;
    //repair: ids out of order, parents that don't exist
    scene.entities.sort_by_key(|e| e.id);
    let ids: Vec<EntityId> = scene.entities.iter().map(|e| e.id).collect();
    for e in &mut scene.entities {
        if e.parent.is_some_and(|p| !ids.contains(&p) || p == e.id) {
            e.parent = None;
        }
    }
    scene.next_id = scene.next_id.max(ids.iter().copied().max().unwrap_or(0));
    unstretch(&mut scene);
    Ok(scene)
}

/// Scenes used to have attachments measured in their part's size, squeezed to undo it: those are
/// put as they are now (see `Entity::fastened`), in the same place.
fn unstretch(scene: &mut Scene) {
    let old = |e: &Entity| {
        let size = scene.get(e.parent?)?.transform.scale;
        let squeezed = e.fastened() && (size - 1.0).abs().max_element() > 1e-3 && (e.transform.scale * size - 1.0).abs().max_element() < 1e-2;
        squeezed.then_some((e.id, size))
    };
    for (id, size) in scene.entities.iter().filter_map(old).collect::<Vec<_>>() {
        if let Some(e) = scene.get_mut(id) {
            e.transform.position *= size;
            e.transform.scale = Vec3::ONE;
        }
    }
}

pub fn save_scene(path: &std::path::Path, scene: &Scene) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let text = serde_json::to_string_pretty(scene).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| format!("Couldn't save {}: {e}", path.display()))
}

/// A colour from a hex code ("#ff8000", "f80", "#ff800080"); the engine's own, so a server
/// without it reads colours the same way.
pub fn hex_color(code: &str) -> Option<Vec4> {
    #[cfg(not(mobius_server))]
    return mobius_game_engine::color::hex(code);
    #[cfg(mobius_server)]
    {
        let code = code.trim().trim_start_matches('#');
        let digits: Vec<u8> = code.chars().map(|c| c.to_digit(16).map(|d| d as u8)).collect::<Option<_>>()?;
        let pairs = |d: &[u8]| -> Vec<u8> { d.chunks(2).map(|p| p[0] * 16 + p[1]).collect() };
        let bytes: Vec<u8> = match digits.len() {
            3 | 4 => digits.iter().map(|d| d * 17).collect(),
            6 | 8 => pairs(&digits),
            _ => return None,
        };
        let c = |b: u8| b as f32 / 255.0;
        Some(Vec4::new(c(bytes[0]), c(bytes[1]), c(bytes[2]), c(bytes.get(3).copied().unwrap_or(255))))
    }
}

#[cfg(test)]
mod save_tests {
    /// Saving a loaded scene gives the same bytes (games are checked by a hash of their files).
    #[test]
    fn saving_again_changes_nothing() {
        let text = r#"{"x": [8.940696716308595e-8, 109.82372283935548, 0.207843154668808, 1e300, -0.1]}"#;
        let once: serde_json::Value = serde_json::from_str(text).unwrap();
        let a = serde_json::to_string_pretty(&once).unwrap();
        let twice: serde_json::Value = serde_json::from_str(&a).unwrap();
        assert_eq!(a, serde_json::to_string_pretty(&twice).unwrap());
        assert!(a.contains("8.940696716308595e-8"), "{a}");
    }
}
