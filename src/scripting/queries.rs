//! What scripts ask of the world's shapes: what a ray, a ball, a box or a part flying along hits
//! first (Raycast, Spherecast, Blockcast, Shapecast), and which parts are in a place
//! (GetPartBoundsInBox, GetPartBoundsInRadius, GetPartsInPart).
use std::cell::{Cell, OnceCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use glam::{Mat4, Quat, Vec3};
use rapier3d::geometry::{Ray, SharedShape};
use rapier3d::math::Pose;
use rapier3d::parry::bounding_volume::BoundingVolume;
use rapier3d::parry::query::{self, ShapeCastOptions};

use super::kin::Kin;
use super::World;
use crate::physics::{gv, pose, rv, Groups};
use crate::scene::{Entity, EntityId, Scene, Shape, Transform};

/// Which parts count: everything, or only these and what's in them (`include`), or all but these.
#[derive(Default)]
pub struct Filter {
    pub list: HashSet<EntityId>,
    pub include: bool,
    /// Only what has CanCollide on.
    pub solid: bool,
    /// Only what's solid to this collision group.
    pub group: String,
    /// At most this many (0: all).
    pub most: usize,
    /// Count what's this near as touching, not only what overlaps.
    pub margin: f32,
    /// The top of the terrain's water counts too.
    pub water: bool,
}

impl Filter {
    fn lets(&self, scene: &Scene, e: &Entity, groups: Option<&Groups>) -> bool {
        let Some(r) = &e.roblox else { return false };
        if r.class == "TerrainWater" && (self.solid || !self.water) {
            return false;
        }
        if self.solid && !r.can_collide || !r.can_collide && r.props.get("CanQuery").and_then(|v| v.as_bool()) == Some(false) {
            return false;
        }
        if groups.is_some_and(|g| !g.meet(&self.group, e)) {
            return false;
        }
        if self.list.is_empty() {
            return !self.include;
        }
        let mut at = Some(e.id);
        while let Some(id) = at {
            if self.list.contains(&id) {
                return self.include;
            }
            at = scene.get(id).and_then(|e| e.parent);
        }
        !self.include
    }

    fn groups(&self, scene: &Scene) -> Option<Groups> {
        (!self.group.is_empty() && self.group != "Default").then(|| Groups::of(scene))
    }
}

/// What flies along a cast.
pub enum Cast {
    Ray,
    Ball(f32),
    Box(Vec3),
    Part(EntityId),
}

pub struct Hit {
    pub part: EntityId,
    pub at: Vec3,
    pub normal: Vec3,
    pub distance: f32,
}

/// A part in the world: where its box is (its middle and turn; `half` its size).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Bound {
    id: EntityId,
    world: Mat4,
    centre: Vec3,
    turn: Quat,
    half: Vec3,
    terrain: bool,
}

/// Every part in the world, and (once enough is asked to be worth making it) which are near
/// where: those in each square of ground `CELL` studs wide.
#[derive(Default)]
pub struct Bounds {
    list: Vec<Option<Bound>>,
    /// Where in `list` each is, and where there's nothing.
    spots: HashMap<EntityId, usize>,
    free: Vec<usize>,
    asked: Cell<u32>,
    grid: OnceCell<Grid>,
    /// How everything's placed.
    places: HashMap<EntityId, (Option<EntityId>, Transform, bool)>,
    /// How much of the scene's `edits` it has seen.
    seen: (u64, usize),
}

#[derive(Default)]
struct Grid {
    cells: HashMap<(i32, i32), Vec<u32>>,
    /// Too big to list by square.
    everywhere: Vec<u32>,
}

const CELL: f32 = 16.0;
/// The squares a box of ground touches.
fn squares(low: Vec3, high: Vec3) -> (std::ops::RangeInclusive<i32>, std::ops::RangeInclusive<i32>) {
    let at = |v: f32| (v / CELL).floor().clamp(-1e6, 1e6) as i32;
    (at(low.x)..=at(high.x), at(low.z)..=at(high.z))
}

