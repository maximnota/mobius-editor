//! A small immediate-mode UI drawn with the engine's overlay: call the widgets every frame and
//! they draw themselves and say what happened. `UiState` remembers what needs to survive between
//! frames (which field is being typed in, what's being dragged, open menus, scroll positions).

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use glam::{Vec2, Vec3, Vec4};
use mobius_game_engine::{Engine, FontId, Key, MouseButton, Rect};

pub mod theme {
    use glam::Vec4;
    pub const BG: Vec4 = Vec4::new(0.13, 0.135, 0.15, 1.0);
    pub const PANEL: Vec4 = Vec4::new(0.17, 0.175, 0.19, 1.0);
    pub const HEADER: Vec4 = Vec4::new(0.21, 0.215, 0.235, 1.0);
    pub const FIELD: Vec4 = Vec4::new(0.11, 0.115, 0.13, 1.0);
    pub const BUTTON: Vec4 = Vec4::new(0.26, 0.27, 0.3, 1.0);
    pub const BUTTON_HOVER: Vec4 = Vec4::new(0.32, 0.33, 0.37, 1.0);
    pub const ACCENT: Vec4 = Vec4::new(0.24, 0.48, 0.86, 1.0);
    pub const ACCENT_DIM: Vec4 = Vec4::new(0.2, 0.33, 0.55, 1.0);
    pub const BORDER: Vec4 = Vec4::new(0.07, 0.07, 0.08, 1.0);
    pub const TEXT: Vec4 = Vec4::new(0.88, 0.89, 0.91, 1.0);
    pub const TEXT_DIM: Vec4 = Vec4::new(0.58, 0.6, 0.64, 1.0);
    pub const RED: Vec4 = Vec4::new(0.92, 0.3, 0.3, 1.0);
    pub const GREEN: Vec4 = Vec4::new(0.4, 0.85, 0.35, 1.0);
    pub const BLUE: Vec4 = Vec4::new(0.3, 0.55, 1.0, 1.0);
    pub const YELLOW: Vec4 = Vec4::new(1.0, 0.85, 0.25, 1.0);
    /// Over what's behind a window or a label.
    pub const SHADE: Vec4 = Vec4::new(0.0, 0.0, 0.0, 0.45);
}

pub const TEXT_SIZE: f32 = 13.0;
/// How round widget corners are, in points.
pub const RADIUS: f32 = 4.0;
pub const ROW: f32 = 22.0;

pub type Id = u64;

pub fn id(label: impl Hash) -> Id {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    label.hash(&mut h);
    h.finish()
}

struct Editing {
    id: Id,
    original: String,
    buffer: String,
    cursor: usize,
    select_all: bool,
    /// A password: shown as stars, and not copied.
    secret: bool,
}

pub struct Popup {
    pub id: Id,
    pub anchor: Rect,
    pub options: Vec<String>,
    /// Width of the list; at least the anchor's.
    pub width: f32,
    /// Opened this frame, by the click that would otherwise count as clicking away from it.
    pub fresh: bool,
}

#[derive(Default)]
pub struct UiState {
    editing: Option<Editing>,
    /// The widget the mouse went down on, and where.
    active: Option<(Id, Vec2)>,
    dragging: bool,
    pub popup: Option<Popup>,
    popup_result: Option<(Id, usize)>,
    popup_rect: Option<Rect>,
    scroll: HashMap<Id, f32>,
    repeat: HashMap<i32, f32>,
    pub tooltip: Option<String>,
    picker: Option<Picker>,
    /// Values on their way to others (see `Ui::ease`), and when each was last asked for.
    eased: HashMap<Id, (f32, f32)>,
    /// Sections that are folded away.
    pub folded: HashSet<Id>,
}

/// The colour picker open under a colour field.
struct Picker {
    id: Id,
    anchor: Rect,
    hsv: Vec3,
    alpha: f32,
    has_alpha: bool,
    /// What's being dragged: 1 the colour square, 2 the hue bar, 3 the alpha bar.
    drag: u8,
    hex: String,
    result: Option<Vec4>,
}

impl UiState {
    /// True while the user is typing in a field (so shortcuts should leave keys alone).
    pub fn typing(&self) -> bool {
        self.editing.is_some()
    }

    /// Leaves the field being typed in.
    pub fn stop_typing(&mut self) {
        self.editing = None;
    }

    pub fn scroll_at(&self, id: Id) -> f32 {
        *self.scroll.get(&id).unwrap_or(&0.0)
    }

    /// True while a widget is being dragged or typed in.
    pub fn busy(&self) -> bool {
        self.editing.is_some() || self.active.is_some() || self.picker.as_ref().is_some_and(|p| p.drag != 0)
    }
}

pub struct Ui<'a> {
    pub e: &'a mut Engine,
    pub s: &'a mut UiState,
    pub font: FontId,
    pub mouse: Vec2,
    /// The mouse is over an open menu, so widgets underneath ignore it.
    blocked: bool,
}

pub enum Drag {
    None,
    /// The value moved by this many points of mouse travel this frame.
    Moved(f32),
}

