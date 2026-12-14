//! Roblox's Beams (a picture stretched between two attachments, along a curve) and Trails (the
//! path two attachments swept through the world, fading with age).
use std::collections::{HashMap, VecDeque};

use glam::{Quat, Vec3};
use mobius_game_engine as w;

use crate::constraints::reference;
use crate::particles::{brightness_on_screen, colour_at, facing_and_place, numbers, Curve, Props, View};
use crate::scene::{Entity, EntityId, Scene};

/// At most this many pieces in a beam, or places remembered by a trail.
const MOST_PIECES: usize = 1000;

#[derive(Default)]
struct Ribbon {
    seen: bool,
    /// A beam's: how many times its picture has gone past.
    scrolled: f32,
    /// The last `SetTextureOffset` taken in.
    offset_set: Vec<f32>,
    /// A trail's, newest first.
    path: VecDeque<Place>,
    ends: (Option<EntityId>, Option<EntityId>),
    broken: bool,
}

/// Where a trail's attachments were.
#[derive(Clone, Copy)]
struct Place {
    a: Vec3,
    b: Vec3,
    age: f32,
    /// How far they'd gone to get there.
    travelled: f32,
    /// To the one before it: not if the trail was off in between.
    joined: bool,
}

/// What beams and trails have in common.
struct Look {
    color: Vec<(f32, Vec3)>,
    transparency: Curve,
    clearness: f32,
    brightness: f32,
    emission: f32,
    influence: f32,
    z_offset: f32,
}

#[derive(Default)]
pub struct Ribbons {
    ribbons: HashMap<EntityId, Ribbon>,
}

/// One side-to-side line of a ribbon.
struct Rib {
    left: Vec3,
    right: Vec3,
    /// Up the texture: it runs along the ribbon from its bottom, with its sides at the ribbon's
    /// (as Racing's border shows: its picture glows along its right side, which is the ground's).
    along: f32,
    /// 0 to 1, for its colours.
    t: f32,
}

impl Look {
    fn of(p: &Props) -> Self {
        let influence = p.number("LightInfluence", 0.0).clamp(0.0, 1.0);
        Self {
            color: p.colours("Color"),
            //(Roblox's own start half clear)
            transparency: p.curve("Transparency", 0.5),
            clearness: p.local_clearness(),
            brightness: brightness_on_screen(p.number("Brightness", 1.0), influence),
            emission: p.number("LightEmission", 0.0).clamp(0.0, 1.0),
            influence,
            z_offset: p.number("ZOffset", 0.0),
        }
    }

    fn corner(&self, position: Vec3, across: f32, along: f32, t: f32) -> w::EffectVertex {
        let t = t.clamp(0.0, 1.0);
        let colour = colour_at(&self.color, t) * self.brightness;
        let alpha = (1.0 - self.transparency.at(t)).clamp(0.0, 1.0) * (1.0 - self.clearness);
        w::EffectVertex {
            position: position.to_array(),
            uv: [across, along],
            next_uv: [across, along],
            color: [colour.x, colour.y, colour.z, alpha],
            emission: self.emission,
            influence: self.influence,
            nearer: self.z_offset,
            ..Default::default()
        }
    }

    fn piece(&self, effects: &mut w::Effects, a: &Rib, b: &Rib) {
        effects.quad([
            self.corner(a.left, 1.0, a.along, a.t),
            self.corner(b.left, 1.0, b.along, b.t),
            self.corner(b.right, 0.0, b.along, b.t),
            self.corner(a.right, 0.0, a.along, a.t),
        ]);
    }
}

