//! The API Rust scripts use, compiled into the scripts' library by the Mobius editor.
//! (Generated: changes here are overwritten every time you press Play.)
#![allow(dead_code)]

use std::cell::Cell;
use std::ffi::c_void;
use std::ops::{Add, AddAssign, Div, Mul, Neg, Sub, SubAssign};
use std::rc::Rc;

/// The functions the editor hands the library. Must match the editor's `rust.rs`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Api {
    pub ctx: *mut c_void,
    pub me: u64,
    pub dt: f32,
    pub time: f32,
    pub get: extern "C" fn(id: u64, field: u32, out: *mut f32) -> bool,
    pub set: extern "C" fn(id: u64, field: u32, value: *const f32) -> bool,
    pub find: extern "C" fn(name: *const u8, len: usize) -> u64,
    pub name: extern "C" fn(id: u64, out: *mut u8, capacity: usize) -> usize,
    pub key: extern "C" fn(name: *const u8, len: usize, pressed: bool) -> bool,
    pub mouse: extern "C" fn(button: u32, pressed: bool) -> bool,
    pub mouse_position: extern "C" fn(out: *mut f32),
    pub log: extern "C" fn(text: *const u8, len: usize, error: bool),
    pub spawn: extern "C" fn(shape: *const u8, len: usize) -> u64,
    pub instantiate: extern "C" fn(id: u64) -> u64,
    pub destroy: extern "C" fn(id: u64),
    pub overlaps: extern "C" fn(a: u64, b: u64) -> bool,
    pub play_sound: extern "C" fn(path: *const u8, len: usize, volume: f32),
    pub save_text: extern "C" fn(key: *const u8, len: usize, value: *const u8, value_len: usize) -> bool,
    pub save_number: extern "C" fn(key: *const u8, len: usize, value: f64) -> bool,
    pub load: extern "C" fn(key: *const u8, len: usize, out: *mut u8, capacity: usize) -> usize,
    pub mouse_world: extern "C" fn(out: *mut f32),
    pub roblox: extern "C" fn(what: u32, values: *const Raw, count: usize, result: *mut c_void, sink: Sink),
    pub release: extern "C" fn(id: u64),
}

/// A colour, each part from 0 to 255 (more makes lights and emission glow).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const WHITE: Color = Color::rgb(255, 255, 255);
    pub const BLACK: Color = Color::rgb(0, 0, 0);

    pub const fn rgb(r: u8, g: u8, b: u8) -> Color {
        Color::rgba(r, g, b, 255)
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
        Color { r: r as f32, g: g as f32, b: b as f32, a: a as f32 }
    }

    /// "#ff8000", "ff8000cc" or "#f80"; white if it isn't a colour code.
    pub fn hex(code: &str) -> Color {
        let code = code.trim().trim_start_matches('#');
        let digits: Option<Vec<u8>> = code.chars().map(|c| c.to_digit(16).map(|d| d as u8)).collect();
        let bytes: Vec<u8> = match digits {
            Some(d) if d.len() == 3 || d.len() == 4 => d.iter().map(|x| x * 17).collect(),
            Some(d) if d.len() == 6 || d.len() == 8 => d.chunks(2).map(|p| p[0] * 16 + p[1]).collect(),
            _ => return Color::WHITE,
        };
        Color::rgba(bytes[0], bytes[1], bytes[2], bytes.get(3).copied().unwrap_or(255))
    }
}

/// A 3D vector.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

pub const fn vec3(x: f32, y: f32, z: f32) -> Vec3 {
    Vec3 { x, y, z }
}

impl Vec3 {
    pub const ZERO: Vec3 = vec3(0.0, 0.0, 0.0);
    pub const ONE: Vec3 = vec3(1.0, 1.0, 1.0);

    pub fn length(self) -> f32 {
        (self.x * self.x + self.y * self.y + self.z * self.z).sqrt()
    }

