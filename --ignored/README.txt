A Wrath game project.

scenes/   scene files (.wscene) - double-click one in the editor's Project panel to open it
scripts/  Python (.py), Luau (.luau) and Rust (.rs) scripts - attach them in the Inspector
assets/   PNG textures and OBJ models - copy files in here and they show up in the editor

Every script has start(obj) and update(obj, dt) (Rust: start(ctx) and update(ctx)).
The `wrath` module (ctx in Rust) has: find(name), spawn(shape), instantiate(obj), destroy(obj),
overlaps(a, b), key_held(key), key_pressed(key), mouse_held(button), mouse_pressed(button),
mouse_position(), time(), log(...).
Objects have: name, position, rotation (degrees), scale, color, active.

Build (in the editor's toolbar) makes a standalone copy of the game in build/.
