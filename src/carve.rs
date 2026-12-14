//! Shapes cut out of and joined to each other while the game runs (UnionAsync, SubtractAsync,
//! IntersectAsync): constructive solid geometry by BSP trees, as csg.js has it. How a shape was
//! made is its model's name ("made:solid/{recipe}"), so every machine that meets one can make it.
use glam::{DVec3, Mat4, Vec3};
use serde::{Deserialize, Serialize};

use crate::scene::Shape;
use crate::terrain::Mesh;

/// What these models' names start with.
pub const SOLID: &str = "made:solid/";

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Op {
    Union,
    Subtract,
    Intersect,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Piece {
    pub what: What,
    /// Where its unit shape goes, from the first piece (unscaled).
    pub at: Mat4,
    pub color: [u8; 3],
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum What {
    Shape(String),
    Model(String),
    Cut(Box<Recipe>),
}

/// The first piece, with all the others joined to it, cut out of it, or what it has in common.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Recipe {
    pub op: Op,
    pub pieces: Vec<Piece>,
}

/// More corners than this isn't something to make while playing.
const MOST: usize = 60_000;
const NEAR: f64 = 1e-4;

#[derive(Clone, Copy)]
struct Corner {
    at: DVec3,
    normal: DVec3,
}

#[derive(Clone, Copy)]
struct Plane {
    normal: DVec3,
    w: f64,
}

/// A flat convex face.
#[derive(Clone)]
struct Face {
    corners: Vec<Corner>,
    plane: Plane,
    color: [u8; 3],
}

impl Face {
    fn new(corners: Vec<Corner>, color: [u8; 3]) -> Option<Self> {
        let normal = (corners[1].at - corners[0].at).cross(corners[2].at - corners[0].at).try_normalize()?;
        Some(Self { plane: Plane { normal, w: normal.dot(corners[0].at) }, corners, color })
    }

    fn flip(&mut self) {
        self.corners.reverse();
        self.corners.iter_mut().for_each(|c| c.normal = -c.normal);
        self.plane = Plane { normal: -self.plane.normal, w: -self.plane.w };
    }
}

impl Plane {
    /// Puts a face on its side of this plane, cut in two if it's on both.
    fn split(&self, face: Face, level: [&mut Vec<Face>; 2], front: &mut Vec<Face>, back: &mut Vec<Face>) {
        let sides: Vec<f64> = face.corners.iter().map(|c| self.normal.dot(c.at) - self.w).collect();
        let (ahead, behind) = (sides.iter().any(|&s| s > NEAR), sides.iter().any(|&s| s < -NEAR));
        match (ahead, behind) {
            (false, false) => {
                let [with, against] = level;
                if self.normal.dot(face.plane.normal) > 0.0 { with.push(face) } else { against.push(face) }
            }
            (true, false) => front.push(face),
            (false, true) => back.push(face),
            (true, true) => {
                let (mut f, mut b) = (Vec::new(), Vec::new());
                for i in 0..sides.len() {
                    let j = (i + 1) % sides.len();
                    let (a, c) = (face.corners[i], face.corners[j]);
                    if sides[i] >= -NEAR {
                        f.push(a);
                    }
                    if sides[i] <= NEAR {
                        b.push(a);
                    }
                    if sides[i] > NEAR && sides[j] < -NEAR || sides[i] < -NEAR && sides[j] > NEAR {
                        let t = sides[i] / (sides[i] - sides[j]);
                        let cut = Corner { at: a.at.lerp(c.at, t), normal: a.normal.lerp(c.normal, t).normalize_or_zero() };
                        f.push(cut);
                        b.push(cut);
                    }
                }
                for (corners, out) in [(f, front), (b, back)] {
                    if corners.len() >= 3 {
                        out.push(Face { corners, ..face.clone() });
                    }
                }
            }
        }
    }
}

/// A BSP tree: what's behind all its planes is inside.
#[derive(Default)]
struct Tree {
    nodes: Vec<Node>,
}

struct Node {
    plane: Plane,
    front: Option<usize>,
    back: Option<usize>,
    faces: Vec<Face>,
}

impl Tree {
    fn of(faces: Vec<Face>) -> Self {
        let mut tree = Tree::default();
        tree.add(faces);
        tree
    }

    fn add(&mut self, faces: Vec<Face>) {
        if faces.is_empty() {
            return;
        }
        if self.nodes.is_empty() {
            self.nodes.push(Node { plane: faces[0].plane, front: None, back: None, faces: Vec::new() });
        }
        let mut todo = vec![(0, faces)];
        while let Some((at, faces)) = todo.pop() {
            let (mut level, mut against, mut front, mut back) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
            let plane = self.nodes[at].plane;
            for face in faces {
                plane.split(face, [&mut level, &mut against], &mut front, &mut back);
            }
            self.nodes[at].faces.append(&mut level);
            self.nodes[at].faces.append(&mut against);
            for (ahead, faces) in [(true, front), (false, back)] {
                if faces.is_empty() {
                    continue;
                }
                let next = if ahead { self.nodes[at].front } else { self.nodes[at].back };
                let next = next.unwrap_or_else(|| {
                    //(a face from the middle of them: trees of round things come out less lopsided)
                    self.nodes.push(Node { plane: faces[faces.len() / 2].plane, front: None, back: None, faces: Vec::new() });
                    let new = self.nodes.len() - 1;
                    *(if ahead { &mut self.nodes[at].front } else { &mut self.nodes[at].back }) = Some(new);
                    new
                });
                todo.push((next, faces));
            }
        }
    }

    fn invert(&mut self) {
        for node in &mut self.nodes {
            node.faces.iter_mut().for_each(Face::flip);
            node.plane = Plane { normal: -node.plane.normal, w: -node.plane.w };
            std::mem::swap(&mut node.front, &mut node.back);
        }
    }

    /// The parts of these faces that aren't inside.
    fn clip(&self, faces: Vec<Face>) -> Vec<Face> {
        if self.nodes.is_empty() {
            return faces;
        }
        let mut out = Vec::new();
        let mut todo = vec![(0, faces)];
        while let Some((at, faces)) = todo.pop() {
            let node = &self.nodes[at];
            let (mut front, mut back) = (Vec::new(), Vec::new());
            for face in faces {
                let (mut with, mut against) = (Vec::new(), Vec::new());
                node.plane.split(face, [&mut with, &mut against], &mut front, &mut back);
                front.append(&mut with);
                back.append(&mut against);
            }
            match node.front {
                Some(next) if !front.is_empty() => todo.push((next, front)),
                _ => out.append(&mut front),
            }
            if let Some(next) = node.back.filter(|_| !back.is_empty()) {
                todo.push((next, back));
            }
        }
        out
    }

    fn clip_to(&mut self, other: &Tree) {
        for node in &mut self.nodes {
            node.faces = other.clip(std::mem::take(&mut node.faces));
        }
    }

    fn faces(self) -> Vec<Face> {
        self.nodes.into_iter().flat_map(|n| n.faces).collect()
    }
}

fn join(op: Op, a: Vec<Face>, b: Vec<Face>) -> Vec<Face> {
    if a.is_empty() || b.is_empty() {
        return match op {
            Op::Union => a.into_iter().chain(b).collect(),
            Op::Subtract => a,
            Op::Intersect => Vec::new(),
        };
    }
    let (mut a, mut b) = (Tree::of(a), Tree::of(b));
    //(all three are the same steps, on one or other turned inside out)
    if op != Op::Union {
        a.invert();
    }
    if op == Op::Intersect {
        b.invert();
    }
    a.clip_to(&b);
    b.clip_to(&a);
    b.invert();
    b.clip_to(&a);
    b.invert();
    a.add(b.faces());
    if op != Op::Union {
        a.invert();
    }
    a.faces()
}

impl Piece {
    fn faces(&self) -> Option<Vec<Face>> {
        let round = |points: Vec<rapier3d::math::Vector>, triangles: Vec<[u32; 3]>| (points.iter().map(|p| crate::physics::gv(*p)).collect::<Vec<Vec3>>(), triangles);
        let (points, triangles) = match &self.what {
            What::Cut(recipe) => {
                let at = self.at.as_dmat4();
                return Some(recipe.faces()?.into_iter().filter_map(|f| {
                    let turn = glam::DMat3::from_mat4(at);
                    let corners = f.corners.iter().map(|c| Corner { at: at.transform_point3(c.at), normal: (turn * c.normal).normalize_or_zero() }).collect();
                    Face::new(corners, f.color)
                }).collect());
            }
            What::Model(path) => (*crate::terrain::surface(path)?).clone(),
            What::Shape(name) => match name.as_str() {
                "sphere" => {
                    let (p, t) = rapier3d::geometry::Ball::new(0.5).to_trimesh(20, 12);
                    round(p, t)
                }
                "cylinder" => {
                    let (p, t) = rapier3d::geometry::Cylinder::new(0.5, 0.5).to_trimesh(24);
                    let (p, t) = round(p, t);
                    //(Roblox's lie along X)
                    (p.iter().map(|p| Vec3::new(-p.y, p.x, p.z)).collect(), t)
                }
                name => {
                    let corners: Vec<_> = crate::shapes::corners(name)?.into_iter().map(crate::physics::rv).collect();
                    let (p, t) = rapier3d::geometry::ConvexPolyhedron::from_convex_hull(&corners)?.to_trimesh();
                    round(p, t)
                }
            },
        };
        let turn = glam::Mat3::from_mat4(self.at).inverse().transpose();
        let faces = triangles.iter().filter_map(|t| {
            let t = if self.at.determinant() < 0.0 { [t[0], t[2], t[1]] } else { *t };
            let own = t.map(|i| points[i as usize]);
            let flat = (own[1] - own[0]).cross(own[2] - own[0]).normalize_or_zero();
            let corners = own.map(|p| {
                let normal = match &self.what {
                    What::Shape(name) if name == "sphere" => p,
                    What::Shape(name) if name == "cylinder" && flat.x.abs() < 0.5 => p.with_x(0.0),
                    _ => flat,
                };
                Corner { at: self.at.transform_point3(p).as_dvec3(), normal: (turn * normal).normalize_or_zero().as_dvec3() }
            });
            Face::new(corners.to_vec(), self.color)
        });
        Some(faces.collect())
    }
}

impl Recipe {
    fn faces(&self) -> Option<Vec<Face>> {
        let mut pieces = self.pieces.iter();
        let mut all = pieces.next()?.faces()?;
        for piece in pieces {
            all = join(self.op, all, piece.faces()?);
            if all.len() > MOST {
                return None;
            }
        }
        Some(all)
    }

    /// The model's name.
    pub fn path(&self) -> String {
        format!("{SOLID}{}", serde_json::to_string(self).unwrap_or_default())
    }

    pub fn read(path: &str) -> Option<Self> {
        serde_json::from_str(path.strip_prefix(SOLID)?).ok()
    }

    /// Whether it has more colours than one.
    pub fn colorful(&self) -> bool {
        let mut colors = Vec::new();
        self.colors(&mut colors);
        colors.iter().any(|c| *c != colors[0])
    }

    fn colors(&self, out: &mut Vec<[u8; 3]>) {
        for piece in &self.pieces {
            match &piece.what {
                What::Cut(recipe) => recipe.colors(out),
                _ => out.push(piece.color),
            }
        }
    }

    /// The shape, made to fit a box one across (as every part's is), with how big it is and
    /// where its middle is from the first piece. None: there's nothing left.
    pub fn make(&self) -> Option<(Mesh, Vec3, Vec3)> {
        let faces = self.faces().filter(|f| !f.is_empty())?;
        let all = || faces.iter().flat_map(|f| &f.corners).map(|c| c.at.as_vec3());
        let (low, high) = all().fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(l, h), p| (l.min(p), h.max(p)));
        let (size, middle) = ((high - low).max(Vec3::splat(0.001)), (high + low) / 2.0);
        let colorful = self.colorful();
        let mut mesh = Mesh::default();
        for f in &faces {
            let from = mesh.positions.len() as u32;
            for c in &f.corners {
                mesh.positions.push((c.at.as_vec3() - middle) / size);
                //(normals are turned back by the part's size when it's drawn)
                mesh.normals.push((c.normal.as_vec3() * size).normalize_or_zero());
                if colorful {
                    mesh.colors.push([f.color[0], f.color[1], f.color[2], 255]);
                }
            }
            mesh.triangles.extend((1..f.corners.len() as u32 - 1).map(|i| [from, from + i, from + i + 1]));
        }
        Some((mesh, size, middle))
    }
}

