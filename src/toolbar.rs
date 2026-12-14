//! The bar along the top, as in Roblox Studio: the File menu, tabs of tools and the play buttons.

use glam::Vec4;
use mobius_game_engine::Rect;

use crate::editor::{Editor, ViewTab, Window};
use crate::icons::{self, Icon};
use crate::scene::Mode;
use crate::scripting::{rbx, Level};
use crate::ui::{id, theme, Ui};
use crate::viewport::Tool;

/// The height of the row of tabs, and of the tools under it.
const TOP: f32 = 30.0;
pub const HEIGHT: f32 = TOP + 72.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Tab {
    #[default]
    Home,
    Model,
    Test,
    View,
}

pub fn draw(ed: &mut Editor, ui: &mut Ui, r: Rect) {
    let (top, tools) = r.cut_top(TOP);
    ui.rect(top, theme::BG);
    ui.rect(tools, theme::PANEL);
    file_menu(ed, ui, Rect::new(top.x + 6.0, top.y + 4.0, 48.0, top.h - 6.0));
    for (i, tab) in [Tab::Home, Tab::Model, Tab::Test, Tab::View].into_iter().enumerate() {
        let b = Rect::new(top.x + 62.0 + i as f32 * 62.0, top.y + 4.0, 60.0, top.h - 4.0);
        let on = ed.ribbon == tab;
        if ui.button_colored(id(("ribbon", i)), b, &format!("{tab:?}"), Some(if on { theme::PANEL } else { theme::BG })) {
            ed.ribbon = tab;
        }
        if on {
            ui.rect(Rect::new(b.x, b.y, b.w, 2.0), theme::ACCENT);
        }
    }
    play_buttons(ed, ui, top);
    status(ed, ui, top);

    let mut tools = Tools { x: tools.x + 8.0, y: tools.y, ui };
    match ed.ribbon {
        Tab::Home => {
            pick_tool(ed, &mut tools);
            terrain(ed, &mut tools);
            insert(ed, &mut tools, true);
            clipboard(ed, &mut tools);
            arrange(ed, &mut tools);
        }
        Tab::Model => {
            pick_tool(ed, &mut tools);
            terrain(ed, &mut tools);
            insert(ed, &mut tools, false);
            arrange(ed, &mut tools);
        }
        Tab::Test => test(ed, &mut tools),
        Tab::View => view(ed, &mut tools),
    }
}

// ---- the top row ----

fn file_menu(ed: &mut Editor, ui: &mut Ui, r: Rect) {
    let menu = id("file-menu");
    let playing = ed.play.is_some();
    if ui.button_colored(id("file"), r, "File", Some(if playing { theme::BUTTON } else { theme::ACCENT })) && !playing {
        let items = [
            "New / Open Project...", "New Scene", "Save   (Cmd/Ctrl+S)", "Import Roblox Place...", "Game Settings...", "Export Game...", "Publish to Hub...", "Shop...", "Show Project Folder",
        ];
        ui.open_menu(menu, r, items.map(String::from).to_vec(), 210.0);
    }
    match ui.menu_result(menu) {
        Some(0) => ed.close_project(),
        Some(1) => {
            if let Some(scene) = ed.new_scene_in("scenes") {
                ed.open_file(&scene);
            }
        }
        Some(2) => ed.save(ui.e),
        Some(3) => ed.choose_roblox_place(),
        Some(4) => ed.window = Some(Window::Settings),
        Some(5) => ed.open_export(),
        Some(6) => ed.window = Some(Window::Online),
        Some(7) => ed.window = Some(Window::Shop),
        Some(_) => {
            if let Err(e) = crate::files::open_with_system(&ed.project) {
                ed.log(Level::Error, e);
            }
        }
        None => {}
    }
}

/// A square button with just an icon.
fn small(ui: &mut Ui, r: Rect, icon: Icon, tip: &str, on: bool, enabled: bool) -> bool {
    let clicked = ui.button_colored(id(("small", tip)), r, "", Some(if on { theme::ACCENT_DIM } else { theme::BG }));
    let color = if enabled { icons::tint(icon) } else { theme::TEXT_DIM.with_w(0.4) };
    icons::draw(ui, icon, r.shrink(5.0), color);
    ui.tooltip(r, tip);
    clicked && enabled
}

