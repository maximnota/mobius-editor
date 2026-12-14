//! Draws a player's figure: a little stickman with a big head. The figure itself is a Roblox
//! character, R6 or R15 (see `skeleton`), whose blocks scripts and physics know; those are
//! hidden, and these pieces (`assets/character`) move with them, in the blocks' colours.
use std::collections::{HashMap, HashSet};

use glam::{EulerRot, Mat4, Quat, Vec3};
use mobius_game_engine::{Engine, Material, MeshId, MeshSource, ObjectId, Vertex};

use crate::character::FIGURE;
use crate::constraints::{class, num};
use crate::scripting::kin::{Kin, Kind};
use crate::physics::rigid;
use crate::scene::{Entity, EntityId, Scene};
use crate::skeleton;

/// What clothes are made for: an R6 character's blocks (an R15 one's limbs wear the same).
pub(crate) const PARTS: [&str; 6] = ["Torso", "Head", "Left Arm", "Right Arm", "Left Leg", "Right Leg"];
//where the right side bends (as in assets/character/make.py)
const WAIST: Vec3 = Vec3::new(0.0, 2.0, 0.0);
const NECK: Vec3 = Vec3::new(0.0, 3.2, 0.0);
const SHOULDER: Vec3 = Vec3::new(0.26, 2.78, 0.0);
const ELBOW: Vec3 = Vec3::new(0.70, 2.28, 0.0);
const HAND: Vec3 = Vec3::new(1.1, 1.74, 0.0);
const HIP: Vec3 = Vec3::new(0.20, 1.64, 0.0);
const KNEE: Vec3 = Vec3::new(0.25, 0.86, 0.0);
const ANKLE: Vec3 = Vec3::new(0.28, 0.22, 0.0);
//and where the blocks turn, and hold things
const BLOCK_NECK: Vec3 = Vec3::new(0.0, 4.05, 0.0);
const BLOCK_HIP: Vec3 = Vec3::new(0.5, 2.0, 0.0);
const BLOCK_HAND: Vec3 = Vec3::new(1.5, 2.0, 0.0);
const BONES: usize = 12;
/// The part each bone goes with, in an R6 and an R15 character.
const SIX: [&str; BONES] = [
    "Torso", "Head", "Left Arm", "Left Arm", "Left Leg", "Left Leg", "Left Leg", "Right Arm", "Right Arm", "Right Leg", "Right Leg", "Right Leg",
];
const FIFTEEN: [&str; BONES] = [
    "UpperTorso", "Head", "LeftUpperArm", "LeftLowerArm", "LeftUpperLeg", "LeftLowerLeg", "LeftFoot",
    "RightUpperArm", "RightLowerArm", "RightUpperLeg", "RightLowerLeg", "RightFoot",
];

/// The part the legs hang from.
fn hips(r6: bool) -> &'static str {
    if r6 { "Torso" } else { "LowerTorso" }
}

/// Everything of one colour that moves with one bone.
struct Piece {
    mesh: MeshId,
    bone: usize,
    /// Which of `FACE` it is: in colours of its own, not the block's.
    face: Option<usize>,
}

/// Where the left eye, the right eye, the mouth, and the hole it is when it's open (an eye's
/// shape, hidden in the head until then) are, to move about.
const FACE: [Vec3; 4] = [Vec3::new(-0.36, 4.12, -0.94), Vec3::new(0.36, 4.12, -0.94), Vec3::new(0.0, 3.885, -0.96), Vec3::new(-0.36, 4.12, -0.94)];