impl Grid {
    /// The lists a part's in: its squares', or the one of those too big.
    fn lists(&mut self, b: &Bound, mut each: impl FnMut(&mut Vec<u32>)) {
        let turned = glam::Mat3::from_quat(b.turn);
        let reach = turned.x_axis.abs() * b.half.x + turned.y_axis.abs() * b.half.y + turned.z_axis.abs() * b.half.z;
        let (xs, zs) = squares(b.centre - reach, b.centre + reach);
        if b.terrain || !reach.is_finite() || xs.clone().count() * zs.clone().count() > 64 {
            return each(&mut self.everywhere);
        }
        for cell in xs.flat_map(|x| zs.clone().map(move |z| (x, z))) {
            each(self.cells.entry(cell).or_default());
        }
    }
}

/// Whether it's a part things can hit (or be near), as far as `bounds` goes.
fn counts(e: &Entity) -> bool {
    e.roblox.is_some() && e.shape != Shape::None && !matches!(super::rbx::class_of(e), "Decal" | "Texture")
}

impl Bound {
    fn of(e: &Entity, place: Mat4) -> Bound {
        let (_, world) = e.solid(place);
        let (scale, turn, centre) = world.to_scale_rotation_translation();
        let terrain = matches!(super::rbx::class_of(e), "TerrainRegion" | "TerrainWater") || crate::terrain::is_terrain(e);
        Bound { id: e.id, world, centre, turn, half: scale.abs() * 0.5, terrain }
    }
}

impl Bounds {
    fn new(scene: &Scene) -> Self {
        let resolved = scene.resolve_where(counts);
        let mut made = Bounds { seen: scene.edits.mark(), ..Default::default() };
        for (i, e) in scene.entities.iter().enumerate() {
            made.places.insert(e.id, (e.parent, e.transform.clone(), e.active));
            if resolved.active[i] && counts(e) {
                made.put(e.id, Some(Bound::of(e, resolved.world[i])));
            }
        }
        made
    }

    /// Brings these and what's in them up to date.
    fn update(&mut self, scene: &Scene, kin: &Kin, edited: &[EntityId]) {
        let mut todo: Vec<EntityId> = edited.to_vec();
        let mut whole = HashSet::new(); //(with all that's in them)
        let mut alone = HashSet::new();
        while let Some(id) = todo.pop() {
            let e = scene.get(id);
            let now = e.map(|e| (e.parent, e.transform.clone(), e.active));
            if now.as_ref() != self.places.get(&id) || whole.contains(&id) {
                match now {
                    Some(now) => self.places.insert(id, now),
                    None => self.places.remove(&id),
                };
                todo.extend(kin.children(Some(id)).iter().filter(|&&c| whole.insert(c)));
            } else if !alone.insert(id) {
                continue;
            }
            let there = e.filter(|e| counts(e) && scene.active_in_hierarchy(id));
            self.put(id, there.map(|e| Bound::of(e, scene.world_matrix(id))));
        }
        self.seen = scene.edits.mark();
    }

    /// Puts a part where it is now (None: it isn't in the world).
    fn put(&mut self, id: EntityId, bound: Option<Bound>) {
        let spot = match self.spots.get(&id) {
            Some(&spot) => spot,
            None if bound.is_none() => return,
            None => self.free.pop().unwrap_or_else(|| {
                self.list.push(None);
                self.list.len() - 1
            }),
        };
        let old = std::mem::replace(&mut self.list[spot], bound);
        if bound.is_some() {
            self.spots.insert(id, spot);
        } else {
            self.spots.remove(&id);
            self.free.push(spot);
        }
        if let Some(grid) = self.grid.get_mut().filter(|_| old != bound) {
            if let Some(old) = &old {
                grid.lists(old, |list| list.retain(|&i| i != spot as u32));
            }
            if let Some(new) = &bound {
                grid.lists(new, |list| list.push(spot as u32));
            }
        }
    }

