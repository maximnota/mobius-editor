//! The start screen: make a new project from a 2D or 3D template, or open one; and, on the
//! Online tab, sign in to a hub and play its games (see `account`).

use std::path::PathBuf;
use std::sync::mpsc::Receiver;

use glam::Vec2;
use mobius_game_engine::Rect;

use crate::account::Online;
use crate::files::free_name;
use crate::project;
use crate::scene::Mode;
use crate::ui::{id, theme, Ui, ROW};

enum Picking {
    Location,
    Open,
}

pub struct Hub {
    name: String,
    mode: Mode,
    location: String,
    /// Path, name, 2D or 3D.
    recent: Vec<(PathBuf, String, Mode)>,
    pub error: Option<String>,
    picking: Option<(Receiver<Option<PathBuf>>, Picking)>,
    /// The Online tab is showing (not the projects).
    pub online_tab: bool,
}

impl Hub {
    pub fn new() -> Self {
        let location = project::default_location();
        let name = free_name(&location, |n| if n < 2 { "My Game".into() } else { format!("My Game {n}") });
        Self { name, mode: Mode::ThreeD, location: location.to_string_lossy().into_owned(), recent: Self::list(), error: None, picking: None, online_tab: false }
    }

    fn list() -> Vec<(PathBuf, String, Mode)> {
        project::recent()
            .into_iter()
            .map(|path| {
                let settings = project::ProjectSettings::load(&path);
                (path, settings.name, settings.mode)
            })
            .collect()
    }

