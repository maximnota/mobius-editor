//! The Mobius hub (see `online`): run with no arguments. It listens on `$PORT` (8080) and keeps
//! accounts and games in the Railway volume (wherever it's mounted), else `$MOBIUS_DATA`, else `./mobius-data`.

//(it uses only part of what it shares with the editor)
#![allow(dead_code, unused_imports)]

mod animation;
mod carve;
mod character;
mod constraints;
mod ground;
mod guard;
mod kept;
mod gui_cmds;
mod looks;
mod names;
mod netplay;
mod online;
mod payments;
mod physics;
mod pixels;
mod project;
mod roblox_materials;
mod roblox_terrain;
mod scene;
mod scripting;
mod shapes;
mod shop;
mod skeleton;
mod social;
mod terrain;
mod transport;
mod person;
mod walkers;

fn main() -> Result<(), String> {
    project::old_settings();
    let data = online::data_dir();
    let port = std::env::var("PORT").ok().and_then(|p| p.parse::<u16>().ok()).unwrap_or(8080);
    online::run(data, port)
}
