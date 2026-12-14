//! The menu every game has (Escape, or its button in the corner), like Roblox's: who's playing, the player's own settings
//! (graphics, sound, camera...), the controls, and resetting or leaving.

use std::path::PathBuf;
use std::sync::mpsc::Receiver;

use glam::{Mat3, Vec2, Vec4};
use mobius_game_engine::{Engine, Key, MouseButton, Rect};

use crate::online::{self, Login};
use crate::person::{Look, COLORS};
use crate::project;
use crate::scripting::{Choices, World};
use crate::store::Store;
use crate::ui::{id, theme, Ui, ROW};

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    People,
    Avatar,
    Settings,
    Bought,
    Help,
}

const TABS: [(Tab, &str); 5] = [(Tab::People, "People"), (Tab::Avatar, "Avatar"), (Tab::Settings, "Settings"), (Tab::Bought, "Purchases"), (Tab::Help, "Help")];

#[derive(Clone, PartialEq)]
enum Asking {
    Reset,
    Leave,
    /// Telling the hub's admins about a player (empty: the game).
    Report(String),
}

pub struct Menu {
    pub open: bool,
    pub choices: Choices,
    /// Where the choices are kept.
    file: PathBuf,
    tab: Tab,
    /// Its shortcuts work this frame (nothing's being typed).
    keys: bool,
    asking: Option<Asking>,
    /// Why someone is being reported.
    why: String,
    /// Players asked to be friends since it was made.
    asked: Vec<String>,
    store: Store,
    auto: Auto,
    /// What the player looks like, if they've chosen.
    pub look: Option<Look>,
    /// What they've bought: the hub being asked, and what it said.
    history: Option<(Receiver<Said>, Option<Said>)>,
}

type Said = Result<serde_json::Value, String>;

/// Picks the graphics quality while the player leaves it to the game: down a step when frames
/// have come too slowly for a few seconds, and back up after a good while at full speed.
struct Auto {
    level: u32,
    slow: f32,
    smooth: f32,
    /// How long it must run smoothly before going up (longer each time that proves too much).
    patience: f32,
}

const BEST: u32 = 10;

impl Auto {
    fn update(&mut self, fps: f32, wanted: f32, dt: f32) {
        if fps <= 0.0 {
            return;
        }
        let keeping_up = fps >= wanted * 0.92;
        self.slow = if keeping_up { 0.0 } else { self.slow + dt };
        self.smooth = if keeping_up { self.smooth + dt } else { 0.0 };
        if self.slow > 3.0 && self.level > 2 {
            (self.level, self.slow) = (self.level - 1, 0.0);
        } else if self.smooth > self.patience && self.level < BEST {
            (self.level, self.smooth, self.patience) = (self.level + 1, 0.0, self.patience * 2.0);
        }
    }
}

/// Turns down what the scene asks for, for a quality from 1 to 10 (10: all of it).
fn lower(engine: &mut Engine, level: u32) {
    let level = level.clamp(1, BEST);
    let r = &mut engine.render;
    r.resolution_scale *= [0.5, 0.55, 0.62, 0.7, 0.78, 0.85, 0.92, 1.0, 1.0, 1.0][level as usize - 1];
    r.shadows &= level >= 2;
    r.shadow_map_size = r.shadow_map_size.min(match level { ..=4 => 1024, 5..=8 => 2048, _ => 8192 });
    r.shadow_cascades = r.shadow_cascades.min(match level { ..=3 => 2, 4..=6 => 3, _ => 4 });
    r.shadow_distance *= (0.3 + 0.1 * level as f32).min(1.0);
    r.bloom &= level >= 3;
    r.ssao &= level >= 6;
    r.sun_rays *= (level >= 5) as u32 as f32;
    r.depth_of_field &= level >= 7;
}

/// Where the button that opens the menu is: in the strip at the top that games' GUIs keep clear of
/// (GUI.TOP in rbx_prelude.luau).
fn button(view: Rect) -> Rect {
    Rect::new(view.x + 12.0, view.y + 9.0, 40.0, 40.0)
}

