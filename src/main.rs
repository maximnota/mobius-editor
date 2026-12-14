//! The Mobius editor: a scene editor for the Mobius engine, drawn with the engine itself.
//!
//!   mobius-editor                      the project screen: make or open a project
//!   mobius-editor [project folder]     edit a project (made if the folder is empty or missing)
//!   mobius-editor --play <project>     run a project's game without the editor
//!
//! A game made with Export is this same program next to a copy of the project, built with only
//! the parts the game uses (the features in Cargo.toml); it notices the project and plays it.

//on Windows, open as a window program, not a console one (the editor has its own console)
#![cfg_attr(windows, windows_subsystem = "windows")]
//(an exported game leaves out what uses some of this)
#![cfg_attr(not(all(feature = "editor", feature = "python")), allow(dead_code, unused_imports, unused_variables))]

mod animation;
mod avatar;
mod menu;
mod carve;
mod character;
mod skeleton;
mod clearance;
mod constraints;
mod dds;
mod emoji;
mod game;
mod grass;
mod ground;
mod gui;
mod gui_cmds;
mod guard;
mod looks;
mod names;
mod netplay;
mod online;
mod particles;
mod payments;
mod physics;
mod pixels;
mod project;
mod ribbons;
mod scene;
mod scripting;
mod shapes;
mod shop;
mod social;
mod solids;
mod sounds;
mod store;
mod sync;
mod terrain;
#[cfg(all(test, feature = "roblox"))]
mod testing;
mod timing;
mod transport;
mod person;
mod walkers;
mod bending;
mod ui;
mod viewport;

#[cfg(feature = "editor")]
mod account;
#[cfg(feature = "editor")]
mod browser;
#[cfg(feature = "editor")]
mod coplanar;
#[cfg(feature = "editor")]
mod editor;
#[cfg(feature = "editor")]
mod explorer;
#[cfg(feature = "editor")]
mod export;
#[cfg(feature = "editor")]
mod files;
#[cfg(feature = "editor")]
mod gui_preview;
#[cfg(feature = "editor")]
mod hub;
#[cfg(feature = "editor")]
mod icons;
#[cfg(feature = "editor")]
mod importing;
mod kept;
#[cfg(feature = "editor")]
mod monetize;
#[cfg(feature = "editor")]
mod panels;
#[cfg(feature = "editor")]
mod properties;
#[cfg(feature = "editor")]
mod roblox;
#[cfg(feature = "editor")]
mod roblox_assets;
#[cfg(feature = "editor")]
mod roblox_mesh;
#[cfg(feature = "editor")]
mod roblox_sky;
#[cfg(feature = "editor")]
mod toolbar;
mod roblox_fonts;
mod roblox_materials;
mod roblox_terrain;
mod terrain_paint;

use std::path::{Path, PathBuf};

