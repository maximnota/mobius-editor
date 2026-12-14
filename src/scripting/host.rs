//! A Roblox place played the way Roblox runs it: a server, and clients that join it, each with
//! its own copy of the world and its own scripts runtime, that only talk through replication
//! and remotes.
//!
//! - `Server` runs the server's world for any number of players, each in a seat. Every frame it
//!   takes what each client sent (`ClientFrame`), runs its scripts, and has a `ServerFrame` for
//!   each client: what changed in the world (a `Delta`), remote calls, and their player's state.
//! - `Client` keeps a client's world in step with what the server sends, and gathers what to
//!   send back.
//!
//! They only pass these (serde) values, so the server can be in this process (playing in the
//! editor) or another machine (`transport`). Each client owns its character, like Roblox's
//! network ownership: it moves it, and the server takes its word for where it is. The server is
//! in charge of everything else about a player (health, speed...). Ids a client makes itself
//! start at `net::CLIENT_IDS`.
use std::collections::{BTreeSet, HashMap, HashSet};

use glam::Vec3;

use super::net::{self, ClientFrame, Delta, Message, PlayerInfo, PlayerPatch, ServerFrame, Side, Welcome, CLIENT_IDS};
use super::{PlayerEvent, PlayerState, Scripts, World};
use crate::scene::{Entity, EntityId, Scene, Transform};


/// One entity the server changed in the client's world, and how: for the client's scripts to
/// hear of it (Changed, AttributeChanged, ChildAdded...).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Replicated {
    pub id: EntityId,
    pub added: bool,
    pub gone: bool,
    pub moved: bool,
    /// Where it was, when it moved or went.
    pub parent: Option<EntityId>,
    /// Roblox properties that changed (by their Roblox names).
    pub props: Vec<String>,
    pub attributes: Vec<String>,
}

impl Replicated {
    /// How `old` became `new` (either may not exist).
    pub fn between(id: EntityId, old: Option<&Entity>, new: Option<&Entity>) -> Replicated {
        let mut r = Replicated { id, ..Default::default() };
        let (old, new) = match (old, new) {
            (None, None) => return Replicated { gone: true, ..r },
            (Some(old), None) => return Replicated { gone: true, parent: old.parent, ..r },
            (None, Some(_)) => return Replicated { added: true, ..r },
            (Some(old), Some(new)) => (old, new),
        };
        if old.parent != new.parent {
            r.moved = true;
            r.parent = old.parent;
        }
        let mut props: Vec<&str> = Vec::new();
        if old.name != new.name {
            props.push("Name");
        }
        if old.transform != new.transform {
            props.extend(["CFrame", "Position", "Orientation"]);
        }
        if old.color != new.color {
            props.extend(["Color", "BrickColor"]);
        }
        let empty = crate::scene::RobloxData::default();
        let (a, b) = (old.roblox.as_ref().unwrap_or(&empty), new.roblox.as_ref().unwrap_or(&empty));
        if a.size != b.size {
            props.push("Size");
        }
        if a.transparency != b.transparency {
            props.push("Transparency");
        }
        if a.anchored != b.anchored {
            props.push("Anchored");
        }
        if a.can_collide != b.can_collide {
            props.push("CanCollide");
        }
        if a.can_touch != b.can_touch {
            props.push("CanTouch");
        }
        if a.material != b.material {
            props.push("Material");
        }
        if a.disabled != b.disabled {
            props.extend(["Enabled", "Disabled"]);
        }
        r.props = props.into_iter().map(String::from).collect();
        let differs = |x: &std::collections::BTreeMap<String, serde_json::Value>, y: &std::collections::BTreeMap<String, serde_json::Value>| -> Vec<String> {
            x.keys().chain(y.keys().filter(|k| !x.contains_key(*k))).filter(|k| x.get(*k) != y.get(*k)).cloned().collect()
        };
        r.props.extend(differs(&a.props, &b.props));
        r.attributes = differs(&a.attributes, &b.attributes);
        r
    }

    fn is_nothing(&self) -> bool {
        !self.added && !self.gone && !self.moved && self.props.is_empty() && self.attributes.is_empty()
    }
}

/// A player's numbers the server is in charge of, as last sent to their client.
#[derive(Clone, PartialEq)]
struct Shared {
    health: f32,
    max_health: f32,
    walk_speed: f32,
    jump_power: f32,
    respawn_time: f32,
    spawn: Option<Vec3>,
    seat: Option<EntityId>,
}

impl Shared {
    fn of(p: &PlayerState) -> Self {
        Self { health: p.health, max_health: p.max_health, walk_speed: p.walk_speed, jump_power: p.jump_power, respawn_time: p.respawn_time, spawn: p.spawn, seat: p.seat }
    }
}

/// A joined client, by its number.
pub type SeatId = u64;

struct Seat {
    id: SeatId,
    /// Their character's Humanoid: which `PlayerState` is theirs.
    humanoid: EntityId,
    /// What their client was last told.
    sent: Option<Shared>,
    sent_player: Option<EntityId>,
    /// Remote calls on their way to them.
    outbox: Vec<Message>,
    /// Their character's parts (found again now and then), which their client moves.
    parts: Vec<EntityId>,
    /// Things that moved too far away from them to be sent: sent once they come near.
    stale: HashSet<EntityId>,
    /// The loose assemblies they were last told they simulate.
    sent_owned: Option<Vec<EntityId>>,
    sent_shop: Option<crate::shop::News>,
    sent_lit: net::Lit,
    /// Remote calls they made in the second that started then.
    calls: (f32, usize),
    /// Where they were at the last check of how they move, and when.
    checked: Option<(Vec3, f32)>,
}

/// The most remote calls a client gets through in a second (as on Roblox); the rest are lost.
const MOST_CALLS: usize = 500;

pub struct Server {
    pub world: World,
    pub scripts: Scripts,
    seats: Vec<Seat>,
    /// Which world it started from (see `net::fingerprint`).
    start: u64,
    /// Entities changed since it started (for joining clients) and since last frame.
    since_start: BTreeSet<EntityId>,
    everything: bool,
    pending: BTreeSet<EntityId>,
    pending_everything: bool,
    /// Characters' parts their clients moved since last frame, and whose they are.
    moved: HashMap<EntityId, SeatId>,
    /// Every entity as the clients were last sent it whole: a change is only a move (sent
    /// small) when nothing but its position and rotation differ from this.
    known: HashMap<EntityId, Entity>,
    /// How far from a player things' moves are sent to them (studs; 0: everywhere).
    pub radius: f32,
    /// Loose assemblies (by root part): who simulates each, and each part's simulator.
    owners: HashMap<EntityId, SeatId>,
    owned_parts: HashMap<EntityId, SeatId>,
    /// Frames a second (`step` is called this often).
    pub tick_rate: f32,
    /// See `ProjectSettings::check_movement`.
    check_movement: bool,
    next_seat: SeatId,
    frames: u64,
    /// Entity changes sent (for tests and profiling).
    sent: u64,
}

/// How fast characters walk and how high they jump in this place (StarterPlayer's settings).
fn starting_speeds(scene: &Scene, player: &mut PlayerState) {
    let starter = scene.entities.iter().filter_map(|e| e.roblox.as_ref()).find(|r| r.class == "StarterPlayer");
    let Some(props) = starter.map(|r| &r.props) else { return };
    let number = |key: &str| props.get(key).and_then(|v| v.as_f64()).map(|v| v as f32);
    player.walk_speed = number("CharacterWalkSpeed").unwrap_or(player.walk_speed);
    player.jump_power = number("CharacterJumpPower").unwrap_or(player.jump_power);
    if props.get("CharacterUseJumpPower") == Some(&serde_json::Value::Bool(false)) {
        let height = number("CharacterJumpHeight").unwrap_or(7.2);
        player.jump_power = (2.0 * crate::physics::GRAVITY * height).sqrt();
    }
}