    fn grid(&self) -> &Grid {
        self.grid.get_or_init(|| {
            let mut grid = Grid::default();
            for (i, b) in self.list.iter().enumerate() {
                if let Some(b) = b {
                    grid.lists(b, |list| list.push(i as u32));
                }
            }
            grid
        })
    }

    /// Looks at every part that may be within `reach` of the way from `from` to `to`, nearer ones
    /// about first; `look` says how far along (0 to 1) it's still worth looking.
    fn along(&self, from: Vec3, to: Vec3, reach: f32, mut look: impl FnMut(&Bound) -> f32) {
        self.asked.set(self.asked.get() + 1);
        if self.asked.get() < 4 || self.list.len() < 64 {
            self.list.iter().flatten().for_each(|b| { look(b); });
            return;
        }
        let grid = self.grid();
        let mut look = |i: u32| self.list[i as usize].as_ref().map_or(1.0, &mut look);
        let mut until = grid.everywhere.iter().map(|&i| look(i)).fold(1.0, f32::min);
        let steps = ((to - from).with_y(0.0).length() / CELL).ceil().clamp(1.0, 4096.0);
        let mut seen = HashSet::new();
        for i in 0..steps as u32 {
            let (a, b) = (i as f32 / steps, (i + 1) as f32 / steps);
            if a > until {
                return;
            }
            let (a, b) = (from.lerp(to, a), from.lerp(to, b));
            let (xs, zs) = squares(a.min(b) - reach, a.max(b) + reach);
            for cell in xs.flat_map(|x| zs.clone().map(move |z| (x, z))) {
                if !seen.insert(cell) {
                    continue;
                }
                //(a part in several squares is looked at again: cheaper than remembering)
                for &i in grid.cells.get(&cell).into_iter().flatten() {
                    until = until.min(look(i));
                }
            }
        }
    }
}

/// Every part in the world, kept in step with the scene.
pub fn bounds(w: &World) -> Rc<Bounds> {
    let scene = &w.scene;
    let mut kept = w.around.borrow_mut();
    let edited = kept.as_ref().and_then(|b| scene.edits.since(b.seen));
    if let (Some(b), Some(edited)) = (kept.as_mut().and_then(Rc::get_mut), edited) && edited.len() < 4096 {
        if !edited.is_empty() {
            b.update(scene, &w.kin(), edited);
        }
    } else if kept.as_ref().is_none_or(|b| b.seen != scene.edits.mark()) {
        *kept = Some(Rc::new(Bounds::new(scene)));
    }
    kept.clone().unwrap()
}

/// A part's true shape, at `world`.
fn shape_of(e: &Entity, world: Mat4) -> Option<(SharedShape, Pose)> {
    let (shape, _) = e.solid(Mat4::IDENTITY);
    let made = match shape {
        Shape::Model(_) => crate::terrain::model_collider(e, world, false).or_else(|| crate::character::collider(&Shape::Primitive("cube".into()), world)),
        shape => crate::character::collider(&shape, world),
    }?;
    Some((made.shape, made.position))
}

/// How far along `dir` a point meets a box `half` big each way round `b`: where it goes in
/// (less than 0 from inside) and through which face.
fn slab(b: &Bound, half: Vec3, origin: Vec3, dir: Vec3) -> Option<(f32, Vec3)> {
    let inverse = b.turn.inverse();
    let (o, d) = (inverse * (origin - b.centre), inverse * dir);
    let (mut near, mut far, mut axis) = (f32::NEG_INFINITY, f32::INFINITY, 0);
    for i in 0..3 {
        if d[i].abs() < 1e-8 {
            if o[i].abs() > half[i] {
                return None;
            }
            continue;
        }
        let (t1, t2) = ((-half[i] - o[i]) / d[i], (half[i] - o[i]) / d[i]);
        if t1.min(t2) > near {
            near = t1.min(t2);
            axis = i;
        }
        far = far.min(t1.max(t2));
    }
    if near > far || far < 0.0 {
        return None;
    }
    let mut normal = Vec3::ZERO;
    normal[axis] = -d[axis].signum();
    Some((near, b.turn * normal))
}

