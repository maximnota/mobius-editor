//! A place's terrain while it runs: its voxels, so there's water to swim and float in and scripts
//! can read, fill and dig the ground (Terrain:FillBall, WriteVoxels...). What they change is
//! meshed again a tile at a time on another thread. Every machine makes the tiles for itself,
//! from the same changes in the same order: their entities aren't sent.
use std::collections::{BTreeSet, HashMap};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

use glam::{IVec2, IVec3, Mat4, Vec3, Vec4};
use serde::{Deserialize, Serialize};

use crate::roblox_terrain::{self as t, Grid, Voxel, VOXEL};
use crate::scene::{Entity, EntityId, Material, RobloxData, Scene, Shading, Shape, TerrainLayers};

/// Where a place's terrain is kept, and what it's drawn with.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    /// Its voxels (Terrain.SmoothGrid), in the project.
    pub voxels: Option<String>,
    /// The atlases of its grounds' colours and bumps, and how to lay each ground of them.
    pub texture: String,
    pub normal_map: String,
    pub grounds: Vec<TerrainLayers>,
    pub water_color: Vec3,
    /// How see-through the water is.
    pub water_clear: f32,
}

impl Default for Saved {
    fn default() -> Self {
        Self { voxels: None, texture: String::new(), normal_map: String::new(), grounds: Vec::new(), water_color: Vec3::new(12.0, 84.0, 92.0) / 255.0, water_clear: 0.3 }
    }
}

