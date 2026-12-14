//! Meshes that bend (Roblox's skinned MeshParts): each corner goes where the Bones it's tied to
//! go. The import keeps a mesh's bones and what they hold next to its .obj, as a `.skin` file;
//! here the corners are worked out again whenever the Bones have moved.
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;

use glam::{Mat3, Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};
use mobius_game_engine as w;

use crate::constraints::{cframe, class, reference};
use crate::scene::{Entity, EntityId, Scene, Shape};
use crate::scripting::kin::Kin;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bone {
    pub name: String,
    pub parent: Option<u16>,
    /// Where it is in the mesh, from the middle of its box, in the mesh's own size.
    pub at: Vec3,
    pub turn: Quat,
}

/// A mesh that bends.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Skin {
    /// The mesh's own size: its corners are in a 1 x 1 x 1 box, as the .obj's are.
    pub size: Vec3,
    /// Position, normal and picture coordinates.
    pub corners: Vec<([f32; 3], [f32; 3], [f32; 2])>,
    pub indices: Vec<u32>,
    pub bones: Vec<Bone>,
    /// The four bones each corner's tied to, and how much (of 255).
    pub ties: Vec<([u16; 4], [u8; 4])>,
}

/// Where a mesh's skin is, next to its .obj.
pub fn skin_path(obj: &str) -> String {
    format!("{}.skin", obj.trim_end_matches(".obj"))
}

impl Skin {
    fn read(path: &Path) -> Option<Skin> {
        let skin: Skin = rmp_serde::from_slice(&std::fs::read(path).ok()?).ok()?;
        let fits = skin.ties.len() == skin.corners.len()
            && skin.ties.iter().all(|(bones, _)| bones.iter().all(|b| (*b as usize) < skin.bones.len()))
            && skin.bones.iter().enumerate().all(|(i, b)| b.parent.is_none_or(|p| (p as usize) < i))
            && skin.indices.iter().all(|i| (*i as usize) < skin.corners.len());
        fits.then_some(skin)
    }

    /// Where each bone is in a part this big, as the mesh was made.
    fn rest(&self, part: Vec3) -> impl Iterator<Item = Mat4> + '_ {
        let scale = part / self.size.max(Vec3::splat(1e-4));
        self.bones.iter().map(move |b| Mat4::from_rotation_translation(b.turn, b.at * scale))
    }

    /// Its corners with the bones where `now` has them (in the part).
    fn bent(&self, part: Vec3, now: &[Mat4]) -> Vec<w::Vertex> {
        let (grow, shrink) = (Mat4::from_scale(part), Mat4::from_scale(part.max(Vec3::splat(1e-4)).recip()));
        let moves: Vec<Mat4> = self.rest(part).zip(now).map(|(rest, now)| shrink * *now * rest.inverse() * grow).collect();
        //(the way a corner faces is squashed the opposite way to where it is)
        let turns: Vec<Mat3> = moves.iter().map(|m| Mat3::from_mat4(*m).inverse().transpose()).collect();
        self.corners.iter().zip(&self.ties).map(|((at, normal, uv), (bones, weights))| {
            let (mut to, mut facing, mut sum) = (Vec3::ZERO, Vec3::ZERO, 0.0);
            for (bone, weight) in bones.iter().zip(weights).filter(|(_, w)| **w > 0) {
                let weight = *weight as f32;
                to += moves[*bone as usize].transform_point3(Vec3::from(*at)) * weight;
                facing += turns[*bone as usize] * Vec3::from(*normal) * weight;
                sum += weight;
            }
            if sum == 0.0 {
                (to, facing, sum) = (Vec3::from(*at), Vec3::from(*normal), 1.0);
            }
            w::Vertex::new((to / sum).to_array(), facing.normalize_or(Vec3::Y).to_array(), *uv)
        }).collect()
    }
}

/// A MeshPart that's shown bent.
struct Shown {
    path: String,
    /// Which of the meshes made for this it has (see `Bending::spare`).
    slot: usize,
    pose: Vec<Mat4>,
    size: Vec3,
}

#[derive(Default)]
pub struct Bending {
    skins: HashMap<String, Option<Arc<Skin>>>,
    shown: HashMap<EntityId, Shown>,
    slots: usize,
    spare: Vec<usize>,
}

