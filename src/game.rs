//! A game as it plays: in the editor's Game view (`Play`), and as a program of its own (`run`),
//! which is all an exported game is.

use std::path::{Path, PathBuf};

use glam::{Vec2, Vec4};
use mobius_game_engine::{Engine, FontId, Key, MouseButton, Rect};

use crate::character::{Character, Controls};
use crate::menu::Menu;
use crate::netplay::Session;
use crate::online::{self, Login};
use crate::particles::Particles;
use crate::project::ProjectSettings;
use crate::scene::{load_scene, Mode, Scene};
use crate::scripting::rust::{self, RustScripts};
use crate::scripting::{self, net, Input, Level, Log, Scripts, World};
use crate::sync::{self, Sync};
use crate::ui::{Ui, UiState};
use crate::viewport::EditorCamera;

pub struct Play {
    pub world: World,
    scripts: Scripts,
    pub paused: bool,
    /// Play one frame, then pause again.
    pub step: bool,
    /// Imported Roblox places get a player character.
    character: Option<Character>,
    /// A Roblox place's server (in this process or another machine's) and the link to it:
    /// `world` is then this machine's client's (see `scripting::host`, `netplay`).
    session: Option<Session>,
    /// The character has the mouse hidden, for turning the camera.
    pub mouse_locked: bool,
    mouse_hidden: bool,
    /// Hides what asks for money outside the game's shop.
    filter: crate::guard::Filter,
    /// It's just gone to another place: the old one's particles have to go.
    moved: bool,
}

impl Play {
    /// Starts `scene`. A Roblox place runs as a server and a client: the server is in this
    /// process, or another machine's when there's an address to join (MOBIUS_JOIN, `--join`).
    /// `sent`: where in the game a server sent this player (they were playing already).
    pub fn start(scene: Scene, project: PathBuf, rust: Option<RustScripts>, sent: Option<net::Destination>) -> Play {
        let mut world = World::new(scene, project);
        let roblox = cfg!(feature = "roblox") && scripting::rbx::wanted(&world.scene);
        let session = if roblox { connect(&mut world, rust.clone(), sent) } else { None };
        let figure = world.me().map(|p| p.model);
        let character = (figure.is_some() || (roblox && Character::wanted(&world.scene))).then(|| Character::spawn(&mut world.scene, figure));
        if let Some(character) = &character {
            let state = character.player_state();
            match world.me_mut() {
                //the server made this player's figure: the character controller moves it
                Some(me) => (me.position, me.spawn) = (state.position, state.spawn),
                None => world.players.push(state),
            }
        }
        let scripts = if session.is_some() { Scripts::for_side(net::Side::Client) } else { Scripts::default() };
        Play { world, scripts: scripts.with_rust(rust), paused: false, step: false, character, session, mouse_locked: false, mouse_hidden: false, filter: Default::default(), moved: false }
    }

    /// A server sent this player to another place of the game, or another server of it.
    fn travel(&mut self, engine: &mut Engine, sounds: &mut crate::sounds::Sounds, to: net::Destination) -> Result<(), String> {
        let project = self.world.project.clone();
        let place = if to.place.is_empty() { start_scene(&project) } else { project.join(&to.place) };
        let scene = load_scene(&place)?;
        let rust = rust_scripts(&project, &scene)?;
        self.session = None; //(leaves the old server, which saves what it has to)
        sounds.stop_all(engine);
        engine.set_mouse_locked(false);
        engine.show_cursor(true);
        *self = Play { moved: true, ..Play::start(scene, project, rust, Some(to)) };
        Ok(())
    }

