//! Python scripts, run by a Python interpreter embedded in the editor. A script defines
//! `start(obj)` and `update(obj, dt)`; it's run once per object in its own globals, so each
//! object gets its own copy of the script's variables.

use std::ffi::CString;
use std::path::Path;

use mlua::{MultiValue, Value as Lua};
use pyo3::exceptions::{PyAttributeError, PyRuntimeError};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyModule, PyString, PyTuple};

use super::{bridge, Field, Level};
use crate::scene::EntityId;

type V3 = (f32, f32, f32);
type V4 = (f32, f32, f32, f32);

fn read_color(v: &Bound<'_, PyAny>) -> PyResult<glam::Vec4> {
    if let Ok(code) = v.extract::<String>() {
        return crate::scene::hex_color(&code).ok_or_else(|| err(format!("{code:?} isn't a colour code; use one like \"#ff8000\"")));
    }
    if let Ok(c) = v.extract::<V4>() {
        return Ok(glam::Vec4::new(c.0, c.1, c.2, c.3) / 255.0);
    }
    match v.extract::<V3>() {
        Ok(c) => Ok(glam::Vec4::new(c.0, c.1, c.2, 255.0) / 255.0),
        Err(_) => Err(err("Use a colour like (255, 128, 0) or \"#ff8000\"".into())),
    }
}

fn gone() -> PyErr {
    PyRuntimeError::new_err("This object has been destroyed")
}

fn err(e: String) -> PyErr {
    PyRuntimeError::new_err(e)
}

/// An object in the running scene.
#[pyclass(frozen, from_py_object, module = "mobius", name = "Object")]
#[derive(Clone)]
struct Obj {
    id: EntityId,
}

fn get3(id: EntityId, field: Field) -> PyResult<V3> {
    let v = super::get(id, field).ok_or_else(gone)?;
    Ok((v.x, v.y, v.z))
}

fn set3(id: EntityId, field: Field, v: V3) -> PyResult<()> {
    if super::set(id, field, glam::Vec4::new(v.0, v.1, v.2, 0.0)) { Ok(()) } else { Err(gone()) }
}

#[pymethods]
impl Obj {
    #[getter]
    fn id(&self) -> EntityId {
        self.id
    }

    #[getter]
    fn name(&self) -> PyResult<String> {
        super::name(self.id).ok_or_else(gone)
    }
    #[setter]
    fn set_name(&self, name: &str) {
        super::set_name(self.id, name);
    }

    #[getter]
    fn position(&self) -> PyResult<V3> {
        get3(self.id, Field::Position)
    }
    #[setter]
    fn set_position(&self, v: V3) -> PyResult<()> {
        set3(self.id, Field::Position, v)
    }

    /// Euler angles in degrees.
    #[getter]
    fn rotation(&self) -> PyResult<V3> {
        get3(self.id, Field::Rotation)
    }
    #[setter]
    fn set_rotation(&self, v: V3) -> PyResult<()> {
        set3(self.id, Field::Rotation, v)
    }

    #[getter]
    fn scale(&self) -> PyResult<V3> {
        get3(self.id, Field::Scale)
    }
    #[setter]
    fn set_scale(&self, v: V3) -> PyResult<()> {
        set3(self.id, Field::Scale, v)
    }

    /// (r, g, b, a) from 0 to 255, like the inspector.
    #[getter]
    fn color(&self) -> PyResult<V4> {
        let v = super::get(self.id, Field::Color).ok_or_else(gone)? * 255.0;
        let r = |x: f32| (x * 100.0).round() / 100.0;
        Ok((r(v.x), r(v.y), r(v.z), r(v.w)))
    }
    /// Set with 3 or 4 numbers from 0 to 255, or a hex code like "#ff8000".
    #[setter]
    fn set_color(&self, v: &Bound<'_, PyAny>) -> PyResult<()> {
        let c = read_color(v)?;
        if super::set(self.id, Field::Color, c) { Ok(()) } else { Err(gone()) }
    }

