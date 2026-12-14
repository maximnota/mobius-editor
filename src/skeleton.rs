//! The parts of a Roblox character, and how they're joined: the older kind's six (R6) and the newer
//! kind's fifteen (R15). Both are the same size and stand in the same place, so a player's figure
//! looks and moves the same with either (see `character` and `avatar`); scripts find the one their
//! game asks for.
use glam::{EulerRot, Mat3, Mat4, Quat, Vec3};
use serde_json::{json, Value};

use crate::scene::{Entity, EntityId, RobloxData, Scene, Shape};

pub const ROOT: &str = "HumanoidRootPart";
/// On the model of a character that's drawn as the stickman (see `avatar`); its scale is its size.
pub const FIGURE: &str = "MobiusFigure";
/// What an R15 Humanoid keeps its size in.
const SIZES: [(&str, f32); 6] = [("BodyHeightScale", 1.0), ("BodyWidthScale", 1.0), ("BodyDepthScale", 1.0), ("HeadScale", 1.0), ("BodyTypeScale", 0.0), ("BodyProportionScale", 0.0)];

/// A part, its size, and the joint that holds it: the joint's name, the part it hangs from, where
/// the joint is in that one and in this one, and how it's turned (degrees).
pub struct Bone {
    pub name: &'static str,
    pub size: Vec3,
    pub joint: &'static str,
    pub on: &'static str,
    pub c0: Vec3,
    pub c1: Vec3,
    pub turn: [f32; 3],
}

#[allow(clippy::too_many_arguments)]
const fn bone(name: &'static str, size: [f32; 3], joint: &'static str, on: &'static str, c0: [f32; 3], c1: [f32; 3], turn: [f32; 3]) -> Bone {
    Bone { name, size: Vec3::from_array(size), joint, on, c0: Vec3::from_array(c0), c1: Vec3::from_array(c1), turn }
}

pub const HEAD: Vec3 = Vec3::new(1.25, 1.2, 1.2);
const UP: [f32; 3] = [-90.0, 0.0, 180.0];
const RIGHT: [f32; 3] = [0.0, 90.0, 0.0];
const LEFT: [f32; 3] = [0.0, -90.0, 0.0];
const LIMB: [f32; 3] = [1.0, 2.0, 1.0];

pub const SIX: [Bone; 6] = [
    bone("Torso", [2.0, 2.0, 1.0], "RootJoint", ROOT, [0.0; 3], [0.0; 3], UP),
    bone("Head", HEAD.to_array(), "Neck", "Torso", [0.0, 1.0, 0.0], [0.0, -0.5, 0.0], UP),
    bone("Right Arm", LIMB, "Right Shoulder", "Torso", [1.0, 0.5, 0.0], [-0.5, 0.5, 0.0], RIGHT),
    bone("Left Arm", LIMB, "Left Shoulder", "Torso", [-1.0, 0.5, 0.0], [0.5, 0.5, 0.0], LEFT),
    bone("Right Leg", LIMB, "Right Hip", "Torso", [1.0, -1.0, 0.0], [0.5, 1.0, 0.0], RIGHT),
    bone("Left Leg", LIMB, "Left Hip", "Torso", [-1.0, -1.0, 0.0], [-0.5, 1.0, 0.0], LEFT),
];

