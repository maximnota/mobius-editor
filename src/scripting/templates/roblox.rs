// Roblox's whole API, as in Luau: roblox("game"), roblox("workspace"), roblox("Vector3")...
use crate::mobius::*;

/// Runs once, when the game starts.
pub fn start(_ctx: &mut Ctx) {
    roblox("print").run(args!["Hello world!"]);
}

/// Runs every frame. `ctx.dt()` is the seconds since the last frame.
pub fn update(_ctx: &mut Ctx) {}
