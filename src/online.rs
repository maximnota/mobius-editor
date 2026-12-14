//! Mobius online: one server (a hub) for every published game. People make an account, publish their
//! games to it, and play any of them there; each game being played runs in a room of its own (a
//! game server, see `netplay`), started when the first player joins and stopped a minute after
//! the last one leaves.
//!
//! - `mobius-editor --hub-server` runs one, on `$PORT` (8080), keeping everything in `$MOBIUS_DATA`
//!   (`./mobius-data`; on Railway, a volume).
//! - `--signup <name>`, `--login <name>`, `--publish <project>`, `--games` and
//!   `--play-game <id>` use one (see `main`), at `--hub <address>` or `$MOBIUS_HUB`, or the one
//!   last logged in to.
//!
//! Its API is plain HTTP on the same port as the games' WebSockets:
//!
//! | | |
//! |---|---|
//! | `POST /api/signup`, `/api/login` | `{"name", "password"}` → `{"name", "token"}` |
//! | `GET /api/me` | who the token (`Authorization: Bearer <token>`) is |
//! | `GET /api/games` | every published game, with who's playing |
//! | `GET /api/games/<id>`, `/api/games/<id>/package` | one, and its files (a `pack`) |
//! | `POST /api/games?title=<name>` | publishes (or updates) the signed-in player's game: the body is its `pack` |
//! | `DELETE /api/games/<id>` | takes one down (its owner) |
//! | `POST /api/ticket` `{"game"}` | a ticket to join it with, once, as the signed-in player |
//! | WebSocket `/play/<id>/<version>?ticket=<ticket>` | plays it (without a ticket, as a guest) |
//! | `POST /api/reports` `{"game", "player", "why"}` | tells the hub's admins about a game or a player |
//! | `GET /api/admin`, `POST /api/admin` `{"action", "what", "why"}` | reports and suspensions (see `guard`) |
//!
//! and what's for money: see `payments`.
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::guard::Guard;
use crate::netplay::ServerHost;
use crate::payments::{Answer, Payments};
use crate::project::{mobius_folder, ProjectSettings};
use crate::scripting::host::Server;
use crate::scripting::net::{self, encode, Destination, Here, ToClient};
use crate::social::Social;
use crate::transport::{http, percent_encode, Connection, Handler, Listener, Request, Response};

/// A room with nobody in it closes after this.
const ROOM_LINGER: Duration = Duration::from_secs(60);
/// How often a room asks what its players have bought.
const VISIT: Duration = Duration::from_secs(1);
/// A ticket works this long (it's used at once).
const TICKET_SECONDS: u64 = 60;
/// The most a game can let on one server (`ProjectSettings::max_players`).
const MOST_PLAYERS: usize = 100;
/// Signing in lasts this long.
const SESSION_DAYS: u64 = 60;
const PBKDF2_ROUNDS: u32 = 100_000;

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex(s: &str) -> Option<Vec<u8>> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

pub fn random<const N: usize>() -> [u8; N] {
    use ring::rand::SecureRandom;
    let mut out = [0u8; N];
    ring::rand::SystemRandom::new().fill(&mut out).expect("the system's random numbers");
    out
}

/// Writes a file whole, or not at all (a crash halfway leaves the old one).
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, data).and_then(|_| std::fs::rename(&tmp, path)).map_err(|e| format!("Couldn't save {}: {e}", path.display()))
}

/// A game's files as one blob, to publish and download: `MOBIUSPAK2\n`, then for each file its
/// path (u32 length, UTF-8, `/` between folders), whether it's deflated (u8), its size (u64), the
/// stored size (u64) and the stored bytes (lengths little-endian). Text (scenes, meshes, scripts)
/// is deflated; what's compressed already (PNGs, sounds) is stored as it is. `MOBIUSPAK1\n` packs
/// (no flag, no stored size, nothing deflated) still open.
pub mod pack {
    use std::borrow::Cow;

    use super::*;

    //(each also as it was when this was called Wrath)
    const MAGIC: [&[u8]; 2] = [b"MOBIUSPAK2\n", b"WRATHPAK2\n"];
    const OLD: [&[u8]; 2] = [b"MOBIUSPAK1\n", b"WRATHPAK1\n"];
    /// A game unpacks to at most this much (a small package can't fill the disk).
    const MAX_UNPACKED: u64 = 4 << 30;

    /// A project's files (not hidden ones, build folders or where it exports to).
    #[cfg(test)]
    pub fn pack(project: &Path) -> Result<Vec<u8>, String> {
        pack_where(project, |_| true)
    }

    /// The project's files `keep` wants, sorted.
    fn list(project: &Path, keep: impl Fn(&str) -> bool) -> Result<Vec<String>, String> {
        let export = crate::project::ProjectSettings::load(project).export_folder;
        let export = (!export.is_empty()).then(|| project.join(&export));
        let mut files = Vec::new();
        walk(project, project, export.as_deref(), &mut files)?;
        files.retain(|f| keep(f));
        files.sort();
        Ok(files)
    }

    /// The project's files `keep` wants, packed.
    pub fn pack_where(project: &Path, keep: impl Fn(&str) -> bool) -> Result<Vec<u8>, String> {
        let mut out = MAGIC[0].to_vec();
        for rel in list(project, keep)? {
            let data = std::fs::read(project.join(&rel)).map_err(|e| format!("Couldn't read {rel}: {e}"))?;
            let squeezed = worth_deflating(&rel).then(|| miniz_oxide::deflate::compress_to_vec(&data, 6)).filter(|d| d.len() < data.len() * 9 / 10);
            out.extend((rel.len() as u32).to_le_bytes());
            out.extend(rel.as_bytes());
            out.push(squeezed.is_some() as u8);
            out.extend((data.len() as u64).to_le_bytes());
            let stored = squeezed.as_deref().unwrap_or(&data);
            out.extend((stored.len() as u64).to_le_bytes());
            out.extend(stored);
        }
        Ok(out)
    }

    /// Not for files that are compressed already: deflating them only takes time.
    fn worth_deflating(path: &str) -> bool {
        let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
        !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif" | "ogg" | "mp3" | "m4a" | "zip" | "dds" | "ktx2")
    }

