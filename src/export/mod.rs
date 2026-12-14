//! File → Export Game: packs the project with a player for macOS, Windows, Linux or the web into a
//! folder you choose.
//!
//! The editor itself is the player (it runs a game when it finds one next to it), compiled from
//! its source with only the parts the game uses (see `contents`): with rustup's stable toolchain,
//! plus MinGW for Windows, Docker for Linux and Emscripten for the web. Without the source, games
//! for this computer get a copy of the running editor. Python is only in games for this
//! computer, since each system's Python is needed to build against.

mod contents;
mod window;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};

use crate::project::{write_file, mobius_folder};
use contents::Contents;
pub use window::{window, ExportWindow};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    MacArm,
    MacIntel,
    Windows,
    Linux,
    Web,
}

impl Platform {
    pub const ALL: [Platform; 5] = [Platform::MacArm, Platform::MacIntel, Platform::Windows, Platform::Linux, Platform::Web];

    pub fn label(self) -> &'static str {
        match self {
            Platform::MacArm => "macOS (Apple Silicon)",
            Platform::MacIntel => "macOS (Intel)",
            Platform::Windows => "Windows",
            Platform::Linux => "Linux",
            Platform::Web => "Web (WebGL)",
        }
    }

    /// The one `project.json` names.
    fn named(name: &str) -> Option<Platform> {
        Platform::ALL.into_iter().find(|p| format!("{p:?}") == name)
    }

    fn target(self) -> &'static str {
        match self {
            Platform::MacArm => "aarch64-apple-darwin",
            Platform::MacIntel => "x86_64-apple-darwin",
            Platform::Windows => "x86_64-pc-windows-gnu",
            Platform::Linux => "x86_64-unknown-linux-gnu",
            Platform::Web => "wasm32-unknown-emscripten",
        }
    }

    /// The system the editor is running on, if it's one of these.
    pub fn host() -> Option<Platform> {
        if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            Some(Platform::MacArm)
        } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
            Some(Platform::MacIntel)
        } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
            Some(Platform::Windows)
        } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            Some(Platform::Linux)
        } else {
            None
        }
    }

    fn is_mac(self) -> bool {
        matches!(self, Platform::MacArm | Platform::MacIntel)
    }

    fn library_name(self) -> &'static str {
        match self {
            Platform::Windows => "mobius_scripts.dll",
            Platform::Linux | Platform::Web => "libmobius_scripts.so",
            _ => "libmobius_scripts.dylib",
        }
    }

    /// What exporting for this system needs, and whether it's here.
    fn check(self) -> Result<String, String> {
        if Platform::host() == Some(self) {
            return Ok("This computer".into());
        }
        if source_dir().is_none() {
            return Err("Needs the editor's source code on this computer".into());
        }
        if find_tool("rustup").is_none() {
            return Err("Needs Rust from rustup.rs".into());
        }
        match self {
            Platform::MacArm | Platform::MacIntel if !cfg!(target_os = "macos") => Err("Can only be made on a Mac".into()),
            Platform::MacArm | Platform::MacIntel => Ok("Compiled here with Rust".into()),
            Platform::Windows if find_tool("x86_64-w64-mingw32-gcc").is_none() => Err("Needs MinGW (brew install mingw-w64)".into()),
            Platform::Windows => Ok("Compiled here with Rust and MinGW".into()),
            Platform::Linux if find_tool("docker").is_none() => Err("Needs Docker Desktop".into()),
            Platform::Linux => Ok("Compiled in Docker (Docker must be running)".into()),
            Platform::Web if emscripten_dir().is_none() => Err("Needs Emscripten (brew install emscripten)".into()),
            Platform::Web => Ok("Compiled here with Emscripten; Luau scripts only".into()),
        }
    }
}

pub enum Message {
    Line(String),
    Done(Result<PathBuf, String>),
}

/// Everything an export needs, gathered on the main thread.
pub struct Job {
    pub platform: Platform,
    pub folder: PathBuf,
    pub project: PathBuf,
    /// Every file in the project (relative paths).
    pub files: Vec<String>,
    pub name: String,
    pub start_scene: String,
    /// For Windows: also make `<name> Setup.exe`, an installer for the game (needs NSIS).
    pub installer: bool,
}