    pub fn normalize(self) -> Vec3 {
        let l = self.length();
        if l > 0.0 { self * (1.0 / l) } else { self }
    }
}

impl Add for Vec3 {
    type Output = Vec3;
    fn add(self, o: Vec3) -> Vec3 {
        vec3(self.x + o.x, self.y + o.y, self.z + o.z)
    }
}

impl Sub for Vec3 {
    type Output = Vec3;
    fn sub(self, o: Vec3) -> Vec3 {
        vec3(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}

impl Mul<f32> for Vec3 {
    type Output = Vec3;
    fn mul(self, s: f32) -> Vec3 {
        vec3(self.x * s, self.y * s, self.z * s)
    }
}

impl Neg for Vec3 {
    type Output = Vec3;
    fn neg(self) -> Vec3 {
        vec3(-self.x, -self.y, -self.z)
    }
}

impl AddAssign for Vec3 {
    fn add_assign(&mut self, o: Vec3) {
        *self = *self + o;
    }
}

impl SubAssign for Vec3 {
    fn sub_assign(&mut self, o: Vec3) {
        *self = *self - o;
    }
}

/// An object in the running scene.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Object(pub u64);

/// Everything a script can do. `me()` is the object the script is on.
pub struct Ctx<'a> {
    pub(crate) api: &'a Api,
}

const POSITION: u32 = 0;
const ROTATION: u32 = 1;
const SCALE: u32 = 2;
const COLOR: u32 = 3;
const ACTIVE: u32 = 4;

impl Ctx<'_> {
    pub fn me(&self) -> Object {
        Object(self.api.me)
    }

    /// An object as Roblox's API knows it: `ctx.instance(me).get("Transparency")`.
    pub fn instance(&self, o: Object) -> Value {
        Value::Object(o)
    }

    /// Seconds since the last frame.
    pub fn dt(&self) -> f32 {
        self.api.dt
    }

    /// Seconds since Play was pressed.
    pub fn time(&self) -> f32 {
        self.api.time
    }

    fn get(&self, o: Object, field: u32) -> [f32; 4] {
        let mut out = [0.0; 4];
        (self.api.get)(o.0, field, out.as_mut_ptr());
        out
    }

    fn set(&self, o: Object, field: u32, v: [f32; 4]) {
        (self.api.set)(o.0, field, v.as_ptr());
    }

    pub fn position(&self, o: Object) -> Vec3 {
        let v = self.get(o, POSITION);
        vec3(v[0], v[1], v[2])
    }

    pub fn set_position(&mut self, o: Object, p: Vec3) {
        self.set(o, POSITION, [p.x, p.y, p.z, 0.0]);
    }

    /// Euler angles in degrees.
    pub fn rotation(&self, o: Object) -> Vec3 {
        let v = self.get(o, ROTATION);
        vec3(v[0], v[1], v[2])
    }

    pub fn set_rotation(&mut self, o: Object, r: Vec3) {
        self.set(o, ROTATION, [r.x, r.y, r.z, 0.0]);
    }

    pub fn scale(&self, o: Object) -> Vec3 {
        let v = self.get(o, SCALE);
        vec3(v[0], v[1], v[2])
    }

    pub fn set_scale(&mut self, o: Object, s: Vec3) {
        self.set(o, SCALE, [s.x, s.y, s.z, 0.0]);
    }

    /// From 0 to 255, like the inspector.
    pub fn color(&self, o: Object) -> Color {
        let [r, g, b, a] = self.get(o, COLOR).map(|v| v * 255.0);
        Color { r, g, b, a }
    }

    /// `ctx.set_color(me, Color::rgb(255, 128, 0))` or `ctx.set_color(me, Color::hex("#ff8000"))`.
    pub fn set_color(&mut self, o: Object, c: Color) {
        self.set(o, COLOR, [c.r, c.g, c.b, c.a].map(|v| v / 255.0));
    }