impl Server {
    /// A server for a world as it was loaded (before anyone plays it).
    pub fn new(scene: Scene, project: std::path::PathBuf) -> Self {
        let start = net::fingerprint(&scene);
        let known = scene.entities.iter().map(|e| (e.id, e.clone())).collect();
        let check_movement = crate::project::ProjectSettings::load(&project).check_movement;
        let mut world = World::new(scene, project);
        world.scene.track_changes(true);
        world.net.split = true;
        let mut server = Server {
            world,
            scripts: Scripts::for_side(Side::Server),
            seats: Vec::new(),
            start,
            since_start: BTreeSet::new(),
            everything: false,
            pending: BTreeSet::new(),
            pending_everything: false,
            moved: HashMap::new(),
            known: HashMap::new(),
            radius: 500.0,
            owners: HashMap::new(),
            owned_parts: HashMap::new(),
            tick_rate: net::TICK_RATE,
            check_movement,
            next_seat: 1,
            frames: 0,
            sent: 0,
        };
        server.known = known;
        server
    }

    /// Someone joins: they get a seat, a figure in the world, and what they need to catch up.
    pub fn join(&mut self, name: &str, protocol: u32, scene: u64) -> Result<(SeatId, Welcome), String> {
        if protocol != net::PROTOCOL {
            return Err(format!("This server speaks version {} and the game version {protocol}: update one of them", net::PROTOCOL));
        }
        if scene != self.start {
            return Err("This server is running a different version of the game".into());
        }
        //names are unique, like Roblox's
        let mut name: String = name.chars().filter(|c| c.is_alphanumeric() || *c == '_').take(20).collect();
        if name.is_empty() {
            name = "Player".into();
        }
        let taken = |n: &str, w: &World| w.players.iter().any(|p| p.name == n);
        if taken(&name, &self.world) {
            let base = name.clone();
            let mut n = 2;
            while taken(&format!("{base}{n}"), &self.world) {
                n += 1;
            }
            name = format!("{base}{n}");
        }
        let user_id = net::user_id(&name);
        let kept = crate::kept::of(&self.world.saves);
        let (about, now) = (|store: &str| crate::kept::lock(&kept).get(store, &user_id.to_string(), crate::kept::now()).map(|e| e.value.clone()).unwrap_or_default(), crate::kept::now());
        let ban = about(crate::kept::BANS);
        if !ban.is_null() && ban["until"].as_f64().is_none_or(|until| until > now) {
            return Err(format!("You're banned from this game: {}", ban["reason"].as_str().unwrap_or("no reason was given")));
        }
        let here = net::Here { arrived: about(crate::kept::ARRIVALS), friends: about(crate::kept::FRIENDS), ..self.world.here.clone() };
        let (model, humanoid, root_part, at) = crate::character::add_figure(&mut self.world.scene, &name);
        let mut state = PlayerState::new(model, humanoid, root_part, at);
        state.mine = false;
        state.name = name.clone();
        state.user_id = user_id;
        starting_speeds(&self.world.scene, &mut state);
        self.world.players.push(state.clone());
        let id = self.next_seat;
        self.next_seat += 1;
        self.seats.push(Seat { id, humanoid, sent: None, sent_player: None, outbox: Vec::new(), parts: Vec::new(), stale: HashSet::new(), sent_owned: None, sent_shop: None, sent_lit: Default::default(), calls: (0.0, 0), checked: None });

        self.gather_changes();
        let changes = crate::scene::Changes { on: true, ids: self.since_start.clone(), all: self.everything };
        let delta = Delta::of_changes(&self.world.scene, &changes);
        Ok((id, Welcome { name, user_id: state.user_id, model, humanoid, root_part, delta, tick_rate: self.tick_rate, here }))
    }

    pub fn name_of(&self, seat: SeatId) -> Option<String> {
        let humanoid = self.seats.iter().find(|s| s.id == seat)?.humanoid;
        self.world.players.iter().find(|p| p.humanoid == humanoid).map(|p| p.name.clone())
    }

    /// Whether someone with this name is here: their seat, or None once they're on their way out.
    pub fn seat_of(&self, name: &str) -> Option<Option<SeatId>> {
        let player = self.world.players.iter().find(|p| p.name == name)?;
        Some(self.seats.iter().find(|s| s.humanoid == player.humanoid).map(|s| s.id))
    }

    /// Someone leaves (or lost their connection): their scripts hear PlayerRemoving on the next
    /// frame, then their Player object and figure go.
    pub fn leave(&mut self, seat: SeatId) {
        let Some(i) = self.seats.iter().position(|s| s.id == seat) else { return };
        let gone = self.seats.remove(i);
        if let Some(p) = self.world.players.iter_mut().find(|p| p.humanoid == gone.humanoid) {
            p.leaving = true;
        }
    }

    /// The game is closing: everyone leaves, and its scripts get their chance to save
    /// (PlayerRemoving, BindToClose), which can take them a few seconds of the game's time.
    pub fn close(&mut self) {
        for seat in self.seats.iter().map(|s| s.id).collect::<Vec<_>>() {
            self.leave(seat);
        }
        self.scripts.close(&mut self.world);
        for _ in 0..(2.0 * self.tick_rate) as u32 {
            self.step(1.0 / self.tick_rate);
        }
        crate::kept::write(&crate::kept::of(&self.world.saves));
    }

    /// What a client sent: its remote calls (as from its player, whatever it says), and where
    /// its character is.
    pub fn receive(&mut self, seat: SeatId, frame: ClientFrame) {
        let Some(s) = self.seats.iter_mut().find(|s| s.id == seat) else { return };
        let humanoid = s.humanoid;
        let parts: HashSet<EntityId> = s.parts.iter().copied().collect();
        let Some(p) = self.world.players.iter_mut().find(|p| p.humanoid == humanoid) else { return };
        if let Some(player) = p.player {
            if self.world.time - s.calls.0 >= 1.0 {
                s.calls = (self.world.time, 0);
            }
            let left = MOST_CALLS.saturating_sub(s.calls.1);
            s.calls.1 += frame.messages.len();
            if frame.messages.len() > left && left > 0 {
                let text = format!("{} called remotes more than {MOST_CALLS} times in a second: some were dropped", p.name);
                self.world.logs.push(super::Log { level: super::Level::Warning, text });
            }
            let messages: Vec<Message> = frame.messages.into_iter()
                .filter(|m| m.to == Side::Server)
                .take(left)
                .map(|m| Message { player: Some(player), ..m })
                .collect();
            self.world.net.receive(messages);
        }
        p.position = frame.position;
        p.path.extend(frame.path);
        if self.check_movement {
            let moved = p.seat.is_some() || p.dead() || p.teleport.is_some();
            let (was, since) = *s.checked.get_or_insert((p.position, self.world.time));
            let time = self.world.time - since;
            if moved || time >= 1.0 {
                //(twice as fast as they walk, and some: they may have been thrown, or slid)
                let far = ((p.position - was) * Vec3::new(1.0, 0.0, 1.0)).length();
                if !moved && far > (p.walk_speed * 2.0 + 30.0) * time {
                    p.teleport = Some(was);
                    p.position = was;
                }
                s.checked = Some((p.position, self.world.time));
            }
        }
        for (product, bought) in frame.bought.into_iter().take(10) {
            self.world.shop.answered(p.user_id, product, bought);
        }
        for e in frame.events {
            //the server is in charge of health: coming back heals
            match e {
                PlayerEvent::Spawned => {
                    p.health = p.max_health;
                    s.checked = None;
                }
                PlayerEvent::Died => {
                    p.health = 0.0;
                    p.seat = None;
                }
                PlayerEvent::Stood => p.seat = None,
            }
            p.events.push(e);
        }
        //its character's parts, where it put them (not counted as changes, or they'd go back)
        let physics: Vec<_> = frame.physics.iter().filter(|(id, _, _)| self.owned_parts.get(id) == Some(&seat)).collect();
        for (id, position, rotation) in frame.character.iter().filter(|(id, _, _)| parts.contains(id)).chain(physics) {
            if let Some(t) = self.world.scene.place_mut(id) {
                t.position = position;
                t.rotation = rotation;
                if let Some(k) = self.known.get_mut(&id) {
                    k.transform = t.clone();
                }
                self.moved.insert(id, seat);
            }
        }
    }

