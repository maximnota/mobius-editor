//! The editor's icons, drawn with lines and boxes: the ribbon's buttons and the Explorer's classes.

use glam::{Vec2, Vec4};
use mobius_game_engine::Rect;

use crate::ui::{theme, Ui};

#[derive(Clone, Copy, PartialEq)]
pub enum Icon {
    // tools and actions
    Select,
    Move,
    Scale,
    Rotate,
    Terrain,
    Play,
    Pause,
    Stop,
    Step,
    Copy,
    Cut,
    Paste,
    Duplicate,
    Delete,
    Group,
    Ungroup,
    Anchor,
    Undo,
    Redo,
    Focus,
    Settings,
    Export,
    Online,
    Shop,
    Panel,
    // what's in a scene
    Part,
    Ball,
    Wedge,
    Cylinder,
    Model,
    Folder,
    Script,
    Light,
    Sun,
    Camera,
    Sound,
    Gui,
    Effect,
    Remote,
    Value,
    Service,
}

const BLUE: Vec4 = Vec4::new(0.35, 0.68, 1.0, 1.0);
const YELLOW: Vec4 = Vec4::new(0.95, 0.78, 0.35, 1.0);
const GREEN: Vec4 = Vec4::new(0.45, 0.82, 0.48, 1.0);
const RED: Vec4 = Vec4::new(0.95, 0.42, 0.42, 1.0);
const PURPLE: Vec4 = Vec4::new(0.72, 0.56, 0.98, 1.0);
const GREY: Vec4 = Vec4::new(0.72, 0.75, 0.8, 1.0);

/// The icon and its colour for a Roblox class (or what Mobius calls things: see `rbx::class_of`).
pub fn of_class(class: &str) -> (Icon, Vec4) {
    match class {
        "Workspace" | "Terrain" => (Icon::Service, GREEN),
        "Lighting" => (Icon::Sun, YELLOW),
        "Model" | "Tool" | "Actor" => (Icon::Model, BLUE),
        "Folder" | "Configuration" => (Icon::Folder, YELLOW),
        "Script" => (Icon::Script, GREY),
        "LocalScript" => (Icon::Script, BLUE),
        "ModuleScript" => (Icon::Script, PURPLE),
        "Camera" => (Icon::Camera, GREY),
        "SoundService" => (Icon::Service, GREY),
        "ParticleEmitter" | "Beam" | "Trail" | "Fire" | "Smoke" | "Sparkles" | "Highlight" => (Icon::Effect, YELLOW),
        "SpawnLocation" | "Seat" | "VehicleSeat" | "UnionOperation" | "NegateOperation" => (Icon::Part, GREY),
        c if c.ends_with("Part") => (Icon::Part, GREY),
        c if c.ends_with("Light") => (Icon::Light, YELLOW),
        c if c.starts_with("Sound") => (Icon::Sound, BLUE),
        c if c.starts_with("UI") || c.starts_with("Text") || c.starts_with("Image") => (Icon::Gui, BLUE),
        c if c.ends_with("Gui") || c.ends_with("Frame") || c == "Decal" => (Icon::Gui, BLUE),
        c if c.contains("Remote") || c.contains("Bindable") => (Icon::Remote, YELLOW),
        c if c.ends_with("Value") => (Icon::Value, GREEN),
        c if c.ends_with("Service") || c.starts_with("Starter") || c.ends_with("Storage") || c.ends_with("First") || matches!(c, "Players" | "Teams" | "Chat") => (Icon::Service, GREY),
        _ => (Icon::Value, GREY),
    }
}

/// The colour an action's icon has in the ribbon.
pub fn tint(icon: Icon) -> Vec4 {
    match icon {
        Icon::Play | Icon::Terrain => GREEN,
        Icon::Stop | Icon::Delete => RED,
        Icon::Move | Icon::Scale | Icon::Rotate | Icon::Pause | Icon::Step | Icon::Gui | Icon::Model | Icon::Online | Icon::Export => BLUE,
        Icon::Light | Icon::Sun | Icon::Shop | Icon::Folder | Icon::Effect => YELLOW,
        _ => theme::TEXT,
    }
}