    fn walk(root: &Path, dir: &Path, skip: Option<&Path>, files: &mut Vec<String>) -> Result<(), String> {
        for entry in std::fs::read_dir(dir).map_err(|e| format!("Couldn't read {}: {e}", dir.display()))?.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name == "target" || skip.is_some_and(|s| path.starts_with(s)) {
                continue;
            }
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            if kind.is_dir() {
                walk(root, &path, skip, files)?;
            } else if kind.is_file() {
                let rel = path.strip_prefix(root).map_err(|e| e.to_string())?;
                let parts: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
                files.push(parts.join("/"));
            }
        }
        Ok(())
    }

    /// The files in a pack: (path, bytes).
    pub fn files(data: &[u8]) -> Result<Vec<(String, Cow<'_, [u8]>)>, String> {
        let bad = || "That isn't a Mobius game package".to_string();
        let after = |marks: [&[u8]; 2]| marks.into_iter().find_map(|mark| data.strip_prefix(mark));
        let (rest, old) = match (after(MAGIC), after(OLD)) {
            (Some(rest), _) => (rest, false),
            (None, Some(rest)) => (rest, true),
            _ => return Err(bad()),
        };
        let mut i = 0;
        let mut out = Vec::new();
        let mut total = 0u64;
        let take = |i: &mut usize, n: usize| -> Result<&[u8], String> {
            let s = rest.get(*i..i.checked_add(n).ok_or_else(bad)?).ok_or_else(bad)?;
            *i += n;
            Ok(s)
        };
        let number = |i: &mut usize| -> Result<u64, String> { Ok(u64::from_le_bytes(take(i, 8)?.try_into().unwrap())) };
        while i < rest.len() {
            let n = u32::from_le_bytes(take(&mut i, 4)?.try_into().unwrap()) as usize;
            let path = std::str::from_utf8(take(&mut i, n)?).map_err(|_| bad())?.to_string();
            //only plain paths inside the game: no `..`, no absolute ones
            let safe = !path.is_empty() && Path::new(&path).components().all(|c| matches!(c, Component::Normal(_)));
            if !safe {
                return Err(format!("The package has a file in a strange place: {path}"));
            }
            let deflated = !old && take(&mut i, 1)?[0] == 1;
            let size = number(&mut i)?;
            let stored = if old { size } else { number(&mut i)? };
            total += size;
            if total > MAX_UNPACKED {
                return Err("The package unpacks to more than 4 GB".into());
            }
            let bytes = take(&mut i, stored as usize)?;
            let bytes = if deflated {
                let unpacked = miniz_oxide::inflate::decompress_to_vec_with_limit(bytes, size as usize).map_err(|_| format!("{path} in the package is damaged"))?;
                if unpacked.len() as u64 != size {
                    return Err(format!("{path} in the package is damaged"));
                }
                Cow::Owned(unpacked)
            } else {
                Cow::Borrowed(bytes)
            };
            out.push((path, bytes));
        }
        Ok(out)
    }

    /// Unpacks into `to` (made fresh).
    #[cfg(test)]
    pub fn unpack(data: &[u8], to: &Path) -> Result<(), String> {
        unpack_where(data, to, |_| true)
    }

    /// What a game's server reads: not pictures, meshes, sounds or fonts (those are for drawing
    /// and playing, on the players' machines).
    pub fn for_server(path: &str) -> bool {
        let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
        !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif" | "dds" | "ktx2" | "hdr" | "exr" | "obj" | "mesh" | "glb" | "gltf" | "fbx" | "ogg" | "mp3" | "wav" | "m4a" | "flac" | "ttf" | "otf")
    }

    /// Which version of a game this is: a hash of what its server runs (not the project's
    /// settings, which say where it's published, or what it sells). The hub and a player's copy compare these.
    pub fn fingerprint<'a>(files: impl IntoIterator<Item = (&'a str, &'a [u8])>) -> String {
        let mut files: Vec<(&str, &[u8])> = files.into_iter().filter(|(p, _)| for_server(p) && !matches!(*p, "project.json" | "game.json" | crate::shop::FILE)).collect();
        files.sort_by(|a, b| a.0.cmp(b.0));
        let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
        for (path, bytes) in files {
            hash.update(&(path.len() as u64).to_le_bytes());
            hash.update(path.as_bytes());
            hash.update(&(bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
        }
        hash.finish().as_ref()[..12].iter().map(|b| format!("{b:02x}")).collect()
    }

    /// A project's fingerprint (see `fingerprint`).
    pub fn fingerprint_of(project: &Path) -> Result<String, String> {
        let mut read = Vec::new();
        for rel in list(project, for_server)? {
            let data = std::fs::read(project.join(&rel)).map_err(|e| format!("Couldn't read {rel}: {e}"))?;
            read.push((rel, data));
        }
        Ok(fingerprint(read.iter().map(|(p, d)| (p.as_str(), d.as_slice()))))
    }

    /// Unpacks the files `keep` wants into `to` (made fresh).
    pub fn unpack_where(data: &[u8], to: &Path, keep: impl Fn(&str) -> bool) -> Result<(), String> {
        let files = files(data)?;
        let _ = std::fs::remove_dir_all(to);
        for (path, bytes) in files.into_iter().filter(|(p, _)| keep(p)) {
            let target = to.join(&path);
            if let Some(dir) = target.parent() {
                std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            std::fs::write(&target, &bytes).map_err(|e| format!("Couldn't write {path}: {e}"))?;
        }
        Ok(())
    }
}

// ---- the server side ----

#[derive(Default, Serialize, Deserialize)]
struct Accounts {
    /// By name, lowercase.
    users: HashMap<String, User>,
    /// By token.
    sessions: HashMap<String, Session>,
}

#[derive(Serialize, Deserialize)]
struct User {
    name: String,
    salt: String,
    hash: String,
    created: u64,
}

#[derive(Serialize, Deserialize)]
struct Session {
    user: String,
    expires: u64,
}

/// A published game.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GameInfo {
    pub id: String,
    pub title: String,
    pub owner: String,
    /// Goes up with each publish.
    pub version: u32,
    pub published: u64,
    /// Of what was uploaded (what its server runs), in bytes.
    pub size: u64,
    /// Which version a player's copy has to be to join (see `pack::fingerprint`).
    #[serde(default)]
    pub fingerprint: String,
    /// Playing it now (filled in when asked).
    #[serde(default)]
    pub playing: usize,
    /// The pass that has to be bought to play it.
    #[serde(default)]
    pub entry: Option<Entry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    pub product: u64,
    /// In cents.
    pub price: u64,
}

struct Room {
    joins: Sender<(Connection, String)>,
    /// Which server of which version of which game it is.
    game: String,
    version: u32,
    here: Here,
    /// Who's in it or on their way.
    players: Arc<Mutex<Vec<String>>>,
    done: Arc<AtomicBool>,
}

pub struct Hub {
    data: PathBuf,
    accounts: Mutex<Accounts>,
    pub games: Mutex<HashMap<String, GameInfo>>,
    rooms: Mutex<Vec<Room>>,
    social: Social,
    /// `$MOBIUS_INVITE_CODE`: when set, making an account needs it.
    invite: Option<String>,
    pub payments: Payments,
    pub guard: Guard,
    /// Tickets to join with: who, which game, until when.
    tickets: Mutex<HashMap<String, (String, String, u64)>>,
    /// Recent tries per (what, address): seconds they were made, for `allow`.
    tries: Mutex<HashMap<(&'static str, String), Vec<u64>>>,
}

/// How often one address may try things: (what, how many, in how many seconds).
const LIMITS: [(&str, usize, u64); 8] = [
    //making accounts
    ("signup", 5, 3600),
    //wrong passwords (right ones always get in)
    ("login", 10, 900),
    //publishing (each is a big upload, unpacked and checked)
    ("publish", 30, 3600),
    ("ticket", 60, 600),
    ("report", 20, 3600),
    ("friends", 60, 600),
    //making Stripe pages
    ("payouts", 20, 3600),
    ("buy", 40, 3600),
];

/// Who's asking: the address the proxy in front (Railway's) saw, else the connection's own.
fn address_of(r: &Request) -> String {
    r.header("x-forwarded-for").and_then(|f| f.split(',').next()).map(str::trim).filter(|a| !a.is_empty())
        .map(String::from)
        .unwrap_or_else(|| r.peer.rsplit_once(':').map_or(r.peer.clone(), |(ip, _)| ip.to_string()))
}

fn hash_password(password: &str, salt: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    ring::pbkdf2::derive(ring::pbkdf2::PBKDF2_HMAC_SHA256, std::num::NonZeroU32::new(PBKDF2_ROUNDS).unwrap(), salt, password.as_bytes(), &mut out);
    out
}

/// In each kept version's folder on the hub: its fingerprint.
const FINGERPRINT_FILE: &str = ".fingerprint";

/// The date a time (in seconds since 1970) is on, such as 2026-12-31.
pub fn day(time: u64) -> String {
    let (mut days, mut year) = (time / 86400, 1970);
    let leap = |y: u64| (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    while days >= 365 + u64::from(leap(year)) {
        days -= 365 + u64::from(leap(year));
        year += 1;
    }
    let mut month = 1;
    for length in [31, 28 + u64::from(leap(year)), 31, 30, 31, 30, 31, 31, 30, 31, 30, 31] {
        if days < length {
            break;
        }
        (days, month) = (days - length, month + 1);
    }
    format!("{year}-{month:02}-{:02}", days + 1)
}

/// A game's id: its owner's and its own name, made safe for addresses.
pub fn game_id(owner: &str, title: &str) -> String {
    let slug = |s: &str| {
        let s: String = s.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        s.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-")
    };
    format!("{}.{}", slug(owner), slug(title))
}

impl Hub {
    pub fn open(data: PathBuf) -> Result<Hub, String> {
        std::fs::create_dir_all(data.join("games")).map_err(|e| format!("Couldn't use {}: {e}", data.display()))?;
        let accounts = std::fs::read(data.join("accounts.json")).ok()
            .map(|b| serde_json::from_slice::<Accounts>(&b).map_err(|e| format!("accounts.json is damaged: {e}")))
            .transpose()?
            .unwrap_or_default();
        let mut games = HashMap::new();
        for entry in std::fs::read_dir(data.join("games")).map_err(|e| e.to_string())?.flatten() {
            if let Some(info) = std::fs::read(entry.path().join("game.json")).ok().and_then(|b| serde_json::from_slice::<GameInfo>(&b).ok()) {
                games.insert(info.id.clone(), info);
            }
        }
        let invite = std::env::var("MOBIUS_INVITE_CODE").ok().map(|c| c.trim().to_string()).filter(|c| !c.is_empty());
        let (payments, guard) = (Payments::open(&data)?, Guard::open(&data)?);
        Ok(Hub { payments, guard, tickets: Mutex::new(HashMap::new()), accounts: Mutex::new(accounts), games: Mutex::new(games), rooms: Mutex::new(Vec::new()), social: Social::open(&data)?, invite, tries: Mutex::new(HashMap::new()), data })
    }

    /// Whether `address` may try `what` again (each call counts as a try).
    fn allow(&self, what: &'static str, address: &str) -> bool {
        let (_, most, seconds) = LIMITS.iter().find(|(w, ..)| *w == what).copied().unwrap_or((what, usize::MAX, 1));
        let now = now();
        let mut tries = self.tries.lock().unwrap();
        //(forget old ones now and then, so the map doesn't grow)
        if tries.len() > 10_000 {
            tries.retain(|_, t| t.last().is_some_and(|&t| t + 3600 > now));
        }
        let list = tries.entry((what, address.to_string())).or_default();
        list.retain(|&t| t + seconds > now);
        if list.len() >= most {
            return false;
        }
        list.push(now);
        true
    }

    /// A wrong password from `address` that didn't count against it after all (it was right).
    fn forgive(&self, what: &'static str, address: &str) {
        if let Some(list) = self.tries.lock().unwrap().get_mut(&(what, address.to_string())) {
            list.pop();
        }
    }

    fn save_accounts(&self, accounts: &Accounts) -> Result<(), String> {
        write_atomic(&self.data.join("accounts.json"), &serde_json::to_vec_pretty(accounts).map_err(|e| e.to_string())?)
    }

    fn game_dir(&self, id: &str) -> PathBuf {
        self.data.join("games").join(id)
    }

    /// Where a version's files are, unpacked.
    fn version_dir(&self, id: &str, version: u32) -> PathBuf {
        self.game_dir(id).join(format!("v{version}"))
    }

    pub fn signup(&self, name: &str, password: &str) -> Result<String, String> {
        let valid = (3..=20).contains(&name.chars().count()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            return Err("A name is 3 to 20 letters, numbers or _".into());
        }
        if name.to_lowercase().starts_with("guest") {
            return Err("Names starting with Guest are for players without an account".into());
        }
        if password.chars().count() < 8 {
            return Err("A password is at least 8 characters".into());
        }
        let mut accounts = self.accounts.lock().unwrap();
        let key = name.to_lowercase();
        //(guests get names like that)
        if key.strip_prefix("guest").is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit())) {
            return Err("Names like Guest123 are for guests".into());
        }
        if accounts.users.contains_key(&key) {
            return Err("That name is taken".into());
        }
        let salt = random::<16>();
        accounts.users.insert(key, User { name: name.into(), salt: hex(&salt), hash: hex(&hash_password(password, &salt)), created: now() });
        let token = self.new_session(&mut accounts, name);
        self.save_accounts(&accounts)?;
        Ok(token)
    }