impl<'a> Ui<'a> {
    pub fn new(e: &'a mut Engine, s: &'a mut UiState, font: FontId) -> Self {
        let mouse = e.mouse_position();
        let blocked = s.popup_rect.is_some_and(|r| r.contains(mouse)) || s.picker.as_ref().is_some_and(|p| picker_rect(p).contains(mouse) || p.drag != 0);
        s.tooltip = None;
        let now = e.time();
        s.eased.retain(|_, (_, asked)| now - *asked < 0.3);
        Ui { e, s, font, mouse, blocked }
    }

    /// Nothing takes the mouse this frame (something is drawn over the whole editor).
    pub fn block(&mut self) {
        self.blocked = true;
    }

    /// Draws something that doesn't take the mouse.
    pub fn untouched<T>(&mut self, draw: impl FnOnce(&mut Self) -> T) -> T {
        let blocked = std::mem::replace(&mut self.blocked, true);
        let done = draw(self);
        self.blocked = blocked;
        done
    }

    // ---- input ----

    pub fn hover(&self, r: Rect) -> bool {
        !self.blocked && r.contains(self.mouse)
    }

    pub fn pressed(&self, r: Rect) -> bool {
        self.hover(r) && self.e.mouse_pressed(MouseButton::Left)
    }

    pub fn right_clicked(&self, r: Rect) -> bool {
        self.hover(r) && self.e.mouse_pressed(MouseButton::Right)
    }

    pub fn mouse_over_ui(&self) -> bool {
        self.blocked
    }

    pub fn modifier(&self) -> bool {
        self.e.key_held(Key::LEFT_GUI) || self.e.key_held(Key::RIGHT_GUI) || self.e.key_held(Key::LEFT_CTRL) || self.e.key_held(Key::RIGHT_CTRL)
    }

    pub fn shift(&self) -> bool {
        self.e.key_held(Key::LEFT_SHIFT) || self.e.key_held(Key::RIGHT_SHIFT)
    }

    /// A key press, repeating while it's held like a text editor's.
    pub fn key_repeat(&mut self, key: Key) -> bool {
        let now = self.e.time();
        if self.e.key_pressed(key) {
            self.s.repeat.insert(key.0, now + 0.45);
            return true;
        }
        if !self.e.key_held(key) {
            self.s.repeat.remove(&key.0);
            return false;
        }
        match self.s.repeat.get_mut(&key.0) {
            Some(next) if now >= *next => {
                *next = now + 0.035;
                true
            }
            _ => false,
        }
    }

    /// Mouse went down on `r`: it becomes the active widget until the button comes up.
    /// Returns (clicked: released without dragging, drag this frame).
    fn interact(&mut self, id: Id, r: Rect, draggable: bool) -> (bool, Drag) {
        if self.pressed(r) {
            self.s.active = Some((id, self.mouse));
            self.s.dragging = false;
        }
        let Some((active, start)) = self.s.active else { return (false, Drag::None) };
        if active != id {
            return (false, Drag::None);
        }
        let mut drag = Drag::None;
        if draggable && self.e.mouse_held(MouseButton::Left) {
            if !self.s.dragging && (self.mouse - start).length() > 3.0 {
                self.s.dragging = true;
            }
            if self.s.dragging {
                drag = Drag::Moved(self.e.mouse_delta().x);
            }
        }
        let mut clicked = false;
        if !self.e.mouse_held(MouseButton::Left) {
            clicked = !self.s.dragging && r.contains(self.mouse);
            self.s.active = None;
            self.s.dragging = false;
        }
        (clicked, drag)
    }

    // ---- moving smoothly ----

    /// A value on its way to `target`, quickly at first and then gently. One that hasn't been
    /// asked for lately starts there.
    pub fn ease(&mut self, id: Id, target: f32) -> f32 {
        let now = self.e.time();
        let (value, asked) = self.s.eased.entry(id).or_insert((target, now));
        *value += (target - *value) * (1.0 - ((*asked - now) * 16.0).exp());
        if (target - *value).abs() < 0.003 {
            *value = target;
        }
        *asked = now;
        *value
    }

    /// Where `ease` goes on from.
    pub fn ease_from(&mut self, id: Id, value: f32) {
        self.s.eased.insert(id, (value, self.e.time()));
    }

    // ---- drawing ----

    pub fn rect(&mut self, r: Rect, color: Vec4) {
        self.e.ui_rect(r, color);
    }

    pub fn outline(&mut self, r: Rect, color: Vec4) {
        self.e.ui_rect_outline(r, 1.0, color);
    }

    /// A rectangle with rounded corners.
    pub fn round(&mut self, r: Rect, color: Vec4) {
        self.e.ui_rounded_rect(r, RADIUS, color);
    }

    pub fn round_outline(&mut self, r: Rect, color: Vec4) {
        self.e.ui_rounded_rect_outline(r, RADIUS, 1.0, color);
    }

    pub fn line(&mut self, a: Vec2, b: Vec2, thickness: f32, color: Vec4) {
        self.e.ui_line(a, b, thickness, color);
    }

    pub fn text_width(&self, s: &str) -> f32 {
        self.e.ui_text_width(self.font, TEXT_SIZE, s)
    }