/// Play, pause and stop, in the middle whatever tab is open; undo and redo after them.
fn play_buttons(ed: &mut Editor, ui: &mut Ui, top: Rect) {
    let middle = top.x + top.w / 2.0 - 70.0;
    let at = |i: f32| Rect::new(middle + i * 28.0, top.y + 3.0, 24.0, 24.0);
    let (playing, starting) = (ed.play.is_some(), ed.compiling.is_some());
    let paused = ed.play.as_ref().is_some_and(|p| p.paused);
    if small(ui, at(0.0), Icon::Play, "Play (F5)", playing && !paused, !starting) {
        ed.play_or_resume();
    }
    if small(ui, at(1.0), Icon::Pause, "Pause", paused, playing) {
        ed.toggle_pause();
    }
    if small(ui, at(2.0), Icon::Stop, "Stop (Shift+F5)", false, playing || starting) {
        ed.stop_play();
    }
    if small(ui, at(3.5), Icon::Undo, "Undo (Cmd/Ctrl+Z)", false, ed.can_undo() && !playing) {
        ed.undo();
    }
    if small(ui, at(4.5), Icon::Redo, "Redo (Cmd/Ctrl+Y)", false, ed.can_redo() && !playing) {
        ed.redo();
    }
}

/// The frame rate, and what just happened.
fn status(ed: &Editor, ui: &mut Ui, top: Rect) {
    let right = top.x + top.w - 8.0;
    ui.label(Rect::new(right - 56.0, top.y, 56.0, top.h), theme::TEXT_DIM, &format!("{:.0} fps", ed.fps.now));
    if let Some((text, _)) = ed.status.as_ref().filter(|(_, until)| ui.e.time() < *until) {
        let w = (ui.text_width(text) + 8.0).min(top.w / 2.0 - 180.0);
        ui.label(Rect::new(right - 66.0 - w, top.y, w, top.h), theme::YELLOW, text);
    }
}

// ---- the tools ----

/// Lays a tab's tools out from left to right.
struct Tools<'t, 'u> {
    ui: &'t mut Ui<'u>,
    x: f32,
    y: f32,
}

impl Tools<'_, '_> {
    /// The name under the tools added since `from`, and a line after them.
    fn group(&mut self, from: f32, name: &str) {
        self.ui.label_centered(Rect::new(from, self.y + 55.0, self.x - from, 15.0), theme::TEXT_DIM, name);
        self.ui.rect(Rect::new(self.x + 4.0, self.y + 6.0, 1.0, 60.0), theme::BORDER);
        self.x += 10.0;
    }

    /// A big button: an icon with its name under it. Gives back where it is when it's clicked.
    fn tool(&mut self, icon: Icon, name: &str, tip: &str, on: bool, enabled: bool) -> Option<Rect> {
        let r = Rect::new(self.x, self.y + 4.0, (self.ui.text_width(name) + 12.0).max(48.0), 50.0);
        self.x += r.w + 2.0;
        let clicked = self.ui.button_colored(id(("tool", name, tip)), r, "", Some(if on { theme::ACCENT_DIM } else { theme::PANEL }));
        let fade = |color: Vec4| if enabled { color } else { color.with_w(0.35) };
        icons::draw(self.ui, icon, Rect::new(r.x + (r.w - 22.0) / 2.0, r.y + 6.0, 22.0, 22.0), fade(icons::tint(icon)));
        self.ui.label_centered(Rect::new(r.x, r.y + 30.0, r.w, 18.0), fade(theme::TEXT), name);
        self.ui.tooltip(r, tip);
        (clicked && enabled).then_some(r)
    }
}

