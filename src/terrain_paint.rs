//! The terrain painter: brushing ground materials onto terrain, as in Unity, Unreal and Roblox.
//!
//! A terrain is a few tiles, each a mesh whose vertices say how much of up to four grounds they
//! have (see `scene::TerrainLayers`). Painting changes those weights. Flat ground has few
//! vertices, so the triangles under the brush's soft edge are split first (`Work::refine`), and
//! what that leaves flat and all one ground is joined up again when the stroke ends.
//!
//! A stroke never changes a tile's file: it makes a new one ("Ground 3.painted7.obj") that the
//! entity then uses. So undo, redo and leaving without saving all just work, and whatever is kept
//! by a tile's path (its mesh, its collider) is never out of date. Files no scene uses any
//! more are cleared up later (`sweep`).
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use glam::{Vec2, Vec3, Vec4};
use mobius_game_engine as w;

use crate::roblox_terrain as t;
use crate::roblox_terrain::Tile;
use crate::scene::{Entity, EntityId, Material, RobloxData, Scene, Shading, Shape, TerrainLayers};
use crate::sync::Sync;
use crate::terrain::is_terrain;

/// Less of a ground than this at a corner can't be seen (and is lost to rounding in the files).
const TRACE: f32 = 0.005;
/// How far (squared) tidying up after a stroke may move the ground.
const TIDY: f32 = 0.01 * 0.01;

pub const MIN_SIZE: f32 = 1.0;
pub const MAX_SIZE: f32 = 100.0;

/// A ground to paint with: where it is in the terrain's atlases.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Kind {
    pub name: String,
    pub cell: u32,
    /// Studs per repeat.
    pub tile: f32,
    pub roughness: f32,
    /// Its look on cliffs, if that's different.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<crate::scene::Side>,
}

/// A tile as its file has it.
struct Surface {
    tile: Tile,
    min: Vec3,
    max: Vec3,
}

impl Surface {
    fn new(tile: Tile) -> Surface {
        let (min, max) = bounds(&tile);
        Surface { tile, min, max }
    }
}

/// An edge by where its ends are, in hundredths of a stud: the same for both tiles that meet there.
type Place = [[i32; 3]; 2];

fn place(a: Vec3, b: Vec3) -> Place {
    let mut ends = [a, b].map(|p| (p * 100.0).round().as_ivec3().to_array());
    ends.sort();
    ends
}

fn edges(tile: &Tile) -> impl Iterator<Item = (u32, u32)> + '_ {
    tile.triangles.iter().flat_map(|t| [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])])
}

fn bounds(tile: &Tile) -> (Vec3, Vec3) {
    tile.positions.iter().fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(lo, hi), p| (lo.min(*p), hi.max(*p)))
}

/// The brush for one frame, in a tile's own space: a ball swept from where it was to where it is.
#[derive(Clone, Copy)]
struct Dab {
    from: Vec3,
    to: Vec3,
    radius: f32,
    /// How far out it's at full strength.
    inner: f32,
    /// Triangles smaller than this are fine enough.
    fine: f32,
    strength: f32,
}

impl Dab {
    fn new(from: Vec3, to: Vec3, radius: f32, softness: f32, strength: f32) -> Dab {
        Dab { from, to, radius, inner: radius * (1.0 - softness), fine: (radius * (0.08 + 0.2 * softness)).clamp(0.5, 6.0), strength }
    }

    fn distance(&self, p: Vec3) -> f32 {
        let along = self.to - self.from;
        let s = ((p - self.from).dot(along) / along.length_squared().max(1e-12)).clamp(0.0, 1.0);
        p.distance(self.from + along * s)
    }

    /// Whether it reaches any of a tile.
    fn touches(&self, tile: &Tile) -> bool {
        let at = |i: u32| tile.positions[i as usize];
        tile.positions.iter().any(|&p| self.distance(p) < self.radius) || tile.triangles.iter().any(|t| self.wants_finer(t.map(at)))
    }

    /// No nearer than this to anything in a box.
    fn gap(&self, min: Vec3, max: Vec3) -> f32 {
        let (lo, hi) = (self.from.min(self.to), self.from.max(self.to));
        (lo - max).max(min - hi).max(Vec3::ZERO).length()
    }

    /// How strongly it paints at a distance, 0..1.
    fn falloff(&self, d: f32) -> f32 {
        if d >= self.radius {
            return 0.0;
        }
        if d <= self.inner {
            return 1.0;
        }
        let s = (self.radius - d) / (self.radius - self.inner);
        s * s * (3.0 - 2.0 * s)
    }

    /// Whether a triangle is too coarse for the brush: its soft edge goes over it, or all of it
    /// is inside, or the triangle is only partly under it. (All of it at full strength is fine.)
    fn wants_finer(&self, t: [Vec3; 3]) -> bool {
        let [a, b, c] = t;
        if a.distance(b).max(b.distance(c)).max(c.distance(a)) <= self.fine || t.iter().all(|&p| self.distance(p) <= self.inner) {
            return false;
        }
        [(a, b), (b, c), (c, a)].iter().any(|&(a, b)| between_segments(a, b, self.from, self.to) < self.radius)
            || [self.from, self.to].iter().any(|&p| {
                //or the brush is inside it, touching no edge
                let n = (b - a).cross(c - a);
                n.length_squared() > 1e-12 && (p - a).dot(n.normalize()).abs() < self.radius
                    && [(a, b), (b, c), (c, a)].iter().all(|&(a, b)| (b - a).cross(p - a).dot(n) >= 0.0)
            })
    }
}

/// The distance between two line segments.
fn between_segments(a: Vec3, b: Vec3, c: Vec3, d: Vec3) -> f32 {
    let (u, v, r) = (b - a, d - c, a - c);
    let (uu, vv, vr) = (u.length_squared(), v.length_squared(), v.dot(r));
    let (s, q) = if uu < 1e-12 && vv < 1e-12 {
        (0.0, 0.0)
    } else if uu < 1e-12 {
        (0.0, (vr / vv).clamp(0.0, 1.0))
    } else {
        let ur = u.dot(r);
        if vv < 1e-12 {
            ((-ur / uu).clamp(0.0, 1.0), 0.0)
        } else {
            let uv = u.dot(v);
            let flat = uu * vv - uv * uv;
            let s = if flat > 1e-9 { ((uv * vr - ur * vv) / flat).clamp(0.0, 1.0) } else { 0.0 };
            let q = (uv * s + vr) / vv;
            if q < 0.0 {
                ((-ur / uu).clamp(0.0, 1.0), 0.0)
            } else if q > 1.0 {
                (((uv - ur) / uu).clamp(0.0, 1.0), 1.0)
            } else {
                (s, q)
            }
        }
    };
    (a + u * s).distance(c + v * q)
}

/// A tile a stroke has touched.
struct Work {
    tile: Tile,
    /// The weights from before the stroke, and how much of it each vertex has had: going over the
    /// same place twice in one stroke doesn't paint it twice.
    base: Vec<[f32; 4]>,
    cover: Vec<f32>,
    /// Which layer is being painted (None where only the edges it shares were split).
    layer: Option<usize>,
    path: String,
    min: Vec3,
    max: Vec3,
    /// Not on screen yet.
    changed: bool,
}