    pub fn active(&self, o: Object) -> bool {
        self.get(o, ACTIVE)[0] != 0.0
    }

    pub fn set_active(&mut self, o: Object, active: bool) {
        self.set(o, ACTIVE, [if active { 1.0 } else { 0.0 }; 4]);
    }

    pub fn exists(&self, o: Object) -> bool {
        let mut out = [0.0; 4];
        (self.api.get)(o.0, ACTIVE, out.as_mut_ptr())
    }

    pub fn name(&self, o: Object) -> String {
        let mut buffer = vec![0u8; 256];
        let len = (self.api.name)(o.0, buffer.as_mut_ptr(), buffer.len());
        buffer.truncate(len.min(256));
        String::from_utf8_lossy(&buffer).into_owned()
    }

    pub fn find(&self, name: &str) -> Option<Object> {
        let id = (self.api.find)(name.as_ptr(), name.len());
        (id != 0).then_some(Object(id))
    }

    /// A new object with a built-in shape: "cube", "sphere", "quad"... ("" for an empty one).
    pub fn spawn(&mut self, shape: &str) -> Option<Object> {
        let id = (self.api.spawn)(shape.as_ptr(), shape.len());
        (id != 0).then_some(Object(id))
    }

    /// A copy of an object and what's under it; its script runs too.
    pub fn instantiate(&mut self, o: Object) -> Option<Object> {
        let id = (self.api.instantiate)(o.0);
        (id != 0).then_some(Object(id))
    }

    pub fn destroy(&mut self, o: Object) {
        (self.api.destroy)(o.0);
    }

    /// Whether the two objects' boxes overlap.
    pub fn overlaps(&self, a: Object, b: Object) -> bool {
        (self.api.overlaps)(a.0, b.0)
    }

    /// "a", "space", "left", "left_shift", "f5"...
    pub fn key_held(&self, key: &str) -> bool {
        (self.api.key)(key.as_ptr(), key.len(), false)
    }

    /// Only on the frame the key went down.
    pub fn key_pressed(&self, key: &str) -> bool {
        (self.api.key)(key.as_ptr(), key.len(), true)
    }

    /// 0 left, 1 middle, 2 right.
    pub fn mouse_held(&self, button: u32) -> bool {
        (self.api.mouse)(button, false)
    }

    pub fn mouse_pressed(&self, button: u32) -> bool {
        (self.api.mouse)(button, true)
    }

    /// In window points from the top left.
    pub fn mouse_position(&self) -> (f32, f32) {
        let mut out = [0.0f32; 2];
        (self.api.mouse_position)(out.as_mut_ptr());
        (out[0], out[1])
    }

    /// Plays a sound file of the project once: `ctx.play_sound("sounds/jump.wav", 1.0)`.
    pub fn play_sound(&mut self, path: &str, volume: f32) {
        (self.api.play_sound)(path.as_ptr(), path.len(), volume);
    }

    /// Keeps text between runs of the game (in ~/.mobius/saves).
    pub fn save(&mut self, key: &str, value: &str) {
        (self.api.save_text)(key.as_ptr(), key.len(), value.as_ptr(), value.len());
    }

    /// Keeps a number between runs of the game.
    pub fn save_number(&mut self, key: &str, value: f64) {
        (self.api.save_number)(key.as_ptr(), key.len(), value);
    }

    /// Forgets a saved value.
    pub fn forget(&mut self, key: &str) {
        (self.api.save_text)(key.as_ptr(), key.len(), std::ptr::null(), 0);
    }

    /// A value kept with `save` or `save_number`, as text; None if there isn't one.
    pub fn load(&self, key: &str) -> Option<String> {
        let mut buffer = vec![0u8; 256];
        loop {
            let len = (self.api.load)(key.as_ptr(), key.len(), buffer.as_mut_ptr(), buffer.len());
            if len == usize::MAX {
                return None;
            }
            if len <= buffer.len() {
                buffer.truncate(len);
                return Some(String::from_utf8_lossy(&buffer).into_owned());
            }
            buffer = vec![0u8; len];
        }
    }