    #[getter]
    fn active(&self) -> PyResult<bool> {
        Ok(super::get(self.id, Field::Active).ok_or_else(gone)?.x != 0.0)
    }
    #[setter]
    fn set_active(&self, v: bool) -> PyResult<()> {
        if super::set(self.id, Field::Active, glam::Vec4::splat(if v { 1.0 } else { 0.0 })) { Ok(()) } else { Err(gone()) }
    }

    #[getter]
    fn exists(&self) -> bool {
        super::exists(self.id)
    }

    /// This object as Roblox's API knows it: its properties, methods and events.
    #[getter]
    fn instance(&self) -> PyResult<Value> {
        bridge::instance(self.id).map(Value).map_err(err)
    }

    fn overlaps(&self, other: Obj) -> bool {
        super::overlaps(self.id, other.id)
    }

    fn destroy(&self) {
        super::destroy(self.id);
    }

    fn __eq__(&self, other: Obj) -> bool {
        self.id == other.id
    }

    fn __hash__(&self) -> u64 {
        self.id
    }

    fn __repr__(&self) -> String {
        format!("<Object {:?}>", super::name(self.id).unwrap_or_default())
    }
}

/// Something of Roblox's API: an Instance, a signal, a Vector3, a function... It's used as in
/// Luau, but with a dot for methods too: `part.Transparency = 0.5`, `emitter.Emit(20)`,
/// `part.Touched.Connect(on_touched)`, `Vector3.new(1, 2, 3) * 2`.
#[pyclass(unsendable, module = "roblox", name = "Value")]
struct Value(Lua);

#[pymethods]
impl Value {
    fn __getattr__<'py>(&self, py: Python<'py>, name: &str) -> PyResult<Bound<'py, PyAny>> {
        //(Python looks for names like __iter__ and __await__ itself: those aren't Roblox's)
        if name.starts_with("__") {
            return Err(PyAttributeError::new_err(name.to_string()));
        }
        self.__getitem__(PyString::new(py, name).as_any())
    }

    fn __setattr__(&self, name: &Bound<'_, PyAny>, value: &Bound<'_, PyAny>) -> PyResult<()> {
        self.__setitem__(name, value)
    }

    fn __getitem__<'py>(&self, key: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
        to_python(key.py(), bridge::get(&self.0, to_lua(key)?).map_err(err)?)
    }

    fn __setitem__(&self, key: &Bound<'_, PyAny>, value: &Bound<'_, PyAny>) -> PyResult<()> {
        bridge::set(&self.0, to_lua(key)?, to_lua(value)?).map_err(err)
    }

    #[pyo3(signature = (*args))]
    fn __call__<'py>(&self, args: &Bound<'py, PyTuple>) -> PyResult<Bound<'py, PyAny>> {
        let given = args.iter().map(|a| to_lua(&a)).collect::<PyResult<MultiValue>>()?;
        to_python(args.py(), bridge::call(&self.0, given).map_err(err)?)
    }

    fn __add__<'py>(&self, other: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
        self.operate("+", other)
    }
    fn __sub__<'py>(&self, other: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
        self.operate("-", other)
    }
    fn __mul__<'py>(&self, other: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
        self.operate("*", other)
    }
    fn __rmul__<'py>(&self, other: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
        self.operate("*", other)
    }
    fn __truediv__<'py>(&self, other: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
        self.operate("/", other)
    }
    fn __neg__<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        to_python(py, bridge::operate("-", self.0.clone(), Lua::Nil).map_err(err)?)
    }

    fn __len__(&self) -> PyResult<usize> {
        let length = bridge::operate("#", self.0.clone(), Lua::Nil).map_err(err)?;
        Ok(length.as_f64().unwrap_or(0.0) as usize)
    }

    fn __bool__(&self) -> bool {
        true
    }

    fn __eq__(&self, other: &Bound<'_, PyAny>) -> PyResult<bool> {
        self.0.equals(&to_lua(other)?).map_err(|e| err(e.to_string()))
    }

    fn __hash__(&self) -> usize {
        self.0.to_pointer() as usize
    }

    fn __repr__(&self) -> String {
        bridge::text(&self.0)
    }
}

impl Value {
    fn operate<'py>(&self, op: &str, other: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
        to_python(other.py(), bridge::operate(op, self.0.clone(), to_lua(other)?).map_err(err)?)
    }
}