fn pick_tool(ed: &mut Editor, t: &mut Tools) {
    let from = t.x;
    for (tool, icon, tip) in [
        (Tool::Select, Icon::Select, "Click things to select them, or drag a box round them (1)"),
        (Tool::Move, Icon::Move, "Drag the arrows to move what's selected (2)"),
        (Tool::Scale, Icon::Scale, "Drag the boxes to resize what's selected (3)"),
        (Tool::Rotate, Icon::Rotate, "Drag the rings to turn what's selected (4)"),
    ] {
        if t.tool(icon, &format!("{tool:?}"), tip, ed.tool == tool, true).is_some() {
            ed.tool = tool;
        }
    }
    t.group(from, "Tools");
}

fn terrain(ed: &mut Editor, t: &mut Tools) {
    let (from, on) = (t.x, ed.painting());
    let can = ed.mode() == Mode::ThreeD && ed.play.is_none();
    if t.tool(Icon::Terrain, "Editor", "Paint the ground: opens the Terrain Editor (5)", on, can).is_some() {
        ed.tool = if on { Tool::Select } else { Tool::Paint };
    }
    t.group(from, "Terrain");
}

/// Buttons for the things most often put in a scene, then a menu of everything.
fn insert(ed: &mut Editor, t: &mut Tools, short: bool) {
    let from = t.x;
    let roblox = rbx::wanted(&ed.scene);
    //(the name shown, its icon, and what `Editor::insert` calls it)
    let things: &[(&str, Icon, &str)] = match (roblox, short) {
        (true, true) => &[("Part", Icon::Part, "Part"), ("Model", Icon::Model, "Model"), ("GUI", Icon::Gui, "ScreenGui")],
        (true, false) => &[
            ("Block", Icon::Part, "Part"), ("Sphere", Icon::Ball, "Ball"), ("Wedge", Icon::Wedge, "WedgePart"), ("Cylinder", Icon::Cylinder, "Cylinder"),
            ("Light", Icon::Light, "PointLight"), ("Effect", Icon::Effect, "ParticleEmitter"), ("Sound", Icon::Sound, "Sound"),
        ],
        (false, true) => &[("Part", Icon::Part, "Cube"), ("Light", Icon::Light, "Point light"), ("Camera", Icon::Camera, "Camera")],
        (false, false) => &[
            ("Block", Icon::Part, "Cube"), ("Sphere", Icon::Ball, "Sphere"), ("Wedge", Icon::Wedge, "Wedge"), ("Cylinder", Icon::Cylinder, "Cylinder"),
            ("Light", Icon::Light, "Point light"), ("Sun", Icon::Sun, "Directional light"), ("Camera", Icon::Camera, "Camera"),
        ],
    };
    for (name, icon, kind) in things {
        if t.tool(*icon, name, &format!("Insert: {kind}"), false, true).is_some() {
            //(effects, lights and sounds go in what's selected)
            let into = ed.selected.filter(|_| matches!(*kind, "PointLight" | "ParticleEmitter" | "Sound"));
            ed.insert(kind, into);
        }
    }
    if let Some(r) = t.tool(Icon::Script, "Script", "A new script, on what's selected: in Luau, Python or Rust", false, true) {
        let items = ["Luau", "Python", "Rust"].map(String::from).to_vec();
        t.ui.open_menu(id("script-menu"), r, items, 100.0);
    }
    if let Some(i) = t.ui.menu_result(id("script-menu")) {
        ed.insert(["Script (Luau)", "Script (Python)", "Script (Rust)"][i], ed.selected);
    }
    if let Some(r) = t.tool(Icon::Folder, "More", "Every kind of object", false, true) {
        crate::explorer::open_insert_menu(ed, t.ui, r, ed.selected);
    }
    t.group(from, "Insert");
}

fn clipboard(ed: &mut Editor, t: &mut Tools) {
    let (from, some) = (t.x, ed.selected.is_some());
    if t.tool(Icon::Paste, "Paste", "Cmd/Ctrl+V (with Shift: into what's selected)", false, true).is_some() {
        ed.paste_clipboard(t.ui.e, false);
    }
    if t.tool(Icon::Copy, "Copy", "Cmd/Ctrl+C", false, some).is_some() {
        ed.copy(t.ui.e, false);
    }
    if t.tool(Icon::Cut, "Cut", "Cmd/Ctrl+X", false, some).is_some() {
        ed.copy(t.ui.e, true);
    }
    if t.tool(Icon::Duplicate, "Duplicate", "Cmd/Ctrl+D", false, some).is_some() {
        ed.duplicate_selected();
    }
    if t.tool(Icon::Delete, "Delete", "Delete or Backspace", false, some).is_some() {
        ed.delete_selected();
    }
    t.group(from, "Clipboard");
}