impl Work {
    fn new(tile: Tile, path: String) -> Work {
        let (min, max) = bounds(&tile);
        Work { base: tile.weights.clone(), cover: vec![0.0; tile.positions.len()], tile, layer: None, path, min, max, changed: true }
    }

    /// Splits triangles until the brush's are fine enough, and the edges `asked` for by the tiles
    /// next to it are split. Gives back the edges it split along its own rim, for those tiles.
    ///
    /// Always at a triangle's longest edge (Rivara's bisection), so none turn into slivers.
    fn refine(&mut self, dab: Option<&Dab>, asked: &HashSet<Place>) -> Vec<Place> {
        let key = |a: u32, b: u32| (a.min(b), a.max(b));
        let mut rim = Vec::new();
        loop {
            let at = |i: u32| self.tile.positions[i as usize];
            //each triangle turned so its longest edge is its first
            let mut triangles = std::mem::take(&mut self.tile.triangles);
            for t in &mut triangles {
                let long = |a: u32, b: u32| (at(a).distance_squared(at(b)), key(a, b));
                let sides = [long(t[0], t[1]), long(t[1], t[2]), long(t[2], t[0])];
                let k = (0..3).max_by(|&i, &j| sides[i].partial_cmp(&sides[j]).unwrap_or(std::cmp::Ordering::Equal)).unwrap();
                t.rotate_left(k);
            }
            let mut split: BTreeMap<(u32, u32), u32> = BTreeMap::new();
            let (lo, hi) = asked.iter().flatten().fold(([i32::MAX; 3], [i32::MIN; 3]), |(lo, hi), p| ([0, 1, 2].map(|k| lo[k].min(p[k])), [0, 1, 2].map(|k| hi[k].max(p[k]))));
            for &[a, b, c] in &triangles {
                if dab.is_some_and(|d| d.wants_finer([at(a), at(b), at(c)])) {
                    split.insert(key(a, b), 0);
                }
                for (a, b) in [(a, b), (b, c), (c, a)] {
                    let within = |p: Vec3| (0..3).all(|k| p[k] * 100.0 >= lo[k] as f32 - 1.0 && p[k] * 100.0 <= hi[k] as f32 + 1.0);
                    if !asked.is_empty() && within(at(a)) && within(at(b)) && asked.contains(&place(at(a), at(b))) {
                        split.insert(key(a, b), 0);
                    }
                }
            }
            //a triangle with any edge split has its longest split
            let mut more = !split.is_empty();
            while more {
                more = false;
                for &[a, b, c] in &triangles {
                    if !split.contains_key(&key(a, b)) && (split.contains_key(&key(b, c)) || split.contains_key(&key(c, a))) {
                        split.insert(key(a, b), 0);
                        more = true;
                    }
                }
            }
            if split.is_empty() {
                self.tile.triangles = triangles;
                return rim;
            }
            self.changed = true;
            let mut uses: HashMap<(u32, u32), u32> = HashMap::new();
            for &[a, b, c] in &triangles {
                for k in [key(a, b), key(b, c), key(c, a)] {
                    if split.contains_key(&k) {
                        *uses.entry(k).or_default() += 1;
                    }
                }
            }
            for ((a, b), middle) in &mut split {
                if uses[&(*a, *b)] == 1 {
                    rim.push(place(self.tile.positions[*a as usize], self.tile.positions[*b as usize]));
                }
                *middle = self.middle(*a as usize, *b as usize);
            }
            for [a, b, c] in triangles {
                let out = &mut self.tile.triangles;
                let Some(&m) = split.get(&key(a, b)) else {
                    out.push([a, b, c]);
                    continue;
                };
                match split.get(&key(b, c)) {
                    Some(&n) => out.extend([[m, b, n], [m, n, c]]),
                    None => out.push([m, b, c]),
                }
                match split.get(&key(c, a)) {
                    Some(&n) => out.extend([[a, m, n], [n, m, c]]),
                    None => out.push([a, m, c]),
                }
            }
        }
    }

    fn middle(&mut self, a: usize, b: usize) -> u32 {
        let half = |x: &[f32; 4], y: &[f32; 4]| [0, 1, 2, 3].map(|k| (x[k] + y[k]) * 0.5);
        let t = &mut self.tile;
        //(to a hundredth of a stud, as it's saved: what's saved has to meet the next tile too)
        t.positions.push(((t.positions[a] + t.positions[b]) * 50.0).round() / 100.0);
        t.normals.push((t.normals[a] + t.normals[b]).normalize_or(t.normals[a]));
        t.weights.push(half(&t.weights[a], &t.weights[b]));
        self.base.push(half(&self.base[a], &self.base[b]));
        self.cover.push((self.cover[a] + self.cover[b]) * 0.5);
        t.positions.len() as u32 - 1
    }

    fn paint(&mut self, dab: &Dab) {
        let Some(layer) = self.layer else { return };
        for i in 0..self.tile.positions.len() {
            let cover = dab.falloff(dab.distance(self.tile.positions[i])) * dab.strength;
            if cover > self.cover[i] {
                self.cover[i] = cover;
                self.tile.weights[i] = self.base[i].map(|w| w * (1.0 - cover));
                self.tile.weights[i][layer] += cover;
                self.changed = true;
            }
        }
    }

    /// How much of the tile each layer covers, 0..1.
    fn usage(&self) -> [f32; 4] {
        let mut sums = [0.0f32; 4];
        for t in &self.tile.triangles {
            let [a, b, c] = t.map(|i| self.tile.positions[i as usize]);
            let area = (b - a).cross(c - a).length();
            for &i in t {
                for (s, w) in sums.iter_mut().zip(self.base[i as usize]) {
                    *s += w * area;
                }
            }
        }
        let total = sums.iter().sum::<f32>().max(1e-9);
        sums.map(|s| s / total)
    }

    /// Gives layer `from`'s weights away: to `to`, or wherever it is to the most of the others.
    fn give_up(&mut self, from: usize, to: Option<usize>) {
        let usage = self.usage();
        let most = |w: [f32; 4]| (0..4).filter(|&k| k != from).max_by(|&a, &b| w[a].total_cmp(&w[b])).unwrap();
        for w in &mut self.base {
            let gone = std::mem::take(&mut w[from]);
            if gone > 0.0 {
                let k = to.unwrap_or_else(|| if w.iter().any(|&w| w > 0.0) { most(*w) } else { most(usage) });
                w[k] += gone;
            }
        }
        self.tile.weights = self.base.clone();
        self.changed = true;
    }

    /// Whether a triangle has any of a layer.
    fn has(&self, triangle: &[u32; 3], layer: usize) -> bool {
        triangle.iter().any(|&i| self.base[i as usize][layer] > TRACE)
    }