    pub fn login(&self, name: &str, password: &str) -> Result<(String, String), String> {
        let mut accounts = self.accounts.lock().unwrap();
        let user = accounts.users.get(&name.to_lowercase());
        let ok = user.and_then(|u| Some((unhex(&u.salt)?, unhex(&u.hash)?))).is_some_and(|(salt, hash)| {
            ring::pbkdf2::verify(ring::pbkdf2::PBKDF2_HMAC_SHA256, std::num::NonZeroU32::new(PBKDF2_ROUNDS).unwrap(), &salt, password.as_bytes(), &hash).is_ok()
        });
        if !ok {
            drop(accounts);
            std::thread::sleep(Duration::from_millis(500)); //(slows down guessing)
            return Err("Wrong name or password".into());
        }
        let name = user.unwrap().name.clone();
        let token = self.new_session(&mut accounts, &name);
        self.save_accounts(&accounts)?;
        Ok((name, token))
    }

    fn new_session(&self, accounts: &mut Accounts, name: &str) -> String {
        let t = now();
        accounts.sessions.retain(|_, s| s.expires > t);
        let token = hex(&random::<32>());
        accounts.sessions.insert(token.clone(), Session { user: name.into(), expires: t + SESSION_DAYS * 86400 });
        token
    }

    /// Who's signed in, from `Authorization: Bearer <token>`.
    fn user(&self, r: &Request) -> Option<String> {
        let token = r.header("authorization")?.strip_prefix("Bearer ")?.trim();
        let accounts = self.accounts.lock().unwrap();
        accounts.sessions.get(token).filter(|s| s.expires > now()).map(|s| s.user.clone())
    }

    pub fn publish(&self, owner: &str, title: &str, package: &[u8]) -> Result<GameInfo, String> {
        let title = title.trim();
        if title.is_empty() || title.chars().count() > 60 {
            return Err("A game's title is 1 to 60 characters".into());
        }
        let id = game_id(owner, title);
        let mut games = self.games.lock().unwrap();
        let version = match games.get(&id) {
            Some(g) if !g.owner.eq_ignore_ascii_case(owner) => return Err("Someone else's game has that id".into()),
            Some(g) => g.version + 1,
            None => 1,
        };
        //only what its server runs: players have the rest in their copy of the game
        let files = pack::files(package)?;
        self.guard.check(owner, files.iter().map(|(p, d)| (p.as_str(), d.as_ref())))?;
        let fingerprint = pack::fingerprint(files.iter().map(|(p, d)| (p.as_str(), d.as_ref())));
        drop(files);
        //it has to be a game that starts
        let dir = self.version_dir(&id, version);
        pack::unpack_where(package, &dir, pack::for_server)?;
        write_atomic(&dir.join(FINGERPRINT_FILE), fingerprint.as_bytes())?;
        let checked = start_scene(&dir).ok_or_else(|| "The game has no start scene (set one in the project)".to_string())
            .and_then(|scene| crate::scene::load_scene(&scene).map(|_| ()));
        if let Err(e) = checked {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(e);
        }
        let sold = crate::shop::load(&dir).into_iter().find(|p| p.entry && p.pass && p.on_sale);
        let entry = sold.map(|p| Entry { product: p.id, price: p.price() });
        let info = GameInfo { id: id.clone(), title: title.into(), owner: owner.into(), version, published: now(), size: package.len() as u64, fingerprint, playing: 0, entry };
        write_atomic(&self.game_dir(&id).join("game.json"), &serde_json::to_vec_pretty(&info).map_err(|e| e.to_string())?)?;
        //versions before the last two go (a room may still be playing the one before)
        for old in 1..version.saturating_sub(1) {
            let _ = std::fs::remove_dir_all(self.version_dir(&id, old));
            let _ = std::fs::remove_file(self.game_dir(&id).join(format!("v{old}.wpak"))); //(hubs kept whole games once)
        }
        games.insert(id, info.clone());
        Ok(info)
    }

    fn unpublish(&self, user: &str, id: &str) -> Result<(), String> {
        let mut games = self.games.lock().unwrap();
        match games.get(id) {
            None => return Err("No such game".into()),
            Some(g) if !g.owner.eq_ignore_ascii_case(user) => return Err("It isn't yours".into()),
            Some(_) => {}
        }
        games.remove(id);
        //(a room playing it keeps its copy until it closes)
        let _ = std::fs::remove_file(self.game_dir(id).join("game.json"));
        Ok(())
    }

    fn playing(&self, id: &str) -> usize {
        self.rooms.lock().unwrap().iter().filter(|r| r.game == id).map(|r| r.players.lock().unwrap().len()).sum()
    }

    /// The game and server somebody's playing on, if it's one others can join.
    fn where_is(&self, name: &str) -> Option<(String, String)> {
        let rooms = self.rooms.lock().unwrap();
        let room = rooms.iter().find(|r| r.here.private.is_empty() && r.players.lock().unwrap().iter().any(|p| p == name))?;
        Some((room.game.clone(), room.here.server.clone()))
    }

    /// A ticket that says who someone is, when they join this game.
    fn ticket(&self, user: &str, game: &str) -> String {
        let ticket = hex(&random::<16>());
        let mut tickets = self.tickets.lock().unwrap();
        tickets.retain(|_, (_, _, until)| *until > now());
        tickets.insert(ticket.clone(), (user.into(), game.into(), now() + TICKET_SECONDS));
        ticket
    }

    fn list(&self) -> Vec<GameInfo> {
        let mut games: Vec<GameInfo> = self.games.lock().unwrap().values().cloned().collect();
        games.retain(|g| self.guard.game_stopped(&g.id, &g.owner).is_none());
        for g in &mut games {
            g.playing = self.playing(&g.id);
        }
        games.sort_by(|a, b| b.playing.cmp(&a.playing).then(b.published.cmp(&a.published)));
        games
    }

    /// The invite code is needed and the request (its body's "invite") has it, or none is needed.
    fn invited(&self, r: &Request) -> bool {
        let Some(code) = &self.invite else { return true };
        let given = serde_json::from_slice::<serde_json::Value>(&r.body).ok()
            .and_then(|v| v.get("invite")?.as_str().map(|s| s.trim().to_string()))
            .unwrap_or_default();
        //(compared without giving away how much matched)
        given.len() == code.len() && given.bytes().zip(code.bytes()).fold(0u8, |d, (a, b)| d | (a ^ b)) == 0
    }

