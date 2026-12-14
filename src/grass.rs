//! Grass on the terrain (Roblox's Terrain.Decoration, Unity's terrain details): blades standing
//! on whatever ground is called "Grass". There'd be millions of them in a big map, so only those
//! near the camera are ever made: the ground is divided into squares, and each square's blades
//! become a mesh as the camera nears it, a few squares a frame, and give it up as it leaves.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};

use glam::{IVec2, Mat4, Vec2, Vec3};
use mobius_game_engine as w;

use crate::roblox_terrain::Tile;
use crate::scene::{Scene, Shape};
use crate::solids::{Solid, Solids};

/// Studs across a square.
const SQUARE: f32 = 24.0;
/// How far from the camera (to a square's middle) grass grows, and where it's thickest.
const REACH: f32 = 150.0;
const THICK: f32 = 55.0;
/// Studs of ground for each tuft.
const ROOM: f32 = 1.1;
/// Squares made a frame at most.
const A_FRAME: usize = 2;

#[derive(Clone, Copy, PartialEq)]
struct Tuft {
    at: Vec3,
    up: Vec3,
    /// Its own dice: how it looks, the same each time it's made.
    seed: u32,
}

type Squares = HashMap<IVec2, Vec<Tuft>>;

/// A terrain mesh that has grass: its file, which layer is the grass, and where it is.
#[derive(Clone, PartialEq)]
struct Source {
    path: String,
    layer: usize,
    place: [f32; 16],
}

struct Patch {
    mesh: w::MeshId,
    object: w::ObjectId,
    thick: bool,
}

#[derive(Default)]
pub struct Grass {
    revision: Option<(u64, u64)>,
    sources: Vec<Source>,
    /// Where tufts stand, worked out away from the frame.
    working: Option<Receiver<Squares>>,
    squares: Squares,
    /// The squares that have blades now.
    grown: HashMap<IVec2, Patch>,
    /// Meshes and objects to use again.
    spare: Vec<(w::MeshId, w::ObjectId)>,
    look: (f32, Vec3),
}

impl Grass {
    /// Keeps grass round the camera. Costs next to nothing when there's none to grow.
    pub fn update(&mut self, engine: &mut w::Engine, project: &Path, scene: &Scene, solids: &Solids) {
        let (height, color) = (scene.settings.grass, scene.settings.grass_color);
        if height <= 0.0 && self.sources.is_empty() && self.grown.is_empty() {
            return;
        }
        if self.look != (height, color) {
            self.look = (height, color);
            self.revision = None;
            self.clear(engine);
        }
        if self.revision != Some((scene.revision.0, solids.version)) {
            let moved = self.revision.is_none_or(|(_, v)| v != solids.version);
            self.revision = Some((scene.revision.0, solids.version));
            let sources = if height > 0.0 { sources(scene) } else { Vec::new() };
            if sources != self.sources || moved && !sources.is_empty() {
                self.sources = sources.clone();
                let project = project.to_path_buf();
                let (still, meshes) = (solids.still.clone(), solids.meshes.clone());
                let (send, receive) = channel();
                self.working = Some(receive);
                std::thread::spawn(move || {
                    let _ = send.send(scatter(&project, &sources, &covers(&project, &still, &meshes), height));
                });
            }
        }
        if let Some(squares) = self.working.as_ref().and_then(|w| w.try_recv().ok()) {
            self.working = None;
            //only what's different is grown again (painting changes a little at a time)
            let changed: Vec<IVec2> = self.grown.keys().copied().filter(|s| self.squares.get(s) != squares.get(s)).collect();
            self.squares = squares;
            for s in changed {
                self.let_go(engine, s);
            }
        }

        let eye = engine.camera.position;
        let away = |s: IVec2| (middle(s) - Vec2::new(eye.x, eye.z)).length();
        //(a little further out than where it starts, so a step back and forth doesn't redo it)
        let gone: Vec<IVec2> = self.grown.keys().copied().filter(|&s| away(s) > REACH + 12.0).collect();
        for s in gone {
            self.let_go(engine, s);
        }
        let around = (REACH / SQUARE).ceil() as i32;
        let here = (Vec2::new(eye.x, eye.z) / SQUARE).floor().as_ivec2();
        let mut wanted: Vec<(f32, IVec2, bool)> = Vec::new();
        for z in -around..=around {
            for x in -around..=around {
                let s = here + IVec2::new(x, z);
                let d = away(s);
                if d > REACH || !self.squares.contains_key(&s) {
                    continue;
                }
                match self.grown.get(&s) {
                    Some(patch) if patch.thick && d < THICK + 12.0 || !patch.thick && d > THICK => {}
                    _ => wanted.push((d, s, d < THICK)),
                }
            }
        }
        wanted.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (_, s, thick) in wanted.into_iter().take(A_FRAME) {
            self.grow(engine, s, thick);
        }
    }

