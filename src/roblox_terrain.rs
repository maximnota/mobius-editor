//! A Roblox place's Terrain, made into landscape meshes the way Unity and Unreal draw ground.
//!
//! Terrain is stored as voxels (Terrain.SmoothGrid): a 4-stud grid where each voxel has a
//! material and how full it is. Here they're read, and the surface is found (surface nets: a
//! vertex in each cube of eight voxels it passes through, joined to its neighbours). The
//! ground is in exactly the places Roblox has it, so what stood on it there stands on it here
//! (see `depth`). Normals come from how the depth changes, so the
//! ground is smooth.
//!
//! The ground is cut into a few big tiles (each one draw), and each vertex says how much of up
//! to four ground layers it has (sand, rock, grass...); the engine blends the layers' photo
//! textures per pixel by those weights and their heights, from three sides on steep slopes.
//!
//! SmoothGrid's layout:
//! - Two bytes: the version (1) and the chunk size as a power of two (5: chunks of 32x32x32).
//! - Chunks, each:
//!   - Where it is, as a step from the last chunk's position (in chunks, from 0,0,0 before the
//!     first): x, y and z as big-endian 32-bit signed numbers, their bytes interleaved (the
//!     first byte of x, of y, of z, then the second of each...).
//!   - Its voxels, x fastest, then z, then y, run-length encoded. Each run starts with a byte:
//!     the low six bits are the material (0 is air; see `MATERIALS`), bit 6 says a byte with
//!     how full the voxels are follows (otherwise full, or empty for air), bit 7 says a byte
//!     follows with the run's length minus one (otherwise it's one voxel). Fullness comes first.
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;

use glam::{IVec2, IVec3, Vec3};

/// Studs per voxel.
pub const VOXEL: f32 = 4.0;

/// The terrain materials, in the numbering SmoothGrid uses.
pub const MATERIALS: [&str; 23] = [
    "Air", "Water", "Grass", "Slate", "Concrete", "Brick", "Sand", "WoodPlanks", "Rock", "Glacier", "Snow",
    "Sandstone", "Mud", "Basalt", "Ground", "CrackedLava", "Asphalt", "Cobblestone", "Ice", "LeafyGrass", "Salt",
    "Limestone", "Pavement",
];
pub const WATER: u8 = 1;

/// Voxels per side of a tile (a tile is one mesh and one draw).
pub const TILE: i32 = 128;
/// The least of a material (as a part of a vertex's mix) that shows.
const TRACE: f32 = 0.05;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Voxel {
    pub material: u8,
    /// How full: 0 empty, 255 full.
    pub occupancy: u8,
}

impl Voxel {
    /// How much ground it holds, 0..1 (water and air have none).
    fn ground(self) -> f32 {
        if self.material > WATER { self.occupancy as f32 / 255.0 } else { 0.0 }
    }
}

/// The voxels, by chunk (shared between copies until one of them changes).
#[derive(Clone, Default)]
pub struct Grid {
    size: i32,
    chunks: HashMap<IVec3, Arc<Vec<Voxel>>>,
}

impl Grid {
    pub fn empty() -> Self {
        Grid { size: 32, chunks: HashMap::new() }
    }

    /// Whether the voxel at a place (in voxels) is ground all through.
    pub fn solid(&self, at: Vec3) -> bool {
        let v = self.get(at.floor().as_ivec3());
        v.material > WATER && v.occupancy > 200
    }

    pub fn clear(&mut self) {
        self.chunks.clear();
    }

    pub fn set(&mut self, p: IVec3, voxel: Voxel) {
        let size = IVec3::splat(self.size);
        let chunk = p.div_euclid(size);
        if voxel.material == 0 && !self.chunks.contains_key(&chunk) {
            return;
        }
        let voxels = self.chunks.entry(chunk).or_insert_with(|| Arc::new(vec![Voxel::default(); size.element_product() as usize]));
        let l = p.rem_euclid(size);
        Arc::make_mut(voxels)[(l.y * self.size * self.size + l.z * self.size + l.x) as usize] = voxel;
    }

    pub fn get(&self, p: IVec3) -> Voxel {
        let chunk = p.div_euclid(IVec3::splat(self.size));
        let Some(voxels) = self.chunks.get(&chunk) else { return Voxel::default() };
        let l = p.rem_euclid(IVec3::splat(self.size));
        voxels[(l.y * self.size * self.size + l.z * self.size + l.x) as usize]
    }

    /// The voxels from `min` up to (not including) `max` that any chunk covers.
    pub fn bounds(&self) -> Option<(IVec3, IVec3)> {
        let lo = self.chunks.keys().copied().reduce(IVec3::min)?;
        let hi = self.chunks.keys().copied().reduce(IVec3::max)?;
        Some((lo * self.size, (hi + 1) * self.size))
    }

    /// How many voxels of each material there are.
    pub fn counts(&self) -> [usize; 64] {
        let mut counts = [0; 64];
        for voxels in self.chunks.values() {
            for v in voxels.iter() {
                counts[v.material as usize & 63] += 1;
            }
        }
        counts
    }
}

/// Reads Terrain.SmoothGrid.
pub fn decode(bytes: &[u8]) -> Result<Grid, String> {
    let [version, power, ..] = *bytes else { return Err("the terrain data is empty".into()) };
    if version != 1 {
        return Err(format!("the terrain data is version {version}, which Mobius doesn't know"));
    }
    if !(1..=8).contains(&power) {
        return Err(format!("the terrain's chunks are 2^{power} voxels across"));
    }
    let size = 1i32 << power;
    let count = (size * size * size) as usize;
    let mut grid = Grid { size, chunks: HashMap::new() };
    let mut at = 2;
    let mut position = IVec3::ZERO;
    let cut_short = || "the terrain data stops part way through".to_string();
    while at < bytes.len() {
        let header = bytes.get(at..at + 12).ok_or_else(cut_short)?;
        at += 12;
        let axis = |k: usize| i32::from_be_bytes([header[k], header[k + 3], header[k + 6], header[k + 9]]);
        position += IVec3::new(axis(0), axis(1), axis(2));
        let mut voxels = Vec::with_capacity(count);
        while voxels.len() < count {
            let head = *bytes.get(at).ok_or_else(cut_short)?;
            at += 1;
            let material = head & 0x3f;
            let mut occupancy = if material == 0 { 0 } else { 255 };
            if head & 0x40 != 0 {
                occupancy = *bytes.get(at).ok_or_else(cut_short)?;
                at += 1;
            }
            let mut run = 1;
            if head & 0x80 != 0 {
                run = *bytes.get(at).ok_or_else(cut_short)? as usize + 1;
                at += 1;
            }
            if material == 0 {
                occupancy = 0;
            }
            if voxels.len() + run > count {
                return Err("a run of terrain voxels goes past the end of its chunk".into());
            }
            voxels.extend(std::iter::repeat_n(Voxel { material, occupancy }, run));
        }
        //empty chunks are left out
        if voxels.iter().any(|v| v.material != 0) {
            grid.chunks.insert(position, Arc::new(voxels));
        }
    }
    Ok(grid)
}

/// One tile of ground: a mesh with up to four layers (or while it's being made, `LAYERS` = one for
/// each material).
#[derive(Clone)]
pub struct Tile<const LAYERS: usize = 4> {
    /// Which corner of the grid it starts at (in voxels).
    pub origin: IVec3,
    pub positions: Vec<Vec3>,
    pub normals: Vec<Vec3>,
    /// Each vertex's weight for each layer.
    pub weights: Vec<[f32; LAYERS]>,
    pub triangles: Vec<[u32; 3]>,
    /// The materials of layers 0-3 (repeats where there are fewer than four).
    pub layers: [u8; 4],
}

