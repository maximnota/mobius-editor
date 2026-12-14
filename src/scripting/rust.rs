//! Rust scripts. On Play, every .rs script in the scene is compiled (with cargo) into one small
//! library in `<project>/.mobius/rust_scripts`, which the editor loads. Scripts reach the scene
//! through a table of functions (`Api`), so the library needs no dependencies and builds fast.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver};

use glam::Vec4;
use libloading::Library;
use mlua::{MultiValue, Value};

use super::{bridge, Field, Language, Level};
use crate::scene::EntityId;

/// Must match `templates/mobius_api.rs`.
#[repr(C)]
pub struct Api {
    ctx: *mut std::ffi::c_void,
    me: u64,
    dt: f32,
    time: f32,
    get: extern "C" fn(u64, u32, *mut f32) -> bool,
    set: extern "C" fn(u64, u32, *const f32) -> bool,
    find: extern "C" fn(*const u8, usize) -> u64,
    name: extern "C" fn(u64, *mut u8, usize) -> usize,
    key: extern "C" fn(*const u8, usize, bool) -> bool,
    mouse: extern "C" fn(u32, bool) -> bool,
    mouse_position: extern "C" fn(*mut f32),
    log: extern "C" fn(*const u8, usize, bool),
    spawn: extern "C" fn(*const u8, usize) -> u64,
    instantiate: extern "C" fn(u64) -> u64,
    destroy: extern "C" fn(u64),
    overlaps: extern "C" fn(u64, u64) -> bool,
    play_sound: extern "C" fn(*const u8, usize, f32),
    save_text: extern "C" fn(*const u8, usize, *const u8, usize) -> bool,
    save_number: extern "C" fn(*const u8, usize, f64) -> bool,
    load: extern "C" fn(*const u8, usize, *mut u8, usize) -> usize,
    mouse_world: extern "C" fn(*mut f32),
    roblox: extern "C" fn(u32, *const Raw, usize, *mut std::ffi::c_void, Sink),
    release: extern "C" fn(u64),
}

/// A value of Roblox's API on its way to or from a script.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Raw {
    kind: u32,
    /// The object's or kept value's number, or the function the script gave.
    id: u64,
    number: f64,
    text: *const u8,
    length: usize,
}

const NIL: u32 = 0;
const BOOL: u32 = 1;
const NUMBER: u32 = 2;
const TEXT: u32 = 3;
const KEPT: u32 = 4;
const OBJECT: u32 = 5;
const LIST: u32 = 6;
const FUNCTION: u32 = 7;
const ERROR: u32 = 8;

/// Takes a result while it's still there to be read.
type Sink = extern "C" fn(*mut std::ffi::c_void, *const Raw);
/// Calls a function a script gave: which one, its arguments, and where the result goes.
type Invoke = unsafe extern "C" fn(*const Api, u64, *const Raw, usize, *mut std::ffi::c_void, Sink);

thread_local! {
    /// Luau values the scripts hold, by number.
    static KEPT_VALUES: RefCell<(u64, HashMap<u64, Value>)> = RefCell::default();
}

fn keep(value: Value) -> u64 {
    KEPT_VALUES.with(|k| {
        let (last, values) = &mut *k.borrow_mut();
        *last += 1;
        values.insert(*last, value);
        *last
    })
}

extern "C" fn api_release(id: u64) {
    if !cfg!(feature = "roblox") {
        return;
    }
    //(dropped once the borrow is over: it may run Luau's collector)
    let _value = KEPT_VALUES.with(|k| k.borrow_mut().1.remove(&id));
}

#[derive(Default)]
struct Held {
    text: Vec<mlua::LuaString>,
    lists: Vec<Vec<Raw>>,
}

impl Raw {
    fn new(kind: u32) -> Raw {
        Raw { kind, id: 0, number: 0.0, text: std::ptr::null(), length: 0 }
    }