    /// A number kept with `save_number`; None if there isn't one.
    pub fn load_number(&self, key: &str) -> Option<f64> {
        self.load(key)?.parse().ok()
    }

    /// The point of the game world under the mouse, on the z = 0 plane (where a 2D game is).
    pub fn mouse_world(&self) -> Vec3 {
        let mut out = [0.0f32; 3];
        (self.api.mouse_world)(out.as_mut_ptr());
        vec3(out[0], out[1], out[2])
    }

    /// Writes a line to the editor's console.
    pub fn log(&self, text: impl std::fmt::Display) {
        let text = text.to_string();
        (self.api.log)(text.as_ptr(), text.len(), false);
    }
}

// ---- Roblox's API ----

/// Something of Roblox's API: a number, text, an Instance, a signal, a Vector3, a function...
///
/// ```
/// let part = roblox("workspace").get("Door");
/// part.set("Transparency", 0.5);
/// part.get("ParticleEmitter").call("Emit", args![20]);
/// part.on("Touched", |ctx, args| ctx.log(args[0].get("Name")));
/// let up = roblox("Vector3").call("new", args![0, 50, 0]);
/// part.set("AssemblyLinearVelocity", part.get("AssemblyLinearVelocity") + up);
/// ```
///
/// What Luau would raise an error for panics, which stops the script and says why in the console.
#[derive(Clone)]
pub enum Value {
    Nil,
    Bool(bool),
    Number(f64),
    Text(String),
    List(Vec<Value>),
    Object(Object),
    /// Anything else, kept by the editor until it's dropped here.
    Kept(Rc<Kept>),
    Function(u64),
}

pub struct Kept(u64);

impl Drop for Kept {
    fn drop(&mut self) {
        if let Some(api) = API.get() {
            (api.release)(self.0);
        }
    }
}

/// One of Roblox's globals: "game", "workspace", "Instance", "Vector3", "task"...
pub fn roblox(name: &str) -> Value {
    ask(GLOBAL, args![name])
}

/// A Rust function for Roblox's API to call: a RemoteFunction's OnServerInvoke, a task...
pub fn function(f: impl FnMut(&mut Ctx, &[Value]) -> Value + 'static) -> Value {
    //(kept until the game stops, as whatever it's given to may call it at any time)
    let f: Box<Handler> = Box::new(Box::new(f));
    Value::Function(Box::into_raw(f) as u64)
}

type Handler = Box<dyn FnMut(&mut Ctx, &[Value]) -> Value>;

/// The arguments of a call: `args![20, "text", part]`.
#[macro_export]
macro_rules! args {
    ($($value:expr),* $(,)?) => { &[$($crate::mobius::Value::from($value)),*] };
}
pub use args;

impl Value {
    /// A property, a child or (called with `call`) a method, by name; or an item of a table.
    pub fn get(&self, key: impl Into<Value>) -> Value {
        ask(GET, &[self.clone(), key.into()])
    }

    pub fn set(&self, key: impl Into<Value>, value: impl Into<Value>) {
        ask(SET, &[self.clone(), key.into(), value.into()]);
    }

    /// Calls a method of an Instance, or a function of a table (`roblox("Vector3").call("new", ...)`).
    pub fn call(&self, name: &str, args: &[Value]) -> Value {
        self.get(name).run(args)
    }

    /// Calls this, a function.
    pub fn run(&self, args: &[Value]) -> Value {
        let mut all = vec![self.clone()];
        all.extend_from_slice(args);
        ask(CALL, &all)
    }

    /// Runs `f` whenever an event happens: "Touched", "Changed", "PlayerAdded"...
    pub fn on(&self, event: &str, mut f: impl FnMut(&mut Ctx, &[Value]) + 'static) {
        let handler = function(move |ctx, args| {
            f(ctx, args);
            Value::Nil
        });
        self.get(event).call("Connect", &[handler]);
    }