    /// Finds `kind` a layer in this tile. None if all four are taken by other grounds, but part
    /// of the tile can do without one of them, and so can be split off (see `split_off`).
    fn choose(&mut self, layers: &mut TerrainLayers, kind: &Kind) -> Option<usize> {
        if let Some(k) = layers.cells.iter().position(|&c| c == kind.cell) {
            return Some(k);
        }
        let spare = (1..4).find_map(|k| (0..k).find(|&j| layers.cells[j] == layers.cells[k]).map(|j| (k, j)));
        let k = match spare {
            Some((k, same)) => {
                self.give_up(k, Some(same));
                k
            }
            None => {
                let least = self.rarest();
                let uses = self.tile.triangles.iter().filter(|t| self.has(t, least)).count();
                if uses > 0 && uses < self.tile.triangles.len() {
                    return None;
                }
                //(none of it is here; or all four are in every last triangle, and one has to go)
                self.give_up(least, None);
                least
            }
        };
        layers.cells[k] = kind.cell;
        layers.tiles[k] = kind.tile;
        layers.roughness[k] = kind.roughness;
        layers.sides[k] = kind.side;
        layers.names[k] = kind.name.clone();
        Some(k)
    }

    /// The layer in the fewest triangles.
    fn rarest(&self) -> usize {
        let usage = self.usage();
        let uses = [0, 1, 2, 3].map(|k| self.tile.triangles.iter().filter(|t| self.has(t, k)).count());
        (0..4).min_by(|&a, &b| uses[a].cmp(&uses[b]).then(usage[a].total_cmp(&usage[b]))).unwrap()
    }

    /// The tile in two: the triangles without its rarest ground (which have room for another),
    /// and those with it. Nothing changes where they meet.
    fn split_off(&self) -> Vec<Tile> {
        let rarest = self.rarest();
        let t = &self.tile;
        let mut parts: Vec<(Tile, HashMap<u32, u32>)> = (0..2)
            .map(|_| (Tile { positions: Vec::new(), normals: Vec::new(), weights: Vec::new(), triangles: Vec::new(), ..*t }, HashMap::new()))
            .collect();
        for tri in &t.triangles {
            let (part, index) = &mut parts[self.has(tri, rarest) as usize];
            let tri = tri.map(|i| *index.entry(i).or_insert_with(|| {
                part.positions.push(t.positions[i as usize]);
                part.normals.push(t.normals[i as usize]);
                part.weights.push(t.weights[i as usize]);
                part.positions.len() as u32 - 1
            }));
            part.triangles.push(tri);
        }
        parts.into_iter().map(|(p, _)| p).filter(|p| !p.triangles.is_empty()).collect()
    }

    fn vertices(&self) -> (Vec<w::Vertex>, Vec<u32>) {
        let t = &self.tile;
        let vertices = (0..t.positions.len()).map(|i| {
            let mut v = w::Vertex::new(t.positions[i].to_array(), t.normals[i].to_array(), [0.0; 2]);
            //(how a mesh says it's a terrain: see `Mesh::new` in the engine)
            let [a, b, c, _] = t.weights[i].map(|w| w.clamp(0.0, 1.0));
            v.tangent = [a, b, c, 1.0];
            v
        }).collect();
        (vertices, t.triangles.iter().flatten().copied().collect())
    }
}

/// A drag of the brush, from pressing the button to letting go.
struct Stroke {
    ground: String,
    last: Vec3,
    work: BTreeMap<EntityId, Work>,
    /// How the tiles it touched were before, and the ones it made by cutting them up.
    before: Vec<Entity>,
    added: Vec<EntityId>,
}

/// Where a ray meets the ground.
pub struct Hit {
    pub distance: f32,
    pub at: Vec3,
    pub normal: Vec3,
    /// The ground there.
    pub ground: String,
}

pub struct Painter {
    /// The brush's radius, in studs.
    pub size: f32,
    /// How much of the new ground one stroke puts down, 0..1.
    pub strength: f32,
    /// How much of the brush is soft edge, 0..1.
    pub softness: f32,
    /// What it paints.
    pub ground: String,
    surfaces: HashMap<String, Option<Rc<Surface>>>,
    palettes: HashMap<String, Vec<Kind>>,
    stroke: Option<Stroke>,
    pub errors: Vec<String>,
}

impl Default for Painter {
    fn default() -> Self {
        Painter { size: 10.0, strength: 1.0, softness: 0.5, ground: String::new(), surfaces: HashMap::new(), palettes: HashMap::new(), stroke: None, errors: Vec::new() }
    }
}

impl Painter {
    /// Part way through a stroke: its tiles' files aren't written yet.
    pub fn stroking(&self) -> bool {
        self.stroke.is_some()
    }

    /// Forgets everything about the scene (another is being opened), but not the brush.
    pub fn reset(&mut self) {
        *self = Painter { size: self.size, strength: self.strength, softness: self.softness, ground: std::mem::take(&mut self.ground), ..Default::default() };
    }

    fn surface(&mut self, project: &Path, path: &str) -> Option<Rc<Surface>> {
        if let Some(s) = self.surfaces.get(path) {
            return s.clone();
        }
        let surface = std::fs::read_to_string(project.join(path)).ok().map(|text| Rc::new(Surface::new(read(&text))));
        self.surfaces.insert(path.to_string(), surface.clone());
        surface
    }

    /// The nearest ground along a ray.
    pub fn hit(&mut self, scene: &Scene, project: &Path, origin: Vec3, dir: Vec3) -> Option<Hit> {
        let mut best: Option<Hit> = None;
        for e in scene.entities.iter().filter(|e| is_terrain(e) && scene.active_in_hierarchy(e.id)) {
            let Shape::Model(path) = &e.shape else { continue };
            let world = scene.world_matrix(e.id);
            let inverse = world.inverse();
            if !inverse.is_finite() {
                continue;
            }
            let (o, d) = (inverse.transform_point3(origin), inverse.transform_vector3(dir));
            let working = self.stroke.as_ref().is_some_and(|s| s.work.contains_key(&e.id));
            let kept = if working { None } else { self.surface(project, path) };
            let (tile, min, max) = match (&kept, self.stroke.as_ref().and_then(|s| s.work.get(&e.id))) {
                (Some(s), _) => (&s.tile, s.min, s.max),
                (None, Some(w)) => (&w.tile, w.min, w.max),
                _ => continue,
            };
            let limit = best.as_ref().map_or(f32::MAX, |b| b.distance);
            if crate::viewport::ray_box(o, d, min - 0.01, max + 0.01).is_none_or(|t| t >= limit) {
                continue;
            }
            //(the ray keeps its length in the tile's space, so how far along it is means the same)
            let mut nearest = limit;
            let mut found = None;
            for t in &tile.triangles {
                let [a, b, c] = t.map(|i| tile.positions[i as usize]);
                if let Some((at, u, v)) = ray_triangle(o, d, a, b, c) {
                    if at < nearest {
                        nearest = at;
                        found = Some((*t, u, v));
                    }
                }
            }
            if let Some((t, u, v)) = found {
                let parts = [1.0 - u - v, u, v];
                let mut weights = [0.0f32; 4];
                let mut normal = Vec3::ZERO;
                for (i, part) in t.into_iter().zip(parts) {
                    normal += tile.normals[i as usize] * part;
                    for k in 0..4 {
                        weights[k] += tile.weights[i as usize][k] * part;
                    }
                }
                let most = (0..4).max_by(|&a, &b| weights[a].total_cmp(&weights[b])).unwrap();
                let ground = e.material.terrain.as_ref().map(|l| l.names[most].clone()).unwrap_or_default();
                let normal = inverse.transpose().transform_vector3(normal).normalize_or(Vec3::Y);
                best = Some(Hit { distance: nearest, at: origin + dir * nearest, normal, ground });
            }
        }
        best
    }