/// Something scripts did to the terrain. (Sent to every machine, as text.)
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Change {
    Fill { shape: Solid, at: Mat4, size: Vec3, material: u8 },
    /// Whole voxels from `min`, x fastest, then y, then z: material, how full, and how many so.
    Write { min: IVec3, size: IVec3, voxels: Vec<(u8, u8, u32)> },
    Replace { min: IVec3, size: IVec3, from: u8, to: u8 },
    Clear,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub enum Solid {
    Block,
    Ball,
    Cylinder,
    Wedge,
}

pub struct Voxels {
    pub grid: Arc<Grid>,
    pub saved: Saved,
    /// Tiles changed since they were last meshed, and those being meshed now.
    dirty: BTreeSet<(i32, i32)>,
    working: Option<Receiver<Vec<(IVec2, Vec<t::Tile>, Option<t::Tile>)>>>,
    /// The entities of tiles made while playing (those of the place itself are found by name).
    made: HashMap<IVec2, Vec<EntityId>>,
    /// The cubes of voxels (`PIECE` across) changed since the place was loaded.
    pieces: BTreeSet<[i32; 3]>,
    /// Which of this program's worlds it's of (a server and its player are two).
    number: u32,
}

/// Those who join late are sent what changed in cubes this many voxels across.
const PIECE: i32 = 32;

/// Each voxel of a box, x fastest, then y, then z.
pub fn each(min: IVec3, size: IVec3) -> impl Iterator<Item = IVec3> {
    (0..size.z).flat_map(move |z| (0..size.y).flat_map(move |y| (0..size.x).map(move |x| min + IVec3::new(x, y, z))))
}

/// What the names of meshes made while playing start with.
pub const MADE: &str = "made:";
const TILE: &str = "made:terrain";

fn mesh(tile: &t::Tile) -> crate::terrain::Mesh {
    crate::terrain::Mesh {
        positions: tile.positions.clone(),
        normals: tile.normals.clone(),
        weights: tile.weights.clone(),
        triangles: tile.triangles.clone(),
        ..Default::default()
    }
}

/// Whether an entity is a tile made while playing: each machine's own.
pub fn is_made(e: &Entity) -> bool {
    matches!(&e.shape, Shape::Model(path) if path.starts_with(TILE))
}

pub fn material(name: &str) -> u8 {
    t::MATERIALS.iter().position(|m| *m == name).unwrap_or(0) as u8
}

impl Solid {
    /// How much of a voxel whose middle is here (in the shape's own space, in studs) is in it.
    fn holds(self, p: Vec3, size: Vec3) -> f32 {
        let half = size / 2.0;
        let edge = |inside: f32| (inside / VOXEL + 0.5).clamp(0.0, 1.0);
        match self {
            Solid::Ball => edge(half.x - p.length()),
            Solid::Block => (half - p.abs()).to_array().map(edge).iter().product(),
            Solid::Cylinder => edge(half.y - p.y.abs()) * edge(half.x - p.with_y(0.0).length()),
            //a ramp, highest at the back
            Solid::Wedge => {
                let slope = (p.z / size.z.max(0.01) * size.y - p.y) / (1.0 + (size.y / size.z.max(0.01)).powi(2)).sqrt();
                edge(slope) * edge(half.x - p.x.abs()) * edge(half.y - p.y.abs()) * edge(half.z - p.z.abs())
            }
        }
    }
}

impl Change {
    /// Makes the change; which voxels it may have touched.
    fn make(&self, grid: &mut Grid) -> Option<(IVec3, IVec3)> {
        match self {
            Change::Fill { shape, at, size, material } => {
                let reach = (at.x_axis.truncate().abs() * size.x + at.y_axis.truncate().abs() * size.y + at.z_axis.truncate().abs() * size.z) / 2.0;
                let reach = if matches!(shape, Solid::Ball) { Vec3::splat(size.x / 2.0) } else { reach };
                let middle = at.w_axis.truncate();
                let cell = |p: Vec3| (p / VOXEL).floor().as_ivec3();
                let (min, max) = (cell(middle - reach) - 1, cell(middle + reach) + 2);
                //(a slip of a script shouldn't fill the world)
                if (max - min).as_i64vec3().element_product() > 8_000_000 {
                    return None;
                }
                let into = at.inverse();
                for p in each(min, max - min) {
                    let full = (shape.holds(into.transform_point3((p.as_vec3() + 0.5) * VOXEL), *size) * 255.0).round() as u8;
                    let now = grid.get(p);
                    let next = if full == 0 {
                        continue;
                    } else if *material == 0 {
                        let left = now.occupancy.min(255 - full);
                        Voxel { material: if left == 0 { 0 } else { now.material }, occupancy: left }
                    } else if full >= now.occupancy || now.material <= 1 || full > 127 {
                        Voxel { material: *material, occupancy: full.max(if now.material > 1 { now.occupancy } else { 0 }) }
                    } else {
                        continue;
                    };
                    grid.set(p, next);
                }
                Some((min, max))
            }
            Change::Write { min, size, voxels } => {
                let voxels = voxels.iter().flat_map(|&(material, occupancy, n)| std::iter::repeat_n((material & 63, occupancy), n as usize));
                for (p, (material, occupancy)) in each(*min, *size).zip(voxels) {
                    grid.set(p, if occupancy == 0 || material == 0 { Voxel::default() } else { Voxel { material, occupancy } });
                }
                Some((*min, *min + *size))
            }
            Change::Replace { min, size, from, to } => {
                for p in each(*min, *size) {
                    let v = grid.get(p);
                    if v.material == *from {
                        grid.set(p, Voxel { material: *to, occupancy: if *to == 0 { 0 } else { v.occupancy } });
                    }
                }
                Some((*min, *min + *size))
            }
            Change::Clear => {
                let all = grid.bounds();
                grid.clear();
                all
            }
        }
    }
}

impl Voxels {
    /// The scene's terrain, or an empty one.
    pub fn of(scene: &Scene, project: &std::path::Path) -> Self {
        let saved = scene.settings.voxels.clone().unwrap_or_default();
        let grid = saved.voxels.as_ref().and_then(|file| t::decode(&std::fs::read(project.join(file)).ok()?).ok()).unwrap_or_else(Grid::empty);
        static NUMBER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let number = NUMBER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Self { grid: Arc::new(grid), saved, dirty: BTreeSet::new(), working: None, made: HashMap::new(), pieces: BTreeSet::new(), number }
    }

    /// The voxels of a box, as a change that makes them so.
    pub fn read(&self, min: IVec3, size: IVec3) -> Change {
        let mut voxels: Vec<(u8, u8, u32)> = Vec::new();
        for p in each(min, size) {
            let v = self.grid.get(p);
            match voxels.last_mut() {
                Some(last) if (last.0, last.1) == (v.material, v.occupancy) => last.2 += 1,
                _ => voxels.push((v.material, v.occupancy, 1)),
            }
        }
        Change::Write { min, size, voxels }
    }

    /// What someone joining now needs, to have the same terrain.
    pub fn news(&self) -> Vec<Change> {
        self.pieces.iter().map(|&p| self.read(IVec3::from_array(p) * PIECE, IVec3::splat(PIECE))).collect()
    }

    pub fn change(&mut self, change: &Change) {
        let before = self.grid.bounds();
        let Some((min, max)) = change.make(Arc::make_mut(&mut self.grid)) else { return };
        for p in each(min.div_euclid(IVec3::splat(PIECE)), (max - 1).div_euclid(IVec3::splat(PIECE)) - min.div_euclid(IVec3::splat(PIECE)) + 1) {
            self.pieces.insert(p.to_array());
        }
        let tile = |v: i32| v.div_euclid(t::TILE);
        //(a vertex reads voxels four away)
        for x in tile(min.x - 4)..=tile(max.x + 4) {
            for z in tile(min.z - 4)..=tile(max.z + 4) {
                self.dirty.insert((x, z));
            }
        }
        //the tiles along the edge of it all close its outer side: another edge, other tiles
        let edge = |b: Option<(IVec3, IVec3)>| b.map(|(lo, _)| (tile(lo.x), tile(lo.z)));
        if edge(before) != edge(self.grid.bounds()) {
            for (lo, hi) in [before, self.grid.bounds()].into_iter().flatten() {
                for x in tile(lo.x)..=tile(hi.x - 1) {
                    for z in tile(lo.z)..=tile(hi.z - 1) {
                        self.dirty.insert((x, z));
                    }
                }
            }
        }
    }

    /// What the ground is made of right about here: the fullest voxel near.
    pub fn ground_at(&self, at: Vec3) -> &'static str {
        let p = (at / VOXEL - 0.5).floor().as_ivec3();
        let nearest = each(p - IVec3::Y, IVec3::new(2, 3, 2)).map(|p| (self.grid.get(p), ((p.as_vec3() + 0.5) * VOXEL).distance(at))).filter(|(v, _)| v.material > t::WATER);
        nearest.min_by(|a, b| a.1.total_cmp(&b.1)).map_or("Air", |(v, _)| t::MATERIALS[v.material as usize % t::MATERIALS.len()])
    }

    /// How high the water's top is over a point in it (None: it isn't in water).
    pub fn water(grid: &Grid, at: Vec3) -> Option<f32> {
        let mut p = (at / VOXEL).floor().as_ivec3();
        let water = |p: IVec3| Some(grid.get(p)).filter(|v| v.material == t::WATER && v.occupancy > 0);
        //(a voxel's water comes half a voxel over how full it is)
        if water(p).is_none() {
            p.y -= 1;
        }
        let mut top = water(p)?;
        while let Some(above) = water(p + IVec3::Y) {
            (top, p) = (above, p + IVec3::Y);
        }
        let level = (p.y as f32 + 0.5 + top.occupancy as f32 / 255.0) * VOXEL;
        (at.y < level).then_some(level)
    }

    #[cfg(test)]
    pub fn busy(&self) -> bool {
        self.working.is_some() || !self.dirty.is_empty()
    }

    /// Meshes what changed, as it's ready.
    pub fn update(&mut self, scene: &mut Scene, changed: &mut Vec<EntityId>) {
        if let Some(done) = self.working.as_ref().and_then(|w| w.try_recv().ok()) {
            self.working = None;
            for (at, tiles, water) in done {
                self.show(scene, changed, at, tiles, water);
            }
        }
        if self.working.is_some() || self.dirty.is_empty() {
            return;
        }
        let (send, receive) = channel();
        self.working = Some(receive);
        let (grid, dirty) = (self.grid.clone(), std::mem::take(&mut self.dirty));
        std::thread::spawn(move || {
            let made = dirty.into_iter().map(|(x, z)| {
                let at = IVec2::new(x, z);
                (at, t::tile(&grid, at), t::water(&grid, at))
            }).collect();
            let _ = send.send(made);
        });
    }

    fn show(&mut self, scene: &mut Scene, changed: &mut Vec<EntityId>, at: IVec2, tiles: Vec<t::Tile>, water: Option<t::Tile>) {
        let name = |what: &str, i: usize| format!("{TILE}{}/{what} {} {} {i}", self.number, at.x, at.y);
        let mut paths = Vec::new();
        for (i, tile) in tiles.iter().enumerate() {
            let path = name("ground", i);
            let mut mesh = mesh(tile);
            if self.saved.grounds.is_empty() {
                let weights = std::mem::take(&mut mesh.weights);
                mesh.colors = weights.into_iter().map(|w| (t::plain_color(tile.layers, w) * 255.0).extend(255.0).as_u8vec4().to_array()).collect();
            }
            crate::terrain::make(&path, mesh);
            paths.push((path, Some(tile.layers)));
        }
        if let Some(tile) = water {
            let path = name("water", 0);
            let flat = crate::terrain::Mesh { weights: Vec::new(), ..mesh(&tile) };
            crate::terrain::make(&path, flat);
            paths.push((path, None));
        }
        let terrain = scene.entities.iter().find(|e| crate::constraints::class(e) == "Terrain").map(|e| e.id);
        let own = format!("{} {}", at.x, at.y);
        let before: Vec<EntityId> = match self.made.remove(&at) {
            Some(before) => before,
            //the place's own, which say which tile they're of
            None => scene.entities.iter().filter(|e| e.parent == terrain && e.roblox.as_ref().is_some_and(|r| r.props.get("Tile").and_then(|t| t.as_str()) == Some(&own))).map(|e| e.id).collect(),
        };
        for id in before {
            scene.remove(id);
            changed.push(id);
        }
        let now = paths.into_iter().map(|(path, layers)| {
            let mut e = match layers {
                Some(layers) => ground(&self.saved, layers),
                None => water_entity(&self.saved),
            };
            (e.shape, e.parent) = (Shape::Model(path), terrain);
            scene.add(e)
        }).collect::<Vec<_>>();
        changed.extend(&now);
        self.made.insert(at, now);
    }
}