impl Menu {
    /// `game`: its name, which the player's choices are kept by.
    pub fn new(game: &str) -> Self {
        let name: String = game.chars().map(|c| if c.is_alphanumeric() || c == '-' { c } else { '_' }).collect();
        let file = project::mobius_folder().join("games").join(format!("{name}.json"));
        let choices = std::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let auto = Auto { level: BEST, slow: 0.0, smooth: 0.0, patience: 30.0 };
        Menu { open: false, choices, file, tab: Tab::Settings, keys: false, asking: None, why: String::new(), asked: Vec::new(), store: Store::default(), auto, look: Look::saved(), history: None }
    }

    /// Opens or closes it.
    pub fn toggle(&mut self) {
        (self.open, self.asking) = (!self.open, None);
    }

    /// The game gets no keyboard or mouse: this, or what it's selling, is in front, or its button
    /// is being clicked.
    pub fn busy(&self, engine: &Engine, view: Rect) -> bool {
        self.open || self.store.open() || engine.mouse_pressed(MouseButton::Left) && button(view).contains(engine.mouse_position())
    }

    /// Escape: closes what's in front (first the menu's question, if it's asking one), or opens the menu.
    pub fn escape(&mut self, world: &mut World) {
        if self.store.open() {
            self.store.close(world);
        } else if self.asking.is_some() {
            self.asking = None;
        } else {
            self.toggle();
        }
    }

    /// Applies the graphics quality, after the scene's own settings have been.
    pub fn graphics(&mut self, engine: &mut Engine, fps: f32, dt: f32) {
        if self.choices.quality == 0 {
            if engine.focused() {
                self.auto.update(fps, engine.refresh_rate().min(120.0), dt);
            }
            lower(engine, self.auto.level);
        } else {
            engine.render.dynamic_resolution = false;
            lower(engine, self.choices.quality);
        }
    }

    /// Draws it over the game, in `view`. `own_window`: the game has the window to itself.
    /// True: the player is leaving.
    pub fn show(&mut self, ui: &mut Ui, view: Rect, world: &mut World, fps: f32, own_window: bool) -> bool {
        if self.choices.show_fps {
            let text = format!("{fps:.0} fps");
            let w = ui.text_width(&text) + 16.0;
            let r = Rect::new(view.x + view.w - w - 10.0, view.y + 10.0, w, ROW);
            ui.rect(r, theme::SHADE);
            ui.label_centered(r, theme::TEXT, &text);
        }
        if let Some(why) = world.ended.clone() {
            return ended(ui, view, &why);
        }
        let shown = ui.ease(id("menu-shown"), self.open as u8 as f32);
        if !matches!(self.asking, Some(Asking::Report(_))) && ui.is_editing(id("menu-why")) {
            ui.s.stop_typing();
        }
        self.keys = self.open && !ui.s.typing() && !ui.modifier();
        if !self.open {
            if !self.store.open() && self.corner(ui, button(view)) {
                self.toggle();
            }
            self.store.show(ui, view, world);
            if shown > 0.0 {
                ui.untouched(|ui| self.fading(ui, view, world, own_window, shown));
            }
            return false;
        }
        self.fading(ui, view, world, own_window, shown)
    }

    /// The menu on its way in or out, or all there. True: leaving.
    fn fading(&mut self, ui: &mut Ui, view: Rect, world: &mut World, own_window: bool, shown: f32) -> bool {
        ui.rect(view, Vec4::new(0.0, 0.0, 0.0, 0.55 * shown));
        let middle = view.center();
        let grow = Mat3::from_scale(Vec2::splat(0.9 + 0.1 * shown));
        let rise = Mat3::from_translation(middle + Vec2::Y * 24.0 * (1.0 - shown));
        ui.e.ui_transform((shown < 1.0).then(|| rise * grow * Mat3::from_translation(-middle)));
        ui.e.ui_opacity(shown);
        let leaving = self.panel(ui, view, world, own_window, shown);
        ui.e.ui_opacity(1.0);
        ui.e.ui_transform(None);
        leaving
    }