    /// The grounds an atlas has, as its list (beside it) says, or what the scene's tiles use.
    fn palette(&mut self, scene: &Scene, project: &Path, texture: &str) -> &[Kind] {
        self.palettes.entry(texture.to_string()).or_insert_with(|| {
            let listed = std::fs::read_to_string(project.join(list_of(texture))).ok().and_then(|text| serde_json::from_str::<Vec<Kind>>(&text).ok());
            listed.unwrap_or_else(|| {
                let mut found: BTreeMap<u32, Kind> = BTreeMap::new();
                for layers in scene.entities.iter().filter(|e| e.texture.as_deref() == Some(texture)).filter_map(|e| e.material.terrain.as_ref()) {
                    for k in 0..4 {
                        found.entry(layers.cells[k]).or_insert_with(|| Kind { name: layers.names[k].clone(), cell: layers.cells[k], tile: layers.tiles[k], roughness: layers.roughness[k], side: layers.sides[k] });
                    }
                }
                found.into_values().collect()
            })
        })
    }

    /// Every ground the scene's terrain can be painted with: (atlas, its cells across, which).
    pub fn grounds(&mut self, scene: &Scene, project: &Path) -> Vec<(String, u32, Kind)> {
        let mut out: Vec<(String, u32, Kind)> = Vec::new();
        for (texture, _, grid) in atlases(scene) {
            for kind in self.palette(scene, project, &texture) {
                if !out.iter().any(|(_, _, k)| k.name == kind.name) {
                    out.push((texture.clone(), grid, kind.clone()));
                }
            }
        }
        if !out.is_empty() && !out.iter().any(|(_, _, k)| k.name == self.ground) {
            self.ground = out[0].2.name.clone();
        }
        out
    }

    /// Adds another of Roblox's terrain materials to the ones the scene's terrain can have.
    pub fn add_ground(&mut self, scene: &mut Scene, project: &Path, material: u8) -> Result<(), String> {
        let ground = t::Ground::new(material, None);
        for (texture, normal_map, grid) in atlases(scene) {
            let mut kinds = self.palette(scene, project, &texture).to_vec();
            if kinds.iter().any(|k| k.name == ground.name) {
                continue;
            }
            let used = scene.entities.iter().filter(|e| e.texture.as_deref() == Some(&texture)).filter_map(|e| e.material.terrain.as_ref()).flat_map(|l| l.cells.into_iter().chain(l.sides.into_iter().flatten().map(|s| s.cell)));
            let cell = kinds.iter().map(|k| k.cell).chain(kinds.iter().filter_map(|k| Some(k.side?.cell))).chain(used).max().map_or(0, |c| c + 1);
            let to_grid = grid.max(t::grid_size(cell as usize + 1) as u32);
            let add = |path: &str, bumps: bool| -> Result<String, String> {
                let png = std::fs::read(project.join(path)).map_err(|e| format!("{path}: {e}"))?;
                let (pixels, size) = t::with_cell(&png, grid as usize, cell as usize, to_grid as usize, &ground, bumps)?;
                let new = new_version(project, path);
                crate::roblox_materials::save_png(&project.join(&new), &pixels, size as u32, size as u32)?;
                Ok(new)
            };
            let new_texture = add(&texture, false)?;
            let new_normal = normal_map.as_deref().map(|n| add(n, true)).transpose()?;
            kinds.push(Kind { name: ground.name.clone(), cell, tile: ground.tile, roughness: ground.roughness, side: None });
            save_list(project, &new_texture, &kinds)?;
            self.palettes.insert(new_texture.clone(), kinds);
            let tiles: Vec<EntityId> = scene.entities.iter().filter(|e| is_terrain(e) && e.texture.as_deref() == Some(&texture)).map(|e| e.id).collect();
            for id in tiles {
                let Some(e) = scene.get_mut(id) else { continue };
                e.texture = Some(new_texture.clone());
                e.material.normal_map = new_normal.clone();
                if let Some(layers) = &mut e.material.terrain {
                    layers.grid = to_grid;
                }
            }
        }
        self.ground = ground.name;
        Ok(())
    }

    /// The brush in the scene view. `free` is whether the mouse is the view's to use. True if
    /// the brush is in use.
    pub fn view(&mut self, ui: &mut crate::ui::Ui, scene: &mut Scene, sync: &mut Sync, project: &Path, view: w::Rect, free: bool) {
        let held = ui.e.mouse_held(w::MouseButton::Left);
        if self.stroke.is_some() && !held {
            self.finish(scene, project, |path, work| {
                let (vertices, indices) = work.vertices();
                sync.set_mesh(ui.e, path, vertices, indices)
            });
        }
        if !view.contains(ui.mouse) || !free && self.stroke.is_none() {
            return;
        }
        let (origin, dir) = ui.e.screen_ray(ui.mouse);
        let dir = dir.normalize_or(Vec3::NEG_Z);
        let Some(hit) = self.hit(scene, project, origin, dir) else { return };
        let alt = ui.e.key_held(w::Key::LEFT_ALT) || ui.e.key_held(w::Key::RIGHT_ALT);
        if free && !alt && ui.pressed(view) && self.stroke.is_none() {
            if ui.shift() {
                //Shift+click: paint with what's there
                self.ground = hit.ground.clone();
            } else {
                self.begin(scene, project, hit.at);
            }
        }
        if self.stroke.is_some() {
            self.drag(scene, project, hit.at);
            for work in self.stroke.iter_mut().flat_map(|s| s.work.values_mut()).filter(|w| w.changed) {
                let (vertices, indices) = work.vertices();
                if let Err(e) = sync.set_mesh(ui.e, &work.path, vertices, indices) {
                    self.errors.push(e);
                }
                work.changed = false;
            }
        }
        //the brush, lying on the ground: where it ends, and where it's at full strength
        let side = hit.normal.any_orthonormal_vector();
        let up = hit.normal.cross(side);
        for (radius, color) in [(self.size * (1.0 - self.softness), Vec4::new(1.0, 1.0, 1.0, 0.45)), (self.size, Vec4::ONE)] {
            let ring: Vec<Option<Vec2>> = (0..=48).map(|i| {
                let a = i as f32 / 48.0 * std::f32::consts::TAU;
                ui.e.world_to_screen(hit.at + (side * a.cos() + up * a.sin()) * radius)
            }).collect();
            for pair in ring.windows(2) {
                if let [Some(a), Some(b)] = pair {
                    ui.line(*a, *b, 3.0, Vec4::new(0.0, 0.0, 0.0, 0.4 * color.w));
                    ui.line(*a, *b, 1.5, color);
                }
            }
        }
    }

    fn begin(&mut self, scene: &Scene, project: &Path, at: Vec3) {
        self.grounds(scene, project);
        if self.ground.is_empty() {
            return;
        }
        self.stroke = Some(Stroke { ground: self.ground.clone(), last: at, work: BTreeMap::new(), before: Vec::new(), added: Vec::new() });
    }