/// The surface of the whole terrain, a tile at a time.
pub fn tiles(grid: &Grid) -> Vec<Tile> {
    let Some((lo, hi)) = grid.bounds() else { return Vec::new() };
    let mut out = Vec::new();
    let start = |v: i32| v.div_euclid(TILE) * TILE;
    let first = IVec3::new(start(lo.x), lo.y, start(lo.z));
    let mut z = first.z;
    while z < hi.z {
        let mut x = first.x;
        while x < hi.x {
            square(grid, IVec3::new(x, lo.y, z), first, hi.y, &mut out);
            x += TILE;
        }
        z += TILE;
    }
    out
}

/// The ground in one tile's square (`at`: which, counted in tiles).
pub fn tile(grid: &Grid, at: IVec2) -> Vec<Tile> {
    let mut out = Vec::new();
    if let Some((lo, hi)) = grid.bounds() {
        let start = |v: i32| v.div_euclid(TILE) * TILE;
        square(grid, IVec3::new(at.x * TILE, lo.y, at.y * TILE), IVec3::new(start(lo.x), lo.y, start(lo.z)), hi.y, &mut out);
    }
    out
}

/// The water's top in one tile's square, as flat as it is: one rectangle wherever it's level.
pub fn water(grid: &Grid, at: IVec2) -> Option<Tile> {
    let (lo, hi) = grid.bounds()?;
    let first = at * TILE;
    let mut tile = Tile { origin: IVec3::new(first.x, lo.y, first.y), positions: Vec::new(), normals: Vec::new(), weights: Vec::new(), triangles: Vec::new(), layers: [WATER; 4] };
    let wet = |x: i32, y: i32, z: i32| Some(grid.get(IVec3::new(x, y, z))).filter(|v| v.material == WATER).map_or(0, |v| v.occupancy);
    for y in lo.y..hi.y {
        //how full each column's top voxel of water is here (0: there's none)
        let top = |x: i32, z: i32| if wet(x, y + 1, z) > 0 { 0 } else { wet(x, y, z) };
        let mut left = vec![0u8; (TILE * TILE) as usize];
        for z in 0..TILE {
            for x in 0..TILE {
                let (x0, z0) = (first.x + x, first.y + z);
                let mut full = top(x0, z0);
                if full == 0 && grid.get(IVec3::new(x0, y, z0)).material > WATER {
                    //(in under the shore, which slopes up out of it)
                    full = [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (-1, -1), (1, -1), (-1, 1)].map(|(a, b)| top(x0 + a, z0 + b)).into_iter().max().unwrap_or(0);
                }
                left[(z * TILE + x) as usize] = full;
            }
        }
        for z in 0..TILE {
            for x in 0..TILE {
                let full = left[(z * TILE + x) as usize];
                if full == 0 {
                    continue;
                }
                let same = |x: i32, z: i32| left[(z * TILE + x) as usize] == full;
                let wide = (x..TILE).take_while(|&x| same(x, z)).count() as i32;
                let long = (z..TILE).take_while(|&z| (x..x + wide).all(|x| same(x, z))).count() as i32;
                for z in z..z + long {
                    left[(z * TILE + x) as usize..(z * TILE + x + wide) as usize].fill(0);
                }
                let height = (y as f32 + 0.5 + full as f32 / 255.0) * VOXEL;
                let from = tile.positions.len() as u32;
                for (a, b) in [(x, z), (x, z + long), (x + wide, z + long), (x + wide, z)] {
                    tile.positions.push(Vec3::new((first.x + a) as f32 * VOXEL, height, (first.y + b) as f32 * VOXEL));
                    tile.normals.push(Vec3::Y);
                    tile.weights.push([1.0, 0.0, 0.0, 0.0]);
                }
                tile.triangles.extend([[from, from + 1, from + 2], [from, from + 2, from + 3]]);
            }
        }
    }
    (!tile.triangles.is_empty()).then_some(tile)
}

/// What colour a mix of grounds is on average, for ground with no pictures.
pub fn plain_color(layers: [u8; 4], weights: [f32; 4]) -> Vec3 {
    layers.iter().zip(weights).map(|(m, w)| Vec3::from(look(*m).3.map(|c| c as f32 / 255.0)) * w).sum()
}

/// Makes the ground in the square `TILE` voxels across at `origin`: one tile, or more where
/// more than four materials meet.
fn square(grid: &Grid, origin: IVec3, first: IVec3, top: i32, out: &mut Vec<Tile>) {
    //each square owns the edges from its own voxels; the first row and column also own
    //those from the empty voxels just before them, which close the terrain's outer side
    let before = |v: i32, first: i32| if v == first { v - 1 } else { v };
    let from = IVec3::new(before(origin.x, first.x), origin.y - 1, before(origin.z, first.z));
    let to = IVec3::new(origin.x + TILE, top, origin.z + TILE);
    let Some(mut tile) = surface(grid, origin, from, to) else { return };
    //the vertices in the outermost cells are shared with the next square: they stay put
    let (cell_base, last) = (from - IVec3::new(1, 0, 1), to - IVec3::ONE);
    simplify(&mut tile, MAX_ERROR, |p| {
        let cell = (p / VOXEL - 0.5).floor().as_ivec3();
        cell.x <= cell_base.x || cell.z <= cell_base.z || cell.x >= last.x || cell.z >= last.z
    });
    out.extend(by_layers(&tile));
}

/// Divides ground by its materials into tiles of at most four each, as few as will do. Every
/// vertex keeps its exact mix, so where tiles meet the ground is the same on both sides.
fn by_layers(whole: &Tile<64>) -> Vec<Tile> {
    //the materials of each triangle (a bit each); should one have over four, its least are left out
    let sets: Vec<u64> = whole.triangles.iter().map(|t| {
        let mut sums = [0.0f32; 64];
        for &i in t {
            for (s, w) in sums.iter_mut().zip(&whole.weights[i as usize]) {
                *s += w;
            }
        }
        let mut present: Vec<usize> = (0..64).filter(|&m| sums[m] > 0.0).collect();
        present.sort_by(|&a, &b| sums[b].total_cmp(&sums[a]));
        present.iter().take(4).fold(0, |set, m| set | 1 << m)
    }).collect();
    let mut left: BTreeMap<u64, usize> = BTreeMap::new();
    for set in &sets {
        *left.entry(*set).or_default() += 1;
    }
    //every choice of up to four of the materials here; the one that covers the most goes first
    let all = left.keys().fold(0, |a, b| a | b);
    let here: Vec<u32> = (0..64).filter(|m| all & 1 << m != 0).collect();
    let mut choices = vec![0u64];
    for m in here {
        let more: Vec<u64> = choices.iter().filter(|c| c.count_ones() < 4).map(|c| c | 1 << m).collect();
        choices.extend(more);
    }
    let mut out = Vec::new();
    while !left.is_empty() {
        let covers = |c: u64| left.iter().filter(|(set, _)| **set & !c == 0).map(|(_, n)| n).sum::<usize>();
        //(the fewest materials that cover as much)
        let Some(&choice) = choices.iter().max_by_key(|&&c| (covers(c), std::cmp::Reverse(c.count_ones()), c)) else { break };
        let materials: Vec<u8> = (0..64u8).filter(|m| choice & 1 << m != 0).collect();
        let mut tile = Tile { origin: whole.origin, positions: Vec::new(), normals: Vec::new(), weights: Vec::new(), triangles: Vec::new(), layers: [materials[0]; 4] };
        tile.layers[..materials.len()].copy_from_slice(&materials);
        let mut index = vec![u32::MAX; whole.positions.len()];
        for (t, set) in whole.triangles.iter().zip(&sets) {
            if set & !choice != 0 || !left.contains_key(set) {
                continue;
            }
            tile.triangles.push(t.map(|i| {
                let i = i as usize;
                if index[i] == u32::MAX {
                    index[i] = tile.positions.len() as u32;
                    tile.positions.push(whole.positions[i]);
                    tile.normals.push(whole.normals[i]);
                    let mut w = [0.0; 4];
                    for (w, m) in w.iter_mut().zip(&materials) {
                        *w = whole.weights[i][*m as usize];
                    }
                    tile.weights.push(shares(w));
                }
                index[i]
            }));
        }
        left.retain(|set, _| set & !choice != 0);
        out.push(tile);
    }
    out
}