    /// Calls a method that waits (WaitForChild, InvokeServer...), then `f` with what it gave back.
    pub fn call_then(&self, name: &str, args: &[Value], mut f: impl FnMut(&mut Ctx, &[Value]) + 'static) {
        let after = function(move |ctx, args| {
            f(ctx, args);
            Value::Nil
        });
        let mut all = vec![after, self.get(name)];
        all.extend_from_slice(args);
        roblox("task").call("after", &all);
    }

    pub fn is_nil(&self) -> bool {
        matches!(self, Value::Nil)
    }

    /// As a number (0 if it isn't one).
    pub fn number(&self) -> f64 {
        match self {
            Value::Number(n) => *n,
            _ => 0.0,
        }
    }

    /// As true or false, the way Luau sees it: everything but nil and false is true.
    pub fn truth(&self) -> bool {
        !matches!(self, Value::Nil | Value::Bool(false))
    }

    /// The items of a list (what GetChildren gives back, say).
    pub fn items(&self) -> &[Value] {
        match self {
            Value::List(items) => items,
            _ => &[],
        }
    }

    /// A Vector3's X, Y and Z.
    pub fn vec3(&self) -> Vec3 {
        let part = |name: &str| self.get(name).number() as f32;
        vec3(part("X"), part("Y"), part("Z"))
    }
}

impl std::fmt::Display for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Value::Text(text) => f.write_str(text),
            Value::Number(n) => write!(f, "{n}"),
            other => f.write_str(match &roblox("tostring").run(&[other.clone()]) {
                Value::Text(text) => text,
                _ => "?",
            }),
        }
    }
}

macro_rules! values {
    ($($type:ty => |$v:ident| $value:expr;)*) => {
        $(impl From<$type> for Value {
            fn from($v: $type) -> Value {
                $value
            }
        })*
    };
}
values! {
    bool => |v| Value::Bool(v);
    f64 => |v| Value::Number(v);
    f32 => |v| Value::Number(v as f64);
    i32 => |v| Value::Number(v as f64);
    usize => |v| Value::Number(v as f64);
    &str => |v| Value::Text(v.to_string());
    String => |v| Value::Text(v);
    Object => |v| Value::Object(v);
    &Value => |v| v.clone();
    Vec<Value> => |v| Value::List(v);
    Vec3 => |v| roblox("Vector3").call("new", args![v.x, v.y, v.z]);
}

macro_rules! operators {
    ($($trait:ident $method:ident $op:expr;)*) => {
        $(impl<T: Into<Value>> $trait<T> for Value {
            type Output = Value;
            fn $method(self, other: T) -> Value {
                ask($op, &[self, other.into()])
            }
        })*
    };
}
operators! {
    Add add ADD;
    Sub sub SUB;
    Mul mul MUL;
    Div div DIV;
}

// How values cross to the editor and back. Must match the editor's `rust.rs`.

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Raw {
    kind: u32,
    id: u64,
    number: f64,
    text: *const u8,
    length: usize,
}

type Sink = extern "C" fn(result: *mut c_void, value: *const Raw);

const GLOBAL: u32 = 0;
const GET: u32 = 1;
const SET: u32 = 2;
const CALL: u32 = 3;
const ADD: u32 = 4;
const SUB: u32 = 5;
const MUL: u32 = 6;
const DIV: u32 = 7;

thread_local! {
    static API: Cell<Option<Api>> = const { Cell::new(None) };
}

/// Has the editor do something with Roblox's API.
fn ask(what: u32, values: &[Value]) -> Value {
    let api = API.get().expect("Roblox's API only works while a script is running");
    let mut result: Result<Value, String> = Ok(Value::Nil);
    with_raws(values, |raws| (api.roblox)(what, raws.as_ptr(), raws.len(), (&raw mut result).cast(), take));
    result.unwrap_or_else(|e| panic!("{e}"))
}

