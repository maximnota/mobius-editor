//! Surfaces of two objects that lie in exactly the same place (a stripe flush with its wall): the
//! depth buffer can't tell which is in front, so they'd flicker through each other as the camera
//! moves. `settle` finds them and says which one shows, with `Material::depth_order`.
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use glam::{Mat4, Vec2, Vec3};

use crate::scene::{EntityId, Scene, Shape};

/// Surfaces nearer than this (in studs) can flicker from as far as they can be made out. (Those
/// further apart are `clearance`'s to keep apart: an order for whole objects can't, as one is in
/// front of another in one place and behind it in the next.)
const CLOSE: f32 = 0.01;
/// Nearer than this, neither is really in front.
const SAME: f32 = 0.0005;
/// Triangles (and overlaps) smaller than this, in square studs, are too small to notice.
const SMALL: f32 = 0.05;
const HIGHEST: u8 = 6;

struct Face {
    object: usize,
    /// How far along its normal the plane is.
    depth: f32,
    corners: [Vec2; 3],
    low: Vec2,
    high: Vec2,
}

/// Gives overlapping surfaces that look different an order: the one a hair in front shows, or
/// if neither is, the smaller object (it's the detail on the bigger one).
pub fn settle(scene: &mut Scene, project: &Path) {
    let cube = crate::shapes::cube();
    let mut models: HashMap<String, Vec<[Vec3; 3]>> = HashMap::new();
    let mut objects: Vec<EntityId> = Vec::new();
    let mut areas: Vec<f32> = Vec::new();
    //triangles by which way they face
    let mut facing: BTreeMap<[i32; 3], Vec<Face>> = BTreeMap::new();
    for e in &scene.entities {
        if e.material.terrain.is_some() || e.color.w < 1.0 || !scene.active_in_hierarchy(e.id) {
            continue;
        }
        let triangles = match &e.shape {
            Shape::Primitive(p) if p == "cube" => &cube,
            Shape::Model(path) => models.entry(path.clone()).or_insert_with(|| {
                let text = std::fs::read_to_string(project.join(path)).unwrap_or_default();
                let (points, triangles) = crate::terrain::read_obj(&text);
                triangles.iter().map(|t| t.map(|i| points[i as usize])).collect()
            }),
            _ => continue,
        };
        let world: Mat4 = e.drawn(scene.world_matrix(e.id));
        let mut total = 0.0;
        for corners in triangles {
            let corners = corners.map(|p| world.transform_point3(p));
            let cross = (corners[1] - corners[0]).cross(corners[2] - corners[0]);
            let area = cross.length() / 2.0;
            total += area;
            if area < SMALL {
                continue;
            }
            let normal = cross / (area * 2.0);
            let key = (normal * 32.0).round().as_ivec3().to_array();
            //(flattened the same way for every triangle that faces this way)
            let (right, up) = Vec3::from(key.map(|k| k as f32)).normalize().any_orthonormal_pair();
            let flat = corners.map(|p| Vec2::new(p.dot(right), p.dot(up)));
            facing.entry(key).or_default().push(Face {
                object: objects.len(),
                depth: normal.dot(corners[0]),
                corners: flat,
                low: flat[0].min(flat[1]).min(flat[2]),
                high: flat[0].max(flat[1]).max(flat[2]),
            });
        }
        objects.push(e.id);
        areas.push(total);
    }

    //how much of the first of each pair is in front of the second (less than 0: behind)
    let mut pairs: BTreeMap<(usize, usize), f32> = BTreeMap::new();
    for faces in facing.values_mut() {
        faces.sort_by(|a, b| a.depth.total_cmp(&b.depth));
        for (i, a) in faces.iter().enumerate() {
            for b in faces[i + 1..].iter().take_while(|b| b.depth - a.depth < CLOSE) {
                if a.object == b.object || a.low.cmpge(b.high).any() || b.low.cmpge(a.high).any() {
                    continue;
                }
                let shared = overlap(&a.corners, &b.corners);
                if shared < SMALL {
                    continue;
                }
                let first = a.object.min(b.object);
                let lead = if b.depth - a.depth < SAME { 0.0 } else if b.object == first { shared } else { -shared };
                *pairs.entry((first, a.object.max(b.object))).or_default() += lead;
            }
        }
    }

    let behind: Vec<(usize, usize)> = pairs.into_iter()
        .filter(|((a, b), _)| !alike(scene, objects[*a], objects[*b]))
        .map(|((a, b), lead)| {
            let first_wins = if lead == 0.0 { areas[a] < areas[b] } else { lead > 0.0 };
            if first_wins { (b, a) } else { (a, b) }
        })
        .collect();
    let mut orders = vec![0u8; objects.len()];
    for _ in 0..HIGHEST {
        for &(under, over) in &behind {
            orders[over] = orders[over].max((orders[under] + 1).min(HIGHEST));
        }
    }
    let orders: HashMap<EntityId, u8> = objects.into_iter().zip(orders).filter(|(_, o)| *o > 0).collect();
    for e in scene.entities_mut() {
        let mut order = orders.get(&e.id).copied().unwrap_or(0);
        //a picture stays on top of what it's on
        if matches!(&e.shape, Shape::Primitive(p) if p == "quad") {
            order = order.max(e.parent.and_then(|p| orders.get(&p)).copied().unwrap_or(0));
        }
        if order > 0 {
            e.material.depth_order = order;
        }
    }
}