    /// The menu itself, this much of it `shown`. True: leaving.
    fn panel(&mut self, ui: &mut Ui, view: Rect, world: &mut World, own_window: bool, shown: f32) -> bool {
        let size = Vec2::new(680.0, 500.0).min(view.max() - view.min() - 20.0);
        let r = Rect::new(view.x + (view.w - size.x) / 2.0, view.y + (view.h - size.y) / 2.0, size.x, size.y);
        ui.round(r, Vec4::new(0.1, 0.105, 0.12, 0.97));
        ui.round_outline(r, theme::BORDER);

        //the tabs, underlined like Roblox's
        let (tabs, rest) = r.cut_top(44.0);
        let w = tabs.w / 5.0;
        let was = TABS.iter().position(|(tab, _)| *tab == self.tab).unwrap_or(0);
        let mut now = was;
        for (i, (_, name)) in TABS.into_iter().enumerate() {
            let at = Rect::new(tabs.x + w * i as f32, tabs.y, w, tabs.h);
            let lit = (i == was || ui.hover(at)) as u8 as f32;
            let lit = ui.ease(id(("menu-tab", i)), lit);
            ui.label_centered(at, theme::TEXT_DIM.lerp(theme::TEXT, lit), name);
            let before = (at.w - ui.text_width(name)) / 2.0;
            badge(ui, Vec2::new(at.x + before - 24.0, at.y + at.h / 2.0), &(i + 1).to_string());
            if ui.pressed(at) || self.keys && ui.e.key_pressed(Key(Key::NUM_1.0 + i as i32)) {
                now = i;
            }
        }
        ui.rect(Rect::new(tabs.x, tabs.y + tabs.h - 2.0, tabs.w, 2.0), theme::HEADER);
        let under = ui.ease(id("menu-under"), was as f32);
        ui.rect(Rect::new(tabs.x + w * under, tabs.y + tabs.h - 2.0, w, 2.0), theme::ACCENT);
        if now != was {
            self.history = None;
            (self.tab, self.asking) = (TABS[now].0, None);
            ui.ease_from(id("menu-page"), if now > was { 1.0 } else { -1.0 });
        }
        //(a page comes in from its tab's side)
        let away = ui.ease(id("menu-page"), 0.0);
        ui.e.ui_opacity(shown * (1.0 - away.abs()));
        let page = Rect::new(rest.x + 24.0 + 50.0 * away, rest.y + 14.0, rest.w - 48.0, rest.h - 86.0);
        match self.tab {
            Tab::People => self.people(ui, page, world),
            Tab::Avatar => self.avatar(ui, page, world),
            Tab::Settings => self.settings(ui, page, own_window),
            Tab::Bought => self.bought(ui, page, world),
            Tab::Help => Self::help(ui, page),
        }
        //(and a question over the buttons that ask it)
        let asking = self.asking.is_some() as u8 as f32;
        let there = 1.0 - (ui.ease(id("menu-asking"), asking) - asking).abs();
        ui.e.ui_opacity(shown * there);
        self.buttons(ui, Rect::new(r.x + 24.0, r.y + r.h - 58.0 + 10.0 * (1.0 - there), r.w - 48.0, 38.0), world)
    }

    /// Whether a letter's shortcut was pressed.
    fn key(&self, ui: &Ui, letter: char) -> bool {
        self.keys && ui.e.key_pressed(letter_key(letter))
    }

    /// The button that opens it. True: clicked.
    fn corner(&self, ui: &mut Ui, r: Rect) -> bool {
        let lit = ui.hover(r) as u8 as f32;
        let lit = ui.ease(id("menu-corner"), lit);
        ui.round(r, Vec4::new(0.07, 0.075, 0.085, 0.75).lerp(Vec4::new(0.25, 0.26, 0.29, 0.95), lit));
        for i in 0..3 {
            ui.rect(Rect::new(r.x + 11.0, r.y + 12.0 - lit + (7.0 + lit) * i as f32, r.w - 22.0, 2.0), theme::TEXT);
        }
        ui.tooltip(r, "Menu (Esc)");
        ui.pressed(r)
    }