    /// The API.
    pub fn handle(&self, r: Request) -> Response {
        let bad = |status: u16, why: String| Response::json(status, &json!({ "error": why }));
        let parts: Vec<&str> = r.path.trim_matches('/').split('/').filter(|p| !p.is_empty()).collect();
        let creds = || serde_json::from_slice::<serde_json::Value>(&r.body).ok().and_then(|v| {
            Some((v.get("name")?.as_str()?.to_string(), v.get("password")?.as_str()?.to_string()))
        });
        let address = address_of(&r);
        let slow_down = |what: &str| bad(429, format!("Too many {what} from here; try again later"));
        match (r.method.as_str(), parts.as_slice()) {
            ("GET", []) => {
                let mut page = String::from("Mobius game hub\n\n");
                for g in self.list() {
                    page.push_str(&format!("{} by {} (v{}, {} playing): mobius-editor --play-game {}\n", g.title, g.owner, g.version, g.playing, g.id));
                }
                Response::text(200, page)
            }
            ("GET", ["api", "info"]) => Response::json(200, &json!({ "invite": self.invite.is_some() })),
            ("POST", ["api", "signup"]) => match creds() {
                None => bad(400, "Send {\"name\", \"password\"}".into()),
                Some(_) if !self.invited(&r) => bad(403, "This hub needs an invite code to make an account".into()),
                Some(_) if !self.allow("signup", &address) => slow_down("new accounts"),
                Some((name, password)) => match self.signup(&name, &password) {
                    Ok(token) => {
                        println!("{name} signed up");
                        Response::json(200, &json!({ "name": name, "token": token }))
                    }
                    Err(e) => bad(400, e),
                },
            },
            ("POST", ["api", "login"]) => match creds() {
                None => bad(400, "Send {\"name\", \"password\"}".into()),
                Some(_) if !self.allow("login", &address) => slow_down("wrong passwords"),
                Some((name, password)) => match self.login(&name, &password) {
                    Ok((name, token)) => {
                        self.forgive("login", &address);
                        Response::json(200, &json!({ "name": name, "token": token }))
                    }
                    Err(e) => bad(401, e),
                },
            },
            ("GET", ["api", "me"]) => match self.user(&r) {
                Some(name) => Response::json(200, &json!({ "name": name, "admin": self.guard.is_admin(&name) })),
                None => bad(401, "Not signed in".into()),
            },
            ("GET", ["api", "games"]) => Response::json(200, &json!(self.list())),
            ("GET", ["api", "games", id]) => match self.games.lock().unwrap().get(*id).cloned() {
                Some(mut g) => {
                    g.playing = self.playing(id);
                    Response::json(200, &json!(g))
                }
                None => bad(404, "No such game".into()),
            },
            ("POST", ["api", "games"]) => {
                let Some(user) = self.user(&r) else { return bad(401, "Sign in to publish".into()) };
                if let Some(why) = self.guard.user_stopped(&user) {
                    return bad(403, format!("Your account is suspended: {why}"));
                }
                if !self.allow("publish", &user) {
                    return slow_down("publishes");
                }
                let title = r.param("title").unwrap_or_default();
                match self.publish(&user, &title, &r.body) {
                    Ok(g) => {
                        println!("{user} published {} v{} ({} KB)", g.id, g.version, g.size / 1000);
                        Response::json(200, &json!(g))
                    }
                    Err(e) => bad(400, e),
                }
            }
            ("DELETE", ["api", "games", id]) => {
                let Some(user) = self.user(&r) else { return bad(401, "Sign in first".into()) };
                match self.unpublish(&user, id) {
                    Ok(()) => Response::json(200, &json!({ "removed": id })),
                    Err(e) => bad(403, e),
                }
            }
            ("GET", ["paid"]) => Response::text(200, "Paid, thank you! You can close this page and go back to the game."),
            ("GET", ["not-paid"]) => Response::text(200, "Nothing was paid. You can close this page and go back to the game."),
            ("GET", ["payouts"]) => Response::text(200, "You can close this page and go back to Mobius."),
            ("POST", ["stripe", "webhook"]) => self.payments.webhook(&r),
            _ => match self.signed_in(&r, &parts) {
                Ok(answer) => Response::json(200, &answer),
                Err((status, why)) => bad(status, why),
            },
        }
    }