impl Ribbons {
    /// Moves a Beam or Trail on and draws it. `set`: a script changed something of it.
    #[allow(clippy::too_many_arguments)]
    pub fn update(&mut self, engine: &mut w::Engine, scene: &Scene, entity: &Entity, texture: w::TextureId, view: &View, dt: f32, clear: bool, set: bool) {
        let ribbon = self.ribbons.entry(entity.id).or_default();
        ribbon.seen = true;
        let ends = (reference(entity, "Attachment0"), reference(entity, "Attachment1"));
        let is_beam = entity.roblox.as_ref().is_some_and(|r| r.class == "Beam");
        if clear || ends != ribbon.ends {
            ribbon.path.clear();
            ribbon.ends = ends;
        }
        let there = |id: Option<EntityId>| id.filter(|&id| scene.get(id).is_some()).map(|id| facing_and_place(scene, id));
        let places = there(ends.0).zip(there(ends.1));
        let p = Props(entity);
        if is_beam {
            ribbon.scrolled = (ribbon.scrolled + p.number("TextureSpeed", 1.0) * dt).rem_euclid(1.0);
            if set || ribbon.offset_set.is_empty() {
                //(a count comes with the offset, so setting the same one again starts it over too)
                let offset = numbers(p.get("SetTextureOffset"));
                if !offset.is_empty() && offset != ribbon.offset_set {
                    ribbon.scrolled = -offset[0];
                    ribbon.offset_set = offset;
                }
            }
            if let (true, Some((a, b))) = (p.enabled(), places) {
                beam(&mut engine.effects, &p, a, b, texture, ribbon.scrolled, view);
            }
        } else {
            let lifetime = p.number("Lifetime", 2.0).clamp(0.01, 20.0);
            ribbon.follow(places.filter(|_| p.enabled()).map(|(a, b)| (a.1, b.1)), dt, lifetime, p.number("MinLength", 0.1), p.number("MaxLength", 0.0));
            ribbon.trail(&mut engine.effects, &p, texture, lifetime, view);
        }
    }

    /// Forgets those that weren't updated this frame.
    pub fn finish(&mut self) {
        self.ribbons.retain(|_, r| std::mem::take(&mut r.seen));
    }
}

/// A cubic Bézier curve and which way it goes there.
fn bezier(p: &[Vec3; 4], t: f32) -> (Vec3, Vec3) {
    let s = 1.0 - t;
    let at = p[0] * s * s * s + p[1] * 3.0 * s * s * t + p[2] * 3.0 * s * t * t + p[3] * t * t * t;
    let way = (p[1] - p[0]) * s * s + (p[2] - p[1]) * 2.0 * s * t + (p[3] - p[2]) * t * t;
    (at, way.try_normalize().unwrap_or_else(|| (p[3] - p[0]).normalize_or(Vec3::X)))
}

fn beam(effects: &mut w::Effects, p: &Props, a: (Quat, Vec3), b: (Quat, Vec3), texture: w::TextureId, scrolled: f32, view: &View) {
    let points = [
        a.1,
        a.1 + a.0 * Vec3::X * p.number("CurveSize0", 0.0),
        b.1 - b.0 * Vec3::X * p.number("CurveSize1", 0.0),
        b.1,
    ];
    let look = Look::of(p);
    let widths = (p.number("Width0", 1.0).max(0.0), p.number("Width1", 1.0).max(0.0));
    let faces_camera = p.flag("FaceCamera", false);
    let pieces = (p.number("Segments", 10.0) as usize).clamp(1, MOST_PIECES);
    let line: Vec<(Vec3, Vec3)> = (0..=pieces).map(|i| bezier(&points, i as f32 / pieces as f32)).collect();
    let length: f32 = line.windows(2).map(|w| w[0].0.distance(w[1].0)).sum();
    if length < 1e-4 {
        return;
    }
    let repeats = match p.number("TextureLength", 1.0) {
        n if p.item("TextureMode") == "Wrap" || p.item("TextureMode") == "Static" => length / n.max(1e-3),
        n => n,
    };
    let mut gone = 0.0;
    let mut previous = line[0].0;
    let ribs: Vec<Rib> = line.iter().enumerate().map(|(i, &(at, way))| {
        let t = i as f32 / pieces as f32;
        gone += at.distance(previous);
        previous = at;
        let across = if faces_camera {
            (view.eye - at).cross(way)
        } else {
            //standing up the way its attachments do
            let up = a.0.slerp(b.0, t) * Vec3::Y;
            let up = up - way * up.dot(way);
            if up.length_squared() > 1e-4 { up } else { a.0 * Vec3::Z }
        };
        let half = across.normalize_or(Vec3::Y) * (widths.0 + (widths.1 - widths.0) * t) * 0.5;
        Rib { left: at - half, right: at + half, along: gone / length * repeats - scrolled, t }
    }).collect();
    effects.begin(texture, line.iter().map(|l| l.0).sum::<Vec3>() / line.len() as f32);
    for pair in ribs.windows(2) {
        look.piece(effects, &pair[0], &pair[1]);
    }
}