    /// Whether there's grass still to come (for tests that wait for the picture to be whole).
    #[cfg(test)]
    pub fn growing(&self) -> bool {
        self.working.is_some()
    }

    fn clear(&mut self, engine: &mut w::Engine) {
        for s in self.grown.keys().copied().collect::<Vec<_>>() {
            self.let_go(engine, s);
        }
    }

    fn let_go(&mut self, engine: &mut w::Engine, square: IVec2) {
        if let Some(patch) = self.grown.remove(&square) {
            engine.object(patch.object).visible = false;
            self.spare.push((patch.mesh, patch.object));
        }
    }

    fn grow(&mut self, engine: &mut w::Engine, square: IVec2, thick: bool) {
        let Some(tufts) = self.squares.get(&square) else { return };
        let at = middle(square);
        let centre = Vec3::new(at.x, tufts[0].at.y, at.y);
        let (vertices, indices) = blades(tufts, centre, self.look.0, thick);
        let again = self.grown.remove(&square).map(|p| (p.mesh, p.object)).or_else(|| self.spare.pop());
        let made = match again {
            Some((mesh, object)) => engine.update_mesh(mesh, &vertices, &indices).map(|()| (mesh, object)),
            None => engine.add_mesh(w::MeshSource::Custom(vertices, indices)).and_then(|mesh| {
                let white = engine.white_texture();
                Ok((mesh, engine.add_object(mesh, white, None)?))
            }),
        };
        let Ok((mesh, object)) = made else {
            self.squares.remove(&square);
            return;
        };
        let o = engine.object(object);
        o.visible = true;
        o.cast_shadows = false;
        o.transform.position = centre;
        o.color = self.look.1.extend(1.0);
        o.material = w::Material { foliage: true, ..w::Material::pbr(0.0, 0.9) };
        self.grown.insert(square, Patch { mesh, object, thick });
    }
}

fn middle(square: IVec2) -> Vec2 {
    (square.as_vec2() + 0.5) * SQUARE
}

fn sources(scene: &Scene) -> Vec<Source> {
    scene.entities.iter().filter(|e| e.active).filter_map(|e| {
        let layers = e.material.terrain.as_ref()?;
        let layer = layers.names.iter().position(|n| n == "Grass")?;
        let Shape::Model(path) = &e.shape else { return None };
        Some(Source { path: path.clone(), layer, place: scene.world_matrix(e.id).to_cols_array() })
    }).collect()
}

/// Triangles that lie over each 4-stud square of ground.
type Covers = HashMap<IVec2, Vec<[Vec3; 3]>>;
const COVER: f32 = 4.0;

/// What's built on the ground (roads, floors), by where it is: no grass comes up through it.
fn covers(project: &PathBuf, solids: &[Solid], meshes: &crate::solids::Meshes) -> Covers {
    let mut covers = Covers::new();
    for solid in solids.iter().filter(|s| !s.terrain) {
        for t in crate::solids::triangles(project, &solid.shape, meshes).iter() {
            let t = t.map(|p| solid.world.transform_point3(p));
            let across = (t[1] - t[0]).cross(t[2] - t[0]);
            if across.y.abs() < across.length() * 0.5 || across.y.abs() < 0.2 {
                continue;
            }
            let low = (t[0].min(t[1]).min(t[2]) / COVER).floor().as_ivec3();
            let high = (t[0].max(t[1]).max(t[2]) / COVER).floor().as_ivec3();
            for z in low.z..=high.z {
                for x in low.x..=high.x {
                    covers.entry(IVec2::new(x, z)).or_default().push(t);
                }
            }
        }
    }
    covers
}