    /// Text at a point (top left).
    pub fn text(&mut self, at: Vec2, color: Vec4, s: &str) -> f32 {
        self.e.ui_text(self.font, at, TEXT_SIZE, color, s)
    }

    /// Text centred vertically in `r`, cut short with "..." if it doesn't fit.
    pub fn label(&mut self, r: Rect, color: Vec4, s: &str) {
        let s = self.fit(s, r.w - 4.0);
        let y = r.y + (r.h - TEXT_SIZE * 1.15) / 2.0;
        self.text(Vec2::new(r.x + 2.0, y), color, &s);
    }

    pub fn label_centered(&mut self, r: Rect, color: Vec4, s: &str) {
        let s = self.fit(s, r.w - 4.0);
        let w = self.text_width(&s);
        let y = r.y + (r.h - TEXT_SIZE * 1.15) / 2.0;
        self.text(Vec2::new(r.x + (r.w - w) / 2.0, y), color, &s);
    }

    fn fit(&self, s: &str, width: f32) -> String {
        if self.text_width(s) <= width {
            return s.to_string();
        }
        let mut out: String = s.to_string();
        while !out.is_empty() && self.text_width(&format!("{out}...")) > width {
            out.pop();
        }
        format!("{out}...")
    }

    pub fn clip(&mut self, r: Option<Rect>) {
        self.e.ui_clip(r);
    }

    pub fn tooltip(&mut self, r: Rect, s: &str) {
        if self.hover(r) {
            self.s.tooltip = Some(s.to_string());
        }
    }

    // ---- widgets ----

    pub fn button(&mut self, id: Id, r: Rect, label: &str) -> bool {
        self.button_colored(id, r, label, None)
    }

    /// A button that stays lit while `on`.
    pub fn toggle(&mut self, id: Id, r: Rect, label: &str, on: bool) -> bool {
        self.button_colored(id, r, label, on.then_some(theme::ACCENT))
    }

    pub fn button_colored(&mut self, id: Id, r: Rect, label: &str, color: Option<Vec4>) -> bool {
        let (clicked, _) = self.interact(id, r, false);
        let held = self.s.active.is_some_and(|(a, _)| a == id);
        let base = color.unwrap_or(theme::BUTTON);
        let lit = self.hover(r) as u8 as f32;
        let lit = self.ease(id, lit);
        let bg = if held { base * 0.8 } else { base + Vec4::new(0.06, 0.06, 0.07, 0.0) * lit };
        self.round(r, bg.with_w(1.0));
        self.label_centered(r, theme::TEXT, label);
        clicked
    }

    /// A flat row that lights up when hovered or selected; returns true when clicked.
    pub fn selectable(&mut self, id: Id, r: Rect, label: &str, selected: bool, indent: f32) -> bool {
        let (clicked, _) = self.interact(id, r, false);
        if selected {
            self.round(r, theme::ACCENT_DIM);
        } else if self.hover(r) {
            self.round(r, theme::HEADER);
        }
        self.label(Rect::new(r.x + 6.0 + indent, r.y, r.w - 6.0 - indent, r.h), theme::TEXT, label);
        clicked
    }

    pub fn checkbox(&mut self, id: Id, r: Rect, value: &mut bool) -> bool {
        let boxr = Rect::new(r.x, r.y + (r.h - 14.0) / 2.0, 14.0, 14.0);
        let (clicked, _) = self.interact(id, Rect::new(r.x, r.y, 18.0, r.h), false);
        self.round(boxr, if *value { theme::ACCENT } else if self.hover(boxr) { theme::BUTTON_HOVER } else { theme::FIELD });
        if *value {
            //a tick
            let (a, b, c) = (Vec2::new(boxr.x + 3.5, boxr.y + 7.0), Vec2::new(boxr.x + 6.0, boxr.y + 10.0), Vec2::new(boxr.x + 10.5, boxr.y + 4.0));
            self.line(a, b, 2.0, theme::TEXT);
            self.line(b, c, 2.0, theme::TEXT);
        }
        if clicked {
            *value = !*value;
        }
        clicked
    }

    /// A one-line text box; changes as you type. Returns true when the text changed.
    pub fn text_field(&mut self, id: Id, r: Rect, value: &mut String) -> bool {
        self.any_text_field(id, r, value, false)
    }

    /// A one-line box for a password: shows stars, and won't copy. Returns true when it changed.
    pub fn password_field(&mut self, id: Id, r: Rect, value: &mut String) -> bool {
        self.any_text_field(id, r, value, true)
    }

    /// A text box that says what it's for while it's empty.
    pub fn search_field(&mut self, id: Id, r: Rect, value: &mut String, hint: &str) {
        self.text_field(id, r, value);
        if value.is_empty() && !self.is_editing(id) {
            self.label(Rect::new(r.x + 6.0, r.y, r.w - 8.0, r.h), theme::TEXT_DIM, hint);
        }
    }