/// How an eye or the mouth is moved by a head's FaceControls, if it has them.
fn expression(face: usize, controls: Option<&Entity>) -> Mat4 {
    let much = |names: [&str; 2]| names.iter().map(|n| controls.and_then(|c| num(c, n)).unwrap_or(0.0).clamp(0.0, 1.0)).sum::<f32>() / 2.0;
    let [open, round] = ["JawDrop", "Pucker"].map(|n| much([n; 2]));
    if face == 3 {
        let to = if open > 0.02 { Vec3::new(0.0, 3.87 - 0.11 * open, -0.945) } else { Vec3::Y * 4.1 };
        let size = Vec3::new(1.1 - 0.4 * round, 0.15 + 0.6 * open, 1.0);
        return Mat4::from_translation(to) * Mat4::from_rotation_y(-0.36) * Mat4::from_scale(size) * Mat4::from_translation(-FACE[3]);
    }
    let side = ["Left", "Right"].get(face);
    let (scale, turn) = match side {
        Some(side) => {
            let [closed, wide] = ["EyeClosed", "EyeUpperLidRaiser"].map(|n| much([&format!("{side}{n}"); 2]));
            (Vec3::new(1.0 + 0.15 * closed, (1.0 - 0.88 * closed) * (1.0 + 0.2 * wide), 1.0), 0.0)
        }
        None => {
            let [smile, frown] = ["Puller", "Down"].map(|n| much([&format!("LeftLipCorner{n}"), &format!("RightLipCorner{n}")]));
            let turn = if frown > smile && frown > 0.3 { std::f32::consts::PI } else { 0.0 };
            (Vec3::new((1.0 + 0.5 * smile) * (1.0 - 0.5 * round) * (1.0 - 0.4 * open), (1.0 + 0.4 * smile) * (1.0 - 0.8 * open), 1.0), turn)
        }
    };
    //(flattened, it comes out a little, or the round of the head would cover it)
    let out = Vec3::NEG_Z * 0.04 * (scale - 1.0).abs().max_element().min(1.0);
    //(the lips close to nothing at the top of the open mouth)
    let down = if face == 2 { Vec3::NEG_Y * 0.05 * much(["JawDrop"; 2]) } else { Vec3::ZERO };
    Mat4::from_translation(FACE[face] + out + down) * Mat4::from_rotation_z(turn) * Mat4::from_scale(scale) * Mat4::from_translation(-FACE[face])
}

/// The block a bone's pieces are part of.
fn part_of(bone: usize) -> usize {
    match bone { 0 => 0, 1 => 1, 2 | 3 => 2, 7 | 8 => 3, 4..=6 => 4, _ => 5 }
}

/// A piece's triangles, for dressing it: each corner's place in all that's drawn for its block
/// (from -0.5 to 0.5), which way it faces, and itself.
pub(crate) fn corners(piece: usize, part: usize) -> impl Iterator<Item = (Vec3, Vec3, Vertex)> {
    let mut pieces = read();
    let all = || pieces.iter().filter(|p| part_of(p.0[0]) == part).flat_map(|p| &p.1).map(|v| Vec3::from(v.position));
    let (least, most) = (all().fold(Vec3::MAX, Vec3::min), all().fold(Vec3::MIN, Vec3::max));
    let (_, vertices, indices) = pieces.swap_remove(piece);
    indices.into_iter().map(move |i| {
        let v = vertices[i as usize];
        ((Vec3::from(v.position) - least) / (most - least) - 0.5, Vec3::from(v.normal), v)
    })
}

fn load(engine: &mut Engine) -> Result<Vec<Piece>, String> {
    let mut pieces = Vec::new();
    for ([bone, painted], corners, indices) in read() {
        if painted == 0 {
            pieces.push(Piece { mesh: engine.add_mesh(MeshSource::Custom(corners, indices))?, bone, face: None });
            continue;
        }
        //the face comes apart, for its eyes and mouth to move
        for face in 0..FACE.len() {
            let is_in = |corner: &Vertex| match (corner.position[0], face) {
                (x, 0) => x < -0.2,
                (x, 1) => x > 0.2,
                (x, 2) => x.abs() < 0.2,
                (x, _) => x < -0.2 && corner.color[0] < 20, //(without its glint)
            };
            let own: Vec<u32> = indices.chunks_exact(3).filter(|t| is_in(&corners[t[0] as usize])).flatten().copied().collect();
            pieces.push(Piece { mesh: engine.add_mesh(MeshSource::Custom(corners.clone(), own))?, bone, face: Some(face) });
        }
    }
    Ok(pieces)
}

