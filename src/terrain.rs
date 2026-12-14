//! What makes model shapes (MeshParts, and terrain) solid. A terrain is shown like any model
//! (its ground layers are blended by the engine, see `scene::TerrainLayers`).
//!
//! Models that stay put collide as their real triangles; ones that move (loose parts, cars)
//! as the tight convex hull round them, which physics handles far better. Either way the shape
//! is made once for each model file and size, so parts scripts move every frame cost nothing new.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use glam::{Mat4, Vec3};
use rapier3d::geometry::{ColliderBuilder, SharedShape};
use rapier3d::math as rm;

use crate::scene::{Entity, Shape};

/// Triangles: corners and, for each, which three.
type Surface = Arc<(Vec<Vec3>, Vec<[u32; 3]>)>;

fn project() -> &'static Mutex<PathBuf> {
    static PROJECT: OnceLock<Mutex<PathBuf>> = OnceLock::new();
    PROJECT.get_or_init(Default::default)
}

/// Where terrain model paths are found from (the open project).
pub fn set_project(path: &Path) {
    if let Ok(mut p) = project().lock() {
        *p = path.to_path_buf();
    }
}

/// Whether an entity is a terrain.
pub fn is_terrain(e: &Entity) -> bool {
    (e.material.terrain.is_some() || crate::constraints::class(e) == "TerrainRegion") && matches!(e.shape, Shape::Model(_))
}

/// A terrain's collider: its triangles, placed by `world`.
pub fn collider(e: &Entity, world: Mat4) -> Option<ColliderBuilder> {
    Some(model_collider(e, world, false)?.friction(0.8))
}

/// A model's collider placed by `world` (its size, turn and place): its triangles, or for one
/// that `moves`, its convex hull. None if it isn't a model, or the file can't be read.
pub fn model_collider(e: &Entity, world: Mat4, moves: bool) -> Option<ColliderBuilder> {
    let Shape::Model(path) = &e.shape else { return None };
    let (scale, rotation, position) = world.to_scale_rotation_translation();
    if scale.min_element() <= 1e-4 {
        return None;
    }
    let shape = shape(path, scale, moves)?;
    let pose = rm::Pose::from_parts(rm::Vector::new(position.x, position.y, position.z), rm::Rotation::from_xyzw(rotation.x, rotation.y, rotation.z, rotation.w));
    Some(ColliderBuilder::new(shape).position(pose))
}

/// A mesh made while playing: its corners' places and ways, and what else they have (each of
/// these is as long as `positions`, or empty), and its triangles.
#[derive(Clone, Default)]
pub struct Mesh {
    pub positions: Vec<Vec3>,
    pub normals: Vec<Vec3>,
    pub uvs: Vec<glam::Vec2>,
    pub colors: Vec<[u8; 4]>,
    /// How much of each of a terrain's layers they have.
    pub weights: Vec<[f32; 4]>,
    pub triangles: Vec<[u32; 3]>,
}

pub struct Made {
    pub version: u64,
    pub mesh: Mesh,
    surface: Surface,
}

#[cfg(not(mobius_server))]
impl Mesh {
    /// As the engine has it (see its `model` for where a terrain's layers go).
    pub fn vertices(&self) -> (Vec<mobius_game_engine::Vertex>, Vec<u32>) {
        let vertices = self.positions.iter().enumerate().map(|(i, p)| {
            let uv = self.uvs.get(i).map_or([0.0; 2], |uv| uv.to_array());
            let mut v = mobius_game_engine::Vertex::new(p.to_array(), self.normals.get(i).map_or([0.0; 3], |n| n.to_array()), uv);
            v.color = self.colors.get(i).copied().unwrap_or([255; 4]);
            if let Some(w) = self.weights.get(i) {
                v.tangent = [w[0], w[1], w[2], 1.0];
            }
            v
        });
        (vertices.collect(), self.triangles.as_flattened().to_vec())
    }
}

fn all_made() -> &'static Mutex<HashMap<String, Arc<Made>>> {
    static MADE: OnceLock<Mutex<HashMap<String, Arc<Made>>>> = OnceLock::new();
    MADE.get_or_init(Default::default)
}

/// Keeps a mesh as the model `path` (instead of what was).
pub fn make(path: &str, mesh: Mesh) {
    static VERSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let version = VERSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let surface = Arc::new((mesh.positions.clone(), mesh.triangles.clone()));
    if let Ok(mut all) = all_made().lock() {
        all.insert(path.to_string(), Arc::new(Made { version, mesh, surface }));
    }
}

/// The mesh made as `path`, if it's one of those. (One whose name says how it's made is.)
pub fn made(path: &str) -> Option<Arc<Made>> {
    if !path.starts_with(crate::ground::MADE) {
        return None;
    }
    let find = || all_made().lock().ok()?.get(path).cloned();
    find().or_else(|| {
        make(path, crate::carve::Recipe::read(path)?.make()?.0);
        find()
    })
}

