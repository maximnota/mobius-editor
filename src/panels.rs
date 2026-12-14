//! What the editor's panels and windows are made of, the Output panel, and the Settings window.

use glam::{Vec2, Vec3, Vec4};
use mobius_game_engine::{Key, Rect};

use crate::editor::{Editor, Window};
use crate::roblox_assets as assets;
use crate::scene::Mode;
use crate::scripting::Level;
use crate::ui::{id, theme, Ui, ROW};

/// The height of a panel's title bar.
pub const TITLE: f32 = 24.0;

/// A panel: draws its frame and gives back the area under the title. `shown` is turned off by
/// the title's x.
pub fn panel(ui: &mut Ui, r: Rect, title: &str, shown: &mut bool) -> Rect {
    ui.rect(r, theme::PANEL);
    let (bar, body) = r.cut_top(TITLE);
    ui.rect(bar, theme::HEADER);
    ui.label(Rect::new(bar.x + 8.0, bar.y, bar.w - 40.0, bar.h), theme::TEXT, title);
    let close = Rect::new(bar.x + bar.w - 22.0, bar.y + 3.0, 18.0, 18.0);
    if ui.button_colored(id(("close", title)), close, "x", Some(theme::HEADER)) {
        *shown = false;
    }
    body
}

/// Shades the editor, for something in the middle of it: gives back where that goes.
pub fn centered(ui: &mut Ui, w: f32, h: f32) -> Rect {
    let window = ui.e.window_size();
    ui.rect(Rect::new(0.0, 0.0, window.x, window.y), theme::SHADE);
    let (w, h) = (w.min(window.x - 40.0), h.min(window.y - 40.0));
    Rect::new((window.x - w) / 2.0, (window.y - h) / 2.0, w, h)
}

/// A window over the editor. Gives back the area inside, and whether it should go (its x or
/// Escape).
pub fn dialog(ui: &mut Ui, title: &str, w: f32, h: f32) -> (Rect, bool) {
    let r = centered(ui, w, h);
    let mut open = true;
    let body = panel(ui, r, title, &mut open);
    ui.outline(r, theme::BORDER);
    let escape = ui.e.key_pressed(Key::ESCAPE) && !ui.s.typing() && ui.s.popup.is_none();
    (body, !open || escape)
}

/// A question with buttons, the first one coloured: which was pressed, if any. The last is also
/// what closing the window means.
pub fn ask(ui: &mut Ui, title: &str, lines: [&str; 2], buttons: &[&str], color: Vec4) -> Option<usize> {
    let (body, closed) = dialog(ui, title, 440.0, 150.0);
    let (x, w) = (body.x + 20.0, body.w - 40.0);
    ui.label(Rect::new(x, body.y + 14.0, w, ROW), theme::TEXT, lines[0]);
    ui.label(Rect::new(x, body.y + 36.0, w, ROW), theme::TEXT_DIM, lines[1]);
    let each = (w + 8.0) / buttons.len() as f32;
    let mut pressed = closed.then_some(buttons.len() - 1);
    for (i, label) in buttons.iter().enumerate() {
        let r = Rect::new(x + i as f32 * each, body.y + body.h - 44.0, each - 8.0, 30.0);
        if ui.button_colored(id((title, label)), r, label, (i == 0).then_some(color)) {
            pressed = Some(i);
        }
    }
    pressed
}

/// Rows of labelled fields, laid out top to bottom: the Properties panel and Settings. Every
/// field gives back whether it changed.
pub struct Form<'f, 'u> {
    pub ui: &'f mut Ui<'u>,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    /// Tells this form's fields from another's with the same labels (an object's id, say).
    scope: u64,
    section: u64,
    /// The section being filled in is folded away: its rows aren't drawn.
    folded: bool,
    /// Only rows with this in their label are drawn.
    filter: String,
}

impl<'f, 'u> Form<'f, 'u> {
    pub fn new(ui: &'f mut Ui<'u>, body: Rect, offset: f32, scope: u64, filter: &str) -> Self {
        Form { ui, x: body.x + 10.0, y: body.y + 4.0 - offset, w: body.w - 20.0, scope, section: 0, folded: false, filter: filter.to_lowercase() }
    }

