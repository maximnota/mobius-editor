//! What's solid in a scene and standing still, and from that how much sky each place sees: a
//! coarse grid round the camera that the engine lights by, so the sky's light stays out of
//! buildings (Roblox's voxel skylight). Worked out on another thread, again whenever something
//! that stands still has changed or the camera has gone far.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use glam::{IVec3, Mat4, Vec3};
use mobius_game_engine as w;

use crate::scene::{EntityId, Scene, Shape};

/// Studs across a cell, and how many cells each way.
const CELL: f32 = 4.0;
const SIZE: IVec3 = IVec3::new(160, 64, 160);
/// How finely a cell's cover is known: this many squares each way.
const FINE: i32 = 4;
/// How far the camera goes before the grid is made again round it.
const ROAM: f32 = 90.0;
/// Seconds between looks at what's changed.
const EVERY: f32 = 1.5;

/// Something solid: its mesh and where it is.
#[derive(Clone, PartialEq)]
pub struct Solid {
    pub shape: Shape,
    pub world: Mat4,
    pub terrain: bool,
}

type Triangles = Arc<Vec<[Vec3; 3]>>;
/// Meshes read before, by their file.
pub type Meshes = Arc<Mutex<HashMap<String, Triangles>>>;

#[derive(Default)]
pub struct Solids {
    /// What stands still, and a number that goes up when that changes.
    pub still: Arc<Vec<Solid>>,
    pub version: u64,
    pub meshes: Meshes,
    looked: Option<(Instant, u64)>,
    /// Where everything was at the last look: what has moved since isn't standing still.
    places: HashMap<EntityId, Mat4>,
    unsettled: bool,
    /// The grid being made, and the one the engine has: for which version, and round where.
    working: Option<Receiver<Grid>>,
    made: Option<(u64, Vec3)>,
}

struct Grid {
    origin: Vec3,
    data: Vec<u8>,
}

impl Solids {
    pub fn update(&mut self, engine: &mut w::Engine, project: &Path, scene: &Scene) {
        let sky_light = scene.settings.indoor_ambient.is_some();
        if !sky_light && self.made.take().is_some() {
            self.working = None;
            let _ = engine.set_sky_light(None);
        }
        if sky_light || scene.settings.grass > 0.0 {
            self.look(scene);
        }
        if let Some(grid) = self.working.as_ref().and_then(|w| w.try_recv().ok()) {
            self.working = None;
            let _ = engine.set_sky_light(Some(w::SkyLight { origin: grid.origin, cell: CELL, size: SIZE.to_array(), data: &grid.data }));
        }
        let eye = engine.camera.position;
        let stale = self.made.is_none_or(|(version, at)| version != self.version || at.distance(eye) > ROAM);
        if sky_light && self.working.is_none() && stale {
            self.made = Some((self.version, eye));
            let (solids, meshes, project) = (self.still.clone(), self.meshes.clone(), project.to_path_buf());
            let (send, receive) = channel();
            self.working = Some(receive);
            std::thread::spawn(move || {
                let _ = send.send(grid(&project, &solids, &meshes, eye));
            });
        }
    }

    /// Whether a grid is still being made (for tests that wait for the picture to be whole).
    #[cfg(test)]
    pub fn working(&self) -> bool {
        self.working.is_some()
    }

    fn look(&mut self, scene: &Scene) {
        let due = match self.looked {
            None => true,
            Some((when, revision)) => when.elapsed().as_secs_f32() > EVERY && (revision != scene.revision.0 || self.unsettled),
        };
        if !due {
            return;
        }
        let first = self.looked.is_none();
        self.looked = Some((Instant::now(), scene.revision.0));
        let wanted = |e: &crate::scene::Entity| {
            e.shape != Shape::None && e.cast_shadows && e.color.w >= 1.0
                && e.roblox.as_ref().is_none_or(|r| !matches!(r.class.as_str(), "Decal" | "Texture"))
        };
        let resolved = scene.resolve_where(wanted);
        let mut places = HashMap::new();
        let mut still = Vec::new();
        self.unsettled = false;
        for (i, e) in scene.entities.iter().enumerate() {
            if !resolved.active[i] || !wanted(e) {
                continue;
            }
            let world = e.drawn(resolved.world[i]);
            places.insert(e.id, world);
            if first || self.places.get(&e.id) == Some(&world) {
                still.push(Solid { shape: e.shape.clone(), world, terrain: e.material.terrain.is_some() });
            } else {
                self.unsettled = true;
            }
        }
        self.places = places;
        if still != *self.still {
            self.still = Arc::new(still);
            self.version += 1;
        }
    }
}

