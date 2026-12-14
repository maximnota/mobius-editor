//! Groundwork for multiplayer: what goes between a game's server and its clients.
//!
//! Roblox games are written as a server (Scripts) and clients (LocalScripts) that talk through
//! RemoteEvents and RemoteFunctions, while the server's world is copied ("replicated") out to
//! every client. Mobius still runs both sides in one process, but they already talk the way they
//! will over a network:
//!
//! - remote calls are `Message`s of plain data (`serde_json` values: no live tables, functions or
//!   references cross between the sides, as on Roblox), queued in a `Network` and delivered on
//!   the next frame, never during the call;
//! - copies of the world are kept up to date with `Delta`s, the changes from one state of the
//!   scene to the next.
//!
//! A network transport only has to carry these (they're all serde types) instead of the loopback.
use serde::{Deserialize, Serialize};

use crate::scene::{Changes, Entity, EntityId, Scene, Transform};
use glam::Vec3;

use super::{PlayerEvent, SoundCmd};

/// Changes whenever what's below does: a client and server must speak the same one.
pub const PROTOCOL: u32 = 7;

/// How many frames a second the game server runs and sends (unless `MOBIUS_TICK_RATE` says).
pub const TICK_RATE: f32 = 20.0;

/// What a client sends the server.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ToServer {
    /// The first thing: who's joining, and which world they have (see `fingerprint`).
    Hello { name: String, protocol: u32, scene: u64 },
    /// Every frame after the `Welcome`.
    Frame(ClientFrame),
}

/// A client's frame: its remote calls, and its player, whom it moves itself.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ClientFrame {
    pub messages: Vec<Message>,
    pub position: Vec3,
    pub events: Vec<PlayerEvent>,
    /// The character's parts, where the client put them.
    pub character: Moves,
    /// Where its player was each of its frames since the last one it sent (the server feels
    /// touches all along the way, not only where it ended up).
    #[serde(default)]
    pub path: Vec<Vec3>,
    /// Loose parts this client simulates (the server gave it them), where they went.
    #[serde(default)]
    pub physics: Moves,
    /// What came of what was offered for sale: (product, bought).
    #[serde(default)]
    pub bought: Vec<(u64, bool)>,
}

impl ClientFrame {
    /// Several frames as one (the client sends fewer than it plays, the server reads fewer than
    /// arrive): all their calls, events and path, and the latest of the rest.
    pub fn merge(&mut self, later: ClientFrame) {
        self.messages.extend(later.messages);
        self.events.extend(later.events);
        self.path.extend(later.path);
        self.bought.extend(later.bought);
        self.physics.0.extend(later.physics.0); //(in order: the later ones win)
        self.position = later.position;
        if !later.character.is_empty() {
            self.character = later.character;
        }
    }
}

/// What the server sends a client.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ToClient {
    Welcome(Welcome),
    Frame(ServerFrame),
    /// Not let in (or sent away): why.
    Refused(String),
    /// Sent to another place of the game, or another server of it.
    Goes(Destination),
}

/// Where in a game to play. Each may be empty: wherever there's room, in the place it starts with.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Destination {
    /// The place's scene.
    pub place: String,
    /// The server, by its number (`Here::server`).
    pub server: String,
    /// A private or reserved server's code.
    pub code: String,
    /// Says who they are to the hub.
    #[serde(default)]
    pub ticket: String,
}

/// Which server of a game this is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Here {
    /// The place's scene ("": the one the game starts with).
    pub place: String,
    /// Its number (JobId).
    pub server: String,
    /// A private server's own number (not its code), and whose it is (0: one scripts reserved).
    pub private: String,
    pub owner: u64,
    pub max_players: usize,
    /// For a client: what its player came with (TeleportService's data), and its friends.
    #[serde(default)]
    pub arrived: serde_json::Value,
    #[serde(default)]
    pub friends: serde_json::Value,
    /// The game's groups, and who made it (they're each one's owner; "*": anyone, trying it out).
    /// Only where nobody can play under another's name.
    #[serde(default)]
    pub groups: Vec<crate::project::Group>,
    #[serde(default)]
    pub maker: String,
}