/// A part as a piece: `from` is where the first one is.
pub fn piece(e: &crate::scene::Entity, world: Mat4, from: Mat4) -> Option<Piece> {
    let (shape, world) = e.solid(world);
    let what = match shape {
        Shape::None => return None,
        Shape::Primitive(name) => What::Shape(name),
        Shape::Model(path) => match Recipe::read(&path) {
            Some(recipe) => {
                //(its faces are where they were about its own first piece: back to there)
                let (_, size, middle) = recipe.make()?;
                let at = from.inverse() * world * Mat4::from_scale(size.recip()) * Mat4::from_translation(-middle);
                return Some(Piece { what: What::Cut(Box::new(recipe)), at, color: [255; 3] });
            }
            None => What::Model(path),
        },
    };
    let color = (e.color.truncate().clamp(Vec3::ZERO, Vec3::ONE) * 255.0).round().as_u8vec3().to_array();
    Some(Piece { what, at: from.inverse() * world, color })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cube(at: Vec3, size: f32) -> Piece {
        Piece { what: What::Shape("cube".into()), at: Mat4::from_scale_rotation_translation(Vec3::splat(size), glam::Quat::IDENTITY, at), color: [255, 0, 0] }
    }

    /// How much is inside, by its triangles.
    fn volume((mesh, size, _): &(Mesh, Vec3, Vec3)) -> f32 {
        let p = |i: u32| mesh.positions[i as usize] * *size;
        mesh.triangles.iter().map(|t| p(t[0]).dot(p(t[1]).cross(p(t[2]))) / 6.0).sum()
    }

    #[test]
    fn joins_cuts_and_meets() {
        let pieces = vec![cube(Vec3::ZERO, 4.0), cube(Vec3::splat(2.0), 4.0)];
        for (op, want, size) in [(Op::Union, 120.0, 6.0), (Op::Subtract, 56.0, 4.0), (Op::Intersect, 8.0, 2.0)] {
            let made = Recipe { op, pieces: pieces.clone() }.make().unwrap();
            assert!((volume(&made) - want).abs() < 0.01, "{op:?} {}", volume(&made));
            assert!(made.1.abs_diff_eq(Vec3::splat(size), 1e-3), "{op:?} {}", made.1);
        }
        let apart = vec![cube(Vec3::ZERO, 1.0), cube(Vec3::splat(5.0), 1.0)];
        assert!(Recipe { op: Op::Intersect, pieces: apart }.make().is_none());
    }

    /// A hole drilled through, and one already cut cut again; and its name is all it takes.
    #[test]
    fn round_holes_and_again() {
        let drill = Piece { what: What::Shape("cylinder".into()), at: Mat4::from_scale(Vec3::new(8.0, 2.0, 2.0)), color: [0, 0, 255] };
        let once = Recipe { op: Op::Subtract, pieces: vec![cube(Vec3::ZERO, 4.0), drill] };
        let made = once.make().unwrap();
        assert!((volume(&made) - (64.0 - 4.0 * std::f32::consts::PI)).abs() < 0.3, "{}", volume(&made));
        assert_eq!(made.0.colors.len(), made.0.positions.len());
        let ball = Piece { what: What::Shape("sphere".into()), at: Mat4::from_scale(Vec3::splat(4.8)), color: [0, 255, 0] };
        let twice = Recipe { op: Op::Intersect, pieces: vec![Piece { what: What::Cut(Box::new(once)), at: Mat4::IDENTITY, color: [0; 3] }, ball] };
        let again = Recipe::read(&twice.path()).unwrap().make().unwrap();
        assert!(volume(&again) > 20.0 && volume(&again) < volume(&made));
    }
}