    /// Starts a section, which a click on its title folds away.
    pub fn section(&mut self, title: &str) {
        self.section = id((self.scope, title));
        let fold = id(("fold", title));
        let r = Rect::new(self.x - 10.0, self.y, self.w + 20.0, ROW);
        self.y += ROW + 3.0;
        ui_fold(self.ui, fold, r);
        self.folded = self.ui.s.folded.contains(&fold);
        self.ui.label(Rect::new(r.x + 20.0, r.y, r.w, r.h), theme::TEXT, title);
    }

    /// The whole width, `h` tall: for anything that isn't a labelled field.
    pub fn full(&mut self, h: f32) -> Option<Rect> {
        if self.folded || !self.filter.is_empty() {
            return None;
        }
        let r = Rect::new(self.x, self.y, self.w, h);
        self.y += h + 3.0;
        Some(r)
    }

    /// The next row's field, its label drawn, and the field's id.
    pub fn row(&mut self, label: &str, tip: &str) -> Option<(Rect, u64)> {
        if self.folded || !label.to_lowercase().contains(&self.filter) {
            return None;
        }
        let r = Rect::new(self.x, self.y, self.w, ROW);
        self.y += ROW + 3.0;
        let (name, field) = r.cut_left((self.w * 0.36).clamp(96.0, 150.0));
        self.ui.label(name, theme::TEXT_DIM, label);
        if !tip.is_empty() {
            self.ui.tooltip(name, tip);
        }
        Some((field, id((self.section, label))))
    }

    pub fn note(&mut self, text: &str) {
        if let Some(r) = self.full(16.0) {
            self.ui.label(r, theme::TEXT_DIM, text);
        }
    }

    pub fn button(&mut self, label: &str) -> bool {
        let id = id((self.section, label));
        self.full(ROW + 2.0).is_some_and(|r| self.ui.button(id, r, label))
    }

    pub fn slider(&mut self, label: &str, tip: &str, value: &mut f32, min: f32, max: f32) -> bool {
        self.row(label, tip).is_some_and(|(r, id)| self.ui.slider(id, r, value, min, max))
    }

    pub fn number(&mut self, label: &str, tip: &str, value: &mut f32, speed: f32) -> bool {
        self.row(label, tip).is_some_and(|(r, id)| self.ui.number(id, r, value, speed, None))
    }

    pub fn vec3(&mut self, label: &str, tip: &str, value: &mut Vec3, speed: f32) -> bool {
        self.row(label, tip).is_some_and(|(r, id)| self.ui.vec3(id, r, value, speed))
    }

    pub fn check(&mut self, label: &str, tip: &str, value: &mut bool) -> bool {
        self.row(label, tip).is_some_and(|(r, id)| self.ui.checkbox(id, r, value))
    }

    pub fn text(&mut self, label: &str, tip: &str, value: &mut String) -> bool {
        self.row(label, tip).is_some_and(|(r, id)| self.ui.text_field(id, r, value))
    }

    pub fn color(&mut self, label: &str, tip: &str, value: &mut Vec3) -> bool {
        let mut color = value.extend(1.0);
        let changed = self.row(label, tip).is_some_and(|(r, id)| self.ui.color(id, r, &mut color, false));
        if changed {
            *value = color.truncate();
        }
        changed
    }

    /// A choice from a list: the index of the one just picked.
    pub fn choose(&mut self, label: &str, tip: &str, current: &str, options: &[String]) -> Option<usize> {
        let (r, id) = self.row(label, tip)?;
        self.ui.dropdown(id, r, current, options)
    }

    /// A choice between values shown by name.
    pub fn pick<T: Copy + PartialEq>(&mut self, label: &str, tip: &str, value: &mut T, options: &[(T, &str)]) -> bool {
        let names: Vec<String> = options.iter().map(|(_, name)| name.to_string()).collect();
        let current = options.iter().find(|(v, _)| v == value).map_or("", |(_, name)| name);
        let picked = self.choose(label, tip, current, &names);
        if let Some(i) = picked {
            *value = options[i].0;
        }
        picked.is_some()
    }