/// Weights made to add up to one.
fn shares<const N: usize>(w: [f32; N]) -> [f32; N] {
    let total = w.iter().sum::<f32>().max(1e-6);
    w.map(|v| v / total)
}

/// How far the middle of a voxel is inside the ground (outside is negative), in voxels, up to 1.5
/// either way. `ground` says how full each voxel round it is.
///
/// How full a voxel is says where the surface is, not how "dense" it is: Roblox puts the ground
/// half a voxel above how full the top voxel is, so full ground up to 0 is drawn (and stood on)
/// at 2 studs. (Measured in Studio: 2,000 places in a real map agree to a hundredth of a stud.)
/// The surface is measured along the way the ground faces (up, for ground; sideways, for a
/// cliff) through the voxel and its neighbours that way.
fn depth(ground: impl Fn(IVec3) -> f32, p: IVec3) -> f32 {
    let own = ground(p);
    let sides = IVec3::AXES.map(|a| (ground(p - a), ground(p + a)));
    let along = |(a, b): (f32, f32)| if own > 0.0 { own + a.min(b) } else { a.max(b) - 1.0 };
    let (mut sum, mut total) = (0.0, 0.0);
    for side in sides {
        //(sharpened, so a gentle slope is measured upwards only)
        let weight = (side.1 - side.0).powi(4);
        sum += along(side) * weight;
        total += weight;
    }
    if total > 1e-6 { sum / total } else { along(sides[1]) }
}

/// The surface across the edges from the voxels `from` up to (not including) `to`, with how much
/// of each material every vertex has.
fn surface(grid: &Grid, origin: IVec3, from: IVec3, to: IVec3) -> Option<Tile<64>> {
    //the cells (cubes between eight voxel centres) round those edges: one before each, through
    //the last; and the voxels their corners, slopes and depths read: three more each way
    let cell_base = from - IVec3::new(1, 0, 1);
    let cells = to - cell_base;
    let base = cell_base - IVec3::splat(3);
    let span = cells + IVec3::splat(7);
    let index = |p: IVec3| -> usize {
        let l = p - base;
        ((l.y * span.z + l.z) * span.x + l.x) as usize
    };
    let mut voxels = vec![Voxel::default(); (span.x * span.y * span.z) as usize];
    let mut any = false;
    for y in 0..span.y {
        for z in 0..span.z {
            for x in 0..span.x {
                let p = base + IVec3::new(x, y, z);
                let v = grid.get(p);
                any |= v.material > WATER;
                voxels[index(p)] = v;
            }
        }
    }
    if !any {
        return None;
    }
    let inside = |p: IVec3| {
        let l = p - base;
        l.cmpge(IVec3::ZERO).all() && l.cmplt(span).all()
    };
    let ground = |p: IVec3| if inside(p) { voxels[index(p)].ground() } else { 0.0 };
    let depths: Vec<f32> = (0..span.y).flat_map(|y| (0..span.z).flat_map(move |z| (0..span.x).map(move |x| IVec3::new(x, y, z))))
        .map(|l| depth(ground, base + l)).collect();
    let deep = |p: IVec3| if inside(p) { depths[index(p)] } else { -1.5 };
    let voxel = |p: IVec3| if inside(p) { voxels[index(p)] } else { Voxel::default() };
    let gradient = |p: IVec3| {
        Vec3::new(
            deep(p + IVec3::X) - deep(p - IVec3::X),
            deep(p + IVec3::Y) - deep(p - IVec3::Y),
            deep(p + IVec3::Z) - deep(p - IVec3::Z),
        )
    };

    //a vertex in each cell the surface passes through
    let cell_index = |c: IVec3| -> Option<usize> {
        let l = c - cell_base;
        (l.cmpge(IVec3::ZERO).all() && l.cmplt(cells).all()).then(|| ((l.y * cells.z + l.z) * cells.x + l.x) as usize)
    };
    let mut vertex_of = vec![u32::MAX; (cells.x * cells.y * cells.z) as usize];
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut materials: Vec<[f32; 64]> = Vec::new();
    const CORNERS: [IVec3; 8] = [
        IVec3::new(0, 0, 0), IVec3::new(1, 0, 0), IVec3::new(0, 1, 0), IVec3::new(1, 1, 0),
        IVec3::new(0, 0, 1), IVec3::new(1, 0, 1), IVec3::new(0, 1, 1), IVec3::new(1, 1, 1),
    ];
    const EDGES: [(usize, usize); 12] = [(0, 1), (2, 3), (4, 5), (6, 7), (0, 2), (1, 3), (4, 6), (5, 7), (0, 4), (1, 5), (2, 6), (3, 7)];
    for cy in 0..cells.y {
        for cz in 0..cells.z {
            for cx in 0..cells.x {
                let cell = cell_base + IVec3::new(cx, cy, cz);
                let d: [f32; 8] = std::array::from_fn(|i| deep(cell + CORNERS[i]));
                let solid = d.iter().filter(|&&v| v > 0.0).count();
                if solid == 0 || solid == 8 {
                    continue;
                }
                //where the surface crosses the cell's edges, averaged
                let (mut sum, mut n) = (Vec3::ZERO, 0.0);
                for (a, b) in EDGES {
                    if (d[a] > 0.0) != (d[b] > 0.0) {
                        let t = (d[a] / (d[a] - d[b])).clamp(0.0, 1.0);
                        sum += CORNERS[a].as_vec3().lerp(CORNERS[b].as_vec3(), t);
                        n += 1.0;
                    }
                }
                let local = sum / n;
                //smooth normal: the depth's slope, blended across the cell
                let mut slope = Vec3::ZERO;
                let mut mix = [0.0f32; 64];
                for corner in &CORNERS {
                    let c = corner.as_vec3();
                    let weight = (1.0 - (local.x - c.x).abs()) * (1.0 - (local.y - c.y).abs()) * (1.0 - (local.z - c.z).abs());
                    slope += gradient(cell + *corner) * weight;
                    let v = voxel(cell + *corner);
                    if v.material > WATER {
                        mix[v.material as usize & 63] += weight * (v.occupancy as f32 / 255.0) + 1e-4;
                    }
                }
                vertex_of[cell_index(cell).unwrap()] = positions.len() as u32;
                positions.push((cell.as_vec3() + 0.5 + local) * VOXEL);
                normals.push(-slope);
                //(a trace that can't be seen would still take up one of a tile's four layers)
                let mix = shares(mix);
                materials.push(shares(mix.map(|w| if w < TRACE { 0.0 } else { w })));
            }
        }
    }

    //the lowest solid voxel in each column: the ground's underside, below it, is never seen
    let mut lowest = vec![i32::MAX; (span.x * span.z) as usize];
    for z in 0..span.z {
        for x in 0..span.x {
            lowest[(z * span.x + x) as usize] = (0..span.y).map(|y| base + IVec3::new(x, y, z)).find(|&p| deep(p) > 0.0).map_or(i32::MAX, |p| p.y);
        }
    }
    let underside = |a: IVec3| {
        let l = a - base;
        lowest[(l.z * span.x + l.x) as usize] == a.y + 1
    };

    //a quad across each voxel-to-voxel edge the surface crosses (owned by the tile of the first
    //voxel), but the ground's underside
    let mut triangles = Vec::new();
    let mut face_normals = vec![Vec3::ZERO; positions.len()];
    for y in from.y..to.y {
        for z in from.z..to.z {
            for x in from.x..to.x {
                let a = IVec3::new(x, y, z);
                let da = deep(a);
                for axis in 0..3 {
                    let step = IVec3::AXES[axis];
                    let db = deep(a + step);
                    if (da > 0.0) == (db > 0.0) || axis == 1 && db > 0.0 && underside(a) {
                        continue;
                    }
                    let (u, v) = (IVec3::AXES[(axis + 1) % 3], IVec3::AXES[(axis + 2) % 3]);
                    //the four cells round the edge, anticlockwise seen from +axis
                    let quad = [a - u - v, a - v, a, a - u].map(|c| cell_index(c).map(|i| vertex_of[i]));
                    let [Some(q0), Some(q1), Some(q2), Some(q3)] = quad else { continue };
                    if [q0, q1, q2, q3].contains(&u32::MAX) {
                        continue;
                    }
                    //facing out of the solid side
                    let q = if da > 0.0 { [q0, q1, q2, q3] } else { [q0, q3, q2, q1] };
                    let p = |i: u32| positions[i as usize];
                    //split along the shorter diagonal: fewer slivers, smoother ground
                    let pair = if p(q[0]).distance_squared(p(q[2])) <= p(q[1]).distance_squared(p(q[3])) {
                        [[q[0], q[1], q[2]], [q[0], q[2], q[3]]]
                    } else {
                        [[q[0], q[1], q[3]], [q[1], q[2], q[3]]]
                    };
                    for t in pair {
                        let n = (p(t[1]) - p(t[0])).cross(p(t[2]) - p(t[0]));
                        for i in t {
                            face_normals[i as usize] += n;
                        }
                        triangles.push(t);
                    }
                }
            }
        }
    }
    if triangles.is_empty() {
        return None;
    }

    //keep only the vertices the triangles use
    let mut keep = vec![u32::MAX; positions.len()];
    let mut tile = Tile { origin, positions: Vec::new(), normals: Vec::new(), weights: Vec::new(), triangles: Vec::new(), layers: [0; 4] };
    for t in &triangles {
        let t = t.map(|i| {
            let i = i as usize;
            if keep[i] == u32::MAX {
                keep[i] = tile.positions.len() as u32;
                tile.positions.push(positions[i]);
                let face = face_normals[i].normalize_or_zero();
                let slope = normals[i].normalize_or(face);
                tile.normals.push((slope + face).normalize_or(Vec3::Y));
                tile.weights.push(materials[i]);
            }
            keep[i]
        });
        tile.triangles.push(t);
    }

    Some(tile)
}