/// The name of the mesh a bent part is shown as.
fn slot_name(slot: usize) -> String {
    format!("bent:{slot}")
}

impl Bending {
    pub fn any(&self) -> bool {
        !self.shown.is_empty()
    }

    pub fn bends(&self, part: EntityId) -> bool {
        self.shown.contains_key(&part)
    }

    /// What to show for each part that bends, given the scene's Bones and Humanoids: the meshes
    /// that changed go to `set`.
    pub fn update(&mut self, scene: &Scene, kin: &Kin, project: &Path, [bones, humanoids]: [&BTreeSet<EntityId>; 2], mut set: impl FnMut(&str, Vec<w::Vertex>, &[u32])) -> Vec<Entity> {
        //the bones by what they're in: a MeshPart's own, or any in the same Model
        let mut within: HashMap<EntityId, Vec<&Entity>> = HashMap::new();
        for e in bones.iter().filter_map(|id| scene.get(*id)) {
            let mut top = e.parent;
            while let Some(p) = top.and_then(|p| scene.get(p)).filter(|p| class(p) == "Bone") {
                top = p.parent;
            }
            let Some(holder) = top.and_then(|p| scene.get(p)) else { continue };
            within.entry(holder.id).or_default().push(e);
            if let Some(model) = holder.parent.filter(|_| crate::physics::is_part(holder)) {
                within.entry(model).or_default().push(e);
            }
        }
        let mut parts: Vec<(&Entity, &Vec<&Entity>)> = Vec::new();
        for (holder, bones) in &within {
            let Some(e) = scene.get(*holder) else { continue };
            match crate::physics::is_part(e) {
                true => parts.push((e, bones)),
                //(those with bones of their own use these)
                false => parts.extend(kin.children(Some(e.id)).iter().filter_map(|id| scene.get(*id)).filter(|p| crate::physics::is_part(p) && !within.contains_key(&p.id)).map(|p| (p, bones))),
            }
        }
        //what's worn on a body, or is of one, and has no Bones: tied to the body's parts
        let bodies: Vec<Body> = humanoids.iter().filter_map(|id| Body::of(scene, kin, scene.get(*id)?.parent?, |mesh| self.skin(project, mesh).is_some())).collect();
        let worn = bodies.iter().flat_map(|body| body.meshes.iter().filter(|m| !parts.iter().any(|(p, _)| p.id == m.id)).map(move |m| (*m, body)));
        let worn: Vec<(&Entity, &Body)> = worn.collect();

        let mut out = Vec::new();
        let mut kept = Vec::new();
        for (part, on) in parts.into_iter().map(|(p, bones)| (p, Ok(bones))).chain(worn.into_iter().map(|(p, body)| (p, Err(body)))) {
            let Shape::Model(path) = &part.shape else { continue };
            let Some(skin) = self.skin(project, path) else { continue };
            let size = part.transform.scale;
            let pose = match on {
                Ok(bones) => {
                    let into = crate::physics::rigid(scene.world_matrix(part.id)).inverse();
                    let named: HashMap<&str, &Entity> = bones.iter().rev().map(|b| (b.name.as_str(), *b)).collect();
                    let mut worked = HashMap::new();
                    pose(&skin, size, |name, _| Some(into * crate::animation::bone(scene, named.get(name)?, &mut worked)))
                }
                Err(body) => {
                    let Some(moves) = body.moves(scene, kin, part) else { continue };
                    pose(&skin, size, |name, rest| Some(*moves.get(name)? * rest))
                }
            };
            kept.push(part.id);
            if self.shown.get(&part.id).is_some_and(|s| s.path != *path) {
                self.let_go(part.id);
            }
            let shown = self.shown.entry(part.id).or_insert_with(|| {
                let slot = self.spare.pop().unwrap_or_else(|| {
                    self.slots += 1;
                    self.slots
                });
                Shown { path: path.clone(), slot, pose: Vec::new(), size }
            });
            let name = slot_name(shown.slot);
            let still = shown.size == size && shown.pose.len() == pose.len() && shown.pose.iter().zip(&pose).all(|(a, b)| a.abs_diff_eq(*b, 1e-4));
            if !still {
                set(&name, skin.bent(size, &pose), &skin.indices);
                (shown.pose, shown.size) = (pose, size);
            }
            out.push(Entity { shape: Shape::Model(name), ..part.clone() });
        }
        for id in self.shown.keys().filter(|id| !kept.contains(id)).copied().collect::<Vec<_>>() {
            self.let_go(id);
        }
        out
    }