    /// Draws the screen; gives back a project to open when one is chosen or made.
    pub fn draw(&mut self, ui: &mut Ui, r: Rect, online: &mut Online) -> Option<PathBuf> {
        online.poll();
        let mut open = None;
        if let Some((receiver, what)) = &self.picking {
            if let Ok(answer) = receiver.try_recv() {
                if let Some(path) = answer {
                    match what {
                        Picking::Location => self.location = path.to_string_lossy().into_owned(),
                        Picking::Open if project::is_project(&path) => open = Some(path),
                        Picking::Open => self.error = Some(format!("{} isn't a Mobius project (it has no project.json or scenes folder)", path.display())),
                    }
                }
                self.picking = None;
            }
        }

        ui.rect(r, theme::BG);
        let width = r.w.min(1000.0);
        let x = r.x + (r.w - width) / 2.0;
        let mut y = r.y + (r.h * 0.12).min(110.0);
        ui.e.ui_text(ui.font, Vec2::new(x, y), 34.0, theme::TEXT, "Mobius");
        let tab = |i: f32| Rect::new(x + width - (2.0 - i) * 104.0, y + 6.0, 100.0, ROW + 6.0);
        if ui.toggle(id("hub-tab-projects"), tab(0.0), "Projects", !self.online_tab) {
            self.online_tab = false;
        }
        if ui.toggle(id("hub-tab-online"), tab(1.0), "Online", self.online_tab) {
            self.online_tab = true;
        }
        ui.tooltip(tab(1.0), "Your account on a hub, and the games published there");
        y += 46.0;
        let about = if self.online_tab { "Sign in to your hub, and play the games published there." } else { "Make a new game, or open one you've made." };
        ui.text(Vec2::new(x, y), theme::TEXT_DIM, about);
        y += 34.0;
        if let Some(error) = &self.error {
            ui.rect(Rect::new(x, y, width, ROW + 8.0), theme::RED.with_w(0.25));
            ui.label(Rect::new(x + 10.0, y + 4.0, width - 20.0, ROW), theme::TEXT, error);
            y += ROW + 16.0;
        }

        let gap = 24.0;
        let col = (width - gap) / 2.0;
        let card_h = (r.h - y - 40.0).max(300.0);

        if self.online_tab {
            // ---- account ----
            let left = (width * 0.38).min(360.0);
            let card = Rect::new(x, y, left, card_h);
            ui.rect(card, theme::PANEL);
            let (cx, cw) = (card.x + 16.0, card.w - 32.0);
            ui.label(Rect::new(cx, card.y + 14.0, cw, ROW), theme::TEXT, "Account");
            let after = online.account(ui, cx, card.y + 14.0 + ROW + 14.0, cw);
            online.status_line(ui, cx, after, cw);
            // ---- games ----
            let card = Rect::new(x + left + gap, y, width - left - gap, card_h);
            ui.rect(card, theme::PANEL);
            online.games(ui, Rect::new(card.x + 16.0, card.y + 14.0, card.w - 32.0, card.h - 28.0));
            return None;
        }

        // ---- new project ----
        let card = Rect::new(x, y, col, card_h.min(330.0));
        ui.rect(card, theme::PANEL);
        let mut cy = card.y + 14.0;
        let cx = card.x + 16.0;
        let cw = card.w - 32.0;
        ui.label(Rect::new(cx, cy, cw, ROW), theme::TEXT, "New Project");
        cy += ROW + 14.0;

        ui.label(Rect::new(cx, cy, cw, ROW), theme::TEXT_DIM, "Name");
        cy += ROW;
        ui.text_field(id("hub-name"), Rect::new(cx, cy, cw, ROW + 4.0), &mut self.name);
        cy += ROW + 16.0;

        ui.label(Rect::new(cx, cy, cw, ROW), theme::TEXT_DIM, "Template");
        cy += ROW;
        let half = (cw - 8.0) / 2.0;
        let three = Rect::new(cx, cy, half, ROW + 22.0);
        let two = Rect::new(cx + half + 8.0, cy, half, ROW + 22.0);
        if ui.toggle(id("hub-3d"), three, "3D", self.mode == Mode::ThreeD) {
            self.mode = Mode::ThreeD;
        }
        ui.tooltip(three, "A 3D scene with a camera, a light, the ground and a spinning cube");
        if ui.toggle(id("hub-2d"), two, "2D", self.mode == Mode::TwoD) {
            self.mode = Mode::TwoD;
        }
        ui.tooltip(two, "A 2D scene with a platformer player you can run and jump with");
        cy += ROW + 22.0 + 16.0;

        ui.label(Rect::new(cx, cy, cw, ROW), theme::TEXT_DIM, "Location");
        cy += ROW;
        let (field, choose) = Rect::new(cx, cy, cw, ROW + 4.0).cut_left(cw - 92.0);
        ui.text_field(id("hub-location"), field, &mut self.location);
        if ui.button(id("hub-choose"), Rect::new(choose.x + 6.0, choose.y, choose.w - 6.0, choose.h), "Choose...") && self.picking.is_none() {
            self.picking = Some((project::pick_folder("Where should new projects go?"), Picking::Location));
        }
        cy += ROW + 22.0;

        let create = Rect::new(cx, cy, cw, ROW + 12.0);
        let enter = ui.e.key_pressed(mobius_game_engine::Key::RETURN) && !ui.s.typing();
        if ui.button_colored(id("hub-create"), create, "Create Project", Some(theme::ACCENT)) || enter {
            match project::create(&PathBuf::from(self.location.trim()), &self.name, self.mode) {
                Ok(path) => open = Some(path),
                Err(e) => self.error = Some(e),
            }
        }

        // ---- existing projects ----
        let card = Rect::new(x + col + gap, y, col, card_h);
        ui.rect(card, theme::PANEL);
        let cx = card.x + 16.0;
        let cw = card.w - 32.0;
        let mut cy = card.y + 14.0;
        ui.label(Rect::new(cx, cy, cw, ROW), theme::TEXT, "Open Project");
        let b = Rect::new(card.x + card.w - 16.0 - 130.0, cy - 2.0, 130.0, ROW + 4.0);
        if ui.button(id("hub-open"), b, "Open Folder...") && self.picking.is_none() {
            self.picking = Some((project::pick_folder("Open a Mobius project"), Picking::Open));
        }
        cy += ROW + 14.0;
        if self.recent.is_empty() {
            ui.label(Rect::new(cx, cy, cw, ROW), theme::TEXT_DIM, "No projects yet.");
        }
        let mut forget = None;
        let list = Rect::new(card.x, cy, card.w, card.y + card.h - cy - 8.0);
        ui.clip(Some(list));
        for (i, (path, name, mode)) in self.recent.iter().enumerate() {
            let row = Rect::new(cx - 6.0, cy, cw + 12.0, 44.0);
            if cy > list.y + list.h {
                break;
            }
            let hovered = ui.hover(row);
            ui.rect(row, if hovered { theme::BUTTON_HOVER } else { theme::BUTTON });
            let kind = if *mode == Mode::TwoD { "2D" } else { "3D" };
            ui.label(Rect::new(row.x + 10.0, row.y + 3.0, row.w - 60.0, 20.0), theme::TEXT, name);
            ui.label(Rect::new(row.x + 10.0, row.y + 21.0, row.w - 60.0, 20.0), theme::TEXT_DIM, &path.to_string_lossy());
            ui.label(Rect::new(row.x + row.w - 40.0, row.y + 12.0, 30.0, 20.0), theme::TEXT_DIM, kind);
            if ui.pressed(row) {
                open = Some(path.clone());
            }
            if ui.right_clicked(row) {
                forget = Some(i);
            }
            ui.tooltip(row, "Click to open; right-click to take it off this list");
            cy += 50.0;
        }
        ui.clip(None);
        if let Some(i) = forget {
            project::forget(&self.recent.remove(i).0);
        }
        open
    }
}
