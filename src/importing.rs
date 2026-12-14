//! File → Import Roblox Place: runs an import on a thread of its own, so the editor keeps drawing
//! and shows how far it's got.

use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::Instant;

use glam::Vec4;
use mobius_game_engine::{Engine, Rect};

use crate::editor::Editor;
use crate::panels::centered;
use crate::roblox::{Imported, Progress};
use crate::scene::{load_scene, Mode, Scene};
use crate::scripting::Level;
use crate::ui::{theme, Ui, ROW};

pub struct ImportJob {
    name: String,
    progress: Arc<Progress>,
    result: Receiver<Result<Imported, String>>,
    started: Instant,
}

impl ImportJob {
    /// The import's bar over the editor: what it's doing, and how far along it is.
    pub fn draw(&self, ui: &mut Ui) {
        let (fraction, stage) = self.progress.get();
        let seconds = self.started.elapsed().as_secs_f32();
        let r = centered(ui, 460.0, 130.0);
        ui.rect(r, theme::PANEL);
        ui.label(Rect::new(r.x + 18.0, r.y + 14.0, r.w - 36.0, ROW), theme::TEXT, &format!("Importing {}", self.name));
        let bar = Rect::new(r.x + 20.0, r.y + 46.0, r.w - 40.0, 14.0);
        ui.e.ui_rounded_rect(bar, 7.0, theme::FIELD);
        let filled = Rect::new(bar.x, bar.y, (bar.w * fraction).max(14.0), bar.h);
        ui.e.ui_rounded_rect(filled, 7.0, theme::ACCENT);
        //something always moves, so it never looks stuck: the bar, or a glint along it
        let glint = filled.x + (filled.w - 24.0).max(0.0) * (seconds * 0.6).fract();
        ui.e.ui_rounded_rect(Rect::new(glint, bar.y + 2.0, 24.0f32.min(filled.w), bar.h - 4.0), 5.0, Vec4::new(1.0, 1.0, 1.0, 0.25));
        ui.label(Rect::new(bar.x, bar.y + 22.0, bar.w, ROW), theme::TEXT_DIM, &stage);
        ui.label(Rect::new(bar.x, bar.y + 42.0, bar.w, ROW), theme::TEXT, &format!("{:.0}%, {seconds:.0} s", fraction * 100.0));
    }
}

impl Editor {
    /// Asks for a Roblox place file to import (the answer comes in `poll_import`).
    pub fn choose_roblox_place(&mut self) {
        if self.importing.is_none() {
            self.importing = Some(crate::project::pick_roblox_place("Choose a Roblox place (.rbxl or .rbxlx) to import"));
        }
    }

    /// Starts the import of a place that was chosen, and finishes one that's done.
    pub fn poll_import(&mut self, engine: &Engine) {
        if let Some(answer) = self.importing.as_ref().and_then(|r| r.try_recv().ok()) {
            self.importing = None;
            if let Some(place) = answer {
                self.import_roblox(&place);
            }
        }
        self.finish_import(engine);
    }

    /// Whether the game would start in a scene nobody has worked on: it's missing, or holds
    /// just what a new project's template put there.
    fn start_scene_is_template(&self) -> bool {
        let Ok(scene) = load_scene(&self.project.join(&self.settings.start_scene)) else { return true };
        let template = match scene.settings.mode {
            Mode::ThreeD => Scene::new_3d(),
            Mode::TwoD => Scene::new_2d(),
        };
        let outline = |s: &Scene| {
            let mut v: Vec<(String, String)> = s.entities.iter().map(|e| (e.name.clone(), format!("{:?}", e.shape))).collect();
            v.sort();
            v
        };
        outline(&scene) == outline(&template)
    }

    /// Starts importing a Roblox place on another thread; `finish_import` ends it.
    pub fn import_roblox(&mut self, place: &Path) {
        if self.import_job.is_some() {
            self.log(Level::Warning, "An import is already running: wait for it to finish");
            return;
        }
        let name = place.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let progress = Arc::new(Progress::default());
        progress.set(0.0, "Starting");
        let (send, result) = channel();
        let (place, project, shared) = (place.to_path_buf(), self.project.clone(), progress.clone());
        let spawned = std::thread::Builder::new().name("roblox import".into()).spawn(move || {
            //a panic in the importer becomes an error, not a bar stuck forever
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::roblox::import(&place, &project, shared)))
                .unwrap_or_else(|_| Err("the importer crashed (this is a bug in Mobius)".into()));
            let _ = send.send(outcome);
        });
        if let Err(e) = spawned {
            self.log(Level::Error, format!("Couldn't start importing {name}: {e}"));
            return;
        }
        self.log(Level::Info, format!("Importing {name}..."));
        self.import_job = Some(ImportJob { name, progress, result, started: Instant::now() });
    }

    /// Finishes an import that's done: opens its scene and lists what didn't come across.
    fn finish_import(&mut self, engine: &Engine) {
        let Some(job) = &self.import_job else { return };
        let outcome = match job.result.try_recv() {
            Ok(outcome) => outcome,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("the import stopped without saying why".into()),
        };
        let job = self.import_job.take().unwrap();
        let name = job.name;
        let seconds = job.started.elapsed().as_secs_f32();
        match outcome {
            Ok(imported) => {
                self.log(Level::Info, format!("Imported {name} as {} in {seconds:.1} s", imported.scene));
                for note in imported.notes {
                    self.log(Level::Warning, note);
                }
                self.refresh_files();
                if self.start_scene_is_template() {
                    self.settings.start_scene = imported.scene.clone();
                    self.save_settings();
                    self.log(Level::Info, format!("{} is now the scene the exported game starts with (change it in Settings)", imported.scene));
                }
                self.open_scene(self.project.join(&imported.scene));
                self.monetize.find(&self.project, &self.scene);
                for number in crate::roblox::groups(&self.project, &self.scene).iter().map(u64::to_string) {
                    if !self.settings.groups.iter().any(|g| g.number == number) {
                        self.log(Level::Info, format!("Scripts ask about the group {number}: say who's in it in Settings, Groups"));
                        self.settings.groups.push(crate::project::Group { number, ..Default::default() });
                        self.save_settings();
                    }
                }
                self.flash(engine, "Imported the Roblox place; see the Output for what didn't come across");
            }
            Err(e) => {
                self.log(Level::Error, format!("Couldn't import {name}: {e}"));
                self.flash(engine, "Import failed; see the Output");
            }
        }
    }
}