    /// Reset, Leave and Resume, or the question one of them asks. True: leaving.
    fn buttons(&mut self, ui: &mut Ui, r: Rect, world: &mut World) -> bool {
        let part = |i: f32| Rect::new(r.x + (r.w + 12.0) / 3.0 * i, r.y, (r.w - 24.0) / 3.0, r.h);
        let Some(asking) = self.asking.clone() else {
            if world.me().is_some() && (ui.button(id("menu-reset"), part(0.0), "Reset Character (R)") || self.key(ui, 'R')) {
                self.asking = Some(Asking::Reset);
            }
            if ui.button(id("menu-leave"), part(1.0), "Leave (L)") || self.key(ui, 'L') {
                self.asking = Some(Asking::Leave);
            }
            if ui.button_colored(id("menu-resume"), part(2.0), "Resume (Esc)", Some(theme::ACCENT)) {
                self.toggle();
            }
            return false;
        };
        let yes = match &asking {
            Asking::Reset => "Reset (Enter)",
            Asking::Leave => "Leave (Enter)",
            Asking::Report(_) => "Report (Enter)",
        };
        match &asking {
            Asking::Reset => ui.label(part(0.0), theme::TEXT, "Go back to the start?"),
            Asking::Leave => ui.label(part(0.0), theme::TEXT, "Leave the game?"),
            Asking::Report(who) => {
                let above = Rect::new(r.x, r.y - 24.0, r.w, ROW);
                let what = if who.is_empty() { "this game" } else { who };
                ui.label(above, theme::TEXT, &format!("What's wrong with {what}?"));
                ui.text_field(id("menu-why"), part(0.0), &mut self.why);
            }
        }
        if ui.button(id("menu-no"), part(1.0), "Cancel (Esc)") {
            self.asking = None;
        }
        let enter = self.keys && (ui.e.key_pressed(Key::RETURN) || ui.e.key_pressed(Key::KP_ENTER));
        if !ui.button_colored(id("menu-yes"), part(2.0), yes, Some(theme::RED * 0.8)) && !enter {
            return false;
        }
        self.toggle();
        if let Asking::Report(player) = &asking && let Some((login, game)) = reports(world) {
            let body = serde_json::json!({ "game": game, "player": player, "why": std::mem::take(&mut self.why) });
            online::ask_later(&login, "POST", "reports", body);
        }
        if asking == Asking::Reset && let Some(me) = world.me_mut() {
            me.health = 0.0;
        }
        asking == Asking::Leave
    }

    fn people(&mut self, ui: &mut Ui, page: Rect, world: &mut World) {
        let can_report = reports(world).is_some();
        if can_report && ui.button(id("report-game"), Rect::new(page.x + page.w - 150.0, page.y + page.h - 30.0, 150.0, 28.0), "Report this game") {
            self.asking = Some(Asking::Report(String::new()));
        }
        for (i, player) in world.players.iter().filter(|p| !p.leaving).enumerate() {
            let row = Rect::new(page.x, page.y + 38.0 * i as f32, page.w, 32.0);
            if row.y + row.h > page.y + page.h {
                break;
            }
            ui.round(row, theme::PANEL);
            let name = if player.mine { format!("{} (you)", player.name) } else { player.name.clone() };
            ui.label(Rect::new(row.x + 12.0, row.y, row.w - 200.0, row.h), theme::TEXT, &name);
            let button = Rect::new(row.x + row.w - 88.0, row.y + 4.0, 80.0, row.h - 8.0);
            if can_report && !player.mine && ui.button(id(("report", &player.name)), button, "Report") {
                self.asking = Some(Asking::Report(player.name.clone()));
            }
            let has = world.here.friends.as_array().is_some_and(|l| l.iter().any(|f| f["name"] == player.name.as_str()));
            let friend = Rect::new(button.x - 172.0, button.y, button.w, button.h);
            if can_report && !player.mine && !has && !self.asked.contains(&player.name) && ui.button(id(("friend", &player.name)), friend, "Add friend") {
                if let Some((login, _)) = reports(world) {
                    online::ask_later(&login, "POST", "friends", serde_json::json!({ "name": player.name }));
                }
                self.asked.push(player.name.clone());
            }
            let muted = world.muted.contains(&player.name);
            let button = Rect::new(button.x - 86.0, button.y, button.w, button.h);
            if !player.mine && ui.button(id(("mute", &player.name)), button, if muted { "Unmute" } else { "Mute" }) {
                if muted { world.muted.remove(&player.name) } else { world.muted.insert(player.name.clone()) };
            }
        }
        if world.players.is_empty() {
            ui.label(Rect::new(page.x, page.y, page.w, ROW), theme::TEXT_DIM, "Nobody else is here.");
        }
    }