/// Whether something lies on the ground here, within `height` above it.
fn covered(covers: &Covers, at: Vec3, height: f32) -> bool {
    let flat = |v: Vec3| Vec2::new(v.x, v.z);
    let Some(over) = covers.get(&(flat(at) / COVER).floor().as_ivec2()) else { return false };
    over.iter().any(|&[a, b, c]| {
        let (u, v, p) = (flat(b - a), flat(c - a), flat(at - a));
        let area = u.perp_dot(v);
        let (s, r) = (p.perp_dot(v) / area, u.perp_dot(p) / area);
        //(a little past its edges, as blades lean)
        let room = 0.5 / area.abs().sqrt();
        let above = a.y + (b.y - a.y) * s + (c.y - a.y) * r - at.y;
        s > -room && r > -room && s + r < 1.0 + room && (-0.2..height).contains(&above)
    })
}

fn scatter(project: &PathBuf, sources: &[Source], covers: &Covers, height: f32) -> Squares {
    let mut squares = Squares::new();
    let mut read = HashSet::new();
    for source in sources {
        if !read.insert((&source.path, source.place.map(f32::to_bits))) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(project.join(&source.path)) else { continue };
        stand(&crate::terrain_paint::read(&text), source.layer, Mat4::from_cols_array(&source.place), &mut squares);
    }
    //(the tallest blades are one and a half times the height)
    for tufts in squares.values_mut() {
        tufts.retain(|t| !covered(covers, t.at, height * 1.5));
    }
    squares.retain(|_, tufts| !tufts.is_empty());
    squares
}

/// A quick run of numbers from 0 to 1, the same for the same start.
struct Dice(u32);
impl Dice {
    fn roll(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(0x915f_77f5).wrapping_add(0x3c6e_f372);
        let x = (self.0 ^ (self.0 >> 15)).wrapping_mul(0x2c1b_3c6d);
        ((x ^ (x >> 13)) >> 8) as f32 / (1 << 24) as f32
    }
}

/// Puts tufts on the parts of a tile where `layer` is the ground and it isn't a cliff.
fn stand(tile: &Tile, layer: usize, place: Mat4, squares: &mut Squares) {
    //an OBJ's layer names can repeat (a tile with under four grounds): those weights are one
    for (t, triangle) in tile.triangles.iter().enumerate() {
        let [a, b, c] = triangle.map(|i| place.transform_point3(tile.positions[i as usize]));
        let weights = triangle.map(|i| tile.weights[i as usize][layer]);
        if weights.iter().all(|&w| w < 0.3) {
            continue;
        }
        let cross = (b - a).cross(c - a);
        let up = cross.normalize_or_zero();
        let up = if up.y < 0.0 { -up } else { up };
        if up.y < 0.75 {
            continue;
        }
        let mut dice = Dice(t as u32 ^ a.x.to_bits() ^ b.z.to_bits().rotate_left(11));
        let count = cross.length() * 0.5 / ROOM;
        let count = count as usize + (dice.roll() < count.fract()) as usize;
        for _ in 0..count {
            let (mut u, mut v) = (dice.roll(), dice.roll());
            if u + v > 1.0 {
                (u, v) = (1.0 - u, 1.0 - v);
            }
            let weight = weights[0] * (1.0 - u - v) + weights[1] * u + weights[2] * v;
            let at = a + (b - a) * u + (c - a) * v;
            //thinner towards the edges of the grass, and in drifts rather than a lawn
            if dice.roll() > ((weight - 0.25) * 2.5).min(1.0) * drift(at) {
                continue;
            }
            let square = (Vec2::new(at.x, at.z) / SQUARE).floor().as_ivec2();
            squares.entry(square).or_default().push(Tuft { at, up, seed: (dice.roll() * 16_777_216.0) as u32 });
        }
    }
}

/// How thick grass is here, 0..1: patches some twenty studs across.
fn drift(at: Vec3) -> f32 {
    let wave = (at.x * 0.23).sin() + (at.z * 0.27 + 1.3).sin() + ((at.x + at.z) * 0.11).sin() + ((at.x * 0.7 - at.z) * 0.17).cos();
    (wave * 0.4 + 0.8).clamp(0.12, 1.0)
}