    /// Runs the game one frame. `input`: the part of the window it's shown in, when it should get
    /// the keyboard and mouse.
    pub fn frame(&mut self, engine: &mut Engine, sounds: &mut crate::sounds::Sounds, dt: f32, input: Option<Rect>) {
        if let Some(to) = self.world.goes.take() && let Err(e) = self.travel(engine, sounds, to) {
            self.world.ended = Some(format!("Couldn't go there: {e}"));
        }
        if (!self.paused || self.step) && self.world.ended.is_none() {
            self.step = false;
            self.run(engine, sounds, dt, input);
        }
        //the character's camera hides the mouse while it turns (always, in first person), and
        //scripts can hold it still (MouseBehavior) or hide it
        let asked = &mut self.world.asked;
        let turns = |c: &Character| c.first_person() || c.shift_locked || engine.mouse_held(MouseButton::Right);
        let mine = input.is_some() && !self.paused && self.world.ended.is_none();
        let turning = mine && !asked.typing && (asked.mouse_lock > 0 || self.character.as_ref().is_some_and(turns));
        if let Some(text) = asked.copy.take() {
            engine.set_clipboard_text(&text);
        }
        for (pad, large, small) in asked.rumble.drain(..) {
            engine.rumble(pad, large, small, 0.5);
        }
        if (mine && asked.mouse_hidden) != self.mouse_hidden {
            self.mouse_hidden = !self.mouse_hidden;
            engine.show_cursor(!self.mouse_hidden);
        }
        if turning != self.mouse_locked {
            engine.set_mouse_locked(turning);
            self.mouse_locked = turning;
        }
    }

    fn run(&mut self, engine: &mut Engine, sounds: &mut crate::sounds::Sounds, dt: f32, input: Option<Rect>) {
        let world = &mut self.world;
        let step = dt.min(0.1);
        let view = view_size(engine);
        world.input = match input {
            Some(view) => Input::read(engine, view.min(), Vec2::new(view.w, view.h)),
            //(its GUI is still laid out for the size it's shown at)
            None => Input::unused(view),
        };
        if world.asked.mouse_lock == 1 {
            world.input.mouse = world.input.view / 2.0;
        }
        world.time += dt;
        world.camera = crate::gui::camera_info(engine, view);
        if cfg!(feature = "roblox") && let Some(session) = &mut self.session {
            let said = session.before(world, step);
            world.logs.extend(said.into_iter().map(|text| Log { level: Level::Info, text }));
        }
        crate::timing::mark("net in");
        self.scripts.before_physics(world, step);
        crate::timing::mark("scripts");
        if cfg!(feature = "roblox") && let Some(character) = &mut self.character {
            let shift = engine.key_pressed(Key::LEFT_SHIFT) || engine.key_pressed(Key::RIGHT_SHIFT);
            character.shift_locked = world.choices.shift_lock && (character.shift_locked != (shift && input.is_some()));
            let turning = character.first_person() || character.shift_locked;
            let mut controls = Controls::read(&world.input, &world.asked, turning, dt);
            (world.asked.look, world.asked.zoom) = (Vec2::ZERO, 0.0);
            if world.gui_mouse {
                controls.zoom = 0.0;
            }
            controls.look *= world.choices.sensitivity * Vec2::new(1.0, if world.choices.invert { -1.0 } else { 1.0 });
            character.zoom_limits = crate::character::zoom_limits(&world.scene, world.me().and_then(|p| p.player));
            world.tend_ground();
            character.water = world.ground.as_ref().map(|g| g.grid.clone());
            let changed = std::mem::take(&mut world.changed);
            character.sync_colliders(&world.scene, &changed);
            crate::timing::mark("colliders");
            character.scripted_camera = world.camera_scripted;
            character.watching = world.camera_subject;
            character.push_loose(&mut world.pushes);
            let me = world.players.iter_mut().find(|p| p.mine);
            character.update(&mut world.scene, controls, dt, me);
            if self.session.is_none() {
                crate::walkers::step(world, step);
            }
            crate::animation::step(world, step, true);
            character.carry(&mut world.scene);
            character.sync_physics(&world.physics_owned, &mut world.physics_parts, &mut world.physics_moved);
            character.read_motion(&mut world.velocities);
            crate::timing::mark("character");
        }
        //(cameras that follow things are placed now they've moved, as on Roblox)
        self.scripts.after_physics(world, step);
        crate::timing::mark("scripts after");
        self.filter_gui();
        let world = &mut self.world;
        sounds.update(engine, world);
        crate::timing::mark("sounds");
        if cfg!(feature = "roblox") && let Some(session) = &mut self.session {
            session.after(world, dt);
        }
        crate::timing::mark("net out");
    }