    /// Paints from where the brush was to `at`.
    fn drag(&mut self, scene: &mut Scene, project: &Path, at: Vec3) {
        let Some(mut stroke) = self.stroke.take() else { return };
        let from = std::mem::replace(&mut stroke.last, at);
        let mut left: Vec<EntityId> = scene.entities.iter().filter(|e| is_terrain(e) && scene.active_in_hierarchy(e.id)).map(|e| e.id).collect();
        let mut asked: HashMap<[u32; 16], HashSet<Place>> = HashMap::new();
        let mut painted = Vec::new();
        while let Some(id) = left.pop() {
            let Some(e) = scene.get(id) else { continue };
            let (Shape::Model(path), Some(texture)) = (e.shape.clone(), e.texture.clone()) else { continue };
            let Some(kind) = self.palette(scene, project, &texture).iter().find(|k| k.name == stroke.ground).cloned() else { continue };
            let world = scene.world_matrix(id);
            let inverse = world.inverse();
            let scale = world.determinant().abs().cbrt();
            if !inverse.is_finite() || scale < 1e-6 {
                continue;
            }
            let dab = Dab::new(inverse.transform_point3(from), inverse.transform_point3(at), self.size / scale, self.softness, self.strength);
            if !stroke.work.contains_key(&id) {
                let Some(surface) = self.surface(project, &path) else { continue };
                if dab.gap(surface.min, surface.max) >= dab.radius {
                    continue;
                }
                if !dab.touches(&surface.tile) {
                    continue;
                }
                stroke.before.push(scene.get(id).unwrap().clone());
                stroke.start(scene, project, id, surface.tile.clone(), &path);
            }
            let work = stroke.work.get_mut(&id).unwrap();
            if dab.gap(work.min, work.max) >= dab.radius {
                continue;
            }
            if work.layer.is_none() {
                if !dab.touches(&work.tile) {
                    continue;
                }
                let Some(mut layers) = scene.get(id).and_then(|e| e.material.terrain.clone()) else { continue };
                match work.choose(&mut layers, &kind) {
                    Some(k) => {
                        work.layer = Some(k);
                        if let Some(e) = scene.get_mut(id) {
                            e.material.terrain = Some(layers);
                        }
                    }
                    None => {
                        left.extend(stroke.cut_up(scene, project, id, &path));
                        continue;
                    }
                }
            }
            let rim = work.refine(Some(&dab), &HashSet::new());
            asked.entry(world.to_cols_array().map(f32::to_bits)).or_default().extend(rim);
            painted.push((id, dab));
        }
        //tiles that share an edge that was split split it too, or there'd be cracks between them;
        //which can split more of theirs
        for (world, mut edges) in asked {
            let mut known = 0;
            while edges.len() > known {
                known = edges.len();
                let tiles: Vec<EntityId> = scene.entities.iter().filter(|e| is_terrain(e)).map(|e| e.id)
                    .filter(|&id| scene.world_matrix(id).to_cols_array().map(f32::to_bits) == world).collect();
                for id in tiles {
                    if !stroke.work.contains_key(&id) {
                        let Some(Shape::Model(path)) = scene.get(id).map(|e| e.shape.clone()) else { continue };
                        let Some(surface) = self.surface(project, &path) else { continue };
                        let (lo, hi) = (surface.min - 0.02, surface.max + 0.02);
                        let near = edges.iter().any(|e| e.iter().all(|p| {
                            let p = Vec3::from(p.map(|v| v as f32 / 100.0));
                            p.cmpge(lo).all() && p.cmple(hi).all()
                        }));
                        let at = |i: u32| surface.tile.positions[i as usize];
                        if !near || !self::edges(&surface.tile).any(|(a, b)| edges.contains(&place(at(a), at(b)))) {
                            continue;
                        }
                        stroke.before.push(scene.get(id).unwrap().clone());
                        stroke.start(scene, project, id, surface.tile.clone(), &path);
                    }
                    let rim = stroke.work.get_mut(&id).unwrap().refine(None, &edges);
                    edges.extend(rim);
                }
            }
        }
        for (id, dab) in painted {
            if let Some(work) = stroke.work.get_mut(&id) {
                work.paint(&dab);
            }
        }
        self.stroke = Some(stroke);
    }

    /// The end of a stroke: tidies its tiles and writes their files. `show` puts a tile's final
    /// mesh on screen.
    fn finish(&mut self, scene: &mut Scene, project: &Path, mut show: impl FnMut(&str, &Work) -> Result<(), String>) {
        let Some(stroke) = self.stroke.take() else { return };
        let Stroke { work, before, added, .. } = stroke;
        let mut trouble = None;
        let mut done = Vec::new();
        //(a long stroke touches dozens of tiles: they're shared out between the processor's cores)
        let mut work: Vec<Work> = work.into_values().collect();
        let share = work.len().div_ceil(std::thread::available_parallelism().map_or(4, |n| n.get())).max(1);
        let saved: Vec<Result<(), String>> = std::thread::scope(|threads| {
            let parts: Vec<_> = work.chunks_mut(share).map(|part| threads.spawn(move || part.iter_mut().map(|work| {
                t::simplify(&mut work.tile, TIDY, |_| false);
                t::write_obj(&work.tile, &project.join(&work.path))
            }).collect::<Vec<_>>())).collect();
            parts.into_iter().flat_map(|part| part.join().unwrap_or_else(|_| vec![Err("a tile couldn't be tidied up".into())])).collect()
        });
        if let Some(e) = saved.into_iter().find_map(Result::err) {
            trouble = Some(e);
        }
        for work in work {
            if trouble.is_some() {
                break;
            }
            if let Err(e) = show(&work.path, &work) {
                trouble = Some(e);
                break;
            }
            done.push(work);
        }
        if let Some(e) = trouble {
            //the ground as it was, rather than a scene whose files aren't there
            self.errors.push(format!("Couldn't save the painted terrain: {e}"));
            for id in added {
                scene.remove(id);
            }
            for old in before {
                if let Some(e) = scene.get_mut(old.id) {
                    *e = old;
                }
            }
            return;
        }
        //the grounds the terrain came with stay on offer, even once they're all painted over
        for (texture, _, _) in atlases(scene) {
            if !project.join(list_of(&texture)).exists() {
                let kinds = self.palette(scene, project, &texture).to_vec();
                if let Err(e) = save_list(project, &texture, &kinds) {
                    self.errors.push(e);
                }
            }
        }
        for work in done {
            self.surfaces.insert(work.path, Some(Rc::new(Surface::new(work.tile))));
        }
        let shown: HashSet<&str> = scene.entities.iter().filter_map(|e| match &e.shape { Shape::Model(p) => Some(p.as_str()), _ => None }).collect();
        self.surfaces.retain(|path, _| shown.contains(path.as_str()));
    }
}

impl Stroke {
    /// Starts changing an entity's tile, under a new file name.
    fn start(&mut self, scene: &mut Scene, project: &Path, id: EntityId, tile: Tile, path: &str) {
        let path = new_version(project, path);
        if let Some(e) = scene.get_mut(id) {
            e.shape = Shape::Model(path.clone());
        }
        self.work.insert(id, Work::new(tile, path));
    }