/// The tufts' blades: each a tall thin triangle leaning its own way, dark at the foot. Far off
/// there are fewer, broader ones.
fn blades(tufts: &[Tuft], centre: Vec3, height: f32, thick: bool) -> (Vec<w::Vertex>, Vec<u32>) {
    let (each, width) = if thick { (6, 0.12) } else { (3, 0.18) };
    let mut vertices = Vec::with_capacity(tufts.len() * each * 3);
    for tuft in tufts {
        let mut dice = Dice(tuft.seed);
        let size = 0.65 + dice.roll() * 0.6;
        let shade = 0.88 + dice.roll() * 0.12;
        for _ in 0..each {
            let turn = dice.roll() * std::f32::consts::TAU;
            let out = Vec3::new(turn.cos(), 0.0, turn.sin());
            let side = Vec3::new(-out.z, 0.0, out.x);
            let root = tuft.at - centre + out * dice.roll() * 0.8 + side * (dice.roll() - 0.5) * 0.8 - tuft.up * 0.05;
            let tall = height * size * (0.55 + dice.roll() * 0.6);
            let tip = root + Vec3::Y * tall + out * tall * (0.15 + dice.roll() * 0.45);
            let half = side * width * (0.7 + dice.roll() * 0.6) * height.sqrt();
            //lit as the ground is, so it sits in it
            let normal = (tuft.up + out * 0.25).normalize().to_array();
            let grey = |v: f32| { let v = (v * shade * 255.0) as u8; [v, v, v, 255] };
            for (p, c) in [(root - half, grey(0.82)), (root + half, grey(0.82)), (tip, grey(1.0))] {
                vertices.push(w::Vertex { color: c, ..w::Vertex::new(p.to_array(), normal, [0.0; 2]) });
            }
        }
    }
    let indices = (0..vertices.len() as u32).collect();
    (vertices, indices)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(weights: [f32; 4], lean: f32) -> Tile {
        Tile {
            origin: glam::IVec3::ZERO,
            positions: vec![Vec3::ZERO, Vec3::new(0.0, 0.0, 96.0), Vec3::new(96.0, 96.0 * lean, 0.0)],
            normals: vec![Vec3::Y; 3],
            weights: vec![weights; 3],
            triangles: vec![[0, 1, 2]],
            layers: [0; 4],
        }
    }

    #[test]
    fn grows_on_grass_only() {
        let count = |tile: &Tile, layer| {
            let mut squares = Squares::new();
            stand(tile, layer, Mat4::IDENTITY, &mut squares);
            for (square, tufts) in &squares {
                assert!(tufts.iter().all(|t| (Vec2::new(t.at.x, t.at.z) - middle(*square)).abs().max_element() <= SQUARE * 0.5 + 1e-3));
            }
            squares.values().map(Vec::len).sum::<usize>()
        };
        let grass = flat([0.0, 1.0, 0.0, 0.0], 0.0);
        let some = count(&grass, 1);
        assert!(some > 300 && some <= (96.0 * 48.0 / ROOM) as usize + 1, "{some}");
        assert_eq!(count(&grass, 0), 0);
        assert_eq!(count(&flat([0.0, 1.0, 0.0, 0.0], 3.0), 1), 0, "none on cliffs");
        assert_eq!(some, count(&grass, 1), "the same each time");
    }

    #[test]
    fn none_through_roads() {
        let mut covers = Covers::new();
        let road = [Vec3::new(0.0, 0.1, 0.0), Vec3::new(8.0, 0.1, 0.0), Vec3::new(0.0, 0.1, 8.0)];
        for x in 0..3 {
            for z in 0..3 {
                covers.entry(IVec2::new(x, z)).or_default().push(road);
            }
        }
        assert!(covered(&covers, Vec3::new(2.0, 0.0, 2.0), 1.0));
        assert!(!covered(&covers, Vec3::new(7.0, 0.0, 7.0), 1.0), "past its edge");
        assert!(!covered(&covers, Vec3::new(2.0, 0.5, 2.0), 1.0), "ground over it");
        assert!(!covered(&covers, Vec3::new(2.0, -5.0, 2.0), 1.0), "a bridge");
    }

    #[test]
    fn blades_stand_up() {
        let tufts = [Tuft { at: Vec3::new(5.0, 2.0, 5.0), up: Vec3::Y, seed: 7 }];
        for thick in [true, false] {
            let (vertices, indices) = blades(&tufts, Vec3::ZERO, 1.0, thick);
            assert_eq!(vertices.len(), indices.len());
            for blade in vertices.chunks(3) {
                assert!(blade[0].position[1] < 2.0 && blade[2].position[1] > 2.2 && blade[2].position[1] < 4.0);
            }
        }
    }
}
