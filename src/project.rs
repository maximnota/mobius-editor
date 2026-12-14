//! Projects: their settings file, making new ones from a template, the recent list, and asking
//! the system for a folder.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};

use serde::{Deserialize, Serialize};

use crate::scene::{load_scene, save_scene};
use crate::scene::{Mode, Scene};

pub const SETTINGS_FILE: &str = "project.json";

/// `project.json` in the project folder.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectSettings {
    pub name: String,
    /// Every scene in the project is 2D or 3D.
    pub mode: Mode,
    /// The scene a built game starts with.
    pub start_scene: String,
    /// Where Export Game put it last, and for which system.
    pub export_folder: String,
    pub export_platform: Option<String>,
    /// Roblox's numbers for the places its scripts send players to, and each one's scene here
    /// ("123456": "Roblox/Lobby/Lobby.wscene").
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub places: BTreeMap<String, String>,
    /// How many can play on one server of it.
    pub max_players: usize,
    /// Players who move faster than they can walk (and aren't riding, or moved by the server) are
    /// put back. Off unless asked for: some games' own scripts move players that fast.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub check_movement: bool,
    /// The sites its scripts may ask things of (HttpService), such as "api.example.com".
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub web: Vec<String>,
    /// Roblox's groups, as the game's scripts ask about them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<Group>,
    /// Where it's published (Publish Online sets it): exported copies join that hub's room.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub online: Option<OnlineGame>,
}

/// Who's in a Roblox group and their ranks: "Ana 255, Ben 100"; and what ranks are called:
/// "Admin 100".
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Group {
    pub number: String,
    pub name: String,
    pub members: String,
    pub roles: String,
}

/// A published game's hub and id.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OnlineGame {
    pub hub: String,
    pub id: String,
}

impl Default for ProjectSettings {
    fn default() -> Self {
        Self {
            name: "My Game".into(),
            mode: Mode::ThreeD,
            start_scene: "scenes/main.wscene".into(),
            export_folder: String::new(),
            export_platform: None,
            online: None,
            places: BTreeMap::new(),
            groups: Vec::new(),
            max_players: 30,
            check_movement: false,
            web: Vec::new(),
        }
    }
}

impl ProjectSettings {
    /// Reads the settings, or works them out for a project made before there was a settings file.
    pub fn load(project: &Path) -> Self {
        if let Some(settings) = std::fs::read_to_string(project.join(SETTINGS_FILE)).ok().and_then(|t| serde_json::from_str(&t).ok()) {
            return settings;
        }
        let mut settings = Self { name: folder_name(project), ..Self::default() };
        if let Ok(scene) = load_scene(&project.join(&settings.start_scene)) {
            settings.mode = scene.settings.mode;
        }
        settings
    }

    pub fn save(&self, project: &Path) -> Result<(), String> {
        //(where it's published is set by Publish Online, apart from the editor's copy of these:
        //a save that doesn't know it keeps it)
        let mut settings = self.clone();
        if settings.online.is_none() {
            settings.online = std::fs::read_to_string(project.join(SETTINGS_FILE)).ok()
                .and_then(|t| serde_json::from_str::<ProjectSettings>(&t).ok())
                .and_then(|s| s.online);
        }
        let text = serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())?;
        std::fs::write(project.join(SETTINGS_FILE), text).map_err(|e| format!("Couldn't save the project settings: {e}"))
    }
}

pub fn folder_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Game".into())
}

/// A project folder has a settings file or a scenes folder.
pub fn is_project(path: &Path) -> bool {
    path.join(SETTINGS_FILE).is_file() || path.join("scenes").is_dir()
}

pub fn default_location() -> PathBuf {
    renamed(&home().join("Documents"), "Mobius Projects", "Wrath Projects")
}

/// The user's own folder.
pub fn home() -> PathBuf {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

/// Where Mobius keeps what isn't in a project: saves, sign-ins, panel sizes...
pub fn mobius_folder() -> PathBuf {
    let (now, before) = (home().join(".mobius"), home().join(".wrath"));
    if !now.exists() && before.is_dir() && std::fs::rename(&before, &now).is_ok() {
        //(games exported when it was called Wrath still find what they saved)
        #[cfg(unix)]
        let _ = std::os::unix::fs::symlink(&now, &before);
    }
    now
}

/// A folder by its name, or by the one it had when Mobius was called Wrath if that's what's there.
pub fn renamed(within: &Path, now: &str, before: &str) -> PathBuf {
    let (now, before) = (within.join(now), within.join(before));
    if !now.exists() && before.is_dir() { before } else { now }
}

/// Settings given as `WRATH_...`, from when Mobius was called that, count as `MOBIUS_...`. First
/// thing in `main`, before there are other threads.
pub fn old_settings() {
    for (name, value) in std::env::vars_os() {
        let Some(name) = name.to_str().and_then(|n| n.strip_prefix("WRATH_")).map(|n| format!("MOBIUS_{n}")) else { continue };
        if std::env::var_os(&name).is_none() {
            // SAFETY: nothing else is running yet
            unsafe { std::env::set_var(name, value) };
        }
    }
}

/// Writes a file, making its folder if it isn't there.
pub fn write_file(path: &Path, text: &str) -> Result<(), String> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(|e| format!("Couldn't make {}: {e}", folder.display()))?;
    }
    std::fs::write(path, text).map_err(|e| format!("Couldn't write {}: {e}", path.display()))
}

/// Makes a new project folder from the 2D or 3D template; gives back its path.
pub fn create(location: &Path, name: &str, mode: Mode) -> Result<PathBuf, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Give the project a name".into());
    }
    if name.contains(['/', '\\', ':']) {
        return Err("A project name can't have / \\ or : in it".into());
    }
    let path = location.join(name);
    if path.exists() && std::fs::read_dir(&path).map(|mut d| d.next().is_some()).unwrap_or(true) {
        return Err(format!("{} already exists and isn't empty", path.display()));
    }
    fill(&path, name, mode)?;
    Ok(path)
}

