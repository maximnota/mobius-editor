//! What the editor does with a project's files: listing, making, renaming, copying and opening
//! them, and putting a file dragged from the Asset Manager where it's dropped.

use std::path::{Path, PathBuf};

use glam::Vec3;
use mobius_game_engine::{Engine, MouseButton};

use crate::browser::{file_name, join, parent};
use crate::editor::{Editor, Regions, ViewTab, FILE_COPY, FILE_CUT};
use crate::project::write_file;
use crate::scene::{load_scene, save_scene, Entity, Mode, Scene, Shading, Shape};
use crate::scripting::{Language, Level};
use crate::viewport;

/// The first of `name(1)`, `name(2)`... that isn't in `folder` yet.
pub fn free_name(folder: &Path, name: impl Fn(u32) -> String) -> String {
    (1..).map(name).find(|n| !folder.join(n).exists()).unwrap()
}

/// "name", then "name 2", "name 3"..., with `extension` after it.
pub fn numbered(name: &str, extension: &str) -> impl Fn(u32) -> String {
    move |n| if n == 1 { format!("{name}{extension}") } else { format!("{name} {n}{extension}") }
}

/// A copy's name in `folder`: "x copy.png", "x copy 2.png"...
fn copy_name(folder: &Path, name: &str, is_folder: bool) -> String {
    let (stem, extension) = match name.rfind('.').filter(|&i| i > 0 && !is_folder) {
        Some(dot) => name.split_at(dot),
        None => (name, ""),
    };
    free_name(folder, numbered(&format!("{stem} copy"), extension))
}