/// The first part something flying from `from` along `way` hits. What it starts in isn't hit, as
/// on Roblox.
pub fn cast(w: &World, what: &Cast, from: Mat4, way: Vec3, filter: &Filter, skip: Option<EntityId>) -> Option<Hit> {
    cast_in(w, &bounds(w), what, from, way, filter, skip)
}

/// The same, with the parts where they were when `bounds` was asked.
pub fn cast_in(w: &World, bounds: &Bounds, what: &Cast, from: Mat4, way: Vec3, filter: &Filter, skip: Option<EntityId>) -> Option<Hit> {
    let scene = &w.scene;
    let length = way.length();
    let (_, turn, origin) = from.to_scale_rotation_translation();
    let flying: Option<(SharedShape, Pose, f32)> = match what {
        Cast::Ray => None,
        Cast::Ball(radius) => Some((SharedShape::ball(radius.max(0.001)), Pose::from_translation(rv(origin)), *radius)),
        Cast::Box(size) => {
            let half = (*size * 0.5).max(Vec3::splat(0.001));
            Some((SharedShape::cuboid(half.x, half.y, half.z), pose(Mat4::from_rotation_translation(turn, origin)), half.length()))
        }
        Cast::Part(id) => {
            let e = scene.get(*id)?;
            let world = scene.world_matrix(*id);
            let (shape, place) = if matches!(e.shape, Shape::Model(_)) {
                let hull = crate::terrain::model_collider(e, world, true)?;
                (hull.shape, hull.position)
            } else {
                shape_of(e, world)?
            };
            let radius = e.solid(world).1.to_scale_rotation_translation().0.length() * 0.5;
            Some((shape, place, radius))
        }
    };
    let origin = flying.as_ref().map_or(origin, |f| gv(f.1.translation));
    if !(length > 0.0 && length.is_finite() && origin.is_finite()) {
        return None;
    }
    let dir = way / length;
    let groups = filter.groups(scene);
    let reach = flying.as_ref().map_or(0.0, |f| f.2);
    let mut best: Option<Hit> = None;
    bounds.along(origin, origin + way, reach, |b| {
        let nearest = best.as_ref().map_or(length, |h| h.distance);
        let mut near = 0.0;
        let mut normal = Vec3::ZERO;
        if !b.terrain {
            let Some((t, n)) = slab(b, b.half + reach, origin, dir).filter(|(t, _)| *t <= nearest) else { return nearest / length };
            (near, normal) = (t, n);
        }
        let Some(e) = scene.get(b.id) else { return 1.0 };
        if skip.is_some_and(|s| scene.is_descendant(b.id, s)) || !filter.lets(scene, e, groups.as_ref()) {
            return nearest / length;
        }
        let hit = match &flying {
            //(a plain block's box is its shape)
            None if matches!(&e.solid(b.world).0, Shape::Primitive(p) if p == "cube") => {
                (near > 0.0).then(|| Hit { part: b.id, at: origin + dir * near, normal, distance: near })
            }
            None => shape_of(e, b.world).and_then(|(shape, place)| {
                let hit = shape.cast_ray_and_get_normal(&place, &Ray::new(rv(origin), rv(dir)), nearest, true)?;
                (hit.time_of_impact > 0.0).then(|| Hit { part: b.id, at: origin + dir * hit.time_of_impact, normal: gv(hit.normal), distance: hit.time_of_impact })
            }),
            Some((moving, start, _)) => shape_of(e, b.world).and_then(|(shape, place)| {
                let options = ShapeCastOptions { max_time_of_impact: nearest, stop_at_penetration: true, ..Default::default() };
                let hit = query::cast_shapes(start, rv(dir), &*moving.0, &place, rv(Vec3::ZERO), &*shape.0, options).ok()??;
                (hit.time_of_impact > 0.0).then(|| {
                    Hit { part: b.id, at: gv(place * hit.witness2), normal: gv(place.rotation * hit.normal2), distance: hit.time_of_impact }
                })
            }),
        };
        if let Some(hit) = hit && hit.distance <= nearest {
            best = Some(hit);
        }
        best.as_ref().map_or(1.0, |h| h.distance / length)
    });
    best
}