    /// Cuts a tile with four grounds already in two, so one part has room for another.
    /// Gives back the entities to carry on with.
    fn cut_up(&mut self, scene: &mut Scene, project: &Path, id: EntityId, path: &str) -> Vec<EntityId> {
        let Some(work) = self.work.remove(&id) else { return Vec::new() };
        let mut ids = Vec::new();
        for (i, tile) in work.split_off().into_iter().enumerate() {
            let this = if i == 0 {
                id
            } else {
                let Some(mut copy) = scene.get(id).cloned() else { break };
                let used: HashSet<&str> = scene.entities.iter().filter(|e| is_terrain(e)).map(|e| e.name.as_str()).collect();
                let stem = copy.name.trim_end_matches(|c: char| c.is_ascii_digit()).to_string();
                copy.name = (1..).map(|n| format!("{stem}{n}")).find(|n| !used.contains(n.as_str())).unwrap();
                let new = scene.add(copy);
                self.added.push(new);
                new
            };
            self.start(scene, project, this, tile, path);
            ids.push(this);
        }
        ids
    }
}

/// Where a ray meets the front of a triangle: how far along, and the weights of b and c there.
fn ray_triangle(o: Vec3, d: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Option<(f32, f32, f32)> {
    let (e1, e2) = (b - a, c - a);
    let p = d.cross(e2);
    let det = e1.dot(p);
    if det <= 1e-12 {
        return None;
    }
    let s = o - a;
    let u = s.dot(p) / det;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = d.dot(q) / det;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = e2.dot(q) / det;
    (t > 0.0).then_some((t, u, v))
}

/// The scene's terrain textures, the most used first: (colour, normal, cells across).
fn atlases(scene: &Scene) -> Vec<(String, Option<String>, u32)> {
    let mut found: Vec<((String, Option<String>, u32), usize)> = Vec::new();
    for e in scene.entities.iter().filter(|e| is_terrain(e)) {
        let (Some(texture), Some(layers)) = (&e.texture, &e.material.terrain) else { continue };
        match found.iter_mut().find(|(f, _)| f.0 == *texture) {
            Some((_, n)) => *n += 1,
            None => found.push(((texture.clone(), e.material.normal_map.clone(), layers.grid), 1)),
        }
    }
    found.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    found.into_iter().map(|(f, _)| f).collect()
}

/// The file beside an atlas that lists what's in it.
fn list_of(texture: &str) -> String {
    format!("{}.json", texture.strip_suffix(".png").unwrap_or(texture))
}

pub fn save_list(project: &Path, texture: &str, kinds: &[Kind]) -> Result<(), String> {
    let path = project.join(list_of(texture));
    let text = serde_json::to_string_pretty(kinds).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))
}

/// "Ground 3.painted7.obj" -> ("Ground 3", 7, "obj").
fn version_of(name: &str) -> Option<(&str, u64, &str)> {
    let (rest, extension) = name.rsplit_once('.')?;
    let (stem, number) = rest.rsplit_once(".painted")?;
    Some((stem, number.parse().ok()?, extension))
}

/// A name for a changed copy of a file that nothing has had before, next to it.
fn new_version(project: &Path, path: &str) -> String {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let (folder, name) = path.rsplit_once('/').map_or(("", path), |(f, n)| (f, n));
    let highest = std::fs::read_dir(project.join(folder)).into_iter().flatten().flatten()
        .filter_map(|e| version_of(&e.file_name().to_string_lossy()).map(|(_, n, _)| n)).max().unwrap_or(0);
    //(never one used since the editor started, even if its file has gone: its mesh may be kept)
    let n = LAST.fetch_max(highest, Ordering::Relaxed).max(highest) + 1;
    LAST.fetch_max(n, Ordering::Relaxed);
    let (stem, extension) = version_of(name).map(|(s, _, e)| (s, e)).or_else(|| name.rsplit_once('.')).unwrap_or((name, "obj"));
    let slash = if folder.is_empty() { "" } else { "/" };
    format!("{folder}{slash}{stem}.painted{n}.{extension}")
}