    /// How a mesh bends, if it does.
    fn skin(&mut self, project: &Path, path: &str) -> Option<Arc<Skin>> {
        if !self.skins.contains_key(path) {
            self.skins.insert(path.into(), Skin::read(&project.join(skin_path(path))).map(Arc::new));
        }
        self.skins[path].clone()
    }

    fn let_go(&mut self, part: EntityId) {
        if let Some(shown) = self.shown.remove(&part) {
            self.spare.push(shown.slot);
        }
    }
}

/// A character made of parts, whose meshes may be tied to several of them (a smooth body, and
/// layered clothing).
struct Body<'a> {
    /// Its parts by name, each with its place in the character standing straight.
    parts: HashMap<&'a str, (&'a Entity, Mat4)>,
    meshes: Vec<&'a Entity>,
}

impl<'a> Body<'a> {
    /// None: nothing on it bends (`bends` says whether a mesh does).
    fn of(scene: &'a Scene, kin: &Kin, model: EntityId, mut bends: impl FnMut(&str) -> bool) -> Option<Body<'a>> {
        //(a player's own is drawn as the stickman)
        if scene.get(model)?.roblox.as_ref()?.props.contains_key(crate::skeleton::FIGURE) {
            return None;
        }
        let kids = |id: EntityId| kin.children(Some(id)).iter().filter_map(|id| scene.get(*id));
        let is_mesh = |e: &&Entity| crate::physics::is_part(e) && matches!(e.shape, Shape::Model(_));
        let mut meshes: Vec<&Entity> = kids(model).filter(is_mesh).collect();
        meshes.extend(kids(model).filter(|e| class(e) == "Accessory").flat_map(|e| kids(e.id)).filter(is_mesh));
        meshes.retain(|e| matches!(&e.shape, Shape::Model(path) if bends(path)));
        if meshes.is_empty() {
            return None;
        }
        let root = kids(model).find(|e| e.name == crate::skeleton::ROOT)?;
        let motors: Vec<(EntityId, EntityId, Mat4)> = kids(model).flat_map(|e| kids(e.id)).filter(|e| class(e) == "Motor6D").filter_map(|e| {
            let at = cframe(e, "C0").unwrap_or_default() * cframe(e, "C1").unwrap_or_default().inverse();
            Some((reference(e, "Part0")?, reference(e, "Part1")?, at))
        }).collect();
        let mut parts = HashMap::from([(root.name.as_str(), (root, Mat4::IDENTITY))]);
        let mut todo = vec![(root.id, Mat4::IDENTITY)];
        while let Some((on, place)) = todo.pop() {
            for (_, held, at) in motors.iter().filter(|m| m.0 == on) {
                if let Some(e) = scene.get(*held) && !parts.contains_key(e.name.as_str()) {
                    parts.insert(&e.name, (e, place * *at));
                    todo.push((e.id, place * *at));
                }
            }
        }
        Some(Body { parts, meshes })
    }

    /// How each of its parts has moved since it stood straight, as seen from one of its meshes.
    fn moves(&self, scene: &Scene, kin: &Kin, mesh: &Entity) -> Option<HashMap<&'a str, Mat4>> {
        //the part it's one of, or is fastened to
        let part = |id: EntityId| self.parts.values().find(|(e, _)| e.id == id);
        let (on, straight) = part(mesh.id).or_else(|| {
            let joints = kin.children(Some(mesh.id)).iter().filter_map(|id| scene.get(*id)).filter(|e| crate::physics::JOINTS.contains(&class(e)));
            joints.flat_map(|e| [reference(e, "Part0"), reference(e, "Part1")]).flatten().find_map(part)
        })?;
        let place = |id: EntityId| crate::physics::rigid(scene.world_matrix(id));
        let into = place(mesh.id).inverse();
        let back = *straight * place(on.id).inverse() * place(mesh.id);
        Some(self.parts.iter().map(|(name, (e, rest))| (*name, into * place(e.id) * rest.inverse() * back)).collect())
    }
}