    fn any_text_field(&mut self, id: Id, r: Rect, value: &mut String, secret: bool) -> bool {
        if !self.is_editing(id) {
            if self.pressed(r) {
                self.begin_typing(id, value);
                self.s.editing.as_mut().unwrap().secret = secret;
            }
            self.round(r, theme::FIELD);
            let stars = "*".repeat(if secret { value.chars().count() } else { 0 });
            self.label(Rect::new(r.x + 4.0, r.y, r.w - 8.0, r.h), theme::TEXT, if secret { &stars } else { value });
            return false;
        }
        let text = self.edit_text(r);
        let changed = text != *value;
        *value = text;
        changed
    }

    /// Whether the text field `id` is being typed in.
    pub fn is_editing(&self, id: Id) -> bool {
        self.s.editing.as_ref().is_some_and(|e| e.id == id)
    }

    /// Starts typing in the text field `id` (drawn with `text_field`), its text selected.
    pub fn begin_typing(&mut self, id: Id, text: &str) {
        let cursor = text.chars().count();
        self.s.editing = Some(Editing { id, original: text.into(), buffer: text.into(), cursor, select_all: true, secret: false });
    }

    /// Draws and updates the field being typed in and returns its text (the original again if
    /// Escape was pressed). The field stops editing on Return, Tab, Escape or a click elsewhere.
    fn edit_text(&mut self, r: Rect) -> String {
        let clicked_away = self.e.mouse_pressed(MouseButton::Left) && !r.contains(self.mouse);
        let commit = self.e.key_pressed(Key::RETURN) || self.e.key_pressed(Key::KP_ENTER) || self.e.key_pressed(Key::TAB) || clicked_away;
        let cancel = self.e.key_pressed(Key::ESCAPE);
        let mut typed = self.e.typed_text().to_string();
        //paste (one line of it) and copy, with Cmd on a Mac and Ctrl elsewhere
        if self.modifier() && self.e.key_pressed(Key::V) {
            let pasted = self.e.clipboard_text();
            typed.push_str(pasted.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or(""));
        }
        //copy and cut take the whole text (fields select all of it when you click in)
        let secret = self.s.editing.as_ref().is_some_and(|e| e.secret);
        let cut = self.modifier() && self.e.key_pressed(Key::X) && !secret;
        if self.modifier() && (self.e.key_pressed(Key::C) || cut) && !secret {
            let buffer = self.s.editing.as_ref().map(|e| e.buffer.clone()).unwrap_or_default();
            self.e.set_clipboard_text(&buffer);
        }
        let (left, right, home, end) = (self.key_repeat(Key::LEFT), self.key_repeat(Key::RIGHT), self.e.key_pressed(Key::HOME), self.e.key_pressed(Key::END));
        let (back, delete) = (self.key_repeat(Key::BACKSPACE), self.key_repeat(Key::DELETE));
        let select_all_key = self.modifier() && self.e.key_pressed(Key::A);

        let editing = self.s.editing.as_mut().unwrap();
        let mut chars: Vec<char> = editing.buffer.chars().collect();
        if select_all_key {
            editing.select_all = true;
        }
        if cut {
            editing.select_all = true;
        }
        if editing.select_all && (!typed.is_empty() || back || delete || cut) {
            chars.clear();
            editing.cursor = 0;
            editing.select_all = false;
        }
        if left || right || home || end {
            editing.select_all = false;
        }
        for c in typed.chars().filter(|c| !c.is_control()) {
            chars.insert(editing.cursor, c);
            editing.cursor += 1;
        }
        if back && editing.cursor > 0 {
            editing.cursor -= 1;
            chars.remove(editing.cursor);
        }
        if delete && editing.cursor < chars.len() {
            chars.remove(editing.cursor);
        }
        if left {
            editing.cursor = editing.cursor.saturating_sub(1);
        }
        if right {
            editing.cursor = (editing.cursor + 1).min(chars.len());
        }
        if home {
            editing.cursor = 0;
        }
        if end {
            editing.cursor = chars.len();
        }
        editing.buffer = chars.iter().collect();
        let (buffer, cursor, select_all) = (editing.buffer.clone(), editing.cursor, editing.select_all);
        //what's drawn: stars for a password
        let chars: Vec<char> = if secret { vec!['*'; chars.len()] } else { chars };
        let shown: String = chars.iter().collect();

        self.round(r, theme::FIELD);
        self.round_outline(r, theme::ACCENT);
        let inner = Rect::new(r.x + 4.0, r.y, r.w - 8.0, r.h);
        let before: String = chars[..cursor].iter().collect();
        let cursor_x = self.text_width(&before);
        let shift = (cursor_x - inner.w + 4.0).max(0.0);
        self.clip(Some(r));
        let ty = r.y + (r.h - TEXT_SIZE * 1.15) / 2.0;
        if select_all && !shown.is_empty() {
            let w = self.text_width(&shown);
            self.rect(Rect::new(inner.x - shift, r.y + 3.0, w + 2.0, r.h - 6.0), theme::ACCENT_DIM);
        }
        self.text(Vec2::new(inner.x - shift, ty), theme::TEXT, &shown);
        if (self.e.time() * 2.0).fract() < 0.6 {
            self.rect(Rect::new(inner.x + cursor_x - shift, r.y + 4.0, 1.0, r.h - 8.0), theme::TEXT);
        }
        self.clip(None);

        if cancel {
            let original = self.s.editing.take().map(|e| e.original).unwrap_or_default();
            return original;
        }
        if commit {
            self.s.editing = None;
        }
        buffer
    }