    /// `value` as scripts read it. What its text and items are in goes to `held`, and has to
    /// last as long as it's used.
    fn of(value: Value, held: &mut Held) -> Raw {
        let text = |kind, bytes: &[u8]| Raw { text: bytes.as_ptr(), length: bytes.len(), ..Raw::new(kind) };
        match value {
            Value::Nil => Raw::new(NIL),
            Value::Boolean(b) => Raw { number: b as u8 as f64, ..Raw::new(BOOL) },
            Value::Integer(i) => Raw { number: i as f64, ..Raw::new(NUMBER) },
            Value::Number(number) => Raw { number, ..Raw::new(NUMBER) },
            Value::String(s) => {
                let raw = text(TEXT, &s.as_bytes());
                held.text.push(s);
                raw
            }
            other => match bridge::list(&other) {
                Some(items) => {
                    let raws = Raw::all(items, held);
                    let raw = Raw { text: raws.as_ptr().cast(), length: raws.len(), ..Raw::new(LIST) };
                    held.lists.push(raws);
                    raw
                }
                None => Raw { id: keep(other), ..Raw::new(KEPT) },
            },
        }
    }

    fn all(values: Vec<Value>, held: &mut Held) -> Vec<Raw> {
        values.into_iter().map(|v| Raw::of(v, held)).collect()
    }

    /// Safety: text and lists point to what the script is keeping alive for this call.
    unsafe fn read(&self) -> Result<Value, String> {
        Ok(match self.kind {
            BOOL => Value::Boolean(self.number != 0.0),
            NUMBER => Value::Number(self.number),
            TEXT => Value::String(bridge::lua()?.create_string(unsafe { text(self.text, self.length) }).map_err(|e| e.to_string())?),
            KEPT => KEPT_VALUES.with(|k| k.borrow().1.get(&self.id).cloned()).ok_or("That value is from a game that has ended")?,
            OBJECT => bridge::instance(self.id)?,
            LIST => {
                let items = unsafe { Raw::read_all(self.text.cast(), self.length) }?;
                Value::Table(bridge::lua()?.create_sequence_from(items).map_err(|e| e.to_string())?)
            }
            FUNCTION => {
                let (id, me) = (self.id, RUNNING.get());
                let function = bridge::lua()?.create_function(move |_, args: MultiValue| invoke(id, me, args).map_err(mlua::Error::runtime));
                Value::Function(function.map_err(|e| e.to_string())?)
            }
            _ => Value::Nil,
        })
    }

    unsafe fn read_all(first: *const Raw, count: usize) -> Result<Vec<Value>, String> {
        let raws = if count == 0 { &[] } else { unsafe { std::slice::from_raw_parts(first, count) } };
        raws.iter().map(|r| unsafe { r.read() }).collect()
    }
}

thread_local! {
    /// The object whose script is running, and the library's way of calling scripts' functions.
    static RUNNING: Cell<EntityId> = const { Cell::new(0) };
    static INVOKE: Cell<Option<Invoke>> = const { Cell::new(None) };
}

/// Luau calls a function a script gave it (an event happened, a task's time came...).
fn invoke(function: u64, me: EntityId, args: MultiValue) -> Result<Value, String> {
    let Some(invoke) = INVOKE.get() else { return Ok(Value::Nil) };
    extern "C" fn take(result: *mut std::ffi::c_void, raw: *const Raw) {
        // Safety: `result` is the one below, and `raw` is the script's for this call.
        unsafe { *result.cast::<Result<Value, String>>() = (*raw).read() };
    }
    let mut result: Result<Value, String> = Ok(Value::Nil);
    let mut held = Held::default();
    let args = Raw::all(args.into_iter().collect(), &mut held);
    // Safety: the library is still open while its game runs.
    unsafe { invoke(&Api::new(me, 0.0), function, args.as_ptr(), args.len(), (&raw mut result).cast(), take) };
    result
}

const GLOBAL: u32 = 0;
const GET: u32 = 1;
const SET: u32 = 2;
const CALL: u32 = 3;

/// Everything scripts do with Roblox's API: `what` to do with `values`.
extern "C" fn api_roblox(what: u32, values: *const Raw, count: usize, result: *mut std::ffi::c_void, sink: Sink) {
    if !cfg!(feature = "roblox") {
        let error = "this build of the game has no Roblox API";
        return sink(result, &Raw { text: error.as_ptr(), length: error.len(), ..Raw::new(ERROR) });
    }
    let run = || -> Result<Value, String> {
        // Safety: the script passes its own live array.
        let mut values = unsafe { Raw::read_all(values, count) }?.into_iter();
        let mut next = || values.next().unwrap_or(Value::Nil);
        match what {
            GLOBAL => bridge::global(&bridge::text(&next())),
            GET => bridge::get(&next(), next()),
            SET => bridge::set(&next(), next(), next()).map(|_| Value::Nil),
            CALL => bridge::call(&next(), values.collect()),
            op => bridge::operate(["+", "-", "*", "/"][op as usize % 4], next(), next()),
        }
    };
    let mut held = Held::default();
    match run() {
        Ok(value) => sink(result, &Raw::of(value, &mut held)),
        Err(e) => sink(result, &Raw { text: e.as_ptr(), length: e.len(), ..Raw::new(ERROR) }),
    }
}

