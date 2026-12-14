//! How far the camera is from the nearest surface, so that the near side of what it sees can be
//! as far out as that allows: how well the depth buffer tells far away surfaces apart is in
//! proportion to it (see `sync::Sync::clear_near`).
//!
//! The scene's triangles are sorted into a grid, on another thread. Things that have moved since
//! are looked at one by one, by their boxes.
use std::collections::HashMap;
use std::path::Path;
use std::sync::mpsc::{channel, Receiver};

use glam::{IVec3, Vec3};
use mobius_game_engine::MeshSource;

use crate::scene::{Scene, Shape};
use crate::solids::{Meshes, Solid};

/// Studs across a cell.
const CELL: f32 = 4.0;
/// How far out surfaces are looked for.
pub const REACH: f32 = 24.0;
/// How far apart the points tried on a triangle are, to find which cells it's in. (It may clip the
/// corner of another, so cells are looked in to this much further than need be.)
const STEP: f32 = 2.0;
/// Triangles larger than this aren't sorted into cells, as they'd be in so many.
const HUGE: f32 = 300.0;
/// With more moved things than this, the grid is made again.
const LOOSE: usize = 150;

type Triangle = [Vec3; 3];

#[derive(Default)]
struct Surfaces {
    triangles: Vec<Triangle>,
    cells: HashMap<IVec3, Vec<u32>>,
    huge: Vec<Triangle>,
}

impl Surfaces {
    fn add(&mut self, [a, b, c]: Triangle) {
        if !(a + b + c).is_finite() {
            return;
        }
        let longest = a.distance(b).max(b.distance(c)).max(c.distance(a));
        if longest > HUGE {
            self.huge.push([a, b, c]);
            return;
        }
        let index = self.triangles.len() as u32;
        self.triangles.push([a, b, c]);
        let rows = (longest / STEP).ceil().max(1.0);
        for i in 0..=rows as u32 {
            //(from the side a-c over towards b)
            let u = i as f32 / rows;
            let (from, to) = (a.lerp(b, u), c.lerp(b, u));
            let columns = (from.distance(to) / STEP).ceil().max(1.0);
            for j in 0..=columns as u32 {
                let cell = (from.lerp(to, j as f32 / columns) / CELL).floor().as_ivec3();
                let inside = self.cells.entry(cell).or_default();
                if inside.last() != Some(&index) {
                    inside.push(index);
                }
            }
        }
    }

    /// How far the nearest surface is (`REACH` if there's none within it).
    fn distance(&self, eye: Vec3) -> f32 {
        let mut nearest = self.huge.iter().map(|t| to_triangle(eye, t)).fold(REACH, f32::min);
        let here = (eye / CELL).floor().as_ivec3();
        //outwards, a shell of cells at a time
        for ring in 0..=(REACH / CELL).ceil() as i32 + 1 {
            if (ring - 1) as f32 * CELL > nearest + STEP {
                break;
            }
            for z in -ring..=ring {
                for y in -ring..=ring {
                    let side = z.abs() == ring || y.abs() == ring;
                    for x in (-ring..=ring).step_by(if side || ring == 0 { 1 } else { ring as usize * 2 }) {
                        let cell = here + IVec3::new(x, y, z);
                        let corner = cell.as_vec3() * CELL;
                        if eye.distance(eye.clamp(corner, corner + CELL)) > nearest + STEP {
                            continue;
                        }
                        for &t in self.cells.get(&cell).into_iter().flatten() {
                            nearest = nearest.min(to_triangle(eye, &self.triangles[t as usize]));
                        }
                    }
                }
            }
        }
        nearest
    }
}

/// How far a point is from a triangle.
fn to_triangle(p: Vec3, &[a, b, c]: &Triangle) -> f32 {
    let normal = (b - a).cross(c - a);
    let over = |from: Vec3, to: Vec3| (to - from).cross(p - from).dot(normal) >= 0.0;
    if normal.length_squared() > 1e-12 && over(a, b) && over(b, c) && over(c, a) {
        return (p - a).dot(normal.normalize()).abs();
    }
    let side = |from: Vec3, to: Vec3| {
        let along = to - from;
        let t = ((p - from).dot(along) / along.length_squared().max(1e-12)).clamp(0.0, 1.0);
        p.distance(from + along * t)
    };
    side(a, b).min(side(b, c)).min(side(c, a))
}