/// Joining: the player's figure, and everything that changed in the world since the server
/// started (the client loaded the same world the server started with).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Welcome {
    pub name: String,
    pub user_id: u64,
    pub model: EntityId,
    pub humanoid: EntityId,
    pub root_part: EntityId,
    pub delta: Delta,
    /// The server's frames a second.
    pub tick_rate: f32,
    pub here: Here,
}

/// Lighting's properties, as `rbx::set_lighting` takes them.
pub type Lit = std::collections::BTreeMap<String, Vec<f32>>;

/// The server's frame, for one client.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ServerFrame {
    /// What the server's scripts set Lighting's properties to (all of them, when one changes).
    #[serde(default)]
    pub lighting: Option<Lit>,
    pub delta: Option<Delta>,
    pub messages: Vec<Message>,
    /// What the server changed about this client's player.
    pub you: PlayerPatch,
    /// Everyone playing (this client too).
    pub players: Vec<PlayerInfo>,
    pub sounds: Vec<SoundCmd>,
    pub particle_bursts: Vec<(EntityId, u32)>,
    pub particle_changes: Vec<EntityId>,
    /// Things that only moved (scripts moving them, other players' characters), near this
    /// client: sent small, instead of in `delta` whole.
    pub moves: Moves,
    /// The loose assemblies (by root part) this client simulates now, when that changed.
    #[serde(default)]
    pub owned: Option<Vec<EntityId>>,
    /// What's for sale and what this player owns, when that changed; and what scripts offer them.
    #[serde(default)]
    pub shop: Option<crate::shop::News>,
    #[serde(default)]
    pub offers: Vec<u64>,
}

/// What goes over the network, as bytes (MessagePack, with field names: changes to a type that
/// add a field with a default still read).
pub fn encode<T: Serialize>(value: &T) -> Vec<u8> {
    rmp_serde::to_vec_named(value).unwrap_or_default()
}

pub fn decode<'a, T: Deserialize<'a>>(bytes: &'a [u8]) -> Result<T, String> {
    rmp_serde::from_slice(bytes).map_err(|e| e.to_string())
}

/// Entities that moved, packed: each one's id (LEB128), position (3 × f32) and rotation (3 ×
/// i16, degrees in 1/65536ths of a turn): about 21 bytes, where a whole entity is hundreds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Moves(pub Vec<u8>);

impl Moves {
    pub fn push(&mut self, id: EntityId, t: &Transform) {
        let mut v = id;
        loop {
            let byte = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                self.0.push(byte);
                break;
            }
            self.0.push(byte | 0x80);
        }
        for f in t.position.to_array() {
            self.0.extend(f.to_le_bytes());
        }
        for deg in t.rotation.to_array() {
            let turn = (deg / 360.0).rem_euclid(1.0);
            let q = ((turn * 65536.0).round() as i64 & 0xffff) as u16;
            self.0.extend(q.to_le_bytes());
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// (id, position, rotation in degrees), in the order pushed; stops at anything malformed.
    pub fn iter(&self) -> impl Iterator<Item = (EntityId, Vec3, Vec3)> + '_ {
        let b = &self.0;
        let mut i = 0;
        std::iter::from_fn(move || {
            let mut id: u64 = 0;
            let mut shift = 0;
            loop {
                let byte = *b.get(i)?;
                i += 1;
                id |= ((byte & 0x7f) as u64) << shift;
                if byte & 0x80 == 0 {
                    break;
                }
                shift += 7;
                if shift > 63 {
                    return None;
                }
            }
            let rest = b.get(i..i + 18)?;
            i += 18;
            let f = |k: usize| f32::from_le_bytes([rest[k], rest[k + 1], rest[k + 2], rest[k + 3]]);
            let r = |k: usize| {
                let deg = u16::from_le_bytes([rest[k], rest[k + 1]]) as f32 / 65536.0 * 360.0;
                if deg > 180.0 { deg - 360.0 } else { deg }
            };
            Some((id, Vec3::new(f(0), f(4), f(8)), Vec3::new(r(12), r(14), r(16))))
        })
    }
}