/// A solid's triangles, before it's placed.
pub fn triangles(project: &PathBuf, shape: &Shape, meshes: &Meshes) -> Triangles {
    let name = match shape {
        Shape::None => return Triangles::default(),
        Shape::Primitive(name) | Shape::Model(name) => name,
    };
    if let Some(known) = meshes.lock().ok().and_then(|m| m.get(name).cloned()) {
        return known;
    }
    let made = Arc::new(match shape {
        Shape::Model(path) => {
            let (points, triangles) = crate::terrain::read_obj(&std::fs::read_to_string(project.join(path)).unwrap_or_default());
            triangles.iter().map(|t| t.map(|i| points[i as usize])).collect()
        }
        _ => primitive(name),
    });
    if let Ok(mut meshes) = meshes.lock() {
        meshes.insert(name.clone(), made.clone());
    }
    made
}

/// The built-in shapes, near enough for light (a ball is a slightly small box).
fn primitive(name: &str) -> Vec<[Vec3; 3]> {
    let name = name.to_lowercase();
    let square = |corners: [Vec3; 4]| [[corners[0], corners[1], corners[2]], [corners[0], corners[2], corners[3]]];
    let v = |x: f32, y: f32, z: f32| Vec3::new(x, y, z);
    let h = 0.5;
    match name.as_str() {
        "plane" => square([v(-h, 0.0, -h), v(h, 0.0, -h), v(h, 0.0, h), v(-h, 0.0, h)]).to_vec(),
        "quad" | "circle" | "triangle" | "mobius" => Vec::new(),
        "wedge" => [
            square([v(-h, -h, -h), v(h, -h, -h), v(h, -h, h), v(-h, -h, h)]),
            square([v(-h, -h, -h), v(h, -h, -h), v(h, h, h), v(-h, h, h)]),
            square([v(-h, -h, h), v(h, -h, h), v(h, h, h), v(-h, h, h)]),
        ].concat(),
        _ => {
            let size = if name == "sphere" { 0.8 } else { 1.0 };
            crate::shapes::cube().into_iter().map(|t| t.map(|p| p * size)).collect()
        }
    }
}

fn index(p: IVec3) -> usize {
    (p.x + SIZE.x * (p.y + SIZE.y * p.z)) as usize
}

/// How much sky is seen from each cell's middle.
fn grid(project: &PathBuf, solids: &[Solid], meshes: &Meshes, eye: Vec3) -> Grid {
    //(on round numbers, so it falls on the same places each time)
    let corner = ((eye / CELL).round().as_ivec3() - SIZE / 2) / 4 * 4;
    let origin = corner.as_vec3() * CELL;
    let cells = index(SIZE - IVec3::ONE) + 1;
    //what's between each cell's middle and the next one's along x, y and z: a bit for each small
    //square of the way between them that's blocked
    let mut walls = [vec![0u16; cells], vec![0u16; cells], vec![0u16; cells]];
    let far = origin + SIZE.as_vec3() * CELL;
    for solid in solids {
        for t in triangles(project, &solid.shape, meshes).iter() {
            let t = t.map(|p| solid.world.transform_point3(p));
            let (low, high) = (t[0].min(t[1]).min(t[2]), t[0].max(t[1]).max(t[2]));
            if low.cmpge(far).any() || high.cmple(origin).any() {
                continue;
            }
            for (axis, walls) in walls.iter_mut().enumerate() {
                cut(t.map(|p| (p - origin) / CELL), axis, walls);
            }
        }
    }
    let open = walls.map(|w| w.iter().map(|bits| 1.0 - bits.count_ones() as f32 / (FINE * FINE) as f32).collect::<Vec<f32>>());

    //light comes down from all over the sky, each way in turn passing from cell to cell
    let mut ways = vec![Vec3::Y];
    for (rings, up) in [(8, 0.35f32), (8, 0.7)] {
        for i in 0..rings {
            let turn = (i as f32 + up) / rings as f32 * std::f32::consts::TAU;
            let flat = (1.0 - up * up).sqrt();
            ways.push(Vec3::new(turn.cos() * flat, up, turn.sin() * flat));
        }
    }
    let mut seen = vec![0.0f32; cells];
    let mut light = vec![0.0f32; cells];
    for way in &ways {
        let share = way.abs() / way.abs().element_sum();
        let order = |n: i32, up: bool| -> Vec<i32> { if up { (0..n).rev().collect() } else { (0..n).collect() } };
        let (xs, ys, zs) = (order(SIZE.x, way.x >= 0.0), order(SIZE.y, true), order(SIZE.z, way.z >= 0.0));
        let strides = [1usize, SIZE.x as usize, (SIZE.x * SIZE.y) as usize];
        for &z in &zs {
            for &y in &ys {
                for &x in &xs {
                    let here = IVec3::new(x, y, z);
                    let i = index(here);
                    let mut sum = 0.0;
                    for a in 0..3 {
                        let up = way[a] >= 0.0;
                        let edge = if up { here[a] == SIZE[a] - 1 } else { here[a] == 0 };
                        sum += share[a] * if edge {
                            1.0
                        } else if up {
                            light[i + strides[a]] * open[a][i]
                        } else {
                            light[i - strides[a]] * open[a][i - strides[a]]
                        };
                    }
                    light[i] = sum;
                    seen[i] += sum;
                }
            }
        }
    }
    let full = 255.0 / ways.len() as f32;
    let data = seen.iter().flat_map(|s| [(s * full).round().min(255.0) as u8, 255]).collect();
    Grid { origin, data }
}