    /// What the player has bought, in every game of this hub.
    fn bought(&mut self, ui: &mut Ui, page: Rect, world: &World) {
        let says = |ui: &mut Ui, text: &str| ui.label(Rect::new(page.x, page.y, page.w, ROW), theme::TEXT_DIM, text);
        let Some((login, _)) = reports(world) else { return says(ui, "What you buy while signed in online is listed here.") };
        let (asking, list) = self.history.get_or_insert_with(|| (online::ask_later(&login, "GET", "purchases", serde_json::Value::Null), None));
        if let Ok(answer) = asking.try_recv() {
            *list = Some(answer);
        }
        let list = match list {
            None => return says(ui, "..."),
            Some(Err(e)) => return says(ui, e),
            Some(Ok(v)) => v.as_array().map(Vec::as_slice).unwrap_or_default(),
        };
        if list.is_empty() {
            return says(ui, "Nothing yet.");
        }
        let scroll = ui.begin_scroll(id("bought"), page);
        for (i, p) in list.iter().enumerate() {
            let row = Rect::new(page.x, page.y - scroll + 50.0 * i as f32, page.w - 10.0, 44.0);
            if row.y + row.h < page.y || row.y > page.y + page.h {
                continue;
            }
            ui.round(row, theme::PANEL);
            let text = |key: &str| p[key].as_str().unwrap_or_default();
            let (time, until) = (p["time"].as_u64().unwrap_or(0), p["until"].as_u64().unwrap_or(0));
            let present = if text("from").is_empty() { String::new() } else { format!(", a present from {} to {}", text("from"), text("to")) };
            let until = if until == 0 { String::new() } else { format!(", until {}", online::day(until)) };
            ui.label(Rect::new(row.x + 12.0, row.y + 2.0, row.w - 120.0, 20.0), theme::TEXT, &format!("{} in {}", text("name"), text("game")));
            ui.label(Rect::new(row.x + 12.0, row.y + 21.0, row.w - 120.0, 20.0), theme::TEXT_DIM, &format!("{}, {}{until}{present}", online::day(time), text("state")));
            ui.label(Rect::new(row.x + row.w - 100.0, row.y, 90.0, row.h), theme::GREEN, &crate::shop::dollars(p["price"].as_u64().unwrap_or(0)));
        }
        ui.end_scroll(id("bought"), page, 50.0 * list.len() as f32);
    }

    /// What the player looks like, in every game: the colours to choose from.
    fn avatar(&mut self, ui: &mut Ui, page: Rect, world: &World) {
        let name = world.me().map(|me| me.name.clone()).unwrap_or_default();
        let now = self.look.unwrap_or_else(|| Look::of(&name));
        ui.label(Rect::new(page.x, page.y, page.w, ROW), theme::TEXT, "Your colour (the left and right arrows change it too)");
        let w = (page.w + 10.0) / 5.0;
        let mut next = now;
        if self.keys {
            let step = ui.key_repeat(Key::RIGHT) as u8 + ui.key_repeat(Key::LEFT) as u8 * 9;
            next.0 = (now.0 + step) % 10;
        }
        for (i, (name, _)) in COLORS.into_iter().enumerate() {
            let look = Look(i as u8);
            let r = Rect::new(page.x + w * (i % 5) as f32, page.y + 34.0 + 94.0 * (i / 5) as f32, w - 10.0, 84.0);
            let lit = (look == now || ui.hover(r)) as u8 as f32;
            let lit = ui.ease(id(("menu-colour", i)), lit);
            ui.round(r, theme::PANEL.lerp(theme::HEADER, lit));
            ui.round(Rect::new(r.x + 10.0, r.y + 10.0, r.w - 20.0, 40.0).shrink(-3.0 * lit), look.color().extend(1.0));
            ui.label_centered(Rect::new(r.x, r.y + 56.0, r.w, 22.0), theme::TEXT, name);
            if ui.pressed(r) {
                next = look;
            }
        }
        let (across, down) = (ui.ease(id("menu-look-x"), (now.0 % 5) as f32), ui.ease(id("menu-look-y"), (now.0 / 5) as f32));
        ui.round_outline(Rect::new(page.x + w * across, page.y + 34.0 + 94.0 * down, w - 10.0, 84.0), theme::ACCENT);
        if next != now {
            next.save();
            self.look = Some(next);
        }
        ui.label(Rect::new(page.x, page.y + 226.0, page.w, ROW), theme::TEXT_DIM, "This is how you look in every game, unless a game dresses you itself.");
    }