impl Serialize for Moves {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_bytes(&self.0)
    }
}

impl<'de> Deserialize<'de> for Moves {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Bytes;
        impl<'de> serde::de::Visitor<'de> for Bytes {
            type Value = Moves;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("bytes")
            }
            fn visit_bytes<E: serde::de::Error>(self, v: &[u8]) -> Result<Moves, E> {
                Ok(Moves(v.to_vec()))
            }
            fn visit_byte_buf<E: serde::de::Error>(self, v: Vec<u8>) -> Result<Moves, E> {
                Ok(Moves(v))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Moves, A::Error> {
                let mut v = Vec::new();
                while let Some(b) = seq.next_element::<u8>()? {
                    v.push(b);
                }
                Ok(Moves(v))
            }
        }
        d.deserialize_bytes(Bytes)
    }
}

/// The server is in charge of a player's health and the like: what it changed since last frame.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PlayerPatch {
    /// Their Player object, once the server has made it.
    pub player: Option<EntityId>,
    pub health: Option<f32>,
    pub max_health: Option<f32>,
    pub walk_speed: Option<f32>,
    pub jump_power: Option<f32>,
    pub respawn_time: Option<f32>,
    pub spawn: Option<Vec3>,
    pub teleport: Option<Vec3>,
    /// Scripts made them come back (Player:LoadCharacter).
    pub respawn: bool,
    /// Sat down (Some(seat)) or got up (Some(None)).
    #[serde(default)]
    pub seat: Option<Option<EntityId>>,
}

/// Someone playing, as everyone sees them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlayerInfo {
    pub name: String,
    pub user_id: u64,
    pub player: EntityId,
    pub model: EntityId,
    pub humanoid: EntityId,
    pub root_part: EntityId,
}

/// A player's UserId: always the same for the same name, as games save progress by it.
pub fn user_id(name: &str) -> u64 {
    1 + name.bytes().fold(5381u64, |h, b| h.wrapping_mul(33) ^ b as u64) % 9_999_999_999
}

/// Which world a scene is, as it was loaded: a client can only join a server that started from
/// the same one.
pub fn fingerprint(scene: &Scene) -> u64 {
    scene.entities.iter().fold(scene.next_id.wrapping_mul(0x9e3779b97f4a7c15), |h, e| {
        let mut v = h ^ e.id.wrapping_mul(0xbf58476d1ce4e5b9);
        for b in e.name.bytes() {
            v = (v ^ b as u64).wrapping_mul(0x100000001b3);
        }
        v.rotate_left(17)
    })
}

/// Ids from here up are made by a client, for things only it has (its own GUIs, effects...), so
/// they never clash with the server's: the server's ids would have to pass a trillion first.
pub const CLIENT_IDS: EntityId = 1 << 40;

/// Which side of the game a script runs on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Side {
    Server,
    Client,
}

impl Side {
    pub fn name(self) -> &'static str {
        match self {
            Side::Server => "server",
            Side::Client => "client",
        }
    }

    pub fn from_name(name: &str) -> Option<Side> {
        match name {
            "server" => Some(Side::Server),
            "client" => Some(Side::Client),
            _ => None,
        }
    }
}

/// Who a player is to the server (the Player instance's id on the server).
pub type PlayerId = EntityId;

/// What a message is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Kind {
    /// RemoteEvent: FireServer, FireClient, FireAllClients.
    Event,
    /// RemoteFunction: InvokeServer, InvokeClient; the caller waits for the `Reply` with this number.
    Invoke(u64),
    /// The answer to an `Invoke`.
    Reply(u64),
    /// A client's player used a ProximityPrompt (`remote`): its Triggered fires on the server.
    Prompt,
    /// A client's player equipped, unequipped or used a Tool (`remote`; the action is the argument).
    Tool,
    /// Anything else the two sides' Roblox API tell each other: "+" and its name.
    Other(String),
}