    /// One frame of the server: its scripts run, and each client gets a frame (by seat).
    pub fn step(&mut self, dt: f32) -> Vec<(SeatId, ServerFrame)> {
        self.frames += 1;
        self.world.time += dt;
        if self.frames % 30 == 1 {
            for seat in &mut self.seats {
                if let Some(p) = self.world.players.iter().find(|p| p.humanoid == seat.humanoid) {
                    seat.parts = figure_parts(&self.world, p.model);
                }
            }
        }

        self.scripts.update(&mut self.world, dt);
        self.world.tend_ground();
        crate::walkers::step(&mut self.world, dt);
        crate::animation::step(&mut self.world, dt, false);
        if self.frames % 5 == 1 {
            self.assign_physics();
        }

        //players who left, now their scripts have said goodbye
        let mut i = 0;
        while i < self.world.players.len() {
            if self.world.players[i].leaving {
                let p = self.world.players.remove(i);
                if let Some(player) = p.player {
                    self.world.scene.remove(player);
                }
                self.world.scene.remove(p.model);
            } else {
                i += 1;
            }
        }

        //what changed in the world, the same for everyone
        self.gather_changes();
        let (delta, mut moves) = self.sort_changes();
        //(and what the clients moved: their characters, and loose parts)
        for (id, by) in std::mem::take(&mut self.moved) {
            moves.push((id, Some(by)));
        }
        let at: Vec<Vec3> = moves.iter().map(|(id, _)| self.world.scene.world_matrix(*id).w_axis.truncate()).collect();
        let delta = (!delta.is_empty()).then_some(delta);
        if let Some(d) = &delta {
            self.sent += (d.set.len() + d.removed.len()) as u64;
        }

        //remote calls: to one player, or everyone
        for m in self.world.net.take_sent() {
            match m.player {
                Some(player) => {
                    let humanoid = self.world.players.iter().find(|p| p.player == Some(player)).map(|p| p.humanoid);
                    if let Some(seat) = self.seats.iter_mut().find(|s| Some(s.humanoid) == humanoid) {
                        seat.outbox.push(m);
                    }
                }
                None => {
                    for seat in &mut self.seats {
                        seat.outbox.push(m.clone());
                    }
                }
            }
        }

        let players: Vec<PlayerInfo> = self.world.players.iter()
            .filter_map(|p| Some(PlayerInfo { name: p.name.clone(), user_id: p.user_id, player: p.player?, model: p.model, humanoid: p.humanoid, root_part: p.root_part }))
            .collect();
        let sounds = std::mem::take(&mut self.world.sounds);
        let particle_bursts = std::mem::take(&mut self.world.particle_bursts);
        let particle_changes = std::mem::take(&mut self.world.particle_changes);
        self.world.changed.clear();
        self.world.gui.clear();

        let radius = self.radius;
        let catch_up = self.frames % 10 == 0;
        let scene = &self.world.scene;
        let mut frames = Vec::with_capacity(self.seats.len());
        for seat in &mut self.seats {
            let Some(p) = self.world.players.iter_mut().find(|p| p.humanoid == seat.humanoid) else { continue };
            //what moved, near them (not what they moved themselves)
            let near = |at: Vec3| radius <= 0.0 || at.distance(p.position) <= radius;
            let mut near_moves = net::Moves::default();
            for ((id, by), at) in moves.iter().zip(&at) {
                if *by == Some(seat.id) {
                    continue;
                }
                let Some(e) = scene.get(*id) else { continue };
                if near(*at) {
                    near_moves.push(*id, &e.transform);
                    seat.stale.remove(id);
                } else {
                    seat.stale.insert(*id);
                }
            }
            if catch_up && !seat.stale.is_empty() {
                seat.stale.retain(|id| match scene.get(*id) {
                    None => false,
                    Some(e) if near(scene.world_matrix(*id).w_axis.truncate()) => {
                        near_moves.push(*id, &e.transform);
                        false
                    }
                    Some(_) => true,
                });
            }
            //what the server changed about their player since they were last told
            let now = Shared::of(p);
            let mut you = PlayerPatch { teleport: p.teleport.take(), respawn: p.respawn_in.take().is_some(), ..Default::default() };
            if let Some(at) = you.teleport {
                seat.checked = Some((at, self.world.time));
            }
            if seat.sent_player != p.player {
                you.player = p.player;
                seat.sent_player = p.player;
            }
            let before = seat.sent.clone();
            macro_rules! patch {
                ($($field:ident),*) => {$(
                    if before.as_ref().is_none_or(|b| b.$field != now.$field) {
                        you.$field = Some(now.$field);
                    }
                )*};
            }
            patch!(health, max_health, walk_speed, jump_power, respawn_time, seat);
            if before.as_ref().is_none_or(|b| b.spawn != now.spawn) {
                you.spawn = now.spawn;
            }
            seat.sent = Some(now);
            let mut owned: Vec<EntityId> = self.owners.iter().filter(|(_, s)| **s == seat.id).map(|(r, _)| *r).collect();
            owned.sort();
            let owned = (seat.sent_owned.as_ref() != Some(&owned)).then(|| {
                seat.sent_owned = Some(owned.clone());
                owned
            });
            let shop = self.world.shop.news(p.user_id).filter(|news| seat.sent_shop.as_ref() != Some(news));
            if shop.is_some() {
                seat.sent_shop = shop.clone();
            }
            let offers = self.world.shop.offers.extract_if(.., |(user, _)| *user == p.user_id).map(|(_, product)| product).collect();
            let lighting = (seat.sent_lit != self.world.lit).then(|| {
                seat.sent_lit = self.world.lit.clone();
                self.world.lit.clone()
            });
            frames.push((seat.id, ServerFrame {
                lighting,
                shop,
                offers,
                delta: delta.clone(),
                messages: std::mem::take(&mut seat.outbox),
                you,
                players: players.clone(),
                sounds: sounds.clone(),
                particle_bursts: particle_bursts.clone(),
                particle_changes: particle_changes.clone(),
                moves: near_moves,
                owned,
            }));
        }
        for p in &mut self.world.players {
            p.path.clear();
        }
        //nobody to hear them: the logs are the server's own
        frames
    }

    /// Gives each loose assembly to the nearest player to simulate (keeping it with whoever has
    /// it while they're still about as near): the players' machines do the physics, not this.
    fn assign_physics(&mut self) {
        /// Nobody further than this simulates something (it stays still until someone's near).
        const REACH: f32 = 300.0;
        let found = crate::physics::assemblies(&self.world.scene);
        if found.is_empty() && self.owners.is_empty() {
            return;
        }
        let seats: Vec<(SeatId, Vec3)> = self.seats.iter()
            .filter_map(|s| self.world.players.iter().find(|p| p.humanoid == s.humanoid).filter(|p| !p.dead()).map(|p| (s.id, p.position)))
            .collect();
        let mut owners = HashMap::new();
        self.owned_parts.clear();
        for a in found {
            let at = self.world.scene.world_matrix(a.root).w_axis.truncate();
            let distance = |seat: SeatId| seats.iter().find(|(s, _)| *s == seat).map(|(_, p)| p.distance(at));
            //(a script may have chosen who)
            let chosen = a.parts.iter().find_map(|p| self.world.owners_set.get(p))
                .and_then(|player| self.world.players.iter().find(|p| p.player == Some(*player)))
                .and_then(|p| self.seats.iter().find(|s| s.humanoid == p.humanoid)).map(|s| s.id);
            let nearest = seats.iter().map(|(s, p)| (*s, p.distance(at))).min_by(|a, b| a.1.total_cmp(&b.1));
            let keep = self.owners.get(&a.root).copied()
                .filter(|s| distance(*s).is_some_and(|d| d <= REACH * 1.2 && nearest.is_none_or(|(_, n)| d <= n * 1.5 + 10.0)));
            let owner = chosen.or(keep).or(nearest.filter(|(_, d)| *d <= REACH).map(|(s, _)| s));
            if let Some(owner) = owner {
                owners.insert(a.root, owner);
                for p in a.parts {
                    self.owned_parts.insert(p, owner);
                }
            }
        }
        self.owners = owners;
        let player_at = |seat: &SeatId| {
            let humanoid = self.seats.iter().find(|s| s.id == *seat)?.humanoid;
            self.world.players.iter().find(|p| p.humanoid == humanoid)?.player
        };
        self.world.owners = self.owned_parts.iter().filter_map(|(part, seat)| Some((*part, player_at(seat)?))).collect();
    }