impl Api {
    fn new(me: EntityId, dt: f32) -> Api {
        Api {
            ctx: std::ptr::null_mut(),
            me,
            dt,
            time: super::time(),
            get: api_get,
            set: api_set,
            find: api_find,
            name: api_name,
            key: api_key,
            mouse: api_mouse,
            mouse_position: api_mouse_position,
            log: api_log,
            spawn: api_spawn,
            instantiate: api_instantiate,
            destroy: api_destroy,
            overlaps: api_overlaps,
            play_sound: api_play_sound,
            save_text: api_save_text,
            save_number: api_save_number,
            load: api_load,
            mouse_world: api_mouse_world,
            roblox: api_roblox,
            release: api_release,
        }
    }
}

/// Safety for all of these: the script library passes pointers to its own live buffers.
unsafe fn text<'a>(ptr: *const u8, len: usize) -> &'a str {
    if ptr.is_null() {
        return "";
    }
    unsafe { std::str::from_utf8(std::slice::from_raw_parts(ptr, len)).unwrap_or("") }
}

extern "C" fn api_get(id: u64, field: u32, out: *mut f32) -> bool {
    let Some(v) = Field::from_index(field).and_then(|f| super::get(id, f)) else { return false };
    unsafe { std::ptr::copy_nonoverlapping(v.to_array().as_ptr(), out, 4) };
    true
}

extern "C" fn api_set(id: u64, field: u32, value: *const f32) -> bool {
    let Some(field) = Field::from_index(field) else { return false };
    let mut v = [0.0f32; 4];
    unsafe { std::ptr::copy_nonoverlapping(value, v.as_mut_ptr(), 4) };
    super::set(id, field, Vec4::from_array(v))
}

extern "C" fn api_find(name: *const u8, len: usize) -> u64 {
    super::find(unsafe { text(name, len) }).unwrap_or(0)
}

extern "C" fn api_name(id: u64, out: *mut u8, capacity: usize) -> usize {
    let name = super::name(id).unwrap_or_default();
    let n = name.len().min(capacity);
    unsafe { std::ptr::copy_nonoverlapping(name.as_ptr(), out, n) };
    n
}

extern "C" fn api_key(name: *const u8, len: usize, pressed: bool) -> bool {
    match super::key(unsafe { text(name, len) }, pressed) {
        Ok(v) => v,
        Err(e) => {
            super::log(Level::Error, e);
            false
        }
    }
}

extern "C" fn api_mouse(button: u32, pressed: bool) -> bool {
    button < 3 && super::mouse(button as usize, pressed)
}

extern "C" fn api_mouse_position(out: *mut f32) {
    let p = super::mouse_position();
    unsafe {
        *out = p.x;
        *out.add(1) = p.y;
    }
}

extern "C" fn api_log(ptr: *const u8, len: usize, error: bool) {
    super::log(if error { Level::Error } else { Level::Info }, unsafe { text(ptr, len) });
}

extern "C" fn api_spawn(shape: *const u8, len: usize) -> u64 {
    match super::spawn(unsafe { text(shape, len) }) {
        Ok(id) => id,
        Err(e) => {
            super::log(Level::Error, e);
            0
        }
    }
}

extern "C" fn api_instantiate(id: u64) -> u64 {
    super::instantiate(id).unwrap_or(0)
}

extern "C" fn api_destroy(id: u64) {
    super::destroy(id);
}

extern "C" fn api_overlaps(a: u64, b: u64) -> bool {
    super::overlaps(a, b)
}

extern "C" fn api_mouse_world(out: *mut f32) {
    let p = super::mouse_world();
    unsafe { std::ptr::copy_nonoverlapping(p.to_array().as_ptr(), out, 3) };
}