/// One remote call on its way.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    /// The side it goes to.
    pub to: Side,
    /// The player it comes from (to the server) or goes to (to a client); None: every client.
    pub player: Option<PlayerId>,
    /// The RemoteEvent or RemoteFunction.
    pub remote: EntityId,
    pub kind: Kind,
    /// The arguments (or results), encoded by the scripts runtime: plain data only.
    pub args: serde_json::Value,
}

/// Remote calls waiting to be delivered: sent during one frame, delivered at the start of the
/// next (over a network, later still), so nothing can rely on a remote arriving at once.
#[derive(Default, Debug)]
pub struct Network {
    outbox: Vec<Message>,
    inbox: Vec<Message>,
    /// The other side is in another world (see `host`): what's sent waits there to be carried
    /// over, instead of coming straight back to this world's scripts.
    pub split: bool,
    /// Remote calls sent, since play started (for tests and profiling).
    pub sent: u64,
}

impl Network {
    pub fn send(&mut self, message: Message) {
        self.sent += 1;
        self.outbox.push(message);
    }

    /// What's arrived for this world's scripts, oldest first, to deliver.
    pub fn take(&mut self) -> Vec<Message> {
        let mut arrived = std::mem::take(&mut self.inbox);
        if !self.split {
            arrived.append(&mut self.outbox);
        }
        arrived
    }

    /// What this world sent, to carry to the other side.
    pub fn take_sent(&mut self) -> Vec<Message> {
        std::mem::take(&mut self.outbox)
    }

    /// Messages carried over from the other side.
    pub fn receive(&mut self, messages: Vec<Message>) {
        self.inbox.extend(messages);
    }
}

/// What changed in the world from one state to the next: what to send a client that has the first.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Delta {
    /// New entities, and ones that changed (sent whole: entities are small).
    pub set: Vec<Entity>,
    /// Entities that are gone.
    pub removed: Vec<EntityId>,
    /// The server scene's next id.
    pub next_id: EntityId,
    /// `set` is the whole world: anything else the replica has from the server is gone.
    pub full: bool,
}

impl Delta {
    /// The changes a scene kept (see `Scene::track_changes`), without comparing anything.
    pub fn of_changes(scene: &Scene, changes: &Changes) -> Delta {
        let mut delta = Delta { next_id: scene.next_id, ..Default::default() };
        if changes.all {
            delta.set = scene.entities.iter().filter(|e| !crate::ground::is_made(e)).cloned().collect();
            delta.full = true;
            return delta;
        }
        for &id in &changes.ids {
            match scene.get(id) {
                //(tiles of terrain each machine makes for itself)
                Some(e) if crate::ground::is_made(e) => {}
                Some(e) => delta.set.push(e.clone()),
                None => delta.removed.push(id),
            }
        }
        delta
    }

    pub fn is_empty(&self) -> bool {
        self.set.is_empty() && self.removed.is_empty() && !self.full
    }

