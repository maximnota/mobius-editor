//! Playing over the network: a game server that players join (`ServerHost`), and a client's
//! link to one (`RemoteLink`). The game itself is in `scripting::host`; this only carries its
//! messages (as MessagePack in WebSocket messages, see `transport` and `net::encode`).
//!
//! The players' machines do the heavy work (drawing, sound, physics, their own characters); the
//! server only runs the game's server scripts, `net::TICK_RATE` times a second
//! (`MOBIUS_TICK_RATE`), sends each player what changed (moves only within `MOBIUS_NET_RADIUS`
//! studs of them, 500 by default), and does nothing at all while nobody's on.
//!
//! - `mobius-editor --server <project>` runs a server with no window, listening on `$PORT`
//!   (what Railway and similar hosts give a service) or 8080.
//! - `mobius-editor --play <project> --join ws://host:port` plays on one (`MOBIUS_JOIN` works too,
//!   for a built game).
//! - Playing in the editor runs a server in the editor; `MOBIUS_HOST=<port>` lets others join it.
use std::time::{Duration, Instant};

use crate::scripting::host::{Client, SeatId, Server};
use crate::scripting::rust::{self, RustScripts};
use crate::scripting::net::{self, decode, encode, ClientFrame, Destination, ServerFrame, ToClient, ToServer, Welcome};
use crate::transport::{Connection, Event, Listener};

/// How long a new connection has to say who it is.
const HELLO_TIME: Duration = Duration::from_secs(15);

/// A game server and its connected players (and maybe one playing in this process: `local`).
pub struct ServerHost {
    pub server: Server,
    listener: Option<Listener>,
    /// Told to go elsewhere, and when.
    leaving: Vec<(SeatId, Instant)>,
    /// Connected, not joined yet: when, and who a hub says it is.
    waiting: Vec<(Connection, Instant, Option<String>)>,
    players: Vec<(SeatId, Connection)>,
    /// Said of joins, leaves and the server's scripts, for whoever runs it to show.
    pub log: Vec<String>,
    /// Those playing in this process who scripts sent away, and why.
    kicked: Vec<(SeatId, String)>,
    /// The same for those sent somewhere else in the game.
    going: Vec<(SeatId, Destination)>,
    /// Makes a ticket for a player who's sent somewhere else (a hub's: it knows who they are).
    pub ticket: Option<Box<dyn Fn(&str) -> String + Send>>,
}

impl ServerHost {
    pub fn new(server: Server, listener: Option<Listener>) -> Self {
        Self { server, listener, leaving: Vec::new(), waiting: Vec::new(), players: Vec::new(), log: Vec::new(), kicked: Vec::new(), going: Vec::new(), ticket: None }
    }

    pub fn port(&self) -> Option<u16> {
        self.listener.as_ref().map(|l| l.port)
    }

