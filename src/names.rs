//! Turns the strings scripts use ("space", "cube", "gold"...) into the engine's types.
//! Scripting languages have no Rust enums, so names are the friendliest way in.

#[cfg(not(mobius_server))]
use mobius_game_engine::{Key, Primitive};

/// A server has no keyboard: key names mean nothing there.
#[cfg(mobius_server)]
pub struct Key(pub i32);

#[cfg(mobius_server)]
pub fn key(_name: &str) -> Result<Key, String> {
    Err("a server has no keyboard".into())
}

/// Lower case, without spaces, dashes or underscores, so "Left Shift", "left_shift" and "LEFTSHIFT" all match.
fn normalise(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, ' ' | '_' | '-'))
        .flat_map(char::to_lowercase)
        .collect()
}

#[cfg(not(mobius_server))]
/// A key by name: "a".."z", "0".."9", "f1".."f24", "space", "escape", "left", "leftshift"...
pub fn key(name: &str) -> Result<Key, String> {
    let n = normalise(name);
    let bytes = n.as_bytes();
    if bytes.len() == 1 {
        match bytes[0] {
            c @ b'a'..=b'z' => return Ok(Key(4 + (c - b'a') as i32)),
            b'0' => return Ok(Key::NUM_0),
            c @ b'1'..=b'9' => return Ok(Key(30 + (c - b'1') as i32)),
            _ => {}
        }
    }
    if let Some(number) = n.strip_prefix('f').and_then(|rest| rest.parse::<i32>().ok()) {
        match number {
            1..=12 => return Ok(Key(57 + number)),
            13..=24 => return Ok(Key(91 + number)),
            _ => {}
        }
    }
    let key = match n.as_str() {
        "return" | "enter" => Key::RETURN,
        "escape" | "esc" => Key::ESCAPE,
        "backspace" => Key::BACKSPACE,
        "tab" => Key::TAB,
        "space" => Key::SPACE,
        "minus" => Key::MINUS,
        "equals" => Key::EQUALS,
        "leftbracket" => Key::LEFT_BRACKET,
        "rightbracket" => Key::RIGHT_BRACKET,
        "backslash" => Key::BACKSLASH,
        "semicolon" => Key::SEMICOLON,
        "apostrophe" => Key::APOSTROPHE,
        "grave" => Key::GRAVE,
        "comma" => Key::COMMA,
        "period" => Key::PERIOD,
        "slash" => Key::SLASH,
        "capslock" => Key::CAPS_LOCK,
        "insert" => Key::INSERT,
        "home" => Key::HOME,
        "pageup" => Key::PAGE_UP,
        "delete" => Key::DELETE,
        "end" => Key::END,
        "pagedown" => Key::PAGE_DOWN,
        "right" => Key::RIGHT,
        "left" => Key::LEFT,
        "down" => Key::DOWN,
        "up" => Key::UP,
        "leftctrl" | "ctrl" => Key::LEFT_CTRL,
        "leftshift" | "shift" => Key::LEFT_SHIFT,
        "leftalt" | "alt" => Key::LEFT_ALT,
        "leftgui" | "cmd" | "super" => Key::LEFT_GUI,
        "rightctrl" => Key::RIGHT_CTRL,
        "rightshift" => Key::RIGHT_SHIFT,
        "rightalt" => Key::RIGHT_ALT,
        "rightgui" => Key::RIGHT_GUI,
        _ => return Err(format!("Unknown key {name:?}")),
    };
    Ok(key)
}

#[cfg(not(mobius_server))]
pub fn primitive(name: &str) -> Option<Primitive> {
    Some(match normalise(name).as_str() {
        "cube" => Primitive::Cube,
        "plane" => Primitive::Plane,
        "sphere" => Primitive::Sphere,
        "pyramid" => Primitive::Pyramid,
        "circle" => Primitive::Circle,
        "triangle" => Primitive::Triangle,
        "quad" => Primitive::Quad,
        "mobius" => Primitive::Mobius,
        _ => return None,
    })
}
