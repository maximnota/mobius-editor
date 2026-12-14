//! Mobius online in the editor (see `online`): signing in, publishing the open project, and the
//! hub's games with a Play button. Shown on the start screen's Online tab and in the editor's
//! Online window. Everything that talks to the hub runs on a thread, so the editor never waits.

use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::time::Instant;

use mobius_game_engine::{Key, Rect};

use crate::editor::Editor;
use crate::panels::dialog;
use crate::online::{self, GameInfo, Login};
use crate::ui::{id, theme, Ui, ROW};

enum Reply {
    SignedIn(Result<Login, String>),
    Games(Result<Vec<GameInfo>, String>),
    Published(Result<GameInfo, String>),
    /// A game's files are here: (folder, address to join, the game).
    Ready(Result<(PathBuf, String, GameInfo), String>),
    TookDown(Result<String, String>),
    /// What's counted of a game: (its title, the hub's list).
    Numbers(Result<(String, serde_json::Value), String>),
    /// A private server of a game is ready: (its id, its title, the code).
    Private(Result<(String, String, String), String>),
}

pub struct Online {
    /// The hub's address, as typed.
    pub hub: String,
    name: String,
    password: String,
    /// Asked for when the hub wants one to make an account.
    invite: String,
    needs_invite: bool,
    pub login: Option<Login>,
    /// What's being done: the answer, when it started, and what to say meanwhile.
    job: Option<(Receiver<Reply>, Instant, String)>,
    /// The last thing that happened (green) or went wrong (red).
    status: Option<Result<String, String>>,
    games: Vec<GameInfo>,
    /// The hub the games list is from (it's fetched when first shown).
    games_from: Option<String>,
    /// Asked once to take this game down: a second click does it.
    take_down: Option<String>,
    friends: Friends,
    /// What's counted of one of the player's own games, while it's looked at.
    numbers: Option<(String, serde_json::Value)>,
    /// A private server's code, as typed: Play joins that one.
    code: String,
}

/// The signed-in player's friends, as the hub last said.
#[derive(Default)]
struct Friends {
    list: serde_json::Value,
    /// What the hub's being asked, and when it was last asked for the list.
    asking: Option<Receiver<Result<serde_json::Value, String>>>,
    asked: Option<Instant>,
    /// A name to ask, as typed.
    name: String,
}

impl Default for Online {
    fn default() -> Self {
        let login = Login::saved();
        let hub = online::last_hub().unwrap_or_default();
        let name = login.as_ref().map(|l| l.name.clone()).unwrap_or_default();
        Self { hub, name, password: String::new(), invite: String::new(), needs_invite: false, login, job: None, status: None, games: Vec::new(), games_from: None, take_down: None, friends: Friends::default(), numbers: None, code: String::new() }
    }
}

impl Online {
    /// Somebody signed in, with friends and games (and one's numbers open), for pictures of it.
    #[cfg(test)]
    pub fn pretend(&mut self, numbers: bool) {
        use serde_json::json;
        self.login = Some(Login { hub: self.hub.clone(), name: "Ana".into(), token: String::new() });
        self.games_from = Some(self.hub.clone());
        self.friends.list = json!({ "asking": ["Cleo"], "friends": [{ "name": "Ben", "game": "ben.tower", "server": "1" }, { "name": "Dan", "game": "", "server": "" }] });
        self.friends.asked = Some(Instant::now());
        self.games = ["Ana", "Ben", "Dan"].map(|owner| serde_json::from_value(json!({
            "id": online::game_id(owner, "Tower"), "title": format!("{owner}'s Tower"), "owner": owner, "version": 3, "published": 0, "size": 2_400_000, "playing": 4,
            "entry": (owner == "Dan").then(|| json!({ "product": 1, "price": 384 })),
        })).unwrap()).to_vec();
        let count = |what: &str, count: u32, sum: u32| json!({ "day": "2026-12-13", "what": what, "count": count, "sum": sum });
        self.numbers = numbers.then(|| ("Ana's Tower".into(), json!([count("visits", 41, 0), count("new players", 12, 0), count("minutes", 0, 620), count("economy Sink Coins Shop Sword", 9, 900)])));
    }

    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    fn start(&mut self, doing: impl Into<String>, work: impl FnOnce() -> Reply + Send + 'static) {
        if self.job.is_some() {
            return;
        }
        let (send, receive) = channel();
        std::thread::spawn(move || {
            let _ = send.send(work());
        });
        self.job = Some((receive, Instant::now(), doing.into()));
    }

