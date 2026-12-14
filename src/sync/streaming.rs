//! Which parts of a big map are shown: with the Workspace's StreamingEnabled on, as on Roblox,
//! only what's within its StreamingTargetRadius of the camera, a square of the map at a time.
//! What's further is still in the world, for scripts and for standing on.
use std::collections::{HashMap, HashSet};

use glam::{IVec2, Mat4, Vec2, Vec3, Vec3Swizzles};

use crate::constraints::{boolean, class, num};
use crate::scene::{EntityId, Scene};

/// How wide a square is, in studs.
const SQUARE: f32 = 128.0;
/// How many parts come into sight a frame, at most.
const A_FRAME: usize = 500;

#[derive(Default)]
pub struct Streaming {
    /// How far to show. None: everything.
    reach: Option<f32>,
    squares: HashMap<IVec2, HashSet<EntityId>>,
    /// The square each part is in.
    places: HashMap<EntityId, IVec2>,
    shown: HashSet<IVec2>,
    /// Where the camera was when `shown` was found.
    at: IVec2,
    /// What's still to be shown, the nearest last.
    coming: Vec<EntityId>,
}

fn square(at: Vec2) -> IVec2 {
    (at / SQUARE).floor().as_ivec2()
}

impl Streaming {
    /// The place's settings, before everything's copied over afresh.
    pub fn start(&mut self, scene: &Scene, eye: Vec3) {
        let workspace = scene.entities.iter().find(|e| class(e) == "Workspace");
        let reach = workspace.filter(|e| boolean(e, "StreamingEnabled") == Some(true)).map(|e| num(e, "StreamingTargetRadius").unwrap_or(1024.0).max(64.0));
        *self = Streaming { reach, ..Default::default() };
        if let Some(reach) = reach {
            self.at = square(eye.xz());
            self.shown = self.about(reach);
        }
    }

    fn about(&self, reach: f32) -> HashSet<IVec2> {
        let far = (reach / SQUARE).ceil() as i32;
        let all = (-far..=far).flat_map(|x| (-far..=far).map(move |y| IVec2::new(x, y)));
        all.filter(|s| s.as_vec2().length() * SQUARE <= reach + SQUARE / 2.0).map(|s| self.at + s).collect()
    }

    /// Whether to show a part that's here now.
    pub fn shows(&mut self, id: EntityId, world: Mat4) -> bool {
        if self.reach.is_none() {
            return true;
        }
        //(the ground, and the like, are always there)
        let size = world.x_axis.length().max(world.y_axis.length()).max(world.z_axis.length());
        let now = (size < SQUARE).then(|| square(world.w_axis.truncate().xz()));
        if self.places.get(&id).copied() != now {
            self.forget(id);
            if let Some(now) = now {
                self.squares.entry(now).or_default().insert(id);
                self.places.insert(id, now);
            }
        }
        now.is_none_or(|s| self.shown.contains(&s))
    }

    pub fn forget(&mut self, id: EntityId) {
        if let Some(square) = self.places.remove(&id) && let Some(list) = self.squares.get_mut(&square) {
            list.remove(&id);
        }
    }

    /// What the camera's going somewhere else brings into sight now, and takes out of it.
    pub fn look(&mut self, eye: Vec3) -> (Vec<EntityId>, Vec<EntityId>) {
        let Some(reach) = self.reach else { return Default::default() };
        let mut gone = Vec::new();
        let at = square(eye.xz());
        if at != self.at {
            self.at = at;
            let shown = self.about(reach);
            let inside = |s: &IVec2| self.squares.get(s).into_iter().flatten().copied();
            gone.extend(self.shown.difference(&shown).flat_map(inside));
            let mut new: Vec<IVec2> = shown.difference(&self.shown).copied().collect();
            new.sort_by_key(|s| -(*s - at).length_squared());
            let new: Vec<EntityId> = new.iter().flat_map(inside).collect();
            self.coming.retain(|id| self.places.get(id).is_some_and(|s| shown.contains(s)));
            self.coming.splice(0..0, new);
            self.shown = shown;
        }
        let now = self.coming.split_off(self.coming.len().saturating_sub(A_FRAME));
        (now, gone)
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{Entity, RobloxData};

    #[test]
    fn far_parts_come_and_go() {
        let mut scene = Scene::default();
        let props = serde_json::from_value(serde_json::json!({ "StreamingEnabled": true, "StreamingTargetRadius": 256 })).unwrap();
        scene.add(Entity { roblox: Some(RobloxData { class: "Workspace".into(), props, ..Default::default() }), ..Default::default() });
        let mut s = Streaming::default();
        s.start(&scene, Vec3::ZERO);
        let at = |x: f32| Mat4::from_translation(Vec3::X * x);
        assert!(s.shows(1, at(50.0)) && !s.shows(2, at(1000.0)));
        assert!(s.shows(3, at(1000.0) * Mat4::from_scale(Vec3::new(2048.0, 1.0, 2048.0))), "the ground");
        assert_eq!(s.look(Vec3::X * 20.0), (vec![], vec![]), "not far enough");
        assert_eq!(s.look(Vec3::X * 1000.0), (vec![2], vec![1]));
        assert!(!s.shows(2, at(0.0)), "it went back");
        let (mut near, far) = s.look(Vec3::ZERO);
        near.sort();
        assert_eq!((near, far), (vec![1, 2], vec![]));
    }
}