impl Job {
    fn online(&self) -> Option<crate::project::OnlineGame> {
        crate::project::ProjectSettings::load(&self.project).online
    }
}

/// A built game's `game.json`: its start scene, and where it's published (so it plays in its
/// room on the hub), with the fingerprint the hub checks its copy by.
fn game_json(job: &Job) -> Result<String, String> {
    let mut game = serde_json::json!({ "scene": job.start_scene });
    if let Some(online) = job.online() {
        let fingerprint = crate::online::pack::fingerprint_of(&job.project)?;
        game["online"] = serde_json::json!({ "hub": online.hub, "id": online.id, "fingerprint": fingerprint });
    }
    serde_json::to_string_pretty(&game).map_err(|e| e.to_string())
}

pub fn start(job: Job) -> Receiver<Message> {
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let result = run(&job, &send);
        let _ = send.send(Message::Done(result));
    });
    receive
}

/// The project's name, made safe to use as a file name.
pub fn game_name(name: &str, project: &Path) -> String {
    let name: String = name.chars().filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')).collect();
    if name.trim().is_empty() { crate::project::folder_name(project) } else { name.trim().to_string() }
}

// ---- doing it ----

fn run(job: &Job, send: &Sender<Message>) -> Result<PathBuf, String> {
    let say = |s: String| {
        let _ = send.send(Message::Line(s));
    };
    //before any building: the game mustn't land on top of the project
    safe_output(&output_path(job), &job.project)?;
    let host = Platform::host() == Some(job.platform);
    let contents = Contents::of(&job.project, &job.files, &job.start_scene, job.online().is_some())?;
    if contents.python() && !host {
        return Err(format!(
            "This game uses Python scripts, which can only be exported for this computer ({}).\nUse Luau or Rust scripts to export for other systems.",
            Platform::host().map(Platform::label).unwrap_or("this system")
        ));
    }
    if job.platform == Platform::Web && !contents.rust_scripts.is_empty() {
        return Err("This game uses Rust scripts, which can't run in a browser yet. Use Luau for web games.".into());
    }
    job.platform.check()?;
    let parts = if contents.parts.is_empty() { "none".into() } else { contents.parts.join(", ") };
    say(format!("Packing {} of the project's {} files: the ones the game uses. Extra engine parts it needs: {parts}", contents.files.len(), job.files.len()));
    std::fs::create_dir_all(&job.folder).map_err(|e| format!("Couldn't make {}: {e}", job.folder.display()))?;
    if job.platform == Platform::Web {
        let (js, wasm) = build_web_player(&contents, &say)?;
        say("Putting the game together...".into());
        return package_web(job, &contents, &js, &wasm);
    }
    //(without the editor's source there's nothing to build from: a copy of this editor)
    let (player, extras) = if source_dir().is_some() { build_player(job.platform, &contents, &say)? } else { this_editor()? };

    //Rust scripts, compiled for that system
    let scripts = if contents.rust_scripts.is_empty() {
        None
    } else {
        say("Compiling the Rust scripts...".into());
        Some(build_scripts(job, &contents.rust_scripts, host)?)
    };

    say("Putting the game together...".into());
    let out = package(job, &contents, &player, &extras, scripts.as_deref())?;
    if job.platform == Platform::Windows && job.installer {
        say("Making the installer...".into());
        let setup = make_installer(job, &out)?;
        say(format!("Installer: {}", setup.display()));
    }
    if contents.python() {
        say("This game uses Python, so the computer that runs it needs Python installed.".into());
    }
    Ok(out)
}

const MINGW_DLLS: [&str; 3] = ["libstdc++-6.dll", "libgcc_s_seh-1.dll", "libwinpthread-1.dll"];

/// This program, and what has to sit next to it (a Windows build made with MinGW, as the
/// installer's is, needs its runtime).
fn this_editor() -> Result<(PathBuf, Vec<PathBuf>), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let beside = MINGW_DLLS.iter().map(|dll| exe.with_file_name(dll)).filter(|dll| dll.is_file()).collect();
    Ok((exe, beside))
}

