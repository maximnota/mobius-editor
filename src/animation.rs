//! Roblox animations: tracks played on a model whose parts are held together by Motor6Ds (a
//! player's figure, an NPC, a pet, a door), mixed by priority and weight, moving the parts.
//!
//! A clip comes from the project (`Roblox/Animations/<id>.json`, put there by the importer), from
//! a KeyframeSequence in the place, or is one of our own for the animations every Roblox character
//! comes with. A server keeps time and tells clients what it plays (the Animator's `Tracks`); the
//! machines that show a model move its parts.
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use glam::{EulerRot, Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::constraints::{class, num, reference};
use crate::physics::rigid;
use crate::scene::{Entity, EntityId, Scene};
use crate::scripting::World;

/// A place and a way to face.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct At {
    pub at: Vec3,
    pub turn: Quat,
}

impl At {
    pub const STILL: At = At { at: Vec3::ZERO, turn: Quat::IDENTITY };

    pub fn of(m: Mat4) -> At {
        let m = rigid(m);
        At { at: m.w_axis.truncate(), turn: Quat::from_mat4(&m).normalize() }
    }

    fn turned(turn: Quat) -> At {
        At { at: Vec3::ZERO, turn }
    }

    fn then(self, next: At) -> At {
        At { at: self.at + self.turn * next.at, turn: (self.turn * next.turn).normalize() }
    }

    fn back(self) -> At {
        let turn = self.turn.inverse();
        At { at: turn * -self.at, turn }
    }

    fn toward(self, to: At, t: f32) -> At {
        At { at: self.at.lerp(to.at, t), turn: self.turn.slerp(to.turn, t) }
    }

    fn matrix(self) -> Mat4 {
        Mat4::from_rotation_translation(self.turn, self.at)
    }
}

/// How a part gets from one key to the next: a style and a direction, as Roblox names them.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Key {
    pub time: f32,
    pub pose: At,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub style: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub way: String,
}

/// A keyframe's name and markers, which scripts hear go by.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Mark {
    pub time: f32,
    pub name: String,
    /// (name, value) of each marker.
    #[serde(default)]
    pub markers: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Clip {
    pub length: f32,
    pub looped: bool,
    pub priority: i32,
    /// What each part does, in order of time.
    pub parts: HashMap<String, Vec<Key>>,
    pub marks: Vec<Mark>,
}

/// Roblox's AnimationPriority, lowest first.
pub fn priority(name: &str) -> i32 {
    match name {
        "Core" => -1,
        "Idle" => 0,
        "Movement" => 1,
        "Action" => 2,
        "Action2" => 3,
        "Action3" => 4,
        "Action4" => 5,
        _ => 2,
    }
}

fn ease(style: &str, way: &str, t: f32) -> f32 {
    let into = |x: f32| match style {
        "Constant" => 0.0,
        "Cubic" | "CubicV2" => x * x * x,
        "Elastic" if x > 0.0 && x < 1.0 => -(2f32.powf(10.0 * x - 10.0)) * ((x * 10.0 - 10.75) * std::f32::consts::TAU / 3.0).sin(),
        "Bounce" => {
            let y = 1.0 - x;
            1.0 - match y {
                y if y < 1.0 / 2.75 => 7.5625 * y * y,
                y if y < 2.0 / 2.75 => 7.5625 * (y - 1.5 / 2.75).powi(2) + 0.75,
                y if y < 2.5 / 2.75 => 7.5625 * (y - 2.25 / 2.75).powi(2) + 0.9375,
                y => 7.5625 * (y - 2.625 / 2.75).powi(2) + 0.984375,
            }
        }
        _ => x,
    };
    match way {
        "Out" if style != "Constant" => 1.0 - into(1.0 - t),
        "InOut" if t < 0.5 => into(t * 2.0) / 2.0,
        "InOut" if style != "Constant" => 1.0 - into((1.0 - t) * 2.0) / 2.0,
        _ => into(t),
    }
}

impl Clip {
    fn pose(&self, part: &str, time: f32) -> Option<At> {
        let keys = self.parts.get(part)?;
        let next = keys.partition_point(|k| k.time <= time);
        let Some(from) = next.checked_sub(1).map(|i| &keys[i]) else { return keys.first().map(|k| k.pose) };
        let Some(to) = keys.get(next) else { return Some(from.pose) };
        Some(from.pose.toward(to.pose, ease(&from.style, &from.way, (time - from.time) / (to.time - from.time).max(1e-5))))
    }

    /// A KeyframeSequence in the place.
    pub fn of_sequence(scene: &Scene, id: EntityId) -> Option<Clip> {
        let sequence = scene.get(id).filter(|e| class(e) == "KeyframeSequence")?;
        let prop = |e: &Entity, key: &str| e.roblox.as_ref().and_then(|r| r.props.get(key).cloned());
        let item = |e: &Entity, key: &str| prop(e, key).and_then(|v| v.get("v")?.as_str().map(String::from)).unwrap_or_default();
        let mut clip = Clip { looped: prop(sequence, "Loop").and_then(|v| v.as_bool()).unwrap_or(false), priority: priority(&item(sequence, "Priority")), ..Default::default() };
        for frame in scene.children(Some(id)).filter(|e| class(e) == "Keyframe") {
            let time = prop(frame, "Time").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
            let mut mark = Mark { time, name: frame.name.clone(), markers: vec![] };
            let mut todo: Vec<&Entity> = scene.children(Some(frame.id)).collect();
            while let Some(e) = todo.pop() {
                match class(e) {
                    "KeyframeMarker" => mark.markers.push((e.name.clone(), prop(e, "Value").and_then(|v| v.as_str().map(String::from)).unwrap_or_default())),
                    "Pose" => {
                        if prop(e, "Weight").and_then(|v| v.as_f64()) != Some(0.0) {
                            let pose = crate::constraints::cframe(e, "CFrame").map_or(At::STILL, At::of);
                            let (style, way) = (item(e, "EasingStyle"), item(e, "EasingDirection"));
                            clip.parts.entry(e.name.clone()).or_default().push(Key { time, pose, style, way });
                        }
                        todo.extend(scene.children(Some(e.id)));
                    }
                    _ => {}
                }
            }
            clip.marks.push(mark);
        }
        Some(clip.in_order())
    }

