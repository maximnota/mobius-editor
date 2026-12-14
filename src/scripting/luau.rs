//! Luau scripts. A script returns a table with `start(obj)` and `update(obj, dt)`; it's run once
//! per object, so each object gets its own table and locals. They run in the same Luau state as
//! Roblox's API (see `rbx`), so `game`, `workspace`, `Instance` and the rest are there too.

use std::path::Path;

use glam::Vec4;
use mlua::{FromLua, Function, IntoLua, Lua, Table, UserData, UserDataFields, UserDataMethods, Value, Variadic};

use super::rbx::{from_json, to_json};
use super::{bridge, Field, Level};
use crate::scene::EntityId;

fn fail(e: impl Into<String>) -> mlua::Error {
    mlua::Error::runtime(e.into())
}

/// An object in the running scene, as scripts see it.
#[derive(Clone, Copy)]
struct Obj(EntityId);

impl FromLua for Obj {
    fn from_lua(value: Value, _: &Lua) -> mlua::Result<Self> {
        match value {
            Value::UserData(ud) => Ok(*ud.borrow::<Obj>()?),
            other => Err(fail(format!("Expected an object, got {}", other.type_name()))),
        }
    }
}

fn vector(v: Vec4) -> Value {
    Value::Vector(mlua::Vector::new(v.x, v.y, v.z))
}

fn read3(value: Value) -> mlua::Result<Vec4> {
    match value {
        Value::Vector(v) => Ok(Vec4::new(v.x(), v.y(), v.z(), 0.0)),
        Value::Table(t) => Ok(Vec4::new(t.get(1)?, t.get(2)?, t.get(3)?, 0.0)),
        other => Err(fail(format!("Expected a vector, got {}", other.type_name()))),
    }
}

fn color_table(lua: &Lua, c: Vec4) -> mlua::Result<Table> {
    let v = (c * 255.0).to_array().map(|v| (v * 100.0).round() / 100.0);
    //readable as c[1] or c.r
    let t = lua.create_sequence_from(v)?;
    for (key, value) in ["r", "g", "b", "a"].into_iter().zip(v) {
        t.set(key, value)?;
    }
    Ok(t)
}

/// A colour from a table of 0-255 numbers ({255, 128, 0} or {r = 255, g = 128, b = 0}, alpha
/// 255 if left out) or a hex code string.
fn read_color(v: Value) -> mlua::Result<Vec4> {
    match v {
        Value::String(code) => {
            let code = code.to_str()?.to_string();
            crate::scene::hex_color(&code).ok_or_else(|| fail(format!("{code:?} isn't a colour code; use one like \"#ff8000\"")))
        }
        Value::Table(t) => {
            let n = |i: usize, k: &str| -> mlua::Result<Option<f32>> {
                Ok(t.get::<Option<f32>>(i)?.or(t.get::<Option<f32>>(k)?))
            };
            let (Some(r), Some(g), Some(b)) = (n(1, "r")?, n(2, "g")?, n(3, "b")?) else {
                return Err(fail("A colour needs red, green and blue: {255, 128, 0}"));
            };
            Ok(Vec4::new(r, g, b, n(4, "a")?.unwrap_or(255.0)) / 255.0)
        }
        _ => Err(fail("Use a colour like {255, 128, 0} or \"#ff8000\"")),
    }
}

fn get(o: Obj, field: Field) -> mlua::Result<Vec4> {
    super::get(o.0, field).ok_or_else(|| fail("This object has been destroyed"))
}

fn set(o: Obj, field: Field, v: Vec4) -> mlua::Result<()> {
    if super::set(o.0, field, v) { Ok(()) } else { Err(fail("This object has been destroyed")) }
}

impl UserData for Obj {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("id", |_, o| Ok(o.0));
        fields.add_field_method_get("name", |_, o| super::name(o.0).ok_or_else(|| fail("This object has been destroyed")));
        fields.add_field_method_set("name", |_, o, v: String| {
            super::set_name(o.0, &v);
            Ok(())
        });
        for (name, field) in [("position", Field::Position), ("rotation", Field::Rotation), ("scale", Field::Scale)] {
            fields.add_field_method_get(name, move |_, o| Ok(vector(get(*o, field)?)));
            fields.add_field_method_set(name, move |_, o, v: Value| set(*o, field, read3(v)?));
        }
        //0-255, like the inspector: {r, g, b, a}; set with a table or a hex code ("#ff8000")
        fields.add_field_method_get("color", |lua, o| color_table(lua, get(*o, Field::Color)?));
        fields.add_field_method_set("color", |_, o, v: Value| set(*o, Field::Color, read_color(v)?));
        fields.add_field_method_get("active", |_, o| Ok(get(*o, Field::Active)?.x != 0.0));
        fields.add_field_method_set("active", |_, o, v: bool| set(*o, Field::Active, Vec4::splat(if v { 1.0 } else { 0.0 })));
        fields.add_field_method_get("exists", |_, o| Ok(super::exists(o.0)));
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("overlaps", |_, o, other: Obj| Ok(super::overlaps(o.0, other.0)));
        methods.add_method("destroy", |_, o, ()| {
            super::destroy(o.0);
            Ok(())
        });
        methods.add_meta_method(mlua::MetaMethod::Eq, |_, o, other: Obj| Ok(o.0 == other.0));
        methods.add_meta_method(mlua::MetaMethod::ToString, |_, o, ()| Ok(format!("Object({})", super::name(o.0).unwrap_or_default())));
    }
}