    /// Who scripts sent away since last asked, and why.
    pub fn take_kicked(&mut self) -> Vec<(SeatId, String)> {
        std::mem::take(&mut self.world.kicked).into_iter().filter_map(|(player, why)| {
            let humanoid = self.world.players.iter().find(|p| p.player.is_some() && p.player == player)?.humanoid;
            Some((self.seats.iter().find(|s| s.humanoid == humanoid)?.id, why))
        }).collect()
    }

    /// Who scripts sent somewhere else in the game since last asked, and where.
    pub fn take_going(&mut self) -> Vec<(SeatId, net::Destination)> {
        std::mem::take(&mut self.world.going).into_iter().filter_map(|(player, to)| {
            let humanoid = self.world.players.iter().find(|p| p.player == Some(player))?.humanoid;
            Some((self.seats.iter().find(|s| s.humanoid == humanoid)?.id, to))
        }).collect()
    }

    /// Nobody's playing or leaving: nothing for the server to do until someone joins.
    pub fn idle(&self) -> bool {
        self.seats.is_empty() && self.world.players.is_empty()
    }

    /// This frame's changes: the entities to send whole (and those gone), and those that only
    /// moved (sent small, and only to who's near).
    fn sort_changes(&mut self) -> (Delta, Vec<(EntityId, Option<SeatId>)>) {
        let scene = &self.world.scene;
        let ids = std::mem::take(&mut self.pending);
        if std::mem::take(&mut self.pending_everything) {
            self.known = scene.entities.iter().map(|e| (e.id, e.clone())).collect();
            let changes = crate::scene::Changes { on: true, ids, all: true };
            return (Delta::of_changes(scene, &changes), Vec::new());
        }
        let mut delta = Delta { next_id: scene.next_id, ..Default::default() };
        let mut moves = Vec::new();
        for id in ids {
            let Some(e) = scene.get(id) else {
                delta.removed.push(id);
                self.known.remove(&id);
                continue;
            };
            if crate::ground::is_made(e) {
                continue; //(each machine makes its own)
            }
            match self.known.get_mut(&id) {
                //(setting a CFrame leaves rounding noise in the scale: not a change worth sending)
                Some(k) if k.transform.scale.abs_diff_eq(e.transform.scale, 1e-3) => {
                    let before = std::mem::replace(&mut k.transform, e.transform.clone());
                    if k == e {
                        if before.position != e.transform.position || before.rotation != e.transform.rotation {
                            moves.push((id, None));
                        }
                    } else {
                        *k = e.clone();
                        delta.set.push(e.clone());
                    }
                }
                _ => {
                    self.known.insert(id, e.clone());
                    delta.set.push(e.clone());
                }
            }
        }
        (delta, moves)
    }

    fn gather_changes(&mut self) {
        let changes = self.world.scene.take_changes();
        if changes.all {
            self.everything = true;
            self.pending_everything = true;
        }
        self.since_start.extend(changes.ids.iter().copied());
        self.pending.extend(changes.ids);
    }
}

/// A client's side of the link: keeps its world in step with the server's frames, and gathers
/// what to send back.
#[derive(Default)]
pub struct Client {
    parts: Vec<EntityId>,
    frames: u64,
    /// The server's frames a second.
    pub tick_rate: f32,
    /// Things gliding to where the server last said they are, so they move smoothly between
    /// its frames.
    smooth: HashMap<EntityId, Glide>,
}

struct Glide {
    from: Transform,
    to: Transform,
    /// 0 to 1, over one server frame.
    t: f32,
}

/// Further than this in one server frame isn't a move but a jump: no gliding.
const JUMP: f32 = 25.0;

impl Client {
    /// Joined: catches the world up, and makes the player this machine's.
    pub fn welcome(&mut self, world: &mut World, welcome: Welcome) {
        world.scene.next_id = world.scene.next_id.max(CLIENT_IDS);
        world.shop.waits = true;
        world.net.split = true;
        world.here = welcome.here;
        self.tick_rate = welcome.tick_rate.max(1.0);
        world.physics_owned = Some(HashSet::new()); //(until the server says otherwise)
        self.apply_delta(world, welcome.delta);
        let mut me = PlayerState::new(welcome.model, welcome.humanoid, welcome.root_part, Vec3::ZERO);
        me.name = welcome.name;
        me.user_id = welcome.user_id;
        crate::person::met(&world.scene, me.user_id, &me.name, me.model);
        world.players.retain(|p| !p.mine);
        world.players.insert(0, me);
        self.parts = figure_parts(world, welcome.model);
    }

    /// A frame from the server.
    pub fn apply(&mut self, world: &mut World, frame: ServerFrame) {
        self.frames += 1;
        if self.frames % 30 == 0 {
            if let Some(model) = world.me().map(|p| p.model) {
                self.parts = figure_parts(world, model);
            }
        }
        if let Some(delta) = frame.delta {
            self.apply_delta(world, delta);
        }
        world.net.receive(frame.messages);
        for (name, value) in frame.lighting.into_iter().flatten() {
            //(only what it changed: this machine's scripts may have set the rest)
            if world.lit.get(&name) != Some(&value) {
                crate::looks::set_lighting(&mut world.scene.settings, &name, &value);
                world.lit.insert(name, value);
            }
        }
        if let Some(user) = world.me().map(|p| p.user_id) {
            if let Some(news) = frame.shop {
                world.shop.hear(user, news);
            }
            world.shop.offers.extend(frame.offers.into_iter().map(|product| (user, product)));
        }
        if let Some(owned) = frame.owned {
            world.physics_owned = Some(owned.into_iter().collect());
        }
        //what moved (other players' characters too): glide there
        if !frame.moves.is_empty() {
            let own: HashSet<EntityId> = self.parts.iter().copied().collect();
            for (id, position, rotation) in frame.moves.iter() {
                if own.contains(&id) {
                    continue;
                }
                let Some(now) = world.scene.place_mut(id) else { continue };
                if world.physics_parts.contains(&id) {
                    //(this machine simulates it: the server put it there, so it's there)
                    now.position = position;
                    now.rotation = rotation;
                    self.smooth.remove(&id);
                    continue;
                }
                let mut to = now.clone();
                to.position = position;
                to.rotation = rotation;
                if now.position.distance(position) > JUMP {
                    *now = to;
                    self.smooth.remove(&id);
                } else {
                    self.smooth.insert(id, Glide { from: now.clone(), to, t: 0.0 });
                }
                world.changed.push(id);
            }
        }

        //this machine's player: what the server changed
        if let Some(me) = world.me_mut() {
            let you = frame.you;
            if you.player.is_some() {
                me.player = you.player;
            }
            macro_rules! take {
                ($($field:ident),*) => {$(
                    if let Some(v) = you.$field {
                        me.$field = v;
                    }
                )*};
            }
            take!(health, max_health, walk_speed, jump_power, respawn_time, seat);
            if you.spawn.is_some() {
                me.spawn = you.spawn;
            }
            if you.teleport.is_some() {
                me.teleport = you.teleport;
            }
            if you.respawn {
                me.health = 0.0;
                me.respawn_in = Some(0.0);
            }
        }
        //everyone else
        let mine = world.me().map(|p| p.humanoid);
        world.players.retain(|p| p.mine);
        for info in frame.players {
            if Some(info.humanoid) == mine {
                continue;
            }
            let mut p = PlayerState::new(info.model, info.humanoid, info.root_part, Vec3::ZERO);
            p.mine = false;
            p.name = info.name;
            p.user_id = info.user_id;
            p.player = Some(info.player);
            crate::person::met(&world.scene, p.user_id, &p.name, p.model);
            world.players.push(p);
        }

        world.sounds.extend(frame.sounds);
        world.particle_bursts.extend(frame.particle_bursts);
        world.particle_changes.extend(frame.particle_changes);
    }

