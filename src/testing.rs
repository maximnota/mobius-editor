//! What tests make their little places from, and play them with: a server and one client's game,
//! without a window.
use std::path::PathBuf;

use glam::{Mat4, Vec3};
use rapier3d::pipeline::PhysicsWorld;
use serde_json::json;

use crate::character::{Character, Controls};
use crate::physics::{Loose, rigid};
use crate::scene::{Entity, EntityId, RobloxData, Scene, Shape};
use crate::scripting::host::{Client, SeatId, Server};
use crate::scripting::net::{self, ClientFrame, ServerFrame, Side};
use crate::scripting::{with_world, PlayerState, Push, Scripts, World};

/// An imported Roblox place, with a project folder of its own for as long as the test runs.
pub struct Place {
    pub scene: Scene,
    pub project: PathBuf,
    pub workspace: EntityId,
    scripts: [EntityId; 2],
}

impl Place {
    pub fn new(test: &str) -> Place {
        let project = std::env::temp_dir().join(format!("mobius-{test}-test-{}", std::process::id()));
        std::fs::create_dir_all(&project).unwrap();
        let mut place = Place { scene: Scene::default(), project, workspace: 0, scripts: [0; 2] };
        place.workspace = place.add("Workspace", "Workspace", None);
        place.scripts[0] = place.add("ServerScriptService", "ServerScriptService", None);
        let starter = place.add("StarterPlayer", "StarterPlayer", None);
        place.scripts[1] = place.add("StarterPlayerScripts", "StarterPlayerScripts", Some(starter));
        place
    }

    pub fn add(&mut self, name: &str, class: &str, parent: Option<EntityId>) -> EntityId {
        self.scene.add(Entity { name: name.into(), parent, roblox: Some(RobloxData { class: class.into(), ..Default::default() }), ..Default::default() })
    }

    /// A property, as the scene has it.
    pub fn set(&mut self, id: EntityId, key: &str, value: serde_json::Value) {
        self.scene.get_mut(id).unwrap().roblox.as_mut().unwrap().props.insert(key.into(), value);
    }

    pub fn point(&mut self, id: EntityId, key: &str, to: EntityId) {
        self.set(id, key, json!({"t": "Ref", "v": to}));
    }

    /// Player1 and their character, in a game played alone.
    pub fn player(&mut self) -> PlayerState {
        let model = self.add("Player1", "Model", Some(self.workspace));
        let humanoid = self.add("Humanoid", "Humanoid", Some(model));
        let root = self.add("HumanoidRootPart", "Part", Some(model));
        PlayerState::new(model, humanoid, root, Vec3::ZERO)
    }

    /// A solid, anchored block in the Workspace.
    pub fn part(&mut self, name: &str, class: &str, at: Vec3, size: Vec3) -> EntityId {
        let id = self.add(name, class, Some(self.workspace));
        let e = self.scene.get_mut(id).unwrap();
        e.shape = Shape::Primitive("cube".into());
        e.transform.position = at;
        e.transform.scale = size;
        let data = RobloxData { class: class.into(), anchored: true, can_collide: true, size: Some(size), material: "Grass".into(), ..Default::default() };
        e.roblox = Some(data);
        id
    }

    /// A block that isn't held by anything.
    pub fn loose(&mut self, name: &str, at: Vec3, size: Vec3) -> EntityId {
        let id = self.part(name, "Part", at, size);
        self.scene.get_mut(id).unwrap().roblox.as_mut().unwrap().anchored = false;
        id
    }

    /// The same, going through everything (a part of a mechanism, held by its joints).
    pub fn ghost(&mut self, name: &str, at: Vec3, size: Vec3) -> EntityId {
        let id = self.loose(name, at, size);
        self.scene.get_mut(id).unwrap().roblox.as_mut().unwrap().can_collide = false;
        id
    }

    pub fn ball(&mut self, name: &str, at: Vec3, across: f32) -> EntityId {
        let id = self.loose(name, at, Vec3::splat(across));
        self.scene.get_mut(id).unwrap().shape = Shape::Primitive("sphere".into());
        id
    }

    pub fn weld(&mut self, a: EntityId, b: EntityId) {
        let weld = self.add("Weld", "WeldConstraint", Some(a));
        self.point(weld, "Part0", a);
        self.point(weld, "Part1", b);
    }