    fn filter_gui(&mut self) {
        let world = &mut self.world;
        for cmd in &mut world.gui {
            let crate::gui_cmds::Cmd::Text { text, .. } = cmd else { continue };
            let Some(was) = self.filter.hide(text) else { continue };
            let said = format!("Hidden, as it asks for payments outside the game's shop: \"{was}\"");
            world.logs.push(Log { level: Level::Warning, text: said.clone() });
            //(the hub's admins hear of it)
            if let Some((hub, game)) = &world.shop.hub && let Some(login) = Login::saved().filter(|l| l.hub == *hub) {
                online::ask_later(&login, "POST", "reports", serde_json::json!({ "game": game, "why": said }));
            }
        }
    }

    /// Gives the particles what scripts asked of them this frame.
    pub fn hand_over(&mut self, engine: &mut Engine, particles: &mut Particles) {
        if std::mem::take(&mut self.moved) {
            particles.clear(engine);
        }
        particles.bursts.append(&mut self.world.particle_bursts);
        particles.changes.extend(self.world.particle_changes.drain(..));
    }

    /// The camera is in (or right behind) the character's head.
    pub fn close_up(&self) -> bool {
        self.character.as_ref().is_some_and(|c| c.close_up()) && self.world.scene.settings.mode == Mode::ThreeD
    }
}

/// Joins the server there's an address for, or starts one here.
fn connect(world: &mut World, rust: Option<RustScripts>, sent: Option<net::Destination>) -> Option<Session> {
    let name = std::env::var("MOBIUS_NAME").unwrap_or_else(|_| "Player".into());
    if cfg!(feature = "online") && let Some(url) = std::env::var("MOBIUS_JOIN").ok().filter(|j| !j.is_empty()) {
        let joined = online::going(&url, sent.as_ref()).and_then(|url| Session::join(world, &name, &url));
        let (level, text) = match &joined {
            Ok(_) => (Level::Info, format!("Joined {url}")),
            Err(e) if sent.is_some() => {
                world.ended = Some(format!("Couldn't join the server: {e}"));
                return None;
            }
            Err(e) => (Level::Error, format!("Couldn't join the server: {e}. Playing here instead.")),
        };
        world.logs.push(Log { level, text });
        if let Ok(session) = joined {
            world.shop.hub = online::joined(&url);
            return Some(session);
        }
    }
    let to = sent.unwrap_or_default();
    let max_players = ProjectSettings::load(&world.project).max_players;
    world.here = net::Here { place: to.place, server: to.server, private: online::hashed(&to.code), max_players, ..Default::default() };
    let port = std::env::var("MOBIUS_HOST").ok().and_then(|p| p.parse().ok());
    match Session::host(world, &name, port, rust) {
        Ok(session) => {
            if let Some(port) = session.hosting_port() {
                let text = format!("Others can join this game at ws://<this machine's address>:{port}");
                world.logs.push(Log { level: Level::Info, text });
            }
            Some(session)
        }
        Err(e) => {
            world.logs.push(Log { level: Level::Error, text: format!("Couldn't start the game's server: {e}") });
            None
        }
    }
}

/// The size of the part of the window the game is shown in.
pub fn view_size(engine: &Engine) -> Vec2 {
    engine.view_rect().map_or(engine.window_size(), |r| Vec2::new(r.w, r.h))
}

/// Points the engine's camera where the scene's does. False: the scene has none.
pub fn look_through(engine: &mut Engine, scene: &Scene, close_up: bool) -> bool {
    let Some(camera) = scene.entities.iter().find(|e| e.camera.is_some() && scene.active_in_hierarchy(e.id)) else { return false };
    sync::apply_camera(engine, scene, camera);
    if close_up {
        engine.camera.near = sync::NEAR_FIRST_PERSON;
    }
    true
}

/// Counts frames, twice a second.
#[derive(Default)]
pub struct Fps {
    pub now: f32,
    frames: u32,
    time: f32,
}

impl Fps {
    pub fn count(&mut self, dt: f32) {
        self.frames += 1;
        self.time += dt;
        if self.time >= 0.5 {
            *self = Fps { now: self.frames as f32 / self.time, ..Fps::default() };
        }
    }
}

// ---- a game as a program of its own ----