extern "C" fn api_play_sound(path: *const u8, len: usize, volume: f32) {
    super::play_sound(unsafe { text(path, len) }, volume);
}

fn saved(key: &str, value: serde_json::Value) -> bool {
    match super::save(key, value) {
        Ok(()) => true,
        Err(e) => {
            super::log(Level::Error, e);
            false
        }
    }
}

extern "C" fn api_save_text(key: *const u8, len: usize, value: *const u8, value_len: usize) -> bool {
    let key = unsafe { text(key, len) };
    if value.is_null() {
        return saved(key, serde_json::Value::Null);
    }
    saved(key, unsafe { text(value, value_len) }.into())
}

extern "C" fn api_save_number(key: *const u8, len: usize, value: f64) -> bool {
    saved(unsafe { text(key, len) }, serde_json::Number::from_f64(value).map_or(serde_json::Value::Null, serde_json::Value::Number))
}

/// Writes the value as text (a number as its digits) and gives its length, which may be more
/// than `capacity` (then ask again with room for it); usize::MAX if nothing was saved.
extern "C" fn api_load(key: *const u8, len: usize, out: *mut u8, capacity: usize) -> usize {
    let value = match super::load(unsafe { text(key, len) }) {
        Some(serde_json::Value::String(t)) => t,
        Some(serde_json::Value::Number(n)) => n.to_string(),
        Some(serde_json::Value::Bool(b)) => b.to_string(),
        _ => return usize::MAX,
    };
    let n = value.len().min(capacity);
    unsafe { std::ptr::copy_nonoverlapping(value.as_ptr(), out, n) };
    value.len()
}

type ScriptFn = unsafe extern "C" fn(*const Api) -> bool;

/// The scripts' library. (Shared: a Roblox place's server and client both run scripts from it.)
struct Compiled {
    /// Each script's start and update. They're in `library`, which is dropped last.
    scripts: HashMap<String, (Option<ScriptFn>, Option<ScriptFn>)>,
    _library: Library,
}

impl Drop for Compiled {
    fn drop(&mut self) {
        INVOKE.set(None);
        KEPT_VALUES.take();
    }
}

#[derive(Clone)]
pub struct RustScripts {
    compiled: Rc<Compiled>,
    instances: Vec<String>,
}

impl RustScripts {
    pub fn open(path: &Path, scripts: &[String]) -> Result<Self, String> {
        // Safety: the library was just built from the generated crate, whose exports match these types.
        let library = unsafe { Library::new(path) }.map_err(|e| format!("Couldn't load the Rust scripts: {e}"))?;
        let mut table = HashMap::new();
        unsafe {
            if let Ok(init) = library.get::<unsafe extern "C" fn()>(b"mobius_init") {
                init();
            }
            INVOKE.set(library.get::<Invoke>(b"mobius_invoke").ok().map(|f| *f));
            for (i, script) in scripts.iter().enumerate() {
                let start = library.get::<ScriptFn>(format!("mobius_start_{i}").as_bytes()).ok().map(|s| *s);
                let update = library.get::<ScriptFn>(format!("mobius_update_{i}").as_bytes()).ok().map(|s| *s);
                table.insert(script.clone(), (start, update));
            }
        }
        Ok(Self { compiled: Rc::new(Compiled { scripts: table, _library: library }), instances: Vec::new() })
    }

    pub fn load(&mut self, script: &str) -> Result<usize, String> {
        if !self.compiled.scripts.contains_key(script) {
            return Err(format!("{script} wasn't compiled (press Stop and Play again)"));
        }
        self.instances.push(script.to_string());
        Ok(self.instances.len() - 1)
    }

    pub fn call(&mut self, handle: usize, entity: EntityId, dt: Option<f32>) -> Result<(), String> {
        let script = &self.instances[handle];
        let (start, update) = self.compiled.scripts[script];
        let Some(f) = (if dt.is_some() { update } else { start }) else { return Ok(()) };
        RUNNING.set(entity);
        // Safety: `f` comes from the loaded library, which is still open.
        if unsafe { f(&Api::new(entity, dt.unwrap_or(0.0))) } { Ok(()) } else { Err(format!("{script} stopped after an error")) }
    }
}