    /// An attachment in a part at a place in the world (as the importer makes them).
    pub fn attachment(&mut self, part: EntityId, world: Mat4) -> EntityId {
        let id = self.add("Attachment", "Attachment", Some(part));
        let local = rigid(self.scene.world_matrix(part)).inverse() * world;
        self.scene.get_mut(id).unwrap().transform.set_from_matrix(local);
        id
    }

    /// A constraint between two parts, with an attachment in each where `at` says.
    pub fn constraint(&mut self, class: &str, (a, b): (EntityId, EntityId), at: [Mat4; 2], props: serde_json::Value) -> EntityId {
        let id = self.add(class, class, None);
        let ends = [self.attachment(a, at[0]), self.attachment(b, at[1])];
        self.scene.get_mut(id).unwrap().roblox.as_mut().unwrap().props = serde_json::from_value(props).unwrap();
        self.point(id, "Attachment0", ends[0]);
        self.point(id, "Attachment1", ends[1]);
        id
    }

    pub fn script(&mut self, side: Side, code: &str) -> EntityId {
        let (folder, class, file) = match side {
            Side::Server => (self.scripts[0], "Script", "test.server.luau"),
            _ => (self.scripts[1], "LocalScript", "test.client.luau"),
        };
        std::fs::write(self.project.join(file), code).unwrap();
        let id = self.add(class, class, Some(folder));
        self.scene.get_mut(id).unwrap().roblox.as_mut().unwrap().source = Some(file.into());
        id
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.project);
    }
}

/// A place's loose parts and what holds them, simulated without a game round them.
pub struct Yard {
    pub place: Place,
    pub physics: PhysicsWorld,
    pub loose: Loose,
}

impl Yard {
    /// The anchored parts there are so far are solid to everything.
    pub fn new(place: Place) -> Yard {
        let mut physics = PhysicsWorld::new();
        for e in place.scene.entities.iter().filter(|e| e.roblox.as_ref().is_some_and(|r| r.anchored)) {
            physics.insert_collider(crate::character::collider(&e.shape, place.scene.world_matrix(e.id)).unwrap().friction(0.8), None);
        }
        let mut loose = Loose::default();
        loose.build(&mut physics, &place.scene);
        Yard { place, physics, loose }
    }

    pub fn step(&mut self, dt: f32) {
        self.loose.step(&mut self.physics, &mut self.place.scene, dt, None);
    }

    pub fn run(&mut self, seconds: f32) {
        for _ in 0..(seconds * 60.0) as usize {
            self.step(1.0 / 60.0);
        }
    }

    pub fn push(&mut self, part: EntityId, push: Push) {
        self.loose.apply(&mut self.physics, &[(part, push)]);
    }

    /// Where a part is and which way it faces.
    pub fn at(&self, part: EntityId) -> Mat4 {
        rigid(self.place.scene.world_matrix(part))
    }

    /// How a part moves, and how it turns.
    pub fn velocity(&self, part: EntityId) -> (Vec3, Vec3) {
        self.loose.velocity(&self.physics, part).unwrap()
    }

    /// What a constraint measures (CurrentAngle, CurrentLength...).
    pub fn measure(&self, constraint: EntityId, what: &str) -> f32 {
        crate::constraints::measure(&self.place.scene, self.place.scene.get(constraint).unwrap(), what).unwrap()
    }
}

/// A server, and the game of one player on it.
pub struct Game {
    pub server: Server,
    pub world: World,
    pub seat: SeatId,
    client: Client,
    scripts: Scripts,
    character: Character,
    sent: ClientFrame,
}

impl Game {
    pub fn start(scene: &Scene, project: &std::path::Path) -> Game {
        let mut server = Server::new(scene.clone(), project.into());
        let mut world = World::new(scene.clone(), project.into());
        let (seat, welcome) = server.join("Ana", net::PROTOCOL, net::fingerprint(scene)).unwrap();
        let mut client = Client::default();
        client.welcome(&mut world, welcome);
        let model = world.me().map(|p| p.model);
        let character = Character::spawn(&mut world.scene, model);
        Game { server, world, seat, client, scripts: Scripts::for_side(Side::Client), character, sent: ClientFrame::default() }
    }