/// The folder the editor was compiled from, if it's still here (the players are built from it).
fn source_dir() -> Option<PathBuf> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    dir.join("Cargo.toml").is_file().then_some(dir)
}

/// Where tools usually are; an app started from Finder doesn't get the shell's PATH.
fn search_path() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    for extra in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/Applications/Docker.app/Contents/Resources/bin"] {
        dirs.push(PathBuf::from(extra));
    }
    dirs.push(crate::project::home().join("emsdk").join("upstream").join("emscripten"));
    dirs.push(crate::project::home().join(".cargo").join("bin"));
    dirs
}

fn find_tool(name: &str) -> Option<PathBuf> {
    let file = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    search_path().into_iter().map(|d| d.join(&file)).find(|p| p.is_file())
}

fn path_env() -> std::ffi::OsString {
    std::env::join_paths(search_path()).unwrap_or_default()
}

/// Runs a command; gives back its output, or the end of its errors.
fn run_command(command: &mut Command) -> Result<String, String> {
    run_with_path(command, &path_env())
}

fn run_with_path(command: &mut Command, path: &std::ffi::OsStr) -> Result<String, String> {
    let output = command.env("PATH", path).output().map_err(|e| format!("Couldn't run {:?}: {e}", command.get_program()))?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr);
    if output.status.success() {
        return Ok(text);
    }
    let lines: Vec<&str> = text.lines().collect();
    let errors: Vec<&str> = lines.iter().filter(|l| l.to_lowercase().contains("error")).take(12).copied().collect();
    Err(if errors.is_empty() { &lines[lines.len().saturating_sub(12)..] } else { &errors }.join("\n"))
}

/// Lets a file be run as a program (Windows goes by its name).
fn make_executable(_file: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(_file, std::fs::Permissions::from_mode(0o755));
    }
}

/// rustup's stable toolchain with `target` added; gives back rustup and the toolchain's rustc.
fn toolchain(target: &str, say: &dyn Fn(String)) -> Result<(PathBuf, PathBuf), String> {
    let rustup = find_tool("rustup").ok_or("Exporting for other systems needs Rust from https://rustup.rs")?;
    let sysroot = match run_command(Command::new(&rustup).args(["run", "stable", "rustc", "--print", "sysroot"])) {
        Ok(s) => s,
        Err(_) => {
            say("Installing Rust's stable toolchain (once)...".into());
            run_command(Command::new(&rustup).args(["toolchain", "install", "stable", "--profile", "minimal"]))?;
            run_command(Command::new(&rustup).args(["run", "stable", "rustc", "--print", "sysroot"]))?
        }
    };
    let sysroot = PathBuf::from(sysroot.trim());
    let installed = run_command(Command::new(&rustup).args(["target", "list", "--installed", "--toolchain", "stable"])).unwrap_or_default();
    if !installed.lines().any(|l| l.trim() == target) {
        say(format!("Adding Rust's {target} target (once)..."));
        run_command(Command::new(&rustup).args(["target", "add", "--toolchain", "stable", target]))?;
    }
    let rustc = sysroot.join("bin").join(format!("rustc{}", std::env::consts::EXE_SUFFIX));
    Ok((rustup, rustc))
}

/// A cargo command for `platform`, set up to cross-compile from here.
fn cross_cargo(platform: Platform, dir: &Path, say: &dyn Fn(String)) -> Result<Command, String> {
    let (rustup, rustc) = toolchain(platform.target(), say)?;
    //(through rustup, which lets Rust's own strip find its libraries)
    let mut command = Command::new(rustup);
    command.args(["run", "stable", "cargo"]).current_dir(dir).env("RUSTC", rustc);
    if platform == Platform::Windows {
        let gcc = find_tool("x86_64-w64-mingw32-gcc").ok_or("Exporting for Windows needs MinGW: brew install mingw-w64")?;
        command.env("CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER", gcc);
        //fermium links SDL by its MSVC name; sdl_alias holds MinGW's build under that name
        command.env("RUSTFLAGS", format!("-L {}", sdl_alias().display()));
    }
    Ok(command)
}

