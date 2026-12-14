//! What goes into an exported game: the project's files its start scene leads to, and which parts
//! of the engine it needs.
//!
//! Starting from that scene, every text file that's kept is searched for the names of others: a
//! path in quotes, a folder a script loads from ("sounds/"), the name of a script another one
//! imports, or the number of a Roblox asset.

use std::collections::{BTreeSet, HashSet};
use std::path::Path;

use crate::browser::parent;
use crate::project::SETTINGS_FILE;
use crate::scene::load_scene;
use crate::scripting::{rust, Language};

/// Imported Roblox assets are found by number, with no path written anywhere.
const ASSETS: [&str; 3] = ["Roblox/Assets/", "Roblox/Sounds/", "Roblox/Fonts/"];

pub struct Contents {
    /// Paths in the project.
    pub files: BTreeSet<String>,
    /// Scripts that have to be compiled for the game's system.
    pub rust_scripts: Vec<String>,
    /// The parts of the player to build in (see `[features]` in Cargo.toml).
    pub parts: Vec<&'static str>,
}

impl Contents {
    pub fn python(&self) -> bool {
        self.parts.contains(&"python")
    }

    /// Finds what a project's game needs. `all`: every file in the project.
    pub fn of(project: &Path, all: &[String], start_scene: &str, online: bool) -> Result<Contents, String> {
        let mut files = BTreeSet::from([SETTINGS_FILE.to_string()]);
        let mut words = HashSet::new();
        let mut look_in = vec![start_scene.to_string()];
        look_in.extend(crate::project::ProjectSettings::load(project).places.into_values().filter(|p| all.contains(p)));
        while let Some(file) = look_in.pop() {
            if !files.insert(file.clone()) || !is_text(&file) {
                continue;
            }
            let text = std::fs::read_to_string(project.join(&file)).map_err(|e| format!("Couldn't read {file}: {e}"))?;
            let script = Language::of(&file).is_some();
            let new = mentions(&text, script).into_iter().filter(|word| words.insert((script, parent(&file).to_string(), word.clone()))).collect();
            look_in.extend(all.iter().filter(|f| !files.contains(*f) && wanted(f, parent(&file), &new, script)).cloned());
        }
        files.retain(|f| all.contains(f));

        let scripts: Vec<&String> = files.iter().filter(|f| Language::of(f).is_some()).collect();
        let uses = |language| scripts.iter().any(|s| Language::of(s) == Some(language));
        let scene = load_scene(&project.join(start_scene))?;
        let rust_scripts = rust::used(&scene);
        let in_rust = |s: &String| std::fs::read_to_string(project.join(s)).is_ok_and(|code| code.contains("roblox(") || code.contains(".instance("));
        let roblox = uses(Language::Luau) || uses(Language::Python) || scene.entities.iter().any(|e| e.roblox.is_some()) || rust_scripts.iter().any(in_rust);
        let sound = files.iter().any(|f| matches!(extension(f).as_str(), "ogg" | "mp3" | "wav"));
        let parts = [("python", uses(Language::Python)), ("roblox", roblox), ("online", online), ("sound", sound)];
        Ok(Contents {
            parts: parts.into_iter().filter(|(_, needed)| *needed).map(|(part, _)| part).collect(),
            //(they go in compiled)
            files: files.iter().filter(|f| Language::of(f) != Some(Language::Rust)).cloned().collect(),
            rust_scripts,
        })
    }
}