/// Draws with positions from 0 to 1 across the icon.
struct Pen<'p, 'u> {
    ui: &'p mut Ui<'u>,
    r: Rect,
    color: Vec4,
    width: f32,
}

impl Pen<'_, '_> {
    fn at(&self, x: f32, y: f32) -> Vec2 {
        Vec2::new(self.r.x + x * self.r.w, self.r.y + y * self.r.h)
    }

    /// A line through these points.
    fn path(&mut self, points: &[(f32, f32)]) {
        for pair in points.windows(2) {
            let (a, b) = (self.at(pair[0].0, pair[0].1), self.at(pair[1].0, pair[1].1));
            self.ui.line(a, b, self.width, self.color);
        }
    }

    fn part(&self, x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::new(self.r.x + x * self.r.w, self.r.y + y * self.r.h, w * self.r.w, h * self.r.h)
    }

    /// A filled box; `round` is how much of it its corners take (0.5: a circle).
    fn fill(&mut self, x: f32, y: f32, w: f32, h: f32, round: f32) {
        let r = self.part(x, y, w, h);
        self.ui.e.ui_rounded_rect(r, round * r.w.min(r.h), self.color);
    }

    fn outline(&mut self, x: f32, y: f32, w: f32, h: f32, round: f32) {
        let r = self.part(x, y, w, h);
        self.ui.e.ui_rounded_rect_outline(r, round * r.w.min(r.h), self.width, self.color);
    }

    /// A triangle with its flat side at `x` and its point at `x + w`.
    fn arrowhead(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let steps = (h * self.r.h).ceil().max(1.0);
        for i in 0..steps as u32 {
            let t = (i as f32 + 0.5) / steps;
            let long = 1.0 - (t * 2.0 - 1.0).abs();
            let row = self.part(x, y + t * h, w * long, h / steps);
            self.ui.rect(row, self.color);
        }
    }
}