extern "C" fn take(result: *mut c_void, value: *const Raw) {
    // Safety: `result` is the one in `ask`, and `value` is the editor's for this call.
    unsafe { *result.cast::<Result<Value, String>>() = read(&*value) };
}

/// Safety: the text or list is there for as long as this runs.
unsafe fn read(raw: &Raw) -> Result<Value, String> {
    let text = || match raw.length {
        0 => String::new(),
        _ => String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(raw.text, raw.length) }).into_owned(),
    };
    Ok(match raw.kind {
        1 => Value::Bool(raw.number != 0.0),
        2 => Value::Number(raw.number),
        3 => Value::Text(text()),
        4 => Value::Kept(Rc::new(Kept(raw.id))),
        6 => Value::List(unsafe { read_all(raw.text.cast(), raw.length) }),
        8 => return Err(text()),
        _ => Value::Nil,
    })
}

unsafe fn read_all(first: *const Raw, count: usize) -> Vec<Value> {
    let raws = if count == 0 { &[] } else { unsafe { std::slice::from_raw_parts(first, count) } };
    raws.iter().map(|r| unsafe { read(r) }.unwrap_or(Value::Nil)).collect()
}

/// `values` as the editor reads them, for as long as `f` runs.
fn with_raws<R>(values: &[Value], f: impl FnOnce(&[Raw]) -> R) -> R {
    //(lists' own items are kept here until then)
    fn convert(values: &[Value], lists: &mut Vec<Vec<Raw>>) -> Vec<Raw> {
        let nil = Raw { kind: 0, id: 0, number: 0.0, text: std::ptr::null(), length: 0 };
        let one = |value: &Value| match value {
            Value::Nil => nil,
            Value::Bool(b) => Raw { kind: 1, number: *b as u8 as f64, ..nil },
            Value::Number(number) => Raw { kind: 2, number: *number, ..nil },
            Value::Text(text) => Raw { kind: 3, text: text.as_ptr(), length: text.len(), ..nil },
            Value::Kept(kept) => Raw { kind: 4, id: kept.0, ..nil },
            Value::Object(object) => Raw { kind: 5, id: object.0, ..nil },
            Value::List(items) => {
                let raws = convert(items, lists);
                let raw = Raw { kind: 6, text: raws.as_ptr().cast(), length: raws.len(), ..nil };
                lists.push(raws);
                raw
            }
            Value::Function(id) => Raw { kind: 7, id: *id, ..nil },
        };
        values.iter().map(one).collect()
    }
    let mut lists = Vec::new();
    let raws = convert(values, &mut lists);
    f(&raws)
}

/// The editor calls a function made with `function`.
#[no_mangle]
pub extern "C" fn mobius_invoke(api: *const Api, f: u64, args: *const Raw, count: usize, result: *mut c_void, sink: Sink) {
    let value = guard(api, |ctx| {
        // Safety: `f` is a leaked box from `function`, and the arguments are there for this call.
        let (f, args) = unsafe { (&mut *(f as *mut Handler), read_all(args, count)) };
        f(ctx, &args)
    });
    with_raws(&[value.unwrap_or(Value::Nil)], |raws| sink(result, raws.as_ptr()));
}

/// Runs a script function, turning a panic into an error line in the console.
pub fn guard<R>(api: *const Api, f: impl FnOnce(&mut Ctx) -> R) -> Option<R> {
    // Safety: the editor passes a valid Api for the duration of the call.
    let api = unsafe { &*api };
    let before = API.replace(Some(*api));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&mut Ctx { api })));
    let shown = result.map_err(|payload| {
        let message = payload.downcast_ref::<&str>().map(|s| s.to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "panic".into());
        let text = format!("Rust script stopped: {message}");
        (api.log)(text.as_ptr(), text.len(), true);
    });
    API.set(before);
    shown.ok()
}