/// How far (squared, in studs) simplifying may move the surface: little enough that the ground
/// doesn't come up through a road laid just over it.
const MAX_ERROR: f32 = 0.08 * 0.08;

/// Fewer triangles where the ground is flat or evenly sloped (quadric error edge collapse,
/// Garland and Heckbert): an edge's two ends become one where that moves the surface less than
/// `max_error` (squared), both ends have the same ground layers, and no triangle round it would turn over. Vertices
/// `locked` says, and those on the mesh's open edges, stay.
pub fn simplify<const LAYERS: usize>(tile: &mut Tile<LAYERS>, max_error: f32, locked: impl Fn(Vec3) -> bool) {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;
    let n = tile.positions.len();
    let p = |i: usize, tile: &Tile<LAYERS>| tile.positions[i].as_dvec3();
    //each vertex's quadric: the squared distance to the planes of its triangles
    let mut quadrics = vec![[0.0f64; 10]; n];
    let mut around: Vec<Vec<u32>> = vec![Vec::new(); n];
    let mut edges: HashMap<(u32, u32), u32> = HashMap::new();
    for (t, tri) in tile.triangles.iter().enumerate() {
        let [a, b, c] = tri.map(|i| p(i as usize, tile));
        let normal = (b - a).cross(c - a);
        let area = normal.length();
        if area > 1e-12 {
            let n = normal / area;
            let d = -n.dot(a);
            let q = [n.x * n.x, n.x * n.y, n.x * n.z, n.x * d, n.y * n.y, n.y * n.z, n.y * d, n.z * n.z, n.z * d, d * d];
            for &i in tri {
                for k in 0..10 {
                    quadrics[i as usize][k] += q[k] * area;
                }
            }
        }
        for k in 0..3 {
            around[tri[k] as usize].push(t as u32);
            let (a, b) = (tri[k], tri[(k + 1) % 3]);
            *edges.entry((a.min(b), a.max(b))).or_default() += 1;
        }
    }
    let mut fixed = vec![false; n];
    for (i, f) in fixed.iter_mut().enumerate() {
        *f = locked(tile.positions[i]);
    }
    for (&(a, b), &count) in &edges {
        if count != 2 {
            fixed[a as usize] = true;
            fixed[b as usize] = true;
        }
    }
    let error = |q: &[f64; 10], v: glam::DVec3| {
        q[0] * v.x * v.x + 2.0 * q[1] * v.x * v.y + 2.0 * q[2] * v.x * v.z + 2.0 * q[3] * v.x
            + q[4] * v.y * v.y + 2.0 * q[5] * v.y * v.z + 2.0 * q[6] * v.y
            + q[7] * v.z * v.z + 2.0 * q[8] * v.z + q[9]
    };
    let same_layers = |a: usize, b: usize, tile: &Tile<LAYERS>| tile.weights[a].iter().zip(&tile.weights[b]).all(|(x, y)| (x - y).abs() < 0.02);
    //(cost, from, to): from moves onto to
    let cost = |from: usize, to: usize, quadrics: &[[f64; 10]], tile: &Tile<LAYERS>| -> Option<f32> {
        if fixed[from] || !same_layers(from, to, tile) {
            return None;
        }
        let mut q = quadrics[from];
        for k in 0..10 {
            q[k] += quadrics[to][k];
        }
        //the quadrics are area weighted: per unit area, the squared distance moved
        let area: f64 = q[0] + q[4] + q[7];
        let e = (error(&q, p(to, tile)) / area.max(1e-9)) as f32;
        (e <= max_error).then_some(e)
    };
    let mut heap = BinaryHeap::new();
    let key = |e: f32| (e * 1.0e6) as u64;
    for &(a, b) in edges.keys() {
        for (from, to) in [(a, b), (b, a)] {
            if let Some(e) = cost(from as usize, to as usize, &quadrics, tile) {
                heap.push(Reverse((key(e), from, to)));
            }
        }
    }
    let mut dead_vertex = vec![false; n];
    let mut dead_triangle = vec![false; tile.triangles.len()];
    let neighbours = |v: usize, around: &[Vec<u32>], tris: &[[u32; 3]], dead: &[bool]| -> Vec<u32> {
        let mut out: Vec<u32> = around[v].iter().filter(|&&t| !dead[t as usize]).flat_map(|&t| tris[t as usize]).filter(|&w| w as usize != v).collect();
        out.sort_unstable();
        out.dedup();
        out
    };
    while let Some(Reverse((_, from, to))) = heap.pop() {
        let (from, to) = (from as usize, to as usize);
        if dead_vertex[from] || dead_vertex[to] {
            continue;
        }
        //still joined, and still cheap enough (the costs change as the mesh does)
        let from_n = neighbours(from, &around, &tile.triangles, &dead_triangle);
        //(beside a different ground, moving it would drag that ground's edge out into a spike)
        if from_n.iter().any(|&v| !same_layers(from, v as usize, tile)) {
            continue;
        }
        if !from_n.contains(&(to as u32)) || cost(from, to, &quadrics, tile).is_none() {
            continue;
        }
        //only two shared neighbours (the two triangles on the edge), or the surface would fold
        let to_n = neighbours(to, &around, &tile.triangles, &dead_triangle);
        if from_n.iter().filter(|v| to_n.contains(v)).count() != 2 {
            continue;
        }
        //no triangle that stays may turn over or become a sliver
        let target = tile.positions[to];
        let flips = around[from].iter().filter(|&&t| !dead_triangle[t as usize]).any(|&t| {
            let tri = tile.triangles[t as usize];
            if tri.contains(&(to as u32)) {
                return false;
            }
            let at = |i: u32| tile.positions[i as usize];
            let [a, b, c] = tri.map(at);
            let before = (b - a).cross(c - a);
            let [a2, b2, c2] = tri.map(|i| if i as usize == from { target } else { at(i) });
            let after = (b2 - a2).cross(c2 - a2);
            after.length_squared() < 1e-6 || before.normalize_or_zero().dot(after.normalize_or_zero()) < 0.5
        });
        if flips {
            continue;
        }
        //collapse
        let tris: Vec<u32> = around[from].clone();
        for t in tris {
            if dead_triangle[t as usize] {
                continue;
            }
            let tri = &mut tile.triangles[t as usize];
            if tri.contains(&(to as u32)) {
                dead_triangle[t as usize] = true;
            } else {
                for i in tri.iter_mut() {
                    if *i as usize == from {
                        *i = to as u32;
                    }
                }
                around[to].push(t);
            }
        }
        dead_vertex[from] = true;
        for k in 0..10 {
            let add = quadrics[from][k];
            quadrics[to][k] += add;
        }
        for w in neighbours(to, &around, &tile.triangles, &dead_triangle) {
            for (a, b) in [(w as usize, to), (to, w as usize)] {
                if let Some(e) = cost(a, b, &quadrics, tile) {
                    heap.push(Reverse((key(e), a as u32, b as u32)));
                }
            }
        }
    }
    //pack what's left
    let mut new_index = vec![u32::MAX; n];
    let mut packed = Tile { origin: tile.origin, positions: Vec::new(), normals: Vec::new(), weights: Vec::new(), triangles: Vec::new(), layers: tile.layers };
    for (t, tri) in tile.triangles.iter().enumerate() {
        if dead_triangle[t] {
            continue;
        }
        let tri = tri.map(|i| {
            let i = i as usize;
            if new_index[i] == u32::MAX {
                new_index[i] = packed.positions.len() as u32;
                packed.positions.push(tile.positions[i]);
                packed.normals.push(tile.normals[i]);
                packed.weights.push(tile.weights[i]);
            }
            new_index[i]
        });
        packed.triangles.push(tri);
    }
    *tile = packed;
}