fn extension(file: &str) -> String {
    Path::new(file).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// Files that can name others. (Text models are only searched for their materials.)
fn is_text(file: &str) -> bool {
    Language::of(file).is_some() || matches!(extension(file).as_str(), "wscene" | "json" | "txt" | "csv" | "obj" | "mtl" | "gltf")
}

/// Everything in `text` that could be another file: what's in quotes, what follows a line's
/// first word ("mtllib car.mtl"), long numbers, and in a script, every word.
fn mentions(text: &str, script: bool) -> HashSet<String> {
    let mut found = HashSet::new();
    for line in text.lines() {
        //(a model's millions of points)
        if line.starts_with(['v', 'f']) && line.as_bytes().get(1).is_some_and(|c| matches!(c, b' ' | b'n' | b't')) {
            continue;
        }
        for quoted in line.split(['"', '\'', '`']) {
            found.insert(quoted.trim().trim_start_matches("./").replace('\\', "/"));
        }
        if let Some((_, rest)) = line.trim().split_once(' ') {
            found.insert(rest.trim().to_string());
        }
        found.extend(line.split(|c: char| !c.is_ascii_digit()).filter(|n| n.len() > 4).map(String::from));
        if script {
            found.extend(line.split(|c: char| !c.is_alphanumeric() && c != '_').map(String::from));
        }
    }
    found.remove("");
    found
}

/// Whether `file` is mentioned among `words`, found in a file in `folder` (a script or not).
fn wanted(file: &str, folder: &str, words: &HashSet<String>, script: bool) -> bool {
    let beside = file.strip_prefix(folder).map(|f| f.trim_start_matches('/'));
    if words.contains(file) || beside.is_some_and(|f| words.contains(f)) {
        return true;
    }
    if let Some(name) = ASSETS.iter().find_map(|a| file.strip_prefix(a)) {
        let mut numbers = name.split(|c: char| !c.is_ascii_digit()).filter(|n| n.len() > 4).peekable();
        return numbers.peek().is_none() || numbers.any(|n| words.contains(n));
    }
    if !script {
        return false;
    }
    let stem = Path::new(file).file_stem().unwrap_or_default().to_string_lossy();
    let in_folder = file.match_indices('/').any(|(i, _)| words.contains(&file[..=i]));
    //(an imported place's scripts are named in full by its scene)
    in_folder || (Language::of(file).is_some() && !file.starts_with("Roblox/") && words.contains(&*stem))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contents(files: &[(&str, &str)]) -> Contents {
        let project = std::env::temp_dir().join(format!("mobius-contents-{:?}", std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&project);
        for (file, text) in files {
            crate::project::write_file(&project.join(file), text).unwrap();
        }
        let all: Vec<String> = files.iter().map(|(f, _)| f.to_string()).collect();
        let found = Contents::of(&project, &all, "scenes/main.wscene", false).unwrap();
        std::fs::remove_dir_all(&project).unwrap();
        found
    }

    fn scene(entity: &str) -> String {
        let mut scene = serde_json::to_value(crate::scene::Scene::default()).unwrap();
        let mut made = serde_json::to_value(crate::scene::Entity::default()).unwrap();
        for (key, value) in serde_json::from_str::<serde_json::Value>(entity).unwrap().as_object().unwrap() {
            made[key] = value.clone();
        }
        scene["entities"] = serde_json::json!([made]);
        scene.to_string()
    }

    #[test]
    fn only_what_the_game_uses_is_packed() {
        let main = scene(r#"{ "script": "scripts/main.luau", "texture": "art/wall 1.png" }"#);
        let found = contents(&[
            ("project.json", "{}"),
            ("scenes/main.wscene", &main),
            ("scenes/old.wscene", &scene("{}")),
            ("scenes/level2.wscene", &scene(r#"{ "texture": "art/sky.png" }"#)),
            ("scripts/main.luau", "local util = require('util')\nload(\"scenes/level2.wscene\") play(\"sounds/\" .. name) image = 'rbxassetid://1234567'"),
            ("scripts/util.luau", "return 1"),
            ("scripts/unused.py", ""),
            ("art/wall 1.png", ""),
            ("art/sky.png", ""),
            ("art/unused.png", ""),
            ("sounds/jump.ogg", ""),
            ("Roblox/Assets/1234567.png", ""),
            ("Roblox/Assets/1234567_metal.png", ""),
            ("Roblox/Assets/7654321.png", ""),
            ("Roblox/Assets/builtin/fire.png", ""),
        ]);
        let left_out = ["scenes/old.wscene", "scripts/unused.py", "art/unused.png", "Roblox/Assets/7654321.png"];
        for file in left_out {
            assert!(!found.files.contains(file), "{file} was packed");
        }
        assert_eq!(found.files.len(), 15 - left_out.len(), "{:?}", found.files);
        assert_eq!(found.parts, ["roblox", "sound"]);
    }

    #[test]
    fn a_rust_game_takes_no_scripting_languages() {
        let main = scene(r#"{ "script": "scripts/turn.rs" }"#);
        let plain = contents(&[("project.json", "{}"), ("scenes/main.wscene", &main), ("scripts/turn.rs", "pub fn update(o: &mut Object, dt: f32) {}")]);
        assert_eq!(plain.rust_scripts, ["scripts/turn.rs"]);
        assert!(plain.parts.is_empty(), "{:?}", plain.parts);
        assert!(!plain.files.contains("scripts/turn.rs"));
        let roblox = contents(&[("project.json", "{}"), ("scenes/main.wscene", &main), ("scripts/turn.rs", "roblox(\"workspace\")")]);
        assert_eq!(roblox.parts, ["roblox"]);
    }

    #[test]
    fn models_bring_their_materials() {
        let main = scene(r#"{ "shape": { "Model": "models/car.obj" } }"#);
        let found = contents(&[
            ("project.json", "{}"),
            ("scenes/main.wscene", &main),
            ("models/car.obj", "mtllib car.mtl\nv 0 0 0\n"),
            ("models/car.mtl", "newmtl a\nmap_Kd car paint.png\n"),
            ("models/car paint.png", ""),
        ]);
        assert_eq!(found.files.len(), 5, "{:?}", found.files);
    }
}