    /// Moves what's gliding on by a frame of this machine's.
    pub fn glide(&mut self, world: &mut World, dt: f32) {
        if self.smooth.is_empty() {
            return;
        }
        let step = dt * self.tick_rate.max(1.0);
        self.smooth.retain(|&id, g| {
            let Some(t) = world.scene.place_mut(id) else { return false };
            g.t = (g.t + step).min(1.0);
            if g.t >= 1.0 {
                t.position = g.to.position;
                t.rotation = g.to.rotation;
            } else {
                t.position = g.from.position.lerp(g.to.position, g.t);
                let (x, y, z) = g.from.quat().slerp(g.to.quat(), g.t).to_euler(glam::EulerRot::XYZ);
                t.rotation = Vec3::new(x.to_degrees(), y.to_degrees(), z.to_degrees());
            }
            world.changed.push(id);
            g.t < 1.0
        });
    }

    /// What to send the server after this machine's frame.
    pub fn collect(&mut self, world: &mut World) -> ClientFrame {
        let mut frame = ClientFrame { messages: world.net.take_sent(), bought: std::mem::take(&mut world.shop.tell), ..Default::default() };
        if let Some(me) = world.me() {
            frame.position = me.position;
            frame.path.push(me.position);
            frame.events = me.events.clone();
        }
        for &id in &self.parts {
            //(only what moves: a figure has joints and attachments too)
            if let Some(e) = world.scene.get(id).filter(|e| crate::physics::is_part(e) || crate::constraints::class(e) == "Model") {
                frame.character.push(id, &e.transform);
            }
        }
        for id in std::mem::take(&mut world.physics_moved) {
            if let Some(e) = world.scene.get(id) {
                frame.physics.push(id, &e.transform);
            }
        }
        frame
    }

    /// Brings the world up to date, keeping this machine's character where it put it, and
    /// tells its scripts what changed.
    fn apply_delta(&mut self, world: &mut World, mut delta: Delta) {
        for e in &mut delta.set {
            self.smooth.remove(&e.id); //the server put it somewhere: there
            let own = world.own_attributes.get(&e.id);
            let here = world.scene.get(e.id).and_then(|e| e.roblox.as_ref());
            if let (Some(own), Some(here), Some(new)) = (own, here, &mut e.roblox) {
                for (name, value) in here.attributes.iter().filter(|(name, _)| own.contains(*name)) {
                    new.attributes.entry(name.clone()).or_insert_with(|| value.clone());
                }
            }
        }
        let own: HashSet<EntityId> = self.parts.iter().copied().collect();
        //(where it is, that is: how big it is, the server may have changed)
        let kept: HashMap<EntityId, Transform> = delta.set.iter()
            .filter(|e| own.contains(&e.id))
            .filter_map(|e| world.scene.get(e.id).map(|c| (e.id, Transform { scale: e.transform.scale, ..c.transform.clone() })))
            .collect();
        let mut heard: Vec<Replicated> = Vec::new();
        let mut touched: Vec<EntityId> = Vec::new();
        let animations = &mut world.animations.heard;
        let mut lights = false;
        delta.apply(&mut world.scene, |id, old, new| {
            touched.push(id);
            lights |= new.or(old).and_then(|e| e.roblox.as_ref()).is_some_and(|r| crate::looks::is_light(&r.class));
            if new.and_then(|e| e.roblox.as_ref()).is_some_and(|r| r.props.contains_key(crate::animation::TOLD)) {
                animations.push(id);
            }
            //(what scripts hear of: the character's moves are this machine's own)
            let r = match (old, new) {
                (Some(old), Some(new)) if kept.contains_key(&id) => {
                    let mut new = new.clone();
                    new.transform = Transform { scale: new.transform.scale, ..old.transform.clone() };
                    Replicated::between(id, Some(old), Some(&new))
                }
                _ => Replicated::between(id, old, new),
            };
            if !r.is_nothing() {
                heard.push(r);
            }
        });
        for (id, transform) in kept {
            if let Some(t) = world.scene.place_mut(id) {
                *t = transform;
            }
        }
        if lights {
            crate::looks::relight(&mut world.scene);
        }
        world.changed.extend(touched);
        heard.sort_by_key(|r| r.id); //things before what's in them, mostly
        world.replicated.extend(heard);
    }
}

/// A figure and everything in it (one pass through the scene, normally: things are made after
/// what they're in, so come after it).
fn figure_parts(world: &World, model: EntityId) -> Vec<EntityId> {
    let mut ids = world.family(model);
    ids.sort();
    ids
}

#[cfg(all(test, feature = "roblox"))]
mod tests {
    use super::*;
    use crate::scene::RobloxData;
    use crate::character::Controls;
    use crate::testing::{Game, Place, said};