/// Writes a tile as an OBJ: an object named "terrain", each vertex's colour its weights for
/// layers 0-2 (layer 3 has the rest), which is how the engine knows it's a terrain.
pub fn write_obj(tile: &Tile, path: &Path) -> Result<(), String> {
    let name = if tile.layers[0] == WATER { "water" } else { "terrain" };
    let mut out = String::with_capacity(tile.positions.len() * 64 + tile.triangles.len() * 32);
    let _ = writeln!(out, "# Terrain, made by Mobius. Vertex colours are ground layer weights.\no {name}");
    for (p, w) in tile.positions.iter().zip(&tile.weights) {
        //rounded so they never add up past one
        let r = |v: f32| (v * 1000.0).floor() / 1000.0;
        let _ = match name {
            "water" => writeln!(out, "v {:.2} {:.2} {:.2}", p.x, p.y, p.z),
            _ => writeln!(out, "v {:.2} {:.2} {:.2} {} {} {}", p.x, p.y, p.z, r(w[0]), r(w[1]), r(w[2])),
        };
    }
    for n in &tile.normals {
        let _ = writeln!(out, "vn {:.3} {:.3} {:.3}", n.x, n.y, n.z);
    }
    for t in &tile.triangles {
        let [a, b, c] = t.map(|i| i + 1);
        let _ = writeln!(out, "f {a}//{a} {b}//{b} {c}//{c}");
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, out).map_err(|e| format!("{}: {e}", path.display()))
}

/// How each terrain material looks: (photo, studs per repeat, roughness, colour in sRGB).
fn look(material: u8) -> (&'static str, f32, f32, [u8; 3]) {
    match MATERIALS.get(material as usize).copied().unwrap_or("Ground") {
        "Grass" => ("Grass", 9.0, 0.95, [86, 108, 50]),
        "LeafyGrass" => ("Grass", 7.0, 0.95, [92, 112, 52]),
        "Slate" => ("Rock", 14.0, 0.8, [96, 98, 96]),
        "Rock" => ("Rock", 14.0, 0.85, [118, 113, 106]),
        "Basalt" => ("Rock", 12.0, 0.8, [58, 57, 60]),
        "Limestone" => ("Rock", 14.0, 0.85, [205, 190, 165]),
        "Sandstone" => ("Rock", 16.0, 0.9, [192, 142, 104]),
        "Concrete" => ("Concrete", 10.0, 0.9, [150, 148, 142]),
        "Brick" => ("Brick", 6.0, 0.9, [140, 80, 60]),
        "Sand" => ("Sand", 10.0, 0.95, [206, 184, 140]),
        "Ground" => ("Sand", 10.0, 0.95, [122, 99, 72]),
        "Mud" => ("Sand", 9.0, 0.6, [80, 62, 46]),
        "WoodPlanks" => ("WoodPlanks", 8.0, 0.85, [130, 95, 62]),
        "Snow" => ("Snow", 10.0, 0.8, [232, 236, 242]),
        "Salt" => ("Snow", 10.0, 0.85, [222, 216, 205]),
        "Glacier" => ("Snow", 12.0, 0.25, [172, 202, 222]),
        "Ice" => ("Snow", 12.0, 0.15, [178, 206, 226]),
        "CrackedLava" => ("CrackedLava", 10.0, 0.8, [180, 92, 42]),
        "Asphalt" => ("Pavement", 10.0, 0.85, [74, 74, 76]),
        "Pavement" => ("Pavement", 10.0, 0.85, [140, 140, 135]),
        "Cobblestone" => ("Rock", 8.0, 0.85, [122, 116, 106]),
        _ => ("Sand", 10.0, 0.95, [122, 99, 72]),
    }
}

/// A place's own terrain colours (Terrain.MaterialColors).
#[cfg(feature = "editor")]
pub type Colors = rbx_dom_weak::types::MaterialColors;
#[cfg(not(feature = "editor"))]
pub struct Colors;

/// What colour Roblox's terrain shows a material as, or the place does.
#[cfg(feature = "editor")]
fn terrain_color(name: &str, colors: Option<&Colors>) -> Option<[u8; 3]> {
    let which = name.parse::<rbx_dom_weak::types::TerrainMaterials>().ok()?;
    let c = colors.map_or_else(|| which.default_color(), |colors| colors.get_color(which));
    Some([c.r, c.g, c.b])
}
#[cfg(not(feature = "editor"))]
fn terrain_color(_name: &str, _colors: Option<&Colors>) -> Option<[u8; 3]> {
    None
}

/// One kind of ground: how it's drawn.
#[derive(Clone, Debug)]
pub struct Ground {
    pub name: String,
    /// Its colour picture and normal map, as PNGs in the project: the place's own material
    /// (a MaterialVariant). None uses one of Mobius's photos.
    pub pictures: Option<(std::path::PathBuf, Option<std::path::PathBuf>)>,
    photo: &'static str,
    /// Studs per repeat.
    pub tile: f32,
    pub roughness: f32,
    /// How it looks on cliffs, if that's different (a TerrainDetail).
    pub side: Option<Box<Ground>>,
    /// With its own pictures, what they're multiplied by; otherwise its average colour.
    pub tint: [f32; 3],
}

impl Ground {
    /// A terrain material as it comes. Its colour is the place's Terrain.MaterialColors, which
    /// is the colour that ground is on average (not something to multiply Mobius's colours by).
    pub fn new(material: u8, colors: Option<&Colors>) -> Ground {
        let name = MATERIALS.get(material as usize).copied().unwrap_or("Ground");
        let (photo, tile, roughness, own) = look(material);
        let tint = terrain_color(name, colors).unwrap_or(own);
        Ground { name: name.into(), pictures: None, photo, tile, roughness, side: None, tint: tint.map(|c| c as f32 / 255.0) }
    }
}

/// What the atlases of these grounds hold, a cell each: the grounds, then those's cliff sides.
pub fn cells(grounds: &[(u8, Ground)]) -> Vec<&Ground> {
    grounds.iter().map(|(_, g)| g).chain(grounds.iter().filter_map(|(_, g)| g.side.as_deref())).collect()
}