/// The pieces as make.py left them: their bone and whether they're painted, and their corners and triangles.
fn read() -> Vec<([usize; 2], Vec<Vertex>, Vec<u32>)> {
    let mut bytes = &include_bytes!("../assets/character/body.bin")[..];
    let mut take = |count: usize| {
        let (taken, rest) = bytes.split_at(count);
        bytes = rest;
        taken
    };
    let number = |b: &[u8]| u32::from_le_bytes(b.try_into().unwrap()) as usize;
    let pieces = number(take(4));
    (0..pieces).map(|_| {
        let [bone, painted, corners, triangles] = [(); 4].map(|_| number(take(4)));
        let corners = take(corners * 12).chunks_exact(12).map(|c| {
            let at = |i: usize| i16::from_le_bytes([c[i * 2], c[i * 2 + 1]]) as f32 / 5000.0;
            let way = |i: usize| c[6 + i] as i8 as f32 / 127.0;
            Vertex { color: [c[9], c[10], c[11], 255], ..Vertex::new([at(0), at(1), at(2)], [way(0), way(1), way(2)], [0.0; 2]) }
        }).collect();
        let indices = take(triangles * 6).chunks_exact(2).map(|i| u16::from_le_bytes([i[0], i[1]]) as u32).collect();
        ([bone, painted], corners, indices)
    }).collect()
}

struct Shown {
    /// One for each piece.
    objects: Vec<ObjectId>,
    /// How far forward each leg was (radians), and when: how fast they swing says how bent the
    /// knees are.
    legs: [f32; 2],
    time: f32,
    knees: [f32; 2],
    running: f32,
}

#[derive(Default)]
pub struct Avatars {
    figures: Kind,
    pieces: Vec<Piece>,
    shown: HashMap<EntityId, Shown>,
    /// Those of figures that have gone.
    free: Vec<Vec<ObjectId>>,
    /// The blocks that stand for figures, which aren't drawn themselves.
    hidden: HashSet<EntityId>,
}

/// How a limb has moved, if it's fastened at `to` rather than where its block is (`from`).
fn refasten(moved: Mat4, from: Vec3, to: Vec3) -> Mat4 {
    Mat4::from_translation(moved.transform_point3(from) - from + to) * Mat4::from_mat3(glam::Mat3::from_mat4(moved)) * Mat4::from_translation(-to)
}

/// Turned about a place.
fn about(at: Vec3, turn: Quat) -> Mat4 {
    Mat4::from_translation(at) * Mat4::from_quat(turn) * Mat4::from_translation(-at)
}

impl Avatars {
    /// Whether this is one of the blocks a figure is drawn in place of.
    pub fn hides(&self, id: EntityId) -> bool {
        self.hidden.contains(&id)
    }