    /// The part of the API that's for someone signed in.
    fn signed_in(&self, r: &Request, parts: &[&str]) -> Answer {
        let no = |status: u16, why: &str| (status, why.to_string());
        let user = self.user(r);
        let user = || user.clone().ok_or_else(|| no(401, "Sign in first"));
        let allowed = |what: &'static str| {
            let user = user()?;
            if let Some(why) = self.guard.user_stopped(&user) {
                return Err((403, format!("Your account is suspended: {why}")));
            }
            if !self.allow(what, &user) { Err(no(429, "That's too many; try again later")) } else { Ok(user) }
        };
        let body: serde_json::Value = serde_json::from_slice(&r.body).unwrap_or_default();
        let text = |key: &str| body[key].as_str().unwrap_or_default();
        match (r.method.as_str(), parts) {
            ("POST", ["api", "ticket"]) => {
                let user = allowed("ticket")?;
                Ok(json!({ "ticket": self.ticket(&user, text("game")) }))
            }
            ("GET", ["api", "friends"]) => {
                let user = user()?;
                let friends: Vec<_> = self.social.friends(&user).into_iter().map(|name| {
                    let (game, server) = self.where_is(&name).unwrap_or_default();
                    json!({ "name": name, "game": game, "server": server })
                }).collect();
                Ok(json!({ "friends": friends, "asking": self.social.asking(&user) }))
            }
            ("POST", ["api", "friends"]) => {
                let user = allowed("friends")?;
                let name = self.accounts.lock().unwrap().users.get(&text("name").trim().to_lowercase()).map(|u| u.name.clone());
                let name = name.ok_or_else(|| no(404, "Nobody here has that name"))?;
                self.social.befriend(&user, &name, text("action") != "remove").map_err(|e| no(400, &e))?;
                Ok(json!({}))
            }
            ("GET", ["api", "games", id, "servers"]) => {
                let most = self.max_players(id);
                let rooms = self.rooms.lock().unwrap();
                let open = rooms.iter().filter(|r| r.game == *id && r.here.private.is_empty());
                Ok(json!(open.map(|r| json!({ "server": r.here.server, "place": r.here.place, "players": *r.players.lock().unwrap(), "most": most })).collect::<Vec<_>>()))
            }
            ("POST", ["api", "games", id, "private"]) => {
                let user = allowed("friends")?;
                if !self.games.lock().unwrap().contains_key(*id) {
                    return Err(no(404, "No such game"));
                }
                self.social.private(id, &user, body["fresh"] == true).map_err(|e| no(500, &e))
            }
            ("POST", ["api", "reports"]) => {
                self.guard.report(&allowed("report")?, text("game"), text("player"), text("why"));
                Ok(json!({}))
            }
            ("GET", ["api", "payouts"]) => {
                let user = user()?;
                let games: Vec<String> = self.games.lock().unwrap().values().filter(|g| g.owner == user).map(|g| g.id.clone()).collect();
                self.payments.payouts(&user, &games)
            },
            ("POST", ["api", "payouts"]) => self.payments.set_up_payouts(&allowed("payouts")?),
            ("GET", ["api", "games", id, "shop"]) => {
                let (_, products) = self.shop(id)?;
                let mine = user().ok();
                let list: Vec<_> = products.iter().map(|p| {
                    let owned = mine.as_ref().is_some_and(|user| p.pass && self.payments.owns(user, id, p.id));
                    json!({ "id": p.id, "name": p.name, "description": p.description, "pass": p.pass, "price": p.price(), "on_sale": p.on_sale, "owned": owned })
                }).collect();
                Ok(json!(list))
            }
            ("POST", ["api", "games", id, "buy"]) => {
                let user = allowed("buy")?;
                let (owner, products) = self.shop(id)?;
                let product = products.iter().find(|p| Some(p.id) == body["product"].as_u64()).ok_or_else(|| no(404, "The game doesn't sell that"))?;
                let to = text("to").trim().to_lowercase();
                let to = if to.is_empty() { Some(user.clone()) } else { self.accounts.lock().unwrap().users.get(&to).map(|u| u.name.clone()) };
                self.payments.buy(&user, &to.ok_or_else(|| no(404, "Nobody here has that name"))?, id, &owner, product)
            }
            ("GET", ["api", "purchases"]) => Ok(self.payments.history(&user()?)),
            ("GET", ["api", "games", id, "stats"]) => {
                let user = user()?;
                if !self.games.lock().unwrap().get(*id).is_some_and(|g| g.owner == user) {
                    return Err(no(403, "That's for the game's owner"));
                }
                let kept = crate::kept::of(&self.saves(id));
                let kept = crate::kept::lock(&kept);
                let mut list: Vec<_> = kept.entries(crate::kept::COUNTED, 0.0).filter_map(|(key, e)| {
                    let (day, what) = key.split_once('/')?;
                    Some(json!({ "day": day, "what": what, "count": e.value[0], "sum": e.value[1] }))
                }).collect();
                list.reverse(); //(newest first)
                list.truncate(1000);
                Ok(json!(list))
            }
            ("GET", ["api", "purchases", id]) => self.payments.purchase(&user()?, id),
            ("GET" | "POST", ["api", "admin"]) => {
                if !self.guard.is_admin(&user()?) {
                    return Err(no(403, "That's for the hub's admins"));
                }
                if r.method == "POST" {
                    self.guard.decide(text("action"), text("what"), text("why")).map_err(|e| no(400, &e))?;
                }
                Ok(self.guard.all())
            }
            _ => Err(no(404, "Nothing here")),
        }
    }

    /// What a game sells now, and whose it is.
    fn shop(&self, id: &str) -> Result<(String, Vec<crate::shop::Product>), (u16, String)> {
        let game = self.games.lock().unwrap().get(id).cloned().ok_or((404, "No such game".to_string()))?;
        if let Some(why) = self.guard.game_stopped(id, &game.owner) {
            return Err((403, format!("This game is suspended: {why}")));
        }
        Ok((game.owner, crate::shop::load(&self.version_dir(id, game.version))))
    }

    /// Whether someone may play a game: one that costs something has to have been bought.
    pub fn may_play(&self, user: &str, id: &str) -> Result<(), String> {
        let Some(game) = self.games.lock().unwrap().get(id).cloned() else { return Ok(()) };
        match game.entry {
            Some(e) if !game.owner.eq_ignore_ascii_case(user) && !self.payments.owns(user, id, e.product) => {
                Err(format!("{} costs {} to play: sign in and buy it under Online in Mobius", game.title, crate::shop::dollars(e.price)))
            }
            _ => Ok(()),
        }
    }

    /// The kept version of a game with this fingerprint.
    fn version_with(&self, id: &str, fingerprint: &str) -> Option<u32> {
        let current = self.games.lock().unwrap().get(id).map(|g| g.version)?;
        (current.saturating_sub(1).max(1)..=current).rev().find(|v| {
            std::fs::read_to_string(self.version_dir(id, *v).join(FINGERPRINT_FILE)).is_ok_and(|f| f.trim() == fingerprint)
        })
    }

    /// A player connected (WebSocket `/play/<id>/<fingerprint>`, from their own copy of the
    /// game): into the room of the version that matches it.
    pub fn join(self: &Arc<Self>, c: Connection) {
        let (path, query) = c.path.split_once('?').unwrap_or((&c.path, ""));
        let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
        let (id, fingerprint) = match parts.as_slice() {
            ["play", id, f] => (id.to_string(), f.to_string()),
            _ => (String::new(), String::new()),
        };
        let refuse = |why: &str| refuse_to(&c, why);
        let stopped = self.games.lock().unwrap().get(&id).map(|g| g.owner.clone()).and_then(|owner| self.guard.game_stopped(&id, &owner));
        if let Some(why) = stopped {
            return refuse(&format!("This game is suspended: {why}"));
        }
        //who it is, by their ticket: names can't be borrowed
        let asked = |key: &str| query.split('&').find_map(|p| p.strip_prefix(key)?.strip_prefix('=')).map(crate::transport::percent_decode).unwrap_or_default();
        let ticket = self.tickets.lock().unwrap().remove(&asked("ticket"));
        let name = match ticket.filter(|(_, game, until)| *game == id && *until > now()) {
            Some((user, ..)) => user,
            None => format!("Guest{}", 1000 + u32::from_le_bytes(random::<4>()) % 9000),
        };
        if let Err(why) = self.may_play(&name, &id) {
            return refuse(&why);
        }
        let version = self.version_with(&id, &fingerprint);
        let dir = version.map(|v| self.version_dir(&id, v)).filter(|d| start_scene(d).is_some());
        let Some(dir) = dir else {
            let why = if self.games.lock().unwrap().contains_key(&id) {
                "Your copy of the game is a different version from the published one: get the newest build"
            } else {
                "That game isn't published on this hub"
            };
            return refuse(why);
        };
        let version = version.unwrap_or(0);
        //which place of it, and which server
        let start = start_place(&dir);
        let place = Some(asked("place")).filter(|p| !p.is_empty()).unwrap_or(start.clone());
        if place != start && !ProjectSettings::load(&dir).places.values().any(|p| *p == place) {
            return refuse("This game has no such place");
        }
        let kept = crate::kept::of(&self.saves(&id));
        let (code, server) = (asked("code"), asked("server"));
        let owner = self.social.owner(&id, &code);
        let reserved = crate::kept::lock(&kept).get(crate::kept::RESERVED, &code, 0.0).is_some();
        if !code.is_empty() && owner.is_none() && !reserved {
            return refuse("That private server isn't there any more");
        }
        let friends = self.social.friends(&name);
        let list: Vec<_> = friends.iter().map(|name| {
            let (game, server) = self.where_is(name).unwrap_or_default();
            json!({ "name": name, "id": net::user_id(name), "game": game, "server": server })
        }).collect();
        crate::kept::put(&kept, crate::kept::FRIENDS, &net::user_id(&name).to_string(), json!(list), Default::default(), None, None).ok();

        let private = hashed(&code);
        let most = self.max_players(&id);
        let mut rooms = self.rooms.lock().unwrap();
        rooms.retain(|r| !r.done.load(Ordering::Relaxed));
        let mut joining = (c, name);
        loop {
            //(with their friends if there's room, else the fullest)
            let best = rooms.iter().enumerate().filter_map(|(i, r)| {
                let players = r.players.lock().unwrap();
                let fits = r.game == id && r.version == version && r.here.private == private && (players.len() < most || players.contains(&joining.1));
                let chosen = if server.is_empty() { r.here.place == place } else { r.here.server == server };
                (fits && chosen).then(|| (players.iter().filter(|p| friends.contains(p)).count(), players.len(), i))
            }).max();
            let i = match best {
                Some((_, _, i)) => i,
                None if !server.is_empty() => {
                    drop(rooms);
                    return refuse_to(&joining.0, "That server is full, or has closed");
                }
                None if !private.is_empty() && rooms.iter().any(|r| r.game == id && r.here.private == private && r.here.place == place) => {
                    drop(rooms);
                    return refuse_to(&joining.0, "That server is full");
                }
                None => {
                    let owner = owner.as_ref().map_or(0, |o| net::user_id(o));
                    let here = Here { place: place.clone(), server: hex(&random::<8>()), private: private.clone(), owner, max_players: most, ..Default::default() };
                    rooms.push(open_room(self.clone(), id.clone(), version, here, dir.clone()));
                    rooms.len() - 1
                }
            };
            let name = joining.1.clone();
            match rooms[i].joins.send(joining) {
                Ok(()) => {
                    rooms[i].players.lock().unwrap().push(name);
                    return;
                }
                Err(e) => {
                    //it just closed: another
                    joining = e.0;
                    rooms.remove(i);
                }
            }
        }
    }

    /// The file a game's scripts save in, whichever version of it runs (two games may have the
    /// same title).
    fn saves(&self, id: &str) -> PathBuf {
        self.data.join("saves").join(format!("{}.json", id.replace(['/', '\\'], " ")))
    }

    /// How many can play on one server of a game.
    fn max_players(&self, id: &str) -> usize {
        let version = self.games.lock().unwrap().get(id).map_or(0, |g| g.version);
        ProjectSettings::load(&self.version_dir(id, version)).max_players.clamp(1, MOST_PLAYERS)
    }
}

fn refuse_to(c: &Connection, why: &str) {
    c.send(encode(&ToClient::Refused(why.into())));
    std::thread::sleep(Duration::from_millis(100)); //(so it goes before the connection closes)
}

fn start_place(project: &Path) -> String {
    ProjectSettings::load(project).start_scene
}

fn start_scene(project: &Path) -> Option<PathBuf> {
    Some(project.join(start_place(project))).filter(|p| p.is_file())
}

/// A private server's number, from its code (which only those let in know).
pub fn hashed(code: &str) -> String {
    if code.is_empty() {
        return String::new();
    }
    hex(&ring::digest::digest(&ring::digest::SHA256, code.as_bytes()).as_ref()[..12])
}