    /// Takes in what a finished job found.
    pub fn poll(&mut self) {
        let Some(reply) = self.job.as_ref().and_then(|(r, _, _)| r.try_recv().ok()) else { return };
        self.job = None;
        match reply {
            Reply::SignedIn(Ok(login)) => {
                self.status = Some(Ok(format!("Signed in as {}", login.name)));
                self.hub = login.hub.clone();
                self.name = login.name.clone();
                self.password.clear();
                self.login = Some(login);
                self.games_from = None;
            }
            Reply::Games(Ok(mut games)) => {
                games.sort_by(|a, b| b.playing.cmp(&a.playing).then(b.published.cmp(&a.published)));
                self.games = games;
            }
            Reply::Published(Ok(game)) => {
                self.status = Some(Ok(format!("Published {} (version {}). Export it again: players join with that build.", game.title, game.version)));
                self.games_from = None;
            }
            Reply::Ready(Ok((dir, join, game))) => match self.launch(&dir, &join) {
                Ok(()) => self.status = Some(Ok(format!("Opened {} in its own window", game.title))),
                Err(e) => self.status = Some(Err(format!("Couldn't start {}: {e}", game.title))),
            },
            Reply::TookDown(Ok(title)) => {
                self.status = Some(Ok(format!("Took {title} down")));
                self.games_from = None;
            }
            Reply::Private(Ok((id, title, code))) => {
                self.code = code.clone();
                self.join(&id, &title, &format!("?code={code}"));
            }
            Reply::Numbers(Ok(found)) => self.numbers = Some(found),
            Reply::SignedIn(Err(e)) if e.contains("invite code") => {
                self.needs_invite = true;
                self.status = Some(Err(e));
            }
            Reply::SignedIn(Err(e)) | Reply::Games(Err(e)) | Reply::Published(Err(e)) | Reply::Ready(Err(e)) | Reply::TookDown(Err(e)) | Reply::Private(Err(e)) | Reply::Numbers(Err(e)) => {
                self.status = Some(Err(e));
            }
        }
    }