#[derive(Default)]
pub struct Clearance {
    surfaces: Option<Surfaces>,
    /// The copy of the scene (`Sync::full_updates`) the grid is of: what moved later isn't in it.
    pub pass: u64,
    working: Option<(u64, Receiver<Surfaces>)>,
}

impl Clearance {
    /// How far the nearest surface is, of those in the grid; None while there's no grid.
    /// `pass`: the last copy of the scene; `loose`: how many things aren't in the grid.
    pub fn distance(&mut self, project: &Path, scene: &Scene, meshes: &Meshes, eye: Vec3, pass: u64, loose: usize) -> Option<f32> {
        if let Some(surfaces) = self.working.as_ref().and_then(|(_, w)| w.try_recv().ok()) {
            self.pass = self.working.take().map_or(0, |w| w.0);
            self.surfaces = Some(surfaces);
        }
        if self.working.is_none() && (self.surfaces.is_none() || loose > LOOSE) {
            let resolved = scene.resolve_where(|e| e.shape != Shape::None);
            let things: Vec<Solid> = scene.entities.iter().enumerate()
                .filter(|(i, e)| resolved.active[*i] && e.shape != Shape::None && e.color.w > 0.0)
                .map(|(i, e)| Solid { shape: e.shape.clone(), world: e.drawn(resolved.world[i]), terrain: false })
                .collect();
            let (project, meshes) = (project.to_path_buf(), meshes.clone());
            let (send, receive) = channel();
            self.working = Some((pass, receive));
            std::thread::spawn(move || {
                let mut surfaces = Surfaces::default();
                let mut primitives: HashMap<String, Vec<Triangle>> = HashMap::new();
                for thing in &things {
                    let place = |t: &Triangle| t.map(|p| thing.world.transform_point3(p));
                    match &thing.shape {
                        Shape::Primitive(name) => primitives.entry(name.clone()).or_insert_with(|| primitive(name))
                            .iter().for_each(|t| surfaces.add(place(t))),
                        shape => crate::solids::triangles(&project, shape, &meshes).iter().for_each(|t| surfaces.add(place(t))),
                    }
                }
                let _ = send.send(surfaces);
            });
        }
        Some(self.surfaces.as_ref()?.distance(eye))
    }

    /// Whether a grid is being made (for tests that wait for it).
    #[cfg(test)]
    pub fn working(&self) -> bool {
        self.working.is_some()
    }
}

/// A built-in shape's triangles, as they're drawn.
fn primitive(name: &str) -> Vec<Triangle> {
    let (vertices, indices) = match crate::shapes::mesh(name) {
        Some(MeshSource::Primitive(p)) => p.geometry(),
        Some(MeshSource::Custom(vertices, indices)) => (vertices, indices),
        _ => return crate::shapes::cube(),
    };
    indices.chunks_exact(3).map(|t| [t[0], t[1], t[2]].map(|i| Vec3::from(vertices[i as usize].position))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_nearest_surface() {
        //a scattering of triangles of all sizes, against looking at every one
        let mut seed = 1u32;
        let mut random = |size: f32| {
            let mut next = || {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5
            };
            Vec3::new(next(), next(), next()) * size
        };
        let all: Vec<Triangle> = (0..400).map(|i| {
            let at = random(150.0);
            let size = [1.0, 10.0, 60.0, 600.0][if i % 50 == 0 { 3 } else { i % 3 }];
            [at, at + random(size), at + random(size)]
        }).collect();
        let mut surfaces = Surfaces::default();
        all.iter().for_each(|&t| surfaces.add(t));
        assert!(!surfaces.huge.is_empty() && !surfaces.triangles.is_empty());
        for _ in 0..500 {
            let eye = random(200.0);
            let really = all.iter().map(|t| to_triangle(eye, t)).fold(REACH, f32::min);
            assert!((surfaces.distance(eye) - really).abs() < 1e-3, "{} of {really}", surfaces.distance(eye));
        }
        assert_eq!(Surfaces::default().distance(Vec3::ZERO), REACH);

        let [a, b, c] = [Vec3::ZERO, Vec3::X * 4.0, Vec3::Z * 4.0];
        for (p, far) in [(Vec3::new(1.0, 3.0, 1.0), 3.0), (Vec3::new(-2.0, 0.0, 1.0), 2.0), (Vec3::new(7.0, 4.0, 0.0), 5.0)] {
            assert!((to_triangle(p, &[a, b, c]) - far).abs() < 1e-4);
            assert!((to_triangle(p, &[a, c, b]) - far).abs() < 1e-4);
        }
    }
}
