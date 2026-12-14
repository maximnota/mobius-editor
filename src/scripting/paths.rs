//! Finding the way (PathfindingService): over the ground round walls, up steps, across jumps and
//! down drops, through a grid worked out as it's walked (nothing's made ahead of time).
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};

use glam::{Mat4, Vec3};

use super::queries::{bounds, cast_in, inside_in, Bounds, Cast, Filter, Zone};
use super::World;
use crate::constraints::{boolean, class, enabled, reference};
use crate::scene::EntityId;

/// Who's walking, and what they can do.
pub struct Agent {
    pub radius: f32,
    pub height: f32,
    pub jumps: bool,
    pub spacing: f32,
    /// What crossing a material or a PathfindingModifier's Label costs (1: plain ground).
    pub costs: HashMap<String, f32>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum How {
    Walk,
    Jump,
    Custom,
}

pub struct Waypoint {
    pub at: Vec3,
    pub how: How,
    pub label: String,
}

/// As wide as a step of the grid is.
const CELL: f32 = 2.0;
const STEP_UP: f32 = 2.2;
const JUMP_UP: f32 = 7.0;
const DROP: f32 = 40.0;
/// Places looked at before giving up.
const MOST: usize = 12_000;

type Key = (i32, i32, i32);

struct Node {
    at: Vec3,
    cost: f32,
    from: Option<(Key, How, String)>,
    done: bool,
}

struct Next(f32, Key);
impl PartialEq for Next {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for Next {}
impl PartialOrd for Next {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Next {
    fn cmp(&self, other: &Self) -> Ordering {
        other.0.total_cmp(&self.0) //(the cheapest comes out first)
    }
}

/// The world as a walker sees it.
struct Ground<'a> {
    w: &'a World,
    around: &'a Bounds,
    agent: &'a Agent,
    filter: Filter,
    /// Parts that cost more or less, by their modifiers' labels.
    labels: HashMap<EntityId, String>,
}

impl Ground<'_> {
    /// The floor under a place, no further down than `deep`: where, and what it costs to be on.
    fn floor(&self, at: Vec3, deep: f32) -> Option<(Vec3, f32)> {
        let hit = cast_in(self.w, self.around, &Cast::Ray, Mat4::from_translation(at), Vec3::NEG_Y * deep, &self.filter, None)?;
        if hit.normal.y < 0.5 {
            return None;
        }
        let part = self.w.scene.get(hit.part)?;
        let material = part.roblox.as_ref().map_or("", |r| r.material.as_str());
        let cost = self.labels.get(&hit.part).and_then(|l| self.agent.costs.get(l)).or_else(|| self.agent.costs.get(material));
        let cost = cost.copied().unwrap_or(1.0);
        cost.is_finite().then(|| (hit.at, cost.max(0.01)))
    }

    /// Whether it fits, standing there.
    fn fits(&self, feet: Vec3) -> bool {
        let tall = (self.agent.height - STEP_UP).max(0.5);
        let wide = (self.agent.radius * 2.0 - 0.1).max(0.2);
        let zone = Zone::Box(Mat4::from_translation(feet + Vec3::Y * (STEP_UP + tall / 2.0)), Vec3::new(wide, tall, wide));
        inside_in(self.w, self.around, &zone, &self.filter).is_empty()
    }

    /// Whether nothing's in the way from one to the other, at chest height.
    fn clear(&self, from: Vec3, to: Vec3) -> bool {
        let up = Vec3::Y * (STEP_UP + self.agent.radius);
        let ball = Cast::Ball((self.agent.radius - 0.1).max(0.1));
        cast_in(self.w, self.around, &ball, Mat4::from_translation(from + up), to - from, &self.filter, None).is_none()
    }