    /// A file of the project, or none.
    pub fn file(&mut self, label: &str, tip: &str, value: &mut Option<String>, files: &[String]) -> bool {
        let mut options = vec!["None".to_string()];
        options.extend_from_slice(files);
        let picked = self.choose(label, tip, value.as_deref().unwrap_or("None"), &options);
        if let Some(i) = picked {
            *value = (i > 0).then(|| options.swap_remove(i));
        }
        picked.is_some()
    }
}

/// A row that folds something away when it's clicked, with an arrow that says which.
fn ui_fold(ui: &mut Ui, fold: u64, r: Rect) {
    ui.rect(r, theme::HEADER);
    if ui.pressed(r) && !ui.s.folded.remove(&fold) {
        ui.s.folded.insert(fold);
    }
    let closed = ui.s.folded.contains(&fold);
    arrow(ui, Vec2::new(r.x + 10.0, r.y + r.h / 2.0), closed, theme::TEXT_DIM);
}

/// The arrow by something that folds: right when it's closed, down when it's open.
pub fn arrow(ui: &mut Ui, c: Vec2, closed: bool, color: Vec4) {
    let (along, across) = if closed { (Vec2::X, Vec2::Y) } else { (Vec2::Y, Vec2::X) };
    let tip = c + along * 2.0;
    for side in [-4.0, 4.0] {
        ui.line(c - along * 2.0 + across * side, tip, 1.5, color);
    }
}

// ---- Output ----

pub fn output(ed: &mut Editor, ui: &mut Ui, r: Rect) {
    let body = panel(ui, r, "Output", &mut ed.layout.output);
    if ui.button(id("output-clear"), Rect::new(r.x + r.w - 80.0, r.y + 3.0, 54.0, 18.0), "Clear") {
        ed.console.clear();
    }
    let lines: Vec<(Level, &str)> = ed.console.iter().flat_map(|l| l.text.lines().map(move |line| (l.level, line))).collect();
    let scroll = id("output");
    let line_h = 17.0;
    let content = lines.len() as f32 * line_h + 8.0;
    //stay at the bottom as lines arrive
    let max = (content - body.h).max(0.0);
    if ui.s.scroll_at(scroll) >= max - line_h * 3.0 {
        ui.set_scroll(scroll, max);
    }
    let offset = ui.begin_scroll(scroll, body);
    let first = ((offset - 4.0) / line_h).floor().max(0.0) as usize;
    let visible = (body.h / line_h).ceil() as usize + 2;
    for (i, (level, text)) in lines.iter().enumerate().skip(first).take(visible) {
        let color = match level {
            Level::Info => theme::TEXT,
            Level::Warning => theme::YELLOW,
            Level::Error => theme::RED,
        };
        ui.text(Vec2::new(body.x + 8.0, body.y + 4.0 + i as f32 * line_h - offset), color, text);
    }
    ui.end_scroll(scroll, body, content);
}

// ---- Settings ----

/// The Game Settings window.
pub fn settings(ed: &mut Editor, ui: &mut Ui) {
    let (body, closed) = dialog(ui, "Game Settings", 480.0, 560.0);
    if closed {
        ed.window = None;
    }
    let scroll = id("settings");
    let offset = ui.begin_scroll(scroll, body);
    let mut f = Form::new(ui, body, offset, 0, "");
    let before = ed.settings.clone();
    f.section("Project");
    f.text("Name", "", &mut ed.settings.name);
    let modes = [(Mode::ThreeD, "3D"), (Mode::TwoD, "2D")];
    if f.pick("Mode", "Every scene in the project is 2D (an orthographic view of the XY plane) or 3D", &mut ed.settings.mode, &modes) {
        ed.scene.settings.mode = ed.settings.mode;
    }
    let scenes = ed.files_with(&["wscene"]);
    if let Some(i) = f.choose("Start scene", "The scene a built game starts with", &ed.settings.start_scene, &scenes) {
        ed.settings.start_scene = scenes[i].clone();
    }
    f.note("Sky, sun, shadows, fog and effects: select Lighting in the Explorer.");
    roblox_key(ed, &mut f);
    f.section("Groups");
    f.note("Roblox groups your scripts ask about: who's in them, by name, with their ranks.");
    f.note("You're the owner (255) of all of them, here and on the hub.");
    let mut gone = None;
    for (i, group) in ed.settings.groups.iter_mut().enumerate() {
        f.text("Number", "The group's number on Roblox, as the scripts have it", &mut group.number);
        f.text("Name", "", &mut group.name);
        f.text("Members", "Names and ranks (1 to 254), such as: Ana 200, Ben 10", &mut group.members);
        f.text("Roles", "What the ranks are called, such as: Admin 200, Member 1", &mut group.roles);
        if f.button(&format!("Remove group {}", group.number)) {
            gone = Some(i);
        }
    }
    if let Some(i) = gone {
        ed.settings.groups.remove(i);
    }
    if f.button("Add a group") {
        ed.settings.groups.push(Default::default());
    }
    f.section("Shortcuts");
    for line in [
        "1 Select   2 Move   3 Scale   4 Rotate   5 Terrain",
        "Hold Cmd/Ctrl while dragging to snap.",
        "Click the view, then WASD/arrows move the camera, Q/E down/up.",
        "Right-drag looks around, the wheel or a pinch zooms, F focuses the selection.",
        "Cmd/Ctrl: Z undo, Y redo, D duplicate, G group, U ungroup, S save.",
        "F5 (or Cmd/Ctrl+P) plays and Shift+F5 stops. Delete removes.",
    ] {
        f.note(line);
    }
    let content = f.y + offset - body.y + 12.0;
    ui.end_scroll(scroll, body, content);
    if ed.settings != before {
        ed.save_settings();
    }
}