/// The shape for a model file at a size, made the first time it's wanted.
fn shape(path: &str, scale: Vec3, hull: bool) -> Option<SharedShape> {
    type Key = (String, [i32; 3], bool);
    static SHAPES: OnceLock<Mutex<HashMap<Key, Option<SharedShape>>>> = OnceLock::new();
    //sizes to a thousandth of a stud are the same size
    let own = made(path).map(|m| format!("{path}#{}", m.version));
    let key = (own.unwrap_or_else(|| path.to_string()), (scale * 1000.0).round().as_ivec3().to_array(), hull);
    let shapes = SHAPES.get_or_init(Default::default);
    if let Some(s) = shapes.lock().ok()?.get(&key) {
        return s.clone();
    }
    let shape = surface(path).and_then(|surface| {
        let points: Vec<rm::Vector> = surface.0.iter().map(|p| {
            let p = *p * scale;
            rm::Vector::new(p.x, p.y, p.z)
        }).collect();
        if hull {
            SharedShape::convex_hull(&points)
        } else if surface.1.is_empty() {
            None
        } else {
            SharedShape::trimesh(points, surface.1.clone()).ok()
        }
    });
    let mut shapes = shapes.lock().ok()?;
    if key.0.contains('#') {
        //(what it was before won't be wanted again)
        shapes.retain(|old, _| !old.0.starts_with(&format!("{path}#")));
    }
    shapes.insert(key, shape.clone());
    shape
}

/// A model file's triangles, read once.
pub(crate) fn surface(path: &str) -> Option<Surface> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Surface>>> = OnceLock::new();
    if let Some(made) = made(path) {
        return Some(made.surface.clone());
    }
    let full = project().lock().ok()?.join(path);
    let cache = CACHE.get_or_init(Default::default);
    if let Some(s) = cache.lock().ok()?.get(&full) {
        return Some(s.clone());
    }
    let text = std::fs::read_to_string(&full).ok()?;
    let surface = Arc::new(read_obj(&text));
    cache.lock().ok()?.insert(full, surface.clone());
    Some(surface)
}

/// The corners and triangles of an OBJ file (faces with more corners are fanned out).
pub fn read_obj(text: &str) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let mut points = Vec::new();
    let mut triangles = Vec::new();
    for line in text.lines() {
        let mut words = line.split_ascii_whitespace();
        match words.next() {
            Some("v") => {
                let n: Vec<f32> = words.take(3).filter_map(|w| w.parse().ok()).collect();
                if n.len() == 3 {
                    points.push(Vec3::new(n[0], n[1], n[2]));
                }
            }
            Some("f") => {
                //"7", "7/2", "7//3" or "7/2/3"; negative counts back from the end
                let corners: Vec<u32> = words.filter_map(|w| {
                    let i: i64 = w.split('/').next()?.parse().ok()?;
                    let i = if i < 0 { points.len() as i64 + i } else { i - 1 };
                    (0..points.len() as i64).contains(&i).then_some(i as u32)
                }).collect();
                for k in 1..corners.len().saturating_sub(1) {
                    triangles.push([corners[0], corners[k], corners[k + 1]]);
                }
            }
            _ => {}
        }
    }
    (points, triangles)
}

/// Held by tests that set the project, which there's one of.
#[cfg(test)]
pub static TEST_PROJECT: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meshes_collide_as_their_shape() {
        let _one = TEST_PROJECT.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("mobius-model-collider-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        //a unit wedge: a ramp from the bottom at -z to the top at +z
        std::fs::write(dir.join("ramp.obj"), "v -0.5 -0.5 -0.5\nv 0.5 -0.5 -0.5\nv -0.5 -0.5 0.5\nv 0.5 -0.5 0.5\nv -0.5 0.5 0.5\nv 0.5 0.5 0.5\nf 1 3 4 2\nf 3 5 6 4\nf 1 2 6 5\nf 1 5 3\nf 2 4 6\n").unwrap();
        set_project(&dir);
        let e = Entity { shape: Shape::Model("ramp.obj".into()), ..Default::default() };
        let world = Mat4::from_scale_rotation_translation(Vec3::new(4.0, 2.0, 8.0), glam::Quat::IDENTITY, Vec3::new(10.0, 1.0, 0.0));
        for moves in [false, true] {
            let c = model_collider(&e, world, moves).unwrap().build();
            assert_eq!(c.shape().as_trimesh().is_some(), !moves);
            assert_eq!(c.shape().as_convex_polyhedron().is_some(), moves);
            let aabb = c.compute_aabb();
            assert!((aabb.mins.x - 8.0).abs() < 1e-3 && (aabb.maxs.x - 12.0).abs() < 1e-3, "{aabb:?}");
            assert!((aabb.mins.y - 0.0).abs() < 1e-3 && (aabb.maxs.y - 2.0).abs() < 1e-3, "{aabb:?}");
            assert!((aabb.mins.z + 4.0).abs() < 1e-3 && (aabb.maxs.z - 4.0).abs() < 1e-3, "{aabb:?}");
        }
        //the same shape is made once and shared
        let a = model_collider(&e, world, false).unwrap().build();
        let b = model_collider(&e, world * Mat4::from_translation(Vec3::X), false).unwrap().build();
        assert!(std::ptr::eq(a.shape().as_trimesh().unwrap(), b.shape().as_trimesh().unwrap()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_obj_faces() {
        let (points, triangles) = read_obj("o terrain\nv 0 0 0 1 0 0\nv 1 0 0 0 1 0\nv 1 0 1 0 0 1\nv 0 0 1 0 0 0\nvn 0 1 0\nf 1//1 2//1 3//1 4//1\n");
        assert_eq!(points.len(), 4);
        assert_eq!(triangles, vec![[0, 1, 2], [0, 2, 3]]);
    }
}