/// Deletes painted files that no scene in the project uses: strokes undone, painted over or never
/// saved. Only ones a day old, in case the project is open in another editor. `files` is
/// everything in the project.
pub fn sweep(project: &Path, files: &[String]) {
    let painted: Vec<&String> = files.iter().filter(|f| version_of(f.rsplit('/').next().unwrap_or(f)).is_some_and(|(_, _, e)| matches!(e, "obj" | "png" | "json"))).collect();
    if painted.is_empty() {
        return;
    }
    let mut scenes = String::new();
    for scene in files.iter().filter(|f| f.ends_with(".wscene")) {
        //(if one can't be read, there's no telling what it uses)
        let Ok(text) = std::fs::read_to_string(project.join(scene)) else { return };
        scenes.push_str(&text);
    }
    for file in painted {
        let name = file.rsplit('/').next().unwrap_or(file);
        //an atlas's list goes with it
        let used_as = name.strip_suffix(".json").map_or(name.to_string(), |n| format!("{n}.png"));
        let path = project.join(file);
        let old = std::fs::metadata(&path).and_then(|m| m.modified()).ok().and_then(|m| m.elapsed().ok()).is_some_and(|age| age.as_secs() > 24 * 60 * 60);
        if old && !scenes.contains(&used_as) {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Reads a terrain's OBJ back: vertex colours are the weights of layers 0-2, and 3 has the rest.
pub fn read(text: &str) -> Tile {
    let (mut points, mut normals) = (Vec::new(), Vec::new());
    let mut tile = Tile { origin: glam::IVec3::ZERO, positions: Vec::new(), normals: Vec::new(), weights: Vec::new(), triangles: Vec::new(), layers: [0; 4] };
    let mut index: HashMap<(usize, usize), u32> = HashMap::new();
    for line in text.lines() {
        let mut words = line.split_ascii_whitespace();
        match words.next() {
            Some("v") => {
                let mut n = [0.0f32; 6];
                for (n, word) in n.iter_mut().zip(words) {
                    *n = word.parse().unwrap_or(0.0);
                }
                let [x, y, z, a, b, c] = n;
                points.push((Vec3::new(x, y, z), [a, b, c, (1.0 - a - b - c).max(0.0)]));
            }
            Some("vn") => {
                let mut n = [0.0f32; 3];
                for (n, word) in n.iter_mut().zip(words) {
                    *n = word.parse().unwrap_or(0.0);
                }
                normals.push(Vec3::from(n));
            }
            Some("f") => {
                let corners: Vec<u32> = words.filter_map(|word| {
                    let mut parts = word.split('/');
                    let find = |part: Option<&str>, len: usize| -> Option<usize> {
                        let i: i64 = part?.parse().ok()?;
                        let i = if i < 0 { len as i64 + i } else { i - 1 };
                        (0..len as i64).contains(&i).then_some(i as usize)
                    };
                    let p = find(parts.next(), points.len())?;
                    let n = find(parts.nth(1), normals.len());
                    Some(*index.entry((p, n.map_or(0, |n| n + 1))).or_insert_with(|| {
                        tile.positions.push(points[p].0);
                        tile.weights.push(points[p].1);
                        tile.normals.push(n.map_or(Vec3::Y, |n| normals[n]));
                        tile.positions.len() as u32 - 1
                    }))
                }).collect();
                for k in 1..corners.len().saturating_sub(1) {
                    tile.triangles.push([corners[0], corners[k], corners[k + 1]]);
                }
            }
            _ => {}
        }
    }
    tile
}

/// Adds a flat terrain to paint, its top at `height`, and gives back its parent.
pub fn add_flat(scene: &mut Scene, project: &Path, height: f32) -> Result<EntityId, String> {
    /// Tiles each way, quads across each, and studs across those.
    const TILES: i32 = 2;
    const QUADS: i32 = 16;
    const QUAD: f32 = 8.0;
    let grounds = ["Grass", "Rock", "Ground", "Sand"].map(|name| t::Ground::new(t::MATERIALS.iter().position(|m| *m == name).unwrap_or(2) as u8, None));
    let folder = (1..).map(|n| if n == 1 { "Terrain".to_string() } else { format!("Terrain {n}") }).find(|f| !project.join(f).exists()).unwrap();
    let (texture, normal_map) = t::write_atlases(project, &folder, &grounds.iter().collect::<Vec<_>>())?;
    let kinds: Vec<Kind> = grounds.iter().enumerate().map(|(i, g)| Kind { name: g.name.clone(), cell: i as u32, tile: g.tile, roughness: g.roughness, side: None }).collect();
    save_list(project, &texture, &kinds)?;
    let pick = |i: usize| &kinds[i];
    let layers = TerrainLayers {
        cells: [0, 1, 2, 3],
        grid: t::grid_size(kinds.len()) as u32,
        tiles: [0, 1, 2, 3].map(|i| pick(i).tile),
        roughness: [0, 1, 2, 3].map(|i| pick(i).roughness),
        sides: [None; 4],
        names: [0, 1, 2, 3].map(|i| pick(i).name.clone()),
    };
    //in a Roblox place it's one of the Workspace's things, like any other terrain
    let workspace = scene.entities.iter().find(|e| e.roblox.as_ref().is_some_and(|r| r.class == "Workspace")).map(|e| e.id);
    let roblox = |class: &str| workspace.map(|_| RobloxData { class: class.into(), anchored: true, can_collide: true, ..Default::default() });
    let mut tiles = Vec::new();
    for tz in 0..TILES {
        for tx in 0..TILES {
            let corner = Vec3::new(tx as f32 - TILES as f32 * 0.5, 0.0, tz as f32 - TILES as f32 * 0.5) * QUADS as f32 * QUAD;
            let mut tile = Tile { origin: glam::IVec3::ZERO, positions: Vec::new(), normals: Vec::new(), weights: Vec::new(), triangles: Vec::new(), layers: [0; 4] };
            for z in 0..=QUADS {
                for x in 0..=QUADS {
                    tile.positions.push(corner + Vec3::new(x as f32, 0.0, z as f32) * QUAD);
                    tile.normals.push(Vec3::Y);
                    tile.weights.push([1.0, 0.0, 0.0, 0.0]);
                }
            }
            for z in 0..QUADS {
                for x in 0..QUADS {
                    let a = (z * (QUADS + 1) + x) as u32;
                    let (b, c) = (a + 1, a + QUADS as u32 + 1);
                    tile.triangles.extend([[a, c, b], [b, c, c + 1]]);
                }
            }
            let path = format!("{folder}/Ground {}.obj", tiles.len() + 1);
            t::write_obj(&tile, &project.join(&path))?;
            tiles.push(path);
        }
    }
    let parent = scene.add(Entity { name: "Terrain".into(), parent: workspace, roblox: roblox("Terrain"), ..Default::default() });
    if let Some(e) = scene.get_mut(parent) {
        e.transform.position.y = height;
    }
    for (i, path) in tiles.into_iter().enumerate() {
        scene.add(Entity {
            name: format!("Ground {}", i + 1),
            parent: Some(parent),
            shape: Shape::Model(path),
            texture: Some(texture.clone()),
            material: Material { shading: Shading::Pbr, roughness: layers.roughness[0], normal_map: Some(normal_map.clone()), terrain: Some(layers.clone()), ..Default::default() },
            roblox: roblox("TerrainRegion"),
            ..Default::default()
        });
    }
    Ok(parent)
}

/// Terrain, or what holds its tiles: nothing in the view moves it.
pub fn is_ground(scene: &Scene, id: EntityId) -> bool {
    scene.get(id).is_some_and(is_terrain) || scene.entities.iter().any(|e| e.parent == Some(id) && is_terrain(e))
}

#[cfg(all(test, feature = "editor"))]
mod tests {
    use super::*;

    struct Project(std::path::PathBuf);
    impl Project {
        fn new(name: &str) -> Project {
            let dir = std::env::temp_dir().join(format!("mobius-paint-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Project(dir)
        }
    }
    impl Drop for Project {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn down(painter: &mut Painter, scene: &Scene, project: &Path, x: f32, z: f32) -> Hit {
        painter.hit(scene, project, Vec3::new(x, 100.0, z), Vec3::NEG_Y).unwrap_or_else(|| panic!("no ground at {x}, {z}"))
    }

    fn stroke(painter: &mut Painter, scene: &mut Scene, project: &Path, ground: &str, along: &[(f32, f32)]) {
        painter.ground = ground.into();
        let y = scene.entities.iter().find(|e| e.name == "Terrain").map_or(0.0, |e| e.transform.position.y);
        painter.begin(scene, project, Vec3::new(along[0].0, y, along[0].1));
        for &(x, z) in along {
            painter.drag(scene, project, Vec3::new(x, y, z));
        }
        painter.finish(scene, project, |_, _| Ok(()));
        assert!(painter.errors.is_empty(), "{:?}", painter.errors);
        assert!(!painter.stroking());
    }

    /// Every tile's rim lies on another tile's, vertex for vertex, or on the terrain's outside.
    fn no_cracks(scene: &Scene, project: &Path, outside: f32) {
        let mut rims: HashMap<[[i32; 3]; 2], i32> = HashMap::new();
        let mut area = 0.0;
        for e in scene.entities.iter().filter(|e| is_terrain(e)) {
            let Shape::Model(path) = &e.shape else { unreachable!() };
            let tile = read(&std::fs::read_to_string(project.join(path)).unwrap());
            let at = |i: u32| (tile.positions[i as usize] * 100.0).round().as_ivec3().to_array();
            let mut uses: HashMap<[[i32; 3]; 2], i32> = HashMap::new();
            for (a, b) in edges(&tile) {
                let mut key = [at(a), at(b)];
                key.sort();
                *uses.entry(key).or_default() += 1;
            }
            assert!(uses.values().all(|&n| n <= 2));
            for (edge, _) in uses.into_iter().filter(|(_, n)| *n == 1) {
                *rims.entry(edge).or_default() += 1;
            }
            for t in &tile.triangles {
                let [a, b, c] = t.map(|i| tile.positions[i as usize]);
                let n = (b - a).cross(c - a);
                assert!(n.y > 0.0, "a triangle faces down");
                area += n.length() * 0.5;
            }
        }
        let out = (outside * 100.0) as i32;
        for (edge, n) in rims {
            let edge_of_world = (0..3).step_by(2).any(|k| edge.iter().all(|p| p[k].abs() == out));
            assert!(n == 2 || edge_of_world, "a crack at {edge:?}");
        }
        let whole = (outside * 2.0).powi(2);
        assert!((area - whole).abs() < 1.0, "{area} of {whole}");
    }

    #[test]
    fn paints_where_the_brush_goes() {
        let project = Project::new("brush");
        let mut scene = Scene::default();
        add_flat(&mut scene, &project.0, 3.0).unwrap();
        let before = scene.clone();
        let mut p = Painter { size: 6.0, ..Default::default() };
        assert_eq!(p.grounds(&scene, &project.0).len(), 4);
        assert_eq!(down(&mut p, &scene, &project.0, 5.0, 5.0).ground, "Grass");
        assert!((down(&mut p, &scene, &project.0, 5.0, 5.0).at.y - 3.0).abs() < 1e-3);
        //across the corner where all four tiles meet, and again well inside one quad
        stroke(&mut p, &mut scene, &project.0, "Rock", &[(-20.0, -7.0), (0.0, 0.0), (20.0, 9.0)]);
        p.size = 1.5;
        stroke(&mut p, &mut scene, &project.0, "Sand", &[(68.0, 67.0)]);
        for (x, z, ground) in [(0.0, 0.0, "Rock"), (-20.0, -7.0, "Rock"), (10.0, 4.5, "Rock"), (10.0, 20.0, "Grass"), (-20.0, 9.0, "Grass"), (68.0, 67.0, "Sand"), (72.0, 67.0, "Grass")] {
            assert_eq!(down(&mut p, &scene, &project.0, x, z).ground, ground, "at {x}, {z}");
            //and the same read back from the files
            assert_eq!(down(&mut Painter::default(), &scene, &project.0, x, z).ground, ground, "saved, at {x}, {z}");
        }
        no_cracks(&scene, &project.0, 128.0);
        //the files from before are still there to go back to
        assert_eq!(down(&mut p, &before, &project.0, 0.0, 0.0).ground, "Grass");
    }

    #[test]
    fn painting_it_all_joins_it_up_again() {
        let project = Project::new("tidy");
        let mut scene = Scene::default();
        add_flat(&mut scene, &project.0, 0.0).unwrap();
        let mut p = Painter { size: 20.0, ..Default::default() };
        stroke(&mut p, &mut scene, &project.0, "Sand", &[(-40.0, 0.0), (40.0, 10.0)]);
        p.size = 100.0;
        p.softness = 0.0;
        let all: Vec<(f32, f32)> = (-1..=1).flat_map(|z| [(-128.0, z as f32 * 90.0), (128.0, z as f32 * 90.0)]).collect();
        stroke(&mut p, &mut scene, &project.0, "Rock", &all);
        no_cracks(&scene, &project.0, 128.0);
        let triangles: usize = scene.entities.iter().filter(|e| is_terrain(e)).map(|e| {
            let Shape::Model(path) = &e.shape else { unreachable!() };
            read(&std::fs::read_to_string(project.0.join(path)).unwrap()).triangles.len()
        }).sum();
        assert!(triangles < 2500, "{triangles}");
    }

    #[test]
    fn half_strength_doesnt_build_up_in_a_stroke() {
        let project = Project::new("strength");
        let mut scene = Scene::default();
        add_flat(&mut scene, &project.0, 0.0).unwrap();
        let mut p = Painter { size: 10.0, strength: 0.4, ..Default::default() };
        let there = [(30.0, 30.0); 20];
        stroke(&mut p, &mut scene, &project.0, "Sand", &there);
        assert_eq!(down(&mut p, &scene, &project.0, 30.0, 30.0).ground, "Grass");
        stroke(&mut p, &mut scene, &project.0, "Sand", &there);
        assert_eq!(down(&mut p, &scene, &project.0, 30.0, 30.0).ground, "Sand");
    }

    #[test]
    fn a_fifth_ground_cuts_up_the_tile() {
        let project = Project::new("fifth");
        let mut scene = Scene::default();
        add_flat(&mut scene, &project.0, 0.0).unwrap();
        let mut p = Painter { size: 12.0, ..Default::default() };
        stroke(&mut p, &mut scene, &project.0, "Rock", &[(20.0, 20.0)]);
        stroke(&mut p, &mut scene, &project.0, "Sand", &[(110.0, 20.0)]);
        stroke(&mut p, &mut scene, &project.0, "Ground", &[(20.0, 110.0)]);
        let snow = t::MATERIALS.iter().position(|m| *m == "Snow").unwrap() as u8;
        let grid = |s: &Scene| s.entities.iter().find_map(|e| e.material.terrain.as_ref()).unwrap().grid;
        assert_eq!(grid(&scene), 2);
        p.add_ground(&mut scene, &project.0, snow).unwrap();
        assert_eq!((grid(&scene), p.grounds(&scene, &project.0).len()), (3, 5));
        assert_eq!(p.ground, "Snow");
        stroke(&mut p, &mut scene, &project.0, "Snow", &[(110.0, 110.0), (70.0, 70.0)]);
        assert!(scene.entities.iter().filter(|e| is_terrain(e)).count() > 4);
        //nothing painted before was lost
        for (x, z, ground) in [(20.0, 20.0, "Rock"), (110.0, 20.0, "Sand"), (20.0, 110.0, "Ground"), (110.0, 110.0, "Snow"), (90.0, 90.0, "Snow"), (-50.0, -50.0, "Grass")] {
            assert_eq!(down(&mut p, &scene, &project.0, x, z).ground, ground, "at {x}, {z}");
        }
        no_cracks(&scene, &project.0, 128.0);
        //and the old grounds kept their pictures in the bigger atlas
        let (texture, _, _) = atlases(&scene).remove(0);
        let read = |path: &str| crate::roblox_materials::decode_rgba(&std::fs::read(project.0.join(path)).unwrap()).unwrap();
        let ((w2, h2, old), (w3, h3, new)) = (read("Terrain/Ground.png"), read(&texture));
        assert_eq!((w2, h2, w3, h3), (1280, 1280, 1920, 1920));
        let at = |pixels: &[u8], size: u32, x: u32, up: u32| pixels[(((size - 1 - up) * size + x) * 4) as usize..][..4].to_vec();
        for cell in 0..4 {
            let place = |grid: u32| (cell % grid * 640 + 100 + cell * 90, cell / grid * 640 + 50 + cell * 70);
            let ((x2, up2), (x3, up3)) = (place(2), place(3));
            assert_eq!(at(&old, w2, x2, up2), at(&new, w3, x3, up3), "cell {cell}");
        }
    }

    #[test]
    fn names_and_sweeps_its_files() {
        let project = Project::new("sweep");
        std::fs::create_dir_all(project.0.join("Terrain")).unwrap();
        let a = new_version(&project.0, "Terrain/Ground 3.obj");
        let b = new_version(&project.0, &a);
        assert!(a.starts_with("Terrain/Ground 3.painted") && b.starts_with("Terrain/Ground 3.painted") && a != b, "{a} {b}");
        assert_eq!(version_of("Ground 3.obj"), None);
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3 * 24 * 60 * 60);
        let files: Vec<String> = [a.as_str(), b.as_str(), "Terrain/Ground 3.obj", "main.wscene"].map(String::from).to_vec();
        for f in &files {
            std::fs::write(project.0.join(f), if f.ends_with("wscene") { format!("{{\"shape\":\"{b}\"}}") } else { String::new() }).unwrap();
            std::fs::File::options().write(true).open(project.0.join(f)).unwrap().set_modified(old).unwrap();
        }
        sweep(&project.0, &files);
        assert_eq!(files.iter().map(|f| project.0.join(f).exists()).collect::<Vec<_>>(), [false, true, true, true]);
    }
}