/// Where a mesh's bones are in its part now, each as `find` has it (by its name and its place at
/// rest); any it doesn't have keeps its place on the one before.
fn pose(skin: &Skin, size: Vec3, mut find: impl FnMut(&str, Mat4) -> Option<Mat4>) -> Vec<Mat4> {
    let rest: Vec<Mat4> = skin.rest(size).collect();
    let mut now: Vec<Mat4> = Vec::with_capacity(rest.len());
    for (i, bone) in skin.bones.iter().enumerate() {
        let at = match (find(&bone.name, rest[i]), bone.parent.map(usize::from)) {
            (Some(at), _) => at,
            (None, Some(p)) => now[p] * rest[p].inverse() * rest[i],
            (None, None) => rest[i],
        };
        now.push(at);
    }
    now
}

#[cfg(all(test, feature = "roblox"))]
mod tests {
    use super::*;

    /// A strip along Y held by two bones: turning the upper one takes just its end along.
    fn strip() -> Skin {
        let corner = |x: f32, y: f32| ([x, y, 0.0], [0.0, 0.0, 1.0], [x, y]);
        let bone = |name: &str, parent, y| Bone { name: name.into(), parent, at: Vec3::Y * y, turn: Quat::IDENTITY };
        Skin {
            size: Vec3::new(1.0, 2.0, 1.0),
            corners: vec![corner(0.0, -0.5), corner(0.0, 0.0), corner(0.0, 0.5)],
            indices: vec![0, 1, 2],
            bones: vec![bone("Low", None, -1.0), bone("High", Some(0), 0.0)],
            ties: vec![([0; 4], [255, 0, 0, 0]), ([0, 1, 0, 0], [128, 127, 0, 0]), ([1, 0, 0, 0], [255, 0, 0, 0])],
        }
    }

    #[test]
    fn corners_follow_their_bones() {
        use crate::testing::Place;
        let mut place = Place::new("bending");
        let part = place.part("Tail", "MeshPart", Vec3::new(10.0, 5.0, 0.0), Vec3::new(2.0, 4.0, 2.0));
        place.scene.get_mut(part).unwrap().shape = Shape::Model("Roblox/Meshes/7.obj".into());
        std::fs::create_dir_all(place.project.join("Roblox/Meshes")).unwrap();
        std::fs::write(place.project.join("Roblox/Meshes/7.skin"), rmp_serde::to_vec(&strip()).unwrap()).unwrap();
        let low = place.add("Low", "Bone", Some(part));
        place.scene.get_mut(low).unwrap().transform.position = Vec3::Y * -2.0;
        let high = place.add("High", "Bone", Some(low));
        place.scene.get_mut(high).unwrap().transform.position = Vec3::Y * 2.0;

        let mut bending = Bending::default();
        let mut look = |scene: &Scene| {
            let mut got = None;
            let mut kin = Kin::default();
            kin.follow(scene);
            let shown = bending.update(scene, &kin, &place.project, [&BTreeSet::from([low, high]), &BTreeSet::new()], |name, corners, _| got = Some((name.to_string(), corners)));
            assert_eq!(shown.len(), 1);
            got.map(|(name, corners)| {
                assert_eq!(shown[0].shape, Shape::Model(name));
                corners.iter().map(|c| Vec3::from(c.position)).collect::<Vec<_>>()
            })
        };
        let near = |a: Vec3, b: Vec3| assert!(a.distance(b) < 1e-4, "{a} {b}");
        //twice as big as the mesh, at rest: as it was made
        let still = look(&place.scene).expect("it's made");
        near(still[0], Vec3::Y * -0.5);
        near(still[2], Vec3::Y * 0.5);
        assert!(look(&place.scene).is_none(), "nothing moved, so nothing's made again");
        //a quarter turn of the upper half, by an animation
        place.scene.poses.insert(high, Mat4::from_rotation_z(90f32.to_radians()));
        let bent = look(&place.scene).expect("it bends");
        near(bent[0], Vec3::Y * -0.5);
        near(bent[2], Vec3::new(-1.0, 0.0, 0.0)); //(2 studs to the side, of a part 2 across)
        //the part itself moving changes nothing in it
        place.scene.get_mut(part).unwrap().transform.rotation.y = 30.0;
        assert!(look(&place.scene).is_none());
    }