struct Game {
    project: PathBuf,
    play: Play,
    sync: Sync,
    gui: crate::gui::Gui,
    sounds: crate::sounds::Sounds,
    particles: Particles,
    font: FontId,
    ui: UiState,
    fps: Fps,
    menu: Menu,
}

/// The scene a project's game starts with: an exported game's `game.json` says, else its settings.
pub fn start_scene(project: &Path) -> PathBuf {
    let exported = std::fs::read_to_string(project.join("game.json")).ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|game| game["scene"].as_str().map(String::from));
    project.join(exported.unwrap_or_else(|| ProjectSettings::load(project).start_scene))
}

/// The project's Rust scripts: an exported game has them compiled, else they're compiled now.
fn rust_scripts(project: &Path, scene: &Scene) -> Result<Option<RustScripts>, String> {
    let used = rust::used(scene);
    if used.is_empty() {
        return Ok(None);
    }
    let prebuilt = project.join(".mobius").join("prebuilt").join(rust::library_name());
    let library = if prebuilt.is_file() { prebuilt } else { rust::build(project, used.clone()).recv().map_err(|e| e.to_string())?? };
    RustScripts::open(&library, &used).map(Some)
}

/// Plays a project's game in a window of its own.
pub fn run(project: PathBuf) -> Result<(), String> {
    let name = ProjectSettings::load(&project).name;
    let mut engine = Engine::new(&name, 1600, 960, Vec4::splat(0.25))?;
    engine.show_fps = false;
    engine.show_splash = true;
    crate::terrain::set_project(&project);
    let scene = load_scene(&start_scene(&project))?;
    let rust = rust_scripts(&project, &scene).unwrap_or_else(|e| {
        eprintln!("{e}");
        None
    });
    let menu = Menu::new(&name);
    if menu.choices.fullscreen {
        engine.set_fullscreen(true);
    }
    let mut game = Game {
        play: Play::start(scene, project.clone(), rust, None),
        project,
        sync: Sync::default(),
        gui: Default::default(),
        sounds: Default::default(),
        particles: Particles::default(),
        font: crate::ui::load_font(&mut engine)?,
        ui: UiState::default(),
        fps: Fps::default(),
        menu,
    };
    engine.run(move |engine, dt| game.frame(engine, dt));
    Ok(())
}

impl Game {
    fn frame(&mut self, engine: &mut Engine, dt: f32) {
        crate::timing::begin();
        self.fps.count(dt);
        if engine.key_pressed(Key::ESCAPE) && !self.play.world.asked.typing {
            self.menu.escape(&mut self.play.world);
        }
        self.play.world.choices = self.menu.choices.clone();
        self.play.world.look = self.menu.look;
        let window = engine.window_size();
        let full = Rect::new(0.0, 0.0, window.x, window.y);
        //while the menu is open the game gets no keyboard or mouse (it keeps running, as on Roblox)
        self.play.frame(engine, &mut self.sounds, dt, (!self.menu.busy(engine, full)).then_some(full));
        for line in self.play.world.logs.drain(..) {
            eprintln!("{}", line.text);
        }
        self.play.hand_over(engine, &mut self.particles);
        let scene = &self.play.world.scene;
        if !look_through(engine, scene, self.play.close_up()) {
            EditorCamera::default().apply(engine, scene.settings.mode);
        }
        self.sync.clear_near(engine, &self.project, scene);
        self.sync.streams = true;
        self.sync.apply(engine, &self.project, scene);
        self.menu.graphics(engine, self.fps.now, dt);
        for error in self.sync.errors.drain(..) {
            eprintln!("{error}");
        }
        let camera = crate::gui::camera_info(engine, window);
        let view = crate::particles::View::new(engine, &camera);
        self.particles.update(engine, &self.project, scene, view, dt, engine.time());
        self.sync.little_scenes(engine, &self.project, scene, &self.play.world.gui, &mut self.gui.scenes);
        self.gui.draw(engine, &self.project, scene, full, &self.play.world.gui, self.font);

        let mut state = std::mem::take(&mut self.ui);
        let mut ui = Ui::new(engine, &mut state, self.font);
        if self.menu.show(&mut ui, full, &mut self.play.world, self.fps.now, true) {
            ui.e.quit();
        }
        ui.finish();
        self.ui = state;
    }
}