/// A place parts are looked for in.
pub enum Zone {
    Box(Mat4, Vec3),
    Ball(Vec3, f32),
    /// Where a part is, going by the true shapes of both.
    Part(EntityId),
    /// The same, a mesh that's loose counting as the hull round it (as it does in the physics).
    Loose(EntityId),
}

/// The parts (by their boxes) that are at least partly in a zone.
pub fn inside(w: &World, zone: &Zone, filter: &Filter) -> Vec<EntityId> {
    inside_in(w, &bounds(w), zone, filter)
}

/// The same, with the parts where they were when `bounds` was asked.
pub fn inside_in(w: &World, bounds: &Bounds, zone: &Zone, filter: &Filter) -> Vec<EntityId> {
    let scene = &w.scene;
    let hulls = matches!(zone, Zone::Loose(_));
    let true_shape = |e: &Entity, world: Mat4| {
        let loose = hulls && matches!(e.shape, Shape::Model(_)) && !e.roblox.as_ref().is_some_and(|r| r.anchored);
        let hull = loose.then(|| crate::terrain::model_collider(e, world, true)).flatten();
        hull.map(|h| (h.shape, h.position)).or_else(|| shape_of(e, world))
    };
    let block = |half: Vec3| SharedShape::cuboid(half.x.max(1e-3), half.y.max(1e-3), half.z.max(1e-3));
    let (shape, place, centre, radius) = match *zone {
        Zone::Box(at, size) => (block(size * 0.5), pose(at), at.w_axis.truncate(), size.length() * 0.5),
        Zone::Ball(at, radius) => (SharedShape::ball(radius.max(1e-3)), Pose::from_translation(rv(at)), at, radius),
        Zone::Part(id) | Zone::Loose(id) => {
            let Some((shape, place)) = scene.get(id).and_then(|e| true_shape(e, scene.world_matrix(id))) else { return Vec::new() };
            let (size, _, at) = scene.world_matrix(id).to_scale_rotation_translation();
            (shape, place, at, size.abs().length() * 0.5)
        }
    };
    let exact = if let Zone::Part(id) | Zone::Loose(id) = zone { Some(*id) } else { None };
    let groups = filter.groups(scene);
    let near = shape.compute_aabb(&place).loosened(filter.margin);
    let mut found = Vec::new();
    let radius = radius + filter.margin;
    bounds.along(centre, centre, radius, |b| {
        let full = filter.most > 0 && found.len() >= filter.most;
        if full || b.terrain || Some(b.id) == exact || b.centre.distance(centre) > b.half.length() + radius {
            return 1.0;
        }
        let Some(e) = scene.get(b.id) else { return 1.0 };
        if !filter.lets(scene, e, groups.as_ref()) {
            return 1.0;
        }
        let other = match exact {
            //(nothing like near: their true shapes needn't be looked at)
            Some(_) if !near.intersects(&block(b.half).compute_aabb(&pose(Mat4::from_rotation_translation(b.turn, b.centre)))) => None,
            Some(_) => true_shape(e, b.world),
            None => Some((block(b.half), pose(Mat4::from_rotation_translation(b.turn, b.centre)))),
        };
        let Some((with, at)) = other else { return 1.0 };
        //(parts side by side only touch: that isn't overlapping)
        let touching = if filter.margin > 0.0 {
            //(how deep they overlap takes far longer to find than how far apart they are)
            query::distance(&place, &*shape.0, &at, &*with.0).is_ok_and(|d| d.distance < filter.margin - 1e-3)
        } else {
            query::contact(&place, &*shape.0, &at, &*with.0, 0.0).ok().flatten().is_some_and(|c| c.dist < -1e-3)
        };
        if touching && !found.contains(&b.id) {
            found.push(b.id);
        }
        1.0
    });
    found
}
