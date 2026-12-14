//! Who's friends with whom on a hub, and players' private servers (see `online`).
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::online::{hex, random, write_atomic};

/// The most friends (and asks) one player can have.
const MOST: usize = 200;

#[derive(Default, Serialize, Deserialize)]
struct Book {
    /// Who asked to be whose friend. Both ways round: they're friends.
    asked: BTreeSet<(String, String)>,
    /// Private servers: code -> (game, owner).
    private: BTreeMap<String, (String, String)>,
}

pub struct Social {
    file: PathBuf,
    book: Mutex<Book>,
}

impl Social {
    pub fn open(data: &Path) -> Result<Social, String> {
        let file = data.join("social.json");
        let book = match std::fs::read(&file) {
            Ok(text) => serde_json::from_slice(&text).map_err(|e| format!("social.json is damaged: {e}"))?,
            Err(_) => Book::default(),
        };
        Ok(Social { file, book: Mutex::new(book) })
    }

    fn save(&self, book: &Book) -> Result<(), String> {
        write_atomic(&self.file, &serde_json::to_vec(book).map_err(|e| e.to_string())?)
    }

    /// `user` asks `other` to be friends, or says yes to them; or (`add`: false) no more.
    pub fn befriend(&self, user: &str, other: &str, add: bool) -> Result<(), String> {
        let mut book = self.book.lock().unwrap();
        if user == other {
            return Err("That's you".into());
        }
        if !add {
            book.asked.remove(&(user.into(), other.into()));
            book.asked.remove(&(other.into(), user.into()));
        } else if book.asked.iter().filter(|(a, _)| a == user).count() >= MOST {
            return Err(format!("{MOST} friends is the most"));
        } else {
            book.asked.insert((user.into(), other.into()));
        }
        self.save(&book)
    }

    pub fn friends(&self, user: &str) -> Vec<String> {
        let book = self.book.lock().unwrap();
        book.asked.iter().filter(|(a, b)| a == user && book.asked.contains(&(b.clone(), a.clone()))).map(|(_, b)| b.clone()).collect()
    }

    /// Those who asked `user`, with no answer yet.
    pub fn asking(&self, user: &str) -> Vec<String> {
        let book = self.book.lock().unwrap();
        book.asked.iter().filter(|(a, b)| b == user && !book.asked.contains(&(b.clone(), a.clone()))).map(|(a, _)| a.clone()).collect()
    }

    /// The code of a player's private server of a game (`fresh`: a new one; the old stops working).
    pub fn private(&self, game: &str, owner: &str, fresh: bool) -> Result<serde_json::Value, String> {
        let mut book = self.book.lock().unwrap();
        let mine = |v: &(String, String)| v.0 == game && v.1 == owner;
        if fresh {
            book.private.retain(|_, v| !mine(v));
        }
        let had = book.private.iter().find(|(_, v)| mine(v)).map(|(code, _)| code.clone());
        let code = had.unwrap_or_else(|| hex(&random::<12>()));
        book.private.insert(code.clone(), (game.into(), owner.into()));
        self.save(&book)?;
        Ok(json!({ "code": code }))
    }

    /// Whose private server of a game a code is.
    pub fn owner(&self, game: &str, code: &str) -> Option<String> {
        self.book.lock().unwrap().private.get(code).filter(|(g, _)| g == game).map(|(_, owner)| owner.clone())
    }
}