/// Lists, tuples and dicts become tables; a function can be called from Luau (an event's
/// handler, a task...).
fn to_lua(v: &Bound<'_, PyAny>) -> PyResult<Lua> {
    if v.is_none() {
        return Ok(Lua::Nil);
    }
    if let Ok(value) = v.cast::<Value>() {
        return Ok(value.borrow().0.clone());
    }
    if let Ok(object) = v.extract::<Obj>() {
        return bridge::instance(object.id).map_err(err);
    }
    if let Ok(b) = v.cast::<pyo3::types::PyBool>() {
        return Ok(Lua::Boolean(b.is_true()));
    }
    if let Ok(n) = v.extract::<f64>() {
        return Ok(Lua::Number(n));
    }
    let lua = bridge::lua().map_err(err)?;
    let fail = |e: mlua::Error| err(e.to_string());
    if let Ok(text) = v.extract::<String>() {
        return lua.create_string(&text).map(Lua::String).map_err(fail);
    }
    if v.is_callable() {
        let function = v.clone().unbind();
        let handler = lua.create_function(move |_, args: MultiValue| {
            Python::attach(|py| {
                let args = args.into_iter().map(|a| to_python(py, a)).collect::<PyResult<Vec<_>>>()?;
                to_lua(&function.bind(py).call1(PyTuple::new(py, args)?)?)
            })
            .map_err(|e| mlua::Error::runtime(Python::attach(|py| describe(py, e))))
        });
        return handler.map(Lua::Function).map_err(fail);
    }
    let table = lua.create_table().map_err(fail)?;
    if let Ok(dict) = v.cast::<PyDict>() {
        for (key, value) in dict {
            table.set(to_lua(&key)?, to_lua(&value)?).map_err(fail)?;
        }
    } else {
        for item in v.try_iter()? {
            table.push(to_lua(&item?)?).map_err(fail)?;
        }
    }
    Ok(Lua::Table(table))
}

fn to_python(py: Python<'_>, v: Lua) -> PyResult<Bound<'_, PyAny>> {
    Ok(match v {
        Lua::Nil => py.None().into_bound(py),
        Lua::Boolean(b) => pyo3::types::PyBool::new(py, b).to_owned().into_any(),
        Lua::Integer(i) => i.into_pyobject(py)?.into_any(),
        Lua::Number(n) if n.fract() == 0.0 && n.abs() < 1e15 => (n as i64).into_pyobject(py)?.into_any(),
        Lua::Number(n) => n.into_pyobject(py)?.into_any(),
        Lua::String(s) => PyString::new(py, &s.to_string_lossy()).into_any(),
        other => match bridge::list(&other) {
            Some(items) => {
                let items = items.into_iter().map(|i| to_python(py, i)).collect::<PyResult<Vec<_>>>()?;
                PyList::new(py, items)?.into_any()
            }
            None => Bound::new(py, Value(other))?.into_any(),
        },
    })
}

/// `from roblox import game, workspace, Vector3, task`: any of Roblox's globals.
#[pyfunction]
fn roblox_global<'py>(py: Python<'py>, name: &str) -> PyResult<Bound<'py, PyAny>> {
    match bridge::global(name).map_err(err)? {
        //(Python asks modules for names like __path__)
        Lua::Nil => Err(PyAttributeError::new_err(format!("Roblox has nothing called {name}"))),
        //(even a plain table is wanted as it is: Vector3, task, math)
        table @ Lua::Table(_) => Ok(Bound::new(py, Value(table))?.into_any()),
        other => to_python(py, other),
    }
}

/// The scene's object behind a Roblox Instance.
#[pyfunction]
fn object(instance: &Bound<'_, PyAny>) -> PyResult<Option<Obj>> {
    Ok(bridge::object(&to_lua(instance)?).map(|id| Obj { id }))
}

/// Where print() goes: the editor's console.
#[pyclass(module = "mobius")]
struct ConsoleWriter {
    level: Level,
    line: String,
}

#[pymethods]
impl ConsoleWriter {
    fn write(&mut self, text: &str) -> usize {
        self.line.push_str(text);
        while let Some(i) = self.line.find('\n') {
            let line: String = self.line.drain(..=i).collect();
            super::log(self.level, line.trim_end_matches('\n'));
        }
        text.len()
    }