/// Ground `at`'s look on cliffs, if it has one.
pub fn side(grounds: &[(u8, Ground)], at: usize) -> Option<crate::scene::Side> {
    let side = grounds[at].1.side.as_ref()?;
    let before = grounds[..at].iter().filter(|(_, g)| g.side.is_some()).count();
    Some(crate::scene::Side { cell: (grounds.len() + before) as u32, tile: side.tile })
}

/// A tile's layers as the scene stores them, for atlases of `atlas`'s materials.
pub fn layers(layers: [u8; 4], atlas: &[(u8, Ground)]) -> crate::scene::TerrainLayers {
    let cells = layers.map(|m| atlas.iter().position(|(a, _)| *a == m).unwrap_or(0));
    crate::scene::TerrainLayers {
        cells: cells.map(|c| c as u32),
        grid: grid_size(self::cells(atlas).len()) as u32,
        tiles: cells.map(|c| atlas[c].1.tile),
        roughness: cells.map(|c| atlas[c].1.roughness),
        sides: cells.map(|c| side(atlas, c)),
        names: cells.map(|c| atlas[c].1.name.clone()),
    }
}

/// How many pixels across a ground's picture is in the atlases, at least and at most: as many
/// as the most detailed of them has.
const LAYER: usize = 512;
const LARGEST_LAYER: usize = 1024;

/// A picture `layer` pixels across takes up a cell with a border round it (1/10 of the cell, as
/// the engine expects: see `Terrain` in the engine).
fn border(layer: usize) -> usize {
    layer / 8
}
pub fn cell_size(layer: usize) -> usize {
    layer + 2 * border(layer)
}

/// The pixels across each picture in an atlas `width` pixels and `grid` cells across.
pub fn layer_size(width: usize, grid: usize) -> usize {
    width / grid.max(1) * 4 / 5
}

/// How detailed the atlases for these grounds should be.
fn detail(grounds: &[&Ground]) -> usize {
    //(how wide a PNG is comes 16 bytes into it)
    let width = |path: &Path| -> Option<usize> {
        let mut start = [0u8; 20];
        std::io::Read::read_exact(&mut std::fs::File::open(path).ok()?, &mut start).ok()?;
        start.starts_with(b"\x89PNG").then(|| u32::from_be_bytes([start[16], start[17], start[18], start[19]]) as usize)
    };
    grounds.iter().filter_map(|g| width(&g.pictures.as_ref()?.0)).max().unwrap_or(LAYER).clamp(LAYER, LARGEST_LAYER).next_power_of_two()
}

/// Cells across an atlas of `count` grounds.
pub fn grid_size(count: usize) -> usize {
    (1..).find(|g| g * g >= count).unwrap_or(1)
}

/// Writes the terrain's two atlases (colour; normal with height in alpha), one cell for each
/// of `grounds`. Returns their paths, relative to the project.
pub fn write_atlases(project: &Path, folder: &str, grounds: &[&Ground]) -> Result<(String, String), String> {
    let (color_path, normal_path) = (format!("{folder}/Ground.png"), format!("{folder}/Ground_normal.png"));
    let grid = grid_size(grounds.len());
    let layer = detail(grounds);
    let size = grid * cell_size(layer);
    let mut color = vec![0u8; size * size * 4];
    let mut normal = vec![0u8; size * size * 4];
    for (i, ground) in grounds.iter().enumerate() {
        let (albedo, bumps) = layer_images(ground, layer)?;
        fill_cell(&mut color, grid, layer, i, &albedo);
        fill_cell(&mut normal, grid, layer, i, &bumps);
    }
    let dir = project.join(folder);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    crate::roblox_materials::save_png(&project.join(&color_path), &color, size as u32, size as u32)?;
    crate::roblox_materials::save_png(&project.join(&normal_path), &normal, size as u32, size as u32)?;
    Ok((color_path, normal_path))
}

/// Where a cell of an atlas `grid` cells across starts, in pixels from the image's top left:
/// cell 0 is at the bottom left (the engine's textures start at the bottom row).
fn cell_corner(grid: usize, size: usize, cell: usize) -> (usize, usize) {
    ((cell % grid) * size, (grid - 1 - cell / grid) * size)
}

/// Puts a ground's picture (`layer` pixels across) in its cell, with the border repeating it from
/// its opposite edge.
fn fill_cell(atlas: &mut [u8], grid: usize, layer: usize, cell: usize, picture: &[u8]) {
    let (size, border) = (cell_size(layer), border(layer));
    let (cx, cy) = cell_corner(grid, size, cell);
    for y in 0..size {
        for x in 0..size {
            let sx = (x + layer - border) % layer;
            let sy = (y + layer - border) % layer;
            let from = (sy * layer + sx) * 4;
            let to = ((cy + y) * grid * size + cx + x) * 4;
            atlas[to..to + 4].copy_from_slice(&picture[from..from + 4]);
        }
    }
}

/// An atlas (its PNG's bytes, `from_grid` cells across) with ground `ground`'s picture (the colour
/// one, or `bumps`) in cell `cell`, as pixels for an atlas `to_grid` cells across; the others keep
/// their cells. Also how many pixels across it is.
pub fn with_cell(png: &[u8], from_grid: usize, cell: usize, to_grid: usize, ground: &Ground, bumps: bool) -> Result<(Vec<u8>, usize), String> {
    let (w, h, old) = crate::roblox_materials::decode_rgba(png)?;
    let layer = layer_size(w as usize, from_grid);
    let size = cell_size(layer);
    if w != h || layer < 8 || size * from_grid != w as usize {
        return Err(format!("the terrain's texture is {w}x{h}, which isn't {from_grid} cells across"));
    }
    let width = to_grid * size;
    let mut out = vec![0u8; width * width * 4];
    for i in (0..from_grid * from_grid).filter(|&i| i < to_grid * to_grid && i != cell) {
        let ((ax, ay), (bx, by)) = (cell_corner(from_grid, size, i), cell_corner(to_grid, size, i));
        for y in 0..size {
            let a = ((ay + y) * from_grid * size + ax) * 4;
            let b = ((by + y) * width + bx) * 4;
            out[b..b + size * 4].copy_from_slice(&old[a..a + size * 4]);
        }
    }
    let (color, normal) = layer_images(ground, layer)?;
    fill_cell(&mut out, to_grid, layer, cell, if bumps { &normal } else { &color });
    Ok((out, width))
}