    /// Something a server script only moves goes out small, to players near it only; someone
    /// far away gets it once they come near; anything else about it goes to everyone, whole.
    #[test]
    fn moves_go_small_and_only_near() {
        let mut scene = Scene::default();
        let workspace = scene.add(Entity { name: "Workspace".into(), roblox: Some(RobloxData { class: "Workspace".into(), ..Default::default() }), ..Default::default() });
        let part = scene.add(Entity { name: "Spinner".into(), parent: Some(workspace), roblox: Some(RobloxData { class: "Part".into(), ..Default::default() }), ..Default::default() });
        let mut server = Server::new(scene, std::env::temp_dir());
        let start = server.start;
        let (near, welcome) = server.join("Near", net::PROTOCOL, start).unwrap();
        let (far, _) = server.join("Far", net::PROTOCOL, start).unwrap();
        server.world.players.iter_mut().find(|p| p.name == "Far").unwrap().position = Vec3::new(5000.0, 0.0, 0.0);
        server.step(0.05);

        let moved = |frames: &[(SeatId, ServerFrame)], seat: SeatId| -> Vec<(EntityId, Vec3, Vec3)> {
            frames.iter().find(|(s, _)| *s == seat).unwrap().1.moves.iter().collect()
        };
        let whole = |frames: &[(SeatId, ServerFrame)], seat: SeatId| -> Vec<EntityId> {
            frames.iter().find(|(s, _)| *s == seat).unwrap().1.delta.iter().flat_map(|d| d.set.iter().map(|e| e.id)).collect()
        };

        //only moved: small, near only
        let t = &mut server.world.scene.get_mut(part).unwrap().transform;
        t.position = Vec3::new(1.0, 2.0, 3.0);
        t.rotation = Vec3::new(0.0, 90.0, -45.0);
        let frames = server.step(0.05);
        let m = moved(&frames, near);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].0, part);
        assert_eq!(m[0].1, Vec3::new(1.0, 2.0, 3.0));
        assert!((m[0].2 - Vec3::new(0.0, 90.0, -45.0)).abs().max_element() < 0.01, "{:?}", m[0].2);
        assert!(moved(&frames, far).is_empty());
        assert!(!whole(&frames, near).contains(&part));

        //something else changed: whole, to everyone
        server.world.scene.get_mut(part).unwrap().color = glam::Vec4::new(1.0, 0.0, 0.0, 1.0);
        let frames = server.step(0.05);
        assert!(whole(&frames, near).contains(&part) && whole(&frames, far).contains(&part));

        //the far one comes near: catches up within a few frames
        server.world.players.iter_mut().find(|p| p.name == "Far").unwrap().position = Vec3::ZERO;
        let caught = (0..12).any(|_| {
            let frames = server.step(0.05);
            moved(&frames, far).iter().any(|(id, at, _)| *id == part && *at == Vec3::new(1.0, 2.0, 3.0))
        });
        assert!(caught, "the far player never got the move");

        //a client glides there over one server frame
        let mut world = World::new(Scene::default(), std::env::temp_dir());
        world.scene = server.world.scene.clone();
        world.scene.get_mut(part).unwrap().transform.position = Vec3::ZERO;
        let mut client = Client::default();
        client.welcome(&mut world, welcome);
        let mut moves = net::Moves::default();
        moves.push(part, &Transform { position: Vec3::new(4.0, 0.0, 0.0), ..Default::default() });
        client.apply(&mut world, ServerFrame { moves, ..Default::default() });
        client.glide(&mut world, 0.5 / client.tick_rate);
        let x = world.scene.get(part).unwrap().transform.position.x;
        assert!(x > 1.0 && x < 3.0, "halfway: {x}");
        client.glide(&mut world, 1.0);
        assert_eq!(world.scene.get(part).unwrap().transform.position.x, 4.0);
    }

    /// A loose part goes to the nearest player to simulate; where their machine puts it reaches
    /// the server and the other player, and not back to them.
    #[test]
    fn the_nearest_player_simulates_a_loose_part() {
        let mut scene = Scene::default();
        let ws = scene.add(Entity { name: "Workspace".into(), roblox: Some(RobloxData { class: "Workspace".into(), ..Default::default() }), ..Default::default() });
        let crate_part = scene.add(Entity {
            name: "Crate".into(),
            parent: Some(ws),
            shape: crate::scene::Shape::Primitive("cube".into()),
            roblox: Some(RobloxData { class: "Part".into(), can_collide: true, size: Some(Vec3::splat(2.0)), ..Default::default() }),
            ..Default::default()
        });
        let mut server = Server::new(scene, std::env::temp_dir());
        let start = server.start;
        let (near, _) = server.join("Near", net::PROTOCOL, start).unwrap();
        let (far, _) = server.join("Far", net::PROTOCOL, start).unwrap();
        server.world.players.iter_mut().find(|p| p.name == "Near").unwrap().position = Vec3::new(5.0, 0.0, 0.0);
        server.world.players.iter_mut().find(|p| p.name == "Far").unwrap().position = Vec3::new(100.0, 0.0, 0.0);
        let frames = server.step(0.05);
        let owned = |frames: &[(SeatId, ServerFrame)], seat: SeatId| frames.iter().find(|(s, _)| *s == seat).unwrap().1.owned.clone();
        assert_eq!(owned(&frames, near), Some(vec![crate_part]));
        assert_eq!(owned(&frames, far), Some(vec![]));
        //only said again when it changes
        assert_eq!(owned(&server.step(0.05), near), None);

        //the near one's machine moves it
        let mut physics = net::Moves::default();
        physics.push(crate_part, &Transform { position: Vec3::new(3.0, 1.0, 0.0), ..Default::default() });
        server.receive(near, ClientFrame { physics: physics.clone(), ..Default::default() });
        let frames = server.step(0.05);
        assert_eq!(server.world.scene.get(crate_part).unwrap().transform.position, Vec3::new(3.0, 1.0, 0.0));
        let moved = |frames: &[(SeatId, ServerFrame)], seat: SeatId| frames.iter().find(|(s, _)| *s == seat).unwrap().1.moves.iter().map(|(id, _, _)| id).collect::<Vec<_>>();
        assert_eq!(moved(&frames, far), vec![crate_part]);
        assert!(moved(&frames, near).is_empty());

        //the far one can't move what isn't theirs
        let mut cheat = net::Moves::default();
        cheat.push(crate_part, &Transform { position: Vec3::new(50.0, 1.0, 0.0), ..Default::default() });
        server.receive(far, ClientFrame { physics: cheat, ..Default::default() });
        server.step(0.05);
        assert_eq!(server.world.scene.get(crate_part).unwrap().transform.position.x, 3.0);
    }

    /// A game with its own character controls (Roblox's Platformer template): it reads what the
    /// keys ask of the Humanoid, stops the usual jump, and moves the character itself.
    #[test]
    fn scripts_move_the_character_their_own_way() {
        let mut place = Place::new("controls");
        place.part("Ground", "Part", Vec3::ZERO, Vec3::new(400.0, 1.0, 400.0));
        place.script(Side::Client, r#"
            local RunService = game:GetService("RunService")
            local character = game:GetService("Players").LocalPlayer.Character
            local humanoid, root = character:WaitForChild("Humanoid"), character:WaitForChild("HumanoidRootPart")
            local frame = 0
            RunService:BindToRenderStep("Controls", Enum.RenderPriority.Last.Value, function()
                frame += 1
                local asked = humanoid:GetMoveVelocity() / humanoid.WalkSpeed
                if frame == 59 then print("asked", math.round(asked.Magnitude), humanoid.Jump, humanoid.FloorMaterial.Name) end
                humanoid.Jump = false
                humanoid:Move(asked * 0.5)
                if frame == 60 then print("half speed", math.round(root.AssemblyLinearVelocity.Magnitude), humanoid:GetState().Name) end
                if frame == 61 then
                    humanoid:ChangeState(Enum.HumanoidStateType.Jumping)
                elseif frame == 64 then
                    print("jumped", root.AssemblyLinearVelocity.Y > 20, humanoid:GetState().Name, humanoid.FloorMaterial.Name)
                    local attachment = Instance.new("Attachment")
                    attachment.Parent = root
                    local dash = Instance.new("LinearVelocity")
                    dash.Attachment0 = attachment
                    dash.RelativeTo = Enum.ActuatorRelativeTo.Attachment0
                    dash.MaxForce = math.huge
                    dash.VectorVelocity = Vector3.new(0, 0, -40)
                    dash.Parent = root
                elseif frame == 70 then
                    local v = root.AssemblyLinearVelocity
                    print("dashes ahead", math.round(v:Dot(root.CFrame.LookVector * Vector3.new(1, 0, 1))))
                end
            end)
        "#);
        let mut game = Game::start(&place.scene, &place.project);
        for _ in 0..90 {
            game.step(1.0 / 60.0, Controls { walk: glam::Vec2::Y, jump: true, ..Default::default() });
        }
        assert_eq!(said(&game.world, ""), ["asked 1 true Grass", "half speed 8 Running", "jumped true Jumping Air", "dashes ahead 40"]);
    }

    /// Out of a car that turns jumping off, the way Roblox's own racing game does it: getting up,
    /// waiting for the seat's weld to go, and moving beside it.
    #[test]
    fn a_player_gets_out_of_a_car() {
        let mut place = Place::new("car_exit");
        place.part("Ground", "Part", Vec3::new(0.0, -0.5, 0.0), Vec3::new(100.0, 1.0, 100.0));
        place.part("Seat", "VehicleSeat", Vec3::new(10.0, 1.0, 0.0), Vec3::new(2.0, 1.0, 2.0));
        place.script(Side::Server, r#"
            game:GetService("Players").PlayerAdded:Connect(function(player)
                task.wait(0.2)
                workspace.Seat:Sit(player.Character.Humanoid)
            end)
        "#);
        place.script(Side::Client, r#"
            local character = game:GetService("Players").LocalPlayer.Character
            local humanoid = character:WaitForChild("Humanoid")
            humanoid:SetStateEnabled(Enum.HumanoidStateType.Jumping, false)
            local weld = workspace.Seat:WaitForChild("SeatWeld")
            task.wait(0.5)
            print("sat", humanoid.Sit)
            humanoid:ChangeState(Enum.HumanoidStateType.GettingUp)
            repeat weld.AncestryChanged:Wait() until not weld:IsDescendantOf(game)
            character:PivotTo(CFrame.new(20, 3, 0))
            humanoid:SetStateEnabled(Enum.HumanoidStateType.Jumping, true)
            print("out", humanoid.Sit, workspace.Seat.Occupant)
        "#);
        let mut game = Game::start(&place.scene, &place.project);
        //(jumping doesn't get them out)
        (0..70).for_each(|i| game.step(1.0 / 30.0, Controls { jump: i == 20, ..Default::default() }));
        assert_eq!(said(&game.world, "sat"), ["sat true"]);
        assert_eq!(said(&game.world, "out"), ["out false nil"]);
        assert!((game.world.me().unwrap().position.x - 20.0).abs() < 0.5);
    }

    /// A server script seats the player; their machine holds the character on the seat; both
    /// hear about it; jumping gets them up again, and the server hears that too.
    #[test]
    fn a_player_sits_down_and_jumps_up() {
        let mut place = Place::new("seat");
        place.part("Ground", "Part", Vec3::new(0.0, -0.5, 0.0), Vec3::new(100.0, 1.0, 100.0));
        let seat = place.part("Seat", "Seat", Vec3::new(10.0, 1.0, 0.0), Vec3::new(2.0, 1.0, 2.0));
        place.script(Side::Server, r#"
            local seat = workspace.Seat
            seat:GetPropertyChangedSignal("Occupant"):Connect(function()
                print("occupant", seat.Occupant and seat.Occupant.Parent.Name or "nobody", seat:FindFirstChild("SeatWeld") ~= nil)
            end)
            game:GetService("Players").PlayerAdded:Connect(function(player)
                task.wait(0.2)
                seat:Sit(player.Character.Humanoid)
            end)
        "#);
        place.script(Side::Client, r#"
            local me = game:GetService("Players").LocalPlayer
            local humanoid = me.Character:WaitForChild("Humanoid")
            humanoid.Seated:Connect(function(active, part)
                print("seated", active, part and part.Name or "none", humanoid.Sit, workspace.Seat.Occupant == humanoid)
            end)
        "#);
        let mut game = Game::start(&place.scene, &place.project);
        for frame in 0..60 {
            //(sitting at 1.3 s, jumping at 1.5 s)
            game.step(1.0 / 30.0, Controls { jump: frame == 45, ..Default::default() });
            let me = game.world.me().unwrap();
            if frame == 40 {
                assert_eq!(me.seat, Some(seat), "sitting");
                assert!((me.position - Vec3::new(10.0, 2.0, 0.0)).length() < 0.2, "on the seat (hips on its top): {}", me.position);
            }
        }
        assert_eq!(game.world.me().unwrap().seat, None, "jumped up");
        assert_eq!(said(&game.server.world, "occupant"), ["occupant Ana true", "occupant nobody false"]);
        assert_eq!(said(&game.world, "seated"), ["seated true Seat true true", "seated false none false false"]);
    }

    /// A ProximityPrompt: hidden far away; near, shown with Roblox's default look (its key,
    /// ActionText, ObjectText); a tap shorter than HoldDuration doesn't trigger it, holding does,
    /// on the client and the server, with ProximityPromptService's events; the server switching it
    /// off (as a car does once someone's in it) hides it.
    #[test]
    fn a_prompt_shows_and_triggers_when_held() {
        let mut place = Place::new("prompt");
        place.part("Ground", "Part", Vec3::new(0.0, -0.5, 0.0), Vec3::new(200.0, 1.0, 200.0));
        let door = place.part("Door", "Part", Vec3::new(0.0, 3.0, -40.0), Vec3::new(4.0, 6.0, 1.0));
        let prompt = place.add("Prompt", "ProximityPrompt", Some(door));
        //(Enabled as a place saves it: scripts switching it off must win over this)
        let props = serde_json::json!({"ActionText": "Open", "ObjectText": "Door", "HoldDuration": 0.3, "Enabled": true});
        place.scene.get_mut(prompt).unwrap().roblox.as_mut().unwrap().props = serde_json::from_value(props).unwrap();
        place.script(Side::Server, r#"
            local prompt = workspace.Door.Prompt
            prompt.Triggered:Connect(function(player)
                print("server triggered", player.Name)
                prompt.Enabled = false
            end)
            local pps = game:GetService("ProximityPromptService")
            pps.PromptButtonHoldBegan:Connect(function(p, player) print("server hold began", p.Name, player.Name) end)
            pps.PromptButtonHoldEnded:Connect(function(p, player) print("server hold ended", p.Name, player.Name) end)
            pps.PromptTriggered:Connect(function(p, player) print("server service triggered", p.Name, player.Name) end)
        "#);
        place.script(Side::Client, r#"
            local pps = game:GetService("ProximityPromptService")
            local me = game:GetService("Players").LocalPlayer
            pps.PromptShown:Connect(function(p)
                print("client shown", p.Parent.Name)
                task.wait(0.1)
                local g = me.PlayerGui:FindFirstChild("ProximityPrompt")
                local bg = g and g.Background
                print("client ui", g and g.Adornee and g.Adornee.Name, bg and bg.Key.KeyLabel.Text, bg and bg.ActionText.Text, bg and bg.ObjectText.Text)
            end)
            pps.PromptHidden:Connect(function(p)
                print("client hidden", p.Parent.Name, me.PlayerGui:FindFirstChild("ProximityPrompt") == nil, p.Enabled)
            end)
            workspace.Door.Prompt.Triggered:Connect(function(player) print("client triggered", player.Name) end)
        "#);
        let mut game = Game::start(&place.scene, &place.project);
        let e = crate::names::key("e").unwrap().0 as usize;
        for frame in 0..120 {
            //up to the door at 0.7 s; a tap (0.2 s) at 1.3 s; a hold (0.5 s) from 2 s; away at 3 s
            game.world.input = crate::scripting::Input::empty();
            game.world.input.pressed[e] = frame == 39 || frame == 60;
            game.world.input.held[e] = (39..45).contains(&frame) || (60..75).contains(&frame);
            if frame == 20 || frame == 90 {
                game.world.me_mut().unwrap().teleport = Some(Vec3::new(0.0, 3.0, if frame == 20 { -35.0 } else { 30.0 }));
            }
            game.step(1.0 / 30.0, Controls::default());
        }
        assert_eq!(said(&game.world, "client"), [
            "client shown Door", "client ui Door E Open Door", "client triggered Ana", "client hidden Door true false",
        ]);
        assert_eq!(said(&game.server.world, "server"), [
            "server hold began Prompt Ana", "server hold ended Prompt Ana",
            "server hold began Prompt Ana", "server triggered Ana", "server service triggered Prompt Ana", "server hold ended Prompt Ana",
        ]);
    }

    /// A place played by two clients on one server: each sees the other join, what the server
    /// changes reaches both (and their scripts hear of it), remotes go to the right player, what
    /// a client makes stays its own, and each one's character's position reaches the server.
    #[test]
    fn two_clients_play_on_one_server() {
        let mut place = Place::new("host");
        let storage = place.add("ReplicatedStorage", "ReplicatedStorage", None);
        place.add("Ping", "RemoteEvent", Some(storage));
        let status = place.add("Status", "StringValue", Some(storage));
        place.script(Side::Server, r#"
            local rs = game:GetService("ReplicatedStorage")
            local Players = game:GetService("Players")
            Players.PlayerAdded:Connect(function(player)
                print("joined", player.Name, player.UserId, player.Character ~= nil)
                player:SetAttribute("Coins", #player.Name * 10)
            end)
            Players.PlayerRemoving:Connect(function(player)
                print("left", player.Name, player.UserId, player:GetAttribute("Coins"), #Players:GetPlayers())
            end)
            task.wait(0.1)
            rs.Status.Value = "go"
            for _, p in ipairs(Players:GetPlayers()) do p:SetAttribute("Coins", p:GetAttribute("Coins") + 1) end
            local part = Instance.new("Part")
            part.Name = "Made"
            part.Parent = workspace
            rs.Ping.OnServerEvent:Connect(function(from, message)
                print("server got", message, "from", from.Name, math.floor(from.Character.HumanoidRootPart.Position.X))
                rs.Ping:FireClient(from, "back to " .. from.Name)
            end)
        "#);
        place.script(Side::Client, r#"
            local rs = game:GetService("ReplicatedStorage")
            local Players = game:GetService("Players")
            local me = Players.LocalPlayer
            print("I am", me.Name, "with", me:GetAttribute("Coins"))
            me:GetAttributeChangedSignal("Coins"):Connect(function() print("coins", me:GetAttribute("Coins")) end)
            rs.Status.Changed:Connect(function(v) print("status", v) end)
            workspace.ChildAdded:Connect(function(c) if c.Name == "Made" then print("added Made") end end)
            rs.Ping.OnClientEvent:Connect(function(m) print("got", m) end)
            local mine = Instance.new("Folder")
            mine.Name = "Mine" .. me.Name
            mine.Parent = workspace
            task.wait(0.4)
            local names = {}
            for _, p in ipairs(Players:GetPlayers()) do table.insert(names, p.Name) end
            table.sort(names)
            print("players", table.concat(names, " "))
            rs.Ping:FireServer("hi")
        "#);

        let mut server = Server::new(place.scene.clone(), place.project.clone());
        let mut clients: Vec<(SeatId, Client, World)> = Vec::new();
        for _ in 0..2 {
            let mut world = World::new(place.scene.clone(), place.project.clone());
            let (seat, welcome) = server.join("Ana", net::PROTOCOL, net::fingerprint(&place.scene)).unwrap();
            let mut client = Client::default();
            client.welcome(&mut world, welcome);
            clients.push((seat, client, world));
        }
        assert!(server.join("Bo", net::PROTOCOL, 12345).is_err(), "a different world is refused");
        let mut client_scripts: Vec<Scripts> = (0..2).map(|_| Scripts::for_side(Side::Client)).collect();
        let mut pending: Vec<ClientFrame> = vec![ClientFrame::default(); 2];
        for frame in 0..60 {
            let dt = 1.0 / 60.0;
            for (i, (seat, _, _)) in clients.iter().enumerate() {
                server.receive(*seat, std::mem::take(&mut pending[i]));
            }
            //(and as it would arrive over a network: as data)
            let frames = server.step(dt);
            for (i, (seat, client, world)) in clients.iter_mut().enumerate() {
                if let Some((_, f)) = frames.iter().find(|(s, _)| s == seat) {
                    let f: ServerFrame = serde_json::from_str(&serde_json::to_string(f).unwrap()).unwrap();
                    client.apply(world, f);
                }
                world.time = frame as f32 * dt;
                client_scripts[i].update(world, dt);
                //each walks its own way
                let x = frame as f32 * if i == 0 { 0.5 } else { -0.5 };
                let root = world.me().unwrap().root_part;
                world.me_mut().unwrap().position.x = x;
                world.scene.get_mut(root).unwrap().transform.position.x = x;
                pending[i] = client.collect(world);
            }
        }
        let server_said = said(&server.world, "");
        for name in ["Ana", "Ana2"] {
            let line = format!("joined {name} {} true", net::user_id(name));
            assert!(server_said.contains(&line), "expected {line:?} from the server in {server_said:#?}");
        }
        //each one's remote, from them, after their character had walked its own way (~0.4s in)
        for (name, sign) in [("Ana", 1.0), ("Ana2", -1.0)] {
            let prefix = format!("server got hi from {name} ");
            let got = server_said.iter().find(|s| s.starts_with(&prefix)).unwrap_or_else(|| panic!("no remote from {name} in {server_said:#?}"));
            let x: f32 = got[prefix.len()..].parse().unwrap();
            assert!(x * sign >= 5.0, "the server knows where {name}'s character is: {got}");
        }
        for (i, (_, _, world)) in clients.iter().enumerate() {
            let said = said(world, "");
            let me = if i == 0 { "Ana" } else { "Ana2" };
            let (start, coins) = if i == 0 { ("with 30", "coins 31") } else { ("with 40", "coins 41") };
            let back = format!("got back to {me}");
            for line in [&format!("I am {me} {start}"), coins, "status go", "added Made", "players Ana Ana2", &back] {
                assert!(said.iter().any(|s| s == line), "expected {line:?} on client {i} in {said:#?}");
            }
            //only its own folder, made in its own ids
            let mine = world.scene.entities.iter().find(|e| e.name == format!("Mine{me}")).expect("its own folder");
            assert!(mine.id > CLIENT_IDS);
            let other = if i == 0 { "MineAna2" } else { "MineAna" };
            assert!(!world.scene.entities.iter().any(|e| e.name == other));
            assert_eq!(world.scene.get(status).unwrap().roblox.as_ref().unwrap().props.get("Value"), Some(&serde_json::json!("go")));
            //both figures are in everyone's world
            assert!(world.scene.entities.iter().any(|e| e.name == "Ana" && e.parent == Some(place.workspace)));
            assert!(world.scene.entities.iter().any(|e| e.name == "Ana2" && e.parent == Some(place.workspace)));
        }
        assert!(!server.world.scene.entities.iter().any(|e| e.name.starts_with("Mine")));

        //one leaves: their figure goes from the other's world
        let (seat, _, _) = &clients[1];
        server.leave(*seat);
        let frames = server.step(1.0 / 60.0);
        let (seat0, client0, world0) = &mut clients[0];
        let f = frames.into_iter().find(|(s, _)| s == seat0).unwrap().1;
        client0.apply(world0, f);
        assert!(!world0.scene.entities.iter().any(|e| e.name == "Ana2" && e.parent == Some(place.workspace)));
        assert_eq!(world0.players.len(), 1);
        //and the server's scripts said goodbye while they were still there
        assert!(server.world.logs.iter().any(|l| l.text.trim() == "left Ana2 6383605946 41 1"), "{:#?}", server.world.logs.iter().map(|l| &l.text).collect::<Vec<_>>());
    }

    /// Plays a real scene for a while and prints what its scripts said (each line once, with how
    /// often): MOBIUS_TEST_PROJECT=<folder> MOBIUS_TEST_SCENE=<scene, from the project>
    /// [MOBIUS_TEST_SECONDS=20] [MOBIUS_TEST_KEYS="2 7 w, 3 3.2 space"] (from and to, in seconds)
    /// cargo test --release -- --ignored play_scene_from_env --nocapture
    #[test]
    #[ignore]
    fn play_scene_from_env() {
        let var = |name: &str| std::env::var(format!("MOBIUS_TEST_{name}")).ok();
        let (Some(project), Some(scene)) = (var("PROJECT"), var("SCENE")) else { return };
        let project = std::path::PathBuf::from(project);
        crate::terrain::set_project(&project);
        let mut game = Game::start(&crate::scene::load_scene(&project.join(scene)).unwrap(), &project);
        let keys = var("KEYS").unwrap_or_default();
        let keys: Vec<(f32, f32, &str)> = keys.split(',').filter_map(|k| {
            let mut k = k.split_whitespace();
            Some((k.next()?.parse().ok()?, k.next()?.parse().ok()?, k.next()?))
        }).collect();
        let seconds: f32 = var("SECONDS").and_then(|s| s.parse().ok()).unwrap_or(20.0);
        let started = std::time::Instant::now();
        let mut took = Vec::new();
        while game.world.time < seconds {
            let (dt, now) = (1.0 / 120.0, game.world.time);
            let held = |name: &str| keys.iter().any(|(from, to, k)| *k == name && (*from..*to).contains(&now));
            let axis = |plus, minus| held(plus) as i32 as f32 - held(minus) as i32 as f32;
            let controls = Controls { walk: glam::Vec2::new(axis("d", "a"), axis("w", "s")), jump: held("space"), ..Default::default() };
            let before = std::mem::replace(&mut game.world.input, crate::scripting::Input::empty()).held;
            for (_, _, name) in keys.iter().filter(|k| held(k.2)) {
                let key = crate::names::key(name).unwrap().0 as usize;
                game.world.input.held[key] = true;
                game.world.input.pressed[key] = !before[key];
            }
            let step = std::time::Instant::now();
            game.step(dt, controls);
            took.push(step.elapsed().as_secs_f32() * 1000.0);
            //(no faster than it'd be played: scripts time things with os.clock)
            std::thread::sleep(std::time::Duration::from_secs_f32(game.world.time).saturating_sub(started.elapsed()));
        }
        took.drain(..took.len() / 2); //(once it's settled)
        took.sort_by(f32::total_cmp);
        println!("server and client took {:.2} ms a frame, {:.2} at worst (1 in 20)", took[took.len() / 2], took[took.len() * 19 / 20]);
        for (side, world) in [("server", &game.server.world), ("client", &game.world)] {
            let mut lines: Vec<(String, u32)> = Vec::new();
            for log in &world.logs {
                let line = format!("{:?} {}", log.level, log.text.trim());
                match lines.iter_mut().find(|l| l.0 == line) {
                    Some(l) => l.1 += 1,
                    None => lines.push((line, 1)),
                }
            }
            println!("---- {side}: {} objects, {} lines", world.scene.entities.len(), world.logs.len());
            for (line, times) in lines {
                println!("{times:5}x {line}");
            }
        }
        println!("the player ended up at {}", game.world.me().unwrap().position);
    }
}
