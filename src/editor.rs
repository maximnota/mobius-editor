//! The editor: what it remembers between frames, and one frame of it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;

use glam::{Mat4, Vec2, Vec3, Vec4};
use mobius_game_engine::{self as w, Engine, FontId, Key, MouseButton, Rect};

use crate::game::{self, Play};
use crate::hub::Hub;
use crate::menu::Menu;
use crate::project::{self, ProjectSettings};
use crate::scene::{load_scene, save_scene, Change, Entity, EntityId, Mode, Scene};
use crate::scripting::{self, rust::RustScripts, Level, Log};
use crate::sync::Sync;
use crate::ui::{theme, Ui, UiState};
use crate::viewport::{self, EditorCamera, GizmoDrag, Tool};
use crate::{browser, explorer, panels, properties, toolbar};

/// Space between panels, where they're dragged to resize them.
const GAP: f32 = 4.0;
/// Height of the tabs over the view.
const TABS: f32 = 24.0;

/// Which panels show and how big they are; kept in ~/.mobius/layout.json.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Layout {
    left: f32,
    right: f32,
    bottom: f32,
    /// How much of the right side the Explorer has; Properties has the rest.
    split: f32,
    pub explorer: bool,
    pub properties: bool,
    pub assets: bool,
    pub output: bool,
}

impl Default for Layout {
    fn default() -> Self {
        Self { left: 270.0, right: 320.0, bottom: 170.0, split: 0.45, explorer: true, properties: true, assets: true, output: true }
    }
}

/// Where everything goes. Panels that don't show have no size.
#[derive(Clone, Copy, Default)]
pub struct Regions {
    toolbar: Rect,
    left: Rect,
    pub explorer: Rect,
    properties: Rect,
    output: Rect,
    tabs: Rect,
    pub view: Rect,
}

impl Layout {
    fn file() -> PathBuf {
        project::mobius_folder().join("layout.json")
    }