    /// The pieces drawn for one of a figure's limbs (by its place in `PARTS`).
    pub fn pieces_on(&self, figure: EntityId, part: usize) -> impl Iterator<Item = (usize, ObjectId)> + '_ {
        self.of(figure).enumerate().filter(move |(i, _)| part_of(self.pieces[*i].bone) == part)
    }

    /// What draws this figure.
    pub fn of(&self, figure: EntityId) -> impl Iterator<Item = ObjectId> + '_ {
        self.shown.get(&figure).into_iter().flat_map(|s| s.objects.iter().copied())
    }

    pub fn objects(&self) -> impl Iterator<Item = ObjectId> + '_ {
        self.shown.values().flat_map(|s| s.objects.iter().copied())
    }

    /// Puts every figure's pieces where its blocks are now. The blocks that are hidden now and
    /// weren't, or the other way round.
    pub fn update(&mut self, engine: &mut Engine, scene: &Scene, kin: &Kin) -> Result<Vec<EntityId>, String> {
        let before = std::mem::take(&mut self.hidden);
        let is_figure = |e: &&Entity| e.roblox.as_ref().is_some_and(|r| r.class == "Model" && r.props.contains_key(FIGURE));
        let figures: Vec<&Entity> = self.figures.follow(scene, |e| is_figure(&e)).iter().filter_map(|id| scene.get(*id)).collect();
        let gone: Vec<EntityId> = self.shown.keys().filter(|id| !figures.iter().any(|f| f.id == **id)).copied().collect();
        gone.into_iter().for_each(|id| self.put_away(engine, id));
        for figure in figures {
            let parts: HashMap<&str, &Entity> = kin.children(Some(figure.id)).iter().filter_map(|id| scene.get(*id)).filter(|e| skeleton::has(&e.name)).map(|e| (e.name.as_str(), e)).collect();
            let r6 = parts.contains_key("Torso");
            let names = if r6 { SIX } else { FIFTEEN };
            //(one that's lost a limb, or is a script's own idea of a character, is drawn as it is)
            if names.iter().chain(&[hips(r6)]).all(|n| parts.contains_key(n)) {
                self.hidden.extend(parts.values().map(|p| p.id));
                let controls = kin.children(Some(parts["Head"].id)).iter().filter_map(|id| scene.get(*id)).find(|e| class(e) == "FaceControls");
                self.show(engine, scene, figure, names.map(|n| parts[n]), parts[hips(r6)], controls)?;
            }
        }
        Ok(before.symmetric_difference(&self.hidden).copied().collect())
    }

    /// Someone's pieces are free for someone else.
    fn put_away(&mut self, engine: &mut Engine, figure: EntityId) {
        let Some(shown) = self.shown.remove(&figure) else { return };
        for &id in &shown.objects {
            engine.object(id).visible = false;
        }
        self.free.push(shown.objects);
    }

    fn show(&mut self, engine: &mut Engine, scene: &Scene, figure: &Entity, parts: [&Entity; BONES], hips: &Entity, controls: Option<&Entity>) -> Result<(), String> {
        if self.pieces.is_empty() {
            self.pieces = load(engine)?;
        }
        let now = engine.time();
        if !self.shown.contains_key(&figure.id) {
            let objects = match self.free.pop() {
                Some(spare) => spare,
                None => {
                    let white = engine.white_texture();
                    self.pieces.iter().map(|p| engine.add_object(p.mesh, white, None)).collect::<Result<_, _>>()?
                }
            };
            self.shown.insert(figure.id, Shown { objects, legs: [0.0; 2], time: now, knees: [0.0; 2], running: 0.0 });
        }
        let Some(shown) = self.shown.get_mut(&figure.id) else { return Ok(()) };
        let visible = scene.active_in_hierarchy(figure.id);

        //where each block has been put (scripts may have put them anywhere)
        //(measured in its model, which has its size)
        let moved = |part: &Entity| {
            let mut rest = skeleton::rest(&part.name);
            if part.name == "Head" {
                rest.y = BLOCK_NECK.y + part.transform.scale.y / 2.0;
            }
            rigid(part.transform.matrix()) * Mat4::from_translation(-rest)
        };
        let [torso, head, left_arm, _, left_leg, _, _, right_arm, _, right_leg, ..] = parts.map(moved);
        let hips = moved(hips);
        //how far forward a limb points, in radians
        let forward = |limb: Mat4| {
            let down = torso.inverse().transform_vector3(limb.transform_vector3(Vec3::NEG_Y));
            (-down.z).atan2(-down.y)
        };
        let legs = [forward(left_leg), forward(right_leg)];
        let passed = (now - shown.time).clamp(0.0, 0.1);
        if passed > 0.0 {
            let ease = 1.0 - (-passed * 22.0).exp();
            let mut fastest = 0.0f32;
            for i in 0..2 {
                let swing = (legs[i] - shown.legs[i]) / passed;
                fastest = fastest.max(swing.abs());
                //a leg coming forward folds so its foot clears the ground; one held up (in the
                //air, or on a seat) lets its shin hang
                let hang = legs[i].max(0.0) * (0.6 + 0.4 * ((legs[i] - 0.75) / 0.8).clamp(0.0, 1.0));
                let bend = ((swing / 5.5).clamp(0.0, 1.0) * 1.1).max(hang);
                shown.knees[i] += (bend - shown.knees[i]) * ease;
            }
            shown.running += ((fastest / 4.0).min(1.0) - shown.running) * (1.0 - (-passed * 6.0).exp());
        }
        (shown.legs, shown.time) = (legs, now);

        //the bones, as make.py numbers them; the body turns against the hips as the arms swing
        //(an animation says how far elbows and knees bend, if it knows: in all, its weight)
        let told = figure.roblox.as_ref().and_then(|r| r.props.get(crate::animation::BENDS));
        let sure = told.and_then(|t| t["w"].as_f64()).map_or(0.0, |w| w.min(1.0) as f32);
        //how a bone's turned against the one before it: as the animation says, or else our guess
        let bend = |bone: usize, i: usize, guess: f32| {
            if parts[bone].id == parts[bone - 1].id {
                let number = told.and_then(|t| t["v"][i].as_f64()).map_or(guess, |v| v as f32);
                return Quat::from_rotation_x(guess + (number - guess) * sure);
            }
            //(an R15 figure has parts for these, which scripts may have turned too)
            let turn = |part: &Entity| rigid(part.transform.matrix()).to_scale_rotation_translation().1;
            let own = turn(parts[bone - 1]).inverse() * turn(parts[bone]);
            let angle = own.angle_between(Quat::IDENTITY);
            Quat::from_rotation_x(guess).slerp(own, sure.max((angle / 0.2 - 0.1).clamp(0.0, 1.0)))
        };
        let mut bones = [torso; BONES];
        let twist = (forward(left_arm) - forward(right_arm)) * 0.1;
        bones[0] = torso * about(WAIST, Quat::from_rotation_y(-twist));
        let bigger = parts[1].transform.scale / skeleton::HEAD;
        bones[1] = torso * refasten(torso.inverse() * head, BLOCK_NECK, NECK) * Mat4::from_translation(NECK) * Mat4::from_scale(bigger) * Mat4::from_translation(-NECK);
        for (side, arm, leg, first) in [(0, left_arm, left_leg, 2), (1, right_arm, right_leg, 7)] {
            let mirror = Vec3::new(side as f32 * 2.0 - 1.0, 1.0, 1.0);
            //(an arm held out, as with a tool, is straight)
            let raised = ((forward(arm).abs() - 1.0) / 0.5).clamp(0.0, 1.0);
            let elbow = bend(first + 1, side, (0.15 + 0.9 * shown.running) * (1.0 - raised));
            let knee = bend(first + 3, 2 + side, -shown.knees[side]);
            //(held out, the hand goes where the block's is, for what it holds)
            let shoulder = SHOULDER * mirror;
            let swung = about(shoulder, Quat::from_mat4(&(torso.inverse() * arm)));
            let aim = |p: Vec3| (p - shoulder).normalize_or(Vec3::NEG_Y);
            let held = torso.inverse().transform_point3(arm.transform_point3(BLOCK_HAND * mirror));
            let reach = Quat::from_rotation_arc(aim(swung.transform_point3(HAND * mirror)), aim(held));
            let arm = torso * about(shoulder, Quat::IDENTITY.slerp(reach, raised)) * swung;
            let leg = hips * refasten(hips.inverse() * leg, BLOCK_HIP * mirror, HIP * mirror);
            bones[first] = arm;
            bones[first + 1] = arm * about(ELBOW * mirror, elbow);
            bones[first + 2] = leg;
            bones[first + 3] = leg * about(KNEE * mirror, knee);
            //the foot stays nearly level
            let level = ((-knee.to_euler(EulerRot::XYZ).0 - legs[side]) * 0.4).clamp(-0.35, 0.35);
            bones[first + 4] = bones[first + 3] * about(ANKLE * mirror, bend(first + 4, 4, level));
        }

        let place = scene.world_matrix(figure.id);
        for (piece, &id) in self.pieces.iter().zip(&shown.objects) {
            //in the colour of the block it's part of, and as see-through
            let block = parts[piece.bone].color;
            let (color, opacity) = (if piece.face.is_some() { Vec3::ONE } else { block.truncate() }, block.w);
            let object = engine.object(id);
            object.visible = visible && opacity > 0.0;
            object.material = Material::pbr(0.0, 0.45);
            //(the corners' tints go up to 2)
            object.color = (color * 2.0).extend(opacity);
            let moved = piece.face.map_or(Mat4::IDENTITY, |face| expression(face, controls));
            let (scale, rotation, position) = (place * bones[piece.bone] * moved).to_scale_rotation_translation();
            (object.transform.scale, object.transform.rotation, object.transform.position) = (scale, rotation, position);
        }
        Ok(())
    }
}

