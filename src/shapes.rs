//! Built-in shapes: the engine's primitives plus a few the editor makes itself (wedge, corner
//! wedge, cylinder), which Roblox places use a lot, and rounded boxes ("roundbox", and the
//! rounder "softbox") for the default character. All of them fit the -0.5..0.5 box.

#[cfg(not(mobius_server))]
use glam::Vec2;
use glam::Vec3;
#[cfg(not(mobius_server))]
use mobius_game_engine::{MeshSource, Vertex};

fn normalise(name: &str) -> String {
    name.chars().filter(|c| !matches!(c, ' ' | '_' | '-')).flat_map(char::to_lowercase).collect()
}

/// Whether `name` is a built-in shape of either kind.
#[cfg(not(mobius_server))]
pub fn known(name: &str) -> bool {
    mesh(name).is_some()
}

/// Whether `name` is a built-in shape (a server knows the names, not the meshes).
#[cfg(mobius_server)]
pub fn known(name: &str) -> bool {
    NAMES.contains(&normalise(name).as_str())
}

/// Every built-in shape's name (normalised).
#[cfg(any(mobius_server, test))]
pub const NAMES: [&str; 15] = ["cube", "plane", "sphere", "pyramid", "circle", "triangle", "quad", "mobius", "wedge", "cornerwedge", "cylinder", "roundbox", "softbox", "pillar", "head"];

/// The mesh for a built-in shape name ("cube", "Wedge", "corner_wedge"...).
#[cfg(not(mobius_server))]
pub fn mesh(name: &str) -> Option<MeshSource<'static>> {
    if let Some(primitive) = crate::names::primitive(name) {
        return Some(MeshSource::Primitive(primitive));
    }
    let (vertices, indices) = match normalise(name).as_str() {
        "wedge" => wedge(),
        "cornerwedge" => corner_wedge(),
        "cylinder" => cylinder(32),
        "roundbox" => rounded_box(0.14),
        "softbox" => rounded_box(0.3),
        "pillar" => turned(&[(0.0, 0.5), (0.5, 0.5), (0.5, -0.5), (0.0, -0.5)], 32, false),
        "head" => turned(&[(0.0, 0.5), (0.3, 0.5), (0.42, 0.45), (0.48, 0.36), (0.5, 0.25), (0.5, -0.25), (0.48, -0.36), (0.42, -0.45), (0.3, -0.5), (0.0, -0.5)], 32, true),
        name if name.starts_with("truss") => truss(name),
        _ => return None,
    };
    Some(MeshSource::Custom(vertices, indices))
}

/// Collects triangles, turning each one so it faces the way its normals point.
#[cfg(not(mobius_server))]
#[derive(Default)]
struct Builder {
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
}

#[cfg(not(mobius_server))]
impl Builder {
    fn triangle(&mut self, points: [Vec3; 3], normals: [Vec3; 3]) {
        let facing = (points[1] - points[0]).cross(points[2] - points[0]);
        let order = if facing.dot(normals[0] + normals[1] + normals[2]) < 0.0 { [0, 2, 1] } else { [0, 1, 2] };
        let n = (normals[0] + normals[1] + normals[2]).normalize_or(Vec3::Y);
        for i in order {
            let uv = planar_uv(points[i], n);
            self.indices.push(self.vertices.len() as u32);
            self.vertices.push(Vertex::new(points[i].into(), normals[i].into(), uv.into()));
        }
    }

    /// A flat polygon (corners in order around it) facing away from `inside`.
    fn face(&mut self, corners: &[Vec3], inside: Vec3) {
        let centre = corners.iter().copied().sum::<Vec3>() / corners.len() as f32;
        let mut normal = (corners[1] - corners[0]).cross(corners[2] - corners[0]).normalize_or(Vec3::Y);
        if normal.dot(centre - inside) < 0.0 {
            normal = -normal;
        }
        for i in 1..corners.len() - 1 {
            self.triangle([corners[0], corners[i], corners[i + 1]], [normal; 3]);
        }
    }