/// An entity for a tile of ground with these materials (its shape still to come).
pub fn ground(saved: &Saved, layers: [u8; 4]) -> Entity {
    let found = layers.map(|m| {
        let name = t::MATERIALS.get(m as usize).copied().unwrap_or("Ground");
        saved.grounds.iter().find(|g| g.names[0] == name).or(saved.grounds.first())
    });
    let mixed = found.iter().all(|g| g.is_some()).then(|| {
        let g = found.map(Option::unwrap);
        TerrainLayers {
            cells: g.map(|g| g.cells[0]), grid: g[0].grid, tiles: g.map(|g| g.tiles[0]), roughness: g.map(|g| g.roughness[0]),
            sides: g.map(|g| g.sides[0]), names: g.map(|g| g.names[0].clone()),
        }
    });
    Entity {
        name: "Ground".into(),
        texture: mixed.as_ref().map(|_| saved.texture.clone()),
        material: Material {
            shading: Shading::Pbr,
            roughness: mixed.as_ref().map_or(0.9, |m| m.roughness[0]),
            normal_map: mixed.as_ref().map(|_| saved.normal_map.clone()),
            terrain: mixed,
            ..Default::default()
        },
        roblox: Some(RobloxData { class: "TerrainRegion".into(), anchored: true, can_collide: true, ..Default::default() }),
        ..Default::default()
    }
}