#[cfg(all(test, target_os = "macos", feature = "roblox"))]
mod tests {
    use super::*;
    use crate::character::{Character, Controls};
    use crate::scene::{RobloxData, Shape, Transform};
    use glam::Vec2;

    /// A picture of some faces, in AVATAR_OUT (no window).
    #[test]
    #[ignore]
    fn faces() {
        let out = std::path::PathBuf::from(std::env::var("AVATAR_OUT").expect("no AVATAR_OUT"));
        let mut scene = Scene::new_3d();
        scene.entities.retain(|e| !matches!(e.name.as_str(), "Ground" | "Cube"));
        let faces: [&[&str]; 6] = [
            &[], &["LeftEyeClosed", "RightEyeClosed"], &["LeftEyeClosed", "LeftLipCornerPuller", "RightLipCornerPuller"],
            &["JawDrop", "LeftEyeUpperLidRaiser", "RightEyeUpperLidRaiser"], &["LeftLipCornerDown", "RightLipCornerDown"], &["JawDrop", "Pucker"],
        ];
        for (i, names) in faces.into_iter().enumerate() {
            let (model, ..) = crate::character::add_figure(&mut scene, "Ana");
            scene.get_mut(model).unwrap().transform.position = Vec3::new(2.6 * (i % 3) as f32 - 2.6, -2.8 * (i / 3) as f32, 0.0);
            let controls = scene.entities.iter().find(|e| class(e) == "FaceControls" && scene.is_descendant(e.id, model)).unwrap().id;
            let props = &mut scene.get_mut(controls).unwrap().roblox.as_mut().unwrap().props;
            props.extend(names.iter().map(|n| (n.to_string(), serde_json::json!(1.0))));
        }
        let mut engine = Engine::offscreen(900, 700, glam::Vec4::new(0.6, 0.75, 0.9, 1.0)).unwrap();
        crate::sync::Sync::default().apply(&mut engine, &out, &scene);
        engine.camera.position = Vec3::new(0.0, 2.7, -8.0);
        engine.camera.front = Vec3::Z;
        engine.camera.fov = 45.0;
        engine.picture(&out.join("faces.png").to_string_lossy(), 12).unwrap();
    }