    /// Plays a game on this computer in a window of its own (this program, as a player).
    fn launch(&self, dir: &std::path::Path, join: &str) -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut command = std::process::Command::new(exe);
        command.arg("--play").arg(dir).arg("--join").arg(join);
        if let Some(login) = &self.login {
            command.env("MOBIUS_NAME", &login.name);
        }
        command.spawn().map(|_| ()).map_err(|e| e.to_string())
    }

    fn sign_in(&mut self, signup: bool) {
        let (hub, name, password, invite) = (self.hub.trim().to_string(), self.name.trim().to_string(), self.password.clone(), self.invite.clone());
        if hub.is_empty() {
            self.status = Some(Err("Type the hub's address first (where your hub runs, such as my-hub.up.railway.app)".into()));
            return;
        }
        if name.is_empty() || password.is_empty() {
            self.status = Some(Err("Type a name and a password".into()));
            return;
        }
        self.status = None;
        let doing = if signup { "Making your account..." } else { "Signing in..." };
        self.start(doing, move || Reply::SignedIn(online::sign_in(&hub, &name, &password, signup, &invite)));
    }

    pub fn sign_out(&mut self) {
        Login::forget();
        self.login = None;
        self.status = Some(Ok("Signed out".into()));
    }

    pub fn refresh(&mut self) {
        let hub = self.hub.trim().to_string();
        if hub.is_empty() || self.busy() {
            return;
        }
        self.games_from = Some(hub.clone());
        self.start("Getting the games...", move || Reply::Games(online::games(&hub)));
    }

    pub fn play(&mut self, game: &GameInfo) {
        let code = self.code.trim();
        let which = if code.is_empty() { String::new() } else { format!("?code={}", crate::transport::percent_encode(code)) };
        let Some(entry) = &game.entry else { return self.join(&game.id, &game.title, &which) };
        let Some(login) = self.login.clone() else {
            return self.status = Some(Err(format!("{} costs {}: sign in to buy it", game.title, crate::shop::dollars(entry.price))));
        };
        //(it has to have been bought: a page to pay on, the first time)
        self.status = None;
        let (id, title, product) = (game.id.clone(), game.title.clone(), entry.product);
        self.start(format!("Getting {title} ready..."), move || {
            let ask = |method: &'static str, what: &str, body| online::ask_later(&login, method, &format!("games/{}/{what}", crate::transport::percent_encode(&id)), body).recv().unwrap_or(Err("The hub didn't answer".into()));
            let play = || online::ready(&login.hub, &id).map(|(dir, join, game)| (dir, join + &which, game));
            let shop = ask("GET", "shop", serde_json::Value::Null);
            let mine = online::game_id(&login.name, &title) == id || shop.is_ok_and(|list| list.as_array().into_iter().flatten().any(|p| p["id"] == product && p["owned"] == true));
            Reply::Ready(if mine { play() } else {
                let page = ask("POST", "buy", serde_json::json!({ "product": product }));
                page.and_then(|v| crate::store::open_page(v["url"].as_str().unwrap_or_default())).and(Err("Pay on the page in your browser, then press Play again".into()))
            })
        });
    }

    fn look_at_numbers(&mut self, game: &GameInfo) {
        let Some(login) = self.login.clone() else { return };
        let (id, title) = (game.id.clone(), game.title.clone());
        self.start("Getting its numbers...", move || {
            let path = format!("games/{}/stats", crate::transport::percent_encode(&id));
            Reply::Numbers(online::ask_later(&login, "GET", &path, serde_json::Value::Null).recv().unwrap_or(Err("The hub didn't answer".into())).map(|v| (title, v)))
        });
    }

    /// What's counted of a game, a line for each day and thing; fills `r`.
    fn show_numbers(&mut self, ui: &mut Ui, r: Rect) {
        let Some((title, list)) = &self.numbers else { return };
        ui.label(Rect::new(r.x, r.y, r.w - 100.0, ROW + 4.0), theme::TEXT, &format!("{title}: players, and what its scripts count"));
        let back = ui.button(id("numbers-back"), Rect::new(r.x + r.w - 90.0, r.y, 90.0, ROW + 4.0), "Back");
        let list = list.as_array().map(Vec::as_slice).unwrap_or_default();
        let area = Rect::new(r.x, r.y + ROW + 14.0, r.w, r.h - ROW - 14.0);
        let scroll = ui.begin_scroll(id("numbers"), area);
        let part = |i: f32, y: f32, w: f32| Rect::new(r.x + r.w * i, y, r.w * w - 8.0, ROW);
        for (i, line) in list.iter().enumerate() {
            let y = area.y - scroll + i as f32 * ROW;
            if y + ROW < area.y || y > area.y + area.h {
                continue;
            }
            let (count, sum) = (line["count"].as_f64().unwrap_or(0.0), line["sum"].as_f64().unwrap_or(0.0));
            ui.label(part(0.0, y, 0.2), theme::TEXT_DIM, line["day"].as_str().unwrap_or_default());
            ui.label(part(0.2, y, 0.5), theme::TEXT, line["what"].as_str().unwrap_or_default());
            let text = if count == 0.0 { format!("{sum:.0}") } else if sum == 0.0 { format!("{count:.0}") } else { format!("{count:.0} times, {sum:.0} in all") };
            ui.label(part(0.7, y, 0.3), theme::TEXT, &text);
        }
        if list.is_empty() {
            ui.label(part(0.0, area.y, 1.0), theme::TEXT_DIM, "Nothing yet: it's counted while people play on the hub.");
        }
        ui.end_scroll(id("numbers"), area, list.len() as f32 * ROW);
        if back {
            self.numbers = None;
        }
    }

    /// Plays a game; `which`: which server of it, as the end of the address to join at.
    fn join(&mut self, id: &str, title: &str, which: &str) {
        self.status = None;
        let (hub, id, which) = (self.hub.trim().to_string(), id.to_string(), which.to_string());
        self.start(format!("Getting {title} ready..."), move || Reply::Ready(online::ready(&hub, &id).map(|(dir, join, game)| (dir, join + &which, game))));
    }

    fn play_private(&mut self, game: &GameInfo) {
        let Some(login) = self.login.clone() else { return };
        self.status = None;
        let (id, title) = (game.id.clone(), game.title.clone());
        self.start("Getting your server ready...", move || {
            let path = format!("games/{}/private", crate::transport::percent_encode(&id));
            let answer = online::ask_later(&login, "POST", &path, serde_json::json!({})).recv().unwrap_or(Err("The hub didn't answer".into()));
            Reply::Private(answer.map(|v| (id, title, v["code"].as_str().unwrap_or_default().to_string())))
        });
    }

    /// The signed-in player's friends: who's playing (with Join), who asked, and asking someone.
    fn friends(&mut self, ui: &mut Ui, x: f32, mut y: f32, w: f32) -> f32 {
        let Some(login) = self.login.clone() else { return y };
        let f = &mut self.friends;
        match f.asking.as_ref().and_then(|a| a.try_recv().ok()) {
            Some(Ok(list)) if list["friends"].is_array() => (f.list, f.asking) = (list, None),
            //(asked or answered someone: the list changed)
            Some(Ok(_)) => (f.asking, f.asked) = (None, None),
            Some(Err(e)) => {
                f.asking = None;
                self.status = Some(Err(e));
            }
            None => {}
        }
        if f.asking.is_none() && f.asked.is_none_or(|at| at.elapsed().as_secs() > 20) {
            (f.asking, f.asked) = (Some(online::ask_later(&login, "GET", "friends", serde_json::Value::Null)), Some(Instant::now()));
        }
        ui.label(Rect::new(x, y, w, ROW), theme::TEXT, "Friends");
        y += ROW + 2.0;
        let mut ask = None;
        for name in f.list["asking"].as_array().into_iter().flatten().filter_map(|n| n.as_str()).take(4) {
            ui.label(Rect::new(x, y, w - 150.0, ROW), theme::TEXT, &format!("{name} asks"));
            if ui.button_colored(id(("friend-yes", name)), Rect::new(x + w - 146.0, y, 70.0, ROW), "Accept", Some(theme::ACCENT)) {
                ask = Some((name.to_string(), "add"));
            }
            if ui.button(id(("friend-no", name)), Rect::new(x + w - 70.0, y, 70.0, ROW), "No") {
                ask = Some((name.to_string(), "remove"));
            }
            y += ROW + 4.0;
        }
        let mut join = None;
        for friend in f.list["friends"].as_array().into_iter().flatten().take(6) {
            let text = |key: &str| friend[key].as_str().unwrap_or_default();
            let (name, game) = (text("name"), text("game"));
            let about = if game.is_empty() { name.to_string() } else { format!("{name}, in {game}") };
            ui.label(Rect::new(x, y, w - 76.0, ROW), if game.is_empty() { theme::TEXT_DIM } else { theme::TEXT }, &about);
            if !game.is_empty() && ui.button_colored(id(("friend-join", name)), Rect::new(x + w - 70.0, y, 70.0, ROW), "Join", Some(theme::ACCENT)) {
                join = Some((game.to_string(), text("server").to_string()));
            }
            y += ROW + 4.0;
        }
        ui.text_field(id("friend-name"), Rect::new(x, y, w - 76.0, ROW + 4.0), &mut f.name);
        if ui.button(id("friend-add"), Rect::new(x + w - 70.0, y, 70.0, ROW + 4.0), "Add") && !f.name.trim().is_empty() {
            ask = Some((std::mem::take(&mut f.name), "add"));
        }
        if let Some((name, action)) = ask {
            f.asking = Some(online::ask_later(&login, "POST", "friends", serde_json::json!({ "name": name, "action": action })));
        }
        if let Some((game, server)) = join {
            self.join(&game.clone(), &game, &format!("?server={server}"));
        }
        y + ROW + 14.0
    }

    pub fn publish(&mut self, project: PathBuf) {
        let Some(login) = self.login.clone() else { return };
        self.status = None;
        self.start("Publishing...", move || Reply::Published(online::publish(&login, &project)));
    }

    // ---- drawing ----

    /// The status line (or what's being done), at `y`; gives back the y after it.
    pub fn status_line(&self, ui: &mut Ui, x: f32, y: f32, w: f32) -> f32 {
        let (color, text) = match (&self.job, &self.status) {
            (Some((_, started, doing)), _) => (theme::TEXT_DIM, format!("{doing} {}s", started.elapsed().as_secs())),
            (None, Some(Ok(t))) => (theme::GREEN, t.clone()),
            (None, Some(Err(t))) => (theme::RED, t.clone()),
            (None, None) => return y,
        };
        ui.label(Rect::new(x, y, w, ROW), color, &text);
        ui.tooltip(Rect::new(x, y, w, ROW), &text);
        y + ROW + 6.0
    }

    /// Who's signed in and where, with Sign out; or the sign-in form. Gives back the y after it.
    pub fn account(&mut self, ui: &mut Ui, x: f32, mut y: f32, w: f32) -> f32 {
        if let Some(login) = &self.login {
            ui.label(Rect::new(x, y, w, ROW), theme::TEXT, &format!("Signed in as {}", login.name));
            y += ROW;
            ui.label(Rect::new(x, y, w, ROW), theme::TEXT_DIM, &login.hub);
            y += ROW + 8.0;
            if ui.button(id("online-sign-out"), Rect::new(x, y, 110.0, ROW + 4.0), "Sign out") && !self.busy() {
                self.sign_out();
            }
            return self.friends(ui, x, y + ROW + 14.0, w);
        }
        ui.label(Rect::new(x, y, w, ROW), theme::TEXT_DIM, "Hub address");
        y += ROW;
        ui.text_field(id("online-hub"), Rect::new(x, y, w, ROW + 4.0), &mut self.hub);
        ui.tooltip(Rect::new(x, y, w, ROW + 4.0), "Where your hub runs, such as my-hub.up.railway.app (or localhost:8080)");
        y += ROW + 12.0;
        ui.label(Rect::new(x, y, w, ROW), theme::TEXT_DIM, "Name");
        y += ROW;
        ui.text_field(id("online-name"), Rect::new(x, y, w, ROW + 4.0), &mut self.name);
        y += ROW + 12.0;
        ui.label(Rect::new(x, y, w, ROW), theme::TEXT_DIM, "Password");
        y += ROW;
        let typing_password = ui.is_editing(id("online-password"));
        ui.password_field(id("online-password"), Rect::new(x, y, w, ROW + 4.0), &mut self.password);
        y += ROW + 16.0;
        if self.needs_invite {
            ui.label(Rect::new(x, y, w, ROW), theme::TEXT_DIM, "Invite code (from whoever runs the hub)");
            y += ROW;
            ui.text_field(id("online-invite"), Rect::new(x, y, w, ROW + 4.0), &mut self.invite);
            y += ROW + 16.0;
        }
        let half = (w - 8.0) / 2.0;
        let enter = typing_password && ui.e.key_pressed(Key::RETURN);
        let busy = self.busy();
        if (ui.button_colored(id("online-sign-in"), Rect::new(x, y, half, ROW + 10.0), "Sign in", Some(theme::ACCENT)) || enter) && !busy {
            self.sign_in(false);
        }
        let make = Rect::new(x + half + 8.0, y, half, ROW + 10.0);
        if ui.button(id("online-sign-up"), make, "Create account") && !busy {
            self.sign_in(true);
        }
        ui.tooltip(make, "A new account on this hub: a name of 3 or more letters, and a password of 8 or more");
        y + ROW + 22.0
    }

    /// The hub's games, each with Play (and Take down, for your own); fills `r`.
    pub fn games(&mut self, ui: &mut Ui, r: Rect) {
        if self.numbers.is_some() {
            return self.show_numbers(ui, r);
        }
        let hub = self.hub.trim().to_string();
        if !hub.is_empty() && self.games_from.as_deref() != Some(hub.as_str()) && !self.busy() && !ui.s.typing() {
            self.refresh();
        }
        let refresh = Rect::new(r.x + r.w - 90.0, r.y, 90.0, ROW + 4.0);
        ui.label(Rect::new(r.x, r.y, r.w - 100.0, ROW + 4.0), theme::TEXT, "Games on this hub");
        if ui.button(id("online-refresh"), refresh, "Refresh") {
            self.refresh();
        }
        let code = Rect::new(refresh.x - 208.0, r.y, 200.0, ROW + 4.0);
        ui.text_field(id("online-code"), code, &mut self.code);
        ui.tooltip(code, "A private server's code: Play then joins that one. Empty: any server with room");
        ui.label(Rect::new(code.x - 92.0, r.y, 88.0, ROW + 4.0), theme::TEXT_DIM, "Server code");
        let mut y = r.y + ROW + 14.0;
        if hub.is_empty() {
            ui.label(Rect::new(r.x, y, r.w, ROW), theme::TEXT_DIM, "Type your hub's address to see its games.");
            return;
        }
        if self.games.is_empty() {
            let text = if self.busy() { "..." } else { "No games here yet. Publish one from the editor (Test > Publish)." };
            ui.label(Rect::new(r.x, y, r.w, ROW), theme::TEXT_DIM, text);
            return;
        }
        let list = Rect::new(r.x - 6.0, y, r.w + 12.0, r.y + r.h - y);
        let scroll = ui.begin_scroll(id("online-games"), list);
        y -= scroll;
        let me = self.login.as_ref().map(|l| l.name.to_lowercase());
        let mut play = None;
        let mut take_down = None;
        let mut private = None;
        let mut numbers = None;
        for game in &self.games {
            let row = Rect::new(r.x - 6.0, y, r.w + 12.0, 48.0);
            y += 54.0;
            if row.y + row.h < list.y || row.y > list.y + list.h {
                continue;
            }
            ui.rect(row, if ui.hover(row) { theme::BUTTON_HOVER } else { theme::BUTTON });
            let mine = me.as_deref() == Some(game.owner.to_lowercase().as_str());
            let buttons = if mine { 320.0 } else { 160.0 };
            ui.label(Rect::new(row.x + 10.0, row.y + 4.0, row.w - buttons - 20.0, 20.0), theme::TEXT, &game.title);
            let playing = match game.playing { 0 => String::new(), 1 => ", 1 playing".into(), n => format!(", {n} playing") };
            let size = if game.size < 1_000_000 { format!("{} KB", game.size.div_ceil(1000)) } else { format!("{:.1} MB", game.size as f64 / 1e6) };
            let about = format!("by {}, version {}, {size}{playing}", game.owner, game.version);
            ui.label(Rect::new(row.x + 10.0, row.y + 24.0, row.w - buttons - 20.0, 20.0), theme::TEXT_DIM, &about);
            let b = Rect::new(row.x + row.w - 80.0, row.y + 11.0, 70.0, ROW + 4.0);
            if ui.button_colored(id(("online-play", &game.id)), b, &game.entry.as_ref().filter(|_| !mine).map_or("Play".into(), |e| crate::shop::dollars(e.price)), Some(theme::ACCENT)) && !self.busy() {
                play = Some(game.clone());
            }
            let own = Rect::new(b.x - 78.0, b.y, 72.0, b.h);
            if self.login.is_some() && ui.button(id(("online-private", &game.id)), own, "Private") && !self.busy() {
                private = Some(game.clone());
            }
            ui.tooltip(own, "Plays on a server of your own: its code (shown above) lets others in");
            ui.tooltip(b, "Opens your copy of it (the project, if it's on this computer) in its own window, joined to everyone playing it");
            if mine {
                let look = Rect::new(row.x + row.w - 320.0, row.y + 11.0, 64.0, ROW + 4.0);
                if ui.button(id(("online-numbers", &game.id)), look, "Stats") && !self.busy() {
                    numbers = Some(game.clone());
                }
                let asked = self.take_down.as_deref() == Some(game.id.as_str());
                let b = Rect::new(row.x + row.w - 250.0, row.y + 11.0, 84.0, ROW + 4.0);
                let label = if asked { "Sure?" } else { "Take down" };
                if ui.button_colored(id(("online-down", &game.id)), b, label, Some(if asked { theme::RED } else { theme::BG })) && !self.busy() {
                    take_down = Some((game.clone(), asked));
                }
                ui.tooltip(b, "Removes your game from the hub (click twice)");
            }
        }
        ui.end_scroll(id("online-games"), list, y + scroll - list.y);
        if let Some(game) = play {
            self.play(&game);
        }
        if let Some(game) = numbers {
            self.look_at_numbers(&game);
        }
        if let Some(game) = private {
            self.play_private(&game);
        }
        if let Some((game, sure)) = take_down {
            if !sure {
                self.take_down = Some(game.id);
            } else if let Some(login) = self.login.clone() {
                self.take_down = None;
                let (id, title) = (game.id, game.title);
                self.start(format!("Taking {title} down..."), move || Reply::TookDown(online::take_down(&login, &id).map(|()| title)));
            }
        }
    }
}