    fn settings(&mut self, ui: &mut Ui, page: Rect, own_window: bool) {
        let before = self.choices.clone();
        let keys = self.keys && self.asking.is_none();
        let c = &mut self.choices;
        let mut y = page.y;
        //where a row's value goes, and what its key does to it: up (1), or down with Shift (-1)
        let mut row = |ui: &mut Ui, name: &str, letter: char| {
            let r = Rect::new(page.x, y, page.w, 32.0);
            y += 38.0;
            let step = if !(keys && ui.key_repeat(letter_key(letter))) { 0 } else if ui.shift() { -1 } else { 1 };
            let flash = id(("menu-row", letter));
            if step != 0 {
                ui.ease_from(flash, 1.0);
            }
            let flash = ui.ease(flash, 0.0);
            ui.round(r, theme::PANEL.lerp(theme::ACCENT_DIM, flash));
            badge(ui, Vec2::new(r.x + 10.0, r.y + r.h / 2.0), &letter.to_string());
            ui.label(Rect::new(r.x + 36.0, r.y, r.w * 0.45 - 40.0, r.h), theme::TEXT, name);
            (Rect::new(r.x + r.w * 0.45, r.y + 5.0, r.w * 0.55 - 12.0, r.h - 10.0), step)
        };
        let switch = |ui: &mut Ui, (at, step): (Rect, i32), key: &str, value: &mut bool, names: [&str; 2]| {
            *value ^= step != 0;
            let half = at.w / 2.0;
            let on = ui.ease(id(key), *value as u8 as f32);
            ui.round(at, theme::FIELD);
            ui.round(Rect::new(at.x + half * on, at.y, half, at.h), theme::ACCENT);
            for (i, name) in names.into_iter().enumerate() {
                let r = Rect::new(at.x + half * i as f32, at.y, half, at.h);
                let chosen = *value == (i == 1);
                ui.label_centered(r, if chosen || ui.hover(r) { theme::TEXT } else { theme::TEXT_DIM }, name);
                if ui.pressed(r) {
                    *value = i == 1;
                }
            }
        };

        let mut manual = c.quality > 0;
        let at = row(ui, "Graphics Mode", 'G');
        switch(ui, at, "graphics-mode", &mut manual, ["Automatic", "Manual"]);
        if manual != (c.quality > 0) {
            c.quality = if manual { self.auto.level } else { 0 };
        }
        let at = row(ui, "Graphics Quality", 'Q');
        let mut level = if manual { c.quality } else { self.auto.level };
        if blocks(ui, at, "graphics-quality", &mut level, 1) || at.1 != 0 {
            c.quality = level;
        }
        let at = row(ui, "Volume", 'V');
        let mut volume = (c.volume * 10.0).round() as u32;
        if blocks(ui, at, "volume", &mut volume, 0) {
            c.volume = volume as f32 / 10.0;
        }
        let at = row(ui, "Camera Sensitivity", 'C');
        let mut turning = (c.sensitivity * 5.0).round() as u32;
        if blocks(ui, at, "sensitivity", &mut turning, 1) {
            c.sensitivity = turning as f32 / 5.0;
        }
        for (name, letter, key, value) in [("Camera Inverted", 'I', "invert", &mut c.invert), ("Shift Lock Switch", 'K', "shift-lock", &mut c.shift_lock), ("Show FPS", 'P', "fps", &mut c.show_fps)] {
            let at = row(ui, name, letter);
            switch(ui, at, key, value, ["Off", "On"]);
        }
        if own_window {
            let at = row(ui, "Fullscreen", 'F');
            switch(ui, at, "fullscreen", &mut c.fullscreen, ["Off", "On"]);
        }
        ui.label(Rect::new(page.x, page.y + page.h - ROW, page.w, ROW), theme::TEXT_DIM, "Press a row's key to change it. Hold Shift to turn it down.");
        if *c != before {
            if c.fullscreen != before.fullscreen {
                ui.e.set_fullscreen(c.fullscreen);
            }
            let _ = project::write_file(&self.file, &serde_json::to_string_pretty(c).unwrap_or_default());
        }
    }