const STRAIGHT: [f32; 3] = [0.0; 3];
pub const FIFTEEN: [Bone; 15] = [
    bone("LowerTorso", [2.0, 0.4, 1.0], "Root", ROOT, [0.0, -1.0, 0.0], [0.0, -0.2, 0.0], STRAIGHT),
    bone("UpperTorso", [2.0, 1.6, 1.0], "Waist", "LowerTorso", [0.0, 0.2, 0.0], [0.0, -0.8, 0.0], STRAIGHT),
    bone("Head", HEAD.to_array(), "Neck", "UpperTorso", [0.0, 0.8, 0.0], [0.0, -0.65, 0.0], STRAIGHT),
    bone("RightUpperArm", [1.0, 1.169, 1.0], "RightShoulder", "UpperTorso", [1.0, 0.563, 0.0], [-0.5, 0.394, 0.0], STRAIGHT),
    bone("RightLowerArm", [1.0, 1.052, 1.0], "RightElbow", "RightUpperArm", [0.0, -0.334, 0.0], [0.0, 0.259, 0.0], STRAIGHT),
    bone("RightHand", [1.0, 0.3, 1.0], "RightWrist", "RightLowerArm", [0.0, -0.501, 0.0], [0.0, 0.125, 0.0], STRAIGHT),
    bone("LeftUpperArm", [1.0, 1.169, 1.0], "LeftShoulder", "UpperTorso", [-1.0, 0.563, 0.0], [0.5, 0.394, 0.0], STRAIGHT),
    bone("LeftLowerArm", [1.0, 1.052, 1.0], "LeftElbow", "LeftUpperArm", [0.0, -0.334, 0.0], [0.0, 0.259, 0.0], STRAIGHT),
    bone("LeftHand", [1.0, 0.3, 1.0], "LeftWrist", "LeftLowerArm", [0.0, -0.501, 0.0], [0.0, 0.125, 0.0], STRAIGHT),
    bone("RightUpperLeg", [1.0, 1.217, 1.0], "RightHip", "LowerTorso", [0.5, -0.2, 0.0], [0.0, 0.421, 0.0], STRAIGHT),
    bone("RightLowerLeg", [1.0, 1.193, 1.0], "RightKnee", "RightUpperLeg", [0.0, -0.401, 0.0], [0.0, 0.379, 0.0], STRAIGHT),
    bone("RightFoot", [1.0, 0.3, 1.0], "RightAnkle", "RightLowerLeg", [0.0, -0.547, 0.0], [0.0, 0.102, 0.0], STRAIGHT),
    bone("LeftUpperLeg", [1.0, 1.217, 1.0], "LeftHip", "LowerTorso", [-0.5, -0.2, 0.0], [0.0, 0.421, 0.0], STRAIGHT),
    bone("LeftLowerLeg", [1.0, 1.193, 1.0], "LeftKnee", "LeftUpperLeg", [0.0, -0.401, 0.0], [0.0, 0.379, 0.0], STRAIGHT),
    bone("LeftFoot", [1.0, 0.3, 1.0], "LeftAnkle", "LeftLowerLeg", [0.0, -0.547, 0.0], [0.0, 0.102, 0.0], STRAIGHT),
];

/// The places on an R15 character that scripts fasten things to, besides its joints.
const PLACES: [(&str, &str, [f32; 3]); 19] = [
    (ROOT, "RootAttachment", [0.0; 3]),
    ("LowerTorso", "WaistFrontAttachment", [0.0, -0.2, -0.5]),
    ("LowerTorso", "WaistCenterAttachment", [0.0, -0.2, 0.0]),
    ("LowerTorso", "WaistBackAttachment", [0.0, -0.2, 0.5]),
    ("UpperTorso", "NeckAttachment", [0.0, 0.8, 0.0]),
    ("UpperTorso", "BodyFrontAttachment", [0.0, -0.2, -0.5]),
    ("UpperTorso", "BodyBackAttachment", [0.0, -0.2, 0.5]),
    ("UpperTorso", "LeftCollarAttachment", [-1.0, 0.8, 0.0]),
    ("UpperTorso", "RightCollarAttachment", [1.0, 0.8, 0.0]),
    ("Head", "HairAttachment", [0.0, 0.6, 0.0]),
    ("Head", "HatAttachment", [0.0, 0.6, 0.0]),
    ("Head", "FaceFrontAttachment", [0.0, 0.0, -0.6]),
    ("Head", "FaceCenterAttachment", [0.0; 3]),
    ("LeftUpperArm", "LeftShoulderAttachment", [0.0, 0.5845, 0.0]),
    ("RightUpperArm", "RightShoulderAttachment", [0.0, 0.5845, 0.0]),
    ("LeftHand", "LeftGripAttachment", [0.0, -0.15, 0.0]),
    ("RightHand", "RightGripAttachment", [0.0, -0.15, 0.0]),
    ("LeftFoot", "LeftFootAttachment", [0.0, -0.15, 0.0]),
    ("RightFoot", "RightFootAttachment", [0.0, -0.15, 0.0]),
];

impl Bone {
    /// How its joint is turned.
    pub fn frame(&self) -> Quat {
        let [x, y, z] = self.turn.map(f32::to_radians);
        Quat::from_euler(EulerRot::XYZ, x, y, z)
    }
}

pub fn bones(r6: bool) -> &'static [Bone] {
    if r6 { &SIX } else { &FIFTEEN }
}

/// Whether it's one of a character's parts, of either kind (but its root, which isn't seen).
pub fn has(name: &str) -> bool {
    SIX.iter().chain(&FIFTEEN).any(|b| b.name == name)
}

/// Where the middle of a part is in a character standing still, its feet at 0.
pub fn rest(name: &str) -> Vec3 {
    match name {
        "Head" => Vec3::new(0.0, 4.65, 0.0),
        "Left Arm" => Vec3::new(-1.5, 3.0, 0.0),
        "Right Arm" => Vec3::new(1.5, 3.0, 0.0),
        "Left Leg" => Vec3::new(-0.5, 1.0, 0.0),
        "Right Leg" => Vec3::new(0.5, 1.0, 0.0),
        _ => FIFTEEN.iter().find(|b| b.name == name).map_or(Vec3::Y * 3.0, |b| rest(b.on) + b.c0 - b.c1),
    }
}