/// Whether two objects look the same, so it can't be seen which one shows.
fn alike(scene: &Scene, a: EntityId, b: EntityId) -> bool {
    let (Some(a), Some(b)) = (scene.get(a), scene.get(b)) else { return true };
    a.color.abs_diff_eq(b.color, 0.01) && a.texture == b.texture && a.material.tile == b.material.tile && a.material.normal_map == b.material.normal_map
}

/// The area two triangles share (both counter-clockwise).
fn overlap(a: &[Vec2; 3], b: &[Vec2; 3]) -> f32 {
    let mut shape = a.to_vec();
    for i in 0..3 {
        let (from, to) = (b[i], b[(i + 1) % 3]);
        let side = |p: Vec2| (to - from).perp_dot(p - from);
        let before = std::mem::take(&mut shape);
        for (k, &p) in before.iter().enumerate() {
            let q = before[(k + 1) % before.len()];
            let (sp, sq) = (side(p), side(q));
            if sp >= 0.0 {
                shape.push(p);
            }
            if (sp >= 0.0) != (sq >= 0.0) {
                shape.push(p.lerp(q, sp / (sp - sq)));
            }
        }
        if shape.len() < 3 {
            return 0.0;
        }
    }
    (1..shape.len() - 1).map(|k| (shape[k] - shape[0]).perp_dot(shape[k + 1] - shape[0])).sum::<f32>().abs() / 2.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::Entity;
    use glam::Vec4;

    fn part(scene: &mut Scene, at: Vec3, size: Vec3, color: Vec4) -> EntityId {
        let mut e = Entity { color, shape: Shape::Primitive("cube".into()), ..Default::default() };
        e.transform.position = at;
        e.transform.scale = size;
        scene.add(e)
    }

    #[test]
    fn cubes_face_out() {
        for t in crate::shapes::cube() {
            assert!((t[1] - t[0]).cross(t[2] - t[0]).dot(t[0]) > 0.0);
        }
    }

    #[test]
    fn settles_which_shows() {
        let (cream, teal) = (Vec4::new(1.0, 0.9, 0.6, 1.0), Vec4::new(0.3, 0.8, 0.7, 1.0));
        let mut scene = Scene::default();
        let wall = part(&mut scene, Vec3::ZERO, Vec3::new(20.0, 10.0, 1.0), cream);
        //flush with the wall
        let band = part(&mut scene, Vec3::ZERO, Vec3::new(8.0, 2.0, 1.0), teal);
        //a hair out from the band, though it's bigger
        let sign = part(&mut scene, Vec3::ZERO, Vec3::new(9.0, 1.0, 1.004), cream);
        //flush but the same colour, and well apart
        let same = part(&mut scene, Vec3::new(-8.0, 0.0, 0.0), Vec3::new(2.0, 2.0, 1.0), cream);
        let far = part(&mut scene, Vec3::new(0.0, 0.0, 5.0), Vec3::ONE, teal);
        settle(&mut scene, Path::new(""));
        let order = |id| scene.get(id).unwrap().material.depth_order;
        assert_eq!([wall, band, same, far].map(order), [0, 1, 0, 0]);
        assert_eq!(order(sign), 2);
    }
}