fn players_dir() -> PathBuf {
    mobius_folder().join("players")
}

fn sdl_alias() -> PathBuf {
    players_dir().join("sdl-alias")
}

/// `cargo build`, for a player with just the parts a game needs.
fn player_build(contents: &Contents) -> Vec<String> {
    ["build", "--profile", PROFILE, "--no-default-features", "--features", &contents.parts.join(",")].map(String::from).to_vec()
}

/// Compiles the player for `platform`; gives back it and any files that must sit next to it.
fn build_player(platform: Platform, contents: &Contents, say: &dyn Fn(String)) -> Result<(PathBuf, Vec<PathBuf>), String> {
    let source = source_dir().ok_or("Exporting for other systems needs the editor's source code on this computer")?;
    if platform == Platform::Linux {
        return Ok((build_in_docker(&source, contents, say)?, Vec::new()));
    }
    say(format!("Compiling the {} player (the first time takes a few minutes)...", platform.label()));
    let target_dir = players_dir().join("target");
    let build = |say: &dyn Fn(String)| -> Result<String, String> {
        run_command(
            cross_cargo(platform, &source, say)?
                .args(player_build(contents))
                .args(["--target", platform.target(), "--target-dir"])
                .arg(&target_dir),
        )
    };
    if let Err(e) = build(say) {
        if !(platform == Platform::Windows && e.contains("SDL2-static")) {
            return Err(e);
        }
        //first Windows build: SDL is built now, so give it the name fermium looks for and go again
        let built = std::fs::read_dir(target_dir.join(platform.target()).join(PROFILE).join("build"))
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|d| d.path().join("out").join("lib").join("libSDL2.a"))
            .find(|p| p.is_file() && p.to_string_lossy().contains("fermium"))
            .ok_or_else(|| format!("SDL didn't build for Windows:\n{e}"))?;
        std::fs::create_dir_all(sdl_alias()).map_err(|e| e.to_string())?;
        std::fs::copy(built, sdl_alias().join("libSDL2-static.a")).map_err(|e| e.to_string())?;
        build(say)?;
    }
    let exe = if platform == Platform::Windows { "mobius-editor.exe" } else { "mobius-editor" };
    let player = target_dir.join(platform.target()).join(PROFILE).join(exe);
    let extras = if platform == Platform::Windows { mingw_dlls()? } else { Vec::new() };
    Ok((player, extras))
}

/// The MinGW runtime the Windows player needs (Luau is C++).
fn mingw_dlls() -> Result<Vec<PathBuf>, String> {
    let gcc = find_tool("x86_64-w64-mingw32-gcc").ok_or("MinGW isn't installed")?;
    let lib = run_command(Command::new(&gcc).arg("-print-file-name=libstdc++-6.dll"))?;
    let lib = PathBuf::from(lib.trim());
    let dirs = [lib.parent().map(Path::to_path_buf).unwrap_or_default(), lib.parent().and_then(Path::parent).map(|p| p.join("bin")).unwrap_or_default()];
    MINGW_DLLS.iter()
        .map(|name| dirs.iter().map(|d| d.join(name)).find(|p| p.is_file()).ok_or_else(|| format!("Couldn't find MinGW's {name}")))
        .collect()
}