/// A room's own thread: the game's server, until it's been empty for a while.
fn open_room(hub: Arc<Hub>, game: String, version: u32, here: Here, dir: PathBuf) -> Room {
    let (joins, arrivals) = channel();
    let players = Arc::new(Mutex::new(Vec::new()));
    let done = Arc::new(AtomicBool::new(false));
    let room = Room { joins, game: game.clone(), version, here: here.clone(), players: players.clone(), done: done.clone() };
    std::thread::Builder::new()
        .name(format!("room {game}"))
        .spawn(move || {
            let name = format!("{game}@{version} {}", here.server);
            if let Err(e) = run_room(&hub, &game, &name, here, &dir, arrivals, &players) {
                println!("[{name}] stopped: {e}");
            }
            done.store(true, Ordering::Relaxed);
        })
        .expect("a thread for the room");
    room
}

fn run_room(hub: &Arc<Hub>, game: &str, name: &str, here: Here, dir: &Path, arrivals: Receiver<(Connection, String)>, players: &Mutex<Vec<String>>) -> Result<(), String> {
    let scene = crate::scene::load_scene(&dir.join(&here.place))?;
    let mut server = Server::new(scene, dir.to_path_buf());
    (server.world.shop.pretend, server.world.shop.waits) = (false, true);
    server.world.saves = hub.saves(game);
    server.world.here = here;
    server.world.here.groups = ProjectSettings::load(dir).groups;
    server.world.here.maker = hub.games.lock().unwrap().get(game).map(|g| g.owner.clone()).unwrap_or_default();
    crate::netplay::configure(&mut server);
    let tick = Duration::from_secs_f32(1.0 / server.tick_rate);
    let mut host = ServerHost::new(server, None);
    let (tickets, to) = (hub.clone(), game.to_string());
    host.ticket = Some(Box::new(move |user| tickets.ticket(user, &to)));
    println!("[{name}] opened");
    let mut empty_since = Instant::now();
    let mut visited = Instant::now();
    let mut next = Instant::now();
    loop {
        for (c, player) in arrivals.try_iter() {
            host.add(c, player);
        }
        let idle = host.server.idle() && host.connected() == 0 && !host.waiting();
        if idle {
            if empty_since.elapsed() > ROOM_LINGER {
                //(anyone who arrives from now on finds it closed, and gets a new room)
                drop(arrivals);
                host.server.close();
                println!("[{name}] closed");
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
            next = Instant::now();
            continue;
        }
        empty_since = Instant::now();
        let shop = &host.server.world.shop;
        if next >= visited + VISIT || host.server.world.players.iter().any(|p| !shop.known.contains(&p.user_id)) {
            visited = next;
            hub.payments.visit(game, &mut host.server.world);
            let stopped = hub.shop(game).err().filter(|(status, _)| *status == 403);
            if let Some((_, why)) = stopped {
                host.close(&why);
                return Ok(());
            }
        }
        host.tick(tick.as_secs_f32());
        if host.waiting() || next >= visited {
            *players.lock().unwrap() = host.names();
        }
        for line in host.log.drain(..) {
            println!("[{name}] {line}");
        }
        next += tick;
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else if now - next > Duration::from_millis(250) {
            next = now;
        }
    }
}

/// Where a hub keeps everything: the Railway volume, wherever it's mounted (Railway says where);
/// else `$MOBIUS_DATA`; else `./mobius-data`.
pub fn data_dir() -> PathBuf {
    std::env::var("RAILWAY_VOLUME_MOUNT_PATH").ok().filter(|p| !p.is_empty())
        .or_else(|| std::env::var("MOBIUS_DATA").ok())
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::project::renamed(Path::new("."), "mobius-data", "wrath-data"))
}

/// `--hub-server`: runs a hub until it's stopped.
pub fn run(data: PathBuf, port: u16) -> Result<(), String> {
    //on Railway without a volume, everything is in the container, which each deploy replaces
    if std::env::var_os("RAILWAY_ENVIRONMENT").is_some() && std::env::var_os("RAILWAY_VOLUME_MOUNT_PATH").is_none() {
        println!("WARNING: this service has no volume, so accounts and games are lost on every deploy.");
        println!("WARNING: in Railway, add a volume to this service (any mount path; /data is usual).");
    }
    let hub = Arc::new(Hub::open(data.clone())?);
    let api = hub.clone();
    let handler: Handler = Arc::new(move |r| api.handle(r));
    let listener = Listener::bind_with(port, Some(handler))?;
    println!("Mobius hub on port {} with {} accounts and {} games, keeping them in {}", listener.port, hub.accounts.lock().unwrap().users.len(), hub.games.lock().unwrap().len(), data.display());
    loop {
        for c in listener.accept() {
            hub.join(c);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

// ---- the player's side ----

/// Signed in to a hub (kept in ~/.mobius/hub.json).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Login {
    pub hub: String,
    pub name: String,
    pub token: String,
}

impl Login {
    pub fn saved() -> Option<Login> {
        serde_json::from_slice(&std::fs::read(mobius_folder().join("hub.json")).ok()?).ok()
    }

    /// Signs out on this computer (the hub's address is still remembered, see `last_hub`).
    pub fn forget() {
        let _ = std::fs::remove_file(mobius_folder().join("hub.json"));
    }

    fn save(&self) -> Result<(), String> {
        let _ = write_atomic(&mobius_folder().join("last-hub"), self.hub.as_bytes());
        let path = mobius_folder().join("hub.json");
        write_atomic(&path, &serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?)?;
        //(the token is as good as the password: only this user reads it)
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }
}

/// The Mobius hub on Railway: the one to use unless another is chosen.
pub const DEFAULT_HUB: &str = "wrath-hub-production.up.railway.app";

/// `$MOBIUS_HUB`, else the hub signed in to last (kept after signing out), else `DEFAULT_HUB`.
pub fn last_hub() -> Option<String> {
    std::env::var("MOBIUS_HUB").ok()
        .or_else(|| Login::saved().map(|l| l.hub))
        .or_else(|| std::fs::read_to_string(mobius_folder().join("last-hub")).ok())
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty())
        .or_else(|| Some(DEFAULT_HUB.to_string()))
}

/// `http://host` from what someone typed (a bare host is https, as hosted hubs are).
pub fn hub_address(typed: &str) -> String {
    let t = typed.trim().trim_end_matches('/');
    if t.contains("://") {
        t.to_string()
    } else if t.starts_with("localhost") || t.starts_with("127.") {
        format!("http://{t}")
    } else {
        format!("https://{t}")
    }
}

const TIMEOUT: Duration = Duration::from_secs(30);

fn api(method: &str, url: &str, token: Option<&str>, body: &[u8]) -> Result<Vec<u8>, String> {
    let auth = token.map(|t| format!("Bearer {t}"));
    let mut headers = vec![("Content-Type", "application/json")];
    if let Some(a) = &auth {
        headers.push(("Authorization", a.as_str()));
    }
    let (status, body) = http(method, url, &headers, body, TIMEOUT)?;
    if status != 200 {
        let why = serde_json::from_slice::<serde_json::Value>(&body).ok()
            .and_then(|v| v.get("error")?.as_str().map(String::from))
            .unwrap_or_else(|| format!("The hub said {status}"));
        return Err(why);
    }
    Ok(body)
}

/// Makes an account (`signup`) or signs in, and remembers it.
pub fn sign_in(hub: &str, name: &str, password: &str, signup: bool, invite: &str) -> Result<Login, String> {
    let hub = hub_address(hub);
    let body = json!({ "name": name, "password": password, "invite": invite }).to_string();
    let answer = api("POST", &format!("{hub}/api/{}", if signup { "signup" } else { "login" }), None, body.as_bytes())?;
    let v: serde_json::Value = serde_json::from_slice(&answer).map_err(|e| e.to_string())?;
    let login = Login {
        hub,
        name: v.get("name").and_then(|n| n.as_str()).unwrap_or(name).into(),
        token: v.get("token").and_then(|t| t.as_str()).ok_or("The hub didn't sign us in")?.into(),
    };
    login.save()?;
    Ok(login)
}

/// Publishes a project to the hub signed in to.
pub fn publish(login: &Login, project: &Path) -> Result<GameInfo, String> {
    let mut settings = crate::project::ProjectSettings::load(project);
    //only what the game's server runs: its scripts and scenes, not pictures, meshes or sounds
    //(players play their own copy of the game, an exported build)
    let package = pack::pack_where(project, pack::for_server)?;
    let url = format!("{}/api/games?title={}", login.hub, percent_encode(&settings.name));
    let answer = api("POST", &url, Some(&login.token), &package)?;
    let info: GameInfo = serde_json::from_slice(&answer).map_err(|e| e.to_string())?;
    //the project remembers where it's published, for its exported builds to join
    let online = crate::project::OnlineGame { hub: login.hub.clone(), id: info.id.clone() };
    if settings.online.as_ref() != Some(&online) {
        settings.online = Some(online);
        settings.save(project)?;
    }
    Ok(info)
}

/// For the hub's admins: its reports and suspensions, after changing something (see `guard`).
pub fn admin(login: &Login, change: Option<(&str, &str, &str)>) -> Result<serde_json::Value, String> {
    let url = format!("{}/api/admin", login.hub);
    let body = change.map(|(action, what, why)| json!({ "action": action, "what": what, "why": why }).to_string()).unwrap_or_default();
    let answer = api(if body.is_empty() { "GET" } else { "POST" }, &url, Some(&login.token), body.as_bytes())?;
    serde_json::from_slice(&answer).map_err(|e| e.to_string())
}

/// Takes one of the signed-in player's games off the hub.
pub fn take_down(login: &Login, id: &str) -> Result<(), String> {
    api("DELETE", &format!("{}/api/games/{}", login.hub, percent_encode(id)), Some(&login.token), &[]).map(|_| ())
}

pub fn games(hub: &str) -> Result<Vec<GameInfo>, String> {
    let answer = api("GET", &format!("{}/api/games", hub_address(hub)), None, &[])?;
    serde_json::from_slice(&answer).map_err(|e| e.to_string())
}

/// The address that joins a published game's room with a copy whose fingerprint is this.
pub fn join_url(hub: &str, id: &str, fingerprint: &str) -> String {
    let ws = hub_address(hub).replacen("https://", "wss://", 1).replacen("http://", "ws://", 1);
    format!("{ws}/play/{}/{}", percent_encode(id), percent_encode(fingerprint))
}

/// Asks the signed-in player's hub something (`path`: after /api/), on a thread.
#[cfg(not(mobius_server))]
pub fn ask_later(login: &Login, method: &'static str, path: &str, body: serde_json::Value) -> Receiver<Result<serde_json::Value, String>> {
    let (send, receive) = channel();
    let (url, token) = (format!("{}/api/{path}", login.hub), login.token.clone());
    let body = if body.is_null() { Vec::new() } else { body.to_string().into_bytes() };
    std::thread::spawn(move || {
        let answer = api(method, &url, Some(&token), &body).and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string()));
        send.send(answer)
    });
    receive
}