    fn finish(self) -> (Vec<Vertex>, Vec<u32>) {
        (self.vertices, self.indices)
    }
}

/// Texture coordinates from the two axes the face lies mostly along.
#[cfg(not(mobius_server))]
fn planar_uv(p: Vec3, normal: Vec3) -> Vec2 {
    let a = normal.abs();
    let uv = if a.x >= a.y && a.x >= a.z {
        Vec2::new(p.z, p.y)
    } else if a.y >= a.z {
        Vec2::new(p.x, p.z)
    } else {
        Vec2::new(p.x, p.y)
    };
    uv + Vec2::splat(0.5)
}

/// Roblox's wedge: a full bottom and back (+Z), sloping down to the front (-Z).
#[cfg(not(mobius_server))]
fn wedge() -> (Vec<Vertex>, Vec<u32>) {
    let h = 0.5;
    let (a, b, c, d) = (Vec3::new(-h, -h, -h), Vec3::new(h, -h, -h), Vec3::new(h, -h, h), Vec3::new(-h, -h, h));
    let (e, f) = (Vec3::new(-h, h, h), Vec3::new(h, h, h));
    let inside = Vec3::new(0.0, -0.2, 0.2);
    let mut m = Builder::default();
    m.face(&[a, b, c, d], inside); // bottom
    m.face(&[d, c, f, e], inside); // back
    m.face(&[a, b, f, e], inside); // slope
    m.face(&[a, d, e], inside); // left
    m.face(&[b, c, f], inside); // right
    m.finish()
}

/// Roblox's corner wedge: a square bottom rising to a point above its right front corner.
#[cfg(not(mobius_server))]
fn corner_wedge() -> (Vec<Vertex>, Vec<u32>) {
    let h = 0.5;
    let (a, b, c, d) = (Vec3::new(-h, -h, -h), Vec3::new(h, -h, -h), Vec3::new(h, -h, h), Vec3::new(-h, -h, h));
    let top = Vec3::new(h, h, -h);
    let inside = Vec3::new(0.2, -0.3, -0.2);
    let mut m = Builder::default();
    m.face(&[a, b, c, d], inside); // bottom
    m.face(&[b, c, top], inside); // right
    m.face(&[a, b, top], inside); // front
    m.face(&[a, d, top], inside); // left slope
    m.face(&[d, c, top], inside); // back slope
    m.finish()
}

/// A cylinder lying along X, like Roblox's: length 1, diameter 1.
#[cfg(not(mobius_server))]
fn cylinder(segments: u32) -> (Vec<Vertex>, Vec<u32>) {
    use std::f32::consts::TAU;
    let ring = |i: u32| {
        let t = i as f32 / segments as f32 * TAU;
        Vec3::new(0.0, t.cos(), t.sin())
    };
    let mut m = Builder::default();
    for i in 0..segments {
        let (n0, n1) = (ring(i), ring(i + 1));
        let (p0, p1) = (n0 * 0.5, n1 * 0.5);
        let (l, r) = (Vec3::new(-0.5, 0.0, 0.0), Vec3::new(0.5, 0.0, 0.0));
        m.triangle([p0 + l, p0 + r, p1 + r], [n0, n0, n1]);
        m.triangle([p0 + l, p1 + r, p1 + l], [n0, n1, n1]);
        m.triangle([r, p0 + r, p1 + r], [Vec3::X; 3]);
        m.triangle([l, p1 + l, p0 + l], [Vec3::NEG_X; 3]);
    }
    m.finish()
}