    /// One frame of it all, in the order the game has it. The world's input is kept.
    pub fn step(&mut self, dt: f32, controls: Controls) {
        self.server.receive(self.seat, std::mem::take(&mut self.sent));
        for (_, frame) in self.server.step(dt).into_iter().filter(|(seat, _)| *seat == self.seat) {
            //(as it would arrive over a network: as data)
            let frame: ServerFrame = serde_json::from_str(&serde_json::to_string(&frame).unwrap()).unwrap();
            self.client.apply(&mut self.world, frame);
        }
        let world = &mut self.world;
        self.client.glide(world, dt);
        world.time += dt;
        self.scripts.before_physics(world, dt);
        for w in [&mut self.server.world, &mut *world] {
            settle(w);
        }
        self.character.water = world.ground.as_ref().map(|g| g.grid.clone());
        let changed = std::mem::take(&mut world.changed);
        self.character.sync_colliders(&world.scene, &changed);
        self.character.scripted_camera = world.camera_scripted;
        self.character.watching = world.camera_subject;
        self.character.push_loose(&mut world.pushes);
        self.character.update(&mut world.scene, controls, dt, world.players.iter_mut().find(|p| p.mine));
        crate::animation::step(world, dt, true);
        self.character.carry(&mut world.scene);
        self.character.sync_physics(&world.physics_owned, &mut world.physics_parts, &mut world.physics_moved);
        self.character.read_motion(&mut world.velocities);
        self.scripts.after_physics(world, dt);
        self.sent = self.client.collect(world);
    }
}

/// Waits for changed terrain to be meshed (elsewhere the game goes on meanwhile).
fn settle(world: &mut World) {
    world.tend_ground();
    while world.ground.as_ref().is_some_and(|g| g.busy()) {
        std::thread::sleep(std::time::Duration::from_millis(1));
        world.tend_ground();
    }
}

/// Plays some frames of a place with scripts in it, alone; `each` runs between the halves of every
/// frame, where physics would.
pub fn play(place: &mut Place, frames: u32, mut each: impl FnMut(u32, &mut World)) -> World {
    let player = place.player();
    let mut world = World::new(place.scene.clone(), place.project.clone());
    world.players = vec![player];
    world.enter(|| {
        let mut runtime = crate::scripting::rbx::Runtime::new(None).unwrap();
        for frame in 0..frames {
            with_world(|w| w.time = frame as f32 / 60.0);
            runtime.before_physics(1.0 / 60.0, |_| {});
            with_world(|w| {
                settle(w);
                crate::walkers::step(w, 1.0 / 60.0);
                crate::animation::step(w, 1.0 / 60.0, true);
                each(frame, w);
            });
            runtime.after_physics(1.0 / 60.0);
        }
    });
    world
}

/// What `checks` adds to a script: `eq` and `near` compare, and `done` says it got to its end.
const CHECKS: &str = r#"local function eq(what, got, want) if got ~= want then print("BAD", what, "got", got, "wanted", want) end end
local function near(what, got, want, by) if math.abs(got - want) > (by or 0.05) then print("BAD", what, "got", got, "wanted", want) end end
local function done() print("done", if script:IsA("LocalScript") then "client" else "server") end"#;

pub fn checks(code: &str) -> String {
    format!("{} {code}", CHECKS.replace('\n', " "))
}

/// Every check in the scripts held, and `side`'s got to its end.
pub fn all_well(world: &World, side: &str) {
    let bad: Vec<_> = world.logs.iter().filter(|l| l.level != crate::scripting::Level::Info || l.text.starts_with("BAD")).map(|l| &l.text).collect();
    assert!(bad.is_empty(), "{bad:#?}");
    assert_eq!(said(world, &format!("done {side}")).len(), 1, "it didn't finish: {:#?}", world.logs.iter().map(|l| &l.text).collect::<Vec<_>>());
}

/// What scripts printed (or the engine said of them), of the lines starting with `start`.
pub fn said(world: &World, start: &str) -> Vec<String> {
    world.logs.iter().map(|l| l.text.trim().replace('\t', " ")).filter(|t| t.starts_with(start)).collect()
}