fn arrange(ed: &mut Editor, t: &mut Tools) {
    let (from, some) = (t.x, ed.selected.is_some());
    if t.tool(Icon::Group, "Group", "Put what's selected in a Model (Cmd/Ctrl+G)", false, some).is_some() {
        ed.group();
    }
    if t.tool(Icon::Ungroup, "Ungroup", "Take what's in the Model out of it (Cmd/Ctrl+U)", false, some).is_some() {
        ed.ungroup();
    }
    let anchored = ed.selected.and_then(|id| ed.scene.get(id)).and_then(|e| e.roblox.as_ref()).filter(|r| r.size.is_some()).map(|r| r.anchored);
    if t.tool(Icon::Anchor, "Anchor", "Anchored parts stay where they are instead of falling", anchored == Some(true), anchored.is_some()).is_some() {
        ed.toggle_anchored();
    }
    t.group(from, "Arrange");
}

fn test(ed: &mut Editor, t: &mut Tools) {
    let from = t.x;
    let (playing, starting) = (ed.play.is_some(), ed.compiling.is_some());
    let paused = ed.play.as_ref().is_some_and(|p| p.paused);
    if t.tool(Icon::Play, if paused { "Resume" } else { "Play" }, "Play the game here (F5)", playing && !paused, !starting).is_some() {
        ed.play_or_resume();
    }
    if t.tool(Icon::Pause, "Pause", "Stop time", paused, playing).is_some() {
        ed.toggle_pause();
    }
    if t.tool(Icon::Step, "Step", "Play one frame", false, paused).is_some() {
        if let Some(play) = &mut ed.play {
            play.step = true;
        }
    }
    if t.tool(Icon::Stop, "Stop", "Back to editing (Shift+F5)", false, playing || starting).is_some() {
        ed.stop_play();
    }
    t.group(from, "Simulation");

    let from = t.x;
    if t.tool(Icon::Export, "Export", "Make a program of the game, for macOS, Windows, Linux or the web", false, !playing).is_some() {
        ed.open_export();
    }
    if t.tool(Icon::Online, "Publish", "Sign in to a hub, publish this game there, and play the hub's games", false, !playing).is_some() {
        ed.window = Some(Window::Online);
    }
    if t.tool(Icon::Shop, "Shop", "What the game sells, bringing it in from Roblox, and being paid", false, !playing).is_some() {
        ed.window = Some(Window::Shop);
    }
    if t.tool(Icon::Settings, "Settings", "The game's name, its start scene, 2D or 3D, the Roblox API key... (Cmd/Ctrl+,)", false, true).is_some() {
        ed.window = Some(Window::Settings);
    }
    t.group(from, "Game");
}

fn view(ed: &mut Editor, t: &mut Tools) {
    let from = t.x;
    let layout = &mut ed.layout;
    for (name, icon, shown) in [
        ("Explorer", Icon::Model, &mut layout.explorer),
        ("Properties", Icon::Settings, &mut layout.properties),
        ("Asset Manager", Icon::Folder, &mut layout.assets),
        ("Output", Icon::Panel, &mut layout.output),
    ] {
        if t.tool(icon, name, "Show or hide this panel", *shown, true).is_some() {
            *shown = !*shown;
        }
    }
    t.group(from, "Show");
    let from = t.x;
    if t.tool(Icon::Focus, "Focus", "Look at what's selected (F)", false, ed.selected.is_some()).is_some() {
        ed.frame_selected();
    }
    if t.tool(Icon::Camera, "Game view", "See the game through its own camera", ed.view_tab == ViewTab::Game, true).is_some() {
        ed.view_tab = if ed.view_tab == ViewTab::Game { ViewTab::Scene } else { ViewTab::Game };
    }
    t.group(from, "Camera");
}