    pub fn in_order(mut self) -> Clip {
        for keys in self.parts.values_mut() {
            keys.sort_by(|a, b| a.time.total_cmp(&b.time));
        }
        self.marks.sort_by(|a, b| a.time.total_cmp(&b.time));
        let last = self.parts.values().filter_map(|k| k.last()).map(|k| k.time).chain(self.marks.last().map(|m| m.time));
        self.length = last.fold(0.0, f32::max);
        self
    }

    /// The same for the other kind of character: R15's fifteen parts, or R6's six.
    fn suited(&self, r6: bool) -> Clip {
        let mut clip = Clip { parts: HashMap::new(), ..self.clone() };
        for (name, keys) in &self.parts {
            let pair = LIKE.iter().find(|(six, fifteen)| if r6 { name == fifteen } else { name == six });
            let turned = |frame: Quat| keys.iter().map(|k| {
                let frame = At::turned(if r6 { frame } else { frame.inverse() });
                Key { pose: frame.back().then(k.pose).then(frame), ..k.clone() }
            }).collect::<Vec<_>>();
            match pair {
                Some((six, fifteen)) => clip.parts.insert((if r6 { *six } else { *fifteen }).into(), turned(standard(six, true).map_or(Quat::IDENTITY, |j| j.turn))),
                None => clip.parts.insert(name.clone(), keys.clone()),
            };
        }
        clip
    }
}

/// An R6 part, and the R15 one that stands for it.
const LIKE: [(&str, &str); 6] = [
    ("Torso", "LowerTorso"), ("Head", "Head"), ("Right Arm", "RightUpperArm"), ("Left Arm", "LeftUpperArm"), ("Right Leg", "RightUpperLeg"), ("Left Leg", "LeftUpperLeg"),
];

/// How Roblox's joint to a character's part is turned, and where it is in what holds that.
fn standard(name: &str, r6: bool) -> Option<At> {
    crate::skeleton::bones(r6).iter().find(|b| b.name == name).map(|b| At { at: b.c0, turn: b.frame() })
}

/// One animation being played on something.
pub struct Track {
    pub id: u32,
    /// The Animator, AnimationController or Humanoid it was loaded by, and the model that moves.
    pub animator: EntityId,
    model: EntityId,
    clip: Arc<Clip>,
    pub content: String,
    pub time: f32,
    pub speed: f32,
    pub weight: f32,
    pub wanted: f32,
    /// Weight gained or lost a second.
    fade: f32,
    pub looped: bool,
    pub priority: i32,
    pub length: f32,
    stopping: bool,
    /// Its number among what the server plays, on a client.
    remote: Option<u32>,
}

