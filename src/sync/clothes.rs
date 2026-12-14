//! Shirts, Pants and T-shirts (ShirtGraphics): Roblox's clothing templates, drawn over a figure's
//! blocks (or, on Mobius's own figures, over the pieces drawn in their place) like decals, so a
//! part's own colour shows where the picture has none.
use std::collections::HashMap;
use std::path::Path;

use glam::{Mat4, Vec2, Vec3};

use super::{w, Sync};
use crate::constraints::class;
use crate::scene::Scene;

/// How big a template is, and where each block's faces are on it: front, back, right, left, top
/// and bottom (from the left and the top, then how wide and high).
const TEMPLATE: Vec2 = Vec2::new(585.0, 559.0);
type Faces = [[f32; 4]; 6];
const TORSO: Faces = [
    [231.0, 74.0, 128.0, 128.0], [427.0, 74.0, 128.0, 128.0], [165.0, 74.0, 64.0, 128.0],
    [361.0, 74.0, 64.0, 128.0], [231.0, 8.0, 128.0, 64.0], [231.0, 204.0, 128.0, 64.0],
];
const RIGHT: Faces = [
    [217.0, 355.0, 64.0, 128.0], [85.0, 355.0, 64.0, 128.0], [151.0, 355.0, 64.0, 128.0],
    [19.0, 355.0, 64.0, 128.0], [217.0, 289.0, 64.0, 64.0], [217.0, 485.0, 64.0, 64.0],
];
const LEFT: Faces = [
    [308.0, 355.0, 64.0, 128.0], [440.0, 355.0, 64.0, 128.0], [506.0, 355.0, 64.0, 128.0],
    [374.0, 355.0, 64.0, 128.0], [308.0, 289.0, 64.0, 64.0], [308.0, 485.0, 64.0, 64.0],
];
/// Which way each of those faces looks, and which way is right and up on it, seen from outside.
const WAYS: [[Vec3; 3]; 6] = [
    [Vec3::NEG_Z, Vec3::NEG_X, Vec3::Y], [Vec3::Z, Vec3::X, Vec3::Y], [Vec3::X, Vec3::NEG_Z, Vec3::Y],
    [Vec3::NEG_X, Vec3::Z, Vec3::Y], [Vec3::Y, Vec3::NEG_X, Vec3::Z], [Vec3::NEG_Y, Vec3::NEG_X, Vec3::NEG_Z],
];

/// The blocks each garment covers, by their place in `avatar::PARTS`.
fn covered(garment: &str) -> &'static [usize] {
    match garment {
        "Shirt" => &[0, 2, 3],
        "Pants" => &[0, 4, 5],
        _ => &[0],
    }
}

/// Objects drawing one garment's picture over one mesh, used again each time.
#[derive(Default)]
pub struct Clothes {
    /// A garment's mesh over a block (or over one piece of Mobius's figure on that block).
    meshes: HashMap<Over, w::MeshId>,
    objects: HashMap<Over, (Vec<w::ObjectId>, usize)>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Over {
    part: usize,
    piece: Option<usize>,
    /// A T-shirt's picture is all on the front, not a template.
    graphic: bool,
}

/// Triangles (corners in the block's own space, from -0.5 to 0.5, with how they're shaded) with
/// the garment's picture on them.
fn cover(over: Over, corners: impl Iterator<Item = (Vec3, Vec3, w::Vertex)>) -> (Vec<w::Vertex>, Vec<u32>) {
    let faces = match over.part { 0 => &TORSO, 3 | 5 => &RIGHT, _ => &LEFT };
    let corners: Vec<_> = corners.collect();
    let mut made = Vec::new();
    for triangle in corners.chunks_exact(3) {
        let out: Vec3 = triangle.iter().map(|c| c.1).sum();
        let face = (0..6).max_by(|&a, &b| out.dot(WAYS[a][0]).total_cmp(&out.dot(WAYS[b][0]))).unwrap_or(0);
        if over.graphic && face != 0 {
            continue;
        }
        let [_, right, up] = WAYS[face];
        let [left, top, wide, high] = if over.graphic { [0.0, 0.0, TEMPLATE.x, TEMPLATE.y] } else { faces[face] };
        for (at, _, vertex) in triangle {
            let on = Vec2::new(at.dot(right) + 0.5, 0.5 - at.dot(up)).clamp(Vec2::splat(0.01), Vec2::splat(0.99));
            let p = (Vec2::new(left, top) + on * Vec2::new(wide, high)) / TEMPLATE;
            made.push(w::Vertex { tex_coord: [p.x, 1.0 - p.y], color: [255; 4], ..*vertex });
        }
    }
    let indices = (0..made.len() as u32).collect();
    (made, indices)
}

/// A plain block's corners.
fn block() -> impl Iterator<Item = (Vec3, Vec3, w::Vertex)> {
    WAYS.into_iter().flat_map(|[out, right, up]| {
        [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)].map(|(x, y)| {
            let at = out * 0.5 + right * x + up * y;
            (at, out, w::Vertex::new(at.to_array(), out.to_array(), [0.0; 2]))
        })
    })
}