    /// One server frame: new players join, what everyone sent goes in, the server runs, and
    /// everyone gets their frame. Returns the frames for seats with no connection (in-process).
    pub fn tick(&mut self, dt: f32) -> Vec<(SeatId, ServerFrame)> {
        if let Some(listener) = &self.listener {
            for c in listener.accept() {
                self.waiting.push((c, Instant::now(), None));
            }
        }
        //newcomers say hello
        let mut still = Vec::new();
        for (mut c, since, known) in std::mem::take(&mut self.waiting) {
            //(someone playing already, joining from somewhere else: they leave there first)
            if let Some(there) = known.as_ref().and_then(|n| self.server.seat_of(n)) {
                if let Some(seat) = there {
                    self.leave(seat, "joined again");
                }
                still.push((c, since, known));
                continue;
            }
            let mut seat = None;
            let mut gone = false;
            for e in c.poll() {
                match e {
                    Event::Message(bytes) => match decode::<ToServer>(&bytes) {
                        Ok(ToServer::Hello { name, protocol, scene }) => {
                            match self.server.join(known.as_ref().unwrap_or(&name), protocol, scene) {
                                Ok((s, welcome)) => {
                                    self.log.push(format!("{} joined from {}", welcome.name, c.peer));
                                    send(&c, &ToClient::Welcome(welcome));
                                    seat = Some(s);
                                }
                                Err(why) => {
                                    self.log.push(format!("{} couldn't join: {why}", c.peer));
                                    send(&c, &ToClient::Refused(why));
                                    gone = true;
                                }
                            }
                            break;
                        }
                        _ => gone = true,
                    },
                    Event::Closed(_) => gone = true,
                }
            }
            match seat {
                Some(s) => self.players.push((s, c)),
                None if !gone && since.elapsed() < HELLO_TIME => still.push((c, since, known)),
                None => {}
            }
        }
        self.waiting = still;

        //what the players sent
        let mut left = Vec::new();
        for (seat, c) in &mut self.players {
            let mut latest: Option<ClientFrame> = None;
            for e in c.poll() {
                match e {
                    Event::Message(bytes) => {
                        if let Ok(ToServer::Frame(frame)) = decode::<ToServer>(&bytes) {
                            //several frames since the last tick: as one
                            match &mut latest {
                                Some(earlier) => earlier.merge(frame),
                                None => latest = Some(frame),
                            }
                        }
                    }
                    Event::Closed(why) => left.push((*seat, why)),
                }
            }
            if let Some(frame) = latest {
                self.server.receive(*seat, frame);
            }
        }
        for (seat, why) in left {
            self.leave(seat, &why);
        }

        if self.server.idle() {
            return Vec::new(); //nobody on: the world waits
        }
        let frames = self.server.step(dt);
        for l in std::mem::take(&mut self.server.world.logs) {
            self.log.push(l.text);
        }
        let mut local = Vec::new();
        for (seat, frame) in frames {
            match self.players.iter().find(|(s, _)| *s == seat) {
                Some((_, c)) => send(c, &ToClient::Frame(frame)),
                None => local.push((seat, frame)),
            }
        }
        for (seat, mut to) in self.server.take_going() {
            match self.players.iter().find(|(s, _)| *s == seat) {
                Some((_, c)) => {
                    let name = self.server.name_of(seat);
                    to.ticket = self.ticket.as_ref().zip(name).map_or(String::new(), |(ticket, name)| ticket(&name));
                    send(c, &ToClient::Goes(to));
                    self.leaving.push((seat, Instant::now()));
                }
                None => {
                    self.going.push((seat, to));
                    self.leave(seat, "went elsewhere");
                }
            }
        }
        //(once they've had time to hear where)
        while let Some((seat, _)) = self.leaving.pop_if(|(_, since)| since.elapsed() > Duration::from_secs(3)) {
            self.leave(seat, "went elsewhere");
        }
        for (seat, why) in self.server.take_kicked() {
            match self.players.iter().find(|(s, _)| *s == seat) {
                Some((_, c)) => send(c, &ToClient::Refused(why.clone())),
                None => self.kicked.push((seat, why.clone())),
            }
            self.leave(seat, &format!("kicked: {why}"));
        }
        local
    }

    fn leave(&mut self, seat: SeatId, why: &str) {
        if let Some(i) = self.players.iter().position(|(s, _)| *s == seat) {
            let (_, c) = self.players.remove(i);
            self.log.push(format!("{} left ({why})", c.peer));
        }
        self.server.leave(seat);
    }

    /// Sends everyone away, saying why, and ends the game.
    pub fn close(&mut self, why: &str) {
        for (_, c) in &self.players {
            send(c, &ToClient::Refused(why.into()));
        }
        self.server.close();
    }

    /// A player who connected some other way: a hub hands them over, knowing who they are.
    pub fn add(&mut self, c: Connection, name: String) {
        self.waiting.push((c, Instant::now(), Some(name)));
    }