    /// A number: drag sideways to change it, click to type one. Returns true when it changed.
    pub fn number(&mut self, id: Id, r: Rect, value: &mut f32, speed: f32, label: Option<(&str, Vec4)>) -> bool {
        if self.is_editing(id) {
            let text = self.edit_text(r);
            if let Some(v) = eval(&text) {
                if v != *value {
                    *value = v;
                    return true;
                }
            }
            return false;
        }
        let (clicked, drag) = self.interact(id, r, true);
        let mut changed = false;
        if let Drag::Moved(dx) = drag {
            let fine = if self.shift() { 0.1 } else { 1.0 };
            *value += dx * speed * fine;
            changed = dx != 0.0;
        }
        if clicked {
            self.begin_typing(id, &format_number(*value));
        }
        let hot = self.hover(r) || self.s.active.is_some_and(|(a, _)| a == id);
        self.round(r, if hot { theme::BUTTON } else { theme::FIELD });
        let mut x = r.x + 4.0;
        if let Some((l, color)) = label {
            self.rect(Rect::new(r.x + 1.0, r.y + 4.0, 2.0, r.h - 8.0), color);
            //(a narrow field has no room for the letter: the colour says which it is)
            if r.w > 50.0 {
                x += self.text(Vec2::new(x, r.y + (r.h - TEXT_SIZE * 1.15) / 2.0), theme::TEXT_DIM, l) + 4.0;
            }
        }
        self.label(Rect::new(x, r.y, r.x + r.w - x, r.h), theme::TEXT, &format_number(*value));
        changed
    }

    pub fn vec3(&mut self, id: Id, r: Rect, value: &mut Vec3, speed: f32) -> bool {
        let w = (r.w - 8.0) / 3.0;
        let mut changed = false;
        let labels = [("X", theme::RED), ("Y", theme::GREEN), ("Z", theme::BLUE)];
        for (i, (l, c)) in labels.into_iter().enumerate() {
            let field = Rect::new(r.x + i as f32 * (w + 4.0), r.y, w, r.h);
            changed |= self.number(id ^ (i as u64 + 1), field, &mut value[i], speed, Some((l, c)));
        }
        changed
    }

    pub fn slider(&mut self, id: Id, r: Rect, value: &mut f32, min: f32, max: f32) -> bool {
        let (_, _) = self.interact(id, r, false);
        let mut changed = false;
        if self.s.active.is_some_and(|(a, _)| a == id) && self.e.mouse_held(MouseButton::Left) {
            let t = ((self.mouse.x - r.x) / r.w).clamp(0.0, 1.0);
            let v = min + t * (max - min);
            changed = v != *value;
            *value = v;
        }
        self.round(r, theme::FIELD);
        let t = ((*value - min) / (max - min)).clamp(0.0, 1.0);
        if t > 0.0 {
            self.round(Rect::new(r.x, r.y, (r.w * t).max(2.0 * RADIUS), r.h), theme::ACCENT_DIM);
        }
        self.label_centered(r, theme::TEXT, &format_number(*value));
        changed
    }

    /// A colour: a swatch (click it for a picker) and R G B (A) fields from 0 to 255, like a
    /// paint program. Values past 255 are allowed, to make lights and emission glow.
    pub fn color(&mut self, id: Id, r: Rect, value: &mut Vec4, alpha: bool) -> bool {
        let mut changed = false;
        if let Some(p) = self.s.picker.as_mut().filter(|p| p.id == id) {
            p.anchor = r;
            if let Some(v) = p.result.take() {
                *value = if alpha { v } else { v.truncate().extend(value.w) };
                changed = true;
            }
        }
        let (swatch, rest) = r.cut_left(r.h + 4.0);
        let swatch = Rect::new(swatch.x, swatch.y, swatch.h, swatch.h);
        self.round(swatch, value.truncate().min(Vec3::ONE).extend(1.0));
        self.round_outline(swatch, theme::BORDER);
        if self.pressed(swatch) {
            let open = self.s.picker.as_ref().is_some_and(|p| p.id == id);
            self.s.picker = (!open).then(|| Picker {
                id,
                anchor: r,
                hsv: rgb_to_hsv(value.truncate().min(Vec3::ONE)),
                alpha: value.w,
                has_alpha: alpha,
                drag: 0,
                hex: mobius_game_engine::color::to_hex(if alpha { *value } else { value.truncate().extend(1.0) }),
                result: None,
            });
        }
        self.tooltip(swatch, "Click to pick a colour");
        let count = if alpha { 4 } else { 3 };
        let w = (rest.w - 4.0 * (count - 1) as f32) / count as f32;
        let labels = [("R", theme::RED), ("G", theme::GREEN), ("B", theme::BLUE), ("A", theme::TEXT_DIM)];
        for i in 0..count {
            let field = Rect::new(rest.x + i as f32 * (w + 4.0), rest.y, w, rest.h);
            let mut v = (value[i] * 255.0).round();
            if self.number(id ^ (i as u64 + 11), field, &mut v, 0.5, Some(labels[i])) {
                value[i] = (v.round() / 255.0).max(0.0);
                changed = true;
            }
        }
        changed
    }