/// An outline (distance from the middle, height) turned round the Y axis, its corners smoothed
/// over or sharp.
#[cfg(not(mobius_server))]
fn turned(outline: &[(f32, f32)], segments: u32, smooth: bool) -> (Vec<Vertex>, Vec<u32>) {
    use std::f32::consts::TAU;
    let out = |a: (f32, f32), b: (f32, f32)| Vec2::new(a.1 - b.1, b.0 - a.0).normalize_or_zero();
    let sides: Vec<Vec2> = outline.windows(2).map(|w| out(w[0], w[1])).collect();
    let corner = |i: usize| (sides[i.saturating_sub(1)] + sides[i.min(sides.len() - 1)]).normalize_or_zero();
    let mut m = Builder::default();
    for s in 0..segments {
        let [a, b] = [s, s + 1].map(|s| (s as f32 / segments as f32 * TAU).sin_cos());
        let at = |(x, y): (f32, f32), (sin, cos): (f32, f32)| Vec3::new(x * cos, y, x * sin);
        for (i, &side) in sides.iter().enumerate() {
            let (top, bottom) = (outline[i], outline[i + 1]);
            let (n0, n1) = if smooth { (corner(i), corner(i + 1)) } else { (side, side) };
            let n = |n: Vec2, t| at((n.x, n.y), t);
            m.triangle([at(top, a), at(bottom, a), at(bottom, b)], [n(n0, a), n(n1, a), n(n1, b)]);
            m.triangle([at(top, a), at(bottom, b), at(top, b)], [n(n0, a), n(n1, b), n(n0, b)]);
        }
    }
    m.finish()
}

/// A TrussPart's shape, which goes by how many 2-stud sections it has each way.
pub fn truss_name(size: Vec3) -> String {
    let n = (size / 2.0).round().max(Vec3::ONE).min(Vec3::splat(64.0)).as_uvec3();
    format!("truss {}x{}x{}", n.x, n.y, n.z)
}

/// Bars along the edges of every section, and one slanting across each of its outer sides.
#[cfg(not(mobius_server))]
fn truss(name: &str) -> (Vec<Vertex>, Vec<u32>) {
    let mut counts = name.trim_start_matches("truss").split('x').map(|n| n.parse::<u32>().unwrap_or(1).clamp(1, 64));
    let n = [0; 3].map(|_| counts.next().unwrap_or(1));
    let cells = Vec3::from(n.map(|n| n as f32));
    let mut m = Builder::default();
    //a square bar from one point to another, in sections
    let mut bar = |from: Vec3, to: Vec3, width: f32| {
        let along = (to - from).normalize();
        let (u, v) = along.any_orthonormal_pair();
        let at = |end: Vec3, (a, b): (f32, f32)| (end + (u * a + v * b) * width) / cells - 0.5;
        let corners = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];
        for i in 0..4 {
            let (c, d) = (corners[i], corners[(i + 1) % 4]);
            m.face(&[at(from, c), at(from, d), at(to, d), at(to, c)], (from + to) / 2.0 / cells - 0.5);
        }
    };
    let long = (0..3).max_by_key(|&i| n[i]).unwrap_or(1);
    let (p, q) = ((long + 1) % 3, (long + 2) % 3);
    let point = |l: f32, a: f32, b: f32| {
        let mut v = Vec3::ZERO;
        v[long] = l;
        v[p] = a;
        v[q] = b;
        v
    };
    let edge = 0.08;
    let (length, wide, deep) = (cells[long], cells[p], cells[q]);
    let ends = |size: f32| [edge, size - edge];
    for a in ends(wide) {
        for b in ends(deep) {
            bar(point(0.0, a, b), point(length, a, b), edge);
        }
    }
    for l in 0..=n[long] {
        let l = (l as f32).clamp(edge, length - edge);
        for a in ends(wide) {
            bar(point(l, a, 0.0), point(l, a, deep), edge);
        }
        for b in ends(deep) {
            bar(point(l, 0.0, b), point(l, wide, b), edge);
        }
    }
    for l in 0..n[long] {
        let (l, turn) = (l as f32, l % 2 == 1);
        let (from, to) = if turn { (l + 1.0, l) } else { (l, l + 1.0) };
        for a in ends(wide) {
            bar(point(from, a, edge), point(to, a, deep - edge), edge * 0.6);
        }
        for b in ends(deep) {
            bar(point(from, edge, b), point(to, wide - edge, b), edge * 0.6);
        }
    }
    m.finish()
}

