// The shared source files leave out what only the editor and players need (drawing, sound,
// input) when built as the hub.
fn main() {
    println!("cargo:rustc-check-cfg=cfg(mobius_server)");
    println!("cargo:rustc-cfg=mobius_server");
}