    /// Whether it can walk straight from one to the other.
    fn straight(&self, from: Vec3, to: Vec3) -> bool {
        if !self.clear(from, to) {
            return false;
        }
        let steps = (to - from).length().ceil().max(1.0);
        let mut last = from.y;
        (1..=steps as u32).all(|i| {
            let at = from.lerp(to, i as f32 / steps);
            match self.floor(at.with_y(last + STEP_UP), STEP_UP * 2.0) {
                Some((floor, cost)) if cost == 1.0 && self.fits(floor) => {
                    last = floor.y;
                    true
                }
                _ => false,
            }
        })
    }
}

fn key(at: Vec3) -> Key {
    ((at.x / CELL).round() as i32, (at.y / 3.0).round() as i32, (at.z / CELL).round() as i32)
}

/// The way from one place to another, or the way to the nearest it can get (false).
pub fn find(w: &World, agent: &Agent, from: Vec3, to: Vec3) -> (Vec<Waypoint>, bool) {
    let around = bounds(w);
    let scene = &w.scene;
    //characters aren't in the way, nor what a modifier lets through
    let mut filter = Filter { solid: true, ..Default::default() };
    let mut labels = HashMap::new();
    let mut links = Vec::new();
    for e in &scene.entities {
        match class(e) {
            "Humanoid" => filter.list.extend(e.parent),
            "PathfindingModifier" => {
                if let Some(part) = e.parent {
                    if boolean(e, "PassThrough") == Some(true) {
                        filter.list.insert(part);
                    }
                    let label = e.roblox.as_ref().and_then(|r| r.props.get("Label")).and_then(|v| v.as_str()).unwrap_or("");
                    labels.insert(part, label.to_string());
                }
            }
            "PathfindingLink" if enabled(e) => {
                let end = |key| reference(e, key).filter(|&a| scene.get(a).is_some()).map(|a| scene.world_matrix(a).w_axis.truncate());
                if let (Some(a), Some(b)) = (end("Attachment0"), end("Attachment1")) {
                    let label = e.roblox.as_ref().and_then(|r| r.props.get("Label")).and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let cost = agent.costs.get(&label).copied().unwrap_or(1.0);
                    if cost.is_finite() {
                        links.push((a, b, label.clone(), cost));
                        if boolean(e, "IsBidirectional") != Some(false) {
                            links.push((b, a, label, cost));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let ground = Ground { w, around: &around, agent, filter, labels };
    let start = ground.floor(from + Vec3::Y, 20.0).map_or(from, |f| f.0);
    let goal = ground.floor(to + Vec3::Y, 20.0).map_or(to, |f| f.0);
    if ground.straight(start, goal) {
        return (spaced(vec![(start, How::Walk, String::new()), (goal, How::Walk, String::new())], agent.spacing), true);
    }

    let guess = |at: Vec3| at.distance(goal);
    let mut nodes: HashMap<Key, Node> = HashMap::new();
    let mut open = BinaryHeap::new();
    nodes.insert(key(start), Node { at: start, cost: 0.0, from: None, done: false });
    open.push(Next(guess(start), key(start)));
    let (mut best, mut found) = ((guess(start), key(start)), false);
    let mut looked = 0;
    while let Some(Next(_, here)) = open.pop() {
        let node = nodes.get_mut(&here).unwrap();
        if std::mem::replace(&mut node.done, true) {
            continue;
        }
        let (at, cost) = (node.at, node.cost);
        if guess(at) < best.0 {
            best = (guess(at), here);
        }
        let over = (at - goal).with_y(0.0).length();
        if over <= CELL * 1.5 && (at.y - goal.y).abs() < 3.0 && ground.clear(at, goal) {
            best = (0.0, here);
            found = true;
            break;
        }
        looked += 1;
        if looked > MOST {
            break;
        }
        let mut reached: Vec<(Vec3, f32, How, String)> = Vec::new();
        for (x, z) in [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1)] {
            let side = Vec3::new((here.0 + x) as f32 * CELL, at.y, (here.2 + z) as f32 * CELL);
            let way = side - at;
            let far = way.length();
            let step = ground.floor(side + Vec3::Y * STEP_UP, STEP_UP + DROP);
            if let Some((floor, weight)) = step {
                if ground.fits(floor) && ground.clear(at, side) {
                    let fall = (at.y - floor.y).max(0.0);
                    reached.push((floor, (far + fall * 0.5) * weight, How::Walk, String::new()));
                    if fall < STEP_UP {
                        continue;
                    }
                }
            }
            if !agent.jumps || x != 0 && z != 0 {
                continue;
            }
            //up onto something, or over a gap
            let high = side + Vec3::Y * JUMP_UP;
            if let Some((floor, weight)) = ground.floor(high, JUMP_UP - STEP_UP) && ground.fits(floor) {
                let over = at.with_y(floor.y);
                if ground.fits(over) && ground.clear(over, floor) {
                    reached.push((floor, (far + (floor.y - at.y) + 4.0) * weight, How::Jump, String::new()));
                }
            }
            for cells in 2..=5 {
                let over = at + way * cells as f32;
                if let Some((floor, weight)) = ground.floor(over + Vec3::Y * 3.0, 6.0) {
                    let top = Vec3::Y * 3.0;
                    if ground.fits(floor) && ground.clear(at + top, over + top) {
                        reached.push((floor, (far * cells as f32 + 6.0) * weight, How::Jump, String::new()));
                    }
                    break;
                }
            }
        }
        for (a, b, label, weight) in &links {
            if a.distance(at) < CELL * 2.0 {
                reached.push((*b, a.distance(*b) * weight, How::Custom, label.clone()));
            }
        }
        for (floor, more, how, label) in reached {
            let (there, total) = (key(floor), cost + more);
            if there == here || nodes.get(&there).is_some_and(|n| n.done || n.cost <= total) {
                continue;
            }
            nodes.insert(there, Node { at: floor, cost: total, from: Some((here, how, label)), done: false });
            open.push(Next(total + guess(floor), there));
        }
    }

    //back from where it got to, the corners nobody needs left out
    let mut way = Vec::new();
    if found {
        way.push((goal, How::Walk, String::new()));
    }
    let mut at = Some(best.1);
    while let Some(k) = at {
        let node = &nodes[&k];
        let (how, label) = node.from.as_ref().map_or((How::Walk, String::new()), |f| (f.1, f.2.clone()));
        way.push((node.at, how, label));
        at = node.from.as_ref().map(|f| f.0);
    }
    way.reverse();
    let mut kept: Vec<(Vec3, How, String)> = vec![way[0].clone()];
    let mut i = 0;
    while i + 1 < way.len() {
        let mut next = i + 1;
        if way[next].1 == How::Walk {
            while next + 1 < way.len() && next < i + 40 && way[next + 1].1 == How::Walk && ground.straight(way[i].0, way[next + 1].0) {
                next += 1;
            }
        }
        kept.push(way[next].clone());
        i = next;
    }
    (spaced(kept, agent.spacing), found)
}

/// With more points along the long stretches, as Roblox has them.
fn spaced(way: Vec<(Vec3, How, String)>, spacing: f32) -> Vec<Waypoint> {
    let mut out: Vec<Waypoint> = Vec::new();
    for (at, how, label) in way {
        if let Some(last) = out.last().map(|w| w.at).filter(|_| how == How::Walk && spacing.is_finite()) {
            let pieces = (last.distance(at) / spacing.max(1.0)).ceil().min(1000.0) as u32;
            for i in 1..pieces {
                out.push(Waypoint { at: last.lerp(at, i as f32 / pieces as f32), how, label: label.clone() });
            }
        }
        out.push(Waypoint { at, how, label });
    }
    out
}

/// A walker's `costs` and the rest, as scripts give them.
pub fn agent(get: impl Fn(&str) -> Option<f32>, costs: HashMap<String, f32>) -> Agent {
    Agent {
        radius: get("AgentRadius").unwrap_or(2.0).clamp(0.2, 20.0),
        height: get("AgentHeight").unwrap_or(5.0).clamp(1.0, 60.0),
        jumps: get("AgentCanJump") != Some(0.0),
        spacing: get("WaypointSpacing").unwrap_or(4.0),
        costs,
    }
}