/// A box with its edges and corners rounded off by `radius`: each face is a grid, flat in
/// the middle, whose outer rows bend round onto the next face.
#[cfg(not(mobius_server))]
fn rounded_box(radius: f32) -> (Vec<Vertex>, Vec<u32>) {
    use std::f32::consts::FRAC_PI_2;
    let inner = 0.5 - radius;
    //the grid lines along each face: evenly spaced round the bend, then straight across
    let bend = 4;
    let mut lines: Vec<f32> = (0..=bend).map(|k| -inner - radius * (k as f32 / bend as f32 * FRAC_PI_2).cos()).collect();
    lines.extend(lines.clone().iter().rev().map(|t| -t));
    let mut m = Builder::default();
    let round = |p: Vec3, face: Vec3| {
        let core = p.clamp(Vec3::splat(-inner), Vec3::splat(inner));
        let normal = (p - core).normalize_or(face);
        (core + normal * radius, normal)
    };
    for axis in 0..3 {
        for sign in [-1.0f32, 1.0] {
            let mut face = Vec3::ZERO;
            face[axis] = sign;
            let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
            let at = |a: f32, b: f32| {
                let mut p = face * 0.5;
                p[u] = a;
                p[v] = b;
                round(p, face)
            };
            for i in 0..lines.len() - 1 {
                for j in 0..lines.len() - 1 {
                    let c = [at(lines[i], lines[j]), at(lines[i + 1], lines[j]), at(lines[i + 1], lines[j + 1]), at(lines[i], lines[j + 1])];
                    if (c[0].0 - c[2].0).length_squared() < 1e-10 {
                        continue;
                    }
                    m.triangle([c[0].0, c[1].0, c[2].0], [c[0].1, c[1].1, c[2].1]);
                    m.triangle([c[0].0, c[2].0, c[3].0], [c[0].1, c[2].1, c[3].1]);
                }
            }
        }
    }
    m.finish()
}

/// The "cube" shape's triangles.
pub fn cube() -> Vec<[Vec3; 3]> {
    let mut out = Vec::new();
    for axis in 0..3 {
        for side in [-0.5f32, 0.5] {
            let corner = |u: f32, v: f32| {
                let mut p = Vec3::ZERO;
                p[axis] = side;
                //(turned over on the near side, so it faces out)
                p[(axis + 1) % 3] = u * side.signum();
                p[(axis + 2) % 3] = v;
                p
            };
            let [a, b, c, d] = [corner(-0.5, -0.5), corner(0.5, -0.5), corner(0.5, 0.5), corner(-0.5, 0.5)];
            out.extend([[a, b, c], [a, c, d]]);
        }
    }
    out
}

/// The corners of a built-in shape that's a convex polyhedron, for collisions (None for the
/// round ones, which physics has exact shapes for).
pub fn corners(name: &str) -> Option<Vec<Vec3>> {
    let h = 0.5;
    let bottom = [Vec3::new(-h, -h, -h), Vec3::new(h, -h, -h), Vec3::new(h, -h, h), Vec3::new(-h, -h, h)];
    let mut points = bottom.to_vec();
    match normalise(name).as_str() {
        "cube" | "roundbox" | "softbox" | "head" | "pillar" => points.extend(bottom.map(|p| p + Vec3::Y)),
        "wedge" => points.extend([Vec3::new(-h, h, h), Vec3::new(h, h, h)]),
        "cornerwedge" => points.push(Vec3::new(h, h, -h)),
        "pyramid" => points.push(Vec3::new(0.0, h, 0.0)),
        name if name.starts_with("truss") => points.extend(bottom.map(|p| p + Vec3::Y)),
        _ => return None,
    }
    Some(points)
}

#[cfg(all(test, not(mobius_server)))]
mod tests {
    #[test]
    fn the_servers_list_of_names_is_every_shape() {
        for name in super::NAMES {
            assert!(super::mesh(name).is_some(), "{name} has no mesh");
        }
        assert!(super::mesh("teapot").is_none());
    }
}
