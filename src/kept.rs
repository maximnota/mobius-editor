//! What a game keeps for its scripts, shared by every server of it in this program (on a hub, all
//! of the game's rooms): data stores (written to a file beside the game's saves), memory stores
//! (gone when the program ends), and messages between servers.
//!
//! A store is a list of entries by key. Changing one can be made to depend on the version it was
//! read at (`put`), so two servers changing the same thing at once can't lose either change.
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Earlier values of an entry kept, and for how many seconds.
const VERSIONS: usize = 10;
const VERSION_TIME: f64 = 30.0 * 86400.0;
/// The longest one value can be, written as JSON, and all of a game's together.
const LONGEST: usize = 4 << 20;
const MOST: usize = 256 << 20;
/// Stores whose names start with this aren't written to the file.
pub const MEMORY: &str = "memory:";
/// Players sent away for good (or a while), by UserId: `{"until", "reason"}`.
pub const BANS: &str = "bans";
/// What players sent here came with, and each one's friends, by UserId.
pub const ARRIVALS: &str = "memory:arrivals";
pub const FRIENDS: &str = "memory:friends";
/// What's counted of a game, by "day/what": how often, and what it came to.
pub const COUNTED: &str = "analytics";
/// Servers scripts reserved, by their code.
pub const RESERVED: &str = "reserved";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Entry {
    /// Null: it was removed.
    pub value: Value,
    pub version: u64,
    pub created: f64,
    pub updated: f64,
    /// What's kept beside it (whose it is, its metadata, what it's sorted by).
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub extra: Value,
    /// When it goes by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<f64>,
    /// What it was before, newest last (one an hour).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub before: Vec<Entry>,
}

#[derive(Default, Serialize, Deserialize)]
struct Stores {
    stores: BTreeMap<String, BTreeMap<String, Entry>>,
    /// Goes up with each change.
    version: u64,
}

#[derive(Default)]
pub struct Kept {
    file: PathBuf,
    saved: Stores,
    memory: BTreeMap<String, BTreeMap<String, Entry>>,
    size: usize,
    /// Changed since the file was written.
    dirty: bool,
    messages: VecDeque<(u64, String, Value)>,
    said: u64,
}

pub fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// What the game whose saves are in this file keeps.
pub fn of(saves: &Path) -> Arc<Mutex<Kept>> {
    static ALL: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<Kept>>>>> = OnceLock::new();
    let mut all = ALL.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    all.entry(saves.to_path_buf()).or_insert_with(|| Arc::new(Mutex::new(Kept::open(saves.with_extension("data.json"))))).clone()
}

pub fn lock(kept: &Mutex<Kept>) -> MutexGuard<'_, Kept> {
    kept.lock().unwrap_or_else(|e| e.into_inner())
}

impl Kept {
    fn open(file: PathBuf) -> Kept {
        let text = std::fs::read(&file).unwrap_or_default();
        let saved = serde_json::from_slice(&text).unwrap_or_else(|e| {
            if !text.is_empty() {
                //(never written over: somebody's progress may still be read out of it)
                let aside = file.with_extension(format!("damaged-{}", now() as u64));
                eprintln!("{} is damaged ({e}); it's now {}", file.display(), aside.display());
                std::fs::rename(&file, aside).ok();
            }
            Stores::default()
        });
        Kept { file, saved, size: text.len(), ..Default::default() }
    }

    fn stores(&self, store: &str) -> &BTreeMap<String, BTreeMap<String, Entry>> {
        if store.starts_with(MEMORY) { &self.memory } else { &self.saved.stores }
    }

    /// An entry (one that was removed too: its value is null).
    pub fn get(&self, store: &str, key: &str, now: f64) -> Option<&Entry> {
        self.stores(store).get(store)?.get(key).filter(|e| e.expires.is_none_or(|t| t > now))
    }

    /// Puts a value in (null: removes it), if the entry's still at this version (None: whatever
    /// it's at; 0: if there's none). Its new version, or None if somebody else changed it.
    pub fn put(&mut self, store: &str, key: &str, value: Value, extra: Value, expires: Option<f64>, expected: Option<u64>, now: f64) -> Result<Option<u64>, String> {
        let was = self.get(store, key, now).cloned();
        if expected.is_some_and(|v| v != was.as_ref().map_or(0, |w| w.version)) {
            return Ok(None);
        }
        let length = value.to_string().len();
        if length > LONGEST {
            return Err(format!("That's too long to keep ({length} characters, the most is {LONGEST})"));
        }
        if self.size + length > MOST {
            return Err("This game keeps as much as it can already".into());
        }
        self.saved.version += 1;
        let version = self.saved.version;
        let memory = store.starts_with(MEMORY);
        let mut entry = Entry { value, version, created: now, updated: now, extra, expires, before: Vec::new() };
        if let Some(mut was) = was {
            self.size = self.size.saturating_sub(was.value.to_string().len());
            if !was.value.is_null() {
                entry.created = was.created;
            }
            entry.before = std::mem::take(&mut was.before);
            if !memory && (was.updated / 3600.0).floor() != (now / 3600.0).floor() {
                entry.before.push(was);
                entry.before.retain(|b| b.updated + VERSION_TIME > now);
                let over = entry.before.len().saturating_sub(VERSIONS);
                entry.before.drain(..over);
            }
        }
        self.size += length;
        if memory {
            let entries = self.memory.entry(store.into()).or_default();
            entries.retain(|_, e| e.expires.is_none_or(|t| t > now));
            if entry.value.is_null() { entries.remove(key) } else { entries.insert(key.into(), entry) };
        } else {
            self.saved.stores.entry(store.into()).or_default().insert(key.into(), entry);
            self.dirty = true;
        }
        Ok(Some(version))
    }

