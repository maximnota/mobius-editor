//! What's drawn beside the world itself: the little scenes in ViewportFrames, and Highlights'
//! outlines, and force fields' glow.
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::Path;

use super::{w, Sync};
use crate::constraints::{boolean, class, enum_name, num, reference, vec3};
use crate::gui_cmds::Cmd;
use crate::scene::{Entity, EntityId, Scene, Shape};
use glam::{Vec2, Vec3};

/// How many outlines are drawn at most (Roblox stops at 31 too on most devices).
const MOST_HIGHLIGHTS: usize = 31;

/// A ViewportFrame's picture, and what was in it (hashed), so it's only drawn again when that
/// changed.
#[derive(Default)]
pub struct Pictures {
    shown: HashMap<EntityId, (w::TextureId, u64)>,
    spare: Vec<w::TextureId>,
}

impl Pictures {
    pub fn get(&self, frame: EntityId) -> Option<w::TextureId> {
        self.shown.get(&frame).map(|(id, _)| *id)
    }
}

fn under<'a>(scene: &'a Scene, top: EntityId, found: &mut Vec<&'a Entity>) {
    for e in scene.children(Some(top)) {
        found.push(e);
        under(scene, e.id, found);
    }
}

impl Sync {
    /// Draws what's in each ViewportFrame on screen into its picture.
    pub fn little_scenes(&mut self, engine: &mut w::Engine, project: &Path, scene: &Scene, commands: &[Cmd], pictures: &mut Pictures) {
        let mut seen = Vec::new();
        let scale = engine.pixels_per_point();
        for cmd in commands {
            let Cmd::Scene { rect, frame, camera, fov, .. } = *cmd else { continue };
            seen.push(frame);
            let size = ((Vec2::new(rect.w, rect.h) * scale).ceil().max(Vec2::ONE)).min(Vec2::splat(1024.0)).as_uvec2();
            let mut inside = Vec::new();
            under(scene, frame, &mut inside);
            let white = engine.white_texture();
            let mut hash = std::hash::DefaultHasher::new();
            let mut pieces = Vec::new();
            for e in inside.into_iter().filter(|e| e.shape != Shape::None && e.color.w > 0.0) {
                let Some(mesh) = self.mesh(engine, project, &e.shape) else { continue };
                let texture = e.texture.as_deref().and_then(|t| self.texture(engine, project, t, e.material.pixel_art)).unwrap_or(white);
                let piece = w::Piece { mesh, texture, color: e.color, world: e.drawn(scene.world_matrix(e.id)), uv_tile: e.material.tile.max(0.0) };
                super::mesh_key(&e.shape).hash(&mut hash);
                e.texture.hash(&mut hash);
                let numbers = piece.world.to_cols_array().into_iter().chain(piece.color.to_array());
                numbers.for_each(|n| n.to_bits().hash(&mut hash));
                pieces.push(piece);
            }
            let eye = crate::physics::rigid(scene.world_matrix(camera));
            let of = |key: &str, default: Vec3| scene.get(frame).and_then(|e| vec3(e, key)).unwrap_or(default);
            let little = w::LittleScene {
                view: eye.inverse(),
                fov: fov.to_radians(),
                ambient: of("Ambient", Vec3::splat(200.0 / 255.0)),
                light: of("LightColor", Vec3::splat(140.0 / 255.0)),
                light_direction: of("LightDirection", Vec3::NEG_ONE),
            };
            let numbers = eye.to_cols_array().into_iter().chain([fov]).chain([little.ambient, little.light, little.light_direction].into_iter().flat_map(|v| v.to_array()));
            numbers.for_each(|n| n.to_bits().hash(&mut hash));
            size.hash(&mut hash);
            let now = hash.finish();
            let before = pictures.shown.get(&frame).copied();
            if before.is_some_and(|(_, was)| was == now) {
                continue;
            }
            let into = before.map(|(id, _)| id).or_else(|| pictures.spare.pop());
            match engine.draw_little_scene(into, (size.x, size.y), &pieces, &little) {
                Ok(id) => _ = pictures.shown.insert(frame, (id, now)),
                Err(e) => self.errors.push(e),
            }
        }
        let gone: Vec<EntityId> = pictures.shown.keys().filter(|id| !seen.contains(id)).copied().collect();
        pictures.spare.extend(gone.iter().filter_map(|id| pictures.shown.remove(id)).map(|(id, _)| id));
    }

    /// Outlines what the scene's Highlights are on, in the next picture.
    pub fn highlight(&mut self, engine: &mut w::Engine, scene: &Scene) {
        let eye = engine.camera.position;
        let mut found: Vec<(f32, w::Highlight)> = Vec::new();
        //(a force field glows about who's in it)
        let glow = 0.22 + 0.08 * (engine.time() * 3.0).sin();
        for id in self.extras.ids().clone() {
            let Some(e) = scene.get(id) else { continue };
            let field = match class(e) {
                "Highlight" if boolean(e, "Enabled") != Some(false) => false,
                "ForceField" if boolean(e, "Visible") != Some(false) => true,
                _ => continue,
            };
            let Some(on) = reference(e, "Adornee").filter(|id| scene.get(*id).is_some()).or(e.parent) else { continue };
            let mut inside = Vec::new();
            under(scene, on, &mut inside);
            let ids = || inside.iter().map(|e| e.id).chain([on]);
            let mut objects: Vec<w::ObjectId> = ids().filter_map(|id| self.objects.get(&id)).map(|s| s.id).collect();
            objects.extend(ids().flat_map(|id| self.avatars.of(id)));
            let Some(first) = objects.first() else { continue };
            let away = engine.object(*first).transform.position.distance_squared(eye);
            let side = |color: &str, see_through: &str, default: Vec3, alpha: f32| vec3(e, color).unwrap_or(default).extend(1.0 - num(e, see_through).unwrap_or(alpha).clamp(0.0, 1.0));
            found.push((away, w::Highlight {
                objects,
                fill: if field { Vec3::new(0.45, 0.7, 1.0).extend(glow) } else { side("FillColor", "FillTransparency", Vec3::X, 0.5) },
                outline: if field { Vec3::new(0.6, 0.85, 1.0).extend(glow * 2.0) } else { side("OutlineColor", "OutlineTransparency", Vec3::ONE, 0.0) },
                through: !field && enum_name(e, "DepthMode") != Some("Occluded"),
            }));
        }
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        found.truncate(MOST_HIGHLIGHTS);
        found.into_iter().rev().for_each(|(_, h)| engine.highlight(h));
    }
}