    /// A shirt (layered clothing) has no Bones: its sleeve goes with the arm of who wears it.
    #[test]
    fn clothes_bend_with_the_body() {
        use crate::testing::Place;
        let mut place = Place::new("clothes-bend");
        let model = place.add("Shopkeeper", "Model", Some(place.workspace));
        crate::skeleton::build(&mut place.scene, model, false, glam::Vec4::ONE);
        place.scene.get_mut(model).unwrap().transform.position = Vec3::new(30.0, 0.0, 5.0);
        let find = |scene: &Scene, name: &str| scene.children(Some(model)).find(|e| e.name == name).unwrap().id;
        let [torso, arm, humanoid] = ["UpperTorso", "LeftUpperArm", "Humanoid"].map(|n| find(&place.scene, n));
        let accessory = place.add("Shirt", "Accessory", Some(model));
        let handle = place.add("Handle", "MeshPart", Some(accessory));
        let at = place.scene.world_matrix(torso).w_axis.truncate();
        let e = place.scene.get_mut(handle).unwrap();
        (e.shape, e.transform.position, e.transform.scale) = (Shape::Model("Roblox/Meshes/9.obj".into()), at, Vec3::new(4.0, 2.0, 1.0));
        let weld = place.add("AccessoryWeld", "Weld", Some(handle));
        place.set(weld, "Part0", serde_json::json!({ "t": "Ref", "v": handle }));
        place.set(weld, "Part1", serde_json::json!({ "t": "Ref", "v": torso }));
        let bone = |name: &str, at| Bone { name: name.into(), parent: None, at, turn: Quat::IDENTITY };
        let corner = |x: f32| ([x, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0; 2]);
        let skin = Skin {
            size: Vec3::new(4.0, 2.0, 1.0),
            corners: vec![corner(0.0), corner(-0.25), corner(-0.375)],
            indices: vec![0, 1, 2],
            bones: vec![bone("UpperTorso", Vec3::ZERO), bone("LeftUpperArm", Vec3::X * -1.0)],
            ties: vec![([0; 4], [255, 0, 0, 0]), ([1, 0, 0, 0], [255, 0, 0, 0]), ([1, 0, 0, 0], [255, 0, 0, 0])],
        };
        std::fs::create_dir_all(place.project.join("Roblox/Meshes")).unwrap();
        std::fs::write(place.project.join("Roblox/Meshes/9.skin"), rmp_serde::to_vec(&skin).unwrap()).unwrap();
        let mut bending = Bending::default();
        let mut look = |scene: &Scene| {
            let mut kin = Kin::default();
            kin.follow(scene);
            let mut got = None;
            bending.update(scene, &kin, &place.project, [&BTreeSet::new(), &BTreeSet::from([humanoid])], |_, corners, _| got = Some(corners));
            got.map(|corners| corners.iter().map(|c| Vec3::from(c.position)).collect::<Vec<_>>())
        };
        let still = look(&place.scene).expect("it's made");
        assert!(still[2].distance(Vec3::X * -0.375) < 1e-3, "{still:?}");
        //the arm goes up half a stud: so does the sleeve (a quarter of the shirt), and only that
        let mut scene = place.scene.clone();
        scene.get_mut(arm).unwrap().transform.position.y += 0.5;
        let moved = look(&scene).expect("it bends");
        assert!(moved[0].distance(still[0]) < 1e-3 && moved[1].distance(still[1] + Vec3::Y * 0.25) < 1e-3, "{moved:?}");
        //the whole of it going somewhere else changes nothing
        scene.get_mut(model).unwrap().transform.position.x += 9.0;
        assert!(look(&scene).is_none());
    }