/// Every file and folder in a project (relative paths, in order): not hidden ones, nor what builds
/// make.
pub fn list(project: &Path) -> (Vec<String>, Vec<String>) {
    let (mut files, mut folders) = (Vec::new(), Vec::new());
    let mut inside = vec![String::new()];
    while let Some(folder) = inside.pop() {
        for entry in std::fs::read_dir(project.join(&folder)).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name == "build" || name == "target" {
                continue;
            }
            let path = join(&folder, &name);
            if entry.path().is_dir() {
                folders.push(path.clone());
                inside.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files.sort();
    folders.sort();
    (files, folders)
}

impl Editor {
    /// Pastes a file copied (or cut) in the Asset Manager into the folder it shows.
    pub fn paste_file(&mut self, engine: &Engine, text: &str) {
        let (cut, rel) = match text.strip_prefix(FILE_CUT) {
            Some(rel) => (true, rel),
            None => (false, text.strip_prefix(FILE_COPY).unwrap_or(text)),
        };
        let from = self.project.join(rel);
        let folder = self.project.join(&self.browser.folder);
        if !from.exists() {
            self.log(Level::Warning, format!("{rel} isn't there any more"));
            return;
        }
        if from.parent() == Some(folder.as_path()) && cut {
            return; //cut and pasted where it was
        }
        if folder.starts_with(&from) {
            self.log(Level::Warning, "Can't paste a folder inside itself");
            return;
        }
        let name = file_name(rel);
        let taken = folder.join(name).exists();
        let to = folder.join(if taken { copy_name(&folder, name, from.is_dir()) } else { name.to_string() });
        let result = if cut { std::fs::rename(&from, &to).map_err(|e| e.to_string()) } else { copy_all(&from, &to) };
        match result {
            Ok(()) => {
                let shown = self.relative(&to);
                self.browser.selected = Some(shown.clone());
                self.flash(engine, format!("{} {shown}", if cut { "Moved to" } else { "Pasted" }));
                if cut {
                    engine.set_clipboard_text("");
                }
                self.refresh_files();
            }
            Err(e) => self.log(Level::Error, format!("Couldn't paste {rel}: {e}")),
        }
    }

    pub fn relative(&self, path: &Path) -> String {
        path.strip_prefix(&self.project).unwrap_or(path).to_string_lossy().replace('\\', "/")
    }

    /// Looks again at what files and folders the project has.
    pub fn refresh_files(&mut self) {
        (self.files, self.folders) = list(&self.project);
    }

    /// A new scene in `folder`, from the project's 2D or 3D starting scene; gives back its path.
    pub fn new_scene_in(&mut self, folder: &str) -> Option<String> {
        let folder = self.project.join(folder);
        let path = folder.join(free_name(&folder, numbered("New Scene", ".wscene")));
        let scene = if self.settings.mode == Mode::TwoD { Scene::new_2d() } else { Scene::new_3d() };
        match save_scene(&path, &scene) {
            Ok(()) => {
                self.refresh_files();
                Some(self.relative(&path))
            }
            Err(e) => {
                self.log(Level::Error, e);
                None
            }
        }
    }

    /// Renames or moves a file or folder, and fixes every scene that uses it.
    pub fn rename_path(&mut self, from: &str, to: &str) {
        if self.project.join(to).exists() {
            self.log(Level::Error, format!("Can't rename {from}: {to} already exists"));
            return;
        }
        if let Err(e) = std::fs::rename(self.project.join(from), self.project.join(to)) {
            self.log(Level::Error, format!("Couldn't rename {from}: {e}"));
            return;
        }
        let moved = |path: &str| -> Option<String> {
            if path == from {
                Some(to.to_string())
            } else {
                path.strip_prefix(&format!("{from}/")).map(|rest| format!("{to}/{rest}"))
            }
        };
        let fix = |scene: &mut Scene| {
            let mut changed = false;
            for e in scene.entities_mut() {
                for slot in [&mut e.script, &mut e.texture] {
                    if let Some(new) = slot.as_deref().and_then(moved) {
                        *slot = Some(new);
                        changed = true;
                    }
                }
                if let Shape::Model(m) = &mut e.shape {
                    if let Some(new) = moved(m) {
                        *m = new;
                        changed = true;
                    }
                }
            }
            changed
        };
        //other scene files on disk
        let open = self.relative(&self.scene_path);
        for file in self.files_with(&["wscene"]) {
            let file = moved(&file).unwrap_or(file);
            if file == moved(&open).unwrap_or(open.clone()) {
                continue;
            }
            let path = self.project.join(&file);
            if let Ok(mut scene) = load_scene(&path) {
                if fix(&mut scene) {
                    let _ = save_scene(&path, &scene);
                }
            }
        }
        //the open scene: fix it in memory and in what's saved, so it isn't marked changed
        fix(&mut self.scene);
        fix(&mut self.saved);
        fix(&mut self.last);
        if let Some(new) = moved(&open) {
            self.scene_path = self.project.join(new);
        }
        if let Some(new) = moved(&self.settings.start_scene.clone()) {
            self.settings.start_scene = new;
            self.save_settings();
        }
        if self.browser.folder == from || self.browser.folder.starts_with(&format!("{from}/")) {
            self.browser.folder = moved(&self.browser.folder.clone()).unwrap_or_default();
        }
        self.browser.selected = Some(to.to_string());
        self.refresh_files();
    }

    /// A copy next to the original: "name copy.ext".
    pub fn duplicate_path(&mut self, path: &str) {
        let from = self.project.join(path);
        let folder = self.project.join(parent(path));
        let result = copy_all(&from, &folder.join(copy_name(&folder, file_name(path), from.is_dir())));
        if let Err(e) = result {
            self.log(Level::Error, format!("Couldn't copy {path}: {e}"));
        }
        self.refresh_files();
    }

    /// Moves a file or folder to the system's Trash / Recycle Bin.
    pub fn trash_path(&mut self, path: &str) {
        let full = self.project.join(path);
        let ok = if cfg!(target_os = "macos") {
            let script = format!("tell application \"Finder\" to delete POSIX file {:?}", full.to_string_lossy());
            std::process::Command::new("osascript").args(["-e", &script]).output().is_ok_and(|o| o.status.success())
        } else if cfg!(windows) {
            let method = if full.is_dir() { "DeleteDirectory" } else { "DeleteFile" };
            let command = format!("Add-Type -AssemblyName Microsoft.VisualBasic; [Microsoft.VisualBasic.FileIO.FileSystem]::{method}('{}', 'OnlyErrorDialogs', 'SendToRecycleBin')", full.display());
            std::process::Command::new("powershell").args(["-NoProfile", "-Command", &command]).status().is_ok_and(|s| s.success())
        } else {
            std::process::Command::new("gio").arg("trash").arg(&full).status().is_ok_and(|s| s.success())
        };
        if ok {
            self.log(Level::Info, format!("Moved {path} to the Trash"));
        } else {
            self.log(Level::Error, format!("Couldn't move {path} to the Trash"));
        }
        self.refresh_files();
    }

    /// A file dragged from the Asset Manager was let go: put it where it landed.
    pub fn drop_file(&mut self, engine: &Engine, regions: &Regions) {
        let Some((path, _, moving)) = self.browser.drag.clone() else { return };
        if engine.mouse_held(MouseButton::Left) {
            return;
        }
        self.browser.drag = None;
        if !moving {
            return;
        }
        let mouse = engine.mouse_position();
        let lower = path.to_lowercase();
        let in_view = regions.view.contains(mouse) && self.view_tab == ViewTab::Scene;
        let target = if regions.explorer.contains(mouse) {
            self.explorer.hover
        } else if in_view {
            let ground = self.ground_at(engine, mouse);
            viewport::pick(engine, &self.scene, &self.project, &mut self.bounds, mouse, None, ground)
        } else {
            return;
        };
        if lower.ends_with(".wscene") {
            self.open_file(&path);
            return;
        }
        let is_script = Language::of(&path).is_some();
        let (is_texture, is_model) = (lower.ends_with(".png"), lower.ends_with(".obj"));
        match target.and_then(|id| self.scene.get_mut(id)) {
            Some(e) if is_script => e.script = Some(path.clone()),
            Some(e) if is_texture => e.texture = Some(path.clone()),
            Some(e) if is_model => e.shape = Shape::Model(path.clone()),
            _ if is_texture || is_model => {
                //a new object where it was dropped: on the ground in 3D, on the plane in 2D
                let (origin, dir) = engine.screen_ray(mouse);
                let plane = if self.mode() == Mode::TwoD { dir.z } else { dir.y };
                let height = if self.mode() == Mode::TwoD { origin.z } else { origin.y };
                let t = if plane.abs() > 1e-5 { (-height / plane).max(0.0) } else { 5.0 };
                let at = if in_view { origin + dir * t.min(200.0) } else { Vec3::ZERO };
                let name = file_name(&path).rsplit_once('.').map(|(n, _)| n).unwrap_or("Object").to_string();
                let mut e = Entity { name, ..Default::default() };
                if is_texture {
                    e.shape = Shape::Primitive(if self.mode() == Mode::TwoD { "quad" } else { "cube" }.into());
                    e.texture = Some(path.clone());
                    if self.mode() == Mode::TwoD {
                        e.material.shading = Shading::Unlit;
                    }
                } else {
                    e.shape = Shape::Model(path.clone());
                }
                e.transform.position = at;
                let id = self.add_entity(e);
                self.selected = Some(id);
            }
            _ if is_script => self.log(Level::Warning, format!("Drop {path} on an object to give it the script")),
            _ => {}
        }
    }

    pub fn files_with(&self, extensions: &[&str]) -> Vec<String> {
        self.files.iter()
            .filter(|f| extensions.iter().any(|ext| f.to_lowercase().ends_with(&format!(".{ext}"))))
            .cloned()
            .collect()
    }

    /// Writes a new script in `folder` (relative to the project) and returns its path.
    pub fn new_script_in(&mut self, language: Language, name: &str, folder: &str, text: &str) -> Option<String> {
        let dir = self.project.join(folder);
        let _ = std::fs::create_dir_all(&dir);
        let base: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').collect::<String>().to_lowercase();
        let base = if base.is_empty() || base.starts_with(|c: char| c.is_ascii_digit()) { format!("script_{base}") } else { base };
        let extension = language.extension();
        let path = dir.join(free_name(&dir, |n| if n == 1 { format!("{base}.{extension}") } else { format!("{base}{n}.{extension}") }));
        match std::fs::write(&path, text) {
            Ok(()) => {
                self.refresh_files();
                let rel = self.relative(&path);
                self.log(Level::Info, format!("Made {rel}"));
                Some(rel)
            }
            Err(e) => {
                self.log(Level::Error, format!("Couldn't write {}: {e}", path.display()));
                None
            }
        }
    }

    pub fn open_file(&mut self, rel: &str) {
        let path = self.project.join(rel);
        let lower = rel.to_lowercase();
        if lower.ends_with(".rbxl") || lower.ends_with(".rbxlx") {
            self.import_roblox(&path);
            return;
        }
        if rel.ends_with(".wscene") {
            self.open_scene(path);
            return;
        }
        let code = ["py", "luau", "lua", "rs", "txt", "md", "json", "toml"];
        let is_code = path.extension().is_some_and(|x| code.contains(&x.to_string_lossy().to_lowercase().as_str()));
        if is_code {
            self.write_editor_support();
            match open_in_vscode(&self.project, &path) {
                Ok(()) => return,
                Err(e) => self.log(Level::Warning, e),
            }
        }
        if let Err(e) = open_with_system(&path) {
            self.log(Level::Error, e);
        }
    }

    /// Type definitions and VS Code settings, so scripts get completion and no warnings about
    /// the `mobius` API. The type files are refreshed each time; settings are only made once.
    pub fn write_editor_support(&mut self) {
        let types = self.project.join(".mobius").join("types");
        let vscode = self.project.join(".vscode");
        for (name, text) in [
            ("mobius.d.luau", include_str!("scripting/templates/types/mobius.d.luau")),
            ("mobius.pyi", include_str!("scripting/templates/types/mobius.pyi")),
            ("roblox.pyi", include_str!("scripting/templates/types/roblox.pyi")),
        ] {
            let _ = write_file(&types.join(name), text);
        }
        let settings = vscode.join("settings.json");
        if !settings.exists() {
            let _ = write_file(&settings, r#"{
    "luau-lsp.types.definitionFiles": [".mobius/types/mobius.d.luau"],
    "luau-lsp.platform.type": "roblox",
    "luau-lsp.sourcemap.enabled": false,
    "python.analysis.stubPath": ".mobius/types",
    "files.exclude": { "build": true, ".mobius/rust_scripts/target": true }
}
"#);
        }
        let extensions = vscode.join("extensions.json");
        if !extensions.exists() {
            let _ = write_file(&extensions, r#"{
    "recommendations": ["JohnnyMorganz.luau-lsp", "ms-python.python", "rust-lang.rust-analyzer"]
}
"#);
        }
    }
}

/// Copies a file, or a folder and everything in it.
pub fn copy_all(from: &Path, to: &Path) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("Couldn't copy {}: {e}", from.display());
    if !from.is_dir() {
        return std::fs::copy(from, to).map(drop).map_err(failed);
    }
    std::fs::create_dir_all(to).map_err(failed)?;
    for entry in std::fs::read_dir(from).map_err(failed)?.flatten() {
        copy_all(&entry.path(), &to.join(entry.file_name()))?;
    }
    Ok(())
}

/// Opens `file` in VS Code with the project as its workspace (so settings and types apply).
pub fn open_in_vscode(project: &Path, file: &Path) -> Result<(), String> {
    //an app started from the Dock or Finder doesn't get the shell's PATH, so look in the usual places too
    let home = crate::project::home();
    let mut candidates: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).map(|d| d.join(if cfg!(windows) { "code.cmd" } else { "code" })).collect())
        .unwrap_or_default();
    candidates.extend([
        PathBuf::from("/opt/homebrew/bin/code"),
        PathBuf::from("/usr/local/bin/code"),
        PathBuf::from("/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code"),
        home.join("Applications/Visual Studio Code.app/Contents/Resources/app/bin/code"),
        PathBuf::from("/usr/bin/code"),
        PathBuf::from("/snap/bin/code"),
        home.join("AppData/Local/Programs/Microsoft VS Code/bin/code.cmd"),
    ]);
    if let Some(code) = candidates.into_iter().find(|c| c.is_file()) {
        let mut command = if cfg!(windows) {
            let mut c = std::process::Command::new("cmd");
            c.arg("/C").arg(code);
            c
        } else {
            std::process::Command::new(code)
        };
        return command.arg(project).arg("-g").arg(file).spawn().map(drop).map_err(|e| format!("Couldn't start VS Code: {e}"));
    }
    if cfg!(target_os = "macos") {
        let ok = std::process::Command::new("open").args(["-a", "Visual Studio Code"]).arg(project).arg(file).status().is_ok_and(|s| s.success());
        if ok {
            return Ok(());
        }
    }
    Err("VS Code isn't installed (or its `code` command isn't set up), so the file opens in the system's default app".into())
}

pub fn open_with_system(path: &Path) -> Result<(), String> {
    let result = if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(path).spawn()
    } else if cfg!(target_os = "windows") {
        std::process::Command::new("cmd").args(["/C", "start", ""]).arg(path).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(path).spawn()
    };
    result.map(drop).map_err(|e| format!("Couldn't open {}: {e}", path.display()))
}