    /// Brings a copy of the world up to date, telling `changed` about each entity that changed:
    /// what it was and what it is (None: it wasn't there, or isn't now). What the replica made
    /// itself (ids from `CLIENT_IDS`) stays, unless what it was in went.
    pub fn apply(self, scene: &mut Scene, mut changed: impl FnMut(EntityId, Option<&Entity>, Option<&Entity>)) {
        let mut touched = false;
        let mut gone: std::collections::HashSet<EntityId> = self.removed.iter().copied().collect();
        if self.full {
            let kept: std::collections::HashSet<EntityId> = self.set.iter().map(|e| e.id).collect();
            gone.extend(scene.entities.iter().map(|e| e.id).filter(|id| *id < CLIENT_IDS && !kept.contains(id)));
        }
        if !gone.is_empty() {
            //and whatever was in them (things the replica made itself, under what the server removed)
            loop {
                let before = gone.len();
                for e in &scene.entities {
                    if e.parent.is_some_and(|p| gone.contains(&p)) {
                        gone.insert(e.id);
                    }
                }
                if gone.len() == before {
                    break;
                }
            }
            for e in scene.entities.iter().filter(|e| gone.contains(&e.id)) {
                changed(e.id, Some(e), None);
            }
            scene.entities.retain(|e| !gone.contains(&e.id));
            gone.into_iter().for_each(|id| scene.edits.note(id));
            touched = true;
        }
        for entity in self.set {
            scene.edits.note(entity.id);
            match scene.entities.binary_search_by_key(&entity.id, |e| e.id) {
                Ok(i) => {
                    if scene.entities[i] != entity {
                        let old = std::mem::replace(&mut scene.entities[i], entity);
                        changed(old.id, Some(&old), Some(&scene.entities[i]));
                        touched = true;
                    }
                }
                Err(i) => {
                    scene.entities.insert(i, entity);
                    changed(scene.entities[i].id, None, Some(&scene.entities[i]));
                    touched = true;
                }
            }
        }
        //a pure copy keeps the server's count; a client counts on from its own range
        if scene.next_id < CLIENT_IDS {
            scene.next_id = scene.next_id.max(self.next_id);
        }
        if touched {
            scene.touch();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(name: &str) -> Entity {
        Entity { name: name.to_string(), ..Default::default() }
    }

    #[test]
    fn a_tracked_scene_sends_only_what_changed() {
        let mut world = Scene::default();
        let a = world.add(named("a"));
        let b = world.add(named("b"));
        let c = world.add(named("c"));
        let mut client = world.clone();
        client.next_id = CLIENT_IDS;
        //the client's own thing, inside one of the server's
        let mut own = named("mine");
        own.parent = Some(c);
        let mine = client.add(own);
        assert!(mine > CLIENT_IDS);

        world.track_changes(true);
        world.get_mut(a).unwrap().name = "renamed".into();
        world.remove(c);
        let d = world.add(named("d"));
        let changes = world.take_changes();
        assert_eq!(changes.ids.iter().copied().collect::<Vec<_>>(), vec![a, c, d]);
        assert!(world.take_changes().ids.is_empty(), "taking them starts afresh");

        let delta = Delta::of_changes(&world, &changes);
        assert_eq!(delta.removed, vec![c]);
        //it gets there as data
        let sent: Delta = serde_json::from_str(&serde_json::to_string(&delta).unwrap()).unwrap();
        let mut touched = Vec::new();
        sent.apply(&mut client, |id, _, _| touched.push(id));
        touched.sort();
        assert_eq!(touched, vec![a, c, d, mine]);
        assert!(client.get(mine).is_none(), "went with what it was in");
        assert_eq!(client.get(b), world.get(b));
        assert_eq!(client.get(a).unwrap().name, "renamed");
        assert_eq!(client.next_id, CLIENT_IDS + 1, "the client keeps counting in its own range");

        //everything at once
        world.track_changes(true);
        world.entities_mut().retain(|e| e.id != b);
        let changes = world.take_changes();
        let delta = Delta::of_changes(&world, &changes);
        assert!(delta.full);
        delta.apply(&mut client, |_, _, _| {});
        assert_eq!(client.entities, world.entities);
    }

    #[test]
    fn messages_wait_for_the_next_frame() {
        let mut net = Network::default();
        let message = Message { to: Side::Server, player: Some(7), remote: 3, kind: Kind::Invoke(1), args: serde_json::json!([1, "two"]) };
        net.send(message.clone());
        let sent: Message = serde_json::from_str(&serde_json::to_string(&message).unwrap()).unwrap();
        assert_eq!(net.take(), vec![sent]);
        assert!(net.take().is_empty());
    }
}