pub fn water_entity(saved: &Saved) -> Entity {
    Entity {
        name: "Water".into(),
        color: Vec4::from((saved.water_color, (1.0 - saved.water_clear).clamp(0.3, 0.97))),
        cast_shadows: false,
        material: Material { shading: Shading::Pbr, roughness: 0.06, ..Default::default() },
        roblox: Some(RobloxData { class: "TerrainWater".into(), anchored: true, can_collide: false, material: "Water".into(), ..Default::default() }),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn voxels() -> Voxels {
        Voxels::of(&Scene::default(), std::path::Path::new("/nowhere"))
    }

    #[test]
    fn digs_and_fills() {
        let mut v = voxels();
        let grass = material("Grass");
        v.change(&Change::Fill { shape: Solid::Block, at: Mat4::from_translation(Vec3::new(0.0, -8.0, 0.0)), size: Vec3::new(64.0, 16.0, 64.0), material: grass });
        assert_eq!(v.grid.get(IVec3::new(0, -1, 0)), Voxel { material: grass, occupancy: 255 });
        assert_eq!(v.grid.get(IVec3::new(0, 0, 0)).occupancy, 0);
        v.change(&Change::Fill { shape: Solid::Ball, at: Mat4::IDENTITY, size: Vec3::splat(20.0), material: 0 });
        assert_eq!(v.grid.get(IVec3::new(0, -1, 0)).material, 0);
        assert_eq!(v.grid.get(IVec3::new(6, -1, 6)).material, grass);
        v.change(&Change::Replace { min: IVec3::splat(-20), size: IVec3::splat(40), from: grass, to: material("Sand") });
        assert_eq!(v.grid.get(IVec3::new(6, -1, 6)).material, material("Sand"));
    }

    #[test]
    fn water_has_a_top() {
        let mut v = voxels();
        let block = |top: f32, material| Change::Fill { shape: Solid::Block, at: Mat4::from_translation(Vec3::new(0.0, top - 10.0, 0.0)), size: Vec3::new(40.0, 20.0, 40.0), material };
        v.change(&block(0.0, material("Water")));
        assert_eq!(Voxels::water(&v.grid, Vec3::new(1.0, -7.0, 1.0)), Some(2.0));
        assert_eq!(Voxels::water(&v.grid, Vec3::new(1.0, 1.0, 1.0)), Some(2.0));
        assert_eq!(Voxels::water(&v.grid, Vec3::new(1.0, 3.0, 1.0)), None);
        assert_eq!(Voxels::water(&v.grid, Vec3::new(90.0, -7.0, 1.0)), None);
    }

    /// Changes turn up as entities with meshes, on the machine that has them.
    #[test]
    fn changes_are_shown() {
        let mut scene = Scene::default();
        let terrain = scene.add(Entity { roblox: Some(RobloxData { class: "Terrain".into(), ..Default::default() }), ..Default::default() });
        let mut v = voxels();
        v.change(&Change::Fill { shape: Solid::Block, at: Mat4::from_translation(Vec3::new(50.0, 0.0, 50.0)), size: Vec3::splat(40.0), material: material("Rock") });
        v.change(&Change::Fill { shape: Solid::Block, at: Mat4::from_translation(Vec3::new(150.0, 0.0, 50.0)), size: Vec3::splat(40.0), material: material("Water") });
        let mut changed = Vec::new();
        while v.busy() {
            v.update(&mut scene, &mut changed);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let shown: Vec<&Entity> = scene.children(Some(terrain)).collect();
        let names: Vec<&str> = shown.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["Ground", "Water"]);
        assert!(crate::terrain::collider(shown[0], Mat4::IDENTITY).is_some());
        v.change(&Change::Clear);
        while v.busy() {
            v.update(&mut scene, &mut changed);
        }
        assert_eq!(scene.children(Some(terrain)).count(), 0);
    }
}
