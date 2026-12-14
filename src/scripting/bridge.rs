//! Roblox's whole API for Python and Rust scripts. They hold values of the running Luau state
//! (Instances, signals, Vector3s, functions...) and get, set and call through them, so whatever
//! works in Luau works in them too, with nothing to write for each part of it.

use std::cell::RefCell;

use mlua::{Function, Lua, MultiValue, Table, Value};

use crate::scene::EntityId;

thread_local! {
    /// The Luau state of the side whose scripts are running.
    static LUA: RefCell<Option<Lua>> = const { RefCell::new(None) };
}

/// Makes `lua` the state scripts reach, until another is.
pub fn enter(lua: &Lua) {
    LUA.with(|l| *l.borrow_mut() = Some(lua.clone()));
}

pub fn lua() -> Result<Lua, String> {
    LUA.with(|l| l.borrow().clone()).ok_or_else(|| "The game isn't running".to_string())
}

/// One of the prelude's helpers for this (`__bridge`), called.
fn helper(name: &str, args: impl mlua::IntoLuaMulti) -> Result<Value, String> {
    let lua = lua()?;
    let run = || lua.globals().get::<Table>("__bridge")?.get::<Function>(name)?.call(args);
    run().map_err(|e: mlua::Error| e.to_string())
}

/// `game`, `Vector3`, `task`... Nil if there's nothing called that.
pub fn global(name: &str) -> Result<Value, String> {
    lua()?.globals().get(name).map_err(|e| e.to_string())
}

/// `target[key]`. A method comes with its object: calling it needs only the arguments.
pub fn get(target: &Value, key: Value) -> Result<Value, String> {
    helper("get", (target, key))
}

pub fn set(target: &Value, key: Value, value: Value) -> Result<(), String> {
    helper("set", (target, key, value)).map(drop)
}

pub fn call(function: &Value, args: MultiValue) -> Result<Value, String> {
    match function {
        Value::Function(f) => f.call(args).map_err(|e| e.to_string()),
        other => Err(format!("A {} can't be called", other.type_name())),
    }
}

/// "+", "-", "*", "/" or "<" between two values, or "#" (length) and "-" (negation) of one.
pub fn operate(op: &str, a: Value, b: Value) -> Result<Value, String> {
    helper("operate", (op, a, b))
}

/// The Instance of an object in the scene.
pub fn instance(id: EntityId) -> Result<Value, String> {
    helper("instance", id)
}

/// The scene's object behind an Instance.
pub fn object(value: &Value) -> Option<EntityId> {
    match helper("object", value).ok()? {
        Value::Integer(id) => Some(id as EntityId),
        Value::Number(id) => Some(id as EntityId),
        _ => None,
    }
}

/// The items of a plain list (a table with no metatable and nothing but 1, 2, 3...).
pub fn list(value: &Value) -> Option<Vec<Value>> {
    let Value::Table(t) = value else { return None };
    let length = t.raw_len();
    if t.metatable().is_some() || t.pairs::<Value, Value>().count() != length {
        return None;
    }
    t.sequence_values().collect::<Result<_, _>>().ok()
}

/// What a value says it is, for messages: `tostring(value)`.
pub fn text(value: &Value) -> String {
    value.to_string().unwrap_or_else(|_| value.type_name().to_string())
}