    /// The colour picker, drawn on top by `finish`.
    fn draw_picker(&mut self) {
        let Some(mut p) = self.s.picker.take() else { return };
        let r = picker_rect(&p);
        let (square, hue_bar, alpha_bar, hex_field) = picker_parts(&p);
        let held = self.e.mouse_held(MouseButton::Left);
        if self.e.mouse_pressed(MouseButton::Left) {
            p.drag = if square.contains(self.mouse) { 1 } else if hue_bar.contains(self.mouse) { 2 } else if p.has_alpha && alpha_bar.contains(self.mouse) { 3 } else { 0 };
            let outside = !r.contains(self.mouse) && !p.anchor.contains(self.mouse);
            if outside {
                return;
            }
        }
        if !held {
            p.drag = 0;
        }
        let mut moved = false;
        match p.drag {
            1 => {
                p.hsv.y = ((self.mouse.x - square.x) / square.w).clamp(0.0, 1.0);
                p.hsv.z = 1.0 - ((self.mouse.y - square.y) / square.h).clamp(0.0, 1.0);
                moved = true;
            }
            2 => {
                p.hsv.x = ((self.mouse.x - hue_bar.x) / hue_bar.w).clamp(0.0, 1.0);
                moved = true;
            }
            3 => {
                p.alpha = ((self.mouse.x - alpha_bar.x) / alpha_bar.w).clamp(0.0, 1.0);
                moved = true;
            }
            _ => {}
        }
        let color = hsv_to_rgb(p.hsv).extend(if p.has_alpha { p.alpha } else { 1.0 });
        if moved {
            p.result = Some(color);
            p.hex = mobius_game_engine::color::to_hex(color);
        }

        self.e.ui_rounded_rect(Rect::new(r.x + 2.0, r.y + 4.0, r.w, r.h), 8.0, Vec4::new(0.0, 0.0, 0.0, 0.35));
        self.e.ui_rounded_rect(r, 8.0, theme::HEADER);
        self.e.ui_rounded_rect_outline(r, 8.0, 1.0, theme::BORDER);
        let pure = hsv_to_rgb(Vec3::new(p.hsv.x, 1.0, 1.0)).extend(1.0);
        self.e.ui_gradient_rect(square, [Vec4::ONE, pure, pure, Vec4::ONE]);
        self.e.ui_gradient_rect(square, [Vec4::ZERO, Vec4::ZERO, Vec4::new(0.0, 0.0, 0.0, 1.0), Vec4::new(0.0, 0.0, 0.0, 1.0)]);
        let dot = Vec2::new(square.x + p.hsv.y * square.w, square.y + (1.0 - p.hsv.z) * square.h);
        self.e.ui_rounded_rect_outline(Rect::new(dot.x - 5.0, dot.y - 5.0, 10.0, 10.0), 5.0, 2.0, Vec4::ONE);
        for i in 0..6 {
            let (a, b) = (i as f32 / 6.0, (i + 1) as f32 / 6.0);
            let (ca, cb) = (hsv_to_rgb(Vec3::new(a, 1.0, 1.0)).extend(1.0), hsv_to_rgb(Vec3::new(b, 1.0, 1.0)).extend(1.0));
            let seg = Rect::new(hue_bar.x + a * hue_bar.w, hue_bar.y, hue_bar.w / 6.0 + 0.5, hue_bar.h);
            self.e.ui_gradient_rect(seg, [ca, cb, cb, ca]);
        }
        let hx = hue_bar.x + p.hsv.x * hue_bar.w;
        self.rect(Rect::new(hx - 1.5, hue_bar.y - 2.0, 3.0, hue_bar.h + 4.0), Vec4::ONE);
        if p.has_alpha {
            let opaque = color.truncate().extend(1.0);
            self.e.ui_gradient_rect(alpha_bar, [opaque.with_w(0.0), opaque, opaque, opaque.with_w(0.0)]);
            self.outline(alpha_bar, theme::BORDER);
            let ax = alpha_bar.x + p.alpha * alpha_bar.w;
            self.rect(Rect::new(ax - 1.5, alpha_bar.y - 2.0, 3.0, alpha_bar.h + 4.0), Vec4::ONE);
        }
        //the hex code, which can be typed
        let (label, field) = hex_field.cut_left(40.0);
        self.label(label, theme::TEXT_DIM, "Hex");
        let mut hex = p.hex.clone();
        let blocked = std::mem::replace(&mut self.blocked, false);
        if self.text_field(id(("picker-hex", p.id)), field, &mut hex) {
            if let Some(c) = mobius_game_engine::color::hex(&hex) {
                p.hsv = rgb_to_hsv(c.truncate());
                p.alpha = c.w;
                p.result = Some(if p.has_alpha { c } else { c.truncate().extend(1.0) });
            }
            p.hex = hex;
        }
        self.blocked = blocked;
        let [cr, cg, cb, _] = mobius_game_engine::color::to_rgba8(color);
        self.label(Rect::new(hex_field.x, hex_field.y + hex_field.h + 2.0, hex_field.w, ROW), theme::TEXT_DIM, &format!("rgb({cr}, {cg}, {cb})"));
        if self.e.key_pressed(Key::ESCAPE) && !self.s.typing() {
            return;
        }
        self.s.picker = Some(p);
    }