    /// Pictures of a player standing, running, jumping and seen close, in AVATAR_OUT (no window).
    /// AVATAR_RIG=R15: as an R15 character, which should look the same.
    #[test]
    #[ignore]
    fn poses() {
        let out = std::path::PathBuf::from(std::env::var("AVATAR_OUT").expect("no AVATAR_OUT"));
        let mut scene = Scene::new_3d();
        scene.entities.retain(|e| !matches!(e.name.as_str(), "Ground" | "Cube"));
        let workspace = scene.add(Entity { name: "Workspace".into(), roblox: Some(RobloxData { class: "Workspace".into(), ..Default::default() }), ..Default::default() });
        scene.add(Entity {
            name: "Ground".into(),
            parent: Some(workspace),
            shape: Shape::Primitive("cube".into()),
            transform: Transform { position: Vec3::new(0.0, -0.5, 0.0), scale: Vec3::new(400.0, 1.0, 400.0), ..Default::default() },
            color: Vec3::new(0.35, 0.5, 0.3).extend(1.0),
            roblox: Some(RobloxData { class: "Part".into(), can_collide: true, anchored: true, ..Default::default() }),
            ..Default::default()
        });
        if std::env::var("AVATAR_RIG").is_ok_and(|rig| rig == "R15") {
            let props = serde_json::from_value(serde_json::json!({ "GameSettingsAvatar": { "t": "Enum", "e": "GameAvatarType", "v": "R15" } })).unwrap();
            scene.add(Entity { roblox: Some(RobloxData { class: "StarterPlayer".into(), props, ..Default::default() }), ..Default::default() });
        }
        let mut engine = Engine::offscreen(900, 900, glam::Vec4::new(0.6, 0.75, 0.9, 1.0)).unwrap();
        let mut sync = crate::sync::Sync::default();
        let mut player = Character::spawn(&mut scene, None);
        let mut take = |scene: &mut Scene, player: &mut Character, name: &str, controls: Controls, frames: u32, from: Vec3| {
            for i in 0..frames {
                player.update(scene, Controls { jump: controls.jump && i == 0, ..controls }, 1.0 / 60.0, None);
                std::thread::sleep(std::time::Duration::from_millis(16));
                sync.apply(&mut engine, &out, scene);
                engine.picture(&out.join("part.png").to_string_lossy(), 1).unwrap();
            }
            let at = player.position + Vec3::Y * 0.2;
            engine.camera.position = at + from;
            engine.camera.front = -from.normalize();
            engine.camera.fov = 45.0;
            engine.picture(&out.join(format!("{name}.png")).to_string_lossy(), 12).unwrap();
        };
        let walk = Controls { walk: Vec2::Y, ..Default::default() };
        take(&mut scene, &mut player, "stand", Controls::default(), 60, Vec3::new(-3.0, 1.5, -7.5));
        take(&mut scene, &mut player, "run1", walk, 50, Vec3::new(-7.5, 1.0, -3.0));
        take(&mut scene, &mut player, "run2", walk, 10, Vec3::new(-7.5, 1.0, -3.0));
        take(&mut scene, &mut player, "behind", walk, 14, Vec3::new(1.0, 3.0, 9.0));
        take(&mut scene, &mut player, "jump", Controls { jump: true, ..walk }, 14, Vec3::new(-6.0, 1.0, -6.0));
        take(&mut scene, &mut player, "front", Controls::default(), 60, Vec3::new(0.0, 0.5, -8.5));
        //a crowd, to see the colours, some in Roblox shirts and trousers
        crate::sync::clothes::template(&out, 7, [[250, 210, 40, 255], [40, 60, 200, 255], [230, 60, 60, 255], [60, 180, 80, 255], [255; 4], [20, 20, 20, 255]]);
        for (i, name) in ["Ana", "Bo", "Cleo", "Dev", "Eli", "Fay", "Gus", "Hana", "Ivo", "Jo"].into_iter().enumerate() {
            let (model, ..) = crate::character::add_figure(&mut scene, name);
            for (class, key) in [("Shirt", "ShirtTemplate"), ("Pants", "PantsTemplate")].into_iter().skip(i % 5) {
                let props = serde_json::from_value(serde_json::json!({ key: "rbxassetid://7" })).unwrap();
                scene.add(Entity { parent: Some(model), roblox: Some(RobloxData { class: class.into(), props, ..Default::default() }), ..Default::default() });
            }
            let at = Vec3::new(player.position.x - 9.2 + 4.6 * (i % 5) as f32, 0.0, player.position.z + 18.0 + 5.0 * (i / 5) as f32);
            for e in scene.entities.iter_mut().filter(|e| e.parent == Some(model)) {
                e.transform.position += at;
            }
        }
        let at = Vec3::new(player.position.x, 3.0, player.position.z + 20.0);
        take(&mut scene, &mut player, "crowd", Controls::default(), 3, Vec3::new(0.0, 3.0, 0.1));
        engine.camera.position = at + Vec3::new(0.0, 4.5, -18.5);
        engine.camera.front = (at - engine.camera.position).normalize();
        engine.picture(&out.join("crowd.png").to_string_lossy(), 12).unwrap();
        let root = scene.children(Some(player.player_state().model)).map(|e| (e.name.clone(), e.id)).collect::<HashMap<_, _>>();
        //sat down, an arm held out with a stick in its hand
        let hand = if root.contains_key("Torso") { "Right Arm" } else { "RightHand" };
        for (name, id) in &root {
            let (leg, arm) = (name.contains("Leg") || name.contains("Foot"), name.starts_with("Right") && (name.contains("Arm") || name.contains("Hand")));
            if !leg && !arm {
                continue;
            }
            let pivot = if leg { Vec3::new(0.0, 2.0, 0.0) } else { Vec3::new(0.0, 3.9, 0.0) };
            let down = pivot.y - skeleton::rest(name).y;
            let transform = &mut scene.get_mut(*id).unwrap().transform;
            transform.position = Vec3::new(transform.position.x, pivot.y, -down) + if arm { crate::character::HELD } else { Vec3::ZERO };
            transform.rotation = Vec3::new(90.0, 0.0, 0.0);
        }
        let size = scene.get(root[hand]).unwrap().transform.scale;
        let stick = Entity { parent: Some(root[hand]), shape: Shape::Primitive("cube".into()), transform: Transform { position: Vec3::new(0.0, -0.5, 0.0), scale: Vec3::new(0.15, 0.2, 3.0) / size, ..Default::default() }, color: Vec3::X.extend(1.0), ..Default::default() };
        let stick = scene.add(stick);
        for _ in 0..40 {
            std::thread::sleep(std::time::Duration::from_millis(16));
            sync.apply(&mut engine, &out, &scene);
            engine.picture(&out.join("part.png").to_string_lossy(), 1).unwrap();
        }
        let from = Vec3::new(-6.0, 1.5, -5.0);
        (engine.camera.position, engine.camera.front) = (player.position + from, -from.normalize());
        engine.picture(&out.join("sit.png").to_string_lossy(), 12).unwrap();
        scene.remove(stick);
        println!("{:?}", sync.errors);
    }
}
