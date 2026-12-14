// The editor compiles every Rust script into one library when you press Play.
// `ctx.me()` is the object this script is on; see the `Ctx` methods for the rest.
use crate::mobius::*;

const SPEED: f32 = 5.0;

/// Runs once, before the first update.
pub fn start(ctx: &mut Ctx) {
    let me = ctx.me();
    ctx.log(format!("Hello from {}", ctx.name(me)));
}

/// Runs every frame. `ctx.dt()` is the seconds since the last frame.
pub fn update(ctx: &mut Ctx) {
    let me = ctx.me();
    let mut position = ctx.position(me);
    if ctx.key_held("left") || ctx.key_held("a") {
        position.x -= SPEED * ctx.dt();
    }
    if ctx.key_held("right") || ctx.key_held("d") {
        position.x += SPEED * ctx.dt();
    }
    ctx.set_position(me, position);
}
