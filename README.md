# Mobius Editor

A scene editor for the [Mobius engine](https://github.com/maximnota/mobius-game-engine), drawn with the engine itself and laid out like Roblox Studio. You can make 3D and 2D games, import Roblox places, and write scripts in **Python**, **Luau** or **Rust**.

```bash
cargo run --release                       # the project screen: make a 2D or 3D project, or open one
cargo run --release -- path/to/project    # opens a project directly
cargo run --release -- --play path/to/project   # runs a game without the editor
```

## What's in it

- **Project screen:**
  - Make a new project from the 2D or 3D template, choosing its name and folder.
  - Open a recent project, or any project folder.
  - File → New / Open Project... comes back to this screen, and asks first if there are unsaved changes.
- **Settings** (toolbar button): project name, 2D or 3D for the whole project, the start scene, and the scene's background, lighting and rendering.
- **Layout:** where things are in Roblox Studio: the File menu, the tools (Home, Model, Test and View tabs) and the play buttons along the top, the scene in the middle, the Explorer and Properties down the right, and the Asset Manager and Output along the bottom. Drag the gaps between panels to resize them (remembered in `~/.mobius/layout.json`).
- **Explorer:** every object in the scene. You can add, rename, duplicate, group and delete them, drag one row onto another to parent it, and click the arrows to fold children away. Right-click a row for more.
- **Viewport:**
  - Select, Move, Scale and Rotate are keys 1–4; hold Cmd/Ctrl to snap.
  - Click to select. Clicking the same spot again cycles through what's under the mouse. F frames the selection.
  - Click into the view, then WASD/arrows move the camera, Q/E go down/up and Shift goes faster.
  - Right-drag looks around; middle-drag pans; the wheel or a pinch zooms.
- **Terrain:** comes in with a Roblox place, or add a flat one. The Terrain tool (5) paints ground materials onto it: pick one on the right, drag on the ground, `[` and `]` change the size, Shift+click takes the material under the mouse. Clicks in the view go past terrain, so it can't be selected or moved by accident.
- **Properties:** transform, mesh (primitives or .obj), colour, texture, shading, light, camera and script.
- **Colours** are 0–255 (R, G, B, A) everywhere. Click the swatch for a picker with a hex box.
- **Asset Manager** (the project's files):
  - A folder tree, breadcrumbs, search and thumbnails.
  - Double-click to open a file. Scripts open in VS Code.
  - Right-click for New Folder, Scene or Script, Rename (or F2), Duplicate, Move to Trash and Show in Finder.
  - Drag files into folders to move them. Renaming fixes up references in scenes.
  - Drag a script, .png or .obj onto an object in the Explorer or the view to give it to that object.
- **Output:** shows logs and script errors, with tracebacks.
- **Play** (F5), **Stop** (Shift+F5), pause and step: plays a copy of the scene, so nothing you do in play mode is kept. Click the game to give it the keyboard.
- **Undo/redo** (Cmd/Ctrl+Z, Shift+Z), **save** (Cmd/Ctrl+S); scenes are JSON `.wscene` files.
- **Export** (toolbar, or File → Export Game...): pick a platform and a folder, then press Export. See [Exporting](#exporting).

## Scripts

Every script has `start` and `update` functions. Use **New .py / .luau / .rs** in Properties to make one from a template.

| Language | How it runs |
| --- | --- |
| Luau | Built into the editor, so no setup is needed. |
| Python | Embedded through pyo3. Each object gets its own copy of the script's globals. A built game needs Python installed on the computer that runs it. |
| Rust | On Play, every `.rs` script is compiled with cargo into one small library (in `.mobius/rust_scripts`), which the editor then loads. A built game ships with the library already compiled. |

In an imported Roblox place, all three languages also have Roblox's own API: `game`, `workspace`, Instances and their properties, events, remotes, DataStores, tweens, sounds and constraints. Each language's `roblox` template shows how to reach it. What scripts get by its number on Roblox's website (`require(123456)`, `InsertService:LoadAsset(123456)`) is downloaded when the place is imported, with your Roblox API key, into a "From Roblox" folder in ServerStorage. A script named `.server.` or `.client.` (`door.server.py`) runs on that side.

A place with `StreamingEnabled` on draws only what's within its `StreamingTargetRadius` of the camera while it's played. Who's in the groups its scripts ask about, and with what rank, is set in Game Settings.

While playing, F9 (or `/console` in the chat) opens the console: what scripts said, on your side and the server's. Texts in a `LocalizationTable` show in the computer's language; start with `MOBIUS_LANG=fr` to see another.

Everyone is a little stickman, in a colour that goes by their name or one they've chosen in the game's menu (Escape, then Avatar). Roblox shirts and trousers are drawn on its body. Underneath it's a real Roblox character, R6 or R15 as the place's own `StarterCharacter` is or its avatar setting says (R15 where players may choose, R6 where nothing's said), so scripts find the parts, joints and attachments they look for; it looks and moves the same with either.

The menu works by keyboard too: 1 to 5 change tabs, each setting shows its key (hold Shift to turn it down), and R, L and Escape reset, leave and resume. Pinching on a trackpad or touch screen zooms the camera, like the mouse wheel.

The Mobius API is the same in all three too:
- Objects: position, rotation, scale, colour, active and name.
- Colours are 0–255, or a hex code: `obj.color = "#ff8000"`, `mobius.rgb(255, 128, 0)` / `mobius.hex("#ff8000")`; in Rust, `Color::rgb(255, 128, 0)` / `Color::hex("#ff8000")`. In Luau, read a colour back as `c.r`, `c.g`, `c.b` and `c.a`.
- Functions: `find`, `spawn`, `instantiate`, `destroy`, `overlaps`, `key_held`/`key_pressed`, the mouse functions, `time` and `log`.
- `mouse_world()`: the point of the game world under the mouse, on the z = 0 plane, so a 2D game can tell what was clicked.
- Sound: `play_sound("sounds/jump.wav", volume)` plays a file of the project once (volume 0–1, default 1); many can play at once.
- Saving: `save(key, value)` keeps a number, text or true/false between runs of the game, and `load(key, default)` reads it back. They're kept in `~/.mobius/saves/<project name>.json`, so an exported game keeps them too (except on the web). In Rust: `save`/`save_number`, `load`/`load_number` and `forget`.

## Exporting

A game is a small player next to a copy of the project: a `.app` on macOS, or a folder with the program in it on Windows and Linux. The window remembers the last folder and platform per project.

Only what the game uses is exported. The player is compiled with just the engine parts it needs (sound, Roblox's API and physics, online play, Python), and files nothing in the game refers to stay behind. The window says how many files went in and which parts.

An imported Roblox game that isn't published online runs its server on the player's own computer, as Play does in the editor: server scripts, remotes and DataStores work, with one player. DataStores are kept in the player's `.mobius` folder.

| Platform | What it needs on a Mac |
| --- | --- |
| macOS (Intel / Apple Silicon) | Rust from [rustup](https://rustup.rs). The editor adds the stable toolchain and target if they're missing. |
| Windows | rustup, plus MinGW (`brew install mingw-w64`). MinGW's three runtime DLLs are shipped next to the `.exe`. With NSIS (`brew install nsis`) it also makes `<Game> Setup.exe`, an installer for players (see below). |
| Linux | Docker Desktop, running. The first export builds a `mobius-linux-builder` image with SDL's X11/Wayland/ALSA headers. |
| Web (WebGL) | rustup, plus Emscripten (`brew install emscripten`). Makes a folder with `index.html`, `game.js`, `game.wasm` and `game.data` (the project) that any static web host can serve. **Play in Browser** serves it from this computer. |

**Windows installer.** When NSIS is installed, a Windows export also makes `<Game> Setup.exe` next to the game folder (the Export window has a checkbox to leave it out). Players run it to install the game for themselves, without an administrator: it goes in their `AppData\Local\Programs\<Game>`, with a Start menu entry, a desktop shortcut and an uninstaller in Settings → Apps. Running a newer setup replaces the old version. Saves are kept in the player's `.mobius` folder, so they survive uninstalling. The game isn't signed, so Windows SmartScreen asks first: **More info → Run anyway**.

The players for other systems are compiled from the editor's source, so they need that source on this computer. They're cached in `~/.mobius/players`, so only the first export for each system is slow (a few minutes). Rust scripts are compiled for the chosen system as well.

Python isn't built into those players, so a game with Python scripts can only be exported for the computer the editor runs on.

Web games run the engine on WebGL2 and support Luau scripts only, because a browser can't load Python or a compiled Rust library. They have no sound yet: the engine's audio library has no Emscripten backend, so sounds play silently.

## Online

Games can be published to a hub (one server for all your games; `deploy/stage.sh --hub` gets one ready for Railway).

- **Start screen → Online tab:** type the hub's address, then **Sign in** or **Create account**. The hub's games are listed with **Play**, which downloads a game once and opens it in its own window, joined to everyone playing it.
- **In the editor → Online** (toolbar, or File → Publish Online...): **Publish** sends the open project (saved first) to the hub; publishing again makes a new version. Your own games also have **Take down**.

- **Friends:** ask someone by name in the Online tab, then join the game they're in.
- **Servers:** when one is full, the next player gets a new one. **Private** next to a game makes one only people with its code can join.
- **Stats** next to your own game: visits, new players and minutes played, by day.

What a game allows online is in its `project.json`:

| | |
| --- | --- |
| `"max_players": 30` | The most on one server. |
| `"places": { "123": "scenes/lobby.wscene" }` | The game's other places, by the number its scripts teleport to. |
| `"web": ["api.example.com"]` | The sites its scripts may ask (`HttpService`). No others are. |
| `"check_movement": true` | Puts players who move faster than they can back where they were. |

`badges.json` names its badges: `[{ "id": 1, "name": "Winner", "description": "...", "image": "..." }]`.

The same things work from the command line: `--signup`/`--login <name> --hub <address>`, `--publish <project>`, `--games` and `--play-game <id>`.

## Selling things

A game can sell **passes** (bought once and kept) and **products** (bought again and again), listed in its **Shop** (Test tab, or File → Shop...). Scripts sell them as on Roblox, with `MarketplaceService`, from Luau, Python and Rust. While trying a game out in the editor, buying is pretend and free.

- **From Roblox:** importing a place looks up the passes and products its scripts sell. Or type your game's link in the Shop and press **Bring in from Roblox** for all of them.
- **Prices:** you earn what you do on Roblox: the price in Robux × 70% × $0.0038. Players pay that plus Mobius's 20% and the card fee (2.9% + 30 cents), so 400 Robux is $1.77, of which $1.07 is yours.
- **Kinds:** a pass, a **month** pass (a month's worth, bought again when it runs out), a product, or **to play** (the game itself has to be bought). Each can have a percentage off.
- **Presents and history:** players can buy something for someone else, and see what they bought in the menu's Purchases tab.
- **Being paid:** sign in to a hub, then press **Set up payouts** in the Shop. Stripe asks who you are and where to send the money.
- **Every payment goes through the hub.** It sets the price, and it alone says who owns what. Games that ask for money elsewhere can't be published, such text is hidden in running games, and five tries suspend the account. Players can report games and each other from the game's menu.

To take payments, the hub's owner:

1. Turns on [Stripe Connect](https://dashboard.stripe.com/connect), with Express accounts that can receive transfers. Start in Stripe's test mode.
2. Adds a webhook there to `https://<the hub>/stripe/webhook`, for `checkout.session.completed`, `checkout.session.async_payment_succeeded`, `checkout.session.expired`, `charge.refunded`, `charge.dispute.created` and `charge.dispute.closed`.
3. Sets `STRIPE_SECRET_KEY` and `STRIPE_WEBHOOK_SECRET` on the hub (in Railway: Variables), and `MOBIUS_ADMINS` to the names that may see reports, with commas between. Off Railway, also `MOBIUS_PUBLIC_URL`.

Admins use `--admin` to see reports, and `--admin suspend user:<name> <why>`, `--admin suspend game:<id>`, `--admin restore ...` or `--admin dismiss report:<number>`.

## Installing on Windows

`deploy/windows/build-installer.sh` makes `target/windows-installer/Mobius-Setup-<version>.exe` on a Mac (it needs rustup, plus `brew install mingw-w64 nsis`). The installer puts Mobius in Program Files with a Start menu entry, an optional desktop shortcut, and an uninstaller in Settings → Apps. Projects, saves and the hub login stay in the user's own folders when it's uninstalled. That build has Luau, Rust scripts and Roblox import, but no Python. The program isn't signed, so Windows SmartScreen asks first: **More info → Run anyway**.

What Roblox games use that Mobius can't do yet is in [ROADMAP.md](ROADMAP.md).

## Developing

`.cargo/config.toml` patches the engine dependency to the local `../mobius-game-engine` checkout, because the editor needs engine features that haven't been pushed yet. Delete that `[patch]` once they're on GitHub.

Engine features it needs: the UI overlay (`ui_*`, including rounded and gradient rects), mouse/text input, `set_vsync`, `set_view_rect`, `Engine::grid` and the `color` module.

`cargo test` runs everything without opening a window. Some tests are tools, run by name with `-- --ignored --nocapture`: `play_scene_from_env` plays a scene for a while and prints what its scripts said, and `pictures` draws the editor into PNG files (what each takes is written above it). `MOBIUS_CPU_TIMINGS=1` and `MOBIUS_GPU_TIMINGS=1` print where each frame's time goes.