    /// Pictures of a tail straight and curled, in BENDING_OUT (no window), and how long curling
    /// a hundred thousand corners takes.
    #[test]
    #[ignore]
    fn tail() {
        let out = std::path::PathBuf::from(std::env::var("BENDING_OUT").expect("no BENDING_OUT"));
        let (rings, round, joints) = (60u32, 12u32, 6usize);
        let mut skin = Skin { size: Vec3::new(1.0, 6.0, 1.0), ..Default::default() };
        for ring in 0..=rings {
            let up = ring as f32 / rings as f32;
            for i in 0..round {
                let (z, x) = (i as f32 / round as f32 * std::f32::consts::TAU).sin_cos();
                skin.corners.push(([x * 0.5, up - 0.5, z * 0.5], [x, 0.0, z], [0.0, up]));
                let along = up * (joints - 1) as f32;
                let (low, part) = ((along as usize).min(joints - 2), (along - (along as usize).min(joints - 2) as f32) * 255.0);
                skin.ties.push(([low as u16, low as u16 + 1, 0, 0], [255 - part as u8, part as u8, 0, 0]));
                if ring < rings {
                    let (a, b) = (ring * round + i, ring * round + (i + 1) % round);
                    skin.indices.extend([a, a + round, b, b, a + round, b + round]);
                }
            }
        }
        for i in 0..joints {
            skin.bones.push(Bone { name: format!("B{i}"), parent: i.checked_sub(1).map(|p| p as u16), at: Vec3::Y * (i as f32 * 6.0 / (joints - 1) as f32 - 3.0), turn: Quat::IDENTITY });
        }
        std::fs::create_dir_all(out.join("Roblox/Meshes")).unwrap();
        std::fs::write(out.join("Roblox/Meshes/8.skin"), rmp_serde::to_vec(&skin).unwrap()).unwrap();
        std::fs::write(out.join("Roblox/Meshes/8.obj"), "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n").unwrap();
        let mut scene = Scene::new_3d();
        scene.entities.retain(|e| !matches!(e.name.as_str(), "Cube"));
        let data = |class: &str| Some(crate::scene::RobloxData { class: class.into(), ..Default::default() });
        let mut part = Entity { name: "Tail".into(), shape: Shape::Model("Roblox/Meshes/8.obj".into()), roblox: data("MeshPart"), color: glam::Vec4::new(0.9, 0.4, 0.2, 1.0), ..Default::default() };
        (part.transform.position, part.transform.scale) = (Vec3::Y * 4.0, Vec3::new(1.0, 6.0, 1.0));
        let mut on = scene.add(part);
        for i in 0..joints {
            let mut bone = Entity { name: format!("B{i}"), parent: Some(on), roblox: data("Bone"), ..Default::default() };
            bone.transform.position = Vec3::Y * if i == 0 { -3.0 } else { 6.0 / (joints - 1) as f32 };
            on = scene.add(bone);
        }
        let mut engine = w::Engine::offscreen(500, 500, glam::Vec4::new(0.6, 0.75, 0.9, 1.0)).unwrap();
        let mut sync = crate::sync::Sync::default();
        let bones: Vec<EntityId> = scene.entities.iter().filter(|e| class(e) == "Bone").map(|e| e.id).collect();
        for (name, curl) in [("straight", 0f32), ("curled", 35.0)] {
            for bone in &bones[1..] {
                scene.poses.insert(*bone, Mat4::from_rotation_z(curl.to_radians()));
            }
            scene.touch();
            sync.apply(&mut engine, &out, &scene);
            engine.camera.position = Vec3::new(0.0, 5.0, 12.0);
            engine.camera.front = Vec3::new(0.0, -0.1, -1.0).normalize();
            engine.picture(&out.join(format!("{name}.png")).to_string_lossy(), 12).unwrap();
        }
        assert!(sync.errors.is_empty(), "{:?}", sync.errors);
        let start = std::time::Instant::now();
        let pose: Vec<Mat4> = skin.rest(skin.size).collect();
        let mut made = 0;
        while made < 100_000 {
            made += std::hint::black_box(skin.bent(skin.size, &pose)).len();
        }
        println!("{made} corners in {:.2} ms", start.elapsed().as_secs_f32() * 1000.0);
    }
}