impl Sync {
    /// Dresses everyone in the garments found in the scene.
    pub(super) fn dress(&mut self, engine: &mut w::Engine, project: &Path, scene: &Scene) {
        self.clothes.objects.values_mut().for_each(|(_, used)| *used = 0);
        let mut garments: Vec<_> = self.extras.ids().iter().filter_map(|id| scene.get(*id)).filter(|e| matches!(class(e), "Shirt" | "Pants" | "ShirtGraphic")).collect();
        garments.sort_by_key(|e| match class(e) { "Pants" => 0, "Shirt" => 1, _ => 2 });
        for garment in garments {
            let Some(r) = &garment.roblox else { continue };
            let name = ["ShirtTemplate", "PantsTemplate", "Graphic"].iter().find_map(|key| r.props.get(*key)?.as_str());
            let Some(picture) = name.and_then(|n| crate::looks::shown_image(project, n)) else { continue };
            let Some(wearer) = garment.parent.filter(|id| scene.active_in_hierarchy(*id)) else { continue };
            let Some(texture) = self.texture(engine, project, &picture, false) else { continue };
            let graphic = r.class == "ShirtGraphic";
            for &part in covered(&r.class) {
                let pieces: Vec<(usize, w::ObjectId)> = self.avatars.pieces_on(wearer, part).collect();
                for &(piece, object) in &pieces {
                    let under = engine.object(object);
                    let (world, shown) = (under.transform.to_mat4(), under.visible);
                    if shown {
                        self.put_on(engine, Over { part, piece: Some(piece), graphic }, world, texture);
                    }
                }
                if !pieces.is_empty() {
                    continue;
                }
                let name = crate::avatar::PARTS[part];
                let Some(limb) = scene.children(Some(wearer)).find(|e| e.name == name && e.color.w > 0.0) else { continue };
                //(a mesh's own shape has pictures of its own)
                let boxy = matches!(&limb.shape, crate::scene::Shape::Primitive(p) if matches!(p.as_str(), "cube" | "roundbox"));
                if boxy {
                    self.put_on(engine, Over { part, piece: None, graphic }, limb.drawn(scene.world_matrix(limb.id)), texture);
                }
            }
        }
        for (objects, used) in self.clothes.objects.values() {
            for &id in &objects[*used..] {
                engine.object(id).visible = false;
            }
        }
    }

    fn put_on(&mut self, engine: &mut w::Engine, over: Over, world: Mat4, texture: w::TextureId) {
        let Clothes { meshes, objects } = &mut self.clothes;
        let mesh = match meshes.get(&over) {
            Some(mesh) => *mesh,
            None => {
                let (corners, indices) = match over.piece {
                    Some(piece) => cover(over, crate::avatar::corners(piece, over.part)),
                    None => cover(over, block()),
                };
                let Ok(mesh) = engine.add_mesh(w::MeshSource::Custom(corners, indices)) else { return };
                meshes.insert(over, mesh);
                mesh
            }
        };
        let (objects, used) = objects.entry(over).or_default();
        if *used == objects.len() {
            let Ok(id) = engine.add_object(mesh, texture, None) else { return };
            objects.push(id);
        }
        let object = engine.object(objects[*used]);
        *used += 1;
        let (scale, rotation, position) = world.to_scale_rotation_translation();
        (object.transform.scale, object.transform.rotation, object.transform.position) = (scale, rotation, position);
        object.texture = texture;
        object.visible = true;
        object.decal = true;
        object.cast_shadows = false;
        object.material = w::Material::pbr(0.0, 0.8);
    }
}

#[cfg(test)]
pub(crate) fn template(project: &Path, id: u64, colors: [[u8; 4]; 6]) -> crate::scene::EntityId {
    let (wide, high) = (TEMPLATE.x as usize, TEMPLATE.y as usize);
    let mut pixels = vec![0u8; wide * high * 4];
    for faces in [TORSO, RIGHT, LEFT] {
        for ([left, top, w, h], color) in faces.into_iter().zip(colors) {
            for y in top as usize..(top + h) as usize {
                for x in left as usize..(left + w) as usize {
                    pixels[(y * wide + x) * 4..][..4].copy_from_slice(&color);
                }
            }
        }
    }
    std::fs::create_dir_all(project.join("Roblox/Assets")).unwrap();
    crate::roblox_materials::save_png(&project.join(format!("Roblox/Assets/{id}.png")), &pixels, wide as u32, high as u32).unwrap();
    id as crate::scene::EntityId
}