/// The hub and the game's id in an address `join_url` made.
#[cfg(not(mobius_server))]
pub fn joined(url: &str) -> Option<(String, String)> {
    let (hub, rest) = url.split_once("/play/")?;
    let hub = hub.replacen("wss://", "https://", 1).replacen("ws://", "http://", 1);
    Some((hub, crate::transport::percent_decode(rest.split('/').next()?)))
}

/// The address to join at, wherever a server sent this player (`to`), as whoever they are.
#[cfg(not(mobius_server))]
pub fn going(url: &str, to: Option<&Destination>) -> Result<String, String> {
    let Some(to) = to else { return with_ticket(url) };
    let url = url.split('?').next().unwrap_or(url);
    let to = [("place", &to.place), ("server", &to.server), ("code", &to.code), ("ticket", &to.ticket)];
    let parts: Vec<String> = to.iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| format!("{k}={}", percent_encode(v))).collect();
    Ok(format!("{url}?{}", parts.join("&")))
}

/// The address to join at as whoever is signed in there: with a ticket from the hub, which tells
/// the game's room who this is.
#[cfg(not(mobius_server))]
pub fn with_ticket(url: &str) -> Result<String, String> {
    let Some((hub, game)) = joined(url) else { return Ok(url.into()) };
    let Some(login) = Login::saved().filter(|l| l.hub == hub) else { return Ok(url.into()) };
    let answer = ask_later(&login, "POST", "ticket", json!({ "game": game })).recv().map_err(|e| e.to_string())?;
    match answer {
        Ok(v) => Ok(format!("{url}{}ticket={}", if url.contains('?') { "&" } else { "?" }, v["ticket"].as_str().unwrap_or_default())),
        Err(e) if e == "Sign in first" => Ok(url.into()), //(signed in too long ago: as a guest)
        Err(e) => Err(e),
    }
}

/// A project on this machine published as `id` (the projects the start screen lists).
#[cfg(not(mobius_server))]
pub fn local_copy(id: &str) -> Option<PathBuf> {
    crate::project::recent().into_iter().find(|p| crate::project::ProjectSettings::load(p).online.is_some_and(|o| o.id == id))
}