/// The Roblox API key that imports use to download a place's images. It's the user's, so it's
/// kept in their home folder rather than in the project.
fn roblox_key(ed: &mut Editor, f: &mut Form) {
    f.section("Roblox import");
    let Some((r, field)) = f.row("API key", "A Roblox Open Cloud API key, for downloading a place's decals and textures when you import it") else { return };
    //the saved key never shows in full: just its last few letters
    let hidden = ed.roblox_key.as_ref().map(|k| format!("**** {}", &k[k.len().saturating_sub(4)..]));
    let box_ = Rect::new(r.x, r.y, r.w - 74.0, r.h);
    if !f.ui.is_editing(field) {
        ed.roblox_key_field = hidden.clone().unwrap_or_default();
    }
    let typed = f.ui.text_field(field, box_, &mut ed.roblox_key_field) && Some(&ed.roblox_key_field) != hidden.as_ref();
    let remove = hidden.is_some() && f.ui.button(id("roblox-key-remove"), Rect::new(r.x + r.w - 70.0, r.y, 70.0, r.h), "Remove");
    if typed || remove {
        let key = if remove { "" } else { ed.roblox_key_field.trim() };
        match assets::save_api_key(key) {
            Ok(()) => ed.roblox_key = assets::api_key(),
            Err(e) => ed.log(Level::Error, format!("Couldn't change the Roblox API key: {e}")),
        }
    }
    if assets::key_from_environment() {
        f.note("Using the key in the ROBLOX_API_KEY environment variable.");
    } else {
        f.note("Imports download the place's decals and textures with it. Make one on the");
        f.note("Creator Dashboard (Open Cloud API keys) with the legacy-asset API system,");
        f.note("operation \"manage\". It's kept on this computer, not in the project.");
    }
}

/// "Save changes?" before leaving the project.
pub fn confirm_close(ed: &mut Editor, ui: &mut Ui) {
    let question = format!("Save changes to {}?", ed.relative(&ed.scene_path));
    let answer = ask(ui, "Unsaved changes", [&question, "If you don't, they're lost."], &["Save", "Don't Save", "Cancel"], theme::ACCENT);
    if let Some(answer) = answer {
        ed.window = None;
        match answer {
            0 => ed.save(ui.e),
            1 => ed.saved = ed.scene.clone(),
            _ => return,
        }
        ed.close_project();
    }
}

pub fn windows(ed: &mut Editor, ui: &mut Ui) {
    match &ed.window {
        Some(Window::Settings) => settings(ed, ui),
        Some(Window::Export) => crate::export::window(ed, ui),
        Some(Window::Shop) => crate::monetize::window(ed, ui),
        Some(Window::Online) => crate::account::window(ed, ui),
        Some(Window::Close) => confirm_close(ed, ui),
        Some(Window::Trash(path)) => crate::browser::confirm_delete(ed, ui, path.clone()),
        None => {}
    }
}