/// An exported game keeps its project next to the program: in Resources/ for a Mac .app.
fn built_game() -> Option<PathBuf> {
    //in a browser the project is packed into the page's file system at /project
    if cfg!(target_os = "emscripten") {
        return Some(PathBuf::from("/project"));
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    [dir.join("../Resources/project"), dir.join("project")].into_iter().find(|p| p.join("game.json").exists())
}

/// An exported game's hub room, when it was published: the address to join it at.
fn built_online(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join("game.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let o = v.get("online")?;
    Some(online::join_url(o.get("hub")?.as_str()?, o.get("id")?.as_str()?, o.get("fingerprint")?.as_str()?))
}

/// Sets where the game is played (a server's address) unless that's been said already, under
/// the signed-in account's name if there is one.
fn join(address: &str) {
    let login = online::Login::saved().map(|l| l.name);
    for (name, value) in [("MOBIUS_JOIN", Some(address.to_string())), ("MOBIUS_NAME", login)] {
        if let Some(value) = value.filter(|_| std::env::var_os(name).is_none()) {
            // SAFETY: nothing else runs yet
            unsafe { std::env::set_var(name, value) };
        }
    }
}

/// `--server <project> [scene]`: a game server with no window (see `netplay`), on the port in
/// $PORT (as hosts like Railway give one) or 8080.
fn serve(args: &[String]) -> Result<(), String> {
    let project = PathBuf::from(args.first().ok_or("usage: mobius-editor --server <project folder> [scene.wscene]")?);
    let project = std::path::absolute(&project).unwrap_or(project);
    let scene = match args.get(1) {
        Some(s) => project.join(s),
        None => game::start_scene(&project),
    };
    let port = std::env::var("PORT").ok().and_then(|p| p.parse::<u16>().ok()).unwrap_or(8080);
    let scene = scene::load_scene(&scene)?;
    terrain::set_project(&project);
    netplay::run_server(&project, scene, port)
}

/// The hub to use: `--hub <address>`, else `online::last_hub` (in the end the Railway one).
fn hub_of(args: &mut Vec<String>) -> Option<String> {
    if let Some(i) = args.iter().position(|a| a == "--hub") {
        let hub = args.get(i + 1).cloned();
        args.drain(i..(i + 2).min(args.len()));
        return hub;
    }
    online::last_hub()
}

/// A password: `$MOBIUS_PASSWORD`, or typed (not shown).
fn password() -> Result<String, String> {
    if let Ok(p) = std::env::var("MOBIUS_PASSWORD") {
        return Ok(p);
    }
    use std::io::Write;
    print!("Password: ");
    let _ = std::io::stdout().flush();
    let hide = |on: bool| std::process::Command::new("stty").arg(if on { "-echo" } else { "echo" }).stdin(std::process::Stdio::inherit()).status();
    let _ = hide(true);
    let mut line = String::new();
    let read = std::io::stdin().read_line(&mut line);
    let _ = hide(false);
    println!();
    read.map_err(|e| e.to_string())?;
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

/// Mobius online, from the command line (see `online`): None if `args` isn't one of these.
fn online_command(args: &mut Vec<String>) -> Option<Result<(), String>> {
    let command = args.first()?.clone();
    let known = ["--hub-server", "--signup", "--login", "--publish", "--games", "--admin"];
    if !known.contains(&command.as_str()) {
        return None;
    }
    let hub = hub_of(args);
    let need_hub = || hub.clone().ok_or_else(|| "Which hub? Give --hub <address> (or set MOBIUS_HUB)".to_string());
    Some((|| -> Result<(), String> {
        match command.as_str() {
            "--hub-server" => {
                let data = online::data_dir();
                let port = std::env::var("PORT").ok().and_then(|p| p.parse::<u16>().ok()).unwrap_or(8080);
                online::run(data, port)
            }
            "--signup" | "--login" => {
                let name = args.get(1).ok_or(format!("usage: mobius-editor {command} <name> [--hub <address>]"))?.clone();
                let hub = need_hub()?;
                let login = online::sign_in(&hub, &name, &password()?, command == "--signup", &std::env::var("MOBIUS_INVITE").unwrap_or_default())?;
                println!("Signed in to {} as {}", login.hub, login.name);
                Ok(())
            }
            "--publish" => {
                let project = PathBuf::from(args.get(1).ok_or("usage: mobius-editor --publish <project folder>")?);
                let login = online::Login::saved().filter(|l| hub.as_ref().is_none_or(|h| online::hub_address(h) == l.hub))
                    .ok_or("Sign in first: mobius-editor --login <name> --hub <address>")?;
                let game = online::publish(&login, &project)?;
                println!("Published {} as {} (version {}). Anyone can play it with:\n  mobius-editor --play-game {} --hub {}", game.title, game.id, game.version, game.id, login.hub);
                Ok(())
            }
            //--admin [suspend|restore|dismiss <user:name | game:id | report:number> [why]]
            "--admin" => {
                let login = online::Login::saved().ok_or("Sign in first: mobius-editor --login <name>")?;
                let change = match args.get(1..) {
                    Some([action, what, why @ ..]) => Some((action.as_str(), what.as_str(), why.join(" "))),
                    _ => None,
                };
                let all = online::admin(&login, change.as_ref().map(|(a, w, y)| (*a, *w, y.as_str())))?;
                println!("{}", serde_json::to_string_pretty(&all).unwrap_or_default());
                Ok(())
            }
            _ => {
                for g in online::games(&need_hub()?)? {
                    println!("{:<30} {} by {} (v{}), {} playing", g.id, g.title, g.owner, g.version, g.playing);
                }
                Ok(())
            }
        }
    })())
}

fn main() -> Result<(), String> {
    project::old_settings();
    if let Some(project) = built_game() {
        //a published game plays in its room on the hub (or here, if it can't)
        if cfg!(feature = "online") && let Some(room) = built_online(&project) {
            join(&room);
        }
        return game::run(project);
    }
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let command = args.first().cloned().unwrap_or_default();
    if cfg!(feature = "server") {
        if command == "--server" {
            return serve(&args[1..]);
        }
        if let Some(result) = online_command(&mut args) {
            return result;
        }
        //a game published on a hub, played there with the copy on this machine (games aren't
        //downloaded: players have an exported build, or the project)
        if command == "--play-game" {
            let id = args.get(1).cloned().ok_or("usage: mobius-editor --play-game <id> [--hub <address>]")?;
            let hub = hub_of(&mut args).ok_or("Which hub? Give --hub <address> (or set MOBIUS_HUB)")?;
            let (project, room, _) = online::ready(&hub, &id)?;
            join(&room);
            return game::run(project);
        }
    }
    if command == "--play" {
        let project = PathBuf::from(args.get(1).ok_or("usage: mobius-editor --play <project folder> [--join <address>]")?);
        if let [_, _, flag, address] = &args[..] && flag == "--join" {
            join(address);
        }
        return game::run(std::path::absolute(&project).unwrap_or(project));
    }
    edit(args.first().map(PathBuf::from))
}

/// The editor, with its project screen first when there's no project given.
#[cfg(feature = "editor")]
fn edit(project: Option<PathBuf>) -> Result<(), String> {
    let mut engine = mobius_game_engine::Engine::new("Mobius Studio", 1600, 960, glam::Vec4::splat(0.25))?;
    engine.show_fps = false;
    let mut editor = editor::Editor::new(&mut engine, project)?;
    engine.run(move |engine, dt| editor.frame(engine, dt));
    Ok(())
}

#[cfg(not(feature = "editor"))]
fn edit(_: Option<PathBuf>) -> Result<(), String> {
    Err("This game's files are missing: the project folder goes next to the program".into())
}