    fn load() -> Self {
        std::fs::read_to_string(Self::file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self) {
        let _ = project::write_file(&Self::file(), &serde_json::to_string_pretty(self).unwrap_or_default());
    }

    /// Where everything goes in a window this size; `left`: there's a panel on the left.
    fn regions(&self, window: Vec2, left: bool) -> Regions {
        let (toolbar, rest) = Rect::new(0.0, 0.0, window.x, window.y).cut_top(toolbar::HEIGHT.min(window.y));
        let mut middle = Rect::new(0.0, rest.y + GAP, window.x, (rest.h - GAP).max(0.0));
        let mut r = Regions { toolbar, ..Default::default() };
        if self.explorer || self.properties {
            let w = self.right.clamp(200.0, (window.x * 0.4).max(200.0));
            let side = Rect::new(window.x - w, middle.y, w, middle.h);
            middle.w -= w + GAP;
            let split = match (self.explorer, self.properties) {
                (true, true) => self.split.clamp(0.15, 0.85),
                (explorer, _) => explorer as u32 as f32,
            };
            (r.explorer, r.properties) = side.cut_top((side.h * split).round());
            if self.explorer && self.properties {
                r.properties = Rect::new(side.x, r.properties.y + GAP, side.w, r.properties.h - GAP);
            }
        }
        if self.output {
            let h = self.bottom.clamp(80.0, (middle.h * 0.6).max(80.0));
            r.output = Rect::new(0.0, middle.y + middle.h - h, middle.w, h);
            middle.h -= h + GAP;
        }
        if left {
            let w = self.left.clamp(180.0, (middle.w * 0.45).max(180.0));
            (r.left, middle) = middle.cut_left(w);
            middle = middle.cut_left(GAP).1;
        }
        (r.tabs, r.view) = middle.cut_top(TABS);
        r
    }

    /// Drags an edge to the mouse.
    fn drag(&mut self, edge: Edge, m: Vec2, window: Vec2, r: &Regions) {
        match edge {
            Edge::Left => self.left = m.x - GAP / 2.0,
            Edge::Right => self.right = window.x - m.x - GAP / 2.0,
            Edge::Bottom => self.bottom = window.y - m.y - GAP / 2.0,
            Edge::Split => self.split = (m.y - r.explorer.y) / (r.explorer.h + GAP + r.properties.h),
        }
    }
}

/// An edge between panels, which can be dragged.
#[derive(Clone, Copy, PartialEq)]
enum Edge {
    Left,
    Right,
    Bottom,
    Split,
}

impl Regions {
    /// The edges there are, and the gap each one is.
    fn edges(&self) -> impl Iterator<Item = (Edge, Rect)> {
        let side = if self.explorer.h > 0.0 { self.explorer } else { self.properties };
        let full = toolbar::HEIGHT + GAP;
        [
            (Edge::Left, self.left.w > 0.0, Rect::new(self.left.x + self.left.w, self.left.y, GAP, self.left.h)),
            (Edge::Right, side.w > 0.0, Rect::new(side.x - GAP, full, GAP, self.explorer.h + self.properties.h + GAP)),
            (Edge::Bottom, self.output.h > 0.0, Rect::new(self.output.x, self.output.y - GAP, self.output.w, GAP)),
            (Edge::Split, self.explorer.h > 0.0 && self.properties.h > 0.0, Rect::new(side.x, self.explorer.y + self.explorer.h, side.w, GAP)),
        ].into_iter().filter(|(_, there, _)| *there).map(|(edge, _, gap)| (edge, gap))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ViewTab {
    /// The editor's own camera, with the grid and gizmos.
    Scene,
    /// What the scene's camera sees: the game as players will.
    Game,
}

/// A window over the editor; only one is open at a time.
pub enum Window {
    Settings,
    Export,
    Online,
    Shop,
    /// Asking whether to save before leaving the project.
    Close,
    /// Asking whether to move this file or folder to the Trash.
    Trash(String),
}

/// How objects and files are marked on the clipboard, so pasting knows what it has.
const OBJECTS_MARK: &str = "mobius-objects:";
pub const FILE_COPY: &str = "mobius-file:";
pub const FILE_CUT: &str = "mobius-file-cut:";

pub struct Editor {
    pub project: PathBuf,
    pub settings: ProjectSettings,
    pub scene_path: PathBuf,
    pub scene: Scene,
    pub saved: Scene,
    /// Undo and redo steps: only the entities each step changed (see `Scene::diff_back_to`).
    undo: Vec<Change>,
    redo: Vec<Change>,
    pub last: Scene,
    /// The scene revision `track_undo` last compared.
    last_seen: u64,
    /// Whether the scene has unsaved changes, as of the last edit: for showing. (Comparing the
    /// whole scene is slow in big ones, so it's only done when something might have changed.)
    dirty: bool,

    pub selected: Option<EntityId>,
    /// The rest of a multi-selection (from a drag box or Shift+click); `selected` is the main one.
    pub also_selected: Vec<EntityId>,
    /// The scene's Lighting is selected (when no object is).
    pub lighting_selected: bool,
    /// Where a drag-to-select box started, while the left button is held on empty space.
    select_box: Option<Vec2>,

    pub tool: Tool,
    /// The terrain painter's brush.
    pub painter: crate::terrain_paint::Painter,
    pub gizmo: Option<GizmoDrag>,
    camera: EditorCamera,
    camera_2d: EditorCamera,
    clicked_on_viewport: bool,
    /// The editor hid the mouse for a right/middle-drag in the view.
    mouse_look: bool,
    /// The view was clicked last, so the keyboard moves the camera (or plays the game).
    viewport_focused: bool,
    pub view_tab: ViewTab,

    pub play: Option<Play>,
    /// The game was just stopped: its sounds and particles have to go.
    stopped: bool,
    pub compiling: Option<(Receiver<Result<PathBuf, String>>, Vec<String>)>,
    /// Waiting for the system's file window to say which Roblox place to import.
    pub importing: Option<Receiver<Option<PathBuf>>>,
    pub import_job: Option<crate::importing::ImportJob>,

    /// Every file and folder in the project (relative paths), and when they were last looked for.
    pub files: Vec<String>,
    pub folders: Vec<String>,
    files_checked: f32,
    pub bounds: HashMap<String, (Vec3, Vec3)>,

    /// The start screen, while no project is open.
    hub: Option<Hub>,
    pub window: Option<Window>,
    pub ribbon: toolbar::Tab,
    pub layout: Layout,
    /// The panel edge being dragged.
    edge: Option<Edge>,
    pub explorer: explorer::Explorer,
    pub browser: browser::Browser,
    /// The mouse is over the Asset Manager, so Delete means files there.
    pub browser_hovered: bool,
    pub property_search: String,
    pub console: Vec<Log>,
    /// What just happened, and until when the toolbar says so.
    pub status: Option<(String, f32)>,
    pub fps: game::Fps,
    /// The user's Roblox Open Cloud API key (kept in ~/.mobius, not in the project), and what its
    /// field in Settings shows.
    pub roblox_key: Option<String>,
    pub roblox_key_field: String,
    pub export: crate::export::ExportWindow,
    /// Signed in to a hub, publishing, the hub's games (the Online window and start screen tab).
    pub online: crate::account::Online,
    pub monetize: crate::monetize::Monetize,

    pub sync: Sync,
    ui: UiState,
    font: FontId,
    /// Fonts and images for Roblox GUIs, kept between plays.
    gui: crate::gui::Gui,
    gui_preview: crate::gui_preview::Preview,
    sounds: crate::sounds::Sounds,
    particles: crate::particles::Particles,
    /// The running game's menu, and whether the player left the game with it.
    menu: Menu,
    leaving: bool,
}

impl Editor {
    /// Opens `project`, or shows the start screen when there's none.
    pub fn new(engine: &mut Engine, project: Option<PathBuf>) -> Result<Self, String> {
        let mut editor = Self {
            project: PathBuf::new(),
            settings: ProjectSettings::default(),
            scene_path: PathBuf::new(),
            scene: Scene::default(),
            saved: Scene::default(),
            undo: Vec::new(),
            redo: Vec::new(),
            last: Scene::default(),
            last_seen: 0,
            dirty: false,
            selected: None,
            also_selected: Vec::new(),
            lighting_selected: false,
            select_box: None,
            tool: Tool::Select,
            painter: Default::default(),
            gizmo: None,
            camera: EditorCamera::default(),
            camera_2d: EditorCamera::default(),
            clicked_on_viewport: false,
            mouse_look: false,
            viewport_focused: false,
            view_tab: ViewTab::Scene,
            play: None,
            stopped: false,
            compiling: None,
            importing: None,
            import_job: None,
            files: Vec::new(),
            folders: Vec::new(),
            files_checked: -10.0,
            bounds: HashMap::new(),
            hub: None,
            window: None,
            ribbon: Default::default(),
            layout: Layout::load(),
            edge: None,
            explorer: Default::default(),
            browser: Default::default(),
            browser_hovered: false,
            property_search: String::new(),
            console: Vec::new(),
            status: None,
            fps: Default::default(),
            roblox_key: crate::roblox_assets::api_key(),
            roblox_key_field: String::new(),
            export: Default::default(),
            online: Default::default(),
            monetize: Default::default(),
            sync: Sync::default(),
            ui: UiState::default(),
            font: crate::ui::load_font(engine)?,
            gui: Default::default(),
            gui_preview: Default::default(),
            sounds: Default::default(),
            particles: Default::default(),
            menu: Menu::new(""),
            leaving: false,
        };
        let opened = project.map(|path| editor.open_project(path));
        if opened != Some(Ok(())) {
            let mut hub = Hub::new();
            hub.error = opened.and_then(Result::err);
            editor.hub = Some(hub);
        }
        Ok(editor)
    }

    /// Opens a project folder. An empty or missing folder becomes a new 3D project.
    pub fn open_project(&mut self, path: PathBuf) -> Result<(), String> {
        let path = std::path::absolute(&path).unwrap_or(path);
        if !project::is_project(&path) {
            let empty = !path.exists() || std::fs::read_dir(&path).map(|mut d| d.next().is_none()).unwrap_or(false);
            if !empty {
                return Err(format!("{} isn't a Mobius project", path.display()));
            }
            project::fill(&path, &project::folder_name(&path), Mode::ThreeD)?;
        }
        self.stop_play();
        self.settings = ProjectSettings::load(&path);
        if !path.join(project::SETTINGS_FILE).exists() {
            let _ = self.settings.save(&path);
        }
        crate::terrain::set_project(&path);
        self.monetize = crate::monetize::Monetize::open(&path);
        self.project = path;
        let start = self.project.join(&self.settings.start_scene);
        let start = if start.exists() { start } else { self.project.join("scenes").join("main.wscene") };
        self.open_scene(start);
        self.camera = EditorCamera::default();
        self.camera_2d = EditorCamera { pivot: Vec3::ZERO, ..Default::default() };
        self.console.clear();
        self.refresh_files();
        crate::terrain_paint::sweep(&self.project, &self.files);
        self.write_editor_support();
        self.hub = None;
        project::remember(&self.project);
        self.log(Level::Info, format!("Opened {}", self.project.display()));
        Ok(())
    }

    /// Back to the start screen, asking about unsaved changes first.
    pub fn close_project(&mut self) {
        if self.has_unsaved_changes() {
            self.window = Some(Window::Close);
            return;
        }
        self.stop_play();
        self.show_scene(Scene::default());
        self.hub = Some(Hub::new());
    }

    pub fn save_settings(&mut self) {
        if let Err(e) = self.settings.save(&self.project) {
            self.log(Level::Error, e);
        }
    }

    pub fn log(&mut self, level: Level, text: impl Into<String>) {
        self.layout.output |= level == Level::Error;
        self.console.push(Log { level, text: text.into() });
        if self.console.len() > 2000 {
            self.console.drain(..500);
        }
    }

    pub fn flash(&mut self, engine: &Engine, text: impl Into<String>) {
        self.status = Some((text.into(), engine.time() + 3.0));
    }

    pub fn mode(&self) -> Mode {
        self.scene.settings.mode
    }

    fn cam(&mut self) -> &mut EditorCamera {
        match self.mode() {
            Mode::ThreeD => &mut self.camera,
            Mode::TwoD => &mut self.camera_2d,
        }
    }

    /// Whether the scene has unsaved changes, checked properly: before throwing a scene away.
    pub fn has_unsaved_changes(&self) -> bool {
        self.scene != self.saved
    }

    // ---- one frame ----

    pub fn frame(&mut self, engine: &mut Engine, dt: f32) {
        crate::timing::begin();
        self.fps.count(dt);
        if self.hub.is_some() {
            engine.effects.clear();
            self.hub_frame(engine);
            return;
        }
        if engine.time() - self.files_checked > 2.0 {
            self.refresh_files();
            self.files_checked = engine.time();
        }
        self.poll_compile(engine);
        self.poll_import(engine);
        self.online.poll();
        self.poll_shop();

        let window = engine.window_size();
        let modal = self.window.is_some() || self.import_job.is_some();
        self.drag_edges(engine, modal);
        let regions = self.layout.regions(window, self.layout.assets || self.painting());
        let view = regions.view;
        engine.set_view_rect(Some(view));
        self.use_view(engine, view, modal, dt);

        crate::timing::mark("editor before");
        let no_camera = self.draw_world(engine, view, dt);
        for e in std::mem::take(&mut self.sync.errors) {
            self.log(Level::Error, e);
        }
        self.show_grid(engine);

        //while playing, the panels show and change the running game's scene; it's thrown away on
        //Stop
        let editing = self.play.as_mut().map(|play| std::mem::replace(&mut self.scene, std::mem::take(&mut play.world.scene)));
        let mut state = std::mem::take(&mut self.ui);
        let mut ui = Ui::new(engine, &mut state, self.font);
        self.draw_editor(&mut ui, &regions, modal, no_camera);
        ui.finish();
        self.ui = state;
        if self.selected.is_some_and(|id| self.scene.get(id).is_none()) {
            self.selected = None;
        }
        if let Some(scene) = editing {
            let game = std::mem::replace(&mut self.scene, scene);
            if let Some(play) = &mut self.play {
                play.world.scene = game;
            }
        }
        if std::mem::take(&mut self.leaving) {
            self.stop_play();
        }

        if self.play.is_none() {
            self.drop_file(engine, &regions);
        } else if !engine.mouse_held(MouseButton::Left) {
            self.browser.drag = None;
        }
        crate::timing::mark("panels");
        self.track_undo();
        crate::timing::mark("undo");
        let scene = self.scene_path.file_name().unwrap_or_default().to_string_lossy();
        let unsaved = if self.dirty { " *" } else { "" };
        engine.set_window_title(&format!("{} - {scene}{unsaved} - Mobius Studio", self.settings.name));
    }

    /// Runs the game, or moves the editor's camera, with what the mouse and keys do in the view.
    fn use_view(&mut self, engine: &mut Engine, view: Rect, modal: bool, dt: f32) {
        let hovering = view.contains(engine.mouse_position()) && !modal && self.edge.is_none();
        let buttons = [MouseButton::Left, MouseButton::Right, MouseButton::Middle];
        if buttons.iter().any(|&b| engine.mouse_pressed(b)) {
            self.clicked_on_viewport = hovering && !self.ui.typing();
            self.viewport_focused = hovering && self.ui.popup.is_none();
        }
        if let Some(play) = &mut self.play {
            //the game only gets the keyboard and mouse while its view is the one being used, and
            //Escape opens its menu, which gives the mouse back
            let using = self.view_tab == ViewTab::Game && self.viewport_focused && !modal;
            if using && engine.key_pressed(Key::ESCAPE) && !play.world.asked.typing {
                self.menu.escape(&mut play.world);
            }
            play.world.choices = self.menu.choices.clone();
            play.world.look = self.menu.look;
            let input = using && !self.menu.busy(engine, view);
            play.frame(engine, &mut self.sounds, dt, input.then_some(view));
            play.hand_over(engine, &mut self.particles);
            for line in std::mem::take(&mut play.world.logs) {
                self.log(line.level, line.text);
            }
        } else if std::mem::take(&mut self.stopped) {
            self.sounds.stop_all(engine);
            self.particles.clear(engine);
            engine.set_mouse_locked(false);
        }

        let mut looking = false;
        if self.view_tab == ViewTab::Scene {
            let modifier = [Key::LEFT_GUI, Key::RIGHT_GUI, Key::LEFT_CTRL, Key::RIGHT_CTRL].iter().any(|&k| engine.key_held(k));
            let keys = self.viewport_focused && !self.ui.typing() && !modifier && !modal;
            if !hovering && !buttons.iter().any(|&b| engine.mouse_held(b)) {
                self.clicked_on_viewport = false;
            }
            if (self.clicked_on_viewport || hovering || keys) && self.ui.popup.is_none() && !modal {
                let mode = self.mode();
                self.cam().control(engine, mode, hovering, keys, dt);
                //looking or panning with the mouse hides it and keeps it where it was
                looking = self.clicked_on_viewport && (engine.mouse_held(MouseButton::Right) || engine.mouse_held(MouseButton::Middle));
            }
        }
        if looking != self.mouse_look {
            engine.set_mouse_locked(looking);
            self.mouse_look = looking;
        }
    }

    /// Shows the scene, or the game's, in the view. True: in the Game view, with no camera to
    /// show it from.
    fn draw_world(&mut self, engine: &mut Engine, view: Rect, dt: f32) -> bool {
        let shown = self.play.as_ref().map_or(&self.scene, |play| &play.world.scene);
        self.sync.streams = self.play.is_some();
        self.sync.apply(engine, &self.project, shown);
        if self.play.is_some() {
            self.menu.graphics(engine, self.fps.now, dt);
        }
        crate::timing::mark("sync");
        let in_game = self.view_tab == ViewTab::Game;
        let close_up = self.play.as_ref().is_some_and(Play::close_up);
        let has_camera = in_game && game::look_through(engine, shown, close_up);
        if !has_camera {
            match shown.settings.mode {
                Mode::ThreeD => self.camera.apply(engine, Mode::ThreeD),
                Mode::TwoD => self.camera_2d.apply(engine, Mode::TwoD),
            }
        }
        self.sync.clear_near(engine, &self.project, shown);
        let paused = self.play.as_ref().is_some_and(|p| p.paused);
        let camera = crate::gui::camera_info(engine, Vec2::new(view.w, view.h));
        let eye = crate::particles::View::new(engine, &camera);
        self.particles.update(engine, &self.project, shown, eye, if paused { 0.0 } else { dt }, engine.time());
        crate::timing::mark("particles");
        if in_game {
            if let Some(play) = &self.play {
                self.sync.little_scenes(engine, &self.project, shown, &play.world.gui, &mut self.gui.scenes);
                self.gui.draw(engine, &self.project, shown, view, &play.world.gui, self.font);
            }
        } else if self.play.is_none() && shown.settings.mode == Mode::ThreeD {
            if let Some((scene, commands)) = self.gui_preview.update(&self.project, shown, camera, dt.min(0.1)) {
                self.sync.little_scenes(engine, &self.project, scene, commands, &mut self.gui.scenes);
                self.gui.draw(engine, &self.project, scene, view, commands, self.font);
            }
        }
        crate::timing::mark("game gui");
        in_game && !has_camera
    }

    /// Everything but the world: the tools in the view, the panels round it, and any window.
    fn draw_editor(&mut self, ui: &mut Ui, r: &Regions, modal: bool, no_camera: bool) {
        if self.import_job.is_some() {
            ui.block();
        }
        //the editor's background shows between the panels; the view is left clear
        let (view, window) = (r.view, ui.e.window_size());
        for around in [
            Rect::new(0.0, 0.0, window.x, view.y),
            Rect::new(0.0, view.y + view.h, window.x, window.y - view.y - view.h),
            Rect::new(0.0, view.y, view.x, view.h),
            Rect::new(view.x + view.w, view.y, window.x - view.x - view.w, view.h),
        ] {
            ui.rect(around, theme::BG);
        }
        self.view_tabs(ui, r.tabs, no_camera);
        if self.view_tab == ViewTab::Scene && !modal {
            self.viewport_ui(ui, view);
        }
        if self.view_tab == ViewTab::Game && let Some(play) = &mut self.play {
            let leave = self.menu.show(ui, view, &mut play.world, self.fps.now, false);
            self.leaving |= leave;
        }
        let layout = self.layout.clone();
        self.browser_hovered = false;
        if self.painting() {
            properties::terrain(self, ui, r.left);
        } else if layout.assets {
            browser::draw(self, ui, r.left);
        }
        if layout.explorer {
            explorer::draw(self, ui, r.explorer);
        }
        if layout.properties {
            properties::draw(self, ui, r.properties);
        }
        if layout.output {
            panels::output(self, ui, r.output);
        }
        for (edge, gap) in r.edges() {
            if self.edge == Some(edge) || (self.edge.is_none() && !modal && ui.hover(gap)) {
                ui.rect(gap.shrink(1.0), theme::ACCENT);
            }
        }
        toolbar::draw(self, ui, r.toolbar);
        if self.layout != layout {
            self.layout.save();
        }
        if let Some(job) = &self.import_job {
            job.draw(ui);
        } else if self.window.is_some() {
            panels::windows(self, ui);
        } else {
            self.shortcuts(ui);
        }
    }

    /// The tabs over the view: the scene being edited, and the game.
    fn view_tabs(&mut self, ui: &mut Ui, r: Rect, no_camera: bool) {
        let scene = self.scene_path.file_stem().unwrap_or_default().to_string_lossy();
        let scene = format!("{scene}{}", if self.dirty { " *" } else { "" });
        let mut x = r.x;
        for (tab, name, tip) in [
            (ViewTab::Scene, scene.as_str(), "Edit the scene, from the editor's camera"),
            (ViewTab::Game, "Game", "See the game from its own camera; while playing, click it to give it the keyboard and mouse"),
        ] {
            let tab_r = Rect::new(x, r.y, ui.text_width(name) + 28.0, r.h);
            x += tab_r.w + 2.0;
            let on = self.view_tab == tab;
            if ui.button_colored(crate::ui::id(("view-tab", tip)), tab_r, name, Some(if on { theme::PANEL } else { theme::BG })) {
                self.view_tab = tab;
            }
            ui.tooltip(tab_r, tip);
        }
        let note = Rect::new(x + 10.0, r.y, r.x + r.w - x - 10.0, r.h);
        if no_camera {
            ui.label(note, theme::YELLOW, "No active camera in the scene: showing the editor's view");
        } else if self.play.is_some() && self.view_tab == ViewTab::Game && !self.viewport_focused {
            ui.label(note, theme::TEXT_DIM, "Click the game to control it");
        }
    }

    /// Dragging the edges between panels resizes them.
    fn drag_edges(&mut self, engine: &Engine, modal: bool) {
        let (window, m) = (engine.window_size(), engine.mouse_position());
        let left = self.layout.assets || self.painting();
        let regions = self.layout.regions(window, left);
        if engine.mouse_pressed(MouseButton::Left) && self.ui.popup.is_none() && !modal {
            self.edge = regions.edges().find(|(_, gap)| gap.contains(m)).map(|(edge, _)| edge);
        }
        let Some(edge) = self.edge else { return };
        self.layout.drag(edge, m, window, &regions);
        if !engine.mouse_held(MouseButton::Left) {
            self.edge = None;
            //keep what was actually used, not what the mouse asked for
            let used = self.layout.regions(window, left);
            match edge {
                Edge::Left => self.layout.left = used.left.w,
                Edge::Right => self.layout.right = used.explorer.w.max(used.properties.w),
                Edge::Bottom => self.layout.bottom = used.output.h,
                Edge::Split => self.layout.split = self.layout.split.clamp(0.15, 0.85),
            }
            self.layout.save();
        }
    }

    fn hub_frame(&mut self, engine: &mut Engine) {
        engine.set_view_rect(None);
        self.sync.apply(engine, &self.project, &Scene::default());
        engine.grid.visible = false;
        engine.set_window_title("Mobius Studio");
        let window = engine.window_size();
        let mut ui = Ui::new(engine, &mut self.ui, self.font);
        let Some(hub) = &mut self.hub else { return };
        let chosen = hub.draw(&mut ui, Rect::new(0.0, 0.0, window.x, window.y), &mut self.online);
        ui.finish();
        if let Some(Err(e)) = chosen.map(|path| self.open_project(path)) {
            if let Some(hub) = &mut self.hub {
                hub.error = Some(e);
            }
        }
    }

    fn show_grid(&self, engine: &mut Engine) {
        let grid = &mut engine.grid;
        grid.visible = self.view_tab == ViewTab::Scene;
        match self.mode() {
            Mode::ThreeD => {
                let height = self.camera.position(Mode::ThreeD).y.abs();
                grid.plane = w::GridPlane::XZ;
                grid.behind = false;
                grid.color = Vec4::new(0.2, 0.21, 0.24, 0.6);
                grid.x_axis = Vec4::new(0.9, 0.3, 0.3, 0.9);
                grid.other_axis = Vec4::new(0.3, 0.5, 1.0, 0.9);
                grid.fade_distance = (height * 40.0).max(80.0);
            }
            Mode::TwoD => {
                grid.plane = w::GridPlane::XY;
                grid.behind = true;
                grid.color = Vec4::new(1.0, 1.0, 1.0, 0.18);
                grid.x_axis = Vec4::new(0.95, 0.35, 0.35, 0.8);
                grid.other_axis = Vec4::new(0.4, 0.9, 0.4, 0.8);
                grid.fade_distance = 0.0;
            }
        }
    }

    fn viewport_ui(&mut self, ui: &mut Ui, viewport_rect: Rect) {
        //the extra selection only holds what's still there, and never the main one
        if self.selected.is_none() {
            self.also_selected.clear();
        }
        let (scene, main) = (&self.scene, self.selected);
        self.also_selected.retain(|&id| Some(id) != main && scene.get(id).is_some());
        viewport::draw_icons(ui, &self.scene, self.selected);
        for id in self.selection() {
            viewport::draw_selection(ui, &self.scene, &self.project, &mut self.bounds, id);
        }
        let before = self.selected.map(|id| self.scene.world_matrix(id));
        let on_gizmo = match self.selected {
            Some(id) => viewport::gizmo(ui, &mut self.scene, id, self.tool, &mut self.gizmo, viewport_rect),
            None => false,
        };
        //what the gizmo did to the main one happens to the rest of the selection too
        if let (Some(id), Some(before)) = (self.selected, before) {
            let after = self.scene.world_matrix(id);
            if after != before && !self.also_selected.is_empty() {
                self.move_others(after * before.inverse());
            }
        }
        let alt = ui.e.key_held(Key::LEFT_ALT) || ui.e.key_held(Key::RIGHT_ALT);
        if self.painting() || self.painter.stroking() {
            let free = self.ui_free(ui);
            let mut painter = std::mem::take(&mut self.painter);
            painter.view(ui, &mut self.scene, &mut self.sync, &self.project, viewport_rect, free);
            for e in painter.errors.drain(..) {
                self.log(Level::Error, e);
            }
            self.painter = painter;
        } else if !on_gizmo && !alt && ui.pressed(viewport_rect) && self.ui_free(ui) {
            self.select_box = Some(ui.mouse);
        }
        if let Some(start) = self.select_box {
            let r = Rect::new(start.x.min(ui.mouse.x), start.y.min(ui.mouse.y), (start.x - ui.mouse.x).abs(), (start.y - ui.mouse.y).abs());
            let dragged = r.w > 4.0 || r.h > 4.0;
            if ui.e.mouse_held(MouseButton::Left) {
                if dragged {
                    ui.rect(r, theme::ACCENT.with_w(0.15));
                    ui.outline(r, theme::ACCENT.with_w(0.9));
                }
            } else {
                self.select_box = None;
                if dragged {
                    let found = viewport::in_box(ui.e, &self.scene, &self.project, &mut self.bounds, r);
                    self.select_many(found, ui.shift());
                } else {
                    let ground = self.ground_at(ui.e, start);
                    let hit = viewport::pick(ui.e, &self.scene, &self.project, &mut self.bounds, start, self.selected, ground);
                    self.click_select(hit, ui.shift());
                }
            }
        }
        if self.viewport_focused {
            ui.outline(viewport_rect, theme::ACCENT.with_w(0.7));
        }
    }

    /// Whether the terrain painter has the scene view.
    pub fn painting(&self) -> bool {
        self.tool == Tool::Paint && self.play.is_none() && self.mode() == Mode::ThreeD
    }

    /// How far off the terrain is under a point of the window.
    pub fn ground_at(&mut self, engine: &Engine, point: Vec2) -> Option<f32> {
        let (origin, dir) = engine.screen_ray(point);
        self.painter.hit(&self.scene, &self.project, origin, dir.normalize_or(Vec3::NEG_Z)).map(|h| h.distance)
    }

    fn ui_free(&self, ui: &Ui) -> bool {
        !ui.mouse_over_ui() && ui.s.popup.is_none()
    }

    /// The selected objects, everything under them included, as clipboard text.
    pub fn copy_selected(&self) -> Option<String> {
        let tops = self.selection_tops();
        if tops.is_empty() {
            return None;
        }
        let entities: Vec<&Entity> = self.scene.entities.iter().filter(|e| tops.iter().any(|&t| self.scene.is_descendant(e.id, t))).collect();
        let copied = serde_json::json!({ "scene": self.scene_path.to_string_lossy(), "entities": entities });
        Some(format!("{OBJECTS_MARK}{copied}"))
    }

    /// Adds copied objects (clipboard text from `copy_selected`) to the scene and selects them.
    /// They go under the same parent as the ones they were copied from (when that's in this
    /// scene), or `into` the selected object.
    pub fn paste(&mut self, text: &str, into: bool) -> Result<(), String> {
        if self.play.is_some() {
            return Err("Stop playing to paste objects".into());
        }
        let Some(json) = text.strip_prefix(OBJECTS_MARK) else { return Ok(()) };
        let copied: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("Couldn't paste: {e}"))?;
        let same_scene = copied["scene"].as_str() == Some(&*self.scene_path.to_string_lossy());
        let entities: Vec<Entity> = serde_json::from_value(copied["entities"].clone()).map_err(|e| format!("Couldn't paste: {e}"))?;
        let copied_ids: std::collections::HashSet<EntityId> = entities.iter().map(|e| e.id).collect();
        let target = if into { self.selected } else { None };
        //where the copied tops were in the world, while the originals are still here to ask
        let worlds: HashMap<EntityId, Mat4> = entities.iter().map(|e| {
            let world = if same_scene && self.scene.get(e.id).is_some() { self.scene.world_matrix(e.id) } else { e.transform.matrix() };
            (e.id, world)
        }).collect();
        let mut new_ids = HashMap::new();
        let mut tops = Vec::new();
        for e in &entities {
            let mut copy = e.clone();
            copy.parent = None;
            let id = self.scene.add(copy);
            new_ids.insert(e.id, id);
        }
        for e in &entities {
            let id = new_ids[&e.id];
            let parent = match e.parent {
                Some(p) if copied_ids.contains(&p) => Some(new_ids[&p]),
                _ => {
                    tops.push(id);
                    match target {
                        Some(t) => Some(t),
                        None if same_scene => e.parent.filter(|&p| self.scene.get(p).is_some()),
                        None => None,
                    }
                }
            };
            if let Some(entity) = self.scene.get_mut(id) {
                entity.parent = parent;
            }
            //pasted inside something, it keeps where it was in the world
            if into && tops.last() == Some(&id) {
                if let Some(t) = target {
                    let world = worlds[&e.id];
                    let local = self.scene.world_matrix(t).inverse() * world;
                    if let Some(entity) = self.scene.get_mut(id) {
                        if local.is_finite() {
                            entity.transform.set_from_matrix(local);
                        }
                    }
                }
            }
        }
        if !tops.is_empty() {
            self.selected = Some(tops.remove(0));
            self.also_selected = tops;
            self.lighting_selected = false;
        }
        Ok(())
    }

    /// Everything selected, the main one first.
    pub fn selection(&self) -> Vec<EntityId> {
        self.selected.into_iter().chain(self.also_selected.iter().copied()).collect()
    }

    pub fn is_selected(&self, id: EntityId) -> bool {
        self.selected == Some(id) || self.also_selected.contains(&id)
    }

    /// Selects one thing, or nothing.
    pub fn select(&mut self, id: Option<EntityId>) {
        self.selected = id;
        self.also_selected.clear();
        self.lighting_selected = false;
    }

    /// A click on one thing: it alone is selected, or with Shift it's added to (or taken out of) the selection.
    pub fn click_select(&mut self, hit: Option<EntityId>, shift: bool) {
        if !shift {
            return self.select(hit);
        }
        let Some(hit) = hit else { return };
        if self.selected == Some(hit) {
            //taking the main one out: the next one becomes the main one
            self.selected = if self.also_selected.is_empty() { None } else { Some(self.also_selected.remove(0)) };
        } else if let Some(i) = self.also_selected.iter().position(|&id| id == hit) {
            self.also_selected.remove(i);
        } else {
            self.also_selected.extend(self.selected.replace(hit));
        }
    }

    /// Selects what a drag box went round (adding to the selection with Shift).
    pub fn select_many(&mut self, found: Vec<EntityId>, shift: bool) {
        if !shift {
            self.select(None);
        }
        for id in found {
            if self.is_selected(id) {
                continue;
            }
            match self.selected {
                None => self.selected = Some(id),
                Some(_) => self.also_selected.push(id),
            }
        }
        self.lighting_selected = false;
    }

    /// Moves the rest of the selection the way the main one moved (`delta` is in world space).
    /// Things under another selected thing already move with it.
    pub fn move_others(&mut self, delta: Mat4) {
        let all = self.selection();
        let others: Vec<EntityId> = self.also_selected.iter().copied().filter(|&id| !all.iter().any(|&a| a != id && self.scene.is_descendant(id, a))).collect();
        for id in others {
            let world = delta * self.scene.world_matrix(id);
            let local = self.scene.parent_matrix(id).inverse() * world;
            if let Some(e) = self.scene.get_mut(id) {
                if local.is_finite() {
                    e.transform.set_from_matrix(local);
                }
            }
        }
    }

    /// The selected things without any that are under another selected thing
    /// (deleting or copying a parent already takes its children along).
    pub fn selection_tops(&self) -> Vec<EntityId> {
        let all = self.selection();
        all.iter().copied().filter(|&id| !all.iter().any(|&a| a != id && self.scene.is_descendant(id, a))).collect()
    }

    fn shortcuts(&mut self, ui: &mut Ui) {
        //(a stroke's files are only there once it's done: no saving or playing in the middle)
        if ui.s.typing() || self.painter.stroking() {
            return;
        }
        let (m, shift) = (ui.modifier(), ui.shift());
        let key = |k: Key| ui.e.key_pressed(k);
        if key(Key::F5) || (m && key(Key::P)) {
            let stop = if key(Key::F5) { shift } else { self.play.is_some() };
            if stop { self.stop_play() } else { self.play_or_resume() }
            return;
        }
        if self.play.is_some() {
            return;
        }
        if m {
            self.command_key(ui.e, shift);
            return;
        }
        if ui.e.mouse_held(MouseButton::Right) {
            return; //(flying)
        }
        for (number, tool) in [(Key::NUM_1, Tool::Select), (Key::NUM_2, Tool::Move), (Key::NUM_3, Tool::Scale), (Key::NUM_4, Tool::Rotate), (Key::NUM_5, Tool::Paint)] {
            if key(number) {
                self.tool = tool;
            }
        }
        if self.painting() {
            let change = if key(Key::LEFT_BRACKET) { 0.8 } else if key(Key::RIGHT_BRACKET) { 1.25 } else { 1.0 };
            self.painter.size = (self.painter.size * change).clamp(crate::terrain_paint::MIN_SIZE, crate::terrain_paint::MAX_SIZE);
        }
        if key(Key::F) {
            self.frame_selected();
        } else if key(Key::DELETE) || key(Key::BACKSPACE) {
            match self.browser.selected.clone().filter(|_| self.browser_hovered) {
                Some(file) => self.window = Some(Window::Trash(file)),
                None if self.browser_hovered => {}
                None => self.delete_selected(),
            }
        } else if key(Key::ESCAPE) && ui.s.popup.is_none() {
            self.select(None);
        }
    }

    /// Shortcuts with Cmd (Ctrl elsewhere). Copy, cut and paste mean files while the mouse is
    /// over the Asset Manager, and objects otherwise.
    fn command_key(&mut self, engine: &Engine, shift: bool) {
        let key = |k: Key| engine.key_pressed(k);
        if key(Key::COMMA) {
            self.window = Some(Window::Settings);
        } else if key(Key::S) {
            self.save(engine);
        } else if key(Key::Y) || (key(Key::Z) && shift) {
            self.redo();
        } else if key(Key::Z) {
            self.undo();
        } else if key(Key::D) {
            self.duplicate_selected();
        } else if key(Key::G) {
            self.group();
        } else if key(Key::U) {
            self.ungroup();
        } else if key(Key::C) || key(Key::X) {
            let cut = key(Key::X);
            if !self.browser_hovered {
                self.copy(engine, cut);
            } else if let Some(file) = &self.browser.selected {
                let mark = if cut { FILE_CUT } else { FILE_COPY };
                engine.set_clipboard_text(&format!("{mark}{file}"));
            }
        } else if key(Key::V) {
            let text = engine.clipboard_text();
            if self.browser_hovered && (text.starts_with(FILE_COPY) || text.starts_with(FILE_CUT)) {
                self.paste_file(engine, &text);
            } else {
                self.paste_clipboard(engine, shift);
            }
        } else if key(Key::A) && !self.browser_hovered {
            let everything = self.scene.entities.iter().filter(|e| !crate::terrain::is_terrain(e)).map(|e| e.id).collect();
            self.select_many(everything, false);
        }
    }

    // ---- editing ----

    /// Every change to the scene becomes one undo step once the mouse/keyboard is let go,
    /// so a whole drag or a typed value undoes in one go.
    fn track_undo(&mut self) {
        if self.play.is_some() || self.ui.busy() || self.gizmo.is_some() || self.explorer.drag.is_some() || self.painter.stroking() {
            return;
        }
        //nothing touched the scene since it was last looked at: nothing to compare
        if self.scene.revision.0 == self.last_seen {
            return;
        }
        self.last_seen = self.scene.revision.0;
        let change = self.scene.diff_back_to(&self.last);
        if !change.is_empty() {
            self.dirty = true;
            //`last` catches up by taking just the changed entities, not a copy of everything
            let forward = Change {
                entities: change.entities.iter().map(|(id, _)| (*id, self.scene.get(*id).cloned())).collect(),
                settings: change.settings.as_ref().map(|_| self.scene.settings.clone()),
                next_id: self.scene.next_id,
            };
            self.last.apply_change(forward);
            self.undo.push(change);
            if self.undo.len() > 200 {
                self.undo.remove(0);
            }
            self.redo.clear();
        }
    }

    pub fn undo(&mut self) {
        if let Some(change) = self.undo.pop() {
            self.redo.push(self.scene.apply_change(change.clone()));
            self.last.apply_change(change);
            self.dirty = self.has_unsaved_changes();
        }
    }

    pub fn redo(&mut self) {
        if let Some(change) = self.redo.pop() {
            self.undo.push(self.scene.apply_change(change.clone()));
            self.last.apply_change(change);
            self.dirty = self.has_unsaved_changes();
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Adds an entity in front of the camera (or at the centre of the 2D view) and selects it.
    pub fn add_entity(&mut self, mut entity: Entity) -> EntityId {
        let mode = self.mode();
        let cam = self.cam();
        let at = match mode {
            Mode::ThreeD => {
                let p = cam.pivot;
                Vec3::new(p.x.round(), p.y.max(0.0).round(), p.z.round())
            }
            Mode::TwoD => Vec3::new(cam.pivot.x.round(), cam.pivot.y.round(), 0.0),
        };
        if entity.light.is_none() || entity.light.as_ref().is_some_and(|l| l.kind != crate::scene::LightKind::Directional) {
            entity.transform.position += at;
        }
        if mode == Mode::TwoD && entity.shape != crate::scene::Shape::None {
            entity.material.shading = crate::scene::Shading::Unlit;
        }
        let id = self.scene.add(entity);
        self.select(Some(id));
        id
    }

    pub fn duplicate_selected(&mut self) {
        let mut copies = Vec::new();
        for id in self.selection_tops() {
            if let Some(copy) = self.scene.duplicate(id) {
                if let Some(e) = self.scene.get_mut(copy) {
                    let name = e.name.trim_end_matches(" (copy)").to_string();
                    e.name = name;
                }
                copies.push(copy);
            }
        }
        if !copies.is_empty() {
            self.selected = Some(copies.remove(0));
            self.also_selected = copies;
        }
    }

    pub fn delete_selected(&mut self) {
        for id in self.selection_tops() {
            self.scene.remove(id);
        }
        self.select(None);
    }

    pub fn frame_selected(&mut self) {
        let ids = self.selection();
        if ids.is_empty() {
            return;
        }
        //a box round everything selected
        let (mut min, mut max) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for &id in &ids {
            let (scale, _, position) = self.scene.world_matrix(id).to_scale_rotation_translation();
            let r = scale.abs().max_element().max(0.5) * 0.5;
            min = min.min(position - Vec3::splat(r));
            max = max.max(position + Vec3::splat(r));
        }
        let radius = ((max - min).length() * 0.5).max(0.5);
        self.cam().frame((min + max) * 0.5, radius);
    }

    // ---- files ----

    pub fn save(&mut self, engine: &Engine) {
        if self.save_now() {
            let name = self.relative(&self.scene_path);
            self.flash(engine, format!("Saved {name}"));
        }
    }

    /// Saves the open scene. (Exporting and publishing do too, so the build, the hub's copy and
    /// the project are the same bytes, and their fingerprints match.)
    pub fn save_now(&mut self) -> bool {
        if self.play.is_some() {
            self.log(Level::Warning, "Stop playing to save the scene");
            return false;
        }
        match save_scene(&self.scene_path, &self.scene) {
            Ok(()) => {
                self.saved = self.scene.clone();
                self.dirty = false;
                true
            }
            Err(e) => {
                self.log(Level::Error, e);
                false
            }
        }
    }

    pub fn open_scene(&mut self, path: PathBuf) {
        if self.play.is_some() {
            self.log(Level::Warning, "Stop playing to open another scene");
            return;
        }
        match load_scene(&path) {
            Ok(mut scene) => {
                if self.has_unsaved_changes() {
                    self.log(Level::Warning, "The scene you left had unsaved changes (they're gone now; Cmd/Ctrl+Z won't bring them back)");
                }
                //every scene in a project is 2D or 3D, as the project settings say
                scene.settings.mode = self.settings.mode;
                self.show_scene(scene);
                self.scene_path = path;
            }
            Err(e) => self.log(Level::Error, e),
        }
    }

    /// Starts editing `scene`, as it is on disk.
    fn show_scene(&mut self, scene: Scene) {
        self.saved = scene.clone();
        self.last = scene.clone();
        self.explorer = explorer::Explorer::opened(&scene);
        self.scene = scene;
        self.painter.reset();
        self.dirty = false;
        self.undo.clear();
        self.redo.clear();
        self.select(None);
    }

    // ---- play mode ----

    /// Plays, carries on after a pause, or (already playing) does nothing.
    pub fn play_or_resume(&mut self) {
        match &mut self.play {
            Some(play) => play.paused = false,
            None if self.compiling.is_none() => self.start_play(),
            None => {}
        }
    }

    pub fn toggle_pause(&mut self) {
        if let Some(play) = &mut self.play {
            play.paused = !play.paused;
        }
    }

    fn start_play(&mut self) {
        let rust = scripting::rust::used(&self.scene);
        if rust.is_empty() {
            self.begin(None);
        } else {
            self.log(Level::Info, "Compiling Rust scripts...");
            self.compiling = Some((scripting::rust::build(&self.project, rust.clone()), rust));
        }
    }

    fn poll_compile(&mut self, engine: &Engine) {
        let Some(result) = self.compiling.as_ref().and_then(|(receiver, _)| receiver.try_recv().ok()) else { return };
        let (_, scripts) = self.compiling.take().unwrap();
        match result.and_then(|library| RustScripts::open(&library, &scripts)) {
            Ok(rust) => self.begin(Some(rust)),
            Err(e) => {
                self.log(Level::Error, e);
                self.flash(engine, "Rust scripts didn't compile; see the Output");
            }
        }
    }

    fn begin(&mut self, rust: Option<RustScripts>) {
        self.gizmo = None;
        self.view_tab = ViewTab::Game;
        self.viewport_focused = true;
        self.log(Level::Info, "Playing");
        self.menu = Menu::new(&self.settings.name);
        self.play = Some(Play::start(self.scene.clone(), self.project.clone(), rust, None));
    }

    pub fn stop_play(&mut self) {
        self.compiling = None;
        if self.play.take().is_some() {
            self.view_tab = ViewTab::Scene;
            self.stopped = true;
            self.log(Level::Info, "Stopped");
        }
    }

    // ---- exporting ----

    pub fn open_export(&mut self) {
        self.export.show(&self.project, &self.settings);
        self.window = Some(Window::Export);
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    /// Draws the editor to PNGs in EDITOR_OUT, with no window, to check how it looks:
    /// EDITOR_PROJECT open with EDITOR_SELECT selected, then each tab, window and the start screen.
    #[test]
    #[ignore]
    fn pictures() {
        let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("no {name}"));
        let out = PathBuf::from(var("EDITOR_OUT"));
        // Safety: this test is run alone; it keeps the user's own settings out of it
        unsafe { std::env::set_var("HOME", out.join("home")) };
        let mut engine = Engine::offscreen(1600, 960, Vec4::splat(0.25)).unwrap();
        let mut ed = Editor::new(&mut engine, None).unwrap();
        let mut take = |ed: &mut Editor, name: &str| {
            for _ in 0..30 {
                ed.frame(&mut engine, 0.016);
                engine.picture(&out.join("part.png").to_string_lossy(), 1).unwrap();
            }
            std::fs::rename(out.join("part.png"), out.join(format!("{name}.png"))).unwrap();
        };
        take(&mut ed, "start");
        ed.open_project(var("EDITOR_PROJECT").into()).unwrap();
        let pass = crate::shop::Product { id: 12345678, name: "VIP".into(), description: "Twice the coins".into(), pass: true, robux: Some(400), earns: 106.4, on_sale: true, ..Default::default() };
        ed.monetize.products = vec![pass.clone(), crate::shop::Product { id: 1, name: "100 Coins".into(), pass: false, robux: None, ..pass }];
        let selected = ed.scene.find_by_name(&var("EDITOR_SELECT"));
        ed.select(selected);
        ed.tool = Tool::Move;
        ed.frame_selected();
        take(&mut ed, "home");
        ed.ribbon = toolbar::Tab::Model;
        ed.tool = Tool::Paint;
        take(&mut ed, "model");
        ed.ribbon = toolbar::Tab::View;
        ed.tool = Tool::Select;
        ed.select(None);
        ed.lighting_selected = true;
        ed.layout.assets = false;
        take(&mut ed, "view");
        ed.layout.assets = true;
        for (window, name) in [(Window::Settings, "settings"), (Window::Online, "online"), (Window::Shop, "shop"), (Window::Trash("a.png".into()), "ask")] {
            ed.window = Some(window);
            take(&mut ed, name);
        }
        ed.window = Some(Window::Online);
        ed.online.pretend(false);
        take(&mut ed, "signed in");
        ed.online.pretend(true);
        take(&mut ed, "numbers");
        ed.open_export();
        take(&mut ed, "export");
        ed.window = None;
        ed.ribbon = toolbar::Tab::Test;
        ed.play_or_resume();
        take(&mut ed, "play");
        ed.menu.toggle();
        take(&mut ed, "menu");
        ed.menu.toggle();
        let shop = &mut ed.play.as_mut().unwrap().world.shop;
        shop.products = vec![crate::shop::Product { id: 1, name: "VIP".into(), description: "Twice the coins".into(), pass: true, earns: 106.0, on_sale: true, ..Default::default() }];
        shop.offers.push((1, 1));
        take(&mut ed, "offer");
        let world = &mut ed.play.as_mut().unwrap().world;
        (world.shop.pretend, world.shop.hub) = (false, Some(("https://hub.example".into(), "ana.game".into())));
        take(&mut ed, "sign in");
        for line in &ed.console {
            println!("{}", line.text);
        }
    }

    /// The mouse works the editor: menus, tools, tabs, panel edges and the Explorer.
    #[test]
    #[ignore]
    fn clicks() {
        let home = std::env::temp_dir().join(format!("mobius-clicks-{}", std::process::id()));
        // Safety: this test is run alone; it keeps the user's own settings out of it
        unsafe { std::env::set_var("HOME", &home) };
        let mut engine = Engine::offscreen(1600, 960, Vec4::splat(0.25)).unwrap();
        let mut ed = Editor::new(&mut engine, None).unwrap();
        ed.open_project(home.join("Game")).unwrap();
        let mut drag = |ed: &mut Editor, from: Vec2, to: Vec2| {
            for (at, held) in [(from, false), (from, true), (from.lerp(to, 0.5), true), (to, true), (to, false), (to, false)] {
                engine.set_mouse(at, held);
                ed.frame(&mut engine, 0.016);
                engine.picture(&home.join("part.png").to_string_lossy(), 1).unwrap();
            }
        };
        let mut click = |ed: &mut Editor, x: f32, y: f32| drag(ed, Vec2::new(x, y), Vec2::new(x, y));

        click(&mut ed, 82.0, 58.0);
        assert!(ed.tool == Tool::Move);
        click(&mut ed, 154.0, 16.0);
        assert!(ed.ribbon == toolbar::Tab::Model);
        let before = ed.scene.entities.len();
        click(&mut ed, 302.0, 58.0);
        assert_eq!(ed.scene.entities.len(), before + 1, "Block puts a block in");
        assert!(ed.selected.is_some() && ed.can_undo());
        click(&mut ed, 840.0, 16.0);
        assert_eq!(ed.scene.entities.len(), before, "Undo takes it out");
        //the first object in the Explorer, under Lighting
        click(&mut ed, 1400.0, 194.0);
        assert!(ed.selected.is_some(), "a row selects its object");
        //File > Game Settings, then its x
        click(&mut ed, 30.0, 16.0);
        click(&mut ed, 60.0, 34.0 + 4.5 * 22.0);
        assert!(matches!(ed.window, Some(Window::Settings)));
        click(&mut ed, 1027.0, 211.0);
        assert!(ed.window.is_none());
        //the Asset Manager's x, and back from View
        click(&mut ed, 257.0, 118.0);
        assert!(!ed.layout.assets);
        click(&mut ed, 278.0, 16.0);
        click(&mut ed, 173.0, 58.0);
        assert!(ed.layout.assets);
        let right = ed.layout.right;
        drag(&mut ed, Vec2::new(1278.0, 500.0), Vec2::new(1178.0, 500.0));
        assert!((ed.layout.right - right - 100.0).abs() < 3.0, "the side panels widen: {right} to {}", ed.layout.right);
        let mut click = |ed: &mut Editor, x: f32, y: f32| drag(ed, Vec2::new(x, y), Vec2::new(x, y));
        click(&mut ed, 742.0, 16.0);
        assert!(ed.play.is_some() && ed.view_tab == ViewTab::Game);
        //the game's menu, by its button, then by Resume
        click(&mut ed, 306.0, 159.0);
        assert!(ed.menu.open);
        click(&mut ed, 1000.0, 668.0);
        assert!(!ed.menu.open);
        click(&mut ed, 770.0, 16.0);
        assert!(ed.play.as_ref().unwrap().paused);
        click(&mut ed, 798.0, 16.0);
        assert!(ed.play.is_none() && ed.view_tab == ViewTab::Scene);
        std::fs::remove_dir_all(&home).unwrap();
    }
}