/// The editor's Online window: sign in, publish this project, and the hub's games.
pub fn window(ed: &mut Editor, ui: &mut Ui) {
    let (body, closed) = dialog(ui, "Online", 820.0, 560.0);
    if closed {
        ed.window = None;
    }

    // left: the account, and publishing
    let left = 300.0f32.min(body.w * 0.45);
    let x = body.x + 16.0;
    let cw = left - 24.0;
    let mut y = body.y + 14.0;
    let signed_in = ed.online.login.is_some();
    y = ed.online.account(ui, x, y, cw);
    if signed_in {
        ui.rect(Rect::new(x, y - 6.0, cw, 1.0), theme::BORDER);
        y += 8.0;
        let name = ed.settings.name.clone();
        ui.label(Rect::new(x, y, cw, ROW), theme::TEXT, &format!("Publish \"{name}\""));
        y += ROW + 2.0;
        for line in ["Uploads only its scripts and scenes: players play an exported build.", "Publish, then export: builds from before can't join."] {
            ui.label(Rect::new(x, y, cw, ROW), theme::TEXT_DIM, line);
            y += ROW;
        }
        y += 10.0;
        let busy = ed.online.busy();
        if ui.button_colored(id("online-publish"), Rect::new(x, y, cw, ROW + 12.0), "Publish", Some(if busy { theme::BUTTON } else { theme::ACCENT })) && !busy {
            //the hub gets what's on disk
            ed.save_now();
            ed.online.publish(ed.project.clone());
        }
    }
    ed.online.status_line(ui, x, body.y + body.h - ROW - 8.0, body.w - 32.0);

    // right: the games
    let line = body.x + left;
    ui.rect(Rect::new(line, body.y + 10.0, 1.0, body.h - 20.0), theme::BORDER);
    ed.online.games(ui, Rect::new(line + 16.0, body.y + 14.0, body.w - left - 32.0, body.h - 28.0 - ROW - 6.0));
}