    fn flush(&mut self) {
        if !self.line.is_empty() {
            super::log(self.level, std::mem::take(&mut self.line));
        }
    }
}

#[pyfunction]
#[pyo3(signature = (*args))]
fn log(args: &Bound<'_, pyo3::types::PyTuple>) -> PyResult<()> {
    let parts: Vec<String> = args.iter().map(|a| a.str().map(|s| s.to_string())).collect::<PyResult<_>>()?;
    super::log(Level::Info, parts.join(" "));
    Ok(())
}

#[pyfunction]
fn find(name: &str) -> Option<Obj> {
    super::find(name).map(|id| Obj { id })
}

#[pyfunction]
#[pyo3(signature = (shape = ""))]
fn spawn(shape: &str) -> PyResult<Obj> {
    super::spawn(shape).map(|id| Obj { id }).map_err(err)
}

#[pyfunction]
fn instantiate(obj: Obj) -> PyResult<Obj> {
    super::instantiate(obj.id).map(|id| Obj { id }).ok_or_else(gone)
}

#[pyfunction]
fn destroy(obj: Obj) {
    super::destroy(obj.id);
}

#[pyfunction]
fn overlaps(a: Obj, b: Obj) -> bool {
    super::overlaps(a.id, b.id)
}

#[pyfunction]
fn key_held(key: &str) -> PyResult<bool> {
    super::key(key, false).map_err(err)
}

#[pyfunction]
fn key_pressed(key: &str) -> PyResult<bool> {
    super::key(key, true).map_err(err)
}

#[pyfunction]
#[pyo3(signature = (button = "left"))]
fn mouse_held(button: &str) -> PyResult<bool> {
    Ok(super::mouse(super::mouse_button(button).map_err(err)?, false))
}

#[pyfunction]
#[pyo3(signature = (button = "left"))]
fn mouse_pressed(button: &str) -> PyResult<bool> {
    Ok(super::mouse(super::mouse_button(button).map_err(err)?, true))
}

#[pyfunction]
fn mouse_position() -> (f32, f32) {
    let p = super::mouse_position();
    (p.x, p.y)
}

/// The point of the game world under the mouse, on the z = 0 plane (where a 2D game is).
#[pyfunction]
fn mouse_world() -> V3 {
    let p = super::mouse_world();
    (p.x, p.y, p.z)
}

#[pyfunction]
fn hex(code: &str) -> PyResult<V4> {
    let c = crate::scene::hex_color(code).ok_or_else(|| err(format!("{code:?} isn't a colour code; use one like \"#ff8000\"")))? * 255.0;
    Ok((c.x.round(), c.y.round(), c.z.round(), c.w.round()))
}

#[pyfunction]
#[pyo3(signature = (r, g, b, a = 255.0))]
fn rgb(r: f32, g: f32, b: f32, a: f32) -> V4 {
    (r, g, b, a)
}

#[pyfunction]
fn time() -> f32 {
    super::time()
}

#[pyfunction]
#[pyo3(signature = (path, volume = 1.0))]
fn play_sound(path: &str, volume: f32) {
    super::play_sound(path, volume);
}

/// Keeps a number, text or True/False between runs of the game (None forgets it).
#[pyfunction]
fn save(key: &str, value: &Bound<'_, PyAny>) -> PyResult<()> {
    let json = match to_lua(value)? {
        Lua::Nil => serde_json::Value::Null,
        Lua::Boolean(b) => b.into(),
        Lua::Number(n) => n.into(),
        Lua::String(s) => s.to_string_lossy().into(),
        _ => return Err(err("mobius.save keeps numbers, text and True/False".into())),
    };
    super::save(key, json).map_err(err)
}

#[pyfunction]
#[pyo3(signature = (key, default = None))]
fn load<'py>(py: Python<'py>, key: &str, default: Option<Bound<'py, PyAny>>) -> PyResult<Bound<'py, PyAny>> {
    match super::load(key) {
        Some(serde_json::Value::Bool(b)) => to_python(py, Lua::Boolean(b)),
        Some(serde_json::Value::Number(n)) => to_python(py, Lua::Number(n.as_f64().unwrap_or(0.0))),
        Some(serde_json::Value::String(t)) => Ok(PyString::new(py, &t).into_any()),
        _ => Ok(default.unwrap_or_else(|| py.None().into_bound(py))),
    }
}