const LINUX_IMAGE: &str = "mobius-linux-builder";
const LINUX_DOCKERFILE: &str = "FROM rust:1-bookworm
RUN apt-get update && apt-get install -y --no-install-recommends cmake libx11-dev libxext-dev libxrandr-dev \
    libxcursor-dev libxi-dev libxss-dev libxfixes-dev libxinerama-dev libwayland-dev libxkbcommon-dev \
    libegl1-mesa-dev libgl1-mesa-dev libasound2-dev libpulse-dev libdbus-1-dev libudev-dev && rm -rf /var/lib/apt/lists/*
";

/// The Linux build image, made once: Rust plus the headers SDL and audio need.
fn linux_image(docker: &Path, say: &dyn Fn(String)) -> Result<(), String> {
    run_command(Command::new(docker).arg("info")).map_err(|_| "Docker isn't running: open Docker Desktop and try again".to_string())?;
    if run_command(Command::new(docker).args(["image", "inspect", LINUX_IMAGE])).is_ok() {
        return Ok(());
    }
    say("Setting up Docker for Linux builds (once, a few minutes)...".into());
    let dir = players_dir().join("docker");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("Dockerfile"), LINUX_DOCKERFILE).map_err(|e| e.to_string())?;
    run_command(Command::new(docker).args(["build", "--platform", "linux/amd64", "-t", LINUX_IMAGE]).arg(&dir))?;
    Ok(())
}

fn docker_run(docker: &Path, mounts: &[(PathBuf, &str)], script: &str) -> Result<String, String> {
    let mut command = Command::new(docker);
    command.args(["run", "--rm", "--platform", "linux/amd64", "-v", "mobius-cargo-registry:/usr/local/cargo/registry"]);
    for (host, inside) in mounts {
        command.arg("-v").arg(format!("{}:{inside}", host.display()));
    }
    command.args([LINUX_IMAGE, "bash", "-c", script]);
    run_command(&mut command)
}

fn build_in_docker(source: &Path, contents: &Contents, say: &dyn Fn(String)) -> Result<PathBuf, String> {
    let docker = find_tool("docker").ok_or("Exporting for Linux needs Docker Desktop")?;
    linux_image(&docker, say)?;
    say("Compiling the Linux player in Docker (the first time takes a while)...".into());
    //the editor's folder and its neighbours, so a local engine checkout next to it is found too
    let parent = source.parent().ok_or("The editor's source has no parent folder")?;
    let name = source.file_name().ok_or("Odd source folder")?.to_string_lossy();
    let out = players_dir().join("linux");
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    docker_run(
        &docker,
        &[(parent.to_path_buf(), "/src"), (out.clone(), "/out")],
        &format!("set -e; cd '/src/{name}'; CARGO_TARGET_DIR=/out/target cargo {}; cp /out/target/player/mobius-editor /out/mobius-player", player_build(contents).join(" ")),
    )?;
    Ok(out.join("mobius-player"))
}

// ---- the web ----

/// Emscripten's own folder (emcc and tools/file_packager.py are in it), from Homebrew or emsdk.
fn emscripten_dir() -> Option<PathBuf> {
    let emcc = find_tool("emcc")?;
    //Homebrew's emcc is a small script in bin/ that runs the real one from libexec/
    let real = std::fs::canonicalize(&emcc).unwrap_or(emcc);
    let dir = real.parent()?.to_path_buf();
    if dir.join("tools").join("file_packager.py").is_file() {
        return Some(dir);
    }
    let libexec = dir.parent()?.join("libexec");
    libexec.join("tools").join("file_packager.py").is_file().then_some(libexec)
}

/// Compiles the player for the browser; gives back its .js and .wasm.
fn build_web_player(contents: &Contents, say: &dyn Fn(String)) -> Result<(PathBuf, PathBuf), String> {
    let source = source_dir().ok_or("Exporting for the web needs the editor's source code on this computer")?;
    emscripten_dir().ok_or("Exporting for the web needs Emscripten: brew install emscripten")?;
    say("Compiling the web player (the first time takes a few minutes)...".into());
    //fermium asks sdl2-config how to link SDL2; Emscripten's port is just -lSDL2
    let fake = players_dir().join("web-bin");
    write_file(&fake.join("sdl2-config"), "#!/bin/sh\necho -lSDL2\n")?;
    make_executable(&fake.join("sdl2-config"));
    let target_dir = players_dir().join("target");
    let mut command = cross_cargo(Platform::Web, &source, say)?;
    command.args(player_build(contents)).args(["--target", Platform::Web.target(), "--target-dir"]).arg(&target_dir);
    let path = std::env::join_paths(std::iter::once(fake).chain(search_path())).unwrap_or_default();
    run_with_path(&mut command, &path)?;
    let out = target_dir.join(Platform::Web.target()).join(PROFILE);
    //newer Emscripten names the .wasm after the crate (mobius_editor), older after the binary
    let wasm = ["mobius_editor.wasm", "mobius-editor.wasm"].iter().map(|n| out.join(n)).find(|p| p.is_file())
        .ok_or_else(|| format!("The web build made no .wasm file in {}", out.display()))?;
    Ok((out.join("mobius-editor.js"), wasm))
}

const WEB_PAGE: &str = include_str!("page.html");

/// Where the exported game goes: a .app on a Mac, otherwise a folder named after the game.
fn output_path(job: &Job) -> PathBuf {
    if job.platform.is_mac() {
        job.folder.join(format!("{}.app", job.name))
    } else {
        job.folder.join(&job.name)
    }
}

/// An export replaces what's at `out`: that mustn't be the project, a folder holding it, or
/// anything that isn't a game exported before (another project, say).
fn safe_output(out: &Path, project: &Path) -> Result<(), String> {
    let full = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let (out_full, project_full) = (full(out), full(project));
    if project_full.starts_with(&out_full) {
        return Err(format!(
            "The game would replace the project itself ({}). Export into another folder, or give the game another name.",
            out.display()
        ));
    }
    if out.join("project.json").is_file() || out.join("scenes").is_dir() {
        return Err(format!(
            "{} is a Mobius project, not an exported game, so it won't be replaced. Export into another folder, or give the game another name.",
            out.display()
        ));
    }
    Ok(())
}

/// Clears the folder an earlier export left, after checking it is one (see `safe_output`).
fn replace_output(out: &Path, project: &Path) -> Result<(), String> {
    safe_output(out, project)?;
    if out.exists() {
        std::fs::remove_dir_all(out).map_err(|e| format!("Couldn't replace {}: {e}", out.display()))?;
    }
    Ok(())
}

/// A web game: the page, the player, and the project packed into game.data.
fn package_web(job: &Job, contents: &Contents, js: &Path, wasm: &Path) -> Result<PathBuf, String> {
    let out = job.folder.join(&job.name);
    replace_output(&out, &job.project)?;
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    //the loader looks for the .wasm by the name the .js was built with
    let script = std::fs::read_to_string(js).map_err(|e| format!("Couldn't read {}: {e}", js.display()))?
        .replace("mobius-editor.wasm", "game.wasm")
        .replace("mobius_editor.wasm", "game.wasm");
    std::fs::write(out.join("game.js"), script).map_err(|e| e.to_string())?;
    std::fs::copy(wasm, out.join("game.wasm")).map_err(|e| format!("Couldn't copy {}: {e}", wasm.display()))?;
    std::fs::write(out.join("index.html"), WEB_PAGE.replace("{name}", &job.name)).map_err(|e| e.to_string())?;

    //what goes in the game's file system: the project, without editor files
    let stage = players_dir().join("web-stage");
    let _ = std::fs::remove_dir_all(&stage);
    copy_project(job, contents, &stage)?;
    let emscripten = emscripten_dir().ok_or("Emscripten isn't installed")?;
    let python = find_tool("python3").ok_or("Packing the web game needs python3")?;
    run_command(
        Command::new(python)
            .arg(emscripten.join("tools").join("file_packager.py"))
            .arg(out.join("game.data"))
            .arg("--preload")
            .arg(format!("{}@/project", stage.display()))
            .arg(format!("--js-output={}", out.join("game.data.js").display())),
    )?;
    let _ = std::fs::remove_dir_all(&stage);
    Ok(out)
}

/// Compiles the project's Rust scripts for the export's system; gives back the library.
fn build_scripts(job: &Job, scripts: &[String], host: bool) -> Result<PathBuf, String> {
    let dir = crate::scripting::rust::write_crate(&job.project, scripts)?;
    let name = job.platform.library_name();
    if host {
        run_command(Command::new(find_tool("cargo").ok_or("Rust scripts need Rust installed")?).current_dir(&dir).args(["build", "--release"]))
            .map_err(|e| format!("Rust scripts didn't compile:\n{e}"))?;
        return Ok(dir.join("target").join("release").join(name));
    }
    if job.platform == Platform::Linux {
        let docker = find_tool("docker").ok_or("Needs Docker")?;
        linux_image(&docker, &|_| {})?;
        docker_run(
            &docker,
            &[(job.project.clone(), "/project")],
            "set -e; cd /project/.mobius/rust_scripts; CARGO_TARGET_DIR=target/linux cargo build --release",
        )
        .map_err(|e| format!("Rust scripts didn't compile:\n{e}"))?;
        return Ok(dir.join("target").join("linux").join("release").join(name));
    }
    run_command(cross_cargo(job.platform, &dir, &|_| {})?.args(["build", "--release", "--target", job.platform.target()]))
        .map_err(|e| format!("Rust scripts didn't compile:\n{e}"))?;
    Ok(dir.join("target").join(job.platform.target()).join("release").join(name))
}

/// Lays the game out in the chosen folder: a .app on a Mac, otherwise a folder with the
/// program, anything it needs, and the project.
fn package(job: &Job, contents: &Contents, player: &Path, extras: &[PathBuf], scripts: Option<&Path>) -> Result<PathBuf, String> {
    let name = &job.name;
    let (out, bin_dir, data_dir) = if job.platform.is_mac() {
        let app = job.folder.join(format!("{name}.app"));
        (app.clone(), app.join("Contents").join("MacOS"), app.join("Contents").join("Resources").join("project"))
    } else {
        let dir = job.folder.join(name);
        (dir.clone(), dir.clone(), dir.join("project"))
    };
    replace_output(&out, &job.project)?;
    std::fs::create_dir_all(&bin_dir).map_err(|e| e.to_string())?;
    let exe = if job.platform == Platform::Windows { format!("{name}.exe") } else { name.clone() };
    std::fs::copy(player, bin_dir.join(&exe)).map_err(|e| format!("Couldn't copy the player: {e}"))?;
    for extra in extras {
        let copy = bin_dir.join(extra.file_name().unwrap_or_default());
        std::fs::copy(extra, &copy).map_err(|e| e.to_string())?;
        //MinGW's DLLs come with their debug info (libstdc++ is 26 MB of it)
        if let Some(strip) = find_tool("x86_64-w64-mingw32-strip") {
            let _ = run_command(Command::new(strip).arg("--strip-unneeded").arg(&copy));
        }
    }
    copy_project(job, contents, &data_dir)?;
    if let Some(lib) = scripts {
        let prebuilt = data_dir.join(".mobius").join("prebuilt");
        std::fs::create_dir_all(&prebuilt).map_err(|e| e.to_string())?;
        std::fs::copy(lib, prebuilt.join(job.platform.library_name())).map_err(|e| format!("Couldn't copy the Rust scripts: {e}"))?;
    }
    if job.platform.is_mac() {
        let plist = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n<key>CFBundleExecutable</key><string>{name}</string>\n<key>CFBundleIdentifier</key><string>com.mobius.{id}</string>\n<key>CFBundleName</key><string>{name}</string>\n<key>CFBundlePackageType</key><string>APPL</string>\n<key>CFBundleVersion</key><string>1.0</string>\n<key>NSHighResolutionCapable</key><true/>\n</dict>\n</plist>\n",
            id = name.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_lowercase()
        );
        std::fs::write(out.join("Contents").join("Info.plist"), plist).map_err(|e| e.to_string())?;
    }
    make_executable(&bin_dir.join(&exe));
    Ok(out)
}

/// Whether this computer can make Windows installers (with NSIS's makensis).
pub fn can_make_installer() -> bool {
    find_tool("makensis").is_some()
}

/// Makes `<name> Setup.exe` next to the exported Windows game folder `game`: an installer that
/// puts the game in the player's own programs folder (no administrator needed), with a Start
/// menu entry, a desktop shortcut and an uninstaller in Settings -> Apps. The game's saves are
/// kept apart (in the player's .mobius folder), so uninstalling leaves them.
fn make_installer(job: &Job, game: &Path) -> Result<PathBuf, String> {
    let makensis = find_tool("makensis").ok_or("Making a Windows installer needs NSIS: brew install nsis (or nsis.sourceforge.io on Windows)")?;
    let setup = job.folder.join(format!("{} Setup.exe", job.name));
    let script = installer_script(&job.name, game, &setup);
    let nsi = job.folder.join(format!(".{}-installer.nsi", job.name));
    std::fs::write(&nsi, script).map_err(|e| format!("Couldn't write the installer script: {e}"))?;
    //(makensis crashes on macOS when no locale is set)
    let made = run_command(Command::new(makensis).arg("-V2").arg(&nsi).env("LC_ALL", "en_US.UTF-8").env("LANG", "en_US.UTF-8"));
    let _ = std::fs::remove_file(&nsi);
    made.map_err(|e| format!("Couldn't make the installer:\n{e}"))?;
    Ok(setup)
}

/// The NSIS script for `make_installer`.
fn installer_script(name: &str, game: &Path, setup: &Path) -> String {
    //NSIS strings: $ starts a variable and " ends the string
    let text = |s: &str| s.replace('$', "$$").replace('"', "$\\\"");
    let path = |p: &Path| text(&p.to_string_lossy());
    //the uninstall entry's key: letters and digits only
    let key: String = name.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let key = if key.is_empty() { "MobiusGame".to_string() } else { format!("Mobius{key}") };
    INSTALLER_NSI
        .replace("{name}", &text(name))
        .replace("{key}", &key)
        .replace("{game}", &path(game))
        .replace("{setup}", &path(setup))
}

const INSTALLER_NSI: &str = include_str!("installer.nsi");

/// The cargo profile players are built with (see Cargo.toml).
const PROFILE: &str = "player";

/// Copies the files the game uses, and writes its `game.json`. Scenes lose their spacing (it's
/// there to make them readable; JSON doesn't need it).
fn copy_project(job: &Job, contents: &Contents, to: &Path) -> Result<(), String> {
    for file in &contents.files {
        let (from, to) = (job.project.join(file), to.join(file));
        if file.ends_with(".wscene") {
            let scene = std::fs::read_to_string(&from).map_err(|e| format!("Couldn't read {file}: {e}"))?;
            let scene: serde_json::Value = serde_json::from_str(&scene).map_err(|e| format!("{file}: {e}"))?;
            write_file(&to, &scene.to_string())?;
            continue;
        }
        if let Some(folder) = to.parent() {
            std::fs::create_dir_all(folder).map_err(|e| format!("Couldn't make {}: {e}", folder.display()))?;
        }
        std::fs::copy(&from, &to).map_err(|e| format!("Couldn't copy {file}: {e}"))?;
    }
    write_file(&to.join("game.json"), &game_json(job)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_over_the_project() {
        let dir = std::env::temp_dir().join("mobius-export-guard");
        let project = dir.join("Game");
        let other = dir.join("Other");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("project.json"), "{}").unwrap();
        //exporting "Game" into the projects folder would be the project itself
        assert!(safe_output(&dir.join("Game"), &project).is_err());
        assert!(safe_output(&dir, &project).is_err());
        //another project of the same name
        assert!(safe_output(&other, &project).is_err());
        //a fresh folder, or one inside the project, is fine
        assert!(safe_output(&dir.join("Game Export"), &project).is_ok());
        assert!(safe_output(&project.join("build").join("Game"), &project).is_ok());
    }

    /// Exports EXPORT_PROJECT (its `project.json` says which scene) into EXPORT_FOLDER, for
    /// EXPORT_PLATFORM ("MacArm", "Web"...), with no editor open.
    #[test]
    #[ignore]
    fn export() {
        let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("no {name}"));
        let project = PathBuf::from(var("EXPORT_PROJECT"));
        let settings = crate::project::ProjectSettings::load(&project);
        let (send, lines) = mpsc::channel();
        let job = Job {
            platform: Platform::named(&var("EXPORT_PLATFORM")).unwrap(),
            folder: var("EXPORT_FOLDER").into(),
            files: crate::files::list(&project).0,
            name: game_name(&settings.name, &project),
            start_scene: settings.start_scene,
            project,
            installer: false,
        };
        let made = run(&job, &send);
        for line in lines.try_iter() {
            if let Message::Line(line) = line {
                println!("{line}");
            }
        }
        println!("{}", made.unwrap().display());
    }
}