impl Ribbon {
    /// Remembers where the attachments are now (None while it's off), and forgets what's too old
    /// or too far back.
    fn follow(&mut self, now: Option<(Vec3, Vec3)>, dt: f32, lifetime: f32, min_length: f32, max_length: f32) {
        for p in &mut self.path {
            p.age += dt;
        }
        if let Some((a, b)) = now {
            let far = |p: &Place| ((p.a + p.b) * 0.5).distance((a + b) * 0.5);
            let moved = |p: &Place| p.a.distance(a).max(p.b.distance(b));
            let front = self.path.front().copied();
            let place = Place { a, b, age: 0.0, travelled: front.map_or(0.0, |f| f.travelled + far(&f)), joined: !self.broken && front.is_some() };
            //the newest place goes along with them until it's MinLength from the one before
            let before = self.path.get(1).copied().filter(|p| place.joined && front.is_some_and(|f| f.joined) && moved(p) < min_length.max(1e-3));
            match before {
                Some(p) => self.path[0] = Place { travelled: p.travelled + far(&p), ..place },
                None => self.path.push_front(place),
            }
        }
        self.broken = now.is_none();
        let newest = self.path.front().map_or(0.0, |p| p.travelled);
        while self.path.len() > MOST_PIECES || self.path.back().is_some_and(|p| p.age > lifetime || (max_length > 0.0 && newest - p.travelled > max_length)) {
            self.path.pop_back();
        }
    }

    fn trail(&self, effects: &mut w::Effects, p: &Props, texture: w::TextureId, lifetime: f32, view: &View) {
        if self.path.len() < 2 {
            return;
        }
        let look = Look::of(p);
        let width = p.curve("WidthScale", 1.0);
        let faces_camera = p.flag("FaceCamera", false);
        let repeat = p.number("TextureLength", 1.0);
        let mode = p.item("TextureMode");
        let newest = self.path[0].travelled;
        let middle = |p: &Place| (p.a + p.b) * 0.5;
        let rib = |i: usize| {
            let place = &self.path[i];
            let t = place.age / lifetime;
            let half = if faces_camera {
                let (next, last) = (&self.path[i.saturating_sub(1)], &self.path[(i + 1).min(self.path.len() - 1)]);
                let way = middle(next) - middle(last);
                (view.eye - middle(place)).cross(way).normalize_or_zero() * place.a.distance(place.b) * 0.5
            } else {
                (place.b - place.a) * 0.5
            } * width.at(t).max(0.0);
            let along = match mode {
                "Wrap" => (newest - place.travelled) / repeat.max(1e-3),
                "Static" => place.travelled / repeat.max(1e-3),
                _ => t * repeat,
            };
            Rib { left: middle(place) - half, right: middle(place) + half, along, t }
        };
        effects.begin(texture, self.path.iter().map(middle).sum::<Vec3>() / self.path.len() as f32);
        for i in (0..self.path.len() - 1).filter(|&i| self.path[i].joined) {
            look.piece(effects, &rib(i + 1), &rib(i));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trails_follow_and_fade() {
        let mut r = Ribbon::default();
        let at = |x: f32| Some((Vec3::new(x, 0.0, 0.0), Vec3::new(x, 1.0, 0.0)));
        for i in 0..10 {
            r.follow(at(i as f32), 0.1, 0.55, 0.1, 0.0);
        }
        assert_eq!(r.path.len(), 6); //older than Lifetime: gone
        assert_eq!(r.path[0].travelled, 9.0);
        //off and on again somewhere else: the two pieces aren't joined
        r.follow(None, 0.1, 0.55, 0.1, 0.0);
        r.follow(at(50.0), 0.1, 0.55, 0.1, 0.0);
        r.follow(at(51.0), 0.1, 0.55, 0.1, 0.0);
        assert!(r.path[0].joined && !r.path[1].joined && r.path[2].joined);
        //standing still adds nothing
        let n = r.path.len();
        r.follow(at(51.01), 0.0, 0.55, 0.1, 0.0);
        r.follow(at(51.02), 0.0, 0.55, 0.1, 0.0);
        assert!(r.path.len() <= n + 1);
        //MaxLength cuts it short
        r.follow(at(52.0), 0.0, 5.0, 0.1, 1.5);
        assert!(r.path.iter().all(|p| r.path[0].travelled - p.travelled <= 1.5));
    }

    #[test]
    fn curves_start_and_end_at_the_attachments() {
        let p = [Vec3::ZERO, Vec3::X, Vec3::new(1.0, 2.0, 0.0), Vec3::new(2.0, 2.0, 0.0)];
        assert_eq!(bezier(&p, 0.0), (Vec3::ZERO, Vec3::X));
        assert_eq!(bezier(&p, 1.0), (p[3], Vec3::X));
    }
}