    /// A store's entries, by key.
    pub fn entries(&self, store: &str, now: f64) -> impl Iterator<Item = (&String, &Entry)> {
        self.stores(store).get(store).into_iter().flatten().filter(move |(_, e)| e.expires.is_none_or(|t| t > now))
    }

    /// The names of the stores there are.
    pub fn names(&self) -> impl Iterator<Item = &String> {
        self.saved.stores.keys()
    }

    /// Says something to every server of this game.
    pub fn say(&mut self, topic: &str, message: Value) {
        self.said += 1;
        self.messages.push_back((self.said, topic.into(), message));
        if self.messages.len() > 1000 {
            self.messages.pop_front();
        }
    }

    /// What was said after message number `after`, and the last one's number.
    pub fn heard(&self, after: u64) -> (u64, Vec<(String, Value)>) {
        (self.said, self.messages.iter().filter(|(n, ..)| *n > after).map(|(_, topic, m)| (topic.clone(), m.clone())).collect())
    }
}

/// Writes what changed to the file now.
pub fn write(kept: &Mutex<Kept>) {
    let (file, text) = {
        let mut k = lock(kept);
        if !std::mem::take(&mut k.dirty) {
            return;
        }
        (k.file.clone(), serde_json::to_vec(&k.saved).unwrap_or_default())
    };
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).ok();
    }
    //(written beside it first: stopping halfway can't leave half a file)
    let fresh = file.with_extension("tmp");
    if let Err(e) = std::fs::write(&fresh, text).and_then(|_| std::fs::rename(&fresh, &file)) {
        eprintln!("Couldn't save {}: {e}", file.display());
        lock(kept).dirty = true;
    }
}

/// Changes an entry, and has it written soon (see `Kept::put`).
pub fn put(kept: &Arc<Mutex<Kept>>, store: &str, key: &str, value: Value, extra: Value, expires: Option<f64>, expected: Option<u64>) -> Result<Option<u64>, String> {
    let mut k = lock(kept);
    let was = k.dirty;
    let done = k.put(store, key, value, extra, expires, expected, now());
    if k.dirty && !was {
        write_soon(kept);
    }
    done
}

/// Writes what changed within a second (so many changes at once are one write).
fn write_soon(kept: &Arc<Mutex<Kept>>) {
    let kept = kept.clone();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(1));
            write(&kept);
            //(couldn't: it tries again)
            if !lock(&kept).dirty {
                return;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keeps_versions_and_refuses_stale_changes() {
        let dir = std::env::temp_dir().join(format!("mobius-kept-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("game.data.json");
        std::fs::remove_file(&file).ok();
        let mut k = Kept::open(file.clone());
        let hour = 3600.0;
        let first = k.put("data:a", "x", json!(1), Value::Null, None, Some(0), hour).unwrap().unwrap();
        assert_eq!(k.put("data:a", "x", json!(5), Value::Null, None, Some(first + 7), hour), Ok(None));
        k.put("data:a", "x", json!(2), Value::Null, None, Some(first), hour + 1.0).unwrap().unwrap();
        k.put("data:a", "x", json!(3), Value::Null, None, None, hour * 2.5).unwrap().unwrap();
        let e = k.get("data:a", "x", hour * 3.0).unwrap();
        assert_eq!((e.value.clone(), e.created, e.before.len(), e.before[0].value.clone()), (json!(3), hour, 1, json!(2)));

        k.put("memory:m", "x", json!(1), Value::Null, Some(10.0), None, 5.0).unwrap();
        assert!(k.get("memory:m", "x", 9.0).is_some() && k.get("memory:m", "x", 11.0).is_none());
        k.say("hi", json!("there"));
        assert_eq!((k.heard(0).1.len(), k.heard(1).1.len()), (1, 0));

        let k = Mutex::new(k);
        write(&k);
        let again = Kept::open(file.clone());
        assert_eq!(again.get("data:a", "x", 0.0).unwrap().value, json!(3));
        assert!(again.entries("memory:m", 0.0).next().is_none());
        std::fs::write(&file, "half a fi").unwrap();
        assert!(Kept::open(file).names().next().is_none());
        assert_eq!(std::fs::read_dir(&dir).unwrap().flatten().filter(|f| f.file_name().to_string_lossy().contains("damaged")).count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