    /// Someone's connected but not joined yet.
    pub fn waiting(&self) -> bool {
        !self.waiting.is_empty()
    }

    /// Who's here, or on their way in.
    pub fn names(&self) -> Vec<String> {
        let waiting = self.waiting.iter().filter_map(|(_, _, name)| name.clone());
        self.players.iter().filter_map(|(seat, _)| self.server.name_of(*seat)).chain(waiting).collect()
    }

    pub fn connected(&self) -> usize {
        self.players.len()
    }
}

fn send<T: serde::Serialize>(c: &Connection, message: &T) {
    c.send(encode(message));
}

/// A client's link to a server somewhere else.
pub struct RemoteLink {
    connection: Connection,
    /// The server sent us away or the connection dropped: why (once).
    pub lost: Option<String>,
    /// The server sent us somewhere else in the game.
    goes: Option<Destination>,
}

impl RemoteLink {
    /// Joins the server at `url` as `name`, with the world `scene` (see `net::fingerprint`);
    /// waits for its welcome.
    pub fn join(url: &str, name: &str, scene: u64) -> Result<(RemoteLink, Welcome), String> {
        let mut connection = Connection::connect(url, Duration::from_secs(10))?;
        send(&connection, &ToServer::Hello { name: name.into(), protocol: net::PROTOCOL, scene });
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(30) {
            for e in connection.poll() {
                match e {
                    Event::Message(bytes) => match decode::<ToClient>(&bytes) {
                        Ok(ToClient::Welcome(w)) => return Ok((RemoteLink { connection, lost: None, goes: None }, w)),
                        Ok(ToClient::Refused(why)) => return Err(why),
                        Ok(_) => {}
                        Err(e) => return Err(format!("The server sent something this game doesn't understand: {e}")),
                    },
                    Event::Closed(why) => return Err(format!("The server closed the connection: {why}")),
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Err("The server didn't answer".into())
    }

    /// The server's frames since last asked.
    pub fn receive(&mut self) -> Vec<ServerFrame> {
        let mut frames = Vec::new();
        for e in self.connection.poll() {
            match e {
                Event::Message(bytes) => match decode::<ToClient>(&bytes) {
                    Ok(ToClient::Frame(f)) => frames.push(f),
                    Ok(ToClient::Refused(why)) => self.lost = Some(why),
                    Ok(ToClient::Goes(to)) => self.goes = Some(to),
                    _ => {}
                },
                Event::Closed(why) => {
                    //(unless it said why first)
                    self.lost.get_or_insert_with(|| format!("Lost the connection to the server: {why}"));
                }
            }
        }
        frames
    }

    pub fn send(&self, frame: ClientFrame) {
        send(&self.connection, &ToServer::Frame(frame));
    }
}

/// Applies a run of the server's frames to a client's world (in order).
pub fn apply_frames(client: &mut Client, world: &mut crate::scripting::World, frames: Vec<ServerFrame>) {
    for f in frames {
        client.apply(world, f);
    }
}

/// `--server`: a game server with no window, until it's stopped.
pub fn run_server(project: &std::path::Path, scene: crate::scene::Scene, port: u16) -> Result<(), String> {
    let listener = Listener::bind(port)?;
    println!("Mobius game server for {} on port {} (join with ws://<this machine>:{})", project.display(), listener.port, listener.port);
    let rust = rust::used(&scene);
    let mut server = Server::new(scene, project.to_path_buf());
    if !rust.is_empty() {
        let library = rust::build(project, rust.clone()).recv().map_err(|e| e.to_string())??;
        server.scripts = server.scripts.with_rust(Some(RustScripts::open(&library, &rust)?));
    }
    configure(&mut server);
    println!("{} frames a second; moves sent within {} studs of each player", server.tick_rate, server.radius);
    let tick = 1.0 / server.tick_rate as f64;
    let mut host = ServerHost::new(server, Some(listener));
    let mut next = Instant::now();
    let mut last_report = Instant::now();
    loop {
        if host.server.idle() && host.connected() == 0 {
            //nobody on: only listen (a tenth of a second is a short wait to join)
            host.tick(0.0);
            std::thread::sleep(Duration::from_millis(100));
            next = Instant::now();
            continue;
        }
        host.tick(tick as f32);
        for line in host.log.drain(..) {
            println!("{line}");
        }
        if last_report.elapsed() > Duration::from_secs(60) && host.connected() > 0 {
            last_report = Instant::now();
            println!("{} playing", host.connected());
        }
        next += Duration::from_secs_f64(tick);
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else if now - next > Duration::from_millis(250) {
            next = now; //fell far behind (a slow frame): don't try to catch up all at once
        }
    }
}

/// The server's frame rate and range, from `MOBIUS_TICK_RATE` and `MOBIUS_NET_RADIUS`.
pub fn configure(server: &mut Server) {
    let env = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<f32>().ok());
    if let Some(rate) = env("MOBIUS_TICK_RATE").filter(|r| *r >= 1.0 && *r <= 120.0) {
        server.tick_rate = rate;
    }
    if let Some(radius) = env("MOBIUS_NET_RADIUS").filter(|r| *r >= 0.0) {
        server.radius = radius;
    }
}

/// A client's game session: the server it plays on (in this process, or somewhere else) and
/// what keeps its world in step with it.
pub struct Session {
    pub client: Client,
    link: Link,
    /// What this machine did since it last told the server, and how long ago that was: it
    /// tells it as often as the server runs, not every frame of its own.
    unsent: Option<ClientFrame>,
    since_sent: f32,
}

enum Link {
    /// The server runs in this process (others may join it too, if it listens).
    Local { host: ServerHost, seat: SeatId, pending: Option<ClientFrame>, behind: f32 },
    Remote(RemoteLink),
}

impl Session {
    /// Starts a server for this world (as loaded) and joins it; `port`: let others join too.
    pub fn host(world: &mut crate::scripting::World, name: &str, port: Option<u16>, rust: Option<RustScripts>) -> Result<Session, String> {
        let listener = port.map(Listener::bind).transpose()?;
        let mut server = Server::new(world.scene.clone(), world.project.clone());
        server.scripts = std::mem::take(&mut server.scripts).with_rust(rust);
        configure(&mut server);
        server.world.here = world.here.clone();
        let mut host = ServerHost::new(server, listener);
        let (seat, welcome) = host.server.join(name, net::PROTOCOL, net::fingerprint(&world.scene))?;
        let mut client = Client::default();
        client.welcome(world, welcome);
        Ok(Session::new(client, Link::Local { host, seat, pending: None, behind: 0.0 }))
    }

    /// Joins a server somewhere else.
    pub fn join(world: &mut crate::scripting::World, name: &str, url: &str) -> Result<Session, String> {
        let (link, welcome) = RemoteLink::join(url, name, net::fingerprint(&world.scene))?;
        let mut client = Client::default();
        client.welcome(world, welcome);
        Ok(Session::new(client, Link::Remote(link)))
    }

    fn new(client: Client, link: Link) -> Session {
        Session { client, link, unsent: None, since_sent: 0.0 }
    }

    /// Where others can join this machine's server, if they can.
    pub fn hosting_port(&self) -> Option<u16> {
        match &self.link {
            Link::Local { host, .. } => host.port(),
            Link::Remote(_) => None,
        }
    }

    /// Before the client's frame: the server's frame (or frames) arrive. Returns things to tell
    /// the player (joins, the connection dropping...).
    pub fn before(&mut self, world: &mut crate::scripting::World, dt: f32) -> Vec<String> {
        match &mut self.link {
            Link::Local { host, seat, pending, behind } => {
                //the server runs at its own rate here too, as it would anywhere else
                let tick = 1.0 / host.server.tick_rate;
                *behind = (*behind + dt).min(tick * 4.0);
                while *behind >= tick {
                    *behind -= tick;
                    //(only what came: the two run at their own rates, so some ticks have nothing
                    //from the client. An empty frame would put the player at the world's middle,
                    //and far from there the server took their car away for a moment: it stopped)
                    if let Some(frame) = pending.take() {
                        host.server.receive(*seat, frame);
                    }
                    let frames = host.tick(tick);
                    let mine: Vec<ServerFrame> = frames.into_iter().filter(|(s, _)| s == seat).map(|(_, f)| f).collect();
                    apply_frames(&mut self.client, world, mine);
                }
                self.client.glide(world, dt);
                if let Some((_, why)) = host.kicked.pop_if(|(s, _)| s == seat) {
                    world.ended = Some(why);
                }
                if let Some((_, to)) = host.going.pop_if(|(s, _)| s == seat) {
                    world.goes = Some(to);
                }
                std::mem::take(&mut host.log)
            }
            Link::Remote(link) => {
                let frames = link.receive();
                apply_frames(&mut self.client, world, frames);
                self.client.glide(world, dt);
                world.goes = link.goes.take();
                if let Some(why) = &link.lost && world.goes.is_none() {
                    world.ended = Some(why.clone());
                }
                link.lost.take().into_iter().collect()
            }
        }
    }

    /// After the client's frame: what it did goes to the server.
    pub fn after(&mut self, world: &mut crate::scripting::World, dt: f32) {
        //(a client can only send itself away)
        if let Some((_, why)) = world.kicked.pop() {
            world.ended = Some(why);
        }
        let frame = self.client.collect(world);
        match &mut self.unsent {
            Some(unsent) => unsent.merge(frame),
            None => self.unsent = Some(frame),
        }
        self.since_sent += dt;
        if self.since_sent < 1.0 / self.client.tick_rate.max(1.0) {
            return;
        }
        self.since_sent = 0.0;
        let Some(frame) = self.unsent.take() else { return };
        match &mut self.link {
            Link::Local { pending, .. } => match pending {
                Some(earlier) => earlier.merge(frame),
                None => *pending = Some(frame),
            },
            Link::Remote(link) => link.send(frame),
        }
    }
}

impl Drop for Session {
    /// Leaving a game whose server is in this process closes it, as Roblox closes a server once
    /// its last player has left.
    fn drop(&mut self) {
        if let Link::Local { host, .. } = &mut self.link {
            host.server.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The server ticks at its own rate, so sometimes nothing new has come from the player: it
    /// must go on knowing where they are. (It put them at the world's middle, and so took a car
    /// far from there away from its driver for a moment, which stopped it dead.)
    #[test]
    fn a_tick_with_nothing_new_leaves_the_player_there() {
        let mut world = crate::scripting::World::new(crate::scene::Scene::default(), std::env::temp_dir());
        let mut session = Session::host(&mut world, "Ana", None, None).unwrap();
        let mut ticks = 0;
        for frame in 0..1200 {
            let at = glam::Vec3::new(-170.0, 5.0, -580.0 - frame as f32 * 0.1);
            let dt = if frame % 7 == 0 { 0.011 } else { 1.0 / 120.0 };
            session.before(&mut world, dt);
            if let Link::Local { host, .. } = &session.link {
                let p = host.server.world.players[0].position;
                if frame > 60 {
                    assert!(p.distance(at) < 5.0, "frame {frame}: the server has them at {p}, they're at {at}");
                    ticks += 1;
                }
            }
            world.me_mut().unwrap().position = at;
            session.after(&mut world, dt);
        }
        assert!(ticks > 1000);
    }

    /// A game with no server of its own online plays on one in this process, which keeps the
    /// player's progress: saved as they leave and as the server closes, there next time.
    #[cfg(feature = "roblox")]
    #[test]
    fn progress_is_kept_without_a_server() {
        use crate::scene::{Entity, RobloxData, Scene};
        let project = std::env::temp_dir().join(format!("mobius-saves-test-{}", std::process::id()));
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("a.server.luau"), r#"
            local store = game:GetService("DataStoreService"):GetDataStore("Coins")
            local data = {}
            game.Players.PlayerAdded:Connect(function(player)
                data[player] = store:GetAsync(player.UserId) or { coins = 0, at = Vector3.zero }
                print("has", data[player].coins, data[player].at.X, store:GetAsync("closed"))
                data[player].coins += 5
                data[player].at += Vector3.new(1, 0, 0)
            end)
            game.Players.PlayerRemoving:Connect(function(player) store:SetAsync(player.UserId, data[player]) end)
            game:BindToClose(function() task.wait(1) store:SetAsync("closed", "yes") end)
        "#).unwrap();
        let mut scene = Scene::default();
        let mut add = |class: &str, parent, source: Option<&str>| {
            let roblox = RobloxData { class: class.into(), source: source.map(String::from), ..Default::default() };
            scene.add(Entity { name: class.into(), parent, roblox: Some(roblox), ..Default::default() })
        };
        let workspace = add("Workspace", None, None);
        add("Script", Some(workspace), Some("a.server.luau"));
        let play = || {
            let mut world = crate::scripting::World::new(scene.clone(), project.clone());
            let mut session = Session::host(&mut world, "Ana", None, None).unwrap();
            let mut said = Vec::new();
            for _ in 0..60 {
                said.extend(session.before(&mut world, 0.05));
                session.after(&mut world, 0.05);
            }
            said.join("\n")
        };
        let (first, second) = (play(), play());
        std::fs::remove_dir_all(&project).unwrap();
        assert!(first.contains("has 0 0 nil"), "{first}");
        assert!(second.contains("has 5 1 yes"), "{second}");
    }

    /// Roblox's API works the same from Python and Rust as from Luau: here the server's script
    /// is Python and the player's is Rust, and they talk through a remote.
    #[cfg(all(feature = "python", feature = "roblox"))]
    #[test]
    fn python_and_rust_reach_the_whole_api() {
        use crate::scene::{Entity, RobloxData, Scene};
        let project = std::env::temp_dir().join(format!("mobius-languages-test-{}", std::process::id()));
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("game.server.py"), r#"
from roblox import game, workspace, Instance, Vector3, Enum, task
import mobius

def start(obj):
    door = workspace.Door
    door.Transparency = 0.5
    door.Position = Vector3.new(1, 2, 3) * 2 + Vector3.new(0, 1, 0)
    print("py", obj.instance.ClassName, door.Transparency, door.Position.Y, door.Material == Enum.Material.Plastic)
    print("py children", sorted(c.Name for c in workspace.GetChildren()))
    emitter = Instance.new("ParticleEmitter")
    emitter.Name, emitter.Parent = "Smoke", door
    emitter.Emit(7)
    door.AssemblyLinearVelocity = Vector3.new(0, 50, 0)
    door.SetAttribute("Owner", "Ana")
    door.GetAttributeChangedSignal("Owner").Connect(lambda: print("py owner", door.GetAttribute("Owner")))
    door.SetAttribute("Owner", "Ben")
    task.delay(0.2, lambda: print("py later"))
    game.GetService("Players").PlayerAdded.Connect(lambda player: print("py joined", player.Name))
    def ask(player, number, words):
        return [number * 2, player.Name, words[1]]
    workspace.Ask.OnServerInvoke = ask
    task.after(lambda found: print("py waited for", found.Name), workspace.WaitForChild, "Late")
    task.delay(0.1, lambda: setattr(Instance.new("Folder", workspace), "Name", "Late"))
    print("py object", mobius.object(door).name)
    try:
        door.NoSuchMethod(1)
    except Exception:
        print("py error caught")
"#).unwrap();
        std::fs::write(project.join("player.client.rs"), r#"
use crate::mobius::*;

pub fn start(ctx: &mut Ctx) {
    let me = roblox("game").get("Players").get("LocalPlayer");
    ctx.log(format!("rs {} {}", ctx.instance(ctx.me()).get("ClassName"), me.get("Name")));
    let up = roblox("Vector3").call("new", args![0, 10, 0]) * 2.0 + vec3(1.0, 0.0, 0.0);
    ctx.log(format!("rs up {} {:?}", up, up.vec3()));
    let mut heard = 0;
    let door = roblox("workspace").get("Door");
    door.on("ChildAdded", move |ctx, args| {
        heard += 1;
        ctx.log(format!("rs child {heard} {}", args[0].get("Name")));
    });
    roblox("Instance").call("new", args!["Folder", &door]);
    let words = Value::from(vec![Value::from("a"), Value::from("b")]);
    roblox("workspace").get("Ask").call_then("InvokeServer", args![21, words], |ctx, args| {
        let answer = args[0].items();
        ctx.log(format!("rs answer {} {} {}", answer[0], answer[1], answer[2]));
    });
    roblox("task").call("spawn", &[function(|ctx, _| {
        ctx.log(format!("rs {} things", roblox("workspace").call("GetDescendants", args![]).items().len() > 2));
        Value::Nil
    })]);
}

pub fn update(ctx: &mut Ctx) {
    if ctx.time() > 1.0 {
        roblox("workspace").call("NoSuchMethod", args![]);
    }
}
"#).unwrap();
        let mut scene = Scene::default();
        let mut add = |name: &str, class: &str, parent, source: Option<&str>| {
            let part = class == "Part";
            let roblox = RobloxData { class: class.into(), source: source.map(String::from), size: part.then_some(glam::Vec3::ONE), ..Default::default() };
            scene.add(Entity { name: name.into(), parent, roblox: Some(roblox), ..Default::default() })
        };
        let workspace = add("Workspace", "Workspace", None, None);
        add("Door", "Part", Some(workspace), None);
        add("Ask", "RemoteFunction", Some(workspace), None);
        add("Game", "Script", Some(workspace), Some("game.server.py"));
        let starter = add("StarterPlayer", "StarterPlayer", None, None);
        let scripts = add("StarterPlayerScripts", "StarterPlayerScripts", Some(starter), None);
        add("Player", "LocalScript", Some(scripts), Some("player.client.rs"));

        let library = rust::build(&project, rust::used(&scene)).recv().unwrap().unwrap();
        let compiled = RustScripts::open(&library, &rust::used(&scene)).unwrap();
        let mut world = crate::scripting::World::new(scene, project.clone());
        let mut session = Session::host(&mut world, "Ana", None, Some(compiled.clone())).unwrap();
        let mut scripts = crate::scripting::Scripts::for_side(net::Side::Client).with_rust(Some(compiled));
        let mut said = Vec::new();
        for _ in 0..60 {
            world.time += 0.05;
            said.extend(session.before(&mut world, 0.05));
            scripts.update(&mut world, 0.05);
            session.after(&mut world, 0.05);
        }
        said.extend(world.logs.iter().map(|l| l.text.clone()));
        drop((scripts, session));
        std::fs::remove_dir_all(&project).unwrap();
        for line in [
            "py Script 0.5 5 True", "py children ['Ana', 'Ask', 'Door', 'Game']", "py owner Ben", "py later", "py joined Ana", "py waited for Late",
            "py object Door", "py error caught", "rs LocalScript Ana", "rs up 1, 20, 0 Vec3 { x: 1.0, y: 20.0, z: 0.0 }", "rs child 1 Folder",
            "rs answer 42 Ana b", "rs true things",
        ] {
            assert!(said.iter().any(|s| s.trim() == line), "expected {line:?} in {said:#?}");
        }
        assert!(said.iter().any(|s| s.contains("player.client.rs stopped")), "{said:#?}");
    }
}