    /// A button that opens a list; Some(index) on the frame an option is picked.
    pub fn dropdown(&mut self, id: Id, r: Rect, current: &str, options: &[String]) -> Option<usize> {
        let picked = self.menu_result(id);
        let open = self.s.popup.as_ref().is_some_and(|p| p.id == id);
        if self.button_colored(id, r, "", Some(if open { theme::BUTTON_HOVER } else { theme::FIELD })) {
            self.open_menu(id, r, options.to_vec(), r.w);
        }
        self.label(Rect::new(r.x + 4.0, r.y, r.w - 20.0, r.h), theme::TEXT, current);
        self.label(Rect::new(r.x + r.w - 14.0, r.y, 12.0, r.h), theme::TEXT_DIM, "v");
        picked
    }

    /// Opens a list of choices under `anchor`; the pick comes back from `menu_result(id)`.
    pub fn open_menu(&mut self, id: Id, anchor: Rect, options: Vec<String>, width: f32) {
        let widest = options.iter().map(|o| self.text_width(o)).fold(0.0, f32::max) + 24.0;
        self.s.popup = Some(Popup { id, anchor, options, width: width.max(widest), fresh: true });
    }

    pub fn menu_result(&mut self, id: Id) -> Option<usize> {
        self.s.popup_result.take_if(|(menu, _)| *menu == id).map(|(_, index)| index)
    }

    /// A vertical scroll area: returns how far it's scrolled. Draw the content shifted up by
    /// that much, then call `end_scroll` with the content's height.
    pub fn begin_scroll(&mut self, id: Id, r: Rect) -> f32 {
        let offset = *self.s.scroll.get(&id).unwrap_or(&0.0);
        self.clip(Some(r));
        offset
    }

    pub fn end_scroll(&mut self, id: Id, r: Rect, content_height: f32) {
        self.clip(None);
        let max = (content_height - r.h).max(0.0);
        let mut offset = *self.s.scroll.get(&id).unwrap_or(&0.0);
        if self.hover(r) {
            offset -= self.e.mouse_wheel().y * 24.0;
        }
        offset = offset.clamp(0.0, max);
        self.s.scroll.insert(id, offset);
        if max > 0.0 {
            let bar_h = (r.h * r.h / content_height).max(20.0);
            let y = r.y + (r.h - bar_h) * offset / max;
            self.rect(Rect::new(r.x + r.w - 4.0, y, 3.0, bar_h), theme::BUTTON_HOVER);
        }
    }

    pub fn set_scroll(&mut self, id: Id, offset: f32) {
        self.s.scroll.insert(id, offset);
    }

    /// Draws the open menu and tooltip on top of everything. Call last each frame.
    pub fn finish(&mut self) {
        self.s.popup_rect = None;
        if let Some(mut popup) = self.s.popup.take() {
            let size = self.e.window_size();
            let h = popup.options.len() as f32 * ROW + 4.0;
            let mut y = popup.anchor.y + popup.anchor.h;
            if y + h > size.y {
                y = (popup.anchor.y - h).max(0.0);
            }
            let x = popup.anchor.x.min(size.x - popup.width);
            let r = Rect::new(x, y, popup.width, h);
            self.e.ui_rounded_rect(Rect::new(r.x + 2.0, r.y + 3.0, r.w, r.h), 6.0, Vec4::new(0.0, 0.0, 0.0, 0.35));
            self.e.ui_rounded_rect(r, 6.0, theme::HEADER);
            self.e.ui_rounded_rect_outline(r, 6.0, 1.0, theme::BORDER);
            let mut keep = true;
            for (i, option) in popup.options.iter().enumerate() {
                let row = Rect::new(r.x + 2.0, r.y + 2.0 + i as f32 * ROW, r.w - 4.0, ROW);
                let hovered = row.contains(self.mouse);
                if hovered {
                    self.round(row, theme::ACCENT);
                }
                self.label(Rect::new(row.x + 8.0, row.y, row.w - 8.0, row.h), theme::TEXT, option);
                if hovered && self.e.mouse_released(MouseButton::Left) && self.s.active.is_none() {
                    self.s.popup_result = Some((popup.id, i));
                    keep = false;
                }
            }
            let clicked_outside = !std::mem::take(&mut popup.fresh)
                && (self.e.mouse_pressed(MouseButton::Left) || self.e.mouse_pressed(MouseButton::Right))
                && !r.contains(self.mouse)
                && !popup.anchor.contains(self.mouse);
            if clicked_outside || self.e.key_pressed(Key::ESCAPE) {
                keep = false;
            }
            if keep {
                self.s.popup_rect = Some(r);
                self.s.popup = Some(popup);
            }
        }
        self.draw_picker();
        if let Some(tip) = self.s.tooltip.take() {
            let w = self.text_width(&tip) + 12.0;
            let size = self.e.window_size();
            let x = (self.mouse.x + 14.0).min(size.x - w);
            let r = Rect::new(x, self.mouse.y + 18.0, w, 20.0);
            self.round(r, theme::BG);
            self.round_outline(r, theme::BORDER);
            self.label(Rect::new(r.x + 4.0, r.y, r.w, r.h), theme::TEXT, &tip);
        }
    }
}