/// What happened to a track, for scripts: (track, what, name, value).
pub type Happened = (u32, &'static str, String, String);

struct Joint {
    /// The part that's held, and the one it hangs from.
    part: EntityId,
    on: EntityId,
    name: String,
    /// The Motor6D (None: they're held rigidly, `rest` apart).
    motor: Option<EntityId>,
    /// The motor's Part1 is the one it hangs from.
    reversed: bool,
    rest: At,
}

struct Rig {
    joints: Vec<Joint>,
    /// Its Bones, which meshes bend by.
    bones: Vec<(EntityId, String)>,
    /// How many things are in the model (more or fewer: it's to be looked at again).
    family: usize,
    age: u32,
    /// How the figure's R6 (rather than R15).
    r6: bool,
}

#[derive(Default)]
pub struct Animations {
    pub tracks: Vec<Track>,
    next: u32,
    pub happened: Vec<Happened>,
    clips: HashMap<(String, Option<bool>), Option<Arc<Clip>>>,
    rigs: HashMap<EntityId, Rig>,
    /// Animators the server changed, to look at.
    pub heard: Vec<EntityId>,
    /// Models to pose though nothing plays: their joints were changed, or their last track ended.
    pub touched: Vec<EntityId>,
    /// The IKControls there are.
    reaching: crate::scripting::kin::Kind,
}

/// What the server plays on an Animator, as its clients are told.
#[derive(Serialize, Deserialize)]
struct Told {
    n: u32,
    a: String,
    t: f32,
    s: f32,
    w: f32,
    f: f32,
    l: bool,
    p: i32,
}

pub const TOLD: &str = "Tracks";

impl Animations {
    /// Starts an animation, taking `fade` seconds to show in full. None: there's no such animation.
    pub fn play(&mut self, scene: &Scene, project: &Path, animator: EntityId, content: &str, fade: f32) -> Option<u32> {
        let mut model = scene.get(animator)?.parent?;
        if matches!(class(scene.get(model)?), "Humanoid" | "AnimationController") {
            model = scene.get(model)?.parent?;
        }
        let human = scene.children(Some(model)).any(|e| class(e) == "Humanoid");
        let body = human.then(|| scene.children(Some(model)).any(|e| e.name == "Torso"));
        let clip = self.clip(scene, project, content, body)?;
        self.next += 1;
        self.tracks.push(Track {
            id: self.next, animator, model, content: content.into(), time: 0.0, speed: 1.0, weight: if fade > 0.0 { 0.0 } else { 1.0 }, wanted: 1.0,
            fade: 1.0 / fade.max(1e-3), looped: clip.looped, priority: clip.priority, length: clip.length, clip, stopping: false, remote: None,
        });
        Some(self.next)
    }

    /// A clip, made to suit a body: R6 (Some(true)), R15 (Some(false)) or neither.
    fn clip(&mut self, scene: &Scene, project: &Path, content: &str, body: Option<bool>) -> Option<Arc<Clip>> {
        self.clips.entry((content.to_string(), body)).or_insert_with(|| {
            let found = find(scene, project, content)?;
            let has = |names: [&str; 3]| names.iter().any(|n| found.parts.contains_key(*n));
            let (six, fifteen) = (has(["Torso", "Right Arm", "Right Leg"]), has(["LowerTorso", "RightUpperArm", "RightUpperLeg"]));
            Some(Arc::new(match body {
                Some(true) if fifteen && !six => found.suited(true),
                Some(false) if six && !fifteen => found.suited(false),
                _ => found,
            }))
        }).clone()
    }

    /// A clip's length, whether it loops and its priority, without playing it.
    pub fn about(&mut self, scene: &Scene, project: &Path, content: &str) -> Option<(f32, bool, i32)> {
        self.clip(scene, project, content, None).map(|clip| (clip.length, clip.looped, clip.priority))
    }

    pub fn get(&mut self, id: u32) -> Option<&mut Track> {
        self.tracks.iter_mut().find(|t| t.id == id)
    }

    /// When a named keyframe of a track's comes.
    pub fn keyframe(&self, id: u32, name: &str) -> Option<f32> {
        self.tracks.iter().find(|t| t.id == id)?.clip.marks.iter().find(|m| m.name == name).map(|m| m.time)
    }

    pub fn stop(&mut self, id: u32, fade: f32) {
        if let Some(t) = self.get(id) {
            (t.stopping, t.wanted, t.fade) = (true, 0.0, t.weight / fade.max(1e-3));
        }
    }

    /// Its weight changes over `fade` seconds.
    pub fn weigh(&mut self, id: u32, weight: f32, fade: f32) {
        if let Some(t) = self.get(id) {
            (t.wanted, t.fade) = (weight, (weight - t.weight).abs() / fade.max(1e-3));
        }
    }

    /// Forgets a content's clip (a script registered it anew).
    pub fn forget(&mut self, content: &str) {
        self.clips.retain(|(c, _), _| c != content);
    }

    /// On a server: what an Animator plays changed, so its clients are told.
    pub fn tell(&self, scene: &mut Scene, animator: EntityId) {
        let told: Vec<Told> = self.tracks.iter().filter(|t| t.animator == animator && !t.stopping).map(|t| {
            Told { n: t.id, a: t.content.clone(), t: t.time, s: t.speed, w: t.wanted, f: 1.0 / t.fade.max(1e-3), l: t.looped, p: t.priority }
        }).collect();
        if let Some(r) = scene.get_mut(animator).and_then(|e| e.roblox.as_mut()) {
            r.props.insert(TOLD.into(), serde_json::to_value(told).unwrap_or_default());
        }
    }

    /// On a client: plays and stops what the server does.
    fn hear(&mut self, scene: &Scene, project: &Path) {
        for animator in std::mem::take(&mut self.heard) {
            let told = scene.get(animator).and_then(|e| e.roblox.as_ref()?.props.get(TOLD).cloned());
            let told: Vec<Told> = told.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
            let gone: Vec<u32> = self.tracks.iter().filter(|t| t.animator == animator && !t.stopping && t.remote.is_some_and(|n| !told.iter().any(|x| x.n == n))).map(|t| t.id).collect();
            for id in gone {
                self.stop(id, 0.15);
            }
            for x in told {
                let have = self.tracks.iter().find(|t| t.animator == animator && t.remote == Some(x.n)).map(|t| t.id);
                let Some(id) = have.or_else(|| self.play(scene, project, animator, &x.a, x.f.min(1.0))) else { continue };
                let Some(t) = self.get(id) else { continue };
                if have.is_none() {
                    (t.time, t.weight) = (x.t, if x.f < 0.01 { x.w } else { 0.0 });
                }
                (t.remote, t.speed, t.wanted, t.looped, t.priority) = (Some(x.n), x.s, x.w, x.l, x.p);
            }
        }
    }

    /// Time goes by: tracks go on, loop, fade and end, and say what went by.
    fn advance(&mut self, dt: f32) -> Vec<EntityId> {
        let mut ended = Vec::new();
        let happened = &mut self.happened;
        self.tracks.retain_mut(|t| {
            let step = t.fade * dt;
            t.weight += (t.wanted - t.weight).clamp(-step, step);
            let (from, length) = (t.time, t.length);
            t.time += t.speed * dt;
            let mut pass = |from: f32, to: f32| {
                for m in t.clip.marks.iter().filter(|m| !t.stopping && m.time > from && m.time <= to) {
                    if m.name != "Keyframe" {
                        happened.push((t.id, "KeyframeReached", m.name.clone(), String::new()));
                    }
                    happened.extend(m.markers.iter().map(|(name, value)| (t.id, "Marker", name.clone(), value.clone())));
                }
            };
            pass(if from == 0.0 { -1.0 } else { from }, t.time);
            if t.looped && length > 0.0 && !(0.0..length).contains(&t.time) {
                t.time = t.time.rem_euclid(length);
                pass(-1.0, if t.speed > 0.0 { t.time } else { -1.0 });
                happened.push((t.id, "DidLoop", String::new(), String::new()));
            } else if !t.looped && !t.stopping && (t.time >= length && t.speed > 0.0 || t.time <= 0.0 && t.speed < 0.0) {
                t.time = t.time.clamp(0.0, length);
                (t.stopping, t.wanted, t.fade) = (true, 0.0, t.weight / 0.1);
                happened.push((t.id, "Stopped", String::new(), String::new()));
                ended.push(t.animator);
            }
            let on = !(t.stopping && t.weight <= 0.0);
            if !on {
                happened.push((t.id, "Ended", String::new(), String::new()));
                self.touched.push(t.model);
            }
            on
        });
        ended
    }
}

/// A frame of every animation. `show`: this machine shows the models (a server only keeps time).
pub fn step(world: &mut World, dt: f32, show: bool) {
    let a = &mut world.animations;
    a.hear(&world.scene, &world.project);
    let ended = a.advance(dt);
    if !show {
        for animator in ended {
            a.tell(&mut world.scene, animator);
        }
        a.touched.clear();
        return;
    }
    //(others' figures come as their own machines posed them)
    let mine = world.players.iter().find(|p| p.mine).map(|p| p.model);
    let others: Vec<EntityId> = world.players.iter().filter(|p| !p.mine).map(|p| p.model).collect();
    let reaching = a.reaching.follow(&world.scene, |e| class(e) == "IKControl").iter().filter_map(|&id| {
        let holder = world.scene.get(id).filter(|e| crate::constraints::boolean(e, "Enabled") != Some(false))?.parent?;
        Some((id, world.scene.get(holder)?.parent?))
    }).collect::<Vec<_>>();
    let mut models: Vec<EntityId> = a.tracks.iter().map(|t| t.model).chain(std::mem::take(&mut a.touched)).chain(mine).chain(reaching.iter().map(|r| r.1)).filter(|m| !others.contains(m)).collect();
    models.sort();
    models.dedup();
    let mut rigs = std::mem::take(&mut a.rigs);
    rigs.retain(|m, _| models.contains(m));
    for model in models {
        let family = world.family(model);
        let stale = rigs.get(&model).is_none_or(|r| r.age >= 30 || r.family != family.len() || r.joints.iter().any(|j| world.scene.get(j.part).is_none()));
        if stale {
            rigs.insert(model, rig_of(&world.scene, &family));
        }
        let Some(rig) = rigs.get_mut(&model) else { continue };
        rig.age += 1;
        let mut tracks: Vec<&Track> = world.animations.tracks.iter().filter(|t| t.model == model).collect();
        tracks.sort_by_key(|t| t.priority);
        if pose(&mut world.scene, model, rig, &tracks, mine == Some(model)) {
            world.animations.touched.push(model);
        }
        let mut controls: Vec<EntityId> = reaching.iter().filter(|r| r.1 == model).map(|r| r.0).collect();
        controls.sort_by_key(|c| world.scene.get(*c).and_then(|e| num(e, "Priority")).unwrap_or(0.0) as i32);
        for control in controls {
            reach(&mut world.scene, model, rig, control, mine == Some(model));
        }
    }
    world.animations.rigs = rigs;
}

/// Puts a model's parts where its tracks have them. True: a script has turned one of a figure's
/// joints, so it's to be done again every frame (its walk puts the limbs back).
fn pose(scene: &mut Scene, model: EntityId, rig: &Rig, tracks: &[&Track], figure: bool) -> bool {
    let mut again = false;
    //(a figure's model has its size)
    let size = scene.get(model).filter(|_| figure).map_or(Vec3::ONE, |e| e.transform.scale);
    let mut placed: HashMap<EntityId, At> = HashMap::new();
    //where the parts are before any move (a figure's limbs are as its walk has them)
    let mut before: HashMap<EntityId, At> = rig.joints.iter().flat_map(|j| [j.part, j.on]).map(|id| (id, At::of(scene.world_matrix(id)))).collect();
    //(a figure's walk leaves its torso be: it starts where its root part is)
    for j in rig.joints.iter().filter(|j| figure && matches!(j.name.as_str(), "Torso" | "LowerTorso" | "UpperTorso")) {
        if let Some(&on) = before.get(&j.on) {
            before.insert(j.part, on);
        }
    }
    let mix = |name: &str, mut now: At| {
        let mut i = 0;
        while i < tracks.len() {
            let level = tracks[i].priority;
            let (mut sum, mut mixed) = (0.0, At::STILL);
            while i < tracks.len() && tracks[i].priority == level {
                let t = tracks[i];
                i += 1;
                if let Some(p) = t.clip.pose(name, t.time).filter(|_| t.weight > 0.0) {
                    sum += t.weight;
                    mixed = mixed.toward(p, t.weight / sum);
                }
            }
            if sum > 0.0 {
                now = now.toward(mixed, sum.min(1.0));
            }
        }
        now
    };
    for j in &rig.joints {
        let (Some(&on_was), Some(&was)) = (before.get(&j.on), before.get(&j.part)) else { continue };
        let on = placed.get(&j.on).copied().unwrap_or(on_was);
        let Some(motor) = j.motor.and_then(|m| scene.get(m)) else {
            placed.insert(j.part, on.then(j.rest));
            continue;
        };
        let frame = |key: &str| crate::constraints::cframe(motor, key).map_or(At::STILL, At::of);
        let (c0, c1) = (frame("C0"), frame("C1"));
        let body = standard(&j.name, rig.r6).map(|b| At { at: b.at * size, ..b });
        let joint = body.unwrap_or(c0);
        let usual = joint.turn;
        let own = if figure {
            //(a script may have turned the joint itself: that's on top of the walk)
            At::turned(usual).back().then(on_was.back().then(was)).then(At::turned(usual)).turn
        } else {
            Quat::IDENTITY
        };
        let set = crate::constraints::cframe(motor, "Transform").map(At::of).filter(|t| *t != At::STILL);
        again |= figure && (set.is_some() || c0.turn.dot(usual).abs() < 1.0 - 1e-6 || c0.at.distance_squared(joint.at) > 1e-6);
        if figure && tracks.is_empty() && !again && body.is_some() && !j.name.ends_with("Torso") {
            placed.insert(j.part, was); //as the walk has it: just what it holds is to be moved
            continue;
        }
        let moved = set.unwrap_or_else(|| mix(&j.name, At::turned(own)));
        let limb = crate::character::limb(&j.name).filter(|_| figure && rig.r6);
        let held = if let Some((pivot, reach)) = limb && c0.at.distance_squared(joint.at) < 1e-6 {
            //(our figure's shoulders and neck aren't quite where Roblox's joints are)
            let turn = (c0.turn * moved.turn * c1.turn.inverse()).normalize();
            let reach = if j.name == "Head" { scene.get(j.part).map_or(reach, |e| e.transform.scale.y / 2.0) } else { reach };
            At { at: pivot * size + c0.turn * moved.at + turn * Vec3::new(0.0, reach * size.y, 0.0), turn }
        } else if j.reversed { c1.then(moved.back()).then(c0.back()) } else { c0.then(moved).then(c1.back()) };
        placed.insert(j.part, on.then(held));
    }
    for (id, name) in &rig.bones {
        let at = mix(name, At::STILL);
        if at == At::STILL {
            if scene.poses.remove(id).is_some() {
                scene.touch();
            }
        } else if scene.poses.insert(*id, at.matrix()) != Some(at.matrix()) {
            scene.touch();
        }
    }
    placed.retain(|id, at| before.get(id).is_none_or(|b| b.at.distance_squared(at.at) >= 1e-10 || b.turn.dot(at.turn).abs() <= 1.0 - 1e-7));
    put(scene, placed);
    //elbows and knees, which an R6 figure has no parts for, and whether they're animated (see `avatar`)
    if figure {
        let bend = |name: &str| mix(name, At::STILL).turn.to_euler(EulerRot::XYZ).0;
        let bends = ["LeftLowerArm", "RightLowerArm", "LeftLowerLeg", "RightLowerLeg"].map(bend);
        let weight = tracks.iter().filter(|t| t.clip.parts.contains_key("LeftLowerArm") || t.clip.parts.contains_key("LeftLowerLeg")).map(|t| t.weight).fold(0.0, f32::max);
        if let Some(r) = scene.get_mut(model).and_then(|e| e.roblox.as_mut()) {
            r.props.remove(BENDS);
            if weight > 0.0 {
                r.props.insert(BENDS.into(), serde_json::json!({ "t": "Bends", "v": bends, "w": weight }));
            }
        }
    }
    again
}

fn put(scene: &mut Scene, places: HashMap<EntityId, At>) {
    for (id, at) in places {
        let local = scene.parent_matrix(id).inverse() * at.matrix();
        if let Some(e) = scene.get_mut(id) {
            let scale = e.transform.scale;
            e.transform.set_from_matrix(local);
            e.transform.scale = scale;
        }
    }
}

/// An IKControl: bends a limb (the last two joints of its chain, but a hand's or a foot's own) so
/// that its end gets to the Target, or turns the end alone, as its Type says.
fn reach(scene: &mut Scene, model: EntityId, rig: &Rig, control: EntityId, figure: bool) {
    let Some(e) = scene.get(control) else { return };
    let place = |key: &str| {
        let id = reference(e, key)?;
        scene.get(id).map(|_| At::of(scene.world_matrix(id)))
    };
    let part_of = |key: &str| {
        let found = scene.get(reference(e, key)?)?;
        if crate::physics::is_part(found) { Some(found.id) } else { found.parent }
    };
    let (Some(end), Some(root), Some(target), Some(tip)) = (part_of("EndEffector"), part_of("ChainRoot"), place("Target"), place("EndEffector")) else { return };
    let target = target.then(crate::constraints::cframe(e, "Offset").map_or(At::STILL, At::of));
    let kind = e.roblox.as_ref().and_then(|r| r.props.get("Type")?["v"].as_str()).unwrap_or("Transform").to_string();
    let weight = num(e, "Weight").unwrap_or(1.0).clamp(0.0, 1.0);
    let pole = place("Pole").map(|p| p.at);
    let size = scene.get(model).filter(|_| figure).map_or(Vec3::ONE, |e| e.transform.scale);

    let before: HashMap<EntityId, At> = rig.joints.iter().flat_map(|j| [j.part, j.on]).map(|id| (id, At::of(scene.world_matrix(id)))).collect();
    let mut at = before.clone();
    let mut chain: Vec<&Joint> = Vec::new();
    let mut next = end;
    while let Some(j) = rig.joints.iter().find(|j| j.part == next) {
        chain.insert(0, j);
        next = j.on;
        if j.part == root {
            break;
        }
    }
    if chain.is_empty() {
        return;
    }
    //what a joint turns about
    let pivot = |at: &HashMap<EntityId, At>, j: &Joint| {
        let own = crate::character::limb(&j.name).filter(|_| figure && rig.r6).map(|(pivot, _)| pivot * size);
        let own = own.or_else(|| Some(crate::constraints::cframe(scene.get(j.motor?)?, if j.reversed { "C1" } else { "C0" })?.w_axis.truncate()));
        at[&j.on].then(At { at: own.unwrap_or(j.rest.at), turn: Quat::IDENTITY }).at
    };
    //turns a joint, with all that hangs from it
    let turn = |at: &mut HashMap<EntityId, At>, j: &Joint, by: Quat| {
        let about = pivot(at, j);
        let mut along = vec![j.part];
        for j in &rig.joints {
            if along.contains(&j.on) {
                along.push(j.part);
            }
        }
        for id in along {
            let was = at[&id];
            at.insert(id, At { at: about + by * (was.at - about), turn: (by * was.turn).normalize() });
        }
    };
    let held = before[&end].back().then(tip);
    let last = chain[chain.len() - 1];
    if matches!(kind.as_str(), "Transform" | "Position") {
        let limb = if chain.len() >= 3 { &chain[..chain.len() - 1] } else { &chain[..] };
        let limb = &limb[limb.len().saturating_sub(2)..];
        //(a hand that's to be turned as well: the wrist goes where that leaves it)
        let wrist = kind == "Transform" && chain.len() >= 3;
        let ending = |at: &HashMap<EntityId, At>| if wrist { pivot(at, last) } else { at[&end].then(held).at };
        let goal = if wrist { target.at - target.turn * tip.turn.inverse() * (tip.at - ending(&at)) } else { target.at };
        let (a, e) = (pivot(&at, limb[0]), ending(&at));
        if let [upper, lower] = limb {
            let b = pivot(&at, lower);
            let (long, short) = (a.distance(b), b.distance(e));
            let far = (goal - a).length().clamp((long - short).abs() + 1e-3, (long + short - 1e-3).max(1e-2));
            let way = (goal - a).normalize_or(Vec3::NEG_Y);
            //the elbow goes toward the pole, or the way it's bent now, or as elbows and knees do
            let ahead = at[&upper.on].turn * if upper.name.contains("Leg") { Vec3::NEG_Z } else { Vec3::Z };
            let bent = (b - a).reject_from((e - a).normalize_or(Vec3::NEG_Y));
            let out = pole.map_or(if bent.length() > 0.05 * long { bent } else { ahead }, |p| p - a);
            let out = out.reject_from_normalized(way).normalize_or(way.any_orthonormal_vector());
            let along = (long * long - short * short + far * far) / (2.0 * far);
            let elbow = a + way * along + out * (long * long - along * along).max(0.0).sqrt();
            turn(&mut at, upper, Quat::from_rotation_arc((b - a).normalize_or(way), (elbow - a).normalize_or(way)));
            let b = pivot(&at, lower);
            let e = ending(&at);
            turn(&mut at, lower, Quat::from_rotation_arc((e - b).normalize_or(way), (a + way * far - b).normalize_or(way)));
        } else {
            let way = (goal - a).normalize_or(Vec3::NEG_Y);
            turn(&mut at, limb[0], Quat::from_rotation_arc((e - a).normalize_or(way), way));
        }
    }
    let tip = at[&end].then(held);
    match kind.as_str() {
        "Transform" | "Rotation" if chain.len() != 1 || kind == "Rotation" => turn(&mut at, last, target.turn * tip.turn.inverse()),
        "LookAt" => {
            let way = (target.at - tip.at).normalize_or(tip.turn * Vec3::NEG_Z);
            turn(&mut at, last, Quat::from_rotation_arc(tip.turn * Vec3::NEG_Z, way));
        }
        _ => {}
    }
    at.retain(|id, to| *to != before[id]);
    put(scene, at.into_iter().map(|(id, to)| (id, before[&id].toward(to, weight))).collect());
}

/// How bent a figure's elbows and knees are (radians: left and right), and how much that counts.
pub const BENDS: &str = "Bends";

/// What holds a model's parts together, from its root outward.
fn rig_of(scene: &Scene, family: &[EntityId]) -> Rig {
    let (mut parts, mut joints) = (Vec::new(), Vec::new());
    for e in family.iter().filter_map(|id| scene.get(*id)) {
        if crate::physics::is_part(e) {
            parts.push(e.id);
        } else if crate::physics::JOINTS.contains(&class(e)) && let (Some(a), Some(b)) = (reference(e, "Part0"), reference(e, "Part1")) {
            joints.push((e, a, b));
        }
    }
    let name = |id: EntityId| scene.get(id).map(|e| e.name.clone()).unwrap_or_default();
    let first = |fits: &dyn Fn(EntityId) -> bool| parts.iter().copied().find(|id| fits(*id));
    let root = first(&|id| name(id) == "HumanoidRootPart")
        .or_else(|| first(&|id| scene.get(id).and_then(|e| e.roblox.as_ref()).is_some_and(|r| r.anchored) && joints.iter().any(|(_, a, b)| *a == id || *b == id)))
        .or_else(|| joints.iter().map(|(_, a, _)| *a).find(|a| !joints.iter().any(|(_, _, b)| b == a)));
    let mut rig = Rig { joints: Vec::new(), bones: Vec::new(), age: 0, family: family.len(), r6: parts.iter().any(|id| name(*id) == "Torso") };
    rig.bones = family.iter().filter_map(|id| scene.get(*id)).filter(|e| class(e) == "Bone").map(|e| (e.id, e.name.clone())).collect();
    let Some(root) = root else { return rig };
    let mut reached = vec![root];
    let mut i = 0;
    while i < reached.len() {
        let on = reached[i];
        i += 1;
        for (e, a, b) in &joints {
            let (part, reversed) = if *a == on { (*b, false) } else if *b == on { (*a, true) } else { continue };
            if reached.contains(&part) || !parts.contains(&part) {
                continue;
            }
            reached.push(part);
            let moves = class(e) != "WeldConstraint" && class(e) != "RigidConstraint";
            let rest = At::of(scene.world_matrix(on)).back().then(At::of(scene.world_matrix(part)));
            rig.joints.push(Joint { part, on, name: name(part), motor: moves.then_some(e.id), reversed, rest });
        }
        //the rest of a held tool goes where its handle does
        if name(on) == "Handle" && let Some(tool) = scene.get(on).and_then(|e| e.parent).filter(|t| scene.get(*t).is_some_and(|e| class(e) == "Tool")) {
            for &part in parts.iter().filter(|p| scene.is_descendant(**p, tool)) {
                let welded = joints.iter().any(|(_, a, b)| *a == part || *b == part);
                if !reached.contains(&part) && !welded {
                    reached.push(part);
                    let rest = At::of(scene.world_matrix(on)).back().then(At::of(scene.world_matrix(part)));
                    rig.joints.push(Joint { part, on, name: name(part), motor: None, reversed: false, rest });
                }
            }
        }
    }
    rig
}

/// A part's place by its joint to what holds it: scripts changed the joint (C0, C1).
pub fn rejoined(scene: &mut Scene, joint: EntityId) {
    let Some(e) = scene.get(joint) else { return };
    let (Some(a), Some(b)) = (reference(e, "Part0"), reference(e, "Part1")) else { return };
    let frame = |key: &str| crate::constraints::cframe(e, key).map_or(At::STILL, At::of);
    let to = At::of(scene.world_matrix(a)).then(frame("C0")).then(frame("Transform")).then(frame("C1").back());
    let by = to.matrix() * At::of(scene.world_matrix(b)).matrix().inverse();
    //what hangs from the part comes along
    let (mut reached, mut i) = (vec![a, b], 1);
    while i < reached.len() {
        let on = reached[i];
        i += 1;
        for j in crate::physics::joints_of(scene, on) {
            let Some(e) = scene.get(j) else { continue };
            for part in [reference(e, "Part0"), reference(e, "Part1")].into_iter().flatten() {
                if !reached.contains(&part) {
                    reached.push(part);
                }
            }
        }
    }
    let targets: Vec<(EntityId, Mat4)> = reached[1..].iter().map(|id| (*id, by * rigid(scene.world_matrix(*id)))).collect();
    for (id, to) in targets {
        let local = scene.parent_matrix(id).inverse() * to;
        if let Some(e) = scene.get_mut(id) {
            let scale = e.transform.scale;
            e.transform.set_from_matrix(local);
            e.transform.scale = scale;
        }
    }
}

/// Where a Bone is in the world, with what animations and scripts did to it and those it's on.
pub fn bone(scene: &Scene, e: &Entity, worked: &mut HashMap<EntityId, Mat4>) -> Mat4 {
    if let Some(at) = worked.get(&e.id) {
        return *at;
    }
    let on = match e.parent.and_then(|p| scene.get(p)) {
        Some(p) if class(p) == "Bone" => bone(scene, p, worked),
        _ => scene.parent_matrix(e.id),
    };
    let at = on * e.transform.matrix() * bone_transform(scene, e);
    worked.insert(e.id, at);
    at
}

/// A Bone's Transform: what a script set, or else as it's animated.
pub fn bone_transform(scene: &Scene, bone: &Entity) -> Mat4 {
    crate::constraints::cframe(bone, "Transform").or_else(|| scene.poses.get(&bone.id).copied()).unwrap_or(Mat4::IDENTITY)
}

/// The animation a content names: the project's, the place's, or one of our own.
fn find(scene: &Scene, project: &Path, content: &str) -> Option<Clip> {
    if let Some(id) = content.strip_prefix(IN_PLACE).and_then(|id| id.parse().ok()) {
        return Clip::of_sequence(scene, id);
    }
    let id = crate::looks::asset_id(content)?;
    if let Ok(text) = std::fs::read_to_string(project.join(format!("Roblox/Animations/{id}.json"))) {
        return serde_json::from_str(&text).ok();
    }
    usual(id)
}

/// A KeyframeSequence of the place's, by its id (KeyframeSequenceProvider makes these).
pub const IN_PLACE: &str = "mobius-sequence:";

/// Our own takes on the animations every Roblox character has, by the asset ids scripts know.
fn usual(id: u64) -> Option<Clip> {
    let kind = match id {
        180435571 | 180435792 | 507766388 | 507766666 | 507766951 => "idle",
        180426354 | 507777826 | 913402848 => "walk",
        507767714 | 913376220 => "run",
        125750702 | 507765000 => "jump",
        180436148 | 507767968 => "fall",
        180436334 | 507765644 => "climb",
        178130996 | 2506281703 => "sit",
        182393478 | 507768375 => "toolnone",
        129967390 | 522635514 => "toolslash",
        129967478 | 522638767 => "toollunge",
        128777973 | 507770239 => "wave",
        128853357 | 507770453 => "point",
        182435998 | 182491037 | 182491065 | 507771019 | 507771955 | 507772104 => "dance",
        182436842 | 182491248 | 182491277 | 507776043 | 507776720 | 507776879 => "dance2",
        182436935 | 182491368 | 182491423 | 507777268 | 507777451 | 507777623 => "dance3",
        129423131 | 507770818 => "laugh",
        129423030 | 507770677 => "cheer",
        507784897 => "swim",
        507785072 => "swimidle",
        _ => return None,
    };
    emote(kind)
}

/// One of our own animations, by name. Angles are in degrees: forward, round, and out to the side.
pub fn emote(kind: &str) -> Option<Clip> {
    let (length, looped, level) = match kind {
        "idle" | "swimidle" => (3.0, true, 0),
        "walk" => (0.8, true, 1),
        "run" | "climb" | "swim" => (0.6, true, 1),
        "jump" | "fall" => (0.3, kind == "fall", 1),
        "sit" | "toolnone" => (1.0, true, 1),
        "toolslash" | "toollunge" => (0.45, false, 2),
        "wave" | "point" | "laugh" | "cheer" => (2.0, false, 2),
        "dance" | "dance2" | "dance3" => (2.0, true, 2),
        _ => return None,
    };
    let mut clip = Clip { length, looped, priority: level, ..Default::default() };
    const STEPS: usize = 16;
    for i in 0..=STEPS {
        let t = i as f32 / STEPS as f32;
        let wave = |times: f32| (t * times * std::f32::consts::TAU).sin();
        //up to 1 and back, fast at first
        let strike = if t < 0.25 { t / 0.25 } else { 1.0 - (t - 0.25) / 0.75 };
        let shown = (t * 6.0).min((1.0 - t) * 6.0).min(1.0);
        let mut turn = |part: &str, [x, y, z]: [f32; 3]| {
            let pose = At::turned(Quat::from_euler(EulerRot::YXZ, y.to_radians(), x.to_radians(), z.to_radians()));
            clip.parts.entry(part.into()).or_default().push(Key { time: t * length, pose, style: String::new(), way: String::new() });
        };
        let (right, left) = (["RightUpperArm", "RightLowerArm"], ["LeftUpperArm", "LeftLowerArm"]);
        let legs = ["RightUpperLeg", "RightLowerLeg", "LeftUpperLeg", "LeftLowerLeg"];
        match kind {
            "idle" | "swimidle" => {
                turn(right[0], [2.0 * wave(1.0), 0.0, 3.0]);
                turn(left[0], [-2.0 * wave(1.0), 0.0, -3.0]);
                turn("Head", [wave(1.0), 3.0 * wave(1.0), 0.0]);
            }
            "walk" | "run" | "swim" | "climb" => {
                let (reach, up) = match kind { "walk" => (32.0, 0.0), "run" => (48.0, 0.0), "climb" => (35.0, 140.0), _ => (50.0, 60.0) };
                let bent = if kind == "walk" { 20.0 } else { 70.0 };
                turn(right[0], [up + reach * wave(1.0), 0.0, 0.0]);
                turn(left[0], [up - reach * wave(1.0), 0.0, 0.0]);
                turn(right[1], [bent, 0.0, 0.0]);
                turn(left[1], [bent, 0.0, 0.0]);
                turn(legs[0], [-reach * wave(1.0), 0.0, 0.0]);
                turn(legs[2], [reach * wave(1.0), 0.0, 0.0]);
                let lift = (t * std::f32::consts::TAU).cos();
                turn(legs[1], [-60.0 * (-lift).max(0.0), 0.0, 0.0]);
                turn(legs[3], [-60.0 * lift.max(0.0), 0.0, 0.0]);
            }
            "jump" | "fall" => {
                turn(right[0], [if kind == "jump" { 150.0 } else { 100.0 }, 0.0, 12.0]);
                turn(left[0], [if kind == "jump" { 150.0 } else { 100.0 }, 0.0, -12.0]);
                turn(legs[0], [25.0, 0.0, 0.0]);
                turn(legs[1], [-40.0, 0.0, 0.0]);
                turn(legs[2], [-10.0, 0.0, 0.0]);
            }
            "sit" => {
                for leg in [legs[0], legs[2]] {
                    turn(leg, [90.0, 0.0, 0.0]);
                }
                for shin in [legs[1], legs[3]] {
                    turn(shin, [-85.0, 0.0, 0.0]);
                }
            }
            "toolnone" => turn(right[0], [90.0, 0.0, 0.0]),
            "toolslash" => {
                turn(right[0], [90.0 + 70.0 * (1.0 - strike) * shown - 60.0 * strike, -25.0 * strike, 0.0]);
                turn("UpperTorso", [0.0, 18.0 * strike, 0.0]);
            }
            "toollunge" => {
                turn(right[0], [90.0, 0.0, 0.0]);
                turn("UpperTorso", [-8.0 * strike, 25.0 * strike, 0.0]);
                turn(legs[2], [35.0 * strike, 0.0, 0.0]);
                turn(legs[0], [-25.0 * strike, 0.0, 0.0]);
            }
            "wave" => {
                turn(right[0], [0.0, 0.0, 150.0 * shown]);
                turn(right[1], [0.0, 0.0, 25.0 * wave(4.0) * shown]);
            }
            "point" => turn(right[0], [90.0 * shown, 0.0, 0.0]),
            "laugh" => {
                turn("UpperTorso", [(-8.0 + 5.0 * wave(6.0)) * shown, 0.0, 0.0]);
                turn("Head", [12.0 * shown, 0.0, 0.0]);
                for (arm, side) in [(right, 1.0), (left, -1.0)] {
                    turn(arm[0], [30.0 * shown, 0.0, 12.0 * side * shown]);
                    turn(arm[1], [85.0 * shown, 0.0, 0.0]);
                }
            }
            "cheer" => {
                turn(right[0], [(165.0 + 12.0 * wave(4.0)) * shown, 0.0, 15.0 * shown]);
                turn(left[0], [(165.0 - 12.0 * wave(4.0)) * shown, 0.0, -15.0 * shown]);
            }
            "dance" => {
                turn("LowerTorso", [0.0, 12.0 * wave(2.0), 4.0 * wave(2.0)]);
                turn(right[0], [60.0 + 50.0 * wave(2.0), 0.0, 10.0]);
                turn(left[0], [60.0 - 50.0 * wave(2.0), 0.0, -10.0]);
                turn(right[1], [70.0, 0.0, 0.0]);
                turn(left[1], [70.0, 0.0, 0.0]);
                turn(legs[0], [14.0 * wave(2.0), 0.0, 4.0]);
                turn(legs[2], [-14.0 * wave(2.0), 0.0, -4.0]);
            }
            "dance2" => {
                turn("LowerTorso", [0.0, 25.0 * wave(1.0), 0.0]);
                turn(right[0], [0.0, 0.0, 95.0 + 35.0 * wave(2.0)]);
                turn(left[0], [0.0, 0.0, -95.0 + 35.0 * wave(2.0)]);
                turn(legs[0], [20.0 * wave(2.0).max(0.0), 0.0, 6.0]);
                turn(legs[1], [-40.0 * wave(2.0).max(0.0), 0.0, 0.0]);
                turn(legs[2], [20.0 * (-wave(2.0)).max(0.0), 0.0, -6.0]);
                turn(legs[3], [-40.0 * (-wave(2.0)).max(0.0), 0.0, 0.0]);
            }
            _ => {
                turn("Head", [8.0 * wave(4.0), 0.0, 0.0]);
                turn(right[0], [100.0 + 60.0 * wave(4.0), 0.0, 8.0]);
                turn(left[0], [100.0 + 60.0 * wave(4.0), 0.0, -8.0]);
                turn(right[1], [50.0, 0.0, 0.0]);
                turn(left[1], [50.0, 0.0, 0.0]);
                turn(legs[0], [18.0 + 18.0 * wave(4.0), 0.0, 0.0]);
                turn(legs[1], [-36.0 - 36.0 * wave(4.0), 0.0, 0.0]);
                turn(legs[2], [18.0 + 18.0 * wave(4.0), 0.0, 0.0]);
                turn(legs[3], [-36.0 - 36.0 * wave(4.0), 0.0, 0.0]);
            }
        }
    }
    Some(clip)
}