fn to_text(values: &Variadic<Value>) -> String {
    values.iter().map(|v| v.to_string().unwrap_or_else(|_| format!("{v:?}"))).collect::<Vec<_>>().join("\t")
}

pub struct Luau {
    lua: Lua,
    instances: Vec<Table>,
}

impl Luau {
    pub fn new(lua: &Lua) -> Self {
        if let Err(e) = install(lua) {
            super::log(Level::Error, format!("Couldn't set up Luau: {e}"));
        }
        Self { lua: lua.clone(), instances: Vec::new() }
    }

    pub fn load(&mut self, path: &Path) -> Result<usize, String> {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let source = std::fs::read_to_string(path).map_err(|e| format!("Couldn't read {}: {e}", path.display()))?;
        let table: Table = self.lua.load(&source).set_name(format!("@{name}")).eval()
            .map_err(|e| e.to_string())
            .and_then(|v: Value| match v {
                Value::Table(t) => Ok(t),
                _ => Err(format!("{name} must end with `return script` (a table with start and update)")),
            })?;
        self.instances.push(table);
        Ok(self.instances.len() - 1)
    }

    pub fn call(&mut self, handle: usize, entity: EntityId, dt: Option<f32>) -> Result<(), String> {
        let table = &self.instances[handle];
        let name = if dt.is_some() { "update" } else { "start" };
        let Some(func) = table.get::<Option<Function>>(name).map_err(|e| e.to_string())? else { return Ok(()) };
        let obj = Obj(entity).into_lua(&self.lua).map_err(|e| e.to_string())?;
        match dt {
            Some(dt) => func.call::<()>((obj, dt)),
            None => func.call::<()>(obj),
        }
        .map_err(|e| e.to_string())
    }
}

/// The `mobius` global.
fn install(lua: &Lua) -> mlua::Result<()> {
    let mobius = lua.create_table()?;
    macro_rules! function {
        ($name:literal, $f:expr) => {
            mobius.set($name, lua.create_function($f)?)?;
        };
    }
    let button = |name: Option<String>| super::mouse_button(name.as_deref().unwrap_or("left")).map_err(fail);
    function!("log", |_, values: Variadic<Value>| {
        super::log(Level::Info, to_text(&values));
        Ok(())
    });
    function!("find", |_, name: String| Ok(super::find(&name).map(Obj)));
    function!("spawn", |_, shape: Option<String>| super::spawn(shape.as_deref().unwrap_or("")).map(Obj).map_err(fail));
    function!("instantiate", |_, o: Obj| super::instantiate(o.0).map(Obj).ok_or_else(|| fail("That object has been destroyed")));
    function!("destroy", |_, o: Obj| {
        super::destroy(o.0);
        Ok(())
    });
    //an object as Roblox's API knows it, and back
    function!("instance", |_, o: Obj| bridge::instance(o.0).map_err(fail));
    function!("object", |_, instance: Value| Ok(bridge::object(&instance).map(Obj)));
    function!("overlaps", |_, (a, b): (Obj, Obj)| Ok(super::overlaps(a.0, b.0)));
    function!("key_held", |_, key: String| super::key(&key, false).map_err(fail));
    function!("key_pressed", |_, key: String| super::key(&key, true).map_err(fail));
    function!("mouse_held", move |_, name: Option<String>| Ok(super::mouse(button(name)?, false)));
    function!("mouse_pressed", move |_, name: Option<String>| Ok(super::mouse(button(name)?, true)));
    function!("mouse_position", |_, ()| Ok(vector(super::mouse_position().extend(0.0).extend(0.0))));
    function!("mouse_world", |_, ()| Ok(vector(super::mouse_world().extend(0.0))));
    function!("time", |_, ()| Ok(super::time()));
    function!("play_sound", |_, (path, volume): (String, Option<f32>)| {
        super::play_sound(&path, volume.unwrap_or(1.0));
        Ok(())
    });
    function!("save", |_, (key, value): (String, Value)| super::save(&key, to_json(&value, 0).map_err(fail)?).map_err(fail));
    function!("load", |lua, (key, default): (String, Value)| super::load(&key).map_or(Ok(default), |v| from_json(lua, &v)));
    function!("rgb", |lua, (r, g, b, a): (f32, f32, f32, Option<f32>)| lua.create_sequence_from([r, g, b, a.unwrap_or(255.0)]));
    function!("hex", |lua, code: Value| color_table(lua, read_color(code)?));
    lua.globals().set("wrath", &mobius)?; //(what it was called before)
    lua.globals().set("mobius", mobius)
}