pub fn format_number(v: f32) -> String {
    if v.is_infinite() {
        return if v > 0.0 { "inf".into() } else { "-inf".into() };
    }
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

/// Reads a number, or simple sums like "2*3" or "10/4+1".
pub fn eval(text: &str) -> Option<f32> {
    fn expr(s: &[char], i: &mut usize) -> Option<f32> {
        let mut v = term(s, i)?;
        while *i < s.len() && (s[*i] == '+' || s[*i] == '-') {
            let op = s[*i];
            *i += 1;
            let r = term(s, i)?;
            v = if op == '+' { v + r } else { v - r };
        }
        Some(v)
    }
    fn term(s: &[char], i: &mut usize) -> Option<f32> {
        let mut v = atom(s, i)?;
        while *i < s.len() && (s[*i] == '*' || s[*i] == '/') {
            let op = s[*i];
            *i += 1;
            let r = atom(s, i)?;
            v = if op == '*' { v * r } else { v / r };
        }
        Some(v)
    }
    fn atom(s: &[char], i: &mut usize) -> Option<f32> {
        if *i < s.len() && s[*i] == '-' {
            *i += 1;
            return atom(s, i).map(|v| -v);
        }
        if *i < s.len() && s[*i] == '(' {
            *i += 1;
            let v = expr(s, i)?;
            if *i < s.len() && s[*i] == ')' {
                *i += 1;
            }
            return Some(v);
        }
        let start = *i;
        while *i < s.len() && (s[*i].is_ascii_digit() || s[*i] == '.') {
            *i += 1;
        }
        s[start..*i].iter().collect::<String>().parse().ok()
    }
    let chars: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
    let mut i = 0;
    let v = expr(&chars, &mut i)?;
    (i == chars.len() && v.is_finite()).then_some(v)
}

/// Loads the first UI font that exists on this machine.
pub fn load_font(engine: &mut Engine) -> Result<FontId, String> {
    const FONTS: &[&str] = &[
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "/System/Library/Fonts/Helvetica.ttc",
        "/Library/Fonts/Arial.ttf",
        "C:/Windows/Fonts/segoeui.ttf",
        "C:/Windows/Fonts/arial.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
    ];
    //where there's no system font (a browser, a bare Linux), DejaVu Sans, which is built in
    //(free to share and embed: assets/fonts/LICENSE_DEJAVU.txt)
    const BUILT_IN: &[u8] = include_bytes!("../assets/fonts/DejaVuSans.ttf");
    let system = if cfg!(target_os = "emscripten") { None } else {
        FONTS.iter().find_map(|path| std::path::Path::new(path).exists().then(|| engine.load_font(path, 36.0).ok()).flatten())
    };
    match system {
        Some(font) => Ok(font),
        None => engine.add_font(BUILT_IN, 36.0),
    }
}

fn picker_rect(p: &Picker) -> Rect {
    let h = if p.has_alpha { 262.0 } else { 238.0 };
    Rect::new(p.anchor.x, p.anchor.y + p.anchor.h + 4.0, 228.0, h)
}

/// (colour square, hue bar, alpha bar, hex field)
fn picker_parts(p: &Picker) -> (Rect, Rect, Rect, Rect) {
    let r = picker_rect(p);
    let square = Rect::new(r.x + 10.0, r.y + 10.0, r.w - 20.0, 140.0);
    let hue = Rect::new(r.x + 10.0, square.y + square.h + 10.0, r.w - 20.0, 14.0);
    let alpha = Rect::new(r.x + 10.0, hue.y + hue.h + 10.0, r.w - 20.0, 14.0);
    let hex_y = if p.has_alpha { alpha.y + alpha.h + 8.0 } else { hue.y + hue.h + 8.0 };
    (square, hue, alpha, Rect::new(r.x + 10.0, hex_y, r.w - 20.0, ROW))
}

pub fn hsv_to_rgb(hsv: Vec3) -> Vec3 {
    let h = hsv.x.rem_euclid(1.0) * 6.0;
    let c = hsv.z * hsv.y;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let m = hsv.z - c;
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    Vec3::new(r + m, g + m, b + m)
}

pub fn rgb_to_hsv(c: Vec3) -> Vec3 {
    let max = c.max_element();
    let min = c.min_element();
    let d = max - min;
    let h = if d <= 1e-6 {
        0.0
    } else if max == c.x {
        ((c.y - c.z) / d).rem_euclid(6.0) / 6.0
    } else if max == c.y {
        ((c.z - c.x) / d + 2.0) / 6.0
    } else {
        ((c.x - c.y) / d + 4.0) / 6.0
    };
    Vec3::new(h, if max <= 1e-6 { 0.0 } else { d / max }, max)
}