pub fn draw(ui: &mut Ui, icon: Icon, r: Rect, color: Vec4) {
    let width = (r.w / 11.0).max(1.2);
    let mut p = Pen { ui, r, color, width };
    match icon {
        Icon::Select => p.path(&[(0.25, 0.1), (0.25, 0.8), (0.43, 0.63), (0.58, 0.92), (0.68, 0.86), (0.54, 0.58), (0.78, 0.56), (0.25, 0.1)]),
        Icon::Move => {
            p.path(&[(0.5, 0.06), (0.5, 0.94)]);
            p.path(&[(0.06, 0.5), (0.94, 0.5)]);
            p.path(&[(0.36, 0.2), (0.5, 0.06), (0.64, 0.2)]);
            p.path(&[(0.36, 0.8), (0.5, 0.94), (0.64, 0.8)]);
            p.path(&[(0.2, 0.36), (0.06, 0.5), (0.2, 0.64)]);
            p.path(&[(0.8, 0.36), (0.94, 0.5), (0.8, 0.64)]);
        }
        Icon::Scale => {
            p.outline(0.1, 0.5, 0.4, 0.4, 0.1);
            p.path(&[(0.45, 0.55), (0.88, 0.12)]);
            p.path(&[(0.58, 0.12), (0.88, 0.12), (0.88, 0.42)]);
        }
        Icon::Rotate | Icon::Redo | Icon::Undo => {
            let mirror = |x: f32| if icon == Icon::Undo { 1.0 - x } else { x };
            let circle: Vec<(f32, f32)> = (0..=12).map(|i| (i as f32 * 0.42 + 0.35).sin_cos()).map(|(s, c)| (mirror(0.5 + c * 0.38), 0.52 + s * 0.38)).collect();
            p.path(&circle);
            p.path(&[(mirror(0.62), 0.28), (mirror(0.88), 0.34), (mirror(0.92), 0.08)]);
        }
        Icon::Terrain => {
            p.path(&[(0.04, 0.86), (0.36, 0.26), (0.58, 0.66), (0.7, 0.46), (0.96, 0.86), (0.04, 0.86)]);
            p.fill(0.68, 0.1, 0.2, 0.2, 0.5);
        }
        Icon::Play => p.arrowhead(0.22, 0.12, 0.66, 0.76),
        Icon::Stop => p.fill(0.18, 0.18, 0.64, 0.64, 0.12),
        Icon::Pause => {
            p.fill(0.2, 0.16, 0.22, 0.68, 0.2);
            p.fill(0.58, 0.16, 0.22, 0.68, 0.2);
        }
        Icon::Step => {
            p.fill(0.14, 0.16, 0.14, 0.68, 0.2);
            p.arrowhead(0.38, 0.16, 0.52, 0.68);
        }
        Icon::Copy | Icon::Duplicate => {
            p.outline(0.12, 0.08, 0.5, 0.62, 0.15);
            if icon == Icon::Copy { p.outline(0.38, 0.3, 0.5, 0.62, 0.15) } else { p.fill(0.38, 0.3, 0.5, 0.62, 0.15) }
        }
        Icon::Cut => {
            p.path(&[(0.26, 0.08), (0.66, 0.68)]);
            p.path(&[(0.74, 0.08), (0.34, 0.68)]);
            p.outline(0.12, 0.62, 0.28, 0.28, 0.5);
            p.outline(0.6, 0.62, 0.28, 0.28, 0.5);
        }
        Icon::Paste => {
            p.outline(0.16, 0.16, 0.68, 0.76, 0.1);
            p.fill(0.34, 0.06, 0.32, 0.2, 0.2);
            p.path(&[(0.32, 0.48), (0.68, 0.48)]);
            p.path(&[(0.32, 0.68), (0.68, 0.68)]);
        }
        Icon::Delete => {
            p.path(&[(0.2, 0.2), (0.8, 0.8)]);
            p.path(&[(0.8, 0.2), (0.2, 0.8)]);
        }
        Icon::Group | Icon::Ungroup => {
            p.outline(0.06, 0.06, 0.88, 0.88, 0.08);
            let (gap, size) = if icon == Icon::Group { (0.0, 0.26) } else { (0.08, 0.2) };
            p.fill(0.24 - gap, 0.24 - gap, size, size, 0.1);
            p.fill(0.5 + gap, 0.5 + gap, size, size, 0.1);
        }
        Icon::Anchor => {
            p.outline(0.38, 0.04, 0.24, 0.24, 0.5);
            p.path(&[(0.5, 0.28), (0.5, 0.92)]);
            p.path(&[(0.3, 0.42), (0.7, 0.42)]);
            p.path(&[(0.1, 0.58), (0.2, 0.8), (0.5, 0.94), (0.8, 0.8), (0.9, 0.58)]);
        }
        Icon::Focus => {
            p.outline(0.24, 0.24, 0.52, 0.52, 0.5);
            for (a, b) in [((0.5, 0.02), (0.5, 0.36)), ((0.5, 0.64), (0.5, 0.98)), ((0.02, 0.5), (0.36, 0.5)), ((0.64, 0.5), (0.98, 0.5))] {
                p.path(&[a, b]);
            }
        }
        Icon::Settings => {
            for (y, knob) in [(0.22, 0.6), (0.5, 0.22), (0.78, 0.5)] {
                p.path(&[(0.08, y), (0.92, y)]);
                p.fill(knob, y - 0.1, 0.2, 0.2, 0.5);
            }
        }
        Icon::Export => {
            p.path(&[(0.5, 0.62), (0.5, 0.08)]);
            p.path(&[(0.28, 0.3), (0.5, 0.08), (0.72, 0.3)]);
            p.path(&[(0.12, 0.56), (0.12, 0.9), (0.88, 0.9), (0.88, 0.56)]);
        }
        Icon::Online | Icon::Service => {
            p.outline(0.08, 0.08, 0.84, 0.84, 0.5);
            p.outline(0.32, 0.08, 0.36, 0.84, 0.5);
            p.path(&[(0.08, 0.5), (0.92, 0.5)]);
        }
        Icon::Shop => {
            p.outline(0.08, 0.08, 0.84, 0.84, 0.5);
            p.path(&[(0.66, 0.34), (0.42, 0.34), (0.36, 0.42), (0.42, 0.5), (0.58, 0.5), (0.64, 0.58), (0.58, 0.67), (0.34, 0.67)]);
            p.path(&[(0.5, 0.24), (0.5, 0.76)]);
        }
        Icon::Panel => {
            p.outline(0.06, 0.12, 0.88, 0.76, 0.08);
            p.fill(0.62, 0.12, 0.32, 0.76, 0.08);
        }
        Icon::Part => {
            p.path(&[(0.5, 0.06), (0.92, 0.28), (0.92, 0.74), (0.5, 0.96), (0.08, 0.74), (0.08, 0.28), (0.5, 0.06)]);
            p.path(&[(0.08, 0.28), (0.5, 0.5), (0.92, 0.28)]);
            p.path(&[(0.5, 0.5), (0.5, 0.96)]);
        }
        Icon::Ball => {
            p.outline(0.08, 0.08, 0.84, 0.84, 0.5);
            p.fill(0.28, 0.24, 0.2, 0.2, 0.5);
        }
        Icon::Wedge => p.path(&[(0.08, 0.86), (0.92, 0.86), (0.92, 0.16), (0.08, 0.86)]),
        Icon::Cylinder => {
            p.outline(0.16, 0.06, 0.68, 0.28, 0.5);
            p.path(&[(0.16, 0.2), (0.16, 0.8), (0.34, 0.93), (0.66, 0.93), (0.84, 0.8), (0.84, 0.2)]);
        }
        Icon::Model => {
            p.outline(0.06, 0.4, 0.42, 0.42, 0.1);
            p.fill(0.52, 0.16, 0.42, 0.42, 0.1);
        }
        Icon::Folder => {
            p.fill(0.04, 0.16, 0.42, 0.3, 0.2);
            p.fill(0.04, 0.28, 0.92, 0.58, 0.12);
        }
        Icon::Script => {
            p.outline(0.16, 0.06, 0.68, 0.88, 0.1);
            p.path(&[(0.32, 0.3), (0.68, 0.3)]);
            p.path(&[(0.32, 0.5), (0.68, 0.5)]);
            p.path(&[(0.32, 0.7), (0.54, 0.7)]);
        }
        Icon::Light => {
            p.fill(0.24, 0.06, 0.52, 0.56, 0.5);
            p.fill(0.36, 0.62, 0.28, 0.12, 0.0);
            p.fill(0.4, 0.8, 0.2, 0.1, 0.3);
        }
        Icon::Sun => {
            p.fill(0.3, 0.3, 0.4, 0.4, 0.5);
            for i in 0..8 {
                let (s, c) = (i as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
                p.path(&[(0.5 + c * 0.32, 0.5 + s * 0.32), (0.5 + c * 0.47, 0.5 + s * 0.47)]);
            }
        }
        Icon::Camera => {
            p.fill(0.04, 0.28, 0.62, 0.46, 0.15);
            p.path(&[(0.68, 0.46), (0.94, 0.28), (0.94, 0.74), (0.68, 0.56)]);
        }
        Icon::Sound => {
            p.fill(0.06, 0.36, 0.22, 0.28, 0.0);
            p.path(&[(0.26, 0.38), (0.5, 0.16), (0.5, 0.84), (0.26, 0.62)]);
            p.path(&[(0.64, 0.34), (0.72, 0.5), (0.64, 0.66)]);
            p.path(&[(0.78, 0.22), (0.92, 0.5), (0.78, 0.78)]);
        }
        Icon::Gui => {
            p.outline(0.06, 0.14, 0.88, 0.72, 0.08);
            p.fill(0.18, 0.28, 0.36, 0.16, 0.2);
            p.path(&[(0.18, 0.62), (0.8, 0.62)]);
        }
        Icon::Effect => {
            for (x, y, size) in [(0.36, 0.5, 0.36), (0.74, 0.26, 0.2), (0.76, 0.76, 0.16), (0.16, 0.16, 0.14)] {
                p.path(&[(x - size, y), (x + size, y)]);
                p.path(&[(x, y - size), (x, y + size)]);
            }
        }
        Icon::Remote => {
            p.path(&[(0.08, 0.34), (0.9, 0.34), (0.7, 0.14)]);
            p.path(&[(0.92, 0.66), (0.1, 0.66), (0.3, 0.86)]);
        }
        Icon::Value => p.outline(0.2, 0.2, 0.6, 0.6, 0.25),
    }
}