/// What this system calls the compiled scripts.
pub fn library_name() -> String {
    format!("{}mobius_scripts{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX)
}

/// The Rust scripts a scene uses.
pub fn used(scene: &crate::scene::Scene) -> Vec<String> {
    let scripts = scene.entities.iter().filter_map(super::script_of);
    let mut rust: Vec<String> = scripts.filter(|s| Language::of(s) == Some(Language::Rust)).map(String::from).collect();
    rust.sort();
    rust.dedup();
    rust
}

/// Writes the crate that wraps the scripts and runs cargo on it, off the main thread.
/// Gets back the built library's path, or the compiler's errors.
pub fn build(project: &Path, scripts: Vec<String>) -> Receiver<Result<PathBuf, String>> {
    let (send, receive) = mpsc::channel();
    let project = project.to_path_buf();
    std::thread::spawn(move || {
        let _ = send.send(build_now(&project, &scripts));
    });
    receive
}

/// Writes the crate that wraps the scripts, in `.mobius/rust_scripts`; gives back its folder.
pub fn write_crate(project: &Path, scripts: &[String]) -> Result<PathBuf, String> {
    let dir = project.join(".mobius").join("rust_scripts");
    let src = dir.join("src");
    std::fs::create_dir_all(&src).map_err(|e| e.to_string())?;
    let write = |path: PathBuf, text: &str| std::fs::write(&path, text).map_err(|e| format!("Couldn't write {}: {e}", path.display()));
    write(dir.join("Cargo.toml"), "[package]\nname = \"mobius_scripts\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\ncrate-type = [\"cdylib\"]\npath = \"src/lib.rs\"\n\n[profile.dev]\nopt-level = 1\n\n[workspace]\n")?;
    write(src.join("mobius.rs"), include_str!("templates/mobius_api.rs"))?;

    let mut lib = String::from("//! Generated by the Mobius editor from your Rust scripts; changes are overwritten.\n#![allow(unused)]\npub mod mobius;\npub use mobius as wrath; //(what it was called before)\n\n#[no_mangle]\npub extern \"C\" fn mobius_init() {\n    std::panic::set_hook(Box::new(|_| {}));\n}\npub use mobius::mobius_invoke;\n");
    for (i, script) in scripts.iter().enumerate() {
        let path = project.join(script);
        let source = std::fs::read_to_string(&path).map_err(|e| format!("Couldn't read {script}: {e}"))?;
        //relative to src/, so the crate builds wherever the project is (Docker too)
        lib.push_str(&format!("\n#[path = {:?}]\nmod script_{i};\n", format!("../../../{script}")));
        for function in ["start", "update"] {
            if source.contains(&format!("fn {function}(")) {
                lib.push_str(&format!(
                    "#[no_mangle]\npub extern \"C\" fn mobius_{function}_{i}(api: *const mobius::Api) -> bool {{\n    mobius::guard(api, |ctx| script_{i}::{function}(ctx)).is_some()\n}}\n"
                ));
            }
        }
    }
    write(src.join("lib.rs"), &lib)?;
    Ok(dir)
}

fn build_now(project: &Path, scripts: &[String]) -> Result<PathBuf, String> {
    let dir = write_crate(project, scripts)?;
    let output = Command::new("cargo")
        .args(["build", "--message-format", "short", "--manifest-path"])
        .arg(dir.join("Cargo.toml"))
        .output()
        .map_err(|e| format!("Couldn't run cargo (is Rust installed?): {e}"))?;
    if !output.status.success() {
        let errors: Vec<String> = String::from_utf8_lossy(&output.stderr)
            .lines()
            .filter(|l| l.contains("error") || l.contains("-->") || l.starts_with("  "))
            .map(String::from)
            .collect();
        return Err(format!("Rust scripts didn't compile:\n{}", errors.join("\n")));
    }

    let name = library_name();
    let built = dir.join("target").join("debug").join(&name);
    //load a fresh copy each time: the OS keeps handing back an already-loaded library by path
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let copy = dir.join("target").join(format!("loaded-{stamp}-{name}"));
    for old in std::fs::read_dir(dir.join("target")).into_iter().flatten().flatten() {
        if old.file_name().to_string_lossy().starts_with("loaded-") {
            let _ = std::fs::remove_file(old.path());
        }
    }
    std::fs::copy(&built, &copy).map_err(|e| format!("Couldn't copy the built scripts: {e}"))?;
    Ok(copy)
}
