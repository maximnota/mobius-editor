//! The Roblox API as scripts use it, a test for each of the files beside this one.
use glam::{Vec2, Vec3};
use serde_json::json;

use crate::character::Controls;
use crate::scripting::net::{self, Side};
use crate::scripting::World;
use crate::testing::{all_well, checks, play, said, Game, Place};

/// Plays a server script's checks.
fn check(test: &str, build: impl FnOnce(&mut Place), code: &str) -> World {
    let mut place = Place::new(test);
    build(&mut place);
    place.script(Side::Server, &checks(code));
    let world = play(&mut place, 120, |_, _| {});
    all_well(&world, "server");
    world
}

#[test]
fn rays_and_shapes_hit_what_is_there() {
    check("casts", |place| {
        place.part("Ground", "Part", Vec3::ZERO, Vec3::new(100.0, 1.0, 100.0));
        let ball = place.ball("Ball", Vec3::new(0.0, 10.0, 0.0), 4.0);
        place.scene.get_mut(ball).unwrap().roblox.as_mut().unwrap().anchored = true;
        place.part("Wall", "Part", Vec3::new(20.0, 5.0, 0.0), Vec3::new(2.0, 10.0, 10.0));
    }, r#"
        local ground, ball, wall = workspace.Ground, workspace.Ball, workspace.Wall
        local hit = workspace:Raycast(Vector3.new(0, 50, 0), Vector3.new(0, -100, 0))
        eq("ray", hit.Instance, ball)
        near("the ball's top", hit.Position.Y, 12)
        near("how far", hit.Distance, 38)
        -- past the ball's corner, where its box is but it isn't
        hit = workspace:Raycast(Vector3.new(1.8, 50, 1.8), Vector3.new(0, -100, 0))
        eq("beside the ball", hit.Instance, ground)
        near("up", hit.Normal.Y, 1)
        local params = RaycastParams.new()
        params.FilterDescendantsInstances = { ball }
        eq("leaves it out", workspace:Raycast(Vector3.new(0, 50, 0), Vector3.new(0, -100, 0), params).Instance, ground)
        params.FilterType = Enum.RaycastFilterType.Include
        eq("only it", workspace:Raycast(Vector3.new(1.8, 50, 1.8), Vector3.new(0, -100, 0), params), nil)
        eq("starting inside", workspace:Raycast(Vector3.new(0, 10, 0), Vector3.new(0, -5, 0)), nil)
        wall.CanQuery = false wall.CanCollide = false
        eq("CanQuery", workspace:Raycast(Vector3.new(0, 5, 0), Vector3.new(50, 0, 0)), nil)
        wall.CanQuery = true
        eq("CanQuery back", workspace:Raycast(Vector3.new(0, 5, 0), Vector3.new(50, 0, 0)).Instance, wall)
        hit = workspace:Spherecast(Vector3.new(3, 50, 0), 2, Vector3.new(0, -100, 0))
        eq("a wide ball", hit.Instance, ball)
        hit = workspace:Blockcast(CFrame.new(0, 5, 0), Vector3.new(2, 2, 2), Vector3.new(50, 0, 0))
        eq("a block", hit.Instance, wall)
        near("stops at it", hit.Distance, 18)

        eq("in a box", #workspace:GetPartBoundsInBox(CFrame.new(0, 10, 0), Vector3.new(2, 2, 2)), 1)
        eq("in a radius", table.find(workspace:GetPartBoundsInRadius(Vector3.new(0, 8, 0), 1), ball) ~= nil, true)
        local p = Instance.new("Part")
        p.Size = Vector3.new(4, 4, 4) p.Position = Vector3.new(18, 5, 0) p.Anchored = true p.Parent = workspace
        eq("touching", p:GetTouchingParts()[1], wall)
        eq("in a part", #workspace:GetPartsInPart(p), 1)
        p.Position = Vector3.new(17, 5, 0)
        eq("side by side", #workspace:GetPartsInPart(p), 0)

        local PhysicsService = game:GetService("PhysicsService")
        PhysicsService:RegisterCollisionGroup("Ghosts")
        PhysicsService:CollisionGroupSetCollidable("Ghosts", "Default", false)
        eq("groups", PhysicsService:CollisionGroupsAreCollidable("Default", "Ghosts"), false)
        eq("own group", PhysicsService:CollisionGroupsAreCollidable("Ghosts", "Ghosts"), true)
        ball.CollisionGroup = "Ghosts"
        params = RaycastParams.new()
        eq("default rays go through it", workspace:Raycast(Vector3.new(0, 50, 0), Vector3.new(0, -100, 0), params).Instance, ball)
        params.CollisionGroup = "Ghosts"
        eq("its own group's hit it", workspace:Raycast(Vector3.new(0, 50, 0), Vector3.new(0, -100, 0), params).Instance, ball)
        done()
    "#);
}

/// A character falls through parts whose collision group isn't solid to its own.
#[test]
fn collision_groups_keep_things_apart() {
    let mut place = Place::new("groups");
    place.part("Ground", "Part", Vec3::ZERO, Vec3::new(100.0, 1.0, 100.0));
    place.part("Floor", "Part", Vec3::new(0.0, 12.0, 0.0), Vec3::new(40.0, 1.0, 40.0));
    let spawn = place.part("Spawn", "SpawnLocation", Vec3::new(0.0, 13.0, 0.0), Vec3::new(4.0, 1.0, 4.0));
    place.scene.get_mut(spawn).unwrap().roblox.as_mut().unwrap().can_collide = false;
    place.script(Side::Server, r#"
        local PhysicsService = game:GetService("PhysicsService")
        PhysicsService:RegisterCollisionGroup("Floors")
        PhysicsService:RegisterCollisionGroup("Players")
        workspace.Floor.CollisionGroup = "Floors"
        game.Players.PlayerAdded:Connect(function(player)
            for _, part in player.Character:GetDescendants() do
                if part:IsA("BasePart") then part.CollisionGroup = "Players" end
            end
            task.wait(1)
            PhysicsService:CollisionGroupSetCollidable("Floors", "Players", false)
        end)
    "#);
    let mut game = Game::start(&place.scene, &place.project);
    let height = |game: &Game| game.world.me().unwrap().position.y;
    for _ in 0..50 {
        game.step(1.0 / 60.0, Controls::default());
    }
    assert!(height(&game) > 12.0, "on the floor: {}", height(&game));
    for _ in 0..120 {
        game.step(1.0 / 60.0, Controls::default());
    }
    assert!(height(&game) < 5.0, "fell through it: {}", height(&game));
}

#[test]
fn clicks_reach_the_server() {
    let mut place = Place::new("clicks");
    place.part("Ground", "Part", Vec3::ZERO, Vec3::new(100.0, 1.0, 100.0));
    let button = place.part("Button", "Part", Vec3::new(0.0, 5.0, -10.0), Vec3::splat(4.0));
    place.add("ClickDetector", "ClickDetector", Some(button));
    let camera = place.add("Camera", "Camera", None);
    place.scene.get_mut(camera).unwrap().camera = Some(Default::default());
    place.script(Side::Server, r#"
        workspace.Button.ClickDetector.MouseClick:Connect(function(player) print("clicked by", player.Name) end)
        workspace.Button.ClickDetector.MouseHoverEnter:Connect(function(player) print("over") end)
        workspace.Button.ClickDetector.MouseHoverLeave:Connect(function(player) print("off") end)
    "#);
    let mut game = Game::start(&place.scene, &place.project);
    for frame in 0..60 {
        let w = &mut game.world;
        w.input.view = Vec2::new(800.0, 600.0);
        w.input.mouse = if frame < 40 { Vec2::new(400.0, 300.0) } else { Vec2::new(5.0, 5.0) };
        w.input.mouse_held[0] = frame == 20;
        w.camera = crate::gui_cmds::CameraInfo { position: Vec3::new(0.0, 5.0, 10.0), forward: Vec3::NEG_Z, up: Vec3::Y, ..w.camera };
        w.camera_scripted = true;
        game.step(1.0 / 60.0, Controls::default());
    }
    let w = &game.server.world;
    assert_eq!(said(w, "clicked"), ["clicked by Ana"], "{:#?}", w.logs.iter().map(|l| &l.text).collect::<Vec<_>>());
    assert_eq!((said(w, "over").len(), said(w, "off").len()), (1, 1));
}

#[test]
fn explosions_kicks_and_what_hears_of_the_tree() {
    let world = check("blast", |place| {
        place.part("Ground", "Part", Vec3::ZERO, Vec3::new(100.0, 1.0, 100.0));
        place.loose("Crate", Vec3::new(30.0, 2.0, 0.0), Vec3::splat(2.0));
        let npc = place.add("Npc", "Model", Some(place.workspace));
        let torso = place.part("Torso", "Part", Vec3::new(28.0, 3.0, 0.0), Vec3::splat(2.0));
        place.scene.get_mut(torso).unwrap().parent = Some(npc);
        let humanoid = place.add("Humanoid", "Humanoid", Some(npc));
        place.set(humanoid, "Health", json!(100));
    }, r#"
        local added, removing, changed = {}, {}, 0
        workspace.DescendantAdded:Connect(function(d) table.insert(added, d.Name) end)
        workspace.DescendantRemoving:Connect(function(d) table.insert(removing, d.Name) end)
        local model, inner = Instance.new("Model"), Instance.new("Part")
        model.Name, inner.Name = "Outer", "Inner"
        inner.Parent = model
        eq("not in it yet", #added, 0)
        model.Parent = workspace
        eq("both are told of", table.concat(added, " "), "Outer Inner")
        model:Destroy()
        eq("and going", table.concat(removing, " "), "Outer Inner")

        local died, hits = false, 0
        workspace.Npc.Humanoid.Died:Connect(function() died = true end)
        local explosion = Instance.new("Explosion")
        explosion.Position = Vector3.new(29, 2, 0)
        explosion.BlastRadius = 6
        explosion.Parent = workspace
        explosion.Hit:Connect(function(part, distance) hits += 1 end)
        task.wait(0.1)
        eq("hits", hits, 3)
        eq("the NPC dies", died, true)
        task.wait(1.1)
        eq("it's gone", explosion.Parent, nil)
        eq("a kick", pcall(game.Players:GetPlayers()[1].Kick, game.Players:GetPlayers()[1], "bye"), true)
        done()
    "#);
    assert!(world.pushes.iter().any(|(_, p)| matches!(p, crate::scripting::Push::Impulse(v) if v.length() > 50.0)), "{:?}", world.pushes);
    assert_eq!(world.kicked[0].1, "bye");
}

/// Parts' old-style meshes and decals, made and changed by scripts.
#[test]
fn scripts_change_how_parts_look() {
    let world = check("looks", |place| {
        place.part("Block", "Part", Vec3::ZERO, Vec3::new(4.0, 2.0, 2.0));
    }, r#"
        local mesh = Instance.new("SpecialMesh")
        mesh.MeshType = Enum.MeshType.Sphere
        mesh.Scale = Vector3.new(0.5, 1, 1)
        mesh.Parent = workspace.Block
        eq("its size stays", workspace.Block.Size, Vector3.new(4, 2, 2))
        eq("rays meet the part", workspace:Raycast(Vector3.new(1.9, 9, 0.9), Vector3.new(0, -20, 0)).Instance, workspace.Block)
        done()
    "#);
    let block = world.scene.entities.iter().find(|e| e.name == "Block").unwrap();
    assert_eq!(block.shape, crate::scene::Shape::Primitive("sphere".into()));
    assert_eq!(block.transform.scale, Vec3::new(2.0, 2.0, 2.0));
}

/// An R6 NPC with Motor6Ds: a root part, a torso and a right arm.
fn npc(place: &mut Place, name: &str, at: Vec3) -> [crate::scene::EntityId; 4] {
    let model = place.add(name, "Model", Some(place.workspace));
    let part = |place: &mut Place, name: &str, at: Vec3, size: Vec3| {
        let id = place.part(name, "Part", at, size);
        place.scene.get_mut(id).unwrap().parent = Some(model);
        id
    };
    let root = part(place, "HumanoidRootPart", at, Vec3::new(2.0, 2.0, 1.0));
    let torso = part(place, "Torso", at, Vec3::new(2.0, 2.0, 1.0));
    let arm = part(place, "Right Arm", at + Vec3::X * 1.5, Vec3::new(1.0, 2.0, 1.0));
    for id in [torso, arm] {
        place.scene.get_mut(id).unwrap().roblox.as_mut().unwrap().anchored = false;
    }
    place.add("Humanoid", "Humanoid", Some(model));
    //(the rows of a quarter turn about Y, as R6's right shoulder has)
    let joints = [(root, torso, [0.0, 0.0, 0.0], [0.0; 3], [-1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0]), (torso, arm, [1.0, 0.5, 0.0], [-0.5, 0.5, 0.0], [0.0, 0.0, 1.0, 0.0, 1.0, 0.0, -1.0, 0.0, 0.0])];
    for (a, b, c0, c1, turn) in joints {
        let motor = place.add("Motor", "Motor6D", Some(a));
        place.point(motor, "Part0", a);
        place.point(motor, "Part1", b);
        let frame = |at: [f32; 3]| json!({ "t": "CFrame", "v": at.iter().chain(&turn).collect::<Vec<_>>() });
        place.set(motor, "C0", frame(c0));
        place.set(motor, "C1", frame(c1));
    }
    [model, root, torso, arm]
}

#[test]
fn animations_move_an_npcs_parts() {
    let mut place = Place::new("npc-animation");
    let [_, _, _, arm] = npc(&mut place, "Npc", Vec3::new(0.0, 3.0, 0.0));
    place.script(Side::Server, &checks(r#"
        local KeyframeSequenceProvider = game:GetService("KeyframeSequenceProvider")
        local sequence = Instance.new("KeyframeSequence")
        sequence.Loop = false
        for i, degrees in { 0, 90, 90 } do
            local frame = Instance.new("Keyframe")
            frame.Time = (i - 1) * 0.25
            if i == 2 then
                frame.Name = "Up"
                local marker = Instance.new("KeyframeMarker")
                marker.Name, marker.Value = "Hit", "hard"
                marker.Parent = frame
            end
            local torso, arm = Instance.new("Pose"), Instance.new("Pose")
            torso.Name, arm.Name = "Torso", "Right Arm"
            arm.CFrame = CFrame.Angles(0, 0, math.rad(degrees))
            arm.Parent = torso
            torso.Parent = frame
            frame.Parent = sequence
        end
        local animation = Instance.new("Animation")
        animation.AnimationId = KeyframeSequenceProvider:RegisterKeyframeSequence(sequence)
        local humanoid, arm = workspace.Npc.Humanoid, workspace.Npc["Right Arm"]
        local track = humanoid:LoadAnimation(animation)
        near("length", track.Length, 0.5)
        local heard = {}
        track.KeyframeReached:Connect(function(name) table.insert(heard, name) end)
        track:GetMarkerReachedSignal("Hit"):Connect(function(value) table.insert(heard, value) end)
        track.Stopped:Connect(function() table.insert(heard, "stopped") end)
        near("hanging", arm.CFrame.UpVector.Y, 1)
        track:Play(0)
        eq("playing", track.IsPlaying and #humanoid:GetPlayingAnimationTracks(), 1)
        task.wait(0.4)
        near("held out in front", arm.CFrame.UpVector.Z, 1)
        near("from the shoulder", arm.Position.Y, 3.5)
        near("and forward", arm.Position.Z, -0.5)
        task.wait(0.5)
        eq("heard", table.concat(heard, " "), "Up hard stopped")
        eq("over", track.IsPlaying, false)
        near("hanging again", arm.CFrame.UpVector.Y, 1)
        -- a joint turned by a script takes what hangs from it along
        workspace.Npc.Torso.Motor.C0 *= CFrame.Angles(0, 0, math.rad(90))
        near("turned", arm.CFrame.UpVector.Y, 0)
        done()
    "#));
    let world = play(&mut place, 90, |_, _| {});
    all_well(&world, "server");
    assert!(world.scene.get(arm).is_some());
}

/// What the server plays on an NPC, and what a client plays on its own figure.
#[test]
fn animations_reach_whoever_sees_them() {
    let mut place = Place::new("animation-net");
    place.part("Ground", "Part", Vec3::ZERO, Vec3::new(100.0, 1.0, 100.0));
    let [_, _, _, arm] = npc(&mut place, "Npc", Vec3::new(0.0, 3.0, 10.0));
    place.script(Side::Server, r#"
        local animation = Instance.new("Animation")
        animation.AnimationId = "rbxassetid://128853357"
        task.wait(0.2)
        workspace.Npc.Humanoid:LoadAnimation(animation):Play()
    "#);
    place.script(Side::Client, &checks(r#"
        local character = game.Players.LocalPlayer.Character
        local animation = Instance.new("Animation")
        animation.AnimationId = "http://www.roblox.com/asset/?id=129423030"
        local track = character:WaitForChild("Humanoid"):WaitForChild("Animator"):LoadAnimation(animation)
        track.Looped = true
        track:Play()
        done()
    "#));
    let mut game = Game::start(&place.scene, &place.project);
    for _ in 0..70 {
        game.step(1.0 / 60.0, Controls::default());
    }
    all_well(&game.world, "client");
    let up = |scene: &crate::scene::Scene, id| crate::physics::rigid(scene.world_matrix(id)).y_axis;
    assert!(up(&game.world.scene, arm).z > 0.9, "the NPC points: {:?}", up(&game.world.scene, arm));
    for (who, w) in [("their own machine", &game.world), ("the server", &game.server.world)] {
        let model = w.players[0].model;
        let hand = w.scene.children(Some(model)).find(|e| e.name == "Right Arm").unwrap();
        assert!(up(&w.scene, hand.id).y < -0.7, "{who} has the arm up: {:?}", up(&w.scene, hand.id));
    }
}

/// Presses and lets go of a key, by name.
fn key(w: &mut World, name: &str, pressed: bool, held: bool) {
    let k = crate::names::key(name).unwrap().0 as usize;
    (w.input.pressed[k], w.input.held[k]) = (pressed, held);
}

#[test]
fn text_boxes_are_typed_in() {
    let mut place = Place::new("typing");
    place.part("Ground", "Part", Vec3::ZERO, Vec3::new(50.0, 1.0, 50.0));
    place.script(Side::Client, &checks(r#"
        local UIS = game:GetService("UserInputService")
        local gui = Instance.new("ScreenGui", game.Players.LocalPlayer.PlayerGui)
        gui.IgnoreGuiInset = true
        local box = Instance.new("TextBox", gui)
        box.Size = UDim2.fromOffset(200, 50)
        box.Text, box.PlaceholderText = "old", "Code"
        local heard = {}
        box.Focused:Connect(function() table.insert(heard, "focused") end)
        box:GetPropertyChangedSignal("Text"):Connect(function() table.insert(heard, box.Text) end)
        box.FocusLost:Connect(function(entered) table.insert(heard, "lost " .. tostring(entered)) end)
        UIS.InputBegan:Connect(function(input, taken) if input.KeyCode == Enum.KeyCode.Return then table.insert(heard, "return " .. tostring(taken)) end end)
        task.wait(0.25)
        eq("focused", UIS:GetFocusedTextBox(), box)
        eq("cursor", box.CursorPosition, 3)
        task.wait(0.5)
        eq("heard", table.concat(heard, "|"), "|focused|hi|h|hé!|return true|lost true")
        eq("over", UIS:GetFocusedTextBox(), nil)
        box:CaptureFocus()
        eq("again", box:IsFocused() and box.Text, "")
        box:ReleaseFocus()
        eq("let go", heard[#heard], "lost false")
        done()
    "#));
    let mut typing = 0;
    let world = play(&mut place, 70, |frame, w| {
        w.input.mouse = glam::Vec2::new(30.0, 20.0);
        (w.input.mouse_pressed[0], w.input.mouse_held[0]) = (frame == 5, frame == 5);
        w.input.typed = match frame { 8 => "hi".into(), 25 => "é!".into(), _ => String::new() };
        key(w, "backspace", frame == 20, frame == 20);
        key(w, "return", frame == 30, (30..33).contains(&frame));
        typing += w.asked.typing as u32;
    });
    all_well(&world, "client");
    assert!((20..30).contains(&typing), "{typing}");
    assert!(!world.asked.typing);
}

#[test]
fn actions_mouse_and_gamepads() {
    let mut place = Place::new("input");
    place.part("Ground", "Part", Vec3::ZERO, Vec3::new(50.0, 1.0, 50.0));
    place.script(Side::Client, &checks(r#"
        local UIS, CAS = game:GetService("UserInputService"), game:GetService("ContextActionService")
        local heard = {}
        local function note(what) return function(name, state, input) table.insert(heard, what .. state.Name) if what == "low" then return Enum.ContextActionResult.Sink end return Enum.ContextActionResult.Pass end end
        CAS:BindAction("Low", note("low"), false, Enum.KeyCode.W)
        CAS:BindActionAtPriority("High", note("high"), false, 3000, Enum.KeyCode.W)
        CAS:BindActionAtPriority("Never", note("never"), false, 1, Enum.KeyCode.W)
        local inputs, object = {}, nil
        UIS.InputBegan:Connect(function(input, taken)
            table.insert(inputs, input.KeyCode.Name .. input.UserInputType.Name .. tostring(taken))
            if input.KeyCode == Enum.KeyCode.ButtonA then
                input.Changed:Connect(function() if input.UserInputState == Enum.UserInputState.End then object = "ended" end end)
            end
        end)
        local turned = Vector3.zero
        UIS.InputChanged:Connect(function(input)
            if input.UserInputType == Enum.UserInputType.MouseMovement then turned += input.Delta end
            if input.KeyCode == Enum.KeyCode.Thumbstick1 then table.insert(inputs, "stick " .. input.Position.Y) end
        end)
        eq("no delta", UIS:GetMouseDelta(), Vector2.zero)
        UIS.MouseBehavior = Enum.MouseBehavior.LockCenter
        UIS.MouseIconEnabled = false
        eq("no gamepad", UIS.GamepadEnabled, false)
        task.wait(0.4)
        eq("actions", table.concat(heard, " "), "highBegin lowBegin highEnd lowEnd")
        eq("inputs", table.concat(inputs, " "), "WKeyboardtrue ButtonAGamepad1false stick 1")
        eq("object", object, "ended")
        eq("turned", turned.X, 12)
        eq("gamepad", UIS.GamepadEnabled and #UIS:GetConnectedGamepads(), 1)
        eq("state", UIS:GetGamepadState(Enum.UserInputType.Gamepad1)[15].Position.Y, 1)
        done()
    "#));
    let mut sunk = false;
    let world = play(&mut place, 40, |frame, w| {
        key(w, "w", frame == 5, (5..8).contains(&frame));
        sunk |= !w.asked.sunk.is_empty();
        w.input.delta = glam::Vec2::new(if frame == 10 { 12.0 } else { 0.0 }, 0.0);
        let up = if frame >= 15 { -1.0 } else { 0.0 };
        w.input.pads = vec![crate::scripting::Pad { id: 7, buttons: (12..14).contains(&frame) as u32, axes: [0.0, up, 0.0, 0.0, 0.0, 0.0] }];
        if frame < 3 {
            w.input.pads.clear();
        }
    });
    all_well(&world, "client");
    assert!(sunk && world.asked.sunk.is_empty());
    assert!(world.asked.mouse_lock == 1 && world.asked.mouse_hidden);
}

/// Types a line where the keyboard is, from this frame on: the text, then Return.
fn type_line(w: &mut World, frame: u32, at: u32, text: &str) {
    w.input.typed = if frame == at { text.into() } else { String::new() };
    key(w, "return", frame == at + 2, frame == at + 2);
}

#[test]
fn chat_goes_round_and_stats_are_listed() {
    let mut place = Place::new("chat");
    place.part("Ground", "Part", Vec3::ZERO, Vec3::new(100.0, 1.0, 100.0));
    place.script(Side::Server, &checks(r#"
        local heard = {}
        game.Players.PlayerAdded:Connect(function(player)
            local stats = Instance.new("Folder")
            stats.Name = "leaderstats"
            local coins = Instance.new("IntValue", stats)
            coins.Name, coins.Value = "Coins", 1234567
            stats.Parent = player
            player.Chatted:Connect(function(text) table.insert(heard, text) end)
        end)
        local command = Instance.new("TextChatCommand")
        command.PrimaryAlias = "/fly"
        command.Triggered:Connect(function(source, text) table.insert(heard, source.Name .. " flies") end)
        command.Parent = game:GetService("TextChatService")
        task.wait(1.2)
        eq("heard", table.concat(heard, "|"), "you shit <b>|Ana flies|/fly")
        done()
    "#));
    place.script(Side::Client, &checks(r#"
        local chat, me = game:GetService("TextChatService"), game.Players.LocalPlayer
        local got
        chat.MessageReceived:Connect(function(message) got = message.TextSource.Name .. ":" .. message.Text end)
        chat.OnIncomingMessage = function(message)
            local changes = Instance.new("TextChatMessageProperties")
            changes.PrefixText = "[VIP] " .. message.PrefixText
            return changes
        end
        game.StarterGui:SetCore("SendNotification", { Title = "Hello", Text = "there", Duration = 100 })
        task.wait(1)
        eq("received", got, "Ana:you #### <b>")
        local window = me.PlayerGui.MobiusChat.Frame.Messages
        local line = window:FindFirstChildOfClass("TextLabel")
        eq("shown", line.Text:match("^%[VIP%] <font color=.#%x+.><b>Ana:</b></font> you #### &lt;b&gt;$") ~= nil, true)
        eq("in plain", line.ContentText, "[VIP] Ana: you #### <b>")
        local list = me.PlayerGui.MobiusPlayerList
        local texts = {}
        for _, l in list:GetDescendants() do if l:IsA("TextLabel") then table.insert(texts, l.Text) end end
        eq("stats", table.concat(texts, " "), " Coins Ana 1.235M+")
        eq("bubble", me.PlayerGui.MobiusBubbles:FindFirstChildOfClass("TextLabel").Text, "you #### <b>")
        eq("notified", me.PlayerGui.MobiusNotification.Frame.TextLabel.Text, "Hello")
        game.StarterGui:SetCoreGuiEnabled(Enum.CoreGuiType.PlayerList, false)
        task.wait(0.1)
        eq("hidden", list.Enabled, false)
        done()
    "#));
    let mut game = Game::start(&place.scene, &place.project);
    for frame in 0..90 {
        let w = &mut game.world;
        key(w, "slash", frame == 20 || frame == 40, frame == 20 || frame == 40);
        type_line(w, frame % 20, 2, if frame < 40 { "you shit <b>" } else { "/fly" });
        game.step(1.0 / 60.0, Controls::default());
    }
    all_well(&game.world, "client");
    all_well(&game.server.world, "server");
}

#[test]
fn names_show_over_heads() {
    let mut place = Place::new("names");
    let [_, _, torso, _] = npc(&mut place, "Guard", Vec3::new(0.0, 3.0, 0.0));
    place.scene.get_mut(torso).unwrap().name = "Head".into();
    place.script(Side::Client, &checks(r#"
        task.wait(0.3)
        local tag = game.Players.LocalPlayer.PlayerGui.MobiusName
        eq("name", tag.TextLabel.Text, "Guard")
        eq("unhurt", tag.Frame.Visible, false)
        workspace.Guard.Humanoid.Health = 50
        workspace.Guard.Humanoid.DisplayName = "Bob"
        task.wait(0.3)
        eq("hurt", tag.Frame.Visible and tag.Frame.Frame.Size.X.Scale, 0.5)
        eq("called", tag.TextLabel.Text, "Bob")
        workspace.Guard.Humanoid.DisplayDistanceType = Enum.HumanoidDisplayDistanceType.None
        task.wait(0.3)
        eq("off", game.Players.LocalPlayer.PlayerGui:FindFirstChild("MobiusName"), nil)
        done()
    "#));
    let world = play(&mut place, 70, |_, _| {});
    all_well(&world, "client");
}

/// Pictures (no window) of what the API shows, in API_OUT: a place whose client script is API_CODE
/// (a file), after API_SECONDS.
#[test]
#[ignore]
fn pictures() {
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("no {name}"));
    let mut place = Place::new("pictures");
    terrain(&mut place);
    let ground = place.part("Ground", "Part", Vec3::new(0.0, -0.5, 0.0), Vec3::new(200.0, 1.0, 200.0));
    place.scene.get_mut(ground).unwrap().color = glam::Vec4::new(0.3, 0.5, 0.3, 1.0);
    npc(&mut place, "Guard", Vec3::new(5.0, 3.0, -6.0));
    let camera = place.add("Camera", "Camera", None);
    place.scene.get_mut(camera).unwrap().camera = Some(Default::default());
    place.script(Side::Client, &std::fs::read_to_string(var("API_CODE")).unwrap());
    let out = std::path::PathBuf::from(var("API_OUT"));
    let (red, blue, gold, clear) = ([200, 60, 60, 255], [60, 90, 200, 255], [240, 200, 60, 255], [0; 4]);
    crate::sync::clothes::template(&place.project, 777, [red, blue, gold, gold, red, clear]);
    crate::sync::clothes::template(&place.project, 778, [blue, gold, red, red, clear, clear]);
    let view = Vec2::new(1280.0, 720.0);
    let mut engine = mobius_game_engine::Engine::offscreen(view.x as i32, view.y as i32, glam::Vec4::new(0.6, 0.75, 0.9, 1.0)).unwrap();
    let mut game = Game::start(&place.scene, &place.project);
    let (mut sync, mut gui) = (crate::sync::Sync::default(), crate::gui::Gui::default());
    let font = crate::ui::load_font(&mut engine).unwrap();
    let frames = (var("API_SECONDS").parse::<f32>().unwrap() * 60.0) as u32;
    for frame in 0..frames {
        game.step(1.0 / 60.0, Controls::default());
        let world = &mut game.world;
        world.input.view = view;
        sync.apply(&mut engine, &place.project, &world.scene);
        crate::game::look_through(&mut engine, &world.scene, false);
        world.camera = crate::gui::camera_info(&engine, view);
        sync.little_scenes(&mut engine, &place.project, &world.scene, &world.gui, &mut gui.scenes);
        gui.draw(&mut engine, &place.project, &world.scene, crate::gui_cmds::Rect::new(0.0, 0.0, view.x, view.y), &world.gui, font);
        let name = if frame + 1 == frames { "shown.png" } else { "part.png" };
        engine.picture(&out.join(name).to_string_lossy(), 1).unwrap();
    }
    for log in &game.world.logs {
        println!("{}", log.text);
    }
}

/// Someone loose, standing up (or about to).
fn loose_npc(place: &mut Place, name: &str, at: Vec3) -> crate::scene::EntityId {
    let [model, root, ..] = npc(place, name, at);
    place.scene.get_mut(root).unwrap().roblox.as_mut().unwrap().anchored = false;
    model
}

#[test]
fn npcs_walk_jump_and_fall_apart() {
    let mut place = Place::new("walkers");
    place.part("Ground", "Part", Vec3::new(0.0, -0.5, 0.0), Vec3::new(200.0, 1.0, 200.0));
    place.part("Wall", "Part", Vec3::new(0.0, 5.0, -10.0), Vec3::new(20.0, 10.0, 1.0));
    place.part("Kerb", "Part", Vec3::new(20.0, 0.5, 0.0), Vec3::new(8.0, 1.0, 8.0));
    for (name, x) in [("Walker", 0.0), ("Stepper", 10.0), ("Jumper", 40.0), ("Faller", 60.0)] {
        loose_npc(&mut place, name, Vec3::new(x, 6.0, 0.0));
    }
    place.script(Side::Server, &checks(r#"
        local function who(name) return workspace[name].HumanoidRootPart, workspace[name].Humanoid end
        task.wait(0.8)
        local root, human = who("Walker")
        -- (its arm is what reaches lowest: it has no legs)
        near("stands", root.Position.Y, 1, 0.1)
        eq("floor", human.FloorMaterial, Enum.Material.Grass)
        -- a wall stops it
        human:MoveTo(Vector3.new(0, 0, -30))
        local speeds = {}
        human.Running:Connect(function(speed) table.insert(speeds, speed) end)
        local stepper, steps = who("Stepper")
        local reached
        steps.MoveToFinished:Connect(function(ok) reached = ok end)
        steps:MoveTo(Vector3.new(20, 0, 0))
        local jumper, jumps = who("Jumper")
        local states = {}
        jumps.StateChanged:Connect(function(_, new) table.insert(states, new.Name) end)
        jumps.Jump = true
        task.wait(0.2)
        eq("up", jumper.Position.Y > 5, true)
        eq("way", human.MoveDirection, Vector3.new(0, 0, -1))
        near("velocity", root.AssemblyLinearVelocity.Z, -16, 1.5)
        task.wait(1.3)
        near("stopped", root.Position.Z, -8.5, 0.2)
        near("faces", root.CFrame.LookVector.Z, -1)
        near("all of it", workspace.Walker.Torso.Position.Z, -8.5, 0.2)
        eq("reached", reached, true)
        near("stepped up", stepper.Position.Y, 2, 0.1)
        eq("ran", math.max(table.unpack(speeds)) > 14, true)
        eq("states", table.concat(states, " "), "Jumping Freefall Running")
        -- no jumping
        jumps:SetStateEnabled(Enum.HumanoidStateType.Jumping, false)
        eq("off", jumps:GetStateEnabled(Enum.HumanoidStateType.Jumping), false)
        jumps.Jump = true
        task.wait(0.1)
        near("stays", jumper.Position.Y, 1, 0.1)
        local faller, falls = who("Faller")
        falls.Health = 0
        task.wait(0.2)
        eq("apart", #workspace.Faller:GetDescendants(), 4)
        eq("solid", workspace.Faller["Right Arm"].CanCollide, true)
        done()
    "#));
    let mut game = Game::start(&place.scene, &place.project);
    for _ in 0..200 {
        game.step(1.0 / 60.0, Controls::default());
    }
    all_well(&game.server.world, "server");
    //(and the player sees it there)
    let at = |w: &World| { let s = &w.scene; s.world_matrix(s.entities.iter().find(|e| e.name == "Stepper").unwrap().id).w_axis.truncate() };
    assert!(at(&game.world).distance(at(&game.server.world)) < 0.5);
}

#[test]
fn paths_go_round_walls() {
    let mut place = Place::new("paths");
    place.part("Ground", "Part", Vec3::new(0.0, -0.5, 0.0), Vec3::new(200.0, 1.0, 200.0));
    place.part("Wall", "Part", Vec3::new(0.0, 10.0, 0.0), Vec3::new(60.0, 20.0, 2.0));
    place.part("Ledge", "Part", Vec3::new(70.0, 2.5, 0.0), Vec3::new(12.0, 5.0, 12.0));
    for i in 0..80 {
        place.part("Pebble", "Part", Vec3::new(i as f32, 0.2, 60.0), Vec3::splat(0.4)); //(enough parts for the grid)
    }
    let island = place.part("Island", "Part", Vec3::new(0.0, 30.0, 0.0), Vec3::new(8.0, 1.0, 8.0));
    place.scene.get_mut(island).unwrap().roblox.as_mut().unwrap().material = "Wood".into();
    loose_npc(&mut place, "Zombie", Vec3::new(0.0, 1.0, 8.0));
    place.script(Side::Server, &checks(r#"
        local service = game:GetService("PathfindingService")
        local path = service:CreatePath({ AgentRadius = 2, WaypointSpacing = 4 })
        local from, to = Vector3.new(0, 1, 8), Vector3.new(0, 1, -8)
        path:ComputeAsync(from, to)
        eq("found", path.Status, Enum.PathStatus.Success)
        local widest, long, last = 0, 0, from
        for _, p in path:GetWaypoints() do
            widest = math.max(widest, math.abs(p.Position.X))
            long += (p.Position - last).Magnitude
            last = p.Position
        end
        eq("round it", widest > 30 and widest < 40, true)
        eq("short", long < 80, true)
        near("ends there", last.Z, -8, 0.1)
        path:ComputeAsync(Vector3.new(50, 1, 0), Vector3.new(70, 6, 0))
        local jumps = 0
        for _, p in path:GetWaypoints() do if p.Action == Enum.PathWaypointAction.Jump then jumps += 1 end end
        eq("jumps up", jumps, 1)
        path:ComputeAsync(from, Vector3.new(0, 32, 0))
        eq("can't fly", path.Status, Enum.PathStatus.NoPath)
        -- a zombie follows one
        path:ComputeAsync(from, to)
        local human = workspace.Zombie.Humanoid
        human.WalkSpeed = 60
        for _, p in path:GetWaypoints() do
            human:MoveTo(p.Position)
            human.MoveToFinished:Wait()
        end
        near("got there", workspace.Zombie.HumanoidRootPart.Position.Z, -8, 1.1)
        done()
    "#));
    let world = play(&mut place, 400, |_, _| {});
    all_well(&world, "server");
}

#[test]
fn loose_parts_touch_things() {
    let mut place = Place::new("touches");
    place.part("Ground", "Part", Vec3::new(0.0, -0.5, 0.0), Vec3::new(100.0, 1.0, 100.0));
    place.part("Other", "Part", Vec3::new(12.0, 0.5, 0.0), Vec3::ONE);
    place.loose("Brick", Vec3::new(8.0, 6.0, 0.0), Vec3::ONE);
    for e in &mut place.scene.entities {
        if let Some(r) = e.roblox.as_mut().filter(|r| r.class == "Part") {
            r.can_touch = true;
        }
    }
    place.script(Side::Server, &checks(r#"
        local heard = {}
        workspace.Brick.Touched:Connect(function(other) table.insert(heard, "brick " .. other.Name) end)
        workspace.Ground.Touched:Connect(function(other) if other.Name == "Brick" then table.insert(heard, "ground") end end)
        task.wait(1.5)
        table.sort(heard)
        eq("heard", table.concat(heard, ", "), "brick Ground, ground")
        done()
    "#));
    let mut game = Game::start(&place.scene, &place.project);
    for _ in 0..120 {
        game.step(1.0 / 60.0, Controls::default());
    }
    all_well(&game.server.world, "server");
}

/// Lists that share their room out and wrap, pages, tables, and parts whose shape changes.
#[test]
fn layouts_arrange_things() {
    let mut place = Place::new("layouts");
    place.script(Side::Client, &checks(r#"
        local gui = Instance.new("ScreenGui", game.Players.LocalPlayer.PlayerGui)
        local function tray(w, h, kind)
            local f = Instance.new("Frame", gui)
            f.Size = UDim2.fromOffset(w, h)
            return f, Instance.new(kind, f)
        end
        local function box(parent, w, h)
            local f = Instance.new("Frame", parent)
            f.Size = UDim2.fromOffset(w, h)
            return f
        end
        local row, list = tray(300, 50, "UIListLayout")
        list.FillDirection, list.Padding = Enum.FillDirection.Horizontal, UDim.new(0, 10)
        local a, b, c = box(row, 40, 20), box(row, 40, 20), box(row, 40, 20)
        Instance.new("UIFlexItem", b).FlexMode = Enum.UIFlexMode.Grow
        local wrapping, lines = tray(100, 100, "UIListLayout")
        lines.FillDirection, lines.Wraps = Enum.FillDirection.Horizontal, true
        local d, e, f = box(wrapping, 40, 20), box(wrapping, 40, 20), box(wrapping, 40, 20)
        local book, pages = tray(100, 100, "UIPageLayout")
        pages.Animated = false
        local one, two = box(book, 100, 100), box(book, 100, 100)
        local grid, sheet = tray(200, 100, "UITableLayout")
        local top, bottom = box(grid, 10, 10), box(grid, 10, 10)
        box(top, 30, 10) box(top, 50, 10) box(bottom, 60, 30)
        local last = box(bottom, 10, 10)
        local turned = 0
        pages.PageEnter:Connect(function(page) if page == two then turned += 1 end end)
        task.wait(0.2)
        eq("grown", b.AbsoluteSize.X, 200)
        eq("after it", c.AbsolutePosition.X - row.AbsolutePosition.X, 260)
        eq("wrapped", f.AbsolutePosition - wrapping.AbsolutePosition, Vector2.new(0, 20))
        eq("first page", one.AbsolutePosition.X, 0)
        pages:Next()
        task.wait(0.1)
        eq("second page", two.AbsolutePosition.X, 0)
        eq("turned", turned, 1)
        eq("now", pages.CurrentPage, two)
        pages:Next()
        eq("no further", pages.CurrentPage, two)
        eq("cell", last.AbsoluteSize, Vector2.new(50, 30))
        eq("cell at", last.AbsolutePosition - grid.AbsolutePosition, Vector2.new(60, 10))
        local part = Instance.new("Part")
        part.Size, part.Shape = Vector3.new(4, 4, 4), Enum.PartType.Ball
        eq("ball", part.Shape, Enum.PartType.Ball)
        eq("its clone", part:Clone().Shape, Enum.PartType.Ball)
        done()
    "#));
    let world = play(&mut place, 60, |_, _| {});
    all_well(&world, "client");
}

/// Accessories, body colours, descriptions and force fields.
#[test]
fn people_wear_things() {
    let mut place = Place::new("outfits");
    npc(&mut place, "Guard", Vec3::new(30.0, 3.0, 0.0));
    place.script(Side::Server, &checks(r#"
        local player = game.Players:GetPlayers()[1] or game.Players.PlayerAdded:Wait()
        local character = player.Character or player.CharacterAdded:Wait()
        local humanoid = character.Humanoid
        local hat, handle = Instance.new("Accessory"), Instance.new("Part")
        handle.Name, handle.Parent = "Handle", hat
        Instance.new("Attachment", handle).Name = "HatAttachment"
        humanoid:AddAccessory(hat)
        eq("worn", #humanoid:GetAccessories(), 1)
        eq("held by", handle.AccessoryWeld.Part1, character.Head)
        humanoid:RemoveAccessories()
        eq("off", #humanoid:GetAccessories(), 0)
        local description = humanoid:GetAppliedDescription()
        description.TorsoColor, description.Shirt = Color3.new(1, 0, 0), 123
        humanoid:ApplyDescription(description)
        eq("red", character.Torso.Color, Color3.new(1, 0, 0))
        eq("shirt", character.Shirt.ShirtTemplate, "rbxassetid://123")
        local colors = Instance.new("BodyColors", character)
        colors.HeadColor = BrickColor.new("Bright blue")
        eq("blue", character.Head.BrickColor, BrickColor.new("Bright blue"))
        local field = Instance.new("ForceField", character)
        humanoid:TakeDamage(30)
        eq("safe", humanoid.Health, 100)
        field:Destroy()
        humanoid:TakeDamage(30)
        eq("hurt", humanoid.Health, 70)
        local doll = game.Players:CreateHumanoidModelFromDescription(description)
        doll.Parent = workspace
        eq("dressed", doll.Torso.Color, Color3.new(1, 0, 0))
        eq("limb", humanoid:GetLimb(character["Left Arm"]), Enum.Limb.LeftArm)
        done()
    "#));
    let mut game = Game::start(&place.scene, &place.project);
    (0..60).for_each(|_| game.step(1.0 / 60.0, Controls::default()));
    all_well(&game.server.world, "server");
}

/// The look a player chose is how everyone sees them, and a script's colours are left alone.
#[test]
fn players_look_as_they_chose() {
    use crate::person::Look;
    let mut place = Place::new("own_looks");
    place.script(Side::Server, r#"
        game.Players.PlayerAdded:Connect(function(player)
            player.CharacterAdded:Connect(function(character) character["Left Leg"].Color = Color3.new(0, 1, 0) end)
        end)
    "#);
    let mut game = Game::start(&place.scene, &place.project);
    let look = Look((Look::of("Ana").0 + 3) % 10);
    for _ in 0..40 {
        game.world.look = Some(look);
        game.step(1.0 / 60.0, Controls::default());
    }
    for w in [&game.world, &game.server.world] {
        let color = |name: &str| w.scene.children(Some(w.players[0].model)).find(|e| e.name == name).unwrap().color.truncate();
        assert!(color("Head").abs_diff_eq(look.color(), 0.01) && color("Torso").abs_diff_eq(look.color(), 0.01));
        assert!(color("Left Leg").abs_diff_eq(Vec3::Y, 0.01), "{} {:?}", color("Left Leg"), w.logs.iter().map(|l| &l.text).collect::<Vec<_>>());
        assert!(color("Right Leg").abs_diff_eq(look.color(), 0.01));
    }
}

fn terrain(place: &mut Place) {
    place.add("Terrain", "Terrain", Some(place.workspace));
}

/// Scripts fill, dig and read the ground; players get it too, and stand on it.
#[test]
fn scripts_shape_the_terrain() {
    let mut place = Place::new("terrain_scripts");
    terrain(&mut place);
    place.script(Side::Server, &checks(r#"
        local ground = workspace.Terrain
        ground:FillBlock(CFrame.new(0, -8, 0), Vector3.new(200, 16, 200), Enum.Material.Grass)
        local region = Region3.new(Vector3.new(-8, -8, -8), Vector3.new(8, 8, 8))
        local materials, full = ground:ReadVoxels(region, 4)
        eq("size", materials.Size, Vector3.new(4, 4, 4))
        eq("under", materials[1][1][1], Enum.Material.Grass)
        eq("full", full[1][2][1], 1)
        eq("above", materials[1][3][1], Enum.Material.Air)
        materials[1][3][1], full[1][3][1] = Enum.Material.Rock, 1
        ground:WriteVoxels(region, 4, materials, full)
        eq("written", ground:ReadVoxels(region, 4)[1][3][1], Enum.Material.Rock)
        ground:FillBall(Vector3.new(40, 0, 0), 12, Enum.Material.Air)
        ground:ReplaceMaterial(Region3.new(Vector3.new(-100, -16, -100), Vector3.new(-40, 0, 100)), 4, Enum.Material.Grass, Enum.Material.Sand)
        eq("cell", ground:WorldToCell(Vector3.new(5, -1, 9)), Vector3.new(1, -1, 2))
        eq("middle", ground:CellCenterToWorld(0, 0, 0), Vector3.new(2, 2, 2))
        task.wait(0.2)
        local function under(x, z) return workspace:Raycast(Vector3.new(x, 50, z), Vector3.new(0, -100, 0)) end
        near("top", under(20, 20).Position.Y, 2, 0.1)
        eq("is", under(20, 20).Instance, ground)
        eq("grass", under(20, 20).Material, Enum.Material.Grass)
        eq("sand", under(-60, 20).Material, Enum.Material.Sand)
        eq("a hole", under(40, 0).Position.Y < -8, true)
        done()
    "#));
    let mut game = Game::start(&place.scene, &place.project);
    (0..120).for_each(|_| game.step(1.0 / 60.0, Controls::default()));
    all_well(&game.server.world, "server");
    let grid = |w: &World| w.ground.as_ref().unwrap().grid.counts();
    assert_eq!(grid(&game.world), grid(&game.server.world));
    let tiles = |w: &World| w.scene.entities.iter().filter(|e| crate::ground::is_made(e)).count();
    assert!(tiles(&game.world) >= 4 && tiles(&game.world) == tiles(&game.server.world), "{} {}", tiles(&game.world), tiles(&game.server.world));
    let feet = game.world.me().unwrap().position.y;
    assert!((4.0..6.5).contains(&feet), "{feet}");
}

/// Water to swim in, which wood floats on and metal sinks in.
#[test]
fn water_carries_things() {
    let mut place = Place::new("water");
    terrain(&mut place);
    for (name, material, x) in [("Wood", "WoodPlanks", 12.0), ("Metal", "Metal", -12.0)] {
        let part = place.loose(name, Vec3::new(x, 6.0, 0.0), Vec3::new(4.0, 2.0, 4.0));
        place.scene.get_mut(part).unwrap().roblox.as_mut().unwrap().material = material.into();
    }
    place.part("Bottom", "Part", Vec3::new(0.0, -31.0, 0.0), Vec3::new(200.0, 2.0, 200.0));
    place.script(Side::Server, "workspace.Terrain:FillBlock(CFrame.new(0, -15, 0), Vector3.new(120, 30, 120), Enum.Material.Water)");
    place.script(Side::Client, &checks(r#"
        local player = game.Players.LocalPlayer
        local character = player.Character or player.CharacterAdded:Wait()
        local humanoid, root = character:WaitForChild("Humanoid"), character:WaitForChild("HumanoidRootPart")
        local swam
        humanoid.Swimming:Connect(function() swam = true end)
        task.wait(4)
        eq("state", humanoid:GetState(), Enum.HumanoidStateType.Swimming)
        eq("heard", swam, true)
        near("head out", root.Position.Y, 1, 1)
        eq("wood floats", workspace.Wood.Position.Y > -3, true)
        eq("metal sinks", workspace.Metal.Position.Y < -20, true)
        local hit = workspace:Raycast(Vector3.new(30, 20, 30), Vector3.new(0, -100, 0))
        eq("wet", hit.Material, Enum.Material.Water)
        local params = RaycastParams.new()
        params.IgnoreWater = true
        eq("through", workspace:Raycast(Vector3.new(30, 20, 30), Vector3.new(0, -100, 0), params).Instance.Name, "Bottom")
        done()
    "#));
    let mut game = Game::start(&place.scene, &place.project);
    (0..300).for_each(|_| game.step(1.0 / 60.0, Controls::default()));
    all_well(&game.world, "client");
}

/// A part dragged across the view by a player, moved by the server as its DragDetector says;
/// and GUI objects dragged, along a line and only so far.
#[test]
fn the_mouse_drags_things() {
    let mut place = Place::new("drags");
    place.part("Ground", "Part", Vec3::ZERO, Vec3::new(100.0, 1.0, 100.0));
    let block = place.part("Block", "Part", Vec3::new(0.0, 5.0, -10.0), Vec3::splat(4.0));
    place.add("DragDetector", "DragDetector", Some(block));
    let camera = place.add("Camera", "Camera", None);
    place.scene.get_mut(camera).unwrap().camera = Some(Default::default());
    place.script(Side::Server, &checks(r#"
        local detector = workspace.Block.DragDetector
        detector.Axis = Vector3.zAxis
        detector.MaxDragTranslation = Vector3.new(6, 0, 0)
        detector:AddConstraintFunction(1, function(motion) return CFrame.new(motion.X, 0, 0) end)
        local heard = {}
        detector.DragStart:Connect(function(player) table.insert(heard, player.Name) end)
        detector.DragEnd:Connect(function() table.insert(heard, "end") end)
        task.wait(1.5)
        eq("heard", table.concat(heard, " "), "Ana end")
        near("across", workspace.Block.Position.X, 6, 0.05)
        near("not up", workspace.Block.Position.Y, 5, 0.01)
        near("framed", detector.DragFrame.X, 6, 0.05)
        done()
    "#));
    place.script(Side::Client, &checks(r#"
        local gui = Instance.new("ScreenGui", game.Players.LocalPlayer:WaitForChild("PlayerGui"))
        gui.IgnoreGuiInset = true
        local frame = Instance.new("Frame", gui)
        frame.Size, frame.Position = UDim2.fromOffset(40, 40), UDim2.fromOffset(20, 20)
        local detector = Instance.new("UIDragDetector", frame)
        detector.DragStyle, detector.DragAxis = Enum.UIDragDetectorDragStyle.TranslateLine, Vector2.new(1, 0)
        detector.MaxDragTranslation = UDim2.fromOffset(30, 0)
        local moves = 0
        detector.DragContinue:Connect(function() moves += 1 end)
        task.wait(1.5)
        eq("at", frame.Position, UDim2.fromOffset(50, 20))
        eq("so far", detector.DragUDim2, UDim2.fromOffset(30, 0))
        eq("moved", moves > 2, true)
        done()
    "#));
    let mut game = Game::start(&place.scene, &place.project);
    for frame in 0..100 {
        let w = &mut game.world;
        let t = (frame as f32 - 20.0).clamp(0.0, 20.0) / 20.0;
        w.input.view = Vec2::new(800.0, 600.0);
        w.input.mouse = Vec2::new(400.0 + t * 300.0, 300.0 - t * 50.0);
        w.input.mouse_held[0] = (15..45).contains(&frame) || (60..75).contains(&frame);
        w.input.mouse_pressed[0] = frame == 15 || frame == 60;
        if frame >= 50 {
            let t = (frame as f32 - 61.0).clamp(0.0, 10.0) / 10.0;
            w.input.mouse = Vec2::new(40.0 + t * 60.0, 40.0 + t * 20.0);
        }
        w.camera = crate::gui_cmds::CameraInfo { position: Vec3::new(0.0, 5.0, 10.0), forward: Vec3::NEG_Z, up: Vec3::Y, ..w.camera };
        w.camera_scripted = true;
        game.step(1.0 / 60.0, Controls::default());
    }
    all_well(&game.server.world, "server");
    all_well(&game.world, "client");
}

/// Shapes cut by scripts are solid as they look, for the players too.
#[test]
fn shapes_are_cut_and_joined() {
    let mut place = Place::new("cut_shapes");
    place.part("Ground", "Part", Vec3::new(0.0, -20.0, 0.0), Vec3::new(100.0, 1.0, 100.0));
    let code = r#"
        local function under(x) return workspace:Raycast(Vector3.new(x, 30, 1.6), Vector3.new(0, -60, 0)).Position.Y end
    "#;
    place.script(Side::Server, &checks(&format!("{code}{}", r#"
        local block, drill = Instance.new("Part"), Instance.new("Part")
        block.Size, block.Position, block.Anchored = Vector3.new(12, 4, 12), Vector3.new(0, 10, 0), true
        block.Color, drill.Color = Color3.new(1, 0, 0), Color3.new(0, 0, 1)
        drill.Shape, drill.Size, drill.CFrame = Enum.PartType.Cylinder, Vector3.new(10, 4, 4), CFrame.new(0, 10, 0) * CFrame.Angles(0, 0, math.pi / 2)
        block.Parent, drill.Parent = workspace, workspace
        local cut = block:SubtractAsync({ drill })
        eq("class", cut.ClassName, "UnionOperation")
        eq("held", cut.Parent, nil)
        near("size", cut.Size.X, 12, 0.01)
        block:Destroy()
        drill:Destroy()
        cut.Name, cut.Parent = "Cut", workspace
        near("solid", under(4), 12)
        eq("through", under(0) < -19, true)
        local GeometryService = game:GetService("GeometryService")
        local a, b = Instance.new("Part"), Instance.new("Part")
        a.Size, b.Size, b.Position = Vector3.one * 2, Vector3.one * 2, Vector3.new(0, 1, 0)
        near("both", GeometryService:UnionAsync(a, { b })[1].Size.Y, 3, 0.01)
        near("shared", GeometryService:IntersectAsync(a, { b })[1].Size.Y, 1, 0.01)
        b.Position = Vector3.new(0, 50, 0)
        eq("nothing", #GeometryService:IntersectAsync(a, { b }), 0)
        done()
    "#)));
    place.script(Side::Client, &checks(&format!("{code}{}", r#"
        workspace:WaitForChild("Cut")
        task.wait(0.1)
        near("solid", under(4), 12)
        eq("through", under(0) < -19, true)
        done()
    "#)));
    let mut game = Game::start(&place.scene, &place.project);
    (0..60).for_each(|_| game.step(1.0 / 60.0, Controls::default()));
    all_well(&game.server.world, "server");
    all_well(&game.world, "client");
}

/// Pictures and meshes scripts make, and where they're shown.
#[test]
fn scripts_draw_and_model() {
    check("editable", |_| {}, r#"
            local AssetService = game:GetService("AssetService")
            local image = AssetService:CreateEditableImage({ Size = Vector2.new(8, 8) })
            eq("size", image.Size, Vector2.new(8, 8))
            image:DrawRectangle(Vector2.zero, Vector2.new(8, 4), Color3.new(1, 0, 0), 0, Enum.ImageCombineType.Overwrite)
            local pixels = image:ReadPixelsBuffer(Vector2.new(0, 3), Vector2.new(1, 2))
            eq("length", buffer.len(pixels), 8)
            eq("red", buffer.readu8(pixels, 0), 255)
            eq("clear", buffer.readu8(pixels, 7), 0)
            buffer.writeu32(pixels, 4, 0xFF00FF00)
            image:WritePixelsBuffer(Vector2.new(0, 3), Vector2.new(1, 2), pixels)
            eq("green", buffer.readu8(image:ReadPixelsBuffer(Vector2.new(0, 4), Vector2.one), 1), 255)
            eq("outside", pcall(function() image:ReadPixelsBuffer(Vector2.new(7, 7), Vector2.new(2, 2)) end), false)
            local label = Instance.new("ImageLabel")
            label.ImageContent = Content.fromObject(image)
            eq("shown", label.ImageContent.Object, image)
            label.Image = "rbxassetid://12"
            eq("by address", label.ImageContent.Uri, "rbxassetid://12")

            local mesh = AssetService:CreateEditableMesh()
            local a, b, c = mesh:AddVertex(Vector3.zero), mesh:AddVertex(Vector3.new(4, 0, 0)), mesh:AddVertex(Vector3.new(0, 2, 0))
            local face = mesh:AddTriangle(a, b, c)
            eq("corners", #mesh:GetVertices(), 3)
            eq("of it", mesh:GetFaceVertices(face)[2], b)
            near("wide", mesh:GetSize().X, 4)
            local part = AssetService:CreateMeshPartAsync(Content.fromObject(mesh))
            near("part", part.Size.Y, 2)
            part.Anchored, part.Position = true, Vector3.new(0, 20, 0)
            part.Parent = workspace
            task.wait()
            local function ahead(x, y) return workspace:Raycast(Vector3.new(x, 20 + y, 5), Vector3.new(0, 0, -10)) end
            eq("hit", ahead(-1, -0.5).Instance, part)
            eq("missed", ahead(1.7, 0.7), nil)
            mesh:SetPosition(c, Vector3.new(4, 2, 0))
            task.wait(0.1)
            eq("now", ahead(1.7, 0.7).Instance, part)
            done()
    "#);
}

/// Two blocks held together come apart when they land hard, not while they're gently set down.
#[test]
fn joints_break_when_knocked() {
    let mut place = Place::new("breaking");
    place.part("Ground", "Part", Vec3::ZERO, Vec3::new(200.0, 1.0, 200.0));
    for (name, x, height) in [("High", 20.0, 60.0), ("Low", -20.0, 2.0)] {
        let at = Vec3::new(x, height, 0.0);
        let (a, b) = (place.loose(name, at, Vec3::splat(2.0)), place.loose("Lid", at + Vec3::Y * 2.0, Vec3::splat(2.0)));
        let middle = glam::Mat4::from_translation(at + Vec3::Y);
        let joint = place.constraint("RigidConstraint", (a, b), [middle, middle], serde_json::json!({ "DestructionEnabled": true, "DestructionForce": 20000.0 }));
        place.scene.get_mut(joint).unwrap().parent = Some(a);
    }
    let mut game = Game::start(&place.scene, &place.project);
    (0..180).for_each(|_| game.step(1.0 / 60.0, Controls::default()));
    let joints = |of: &str| {
        let w = &game.server.world.scene;
        let part = w.entities.iter().find(|e| e.name == of).unwrap().id;
        w.children(Some(part)).filter(|e| e.name == "RigidConstraint").count()
    };
    assert_eq!((joints("High"), joints("Low")), (0, 1));
}

/// What's kept between plays: values, their versions and metadata, lists, and what's ordered; and
/// what's only shared while playing.
#[test]
fn games_keep_things() {
    check("kept", |_| {}, r#"
        local Data = game:GetService("DataStoreService")
        local store = Data:GetDataStore("coins")
        eq("none", store:GetAsync("ana"), nil)
        local options = Instance.new("DataStoreSetOptions") -- (either way of making one)
        options = DataStoreSetOptions.new()
        options:SetMetadata({ from = "test" })
        store:SetAsync("ana", { gold = 5, at = { 1, 2 } }, { 12 }, options)
        local value, info = store:GetAsync("ana")
        eq("value", value.gold + value.at[2], 7)
        eq("metadata", info:GetMetadata().from, "test")
        eq("whose", info:GetUserIds()[1], 12)
        local new = store:UpdateAsync("ana", function(v, i) eq("told", i.Version, info.Version) v.gold += 1 return v, i:GetUserIds(), i:GetMetadata() end)
        eq("changed", new.gold, 6)
        eq("stopped", store:UpdateAsync("ana", function() return nil end), nil)
        eq("version", store:GetVersionAsync("ana", select(2, store:GetAsync("ana")).Version).gold, 6)
        for i = 1, 5 do store:SetAsync("k" .. i, i) end
        local pages, keys = store:ListKeysAsync("k", 2), 0
        while true do
            for _, key in pages:GetCurrentPage() do keys += 1 eq("key", key.KeyName:sub(1, 1), "k") end
            if pages.IsFinished then break end
            pages:AdvanceToNextPageAsync()
        end
        eq("keys", keys, 5)
        eq("removed", store:RemoveAsync("k1"), 1)
        eq("gone", store:GetAsync("k1"), nil)
        eq("counted", store:IncrementAsync("n", 3) + store:IncrementAsync("n"), 7)
        eq("stores", Data:ListDataStoresAsync():GetCurrentPage()[1].DataStoreName, "coins")
        eq("long key", pcall(function() store:SetAsync(string.rep("x", 60), 1) end), false)
        local top = Data:GetOrderedDataStore("top")
        for name, score in { ana = 3, bob = 9, cat = 5 } do top:SetAsync(name, score) end
        local page = top:GetSortedAsync(false, 2, 4):GetCurrentPage()
        eq("first", page[1].key .. page[2].key .. #page, "bobcat2")

        local Memory = game:GetService("MemoryStoreService")
        local map = Memory:GetSortedMap("live")
        for i, name in { "c", "a", "b" } do map:SetAsync(name, i, 60, 10 - i) end
        local range = map:GetRangeAsync(Enum.SortDirection.Ascending, 2)
        eq("sorted", range[1].key .. range[2].key, "ba")
        eq("after", map:GetRangeAsync(Enum.SortDirection.Ascending, 5, { sortKey = 8 })[1].key, "c")
        local queue = Memory:GetQueue("wait", 30)
        queue:AddAsync("one", 60) queue:AddAsync("two", 60, 5)
        local got, read = queue:ReadAsync(1, false, 0)
        eq("by priority", got[1], "two")
        eq("out of sight", queue:GetSizeAsync(true), 1)
        queue:RemoveAsync(read)
        eq("left", queue:GetSizeAsync(), 1)

        local Messages = game:GetService("MessagingService")
        local heard
        Messages:SubscribeAsync("news", function(m) heard = m.Data.text end)
        Messages:PublishAsync("news", { text = "hi" })
        task.wait(0.2)
        eq("heard", heard, "hi")

        local Badges = game:GetService("BadgeService")
        eq("awarded", Badges:AwardBadge(5, 77), true)
        eq("again", Badges:AwardBadge(5, 77), false)
        eq("has", Badges:UserHasBadgeAsync(5, 77), true)

        local Players = game:GetService("Players")
        Players:BanAsync({ UserIds = { 99 }, Duration = 60, DisplayReason = "cheating", PrivateReason = "" })
        eq("history", Players:GetBanHistoryAsync(99):GetCurrentPage()[1].DisplayReason, "cheating")

        local ok, why = pcall(function() game:GetService("HttpService"):GetAsync("https://example.com/x") end)
        eq("not allowed", (why:find("may not ask example.com")) ~= nil, true)
        done()
    "#);
}

/// Someone banned can't come in; a script sends a player to another place, with what they carry.
#[test]
fn players_are_sent_and_kept_out() {
    let mut place = Place::new("sent");
    std::fs::write(place.project.join("project.json"), r#"{ "places": { "42": "scenes/lobby.wscene" }, "max_players": 7 }"#).unwrap();
    place.script(Side::Server, r#"
        game.Players.PlayerAdded:Connect(function(player)
            print("came with", (player:GetJoinData().TeleportData or {}).level, player:IsFriendsWith(8))
            task.wait(0.2)
            local code = game:GetService("TeleportService"):ReserveServer(42)
            local options = Instance.new("TeleportOptions")
            options.ReservedServerAccessCode = code
            options:SetTeleportData({ level = 3 })
            game:GetService("TeleportService"):TeleportAsync(42, { player }, options)
            game.Players:BanAsync({ UserIds = { 1234 }, Duration = -1, DisplayReason = "no" })
        end)
    "#);
    place.script(Side::Client, r#"print("here", game.Players.MaxPlayers, game.PlaceId)"#);
    let mut game = Game::start(&place.scene, &place.project);
    let mut going = Vec::new();
    for _ in 0..40 {
        game.step(1.0 / 60.0, Controls::default());
        going.extend(game.server.take_going());
    }
    assert_eq!(said(&game.server.world, "came with"), ["came with nil false"]);
    let [(_, to)] = &going[..] else { panic!("{going:?} {:#?}", game.server.world.logs.iter().map(|l| &l.text).collect::<Vec<_>>()) };
    assert_eq!((to.place.as_str(), to.code.len()), ("scenes/lobby.wscene", 64));
    //they arrive at the next server with what they were given
    let mut next = Game::start(&place.scene, &place.project);
    (0..5).for_each(|_| next.step(1.0 / 60.0, Controls::default()));
    assert_eq!(said(&next.server.world, "came with"), ["came with 3 false"]);
    //(the one who's banned, by the name that makes that UserId)
    crate::kept::put(&crate::kept::of(&next.server.world.saves), crate::kept::BANS, &net::user_id("Bad").to_string(), serde_json::json!({ "reason": "no" }), Default::default(), None, None).unwrap();
    let refused = next.server.join("Bad", net::PROTOCOL, net::fingerprint(&place.scene)).err().unwrap();
    assert_eq!(refused, "You're banned from this game: no");
}

/// Bytes cross the network as they are; a client can't flood the server with calls, nor (where
/// it's checked) get about faster than it could walk.
#[test]
fn clients_are_held_to_limits() {
    let mut place = Place::new("limits");
    std::fs::write(place.project.join("project.json"), r#"{ "check_movement": true }"#).unwrap();
    place.part("Ground", "Part", Vec3::ZERO, Vec3::new(900.0, 1.0, 900.0));
    let storage = place.add("ReplicatedStorage", "ReplicatedStorage", None);
    place.add("Bytes", "UnreliableRemoteEvent", Some(storage));
    place.add("Many", "RemoteEvent", Some(storage));
    place.script(Side::Server, r#"
        local storage, count = game.ReplicatedStorage, 0
        storage.Bytes.OnServerEvent:Connect(function(_, b, s) print("bytes", buffer.readu32(b, 0), #s, s:byte(2)) end)
        storage.Many.OnServerEvent:Connect(function() count += 1 end)
        task.delay(0.8, function() print("calls", count) end)
        task.delay(3.5, function()
            local root = workspace.Ana.HumanoidRootPart
            print("near", root.Position.Magnitude < 150)
            root.CFrame = CFrame.new(300, 5, 0)
            task.wait(2)
            print("moved", root.Position.X > 250)
        end)
    "#);
    place.script(Side::Client, r#"
        local storage = game.ReplicatedStorage
        local b = buffer.create(4)
        buffer.writeu32(b, 0, 4000000001)
        storage.Bytes:FireServer(b, "a\xff\0b")
        for i = 1, 900 do storage.Many:FireServer(i) end
        task.delay(1.5, function() workspace.Ana.HumanoidRootPart.CFrame = CFrame.new(400, 5, 0) end)
    "#);
    let mut game = Game::start(&place.scene, &place.project);
    (0..380).for_each(|_| game.step(1.0 / 60.0, Controls::default()));
    let world = &game.server.world;
    assert_eq!([said(world, "bytes"), said(world, "calls"), said(world, "near"), said(world, "moved")].concat(), ["bytes 4000000001 4 255", "calls 499", "near true", "moved true"], "{:#?}", world.logs.iter().map(|l| &l.text).collect::<Vec<_>>());
    assert_eq!(said(world, "Ana called remotes").len(), 1);
}

/// What the server does to the light reaches players; effects can be made, changed and ended.
#[test]
fn scripts_light_the_place() {
    let mut place = Place::new("light");
    let lighting = place.add("Lighting", "Lighting", None);
    place.script(Side::Server, r#"
        local Lighting = game:GetService("Lighting")
        task.delay(0.2, function()
            Lighting.ClockTime = 3
            Lighting.FogColor = Color3.new(1, 0, 0)
            local tint = Instance.new("ColorCorrectionEffect", Lighting)
            tint.TintColor = Color3.new(0, 1, 0)
            local blur = Instance.new("BlurEffect", Lighting)
            blur.Size = 12
            task.wait(0.5)
            tint.Saturation = -1
            blur.Enabled = false
        end)
    "#);
    let _ = lighting;
    let mut game = Game::start(&place.scene, &place.project);
    (0..30).for_each(|_| game.step(1.0 / 60.0, Controls::default()));
    let s = &game.world.scene.settings;
    assert_eq!((s.time_of_day, s.fog_color, s.tint, s.depth_of_field, s.near_blur), (3.0, Some(Vec3::X), Vec3::Y, true, 0.5));
    (0..40).for_each(|_| game.step(1.0 / 60.0, Controls::default()));
    let s = &game.world.scene.settings;
    assert_eq!((s.saturation, s.depth_of_field), (0.0, false));
}

/// Tags, the log, dates, actors, shared tables and translations.
#[test]
fn script_services_work() {
    check("services", |_| {}, r#"
        local Tags = game:GetService("CollectionService")
        local came, went = {}, 0
        Tags:GetInstanceAddedSignal("coin"):Connect(function(p) table.insert(came, p.Name) end)
        Tags:GetInstanceRemovedSignal("coin"):Connect(function() went += 1 end)
        local model = Instance.new("Model")
        local coin = Instance.new("Part") coin.Name = "Coin" coin.Parent = model
        coin:AddTag("coin")
        eq("not yet in the game", #came, 0)
        model.Parent = workspace
        eq("in the game", came[1], "Coin")
        eq("every tag", table.find(Tags:GetAllTags(), "coin") ~= nil, true)
        Tags:RemoveTag(coin, "coin") coin:AddTag("coin")
        eq("taken off and put on", #came + went, 3)
        model:Destroy()
        eq("gone", went, 2)

        local Log = game:GetService("LogService")
        local heard
        Log.MessageOut:Connect(function(text, kind) heard = text .. kind.Name print("more") end)
        print("hello")
        eq("log", heard, "helloMessageOutput")
        eq("history", Log:GetLogHistory()[#Log:GetLogHistory()].message, "more")

        local d = DateTime.fromUniversalTime(2024, 2, 29, 13, 5, 9)
        eq("iso", d:ToIsoDate(), "2024-02-29T13:05:09Z")
        eq("format", d:FormatUniversalTime("YYYY/M/D h:mm a", "en-us"), "2024/2/29 1:05 pm")
        eq("parsed", DateTime.fromIsoDate("2024-02-29T13:05:09Z"), d)
        eq("local", DateTime.fromLocalTime(2024, 2, 29, 13).UnixTimestamp, os.time() and DateTime.fromLocalTime(2024, 2, 29, 13).UnixTimestamp)

        local actor = Instance.new("Actor", workspace)
        local got
        actor:BindToMessage("go", function(n) got = n end)
        actor:SendMessage("go", 4)
        task.wait(0.1)
        eq("actor", got, 4)
        local shared = SharedTable.new({ n = 1, inner = { 2 } })
        SharedTable.increment(shared, "n", 5)
        eq("shared", shared.n + shared.inner[1], 8)

        local words = Instance.new("LocalizationTable", game:GetService("LocalizationService"))
        words:SetEntries({ { Key = "Hi", Source = "Hello", Values = { fr = "Bonjour {name}" } } })
        eq("key", words:GetTranslator("fr-ca"):FormatByKey("Hi", { name = "Ana" }), "Bonjour Ana")
        eq("source", words:GetTranslator("fr"):Translate(game, "Hello"), "Bonjour {name}")
        done()
    "#);
}

/// A Dialog's bubble opens it, its choices answer, and the server hears which was chosen.
#[test]
fn characters_can_be_talked_to() {
    let mut place = Place::new("dialog");
    place.add("Camera", "Camera", None);
    place.part("Ground", "Part", Vec3::new(0.0, -0.5, 0.0), Vec3::new(100.0, 1.0, 100.0));
    let head = place.part("Head", "Part", Vec3::new(0.0, 5.0, -6.0), Vec3::splat(2.0));
    place.scene.get_mut(head).unwrap().roblox.as_mut().unwrap().anchored = true;
    place.script(Side::Server, &checks(r#"
        local dialog = Instance.new("Dialog", workspace:WaitForChild("Head"))
        dialog.Name, dialog.InitialPrompt = "Talk", "Hello!"
        local yes = Instance.new("DialogChoice", dialog)
        yes.UserDialog, yes.ResponseDialog = "Yes", "Good."
        local player, choice = dialog.DialogChoiceSelected:Wait()
        eq("who and what", player.Name .. choice.UserDialog, "AnaYes")
        done()
    "#));
    place.script(Side::Client, &checks(r#"
        local gui = game.Players.LocalPlayer:WaitForChild("PlayerGui")
        local at = workspace:FindFirstChild("At") or Instance.new("StringValue", workspace)
        at.Name = "At"
        local function click(b)
            -- (a billboard's own things are placed within it)
            local middle = if b.Text == "..." then Vector2.new(400, 257) else b.AbsolutePosition + b.AbsoluteSize / 2 + game:GetService("GuiService"):GetGuiInset()
            at.Value = `{middle.X} {middle.Y}`
            task.wait(0.2)
            at.Value = ""
            task.wait(0.2)
        end
        local function named(text)
            for _ = 1, 100 do
                for _, d in gui:GetDescendants() do if d:IsA("TextButton") and d.Text == text then return d end end
                task.wait(0.02)
            end
            error("no button " .. text)
        end
        task.wait(0.3)
        click(named("..."))
        named("Hello!")
        click(named("Yes"))
        named("Good.")
        click(named("(close)"))
        named("...")
        done()
    "#));
    let mut game = Game::start(&place.scene, &place.project);
    let mut was = false;
    for _ in 0..400 {
        let w = &mut game.world;
        let at = w.scene.entities.iter().find(|e| e.name == "At").and_then(|e| e.roblox.as_ref()?.props.get("Value").cloned());
        let at: Vec<f32> = at.as_ref().and_then(|v| v.as_str()).unwrap_or_default().split(' ').filter_map(|n| n.parse().ok()).collect();
        let held = at.len() == 2;
        w.input.view = Vec2::new(800.0, 600.0);
        if held {
            w.input.mouse = Vec2::new(at[0], at[1]);
        }
        (w.input.mouse_pressed[0], w.input.mouse_held[0]) = (held && !was, held);
        was = held;
        w.camera = crate::gui_cmds::CameraInfo { position: Vec3::new(0.0, 6.0, 10.0), forward: Vec3::NEG_Z, up: Vec3::Y, view: w.input.view, ..w.camera };
        w.camera_scripted = true;
        game.step(1.0 / 60.0, Controls::default());
    }
    all_well(&game.world, "client");
    all_well(&game.server.world, "server");
}

/// What real places ask for while they start: the controls, the bar at the top, modules of
/// types alone, and things a service hasn't got.
#[test]
fn places_start_as_on_roblox() {
    let mut place = Place::new("starts");
    place.part("Ground", "Part", Vec3::new(0.0, -0.5, 0.0), Vec3::new(400.0, 1.0, 400.0));
    place.add("Camera", "Camera", None);
    place.script(Side::Client, &checks(r#"
        local me = game.Players.LocalPlayer
        local controls = require(me:WaitForChild("PlayerScripts"):WaitForChild("PlayerModule")):GetControls()
        me.CharacterAdded:Wait()
        task.wait(0.5)
        local root = me.Character.HumanoidRootPart
        eq("pressed", controls:GetMoveVector(), Vector3.new(0, 0, -1))
        controls:Disable()
        task.wait(0.3)
        local at = root.Position
        task.wait(0.3)
        eq("still", (root.Position - at).Magnitude < 0.5, true)
        controls:Enable()
        task.wait(0.5)
        eq("walks", (root.Position - at).Magnitude > 3, true)
        local gui = game:GetService("GuiService")
        eq("bar", gui.TopbarInset.Max.Y, gui:GetGuiInset().Y)
        eq("queue", game:GetService("ContentProvider").RequestQueueSize, 0)
        eq("nothing", game.ReplicatedStorage.Nothing, nil)
        eq("quality", UserSettings().GameSettings.SavedQualityLevel.Value >= 0, true)
        done()
    "#));
    let mut game = Game::start(&place.scene, &place.project);
    for _ in 0..200 {
        let key = crate::names::key("w").unwrap().0 as usize;
        game.world.input.held[key] = true;
        let controls = Controls::read(&game.world.input, &game.world.asked, false, 1.0 / 60.0);
        game.step(1.0 / 60.0, controls);
    }
    all_well(&game.world, "client");
}

/// Scripts of the StarterPlayer run where Roblox puts them: in the player, and in each new
/// character; GUIs start afresh with it.
#[test]
fn characters_get_their_scripts() {
    let mut place = Place::new("own_scripts");
    place.part("Ground", "Part", Vec3::new(0.0, -0.5, 0.0), Vec3::new(100.0, 1.0, 100.0));
    let player = place.scene.entities.iter().find(|e| e.name == "StarterPlayer").map(|e| e.id);
    let player = player.unwrap_or_else(|| place.add("StarterPlayer", "StarterPlayer", None));
    let gui = place.add("StarterGui", "StarterGui", None);
    let mut put = |class: &str, parent, code: &str| {
        let at = place.scene.entities.iter().find(|e| e.name == class).map(|e| e.id);
        let at = at.unwrap_or_else(|| place.add(class, class, Some(parent)));
        let script = place.script(Side::Client, code);
        std::fs::write(place.project.join(format!("{class}.client.luau")), code).unwrap();
        let e = place.scene.get_mut(script).unwrap();
        e.parent = Some(at);
        e.roblox.as_mut().unwrap().source = Some(format!("{class}.client.luau"));
    };
    put("StarterPlayerScripts", player, r#"print("player", script.Parent.Name, script.Parent.Parent.Name)"#);
    put("StarterCharacterScripts", player, r#"
        print("character", script.Parent.Name, script.Parent:WaitForChild("Humanoid").Health)
        task.wait(0.5)
        if not workspace:GetAttribute("Died") then
            workspace:SetAttribute("Died", true)
            script.Parent.Humanoid.Health = 0
        end
    "#);
    put("ScreenGui", gui, r#"print("gui", script.Parent.Parent.Name)"#);
    let mut game = Game::start(&place.scene, &place.project);
    (0..600).for_each(|_| game.step(1.0 / 60.0, Controls::default()));
    let count = |what: &str| said(&game.world, what).len();
    assert_eq!(said(&game.world, "player"), ["player PlayerScripts Ana"]);
    assert_eq!((said(&game.world, "character")[0].as_str(), count("character"), count("gui")), ("character Ana 100", 2, 2), "{:?}", said(&game.world, ""));
}

#[test]
fn names_can_be_numbers() {
    check("number-names", |_| {}, r#"
        local f = Instance.new("Folder")
        f.Name = 193442604
        f.Parent = workspace
        eq("name", f.Name, "193442604")
        eq("by a number", workspace:WaitForChild(193442604, 1), f)
        eq("found", workspace:FindFirstChild(193442604), f)
        eq("a clone's", f:Clone().Name, "193442604")
        done()
    "#);
}

#[test]
fn where_parts_are_is_kept_up() {
    use crate::scene::{Entity, RobloxData};
    let thing = |class: &str, parent, x: f32| {
        let shape = if class == "Part" { crate::scene::Shape::Primitive("cube".into()) } else { crate::scene::Shape::None };
        let mut e = Entity { name: class.into(), shape, parent, roblox: Some(RobloxData { class: class.into(), ..Default::default() }), ..Default::default() };
        e.transform.position.x = x;
        e
    };
    let mut world = crate::scripting::World::new(Default::default(), std::env::temp_dir());
    let scene = &mut world.scene;
    let models: Vec<_> = (0..3).map(|i| scene.add(thing("Model", None, i as f32 * 40.0))).collect();
    let parts: Vec<_> = (0..90).map(|i| scene.add(thing("Part", Some(models[i % 3]), i as f32))).collect();
    let near = |w: &crate::scripting::World, x: f32| {
        let zone = crate::scripting::queries::Zone::Ball(glam::Vec3::X * x, 3.0);
        let mut found = crate::scripting::queries::inside(w, &zone, &Default::default());
        found.sort();
        found
    };
    for step in 0..60 {
        let scene = &mut world.scene;
        let (part, model) = (parts[step * 7 % 90], models[step % 3]);
        match step % 6 {
            0 => scene.get_mut(model).unwrap().transform.position.x += 13.0,
            1 => if let Some(e) = scene.get_mut(part) { e.parent = Some(model) },
            2 => scene.remove(part),
            3 => if let Some(t) = scene.place_mut(part) { t.position.x -= 25.0 },
            4 => { scene.add(thing("Part", Some(model), step as f32)); }
            _ => scene.get_mut(model).unwrap().active ^= true,
        }
        let fresh = crate::scripting::World::new(world.scene.clone(), std::env::temp_dir());
        for x in (-30..200).step_by(5) {
            assert_eq!(near(&world, x as f32), near(&fresh, x as f32), "step {step} at {x}");
        }
    }
}

/// Where the game says so, a player's character is the newer kind, with fifteen parts.
#[test]
fn players_are_r15_where_the_game_says() {
    let mut place = Place::new("r15");
    place.part("Ground", "Part", Vec3::new(0.0, -0.5, 0.0), Vec3::new(200.0, 1.0, 200.0));
    let starter = place.scene.entities.iter().find(|e| e.name == "StarterPlayer").unwrap().id;
    place.set(starter, "GameSettingsAvatar", json!({ "t": "Enum", "e": "GameAvatarType", "v": "R15" }));
    place.script(Side::Server, &checks(r#"
        local tool = Instance.new("Tool")
        tool.Name = "Sword"
        local handle = Instance.new("Part", tool)
        handle.Name, handle.Size = "Handle", Vector3.new(1, 1, 4)
        tool.Parent = game:GetService("StarterPack")
        local player = game.Players.PlayerAdded:Wait()
        local character = player.Character
        eq("rig", character.Humanoid.RigType, Enum.HumanoidRigType.R15)
        near("hips", character.Humanoid.HipHeight, 2)
        eq("not the older kind", character:FindFirstChild("Torso") or character:FindFirstChild("Right Arm"), nil)
        local names = { "LowerTorso", "UpperTorso", "Head", "LeftUpperArm", "LeftLowerArm", "LeftHand", "RightUpperArm", "RightLowerArm", "RightHand",
            "LeftUpperLeg", "LeftLowerLeg", "LeftFoot", "RightUpperLeg", "RightLowerLeg", "RightFoot" }
        local joints = 0
        for _, name in names do
            local joint = character[name]:FindFirstChildOfClass("Motor6D")
            eq(name, joint.Part1, character[name])
            -- (every part's where its joint has it)
            local at = character.HumanoidRootPart.CFrame
            local chain = { joint }
            while chain[1].Part0 ~= character.HumanoidRootPart do table.insert(chain, 1, chain[1].Part0:FindFirstChildOfClass("Motor6D")) end
            for _, j in chain do at *= j.C0 * j.C1:Inverse() end
            near(name .. " is joined", (at.Position - character[name].Position).Magnitude < 0.2 and 1 or 0, 1)
            eq(name .. "'s own end", character[name]:FindFirstChild(joint.Name .. "RigAttachment") ~= nil, true)
            joints += 1
        end
        eq("joints", joints, 15)
        near("grip", (character.RightHand.RightGripAttachment.WorldPosition - character.RightHand.Position).Magnitude, 0.15)
        eq("limb", character.Humanoid:GetLimb(character.LeftFoot), Enum.Limb.LeftLeg)
        local model = game.Players:CreateHumanoidModelFromDescription(Instance.new("HumanoidDescription"), Enum.HumanoidRigType.R15)
        eq("a model", model.PrimaryPart == model.HumanoidRootPart and model.LeftFoot:IsA("BasePart"), true)
        done()
    "#));
    place.script(Side::Client, &checks(r#"
        local player = game.Players.LocalPlayer
        local character = player.Character
        local humanoid = character:WaitForChild("Humanoid")
        local arm, hand, low = character:WaitForChild("RightUpperArm"), character:WaitForChild("RightHand"), character:WaitForChild("LeftLowerLeg")
        task.wait(0.3)
        -- walking swings them
        local most = 0
        for i = 1, 30 do task.wait() most = math.max(most, math.abs(low.CFrame.UpVector:Dot(character.HumanoidRootPart.CFrame.LookVector))) end
        eq("the legs swing", most > 0.3, true)
        -- a tool's in the hand
        humanoid:EquipTool(player.Backpack:WaitForChild("Sword"))
        local sword = character:WaitForChild("Sword")
        task.wait(1)
        local off = (sword.Handle.Position - hand.CFrame * Vector3.new(0, -0.15, 0)).Magnitude
        eq("held", off < 0.2 or off, true)
        eq("by its grip", hand:FindFirstChild("RightGrip") ~= nil, true)
        humanoid:UnequipTools()
        task.wait(0.7)
        eq("let go", hand:FindFirstChild("RightGrip"), nil)
        -- an animation made for R15 moves the arm's parts, and one for R6 does too
        local animation = Instance.new("Animation")
        animation.AnimationId = "rbxassetid://507770677"
        local track = humanoid:WaitForChild("Animator"):LoadAnimation(animation)
        track.Looped = true
        track:Play()
        task.wait(0.5)
        eq("cheers", arm.CFrame.UpVector.Y < -0.5 or arm.CFrame.UpVector.Y, true)
        near("the hand stays on", (hand.Position - arm.Position).Magnitude < 1.6 and 1 or 0, 1)
        track:Stop()
        -- scripts turn its joints
        character.UpperTorso.Waist.C0 *= CFrame.Angles(0, 1, 0)
        task.wait(0.4)
        near("the waist turns", math.abs(character.UpperTorso.CFrame.LookVector:Dot(character.LowerTorso.CFrame.LookVector)), math.cos(1))
        done()
    "#));
    let mut game = Game::start(&place.scene, &place.project);
    for i in 0..260 {
        game.step(1.0 / 60.0, Controls { walk: glam::Vec2::Y * (i < 60) as u8 as f32, ..Default::default() });
    }
    all_well(&game.server.world, "server");
    all_well(&game.world, "client");
}

/// Scripts make characters bigger, by their Humanoid's values or the model's scale; and an
/// IKControl puts a hand on something.
#[test]
fn characters_grow_and_reach() {
    let mut place = Place::new("growing");
    place.part("Ground", "Part", Vec3::new(0.0, -0.5, 0.0), Vec3::new(200.0, 1.0, 200.0));
    let starter = place.scene.entities.iter().find(|e| e.name == "StarterPlayer").unwrap().id;
    place.set(starter, "GameSettingsAvatar", json!({ "t": "Enum", "e": "GameAvatarType", "v": "R15" }));
    place.script(Side::Server, &checks(r#"
        local player = game.Players.PlayerAdded:Wait()
        local character = player.Character
        local humanoid = character.Humanoid
        task.wait(1)
        eq("usual", math.abs(character.HumanoidRootPart.Position.Y - 3) < 0.15, true)
        humanoid.BodyHeightScale.Value = 2
        humanoid.HeadScale.Value = 1.5
        task.wait(0.5)
        eq("stands on its feet", math.abs(character.HumanoidRootPart.Position.Y - 6) < 0.15, true)
        eq("foot", math.abs(character.LeftFoot.Position.Y - 0.3) < 0.15, true)
        near("leg", character.LeftUpperLeg.Size.Y, 1.217 * 2)
        near("width", character.LeftUpperLeg.Size.X, 1)
        near("head", character.Head.Size.Y, 1.2 * 1.5)
        near("hips", humanoid.HipHeight, 4)
        near("joint", character.LeftUpperLeg.LeftHip.C1.Position.Y, 0.842)
        -- its face, and what's asked about big maps and voices
        local face = character.Head:WaitForChild("FaceControls")
        eq("calm", face.JawDrop, 0)
        face.JawDrop = 0.5
        eq("surprised", face.JawDrop, 0.5)
        player:RequestStreamAroundAsync(Vector3.zero)
        eq("streams", workspace.StreamingTargetRadius, 1024)
        eq("a model's", character.ModelStreamingMode, Enum.ModelStreamingMode.Default)
        eq("focus", player.ReplicationFocus, nil)
        eq("voice", game:GetService("VoiceChatService"):IsVoiceEnabledForUserIdAsync(player.UserId), false)
        -- a layered shirt doesn't hang round the stickman
        local shirt, handle = Instance.new("Accessory"), Instance.new("MeshPart")
        handle.Name, handle.Parent = "Handle", shirt
        Instance.new("WrapLayer", handle)
        humanoid:AddAccessory(shirt)
        eq("not shown", handle.Transparency, 1)
        shirt:Destroy()
        -- smaller, all of it
        humanoid.BodyHeightScale.Value = 1
        humanoid.HeadScale.Value = 1
        character:ScaleTo(0.5)
        task.wait(0.5)
        near("small", character.HumanoidRootPart.Position.Y, 1.5)
        near("small parts", character.Head.Size.X, 1.25 / 2)
        near("scale", character:GetScale(), 0.5)
        character:PivotTo(CFrame.new(20, 1.5, 0))
        task.wait(0.5)
        near("moved", character.HumanoidRootPart.Position.X, 20)
        near("still on its feet", character.HumanoidRootPart.Position.Y, 1.5)
        character:ScaleTo(1)
        local control = Instance.new("IKControl")
        eq("type", control.Type, Enum.IKControlType.Transform)
        local target = Instance.new("Part", workspace)
        target.Name, target.Anchored, target.CanCollide, target.Size = "Target", true, false, Vector3.one
        target.CFrame = character.UpperTorso.CFrame * CFrame.new(1.3, 0.8, -1.2)
        control.Type = Enum.IKControlType.Position
        control.ChainRoot, control.EndEffector, control.Target = character.RightUpperArm, character.RightHand, target
        control.Parent = humanoid
        -- and someone else's, with its hand turned as the target is
        local other = game.Players:CreateHumanoidModelFromDescription(Instance.new("HumanoidDescription"), Enum.HumanoidRigType.R15)
        other.Name, other.Parent = "Other", workspace
        other:PivotTo(CFrame.new(0, 3, 30))
        other.HumanoidRootPart.Anchored = true
        other.Humanoid.BodyHeightScale.Value = 1.5
        local held = control:Clone()
        held.Type, held.ChainRoot, held.EndEffector = Enum.IKControlType.Transform, other.LeftUpperArm, other.LeftHand
        held.Target = target:Clone()
        held.Target.CFrame = other.UpperTorso.CFrame * CFrame.new(-1.2, 0.9, -1) * CFrame.Angles(1, 0, 0)
        held.Target.Name, held.Target.Parent, held.Parent = "Target2", workspace, other.Humanoid
        done()
    "#));
    place.script(Side::Client, &checks(r#"
        local character = game.Players.LocalPlayer.Character
        local target = workspace:WaitForChild("Target", 20)
        task.wait(1)
        local hand, arm, low = character.RightHand, character.RightUpperArm, character.RightLowerArm
        near("the hand's there", (hand.Position - target.Position).Magnitude < 0.05 and 1 or (hand.Position - target.Position).Magnitude, 1)
        near("the elbow's bent", arm.CFrame.UpVector:Dot(low.CFrame.UpVector) < 0.95 and 1 or 0, 1)
        local elbow = (arm.CFrame * Vector3.new(0, -0.334, 0) - low.CFrame * Vector3.new(0, 0.259, 0)).Magnitude
        near("the elbow holds", elbow, 0)
        local other, goal = workspace:WaitForChild("Other"), workspace:WaitForChild("Target2")
        near("another's hand", (other.LeftHand.Position - goal.Position).Magnitude < 0.05 and 1 or (other.LeftHand.Position - goal.Position).Magnitude, 1)
        near("turned", other.LeftHand.CFrame.UpVector:Dot(goal.CFrame.UpVector), 1)
        done()
    "#));
    let mut game = Game::start(&place.scene, &place.project);
    for _ in 0..400 {
        game.step(1.0 / 60.0, Controls::default());
    }
    all_well(&game.server.world, "server");
    all_well(&game.world, "client");
}

/// Ranks in groups are as Game Settings has them; friends on a server are a party; and players
/// have pictures.
#[test]
fn groups_parties_and_portraits() {
    let mut place = Place::new("ranks");
    place.script(Side::Server, &checks(r#"
        local player = game.Players.PlayerAdded:Wait()
        local name = player.Name
        eq("in", player:IsInGroup(777001), true)
        eq("rank", player:GetRankInGroup(777001), 100)
        eq("role", player:GetRoleInGroup(777001), "Admin")
        eq("not in", player:IsInGroup(777002), false)
        eq("guest", player:GetRoleInGroupAsync(777002), "Guest")
        local service = game:GetService("GroupService")
        eq("group", service:GetGroupInfoAsync(777001).Name, "Makers")
        eq("owner", service:GetGroupInfoAsync(777001).Owner.Name, "Zed")
        local groups = service:GetGroupsAsync(player.UserId)
        eq("groups", #groups == 1 and groups[1].Rank, 100)
        eq("alone", player.PartyId, "")
        eq("nobody", #game:GetService("SocialService"):GetPlayersByPartyId(""), 0)
        local picture, ready = game.Players:GetUserThumbnailAsync(player.UserId, Enum.ThumbnailType.HeadShot, Enum.ThumbnailSize.Size180x180)
        eq("picture", ready and picture:sub(1, 33), "rbxthumb://type=AvatarHeadShot&id")
        local other = game.Players.PlayerAdded:Wait()
        task.wait()
        eq("a party", player.PartyId ~= "" and player.PartyId, other.PartyId)
        eq("in it", #game:GetService("SocialService"):GetPlayersByPartyId(player.PartyId), 2)
        done()
    "#));
    place.script(Side::Client, &checks(r#"
        eq("the same here", game.Players.LocalPlayer:GetRankInGroup(777001), 100)
        done()
    "#));
    let mut game = Game::start(&place.scene, &place.project);
    let name = game.world.me().unwrap().name.clone();
    let groups = vec![crate::project::Group { number: "777001".into(), name: "Makers".into(), members: format!("Ben 10, {name} 100"), roles: "Admin 100, Member 10".into() }];
    for here in [&mut game.server.world.here, &mut game.world.here] {
        (here.groups, here.maker) = (groups.clone(), "Zed".into());
    }
    for i in 0..60 {
        if i == 40 {
            let kept = crate::kept::of(&game.server.world.saves);
            let friends = json!([{ "name": name, "id": crate::scripting::net::user_id(&name), "game": "", "server": "" }]);
            crate::kept::put(&kept, crate::kept::FRIENDS, &crate::scripting::net::user_id("Ben").to_string(), friends, json!({}), None, None).unwrap();
            game.server.join("Ben", crate::scripting::net::PROTOCOL, crate::scripting::net::fingerprint(&place.scene)).unwrap();
        }
        game.step(1.0 / 60.0, Controls::default());
    }
    all_well(&game.server.world, "server");
    all_well(&game.world, "client");
}

/// A place's own StarterCharacter says which kind its characters are, whatever the setting.
#[test]
fn a_starter_character_says_the_kind() {
    let mut place = Place::new("starter-character");
    assert!(crate::skeleton::r6(&place.scene), "nothing's said");
    let starter = place.scene.entities.iter().find(|e| e.name == "StarterPlayer").unwrap().id;
    place.set(starter, "GameSettingsAvatar", json!({ "t": "Enum", "e": "GameAvatarType", "v": "PlayerChoice" }));
    assert!(!crate::skeleton::r6(&place.scene), "players choose");
    let own = place.add("StarterCharacter", "Model", Some(starter));
    place.add("Torso", "Part", Some(own));
    assert!(crate::skeleton::r6(&place.scene), "it has a Torso");
}

/// Animations and scripts move Bones.
#[test]
fn bones_are_animated() {
    let mut place = Place::new("bones");
    let model = place.add("Monster", "Model", Some(place.workspace));
    let body = place.part("Body", "MeshPart", Vec3::new(0.0, 10.0, 0.0), Vec3::new(2.0, 4.0, 2.0));
    place.scene.get_mut(body).unwrap().parent = Some(model);
    let controller = place.add("AnimationController", "AnimationController", Some(model));
    place.add("Animator", "Animator", Some(controller));
    let arm = place.add("Arm", "Bone", Some(body));
    place.scene.get_mut(arm).unwrap().transform.position = Vec3::new(1.0, 1.0, 0.0);
    let hand = place.add("Hand", "Bone", Some(arm));
    place.scene.get_mut(hand).unwrap().transform.position = Vec3::new(2.0, 0.0, 0.0);
    place.script(Side::Client, &checks(r#"
        local monster = workspace:WaitForChild("Monster")
        local arm = monster.Body.Arm
        local hand = arm.Hand
        near("measured from the part, not its size", (hand.WorldPosition - Vector3.new(3, 11, 0)).Magnitude, 0)
        eq("at rest", arm.Transform, CFrame.identity)
        local sequence = Instance.new("KeyframeSequence")
        for _, t in { 0, 1 } do
            local key = Instance.new("Keyframe", sequence)
            key.Time = t
            local pose = Instance.new("Pose", key)
            pose.Name, pose.CFrame = "Arm", CFrame.Angles(0, 0, math.pi / 2)
        end
        local animation = Instance.new("Animation")
        animation.AnimationId = game:GetService("KeyframeSequenceProvider"):RegisterKeyframeSequence(sequence)
        local track = monster.AnimationController.Animator:LoadAnimation(animation)
        track.Looped = true
        track:Play(0)
        task.wait(0.2)
        near("raised", (hand.TransformedWorldCFrame.Position - Vector3.new(1, 13, 0)).Magnitude, 0)
        near("its CFrame stays", (hand.WorldPosition - Vector3.new(3, 11, 0)).Magnitude, 0)
        hand.Transform = CFrame.new(0, 1, 0)
        near("a script's", (hand.TransformedWorldCFrame.Position - Vector3.new(0, 13, 0)).Magnitude, 0)
        track:Stop(0)
        task.wait(0.3)
        eq("back", arm.Transform, CFrame.identity)
        done()
    "#));
    let mut game = Game::start(&place.scene, &place.project);
    for _ in 0..50 {
        game.step(1.0 / 60.0, Controls::default());
    }
    all_well(&game.world, "client");
}