    fn help(ui: &mut Ui, page: Rect) {
        let controls = [
            ("Move", "W A S D or the arrow keys"), ("Jump", "Space"), ("Look around", "Hold the right mouse button"),
            ("Zoom", "Mouse wheel, pinch, or I and O (all the way in: first person)"), ("Lock the mouse", "Shift, with Shift Lock on in Settings"),
            ("Tools", "1 to 9"), ("Chat", "/ to type, /help for commands"), ("Player list, emotes", "Tab, and . (full stop)"), ("This menu", "Esc, then 1 to 5 and the letters shown (with Shift: down)"),
        ];
        for (i, (what, how)) in controls.into_iter().enumerate() {
            let r = Rect::new(page.x, page.y + 38.0 * i as f32, page.w, 32.0);
            ui.round(r, theme::PANEL);
            ui.label(Rect::new(r.x + 12.0, r.y, r.w * 0.3, r.h), theme::TEXT, what);
            ui.label(Rect::new(r.x + r.w * 0.3, r.y, r.w * 0.7 - 12.0, r.h), theme::TEXT_DIM, how);
        }
    }
}

/// Says why the game ended for this player. True: they've seen it, and leave.
fn ended(ui: &mut Ui, view: Rect, why: &str) -> bool {
    ui.rect(view, Vec4::new(0.0, 0.0, 0.0, 0.6));
    let size = Vec2::new(460.0, 190.0).min(view.max() - view.min() - 20.0);
    let r = Rect::new(view.x + (view.w - size.x) / 2.0, view.y + (view.h - size.y) / 2.0, size.x, size.y);
    ui.round(r, Vec4::new(0.1, 0.105, 0.12, 0.97));
    ui.round_outline(r, theme::BORDER);
    ui.label_centered(Rect::new(r.x, r.y + 14.0, r.w, ROW), theme::TEXT, "Disconnected");
    let mut lines = vec![String::new()];
    for word in why.split_whitespace() {
        let longer = format!("{} {word}", lines[lines.len() - 1]);
        if ui.text_width(&longer) > r.w - 40.0 {
            lines.push(word.into());
        } else {
            *lines.last_mut().unwrap() = longer;
        }
    }
    for (i, line) in lines.iter().take(3).enumerate() {
        ui.label_centered(Rect::new(r.x + 20.0, r.y + 52.0 + 22.0 * i as f32, r.w - 40.0, ROW), theme::TEXT_DIM, line.trim());
    }
    ui.button_colored(id("ended-leave"), Rect::new(r.x + r.w / 2.0 - 70.0, r.y + r.h - 50.0, 140.0, 36.0), "Leave", Some(theme::ACCENT))
}

/// Who can report things here, and the game's id: someone signed in, playing on their hub.
fn reports(world: &World) -> Option<(Login, String)> {
    let (hub, game) = world.shop.hub.clone()?;
    Login::saved().filter(|l| l.hub == hub).map(|l| (l, game))
}

fn letter_key(letter: char) -> Key {
    Key(Key::A.0 + letter as i32 - 'A' as i32)
}

/// A little key with what's on it, its left side's middle at `at`.
fn badge(ui: &mut Ui, at: Vec2, what: &str) {
    let r = Rect::new(at.x, at.y - 9.0, 18.0, 18.0);
    ui.round(r, theme::FIELD);
    ui.round_outline(r, theme::HEADER);
    ui.label_centered(r, theme::TEXT_DIM, what);
}

