A Mobius game project.

scenes/   scene files (.wscene) - double-click one in the editor's Asset Manager to open it
scripts/  Python (.py), Luau (.luau) and Rust (.rs) scripts - attach them in Properties
assets/   PNG textures and OBJ models - copy files in here and they show up in the editor

Every script has start(obj) and update(obj, dt) (Rust: start(ctx) and update(ctx)).
The `mobius` module (ctx in Rust) has: find(name), spawn(shape), instantiate(obj), destroy(obj),
overlaps(a, b), key_held(key), key_pressed(key), mouse_held(button), mouse_pressed(button),
mouse_position(), time(), log(...).
Objects have: name, position, rotation (degrees), scale, color, active.

Export (in the editor's toolbar) makes a copy of the game that runs on its own.