/// One ground's colour image (a photo brought to its colour on average but keeping its own
/// variety, or its own picture tinted) and normal image with its height (from how light the
/// picture is) in alpha.
fn layer_images(ground: &Ground, layer: usize) -> Result<(Vec<u8>, Vec<u8>), String> {
    let (photo, tint) = (ground.photo, ground.tint);
    //how much of the photo's own colour variety to keep: grass has its greens and browns; the
    //rock photo's moss would look wrong on sandstone or basalt, so those keep only its light
    let keep_colour = match photo {
        "Grass" => 0.6,
        "Rock" => 0.0,
        _ => 0.35,
    };
    let (color, normal) = match &ground.pictures {
        Some((color, normal)) => {
            let read = |path: &Path| std::fs::read(path).map_err(|e| format!("{}: {e}", path.display())).and_then(|b| crate::roblox_materials::decode_rgba(&b)).map(|image| resized(image, layer));
            let normal = match normal {
                Some(path) => read(path)?,
                None => [128, 128, 255, 255].repeat(layer * layer),
            };
            (read(color)?, normal)
        }
        None => {
            let (color, normal) = crate::roblox_materials::photo(photo).ok_or_else(|| format!("no photo for {photo}"))?;
            (resized(crate::roblox_materials::decode_rgba(color)?, layer), resized(crate::roblox_materials::decode_rgba(normal)?, layer))
        }
    };
    let n = (layer * layer) as f32;
    let mut mean = [0.0f32; 3];
    for p in color.chunks_exact(4) {
        for c in 0..3 {
            mean[c] += p[c] as f32 / 255.0 / n;
        }
    }
    let light: Vec<f32> = color.chunks_exact(4).map(|p| (0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32) / 255.0).collect();
    let mut sorted = light.clone();
    sorted.sort_by(f32::total_cmp);
    let (low, high) = (sorted[sorted.len() / 50], sorted[sorted.len() * 49 / 50].max(sorted[sorted.len() / 50] + 1e-3));
    let mut albedo = Vec::with_capacity(color.len());
    for p in color.chunks_exact(4) {
        if ground.pictures.is_some() {
            //the place's own picture is already the colour it should be
            albedo.extend([0, 1, 2].map(|c| (p[c] as f32 * tint[c]).clamp(0.0, 255.0).round() as u8));
            albedo.push(255);
            continue;
        }
        for c in 0..3 {
            //the photo's own colour, scaled so its average is the layer's colour; its spread
            //of colour (not light) softened, so a tinted photo doesn't come out garish
            let own = p[c] as f32 / 255.0 / mean[c].max(1e-3);
            let grey = (0..3).map(|k| p[k] as f32 / 255.0 / mean[k].max(1e-3)).sum::<f32>() / 3.0;
            let v = tint[c] * (grey + (own - grey) * keep_colour);
            albedo.push((v.clamp(0.0, 1.0) * 255.0).round() as u8);
        }
        albedo.push(255);
    }
    let mut bumps = normal;
    for (i, h) in light.iter().enumerate() {
        bumps[i * 4 + 3] = (((h - low) / (high - low)).clamp(0.0, 1.0) * 255.0).round() as u8;
    }
    Ok((albedo, bumps))
}