/// Ten blocks with - and + beside them, as many lit as the value. True: changed.
fn blocks(ui: &mut Ui, (r, step): (Rect, i32), key: &str, value: &mut u32, least: u32) -> bool {
    let before = *value;
    *value = value.saturating_add_signed(step).clamp(least, 10);
    if ui.button(id((key, "less")), Rect::new(r.x, r.y, 26.0, r.h), "-") {
        *value = value.saturating_sub(1).max(least);
    }
    if ui.button(id((key, "more")), Rect::new(r.x + r.w - 26.0, r.y, 26.0, r.h), "+") {
        *value = (*value + 1).min(10);
    }
    let w = (r.w - 60.0) / 10.0;
    let lit = ui.ease(id(key), *value as f32);
    for i in 0..10 {
        let at = Rect::new(r.x + 31.0 + w * i as f32, r.y, w - 3.0, r.h);
        ui.rect(at, theme::FIELD.lerp(theme::ACCENT, (lit - i as f32).clamp(0.0, 1.0)));
        if ui.pressed(at) {
            *value = (i + 1).max(least);
        }
    }
    *value != before
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_quality_follows_the_frame_rate() {
        let mut auto = Auto { level: BEST, slow: 0.0, smooth: 0.0, patience: 30.0 };
        let mut run = |fps: f32, seconds: u32| {
            for _ in 0..seconds * 10 {
                auto.update(fps, 120.0, 0.1);
            }
            auto.level
        };
        assert_eq!(run(80.0, 2), BEST, "a hitch isn't enough");
        assert_eq!(run(120.0, 1), BEST);
        let low = run(80.0, 10);
        assert!((6..=8).contains(&low), "{low}");
        assert_eq!(run(120.0, 31), low + 1, "back up after a good while");
        assert_eq!(run(120.0, 31), low + 1, "then it waits longer");
    }

    /// The menu's keys do what they say; and pictures of it opening, changing tabs and asking, in
    /// MENU_OUT (no window).
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore]
    fn works_by_keyboard() {
        let out = PathBuf::from(std::env::var("MENU_OUT").expect("no MENU_OUT"));
        // Safety: this test is run alone; it keeps the user's own settings out of it
        unsafe { std::env::set_var("HOME", &out) };
        let mut engine = Engine::offscreen(1280, 720, Vec4::new(0.45, 0.6, 0.75, 1.0)).unwrap();
        let font = crate::ui::load_font(&mut engine).unwrap();
        let (mut state, mut menu) = (crate::ui::UiState::default(), Menu::new("menu-test"));
        let mut world = World::new(crate::scene::Scene::new_3d(), out.clone());
        let mut left = false;
        let mut run = |menu: &mut Menu, world: &mut World, keys: &[Key], frames: usize, name: &str| {
            for i in 0..frames {
                keys.iter().for_each(|k| engine.set_key(*k, i == 0));
                if i == 0 && keys.contains(&Key::ESCAPE) {
                    menu.escape(world);
                }
                let mut ui = Ui::new(&mut engine, &mut state, font);
                left |= menu.show(&mut ui, Rect::new(0.0, 0.0, 1280.0, 720.0), world, 120.0, true);
                ui.finish();
                let name = if i + 1 == frames && !name.is_empty() { name } else { "part" };
                engine.picture(&out.join(format!("{name}.png")).to_string_lossy(), 1).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(8));
            }
            left
        };
        let letter = letter_key;
        run(&mut menu, &mut world, &[], 2, "closed");
        run(&mut menu, &mut world, &[letter('V')], 2, "");
        assert_eq!(menu.choices.volume, 1.0, "closed: the keys are the game's");
        run(&mut menu, &mut world, &[Key::ESCAPE], 4, "opening");
        run(&mut menu, &mut world, &[], 40, "settings");
        run(&mut menu, &mut world, &[Key::LEFT_SHIFT, letter('V')], 4, "quieter");
        run(&mut menu, &mut world, &[letter('I')], 3, "switching");
        run(&mut menu, &mut world, &[letter('Q')], 3, "");
        assert!((menu.choices.volume - 0.9).abs() < 0.01 && menu.choices.invert && menu.choices.quality == BEST);
        run(&mut menu, &mut world, &[letter('G')], 3, "");
        assert_eq!(menu.choices.quality, 0);
        run(&mut menu, &mut world, &[Key(Key::NUM_1.0 + 1)], 5, "turning");
        assert!(menu.tab == Tab::Avatar);
        let colour = Look::of("");
        run(&mut menu, &mut world, &[Key::RIGHT], 3, "");
        assert_eq!(menu.look, Some(Look((colour.0 + 1) % 10)));
        run(&mut menu, &mut world, &[], 40, "avatar");
        run(&mut menu, &mut world, &[Key(Key::NUM_1.0 + 4)], 40, "help");
        run(&mut menu, &mut world, &[letter('L')], 40, "asking");
        assert!(menu.asking == Some(Asking::Leave));
        run(&mut menu, &mut world, &[Key::ESCAPE], 3, "");
        assert!(menu.open && menu.asking.is_none(), "Escape answers the question first");
        run(&mut menu, &mut world, &[Key::ESCAPE], 4, "closing");
        assert!(!menu.open);
        run(&mut menu, &mut world, &[Key::ESCAPE], 3, "");
        assert!(!run(&mut menu, &mut world, &[letter('L')], 3, ""));
        assert!(run(&mut menu, &mut world, &[Key::RETURN], 3, ""), "leaves");
    }
}