/// Marks where a triangle (in cells) crosses the lines between cells' middles along an axis.
fn cut(t: [Vec3; 3], axis: usize, walls: &mut [u16]) {
    let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
    let (a, b, c) = (t[0], t[1], t[2]);
    let area = (b[u] - a[u]) * (c[v] - a[v]) - (b[v] - a[v]) * (c[u] - a[u]);
    if area.abs() < 1e-7 {
        return;
    }
    let fine = FINE as f32;
    let range = |k: usize| {
        let (low, high) = (a[k].min(b[k]).min(c[k]), a[k].max(b[k]).max(c[k]));
        ((low * fine - 0.5).ceil().max(0.0) as i32, (high * fine - 0.5).floor().min((SIZE[k] * FINE - 1) as f32) as i32)
    };
    let ((u0, u1), (v0, v1)) = (range(u), range(v));
    for j in v0..=v1 {
        let q = (j as f32 + 0.5) / fine;
        for i in u0..=u1 {
            let p = (i as f32 + 0.5) / fine;
            let s = ((p - a[u]) * (c[v] - a[v]) - (q - a[v]) * (c[u] - a[u])) / area;
            let r = ((b[u] - a[u]) * (q - a[v]) - (b[v] - a[v]) * (p - a[u])) / area;
            if s < 0.0 || r < 0.0 || s + r > 1.0 {
                continue;
            }
            let depth = (a[axis] + (b[axis] - a[axis]) * s + (c[axis] - a[axis]) * r - 0.5).floor() as i32;
            if depth < 0 || depth >= SIZE[axis] - 1 {
                continue;
            }
            let mut cell = IVec3::ZERO;
            cell[axis] = depth;
            cell[u] = i / FINE;
            cell[v] = j / FINE;
            walls[index(cell)] |= 1 << ((i % FINE) + (j % FINE) * FINE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sky_stays_out_of_buildings() {
        let slab = |at: [f32; 3], size: [f32; 3]| Solid {
            shape: Shape::Primitive("cube".into()),
            world: Mat4::from_scale_rotation_translation(size.into(), glam::Quat::IDENTITY, at.into()),
            terrain: false,
        };
        //a closed room 40 across on a floor, its walls half a stud thick
        let mut room = vec![
            slab([0.0, -1.0, 0.0], [400.0, 2.0, 400.0]),
            slab([0.0, 20.0, 0.0], [40.0, 0.5, 40.0]),
            slab([0.0, 10.0, 20.0], [40.0, 20.5, 0.5]),
            slab([0.0, 10.0, -20.0], [40.0, 20.5, 0.5]),
            slab([20.0, 10.0, 0.0], [0.5, 20.5, 40.5]),
            slab([-20.0, 10.0, 0.0], [0.5, 20.5, 40.5]),
        ];
        let sees = |solids: &[Solid], p: Vec3| {
            let g = grid(&PathBuf::new(), solids, &Meshes::default(), Vec3::new(3.0, 8.0, -5.0));
            let cell = ((p - g.origin) / CELL).floor().as_ivec3();
            g.data[index(cell) * 2] as f32 / 255.0
        };
        assert!(sees(&room, Vec3::new(0.0, 10.0, 0.0)) < 0.01);
        assert!(sees(&room, Vec3::new(100.0, 6.0, 0.0)) > 0.95);
        assert!(sees(&room, Vec3::new(24.0, 6.0, 0.0)) > 0.4, "beside a wall");
        room.pop(); //an open side
        let door = sees(&room, Vec3::new(-16.0, 10.0, 0.0));
        let back = sees(&room, Vec3::new(16.0, 10.0, 0.0));
        assert!(door > 0.15 && back < door * 0.6, "{door} {back}");
    }
}
