//! A Roblox place's signs and floating labels (SurfaceGuis and BillboardGuis) in the Scene view,
//! while it's being edited. They're laid out by the Roblox runtime, as in the game: here it runs
//! on a small scene of just the GUIs and what they're on, without any of the place's scripts.
use std::collections::HashSet;
use std::path::Path;
use std::time::Instant;

use glam::Vec2;

use crate::gui_cmds::{CameraInfo, Cmd};
use crate::scene::{Entity, EntityId, Scene};
use crate::scripting::{Scripts, World};

/// Seconds between looks at what's changed.
const EVERY: f32 = 0.4;

#[derive(Default)]
pub struct Preview {
    looked: Option<(Instant, u64)>,
    /// The entities it was made from.
    from: Vec<Entity>,
    running: Option<(World, Scripts)>,
}

impl Preview {
    /// What to draw this frame, and the scene it's of. Costs nothing when there are no GUIs.
    pub fn update(&mut self, project: &Path, scene: &Scene, camera: CameraInfo, dt: f32) -> Option<(&Scene, &[Cmd])> {
        let due = self.looked.is_none_or(|(when, revision)| revision != scene.revision.0 && when.elapsed().as_secs_f32() > EVERY);
        if due {
            self.looked = Some((Instant::now(), scene.revision.0));
            let found = guis(scene);
            if found != self.from {
                self.running = (!found.is_empty()).then(|| {
                    (World::new(scene.with_only(found.clone()), project.to_path_buf()), Scripts::default())
                });
                self.from = found;
            }
        }
        let (world, scripts) = self.running.as_mut()?;
        world.input.view = camera.view;
        world.input.mouse = Vec2::splat(-1000.0);
        world.camera = camera;
        scripts.update(world, dt);
        //nothing else it does matters here
        world.logs.clear();
        world.sounds.clear();
        Some((&world.scene, &world.gui))
    }
}

/// The GUIs on things in the Workspace: everything in them and everything they're in.
fn guis(scene: &Scene) -> Vec<Entity> {
    let class = |e: &Entity| e.roblox.as_ref().map_or(String::new(), |r| r.class.clone());
    let mut wanted: HashSet<EntityId> = HashSet::new();
    let mut roots: HashSet<EntityId> = HashSet::new();
    for e in &scene.entities {
        if !e.roblox.as_ref().is_some_and(|r| matches!(r.class.as_str(), "SurfaceGui" | "BillboardGui")) || !scene.active_in_hierarchy(e.id) {
            continue;
        }
        let mut above = vec![e.id];
        let mut at = e.parent.and_then(|p| scene.get(p));
        let mut placed = false;
        while let Some(parent) = at.filter(|_| above.len() < 1000) {
            above.push(parent.id);
            placed |= class(parent) == "Workspace";
            at = parent.parent.and_then(|p| scene.get(p));
        }
        if placed {
            roots.insert(e.id);
            wanted.extend(above);
            //one that shows on a part somewhere else
            let on = e.roblox.as_ref().and_then(|r| r.props.get("Adornee")?.get("v")?.as_u64());
            let mut at = on.and_then(|id| scene.get(id));
            while let Some(part) = at.filter(|p| wanted.insert(p.id)) {
                at = part.parent.and_then(|p| scene.get(p));
            }
        }
    }
    if roots.is_empty() {
        return Vec::new();
    }
    let inside = |e: &Entity| {
        let mut at = Some(e);
        for _ in 0..1000 {
            let Some(here) = at else { return false };
            if roots.contains(&here.id) {
                return true;
            }
            at = here.parent.and_then(|p| scene.get(p));
        }
        false
    };
    scene.entities.iter()
        .filter(|e| wanted.contains(&e.id) || inside(e))
        .filter(|e| !class(e).ends_with("Script"))
        .map(|e| Entity { script: None, ..e.clone() })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{RobloxData, Shape};

    #[test]
    fn labels_show_without_playing() {
        let mut scene = Scene::default();
        let mut add = |class: &str, parent: Option<EntityId>, props: serde_json::Value| {
            let shape = if class == "Part" { Shape::Primitive("cube".into()) } else { Shape::None };
            let data = RobloxData { class: class.into(), props: serde_json::from_value(props).unwrap(), size: (class == "Part").then_some(glam::Vec3::ONE), ..Default::default() };
            scene.add(Entity { name: class.into(), parent, shape, roblox: Some(data), ..Default::default() })
        };
        let none = serde_json::json!({});
        let workspace = add("Workspace", None, none.clone());
        add("Part", Some(workspace), none.clone()); //nothing on it
        let part = add("Part", Some(workspace), none.clone());
        let gui = add("BillboardGui", Some(part), serde_json::json!({ "Size": { "t": "UDim2", "v": [0, 160, 0, 100] }, "MaxDistance": 100.0 }));
        add("TextLabel", Some(gui), serde_json::json!({ "Text": "SPAWN CAR", "Size": { "t": "UDim2", "v": [1, 0, 1, 0] } }));
        add("LocalScript", Some(gui), none);
        assert_eq!(guis(&scene).len(), 4);

        let camera = CameraInfo { position: glam::Vec3::new(0.0, 0.0, 10.0), ..Default::default() };
        let mut preview = Preview::default();
        for _ in 0..2 {
            preview.update(Path::new(""), &scene, camera, 0.016);
        }
        let (_, commands) = preview.update(Path::new(""), &scene, camera, 0.016).unwrap();
        assert!(format!("{commands:?}").contains("SPAWN CAR"), "{commands:?}");
    }
}