/// Whether a place's characters are the six-part kind: as its own StarterCharacter is, or else as
/// its avatar setting says, or if there's none. (Where players may choose, they're the newer kind.)
pub fn r6(scene: &Scene) -> bool {
    let Some(starter) = scene.entities.iter().find(|e| e.roblox.as_ref().is_some_and(|r| r.class == "StarterPlayer")) else { return true };
    if let Some(own) = scene.children(Some(starter.id)).find(|e| e.name == "StarterCharacter") {
        return scene.children(Some(own.id)).any(|e| e.name == "Torso");
    }
    starter.roblox.as_ref().and_then(|r| r.props.get("GameSettingsAvatar")).is_none_or(|v| v["v"] == "R6")
}

/// Puts a character's parts, joints, Humanoid and the rest in its `model`.
pub fn build(scene: &mut Scene, model: EntityId, r6: bool, color: glam::Vec4) {
    let data = |class: &str, props: Value| {
        Some(RobloxData { class: class.into(), can_touch: true, props: serde_json::from_value(props).unwrap_or_default(), ..Default::default() })
    };
    let mut part = |name: &str, size: Vec3, color: glam::Vec4| {
        let mut e = Entity { name: name.into(), parent: Some(model), shape: Shape::Primitive("roundbox".into()), color, roblox: data("Part", json!({})), ..Default::default() };
        (e.transform.position, e.transform.scale) = (rest(name), size);
        e.cast_shadows = color.w > 0.0;
        if let Some(r) = &mut e.roblox {
            (r.size, r.transparency) = (Some(size), if color.w <= 0.0 { 1.0 } else { 0.0 });
        }
        scene.add(e)
    };
    let mut parts = vec![(ROOT, part(ROOT, Vec3::new(2.0, 2.0, 1.0), glam::Vec4::ZERO))];
    parts.extend(bones(r6).iter().map(|b| (b.name, part(b.name, b.size, color))));
    let find = |name: &str| parts.iter().find(|(n, _)| *n == name).map(|(_, id)| *id);
    let mut places = Vec::new();
    for b in bones(r6) {
        let (Some(part), Some(on)) = (find(b.name), find(b.on)) else { continue };
        let m = Mat3::from_quat(b.frame()).transpose();
        let frame = |at: Vec3| {
            let numbers = [at, m.x_axis, m.y_axis, m.z_axis].map(|v| v.to_array()).concat();
            json!({ "t": "CFrame", "v": numbers })
        };
        let joint = json!({ "Part0": { "t": "Ref", "v": on }, "Part1": { "t": "Ref", "v": part }, "C0": frame(b.c0), "C1": frame(b.c1), "MaxVelocity": 0.1 });
        //(the older kind's are in the part that holds, the newer kind's in the one that's held)
        scene.add(Entity { name: b.joint.into(), parent: Some(if r6 { on } else { part }), roblox: data("Motor6D", joint), ..Default::default() });
        if !r6 {
            let name = format!("{}RigAttachment", b.joint);
            places.extend([(on, name.clone(), b.c0), (part, name, b.c1)]);
        }
    }
    if !r6 {
        places.extend(PLACES.iter().filter_map(|(part, name, at)| Some((find(part)?, name.to_string(), Vec3::from(*at)))));
    }
    for (part, name, at) in places {
        //(tools point forward from a hand, not down)
        let turn = if name.ends_with("GripAttachment") { Quat::from_rotation_x(-90f32.to_radians()) } else { Quat::IDENTITY };
        let mut e = Entity { name, parent: Some(part), roblox: data("Attachment", json!({})), ..Default::default() };
        e.transform.set_from_matrix(Mat4::from_rotation_translation(turn, at));
        scene.add(e);
    }
    scene.add(Entity { name: "FaceControls".into(), parent: find("Head"), roblox: data("FaceControls", json!({})), ..Default::default() });
    let rig = json!({ "RigType": { "t": "Enum", "e": "HumanoidRigType", "v": if r6 { "R6" } else { "R15" } }, "HipHeight": if r6 { 0.0 } else { 2.0 } });
    let humanoid = scene.add(Entity { name: "Humanoid".into(), parent: Some(model), roblox: data("Humanoid", rig), ..Default::default() });
    for (name, value) in SIZES.iter().filter(|_| !r6) {
        scene.add(Entity { name: name.to_string(), parent: Some(humanoid), roblox: data("NumberValue", json!({ "Value": value })), ..Default::default() });
    }
    scene.add(Entity { name: "Animator".into(), parent: Some(humanoid), roblox: data("Animator", json!({})), ..Default::default() });
}