/// Writes the template files into `path`.
pub fn fill(path: &Path, name: &str, mode: Mode) -> Result<(), String> {
    for dir in ["scenes", "scripts", "assets"] {
        std::fs::create_dir_all(path.join(dir)).map_err(|e| format!("Couldn't make {}: {e}", path.join(dir).display()))?;
    }
    let write = |rel: &str, text: &str| std::fs::write(path.join(rel), text).map_err(|e| format!("Couldn't write {rel}: {e}"));
    let mut scene = match mode {
        Mode::ThreeD => Scene::new_3d(),
        Mode::TwoD => Scene::new_2d(),
    };
    match mode {
        Mode::ThreeD => {
            write("scripts/spin.luau", include_str!("scripting/templates/spin.luau"))?;
            if let Some(cube) = scene.entities.iter_mut().find(|e| e.name == "Cube") {
                cube.script = Some("scripts/spin.luau".into());
            }
        }
        Mode::TwoD => {
            write("scripts/platformer.luau", include_str!("scripting/templates/platformer.luau"))?;
            if let Some(player) = scene.entities.iter_mut().find(|e| e.name == "Player") {
                player.script = Some("scripts/platformer.luau".into());
            }
        }
    }
    save_scene(&path.join("scenes").join("main.wscene"), &scene)?;
    write("README.txt", include_str!("scripting/templates/project_readme.txt"))?;
    ProjectSettings { name: name.to_string(), mode, ..Default::default() }.save(path)
}

// ---- recently opened projects, in ~/.mobius/recent.json ----

fn read_recent() -> Vec<PathBuf> {
    let text = std::fs::read_to_string(mobius_folder().join("recent.json")).unwrap_or_default();
    serde_json::from_str(&text).unwrap_or_default()
}

fn write_recent(list: &[PathBuf]) {
    if let Ok(text) = serde_json::to_string_pretty(list) {
        let _ = write_file(&mobius_folder().join("recent.json"), &text);
    }
}

/// Projects opened before, newest first, then any others in the default folder.
pub fn recent() -> Vec<PathBuf> {
    let mut list = read_recent();
    list.retain(|p| is_project(p));
    if let Ok(entries) = std::fs::read_dir(default_location()) {
        let mut others: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| is_project(p) && !list.contains(p)).collect();
        others.sort();
        list.extend(others);
    }
    list
}

pub fn remember(project: &Path) {
    let mut list = read_recent();
    list.retain(|p| p != project);
    list.insert(0, project.to_path_buf());
    list.truncate(12);
    write_recent(&list);
}

pub fn forget(project: &Path) {
    let mut list = read_recent();
    list.retain(|p| p != project);
    write_recent(&list);
}

/// Shows the system's "choose a folder" window without stopping the editor; the answer comes
/// back later (None if it was cancelled or there's no such window on this system).
pub fn pick_folder(prompt: &str) -> Receiver<Option<PathBuf>> {
    pick(prompt, None)
}

/// Like `pick_folder`, for a Roblox place file (.rbxl or .rbxlx).
pub fn pick_roblox_place(prompt: &str) -> Receiver<Option<PathBuf>> {
    pick(prompt, Some(&["rbxl", "rbxlx"]))
}

/// The system's "choose a folder" window, or "choose a file" with these extensions.
fn pick(prompt: &str, extensions: Option<&'static [&'static str]>) -> Receiver<Option<PathBuf>> {
    let (send, receive) = mpsc::channel();
    let prompt = prompt.replace('"', "'");
    std::thread::spawn(move || {
        let output = if cfg!(target_os = "macos") {
            let choose = match extensions {
                Some(ext) => {
                    let types: Vec<String> = ext.iter().map(|e| format!("\"{e}\"")).collect();
                    format!("choose file with prompt \"{prompt}\" of type {{{}}}", types.join(", "))
                }
                None => format!("choose folder with prompt \"{prompt}\""),
            };
            std::process::Command::new("osascript").args(["-e", &format!("POSIX path of ({choose})")]).output()
        } else if cfg!(target_os = "windows") {
            let dialog = match extensions {
                Some(ext) => {
                    let filter: Vec<String> = ext.iter().map(|e| format!("*.{e}")).collect();
                    format!(
                        "$d = New-Object System.Windows.Forms.OpenFileDialog; $d.Title = \"{prompt}\"; $d.Filter = 'Roblox places|{}'; if ($d.ShowDialog() -eq 'OK') {{ $d.FileName }}",
                        filter.join(";")
                    )
                }
                None => format!("$d = New-Object System.Windows.Forms.FolderBrowserDialog; $d.Description = \"{prompt}\"; if ($d.ShowDialog() -eq 'OK') {{ $d.SelectedPath }}"),
            };
            std::process::Command::new("powershell")
                .args(["-NoProfile", "-Command", &format!("Add-Type -AssemblyName System.Windows.Forms; {dialog}")])
                .output()
        } else {
            let mut args = vec!["--file-selection".to_string(), "--title".into(), prompt.clone()];
            match extensions {
                Some(ext) => {
                    let filter: Vec<String> = ext.iter().map(|e| format!("*.{e}")).collect();
                    args.push(format!("--file-filter=Roblox places | {}", filter.join(" ")));
                }
                None => args.push("--directory".into()),
            }
            std::process::Command::new("zenity").args(&args).output()
        };
        let path = output
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
            .map(|s| PathBuf::from(s.trim_end_matches('/')));
        let _ = send.send(path);
    });
    receive
}