fn make_module(py: Python<'_>) -> PyResult<Bound<'_, PyModule>> {
    let m = PyModule::new(py, "mobius")?;
    m.add_class::<Obj>()?;
    macro_rules! functions {
        ($($name:ident)*) => { $(m.add_function(wrap_pyfunction!($name, &m)?)?;)* };
    }
    functions! {
        log hex rgb find spawn instantiate
        destroy overlaps key_held key_pressed mouse_held mouse_pressed
        mouse_position mouse_world time play_sound save load
        object
    }
    Ok(m)
}

/// A Python error with its traceback, as text.
fn describe(py: Python<'_>, e: PyErr) -> String {
    let formatted = py.import("traceback")
        .and_then(|tb| tb.call_method1("format_exception", (e.value(py),)))
        .and_then(|lines| lines.extract::<Vec<String>>());
    match formatted {
        Ok(lines) => lines.concat().trim_end().to_string(),
        Err(_) => e.to_string(),
    }
}

pub struct PyScripts {
    /// Each object's script globals.
    instances: Vec<Py<PyDict>>,
}

impl PyScripts {
    pub fn new() -> Result<Self, String> {
        Python::attach(|py| {
            let setup = || -> PyResult<()> {
                let sys = py.import("sys")?;
                let modules = sys.getattr("modules")?;
                let mobius = make_module(py)?;
                modules.set_item("wrath", &mobius)?; //(what it was called before)
                modules.set_item("mobius", mobius)?;
                let roblox = PyModule::new(py, "roblox")?;
                roblox.setattr("__getattr__", wrap_pyfunction!(roblox_global, &roblox)?)?;
                modules.set_item("roblox", roblox)?;
                sys.setattr("stdout", Py::new(py, ConsoleWriter { level: Level::Info, line: String::new() })?)?;
                sys.setattr("stderr", Py::new(py, ConsoleWriter { level: Level::Error, line: String::new() })?)?;
                Ok(())
            };
            setup().map_err(|e| describe(py, e))
        })?;
        Ok(Self { instances: Vec::new() })
    }

    pub fn load(&mut self, path: &Path) -> Result<usize, String> {
        let source = std::fs::read_to_string(path).map_err(|e| format!("Couldn't read {}: {e}", path.display()))?;
        let name = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        Python::attach(|py| {
            let run = || -> PyResult<Py<PyDict>> {
                let globals = PyDict::new(py);
                globals.set_item("__builtins__", py.import("builtins")?)?;
                globals.set_item("__name__", &name)?;
                globals.set_item("__file__", path.to_string_lossy().as_ref())?;
                //compile with the file name so tracebacks point at the right file and line
                let code = CString::new(source.as_str()).map_err(|e| err(e.to_string()))?;
                let file = CString::new(path.to_string_lossy().as_ref()).map_err(|e| err(e.to_string()))?;
                let compiled = py.import("builtins")?.getattr("compile")?.call1((code.to_str().unwrap_or(""), file.to_str().unwrap_or(""), "exec"))?;
                py.import("builtins")?.getattr("exec")?.call1((compiled, &globals))?;
                Ok(globals.unbind())
            };
            run().map_err(|e| describe(py, e))
        })
        .map(|globals| {
            self.instances.push(globals);
            self.instances.len() - 1
        })
    }

    pub fn call(&mut self, handle: usize, entity: EntityId, dt: Option<f32>) -> Result<(), String> {
        Python::attach(|py| {
            let globals = self.instances[handle].bind(py);
            let name = if dt.is_some() { "update" } else { "start" };
            let func = match globals.get_item(name) {
                Ok(Some(f)) => f,
                _ => return Ok(()),
            };
            let obj = Obj { id: entity };
            let result = match dt {
                Some(dt) => func.call1((obj, dt)),
                None => func.call1((obj,)),
            };
            result.map(drop).map_err(|e| describe(py, e))
        })
    }
}