/// An image brought to `layer` x `layer` (smoothly, wrapping round, so it still repeats).
fn resized((w, h, rgba): (u32, u32, Vec<u8>), layer: usize) -> Vec<u8> {
    let (w, h) = (w as usize, h as usize);
    if w == layer && h == layer {
        return rgba;
    }
    let mut out = Vec::with_capacity(layer * layer * 4);
    for y in 0..layer {
        for x in 0..layer {
            let fx = (x as f32 + 0.5) * w as f32 / layer as f32 - 0.5;
            let fy = (y as f32 + 0.5) * h as f32 / layer as f32 - 0.5;
            let (x0, y0) = (fx.floor(), fy.floor());
            let (tx, ty) = (fx - x0, fy - y0);
            let at = |dx: f32, dy: f32, c: usize| {
                let px = ((x0 + dx) as isize).rem_euclid(w as isize) as usize;
                let py = ((y0 + dy) as isize).rem_euclid(h as isize) as usize;
                rgba[(py * w + px) * 4 + c] as f32
            };
            for c in 0..4 {
                let top = at(0.0, 0.0, c) * (1.0 - tx) + at(1.0, 0.0, c) * tx;
                let bottom = at(0.0, 1.0, c) * (1.0 - tx) + at(1.0, 1.0, c) * tx;
                out.push((top * (1.0 - ty) + bottom * ty).round() as u8);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SmoothGrid bytes for chunks of 2^power voxels: each chunk (its step from the last) with
    /// its runs (head byte, fullness, length).
    fn encode(power: u8, chunks: &[(IVec3, Vec<(u8, Option<u8>, usize)>)]) -> Vec<u8> {
        let mut out = vec![1, power];
        for (step, runs) in chunks {
            let [x, y, z] = [step.x, step.y, step.z].map(i32::to_be_bytes);
            for k in 0..4 {
                out.extend([x[k], y[k], z[k]]);
            }
            for &(material, occupancy, mut len) in runs {
                while len > 0 {
                    let run = len.min(256);
                    out.push(material | (occupancy.is_some() as u8) << 6 | ((run > 1) as u8) << 7);
                    out.extend(occupancy);
                    if run > 1 {
                        out.push((run - 1) as u8);
                    }
                    len -= run;
                }
            }
        }
        out
    }

    #[test]
    fn decodes_chunks_runs_and_fullness() {
        //2^2: chunks of 4x4x4 = 64 voxels. The first at (-1, 0, 2), the next one step on in x.
        let first = vec![(6, None, 16), (2, Some(128), 1), (0, None, 47)];
        let second = vec![(8, None, 64)];
        let bytes = encode(2, &[(IVec3::new(-1, 0, 2), first), (IVec3::X, second)]);
        let grid = decode(&bytes).unwrap();
        //the bottom layer (y = 0) of the first chunk is sand
        assert_eq!(grid.get(IVec3::new(-4, 0, 8)), Voxel { material: 6, occupancy: 255 });
        assert_eq!(grid.get(IVec3::new(-1, 0, 11)), Voxel { material: 6, occupancy: 255 });
        //then one half-full grass voxel at x = 0 (of the chunk), z = 0, y = 1
        assert_eq!(grid.get(IVec3::new(-4, 1, 8)), Voxel { material: 2, occupancy: 128 });
        assert_eq!(grid.get(IVec3::new(-3, 1, 8)), Voxel::default());
        //the second chunk is all rock
        assert_eq!(grid.get(IVec3::new(0, 3, 11)), Voxel { material: 8, occupancy: 255 });
        //and outside both, nothing
        assert_eq!(grid.get(IVec3::new(4, 0, 8)), Voxel::default());
        assert_eq!(grid.counts()[8], 64);
    }

    #[test]
    fn refuses_broken_data() {
        assert!(decode(&[]).is_err());
        assert!(decode(&[2, 5]).is_err());
        //a chunk that stops early
        let mut bytes = encode(2, &[(IVec3::ZERO, vec![(6, None, 64)])]);
        bytes.pop();
        assert!(decode(&bytes).is_err());
        //a run past the chunk's end
        let bytes = encode(2, &[(IVec3::ZERO, vec![(6, None, 63), (6, None, 2)])]);
        assert!(decode(&bytes).is_err());
        //a place with no terrain still has the header
        assert!(tiles(&decode(&[1, 5]).unwrap()).is_empty());
    }

    /// Ground made of these chunks of 32 voxels, `voxel` saying what's at each place.
    fn ground(chunks: &[IVec3], voxel: impl Fn(IVec3) -> (u8, f32)) -> Grid {
        let chunk = |&c: &IVec3| {
            let voxels = (0..32 * 32 * 32).map(|i| {
                let (material, fill) = voxel(c * 32 + IVec3::new(i % 32, i / 1024, i / 32 % 32));
                if fill > 0.0 { Voxel { material, occupancy: (fill.min(1.0) * 255.0).round().max(1.0) as u8 } } else { Voxel::default() }
            });
            (c, Arc::new(voxels.collect()))
        };
        Grid { size: 32, chunks: chunks.iter().map(chunk).collect() }
    }

    /// A flat slab of sand, 3 voxels thick, with grass on half of its top.
    fn slab() -> Grid {
        ground(&[IVec3::ZERO], |p| (if p.y == 2 && p.x < 16 { 2 } else { 6 }, (3 - p.y) as f32))
    }

    #[test]
    fn meshes_a_flat_slab() {
        let grid = slab();
        let tiles = tiles(&grid);
        assert_eq!(tiles.len(), 1);
        let tile = &tiles[0];
        assert_eq!(tile.layers, [2, 6, 2, 2]);
        //the top is half a voxel above where the full voxels end, 3 up
        let top: Vec<usize> = (0..tile.positions.len()).filter(|&i| tile.normals[i].y > 0.9).collect();
        assert!(!top.is_empty());
        for &i in &top {
            let p = tile.positions[i];
            if p.x > 8.0 && p.x < 120.0 && p.z > 8.0 && p.z < 120.0 {
                assert!((p.y - 3.5 * VOXEL).abs() < 1e-3, "top at {p}");
            }
        }
        //every triangle faces out: on top, up; underneath, down
        for t in &tile.triangles {
            let [a, b, c] = t.map(|i| tile.positions[i as usize]);
            let facing = (b - a).cross(c - a).normalize();
            let normal = tile.normals[t[0] as usize];
            assert!(facing.dot(normal) > 0.0, "triangle faces {facing}, its corner's normal is {normal}");
        }
        //grass on top of the left half (voxels 0-15: up to 64 studs), sand on the right
        let (mut grass, mut sand) = (0, 0);
        for &i in &top {
            let (x, w) = (tile.positions[i].x, tile.weights[i]);
            if x < 56.0 {
                assert!(w[0] > 0.9, "grass at {x}: {w:?}");
                grass += 1;
            } else if x > 72.0 {
                assert!(w[1] > 0.9, "sand at {x}: {w:?}");
                sand += 1;
            }
        }
        assert!(grass > 0 && sand > 0);
        //simplified: far fewer than two triangles per voxel, though the edge between the grounds
        //is kept whole (or it'd be dragged out into spikes)
        assert!(tile.triangles.len() < 2 * 32 * 32 * 2 / 5, "{} triangles", tile.triangles.len());
        //the weights always add up to one
        assert!(tile.weights.iter().all(|w| (w.iter().sum::<f32>() - 1.0).abs() < 1e-4));
    }

    /// Ground 32 voxels square whose height (in voxels) at each column is `height`.
    fn field(height: impl Fn(i32, i32) -> f32) -> Grid {
        ground(&[IVec3::ZERO], |p| (6, height(p.x, p.z) - p.y as f32))
    }

    /// The top of the ground at a place.
    fn height_at(tile: &Tile, x: f32, z: f32) -> Option<f32> {
        tile.triangles.iter().filter_map(|t| {
            let [a, b, c] = t.map(|i| tile.positions[i as usize]);
            let n = (b - a).cross(c - a);
            let side = |p: Vec3, q: Vec3| (q.x - p.x) * (z - p.z) - (q.z - p.z) * (x - p.x);
            let s = [side(a, b), side(b, c), side(c, a)];
            (n.y > 1e-6 && s.iter().all(|&v| v <= 1e-3)).then(|| a.y - (n.x * (x - a.x) + n.z * (z - a.z)) / n.y)
        }).reduce(f32::max)
    }

    #[test]
    fn ground_is_as_high_as_its_voxels_are_full() {
        for fill in [0.05, 0.26, 0.34, 0.5, 0.75, 1.0] {
            let tiles = tiles(&field(|_, _| 3.0 + fill));
            for (x, z) in [(20.0, 20.0), (63.3, 41.0), (101.0, 64.7)] {
                let y = height_at(&tiles[0], x, z).expect("ground there");
                assert!((y - (3.5 + fill) * VOXEL).abs() < 0.1, "{fill} full: at {y}");
            }
        }
    }

    #[test]
    fn slopes_are_where_they_should_be() {
        for slope in [0.1, 0.4, 0.9] {
            let height = |x: f32| 3.3 + (x + 0.5) * slope;
            let tiles = tiles(&field(|x, _| height(x as f32)));
            for (x, z) in [(20.0, 20.0), (41.7, 99.0), (63.3, 41.0), (101.0, 64.7)] {
                let (y, want) = (height_at(&tiles[0], x, z).expect("ground there"), (height(x / VOXEL - 0.5) + 0.5) * VOXEL);
                assert!((y - want).abs() < 0.12, "slope {slope}: {y} at {x}, should be {want}");
            }
        }
    }

    #[test]
    fn a_surface_without_its_underside() {
        let tiles = tiles(&slab());
        let tile = &tiles[0];
        //nothing faces straight down (the bottom of the ground)
        for t in &tile.triangles {
            let [a, b, c] = t.map(|i| tile.positions[i as usize]);
            assert!((b - a).cross(c - a).normalize().y > -0.99);
        }
        //no edge has more than two triangles; inside the top, exactly two (no holes)
        let mut edges: HashMap<(u32, u32), i32> = HashMap::new();
        for t in &tile.triangles {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                *edges.entry((a.min(b), a.max(b))).or_default() += 1;
            }
        }
        assert!(edges.values().all(|&n| n <= 2));
        let middle = |i: u32| {
            let p = tile.positions[i as usize];
            p.y > 10.0 && (8.0..120.0).contains(&p.x) && (8.0..120.0).contains(&p.z)
        };
        assert!(edges.iter().filter(|((a, b), _)| middle(*a) && middle(*b)).all(|(_, &n)| n == 2));
    }

    #[test]
    fn tiles_meet_without_gaps() {
        //ground across two tiles: their vertices on the shared edge are in the same places
        //(a gentle slope, half-full voxels on its top)
        let grid = ground(&[IVec3::X * 3, IVec3::X * 4], |p| (14, 4.0 + p.x as f32 * 0.05 - p.y as f32));
        let tiles = tiles(&grid);
        assert_eq!(tiles.len(), 2);
        let seam = 128.0 * VOXEL;
        let near = |t: &Tile| {
            let mut v: Vec<(i32, i32)> = t.positions.iter().filter(|p| (p.x - seam).abs() < 0.5 && p.y > 8.0)
                .map(|p| ((p.x * 100.0) as i32, (p.z * 100.0) as i32)).collect();
            v.sort();
            v.dedup();
            v
        };
        let (a, b) = (near(&tiles[0]), near(&tiles[1]));
        assert!(!a.is_empty());
        assert_eq!(a, b);
    }

    /// Six materials in stripes and patches, over four squares: nowhere that tiles meet, in a
    /// square or between two, does the ground change.
    #[test]
    fn the_ground_is_the_same_on_both_sides_of_a_seam() {
        let kinds = [2u8, 6, 8, 11, 14, 16];
        let chunks = [(3, 3), (4, 3), (3, 4), (4, 4)].map(|(x, z)| IVec3::new(x, 0, z));
        let grid = ground(&chunks, |p| (kinds[(p.x / 7 + p.z / 9 * 2) as usize % kinds.len()], (3 - p.y) as f32));
        let tiles = tiles(&grid);
        assert!(tiles.len() > 4, "{}", tiles.len());
        let mut seen: HashMap<[i32; 3], [f32; 64]> = HashMap::new();
        let mut shared = 0;
        let mut differ = 0;
        for tile in &tiles {
            for (p, w) in tile.positions.iter().zip(&tile.weights) {
                let mut mix = [0.0; 64];
                for (m, w) in tile.layers.iter().zip(w) {
                    mix[*m as usize] += w;
                }
                if let Some(other) = seen.insert((*p * 100.0).round().as_ivec3().to_array(), mix) {
                    shared += 1;
                    differ += mix.iter().zip(other).any(|(a, b)| (a - b).abs() > 0.01) as usize;
                }
            }
        }
        assert!(shared > 100, "{shared}");
        assert_eq!(differ, 0, "of {shared}");
        let materials: std::collections::BTreeSet<u8> = tiles.iter().flat_map(|t| t.layers).collect();
        assert_eq!(materials.into_iter().collect::<Vec<_>>(), kinds);
    }

    #[test]
    fn writes_an_obj_the_engine_reads_as_terrain() {
        let tiles = tiles(&slab());
        let dir = std::env::temp_dir().join(format!("mobius-terrain-test-{}", std::process::id()));
        let file = dir.join("tile.obj");
        write_obj(&tiles[0], &file).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("\no terrain\n"));
        let (points, triangles) = crate::terrain::read_obj(&text);
        assert_eq!(points.len(), tiles[0].positions.len());
        assert_eq!(triangles.len(), tiles[0].triangles.len());
        //weights written as colours never add up past one
        for line in text.lines().filter(|l| l.starts_with("v ")) {
            let w: f32 = line.split(' ').skip(4).map(|v| v.parse::<f32>().unwrap()).sum();
            assert!(w <= 1.0 + 1e-6);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