/// Gets a game ready to play: the copy of it on this machine, if it matches the published
/// version, and the address to join it at. Games aren't downloaded: players have their own
/// copy (an exported build, or the project itself).
#[cfg(not(mobius_server))]
pub fn ready(hub: &str, id: &str) -> Result<(PathBuf, String, GameInfo), String> {
    let hub = hub_address(hub);
    let info: GameInfo = serde_json::from_slice(&api("GET", &format!("{hub}/api/games/{}", percent_encode(id)), None, &[])?).map_err(|e| e.to_string())?;
    let dir = local_copy(&info.id).ok_or_else(|| format!("{} isn't on this computer: get its build from {}", info.title, info.owner))?;
    let fingerprint = pack::fingerprint_of(&dir)?;
    if fingerprint != info.fingerprint {
        return Err(format!("This copy of {} isn't the published version: publish it again (or get the newest build)", info.title));
    }
    Ok((dir, join_url(&hub, &info.id, &fingerprint), info))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_have_dates() {
        assert_eq!([0, 951_782_400, 1_735_689_599, 1_735_689_600].map(day), ["1970-01-01", "2000-02-29", "2024-12-31", "2025-01-01"]);
    }

    #[test]
    fn packs_round_trip_and_refuse_strange_paths() {
        let base = std::env::temp_dir().join(format!("mobius-pack-test-{}", std::process::id()));
        let project = base.join("game");
        std::fs::create_dir_all(project.join("scenes")).unwrap();
        std::fs::create_dir_all(project.join(".git")).unwrap();
        std::fs::write(project.join("scenes/main.wscene"), b"scene").unwrap();
        std::fs::write(project.join("project.json"), br#"{"name":"G","mode":"ThreeD","start_scene":"scenes/main.wscene","export_folder":""}"#).unwrap();
        std::fs::write(project.join(".git/secret"), b"no").unwrap();
        let data = pack::pack(&project).unwrap();
        let names: Vec<String> = pack::files(&data).unwrap().into_iter().map(|(p, _)| p).collect();
        assert_eq!(names, vec!["project.json", "scenes/main.wscene"]);
        pack::unpack(&data, &base.join("out")).unwrap();
        assert_eq!(std::fs::read(base.join("out/scenes/main.wscene")).unwrap(), b"scene");

        //text is deflated, and comes back the same
        let big = "{\"name\": \"Part\", \"position\": [1.0, 2.0, 3.0]},\n".repeat(20_000);
        std::fs::write(project.join("scenes/big.wscene"), &big).unwrap();
        let data = pack::pack(&project).unwrap();
        assert!(data.len() < big.len() / 10, "{} bytes for {}", data.len(), big.len());
        pack::unpack(&data, &base.join("out")).unwrap();
        assert_eq!(std::fs::read_to_string(base.join("out/scenes/big.wscene")).unwrap(), big);

        //one made when this was called Wrath opens too
        let old = [b"WRATHPAK2\n", data.strip_prefix(b"MOBIUSPAK2\n").unwrap()].concat();
        assert_eq!(pack::files(&old).unwrap().len(), 3);

        //a path that climbs out
        let mut evil = b"MOBIUSPAK1\n".to_vec();
        let path = b"../escape";
        evil.extend((path.len() as u32).to_le_bytes());
        evil.extend(path);
        evil.extend(1u64.to_le_bytes());
        evil.push(b'x');
        assert!(pack::unpack(&evil, &base.join("evil")).is_err());
        assert!(!base.join("escape").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn publishing_keeps_only_the_server_files_and_rooms_go_by_fingerprint() {
        let base = std::env::temp_dir().join(format!("mobius-publish-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let project = base.join("game");
        std::fs::create_dir_all(project.join("scenes")).unwrap();
        std::fs::write(project.join("scenes/main.wscene"), serde_json::to_vec(&crate::scene::Scene::default()).unwrap()).unwrap();
        std::fs::write(project.join("scenes/sky.png"), b"a big picture").unwrap();
        std::fs::write(project.join("project.json"), br#"{"name":"G","mode":"ThreeD","start_scene":"scenes/main.wscene","export_folder":""}"#).unwrap();
        let package = pack::pack_where(&project, pack::for_server).unwrap();
        let names: Vec<String> = pack::files(&package).unwrap().into_iter().map(|(p, _)| p).collect();
        assert_eq!(names, vec!["project.json", "scenes/main.wscene"], "no pictures");

        let hub = Hub::open(base.join("hub")).unwrap();
        let info = hub.publish("maxim", "G", &package).unwrap();
        let mine = pack::fingerprint_of(&project).unwrap();
        assert_eq!(info.fingerprint, mine);
        assert_eq!(hub.version_with(&info.id, &mine), Some(1));
        //the project's settings (where it's published) aren't part of it
        std::fs::write(project.join("project.json"), br#"{"name":"G","start_scene":"scenes/main.wscene","online":{"hub":"h","id":"maxim.g"}}"#).unwrap();
        assert_eq!(pack::fingerprint_of(&project).unwrap(), mine);
        //a changed game is another version
        std::fs::write(project.join("scenes/extra.wscene"), b"{}").unwrap();
        assert_eq!(hub.version_with(&info.id, &pack::fingerprint_of(&project).unwrap()), None);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn accounts_sign_up_log_in_and_keep() {
        let data = std::env::temp_dir().join(format!("mobius-hub-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let hub = Hub::open(data.clone()).unwrap();
        assert!(hub.signup("ab", "password1").is_err(), "short name");
        assert!(hub.signup("Maxim", "short").is_err(), "short password");
        let token = hub.signup("Maxim", "password1").unwrap();
        assert!(hub.signup("maxim", "password2").is_err(), "names are unique, any case");
        assert!(hub.login("Maxim", "wrong-one").is_err());
        let (name, second) = hub.login("MAXIM", "password1").unwrap();
        assert_eq!(name, "Maxim");
        assert_ne!(token, second);
        let req = |t: &str| Request { method: "GET".into(), path: "/api/me".into(), headers: vec![("Authorization".into(), format!("Bearer {t}"))], ..Default::default() };
        assert_eq!(hub.handle(req(&token)).status, 200);
        assert_eq!(hub.handle(req("nonsense")).status, 401);
        //the password itself is nowhere on disk
        let saved = std::fs::read_to_string(data.join("accounts.json")).unwrap();
        assert!(!saved.contains("password1"));
        //and it's all still there after a restart
        drop(hub);
        let hub = Hub::open(data.clone()).unwrap();
        assert!(hub.login("maxim", "password1").is_ok());
        assert_eq!(game_id("Maxim", "Steal an Egg!"), "maxim.steal-an-egg");

        //one address can't make accounts or guess passwords endlessly
        let post = |path: &str, body: serde_json::Value, from: &str| hub.handle(Request {
            method: "POST".into(), path: path.into(), body: body.to_string().into_bytes(),
            headers: vec![("X-Forwarded-For".into(), format!("{from}, 10.0.0.1"))], ..Default::default()
        }).status;
        for i in 0..5 {
            assert_eq!(post("/api/signup", json!({ "name": format!("bot{i}"), "password": "password1" }), "1.2.3.4"), 200);
        }
        assert_eq!(post("/api/signup", json!({ "name": "bot5", "password": "password1" }), "1.2.3.4"), 429);
        assert_eq!(post("/api/signup", json!({ "name": "bot5", "password": "password1" }), "5.6.7.8"), 200, "others still can");
        for _ in 0..10 {
            assert_eq!(post("/api/login", json!({ "name": "maxim", "password": "guess1234" }), "9.9.9.9"), 401);
        }
        assert_eq!(post("/api/login", json!({ "name": "maxim", "password": "password1" }), "9.9.9.9"), 429);
        //right passwords don't use up the tries
        for _ in 0..12 {
            assert_eq!(post("/api/login", json!({ "name": "maxim", "password": "password1" }), "8.8.8.8"), 200);
        }
        drop(hub);

        //a hub with an invite code wants it
        // SAFETY: tests that read MOBIUS_INVITE_CODE are only this one
        unsafe { std::env::set_var("MOBIUS_INVITE_CODE", "letmein") };
        let hub = Hub::open(data.clone()).unwrap();
        unsafe { std::env::remove_var("MOBIUS_INVITE_CODE") };
        let signup = |invite: &str, name: &str| hub.handle(Request { method: "POST".into(), path: "/api/signup".into(), body: json!({ "name": name, "password": "password1", "invite": invite }).to_string().into_bytes(), ..Default::default() }).status;
        assert_eq!(signup("", "newbie"), 403);
        assert_eq!(signup("letmeim", "newbie"), 403);
        assert_eq!(signup("letmein", "newbie"), 200);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// A full server gets another beside it; friends come together; private servers need a code.
    #[test]
    fn players_are_put_on_servers() {
        let base = std::env::temp_dir().join(format!("mobius-rooms-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let project = base.join("game");
        std::fs::create_dir_all(project.join("scenes")).unwrap();
        let scene = crate::scene::Scene::default();
        let text = serde_json::to_vec(&scene).unwrap();
        std::fs::write(project.join("scenes/main.wscene"), &text).unwrap();
        std::fs::write(project.join("scenes/lobby.wscene"), &text).unwrap();
        std::fs::write(project.join("project.json"), br#"{"start_scene":"scenes/main.wscene","max_players":2,"places":{"7":"scenes/lobby.wscene"}}"#).unwrap();

        let hub = Arc::new(Hub::open(base.join("hub")).unwrap());
        let tokens: HashMap<&str, String> = ["Ana", "Bob", "Cat", "Dan"].map(|n| (n, hub.signup(n, "password1").unwrap())).into();
        let id = hub.publish("Ana", "G", &pack::pack_where(&project, pack::for_server).unwrap()).unwrap().id;
        let listener = Listener::bind_with(0, None).unwrap();
        let url = join_url(&format!("http://localhost:{}", listener.port), &id, &pack::fingerprint_of(&project).unwrap());
        let arrivals = hub.clone();
        std::thread::spawn(move || loop {
            listener.accept().into_iter().for_each(|c| arrivals.join(c));
            std::thread::sleep(Duration::from_millis(5));
        });
        let ask = |who: &str, method: &str, path: &str, body: serde_json::Value| -> serde_json::Value {
            let headers = vec![("Authorization".into(), format!("Bearer {}", tokens[who]))];
            let answer = hub.handle(Request { method: method.into(), path: path.into(), headers, body: body.to_string().into_bytes(), ..Default::default() });
            serde_json::from_slice(&answer.body).unwrap()
        };
        let join = |who: &str, to: Destination| {
            let ticket = hub.ticket(who, &id);
            let url = going(&url, Some(&Destination { ticket, ..to })).unwrap();
            crate::netplay::RemoteLink::join(&url, "nobody", net::fingerprint(&scene)).map(|(link, welcome)| (link, welcome.name, welcome.here))
        };
        let to = Destination::default;

        ask("Ana", "POST", "/api/friends", json!({ "name": "dan" }));
        assert_eq!(ask("Dan", "GET", "/api/friends", json!(null))["asking"], json!(["Ana"]));
        ask("Dan", "POST", "/api/friends", json!({ "name": "Ana" }));

        let (_a, name, first) = join("Ana", to()).unwrap();
        assert_eq!((name.as_str(), first.max_players), ("Ana", 2));
        assert_eq!(ask("Dan", "GET", "/api/friends", json!(null))["friends"][0], json!({ "name": "Ana", "game": id, "server": first.server }));
        let (_b, _, second) = join("Bob", to()).unwrap();
        assert_eq!(second.server, first.server);
        let (c, _, third) = join("Cat", to()).unwrap();
        assert_ne!(third.server, first.server);
        assert_eq!(join("Dan", Destination { server: first.server.clone(), ..to() }).err().unwrap(), "That server is full, or has closed");
        assert_eq!(ask("Ana", "GET", &format!("/api/games/{id}/servers"), json!(null)).as_array().unwrap().len(), 2);

        let code = ask("Cat", "POST", &format!("/api/games/{id}/private"), json!(null))["code"].as_str().unwrap().to_string();
        drop(c);
        let (_c, _, private) = join("Cat", Destination { code: code.clone(), ..to() }).unwrap();
        assert_eq!((private.owner, private.private.clone()), (net::user_id("Cat"), hashed(&code)));
        assert!(join("Dan", Destination { code: "guessed".into(), ..to() }).is_err());
        let (_d, _, lobby) = join("Dan", Destination { place: "scenes/lobby.wscene".into(), ..to() }).unwrap();
        assert_eq!(lobby.place, "scenes/lobby.wscene");
        assert_eq!(lobby.friends[0]["name"], "Ana");
        assert!(join("Dan", Destination { place: "../accounts.json".into(), ..to() }).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }
}
