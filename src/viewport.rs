//! The scene view: the editor's camera, clicking to select, the move/rotate/scale gizmos,
//! the grid and the icons for lights and cameras.

use std::collections::HashMap;
use std::path::Path;

use glam::{Mat4, Quat, Vec2, Vec3, Vec4};
use mobius_game_engine::{Engine, Key, MouseButton, Rect};

use crate::scene::{EntityId, Mode, Scene, Shape};
use crate::ui::{theme, Ui};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    Select,
    Move,
    Rotate,
    Scale,
    /// The terrain painter (see `terrain_paint`).
    Paint,
}

/// How near the editor's camera sees: closer in only when working on something small that's right
/// there (see `sync::NEAR`). Zoomed in is not enough: that stays so when the camera flies off, and
/// then everything far away would flicker.
fn near(distance: f32, nearest: f32) -> f32 {
    (distance * 0.05).max(nearest * 0.5).clamp(0.02, crate::sync::NEAR)
}

/// The editor's own camera (not one in the scene).
pub struct EditorCamera {
    pub pivot: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    /// 2D: how many units the view shows top to bottom.
    pub size: f32,
}

impl Default for EditorCamera {
    fn default() -> Self {
        Self { pivot: Vec3::new(0.0, 0.5, 0.0), yaw: -90.0, pitch: -20.0, distance: 10.0, size: 12.0 }
    }
}

impl EditorCamera {
    pub fn forward(&self) -> Vec3 {
        let (yaw, pitch) = (self.yaw.to_radians(), self.pitch.to_radians());
        Vec3::new(yaw.cos() * pitch.cos(), pitch.sin(), yaw.sin() * pitch.cos()).normalize()
    }

    pub fn position(&self, mode: Mode) -> Vec3 {
        match mode {
            Mode::ThreeD => self.pivot - self.forward() * self.distance,
            Mode::TwoD => Vec3::new(self.pivot.x, self.pivot.y, 50.0),
        }
    }

    pub fn apply(&self, engine: &mut Engine, mode: Mode) {
        engine.camera.position = self.position(mode);
        let nearest = engine.nearest_object(self.distance * 2.0);
        let cam = &mut engine.camera;
        cam.up = Vec3::Y;
        match mode {
            Mode::ThreeD => {
                cam.front = self.forward();
                cam.fov = 60.0;
                cam.orthographic = None;
                cam.near = near(self.distance, nearest);
            }
            Mode::TwoD => {
                cam.front = Vec3::NEG_Z;
                cam.orthographic = Some(self.size);
            }
        }
    }

    /// Right-drag looks around (WASD/QE fly while it's held), middle-drag or Alt+right pans,
    /// Alt+left-drag orbits, the wheel or a pinch zooms. In 2D any drag but the left one pans.
    /// Mouse and keyboard control of the view. `keys`: the view has keyboard focus (it was
    /// clicked last and nothing is being typed), so WASD/arrows move it without a mouse button.
    pub fn control(&mut self, engine: &Engine, mode: Mode, hovering: bool, keys: bool, dt: f32) {
        let delta = engine.mouse_delta();
        let nearer = if hovering { (1.0 - engine.mouse_wheel().y * 0.1).max(0.1) / engine.pinch() } else { 1.0 };
        let alt = engine.key_held(Key::LEFT_ALT) || engine.key_held(Key::RIGHT_ALT);
        let right = engine.mouse_held(MouseButton::Right);
        let middle = engine.mouse_held(MouseButton::Middle);
        let left = engine.mouse_held(MouseButton::Left);
        let window_h = engine.window_size().y;
        let held = |a: Key, b: Key| engine.key_held(a) || engine.key_held(b);
        let fast = if engine.key_held(Key::LEFT_SHIFT) || engine.key_held(Key::RIGHT_SHIFT) { 3.0 } else { 1.0 };
        let keys = keys || right;
        match mode {
            Mode::TwoD => {
                if right || middle {
                    let units = self.size / window_h;
                    self.pivot += Vec3::new(-delta.x * units, delta.y * units, 0.0);
                }
                if keys {
                    let mut pan = Vec3::ZERO;
                    if held(Key::W, Key::UP) { pan.y += 1.0; }
                    if held(Key::S, Key::DOWN) { pan.y -= 1.0; }
                    if held(Key::D, Key::RIGHT) { pan.x += 1.0; }
                    if held(Key::A, Key::LEFT) { pan.x -= 1.0; }
                    self.pivot += pan.normalize_or_zero() * self.size * 0.8 * fast * dt;
                    if engine.key_held(Key::E) { self.size = (self.size * (1.0 - 1.5 * dt)).max(0.5); }
                    if engine.key_held(Key::Q) { self.size = (self.size * (1.0 + 1.5 * dt)).min(500.0); }
                }
                if nearer != 1.0 {
                    self.size = (self.size * nearer).clamp(0.5, 500.0);
                }
            }
            Mode::ThreeD => {
                let fwd = self.forward();
                let side = fwd.cross(Vec3::Y).normalize_or(Vec3::X);
                let up = side.cross(fwd);
                if middle || (right && alt) {
                    let units = self.distance * 0.0018;
                    self.pivot += (-side * delta.x + up * delta.y) * units;
                } else if left && alt {
                    self.yaw += delta.x * 0.3;
                    self.pitch = (self.pitch - delta.y * 0.3).clamp(-89.0, 89.0);
                } else if right {
                    //look around from where the camera is
                    let position = self.position(mode);
                    self.yaw += delta.x * 0.25;
                    self.pitch = (self.pitch - delta.y * 0.25).clamp(-89.0, 89.0);
                    self.pivot = position + self.forward() * self.distance;
                }
                if keys {
                    let fwd = self.forward();
                    let side = fwd.cross(Vec3::Y).normalize_or(Vec3::X);
                    let mut fly = Vec3::ZERO;
                    if held(Key::W, Key::UP) { fly += fwd; }
                    if held(Key::S, Key::DOWN) { fly -= fwd; }
                    if held(Key::D, Key::RIGHT) { fly += side; }
                    if held(Key::A, Key::LEFT) { fly -= side; }
                    if engine.key_held(Key::E) { fly += Vec3::Y; }
                    if engine.key_held(Key::Q) { fly -= Vec3::Y; }
                    self.pivot += fly.normalize_or_zero() * (4.0 + self.distance) * fast * dt;
                }
                if nearer != 1.0 {
                    self.distance = (self.distance * nearer).clamp(0.2, 1000.0);
                }
            }
        }
    }

    /// Moves the view to look at a spot from a sensible distance.
    pub fn frame(&mut self, center: Vec3, radius: f32) {
        self.pivot = center;
        self.distance = (radius * 3.0).max(2.0);
        self.size = (radius * 4.0).max(4.0);
    }
}

/// The box a shape fills before its transform: (min, max).
pub fn local_bounds(shape: &Shape, project: &Path, cache: &mut HashMap<String, (Vec3, Vec3)>) -> Option<(Vec3, Vec3)> {
    let flat = 0.01;
    Some(match shape {
        Shape::None => return None,
        Shape::Primitive(p) => match p.as_str() {
            "plane" => (Vec3::new(-0.5, -flat, -0.5), Vec3::new(0.5, flat, 0.5)),
            "quad" | "circle" | "triangle" => (Vec3::new(-0.5, -0.5, -flat), Vec3::new(0.5, 0.5, flat)),
            "mobius" => (Vec3::new(-0.65, -0.2, -0.65), Vec3::new(0.65, 0.2, 0.65)),
            _ => (Vec3::splat(-0.5), Vec3::splat(0.5)),
        },
        Shape::Model(path) => *cache.entry(path.clone()).or_insert_with(|| obj_bounds(&project.join(path))),
    })
}

fn obj_bounds(path: &Path) -> (Vec3, Vec3) {
    let mut min = Vec3::splat(f32::MAX);
    let mut max = Vec3::splat(f32::MIN);
    for line in std::fs::read_to_string(path).unwrap_or_default().lines() {
        let mut parts = line.split_whitespace();
        if parts.next() != Some("v") {
            continue;
        }
        let v: Vec<f32> = parts.take(3).filter_map(|p| p.parse().ok()).collect();
        if v.len() == 3 {
            let p = Vec3::new(v[0], v[1], v[2]);
            min = min.min(p);
            max = max.max(p);
        }
    }
    if min.x > max.x { (Vec3::splat(-0.5), Vec3::splat(0.5)) } else { (min, max) }
}

/// Where a ray hits a box, as the distance along the ray.
pub fn ray_box(origin: Vec3, dir: Vec3, min: Vec3, max: Vec3) -> Option<f32> {
    let inv = dir.recip();
    let t1 = (min - origin) * inv;
    let t2 = (max - origin) * inv;
    let near = t1.min(t2).max_element();
    let far = t1.max(t2).min_element();
    (far >= near.max(0.0)).then_some(near.max(0.0))
}

/// The entity under a point of the window, nearest first: icons, then shapes.
/// What's under `point`: an object's mesh, or the icon of a light or camera. Clicking the same
/// spot again cycles through what's there, so an icon in front of an object doesn't hide it.
///
/// Terrain is never picked, but it hides what's behind it: `ground` is how far off it is there.
pub fn pick(engine: &Engine, scene: &Scene, project: &Path, cache: &mut HashMap<String, (Vec3, Vec3)>, point: Vec2, selected: Option<EntityId>, ground: Option<f32>) -> Option<EntityId> {
    let mut hits: Vec<EntityId> = Vec::new();
    let (origin, dir) = engine.screen_ray(point);
    let mut meshes: Vec<(f32, EntityId)> = Vec::new();
    for e in &scene.entities {
        if crate::terrain::is_terrain(e) || !scene.active_in_hierarchy(e.id) {
            continue;
        }
        let Some((min, max)) = local_bounds(&e.shape, project, cache) else { continue };
        let inverse = scene.world_matrix(e.id).inverse();
        if !inverse.is_finite() {
            continue;
        }
        let local_origin = inverse.transform_point3(origin);
        let local_dir = inverse.transform_vector3(dir);
        if let Some(t) = ray_box(local_origin, local_dir, min, max) {
            //compare in world space
            let world_hit = scene.world_matrix(e.id).transform_point3(local_origin + local_dir * t);
            let distance = (world_hit - origin).length();
            //(a little past the ground is fine: things lie flat on it, and are sunk into it)
            if ground.is_none_or(|g| distance < g + 0.5 + g * 0.01) {
                meshes.push((distance, e.id));
            }
        }
    }
    meshes.sort_by(|a, b| a.0.total_cmp(&b.0));
    hits.extend(meshes.first().map(|m| m.1));
    for e in &scene.entities {
        if has_icon(e, selected) {
            let at = scene.world_matrix(e.id).w_axis.truncate();
            if engine.world_to_screen(at).is_some_and(|screen| (screen - point).length() < 12.0) {
                hits.push(e.id);
            }
        }
    }
    hits.extend(meshes.iter().skip(1).map(|m| m.1));
    match selected.and_then(|s| hits.iter().position(|&h| h == s)) {
        Some(i) => Some(hits[(i + 1) % hits.len()]),
        None => hits.first().copied(),
    }
}

/// What a drag-to-select box goes round: things you can see (or their icons) whose middle
/// lands inside the box on screen.
pub fn in_box(engine: &Engine, scene: &Scene, project: &Path, cache: &mut HashMap<String, (Vec3, Vec3)>, r: Rect) -> Vec<EntityId> {
    let mut found = Vec::new();
    for e in &scene.entities {
        if crate::terrain::is_terrain(e) || !scene.active_in_hierarchy(e.id) {
            continue;
        }
        //a part's decals and textures go with it rather than on their own
        if e.roblox.as_ref().is_some_and(|r| matches!(r.class.as_str(), "Decal" | "Texture")) {
            continue;
        }
        let world = scene.world_matrix(e.id);
        let middle = match local_bounds(&e.shape, project, cache) {
            Some((min, max)) => world.transform_point3((min + max) * 0.5),
            None if has_icon(e, None) => world.w_axis.truncate(),
            None => continue,
        };
        if let Some(p) = engine.world_to_screen(middle) {
            if p.x >= r.x && p.x <= r.x + r.w && p.y >= r.y && p.y <= r.y + r.h {
                found.push(e.id);
            }
        }
    }
    found
}

fn axis_color(i: usize) -> Vec4 {
    [theme::RED, theme::GREEN, theme::BLUE, theme::TEXT][i]
}

/// A drag in progress on a gizmo handle.
pub struct GizmoDrag {
    entity: EntityId,
    /// 0-2 x/y/z, 3 the centre handle.
    axis: usize,
    start_mouse: Vec2,
    start_world: Mat4,
    start_scale: Vec3,
    /// Points the mouse travels per world unit along the axis, and which way on screen.
    screen_dir: Vec2,
    pixels_per_unit: f32,
    plane_start: Option<Vec3>,
}

struct Handle {
    axis: usize,
    hit: f32,
}

/// The world size that shows up about `pixels` tall at `at`.
fn world_size(engine: &Engine, at: Vec3, pixels: f32) -> f32 {
    let cam = &engine.camera;
    let window_h = engine.window_size().y;
    match cam.orthographic {
        Some(size) => size * pixels / window_h,
        None => {
            let distance = (at - cam.position).dot(cam.front).max(0.1);
            2.0 * distance * (cam.fov.to_radians() / 2.0).tan() * pixels / window_h
        }
    }
}

fn segment_distance(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_squared().max(1e-6)).clamp(0.0, 1.0);
    (a + ab * t - p).length()
}

fn ring_points(engine: &Engine, center: Vec3, axis: Vec3, radius: f32) -> Vec<Option<Vec2>> {
    let a = axis.any_orthonormal_vector();
    let b = axis.cross(a);
    (0..=48)
        .map(|i| {
            let t = i as f32 / 48.0 * std::f32::consts::TAU;
            engine.world_to_screen(center + (a * t.cos() + b * t.sin()) * radius)
        })
        .collect()
}

/// Draws the gizmo for the selected entity and lets it be dragged.
/// Returns true while the mouse is on or dragging the gizmo (so clicks don't select).
pub fn gizmo(ui: &mut Ui, scene: &mut Scene, selected: EntityId, tool: Tool, drag: &mut Option<GizmoDrag>, viewport: Rect) -> bool {
    if matches!(tool, Tool::Select | Tool::Paint) || scene.get(selected).is_none() || crate::terrain_paint::is_ground(scene, selected) {
        *drag = None;
        return false;
    }
    let two_d = scene.settings.mode == Mode::TwoD;
    let world = scene.world_matrix(selected);
    let origin = world.w_axis.truncate();
    let Some(center) = ui.e.world_to_screen(origin) else { return false };
    let length = world_size(ui.e, origin, 90.0);
    let axes = [Vec3::X, Vec3::Y, Vec3::Z];
    let usable: Vec<usize> = if two_d { vec![0, 1] } else { vec![0, 1, 2] };
    let mouse = ui.mouse;

    //what's under the mouse
    let mut hover: Option<Handle> = None;
    let mut consider = |axis: usize, hit: f32| {
        if hit < 9.0 && hover.as_ref().is_none_or(|h| hit < h.hit) {
            hover = Some(Handle { axis, hit });
        }
    };
    match tool {
        Tool::Move | Tool::Scale => {
            for &i in &usable {
                if let Some(end) = ui.e.world_to_screen(origin + axes[i] * length) {
                    consider(i, segment_distance(mouse, center + (end - center) * 0.2, end));
                }
            }
            if (mouse - center).abs().max_element() < 8.0 {
                consider(3, 0.0);
            }
        }
        Tool::Rotate => {
            let rings: Vec<usize> = if two_d { vec![2] } else { vec![0, 1, 2] };
            for i in rings {
                let pts = ring_points(ui.e, origin, axes[i], length * 0.8);
                let d = pts.windows(2).filter_map(|w| Some(segment_distance(mouse, w[0]?, w[1]?))).fold(f32::MAX, f32::min);
                consider(i, d);
            }
        }
        Tool::Select | Tool::Paint => {}
    }
    let hover = hover.filter(|_| viewport.contains(mouse) && !ui.mouse_over_ui());

    //start dragging
    if drag.is_none() && ui.e.mouse_pressed(MouseButton::Left) {
        if let Some(h) = &hover {
            let (screen_dir, pixels_per_unit) = if h.axis < 3 {
                let end = ui.e.world_to_screen(origin + axes[h.axis] * length).unwrap_or(center + Vec2::X);
                let v = end - center;
                (v.normalize_or(Vec2::X), v.length().max(1.0) / length)
            } else {
                (Vec2::X, 90.0 / length)
            };
            let plane_start = (h.axis == 3 && tool == Tool::Move).then(|| plane_hit(ui.e, mouse, origin)).flatten();
            *drag = Some(GizmoDrag {
                entity: selected,
                axis: h.axis,
                start_mouse: mouse,
                start_world: world,
                start_scale: scene.get(selected).map(|e| e.transform.scale).unwrap_or(Vec3::ONE),
                screen_dir,
                pixels_per_unit,
                plane_start,
            });
        }
    }

    //keep dragging
    let snap = ui.modifier();
    if let Some(d) = drag.as_ref().filter(|d| d.entity == selected) {
        if !ui.e.mouse_held(MouseButton::Left) {
            *drag = None;
        } else {
            apply_drag(ui.e, scene, d, tool, mouse, snap, two_d);
        }
    } else if drag.is_some() {
        *drag = None;
    }

    //draw it (after any change, from the new position)
    let world = scene.world_matrix(selected);
    let origin = world.w_axis.truncate();
    let Some(center) = ui.e.world_to_screen(origin) else { return hover.is_some() || drag.is_some() };
    let active_axis = drag.as_ref().map(|d| d.axis).or(hover.as_ref().map(|h| h.axis));
    let color = |i: usize| if active_axis == Some(i) { theme::YELLOW } else { axis_color(i) };
    match tool {
        Tool::Move | Tool::Scale => {
            for &i in &usable {
                let Some(end) = ui.e.world_to_screen(origin + axes[i] * length) else { continue };
                ui.line(center, end, 3.0, color(i));
                let size = if tool == Tool::Scale { 9.0 } else { 11.0 };
                ui.rect(Rect::new(end.x - size / 2.0, end.y - size / 2.0, size, size), color(i));
            }
            ui.rect(Rect::new(center.x - 6.0, center.y - 6.0, 12.0, 12.0), color(3).with_w(0.85));
        }
        Tool::Rotate => {
            let rings: Vec<usize> = if two_d { vec![2] } else { vec![0, 1, 2] };
            for i in rings {
                let pts = ring_points(ui.e, origin, axes[i], length * 0.8);
                for w in pts.windows(2) {
                    if let (Some(a), Some(b)) = (w[0], w[1]) {
                        ui.line(a, b, 2.5, color(i));
                    }
                }
            }
            if let Some(d) = drag.as_ref() {
                ui.line(center, mouse, 1.0, theme::YELLOW);
                let _ = d;
            }
        }
        Tool::Select | Tool::Paint => {}
    }
    hover.is_some() || drag.is_some()
}

/// Where the mouse ray meets the plane through `point` facing the camera.
fn plane_hit(engine: &Engine, mouse: Vec2, point: Vec3) -> Option<Vec3> {
    let (origin, dir) = engine.screen_ray(mouse);
    let normal = engine.camera.front;
    let denom = dir.dot(normal);
    if denom.abs() < 1e-5 {
        return None;
    }
    let t = (point - origin).dot(normal) / denom;
    (t > 0.0).then(|| origin + dir * t)
}

fn apply_drag(engine: &Engine, scene: &mut Scene, d: &GizmoDrag, tool: Tool, mouse: Vec2, snap: bool, two_d: bool) {
    let parent = scene.parent_matrix(d.entity);
    let (start_scale_w, start_rot_w, start_pos_w) = d.start_world.to_scale_rotation_translation();
    let _ = start_scale_w;
    let moved = mouse - d.start_mouse;
    let Some(entity) = scene.get_mut(d.entity) else { return };
    match tool {
        Tool::Move => {
            let mut target = if d.axis < 3 {
                let along = moved.dot(d.screen_dir) / d.pixels_per_unit;
                let mut axis = Vec3::ZERO;
                axis[d.axis] = 1.0;
                start_pos_w + axis * along
            } else {
                match (d.plane_start, plane_hit(engine, mouse, start_pos_w)) {
                    (Some(a), Some(b)) => start_pos_w + (b - a),
                    _ => start_pos_w,
                }
            };
            if two_d {
                target.z = start_pos_w.z;
            }
            if snap {
                let step = 0.5;
                target = (target / step).round() * step;
                if two_d {
                    target.z = start_pos_w.z;
                }
            }
            entity.transform.position = parent.inverse().transform_point3(target);
        }
        Tool::Rotate => {
            let center = engine.world_to_screen(start_pos_w).unwrap_or(Vec2::ZERO);
            let a = d.start_mouse - center;
            let b = mouse - center;
            let mut angle = (a.x * b.y - a.y * b.x).atan2(a.dot(b)).to_degrees();
            let mut axis = Vec3::ZERO;
            axis[d.axis] = 1.0;
            //screen y points down, so turning clockwise on screen is positive here;
            //flip when the axis points at the camera
            if axis.dot(engine.camera.front) > 0.0 {
                angle = -angle;
            }
            if snap {
                angle = (angle / 15.0).round() * 15.0;
            }
            let world_rot = Quat::from_axis_angle(axis, -angle.to_radians()) * start_rot_w;
            let (_, parent_rot, _) = parent.to_scale_rotation_translation();
            let local = parent_rot.inverse() * world_rot;
            let (x, y, z) = local.to_euler(glam::EulerRot::XYZ);
            entity.transform.rotation = Vec3::new(x.to_degrees(), y.to_degrees(), z.to_degrees());
        }
        Tool::Scale => {
            let amount = if d.axis < 3 { moved.dot(d.screen_dir) } else { moved.x - moved.y };
            let mut factor = (1.0 + amount / 100.0).max(0.01);
            if snap {
                factor = ((factor * 10.0).round() / 10.0).max(0.1);
            }
            let mut scale = d.start_scale;
            if d.axis < 3 {
                scale[d.axis] *= factor;
            } else {
                scale *= factor;
            }
            entity.transform.scale = scale;
        }
        Tool::Select | Tool::Paint => {}
    }
}

/// An outline around the selected entity's box.
pub fn draw_selection(ui: &mut Ui, scene: &Scene, project: &Path, cache: &mut HashMap<String, (Vec3, Vec3)>, id: EntityId) {
    let Some(e) = scene.get(id) else { return };
    let world = scene.world_matrix(id);
    let Some((min, max)) = local_bounds(&e.shape, project, cache) else { return };
    let corner = |i: usize| {
        let p = Vec3::new(if i & 1 == 0 { min.x } else { max.x }, if i & 2 == 0 { min.y } else { max.y }, if i & 4 == 0 { min.z } else { max.z });
        ui.e.world_to_screen(world.transform_point3(p))
    };
    let corners: Vec<Option<Vec2>> = (0..8).map(corner).collect();
    let edges = [(0, 1), (2, 3), (4, 5), (6, 7), (0, 2), (1, 3), (4, 6), (5, 7), (0, 4), (1, 5), (2, 6), (3, 7)];
    for (a, b) in edges {
        if let (Some(a), Some(b)) = (corners[a], corners[b]) {
            ui.line(a, b, 1.5, Vec4::new(1.0, 0.6, 0.15, 1.0));
        }
    }
}

/// Whether an entity gets a marker in the view (and can be clicked by it). A Roblox place has
/// thousands of shapeless instances (models, folders, keyframes, textures...) sitting on its parts:
/// like Studio, only its lights and cameras get one, or whichever is selected.
fn has_icon(e: &crate::scene::Entity, selected: Option<EntityId>) -> bool {
    e.shape == Shape::None && (e.roblox.is_none() || e.light.is_some() || e.camera.is_some() || selected == Some(e.id))
}

/// Markers for lights and cameras (and empty objects), which have nothing to see otherwise.
/// Lights and cameras are drawn as outlines of what they are: a bulb for a point light, a cone
/// for a spot light, a sun with its rays for the sun, and a camera with its view; picked, a
/// light also shows how far it reaches.
///
/// So a place with dozens of lamps doesn't disappear under wire, as in Unity and Godot: what
/// isn't picked is drawn fainter, fades out with distance, and an icon landing on top of one
/// already drawn is left out (the picked one always shows, with its full reach).
pub fn draw_icons(ui: &mut Ui, scene: &Scene, selected: Option<EntityId>) {
    /// Icons are full size (which is small) up to this far away (world units), then shrink
    /// with distance like the things around them, and fade out to nothing by `GONE`.
    const FULL: f32 = 12.0;
    const FADE_FROM: f32 = 30.0;
    const GONE: f32 = 50.0;
    /// Icons nearer each other than this on screen (pixels) are drawn once.
    const SPACING: f32 = 16.0;
    let camera = ui.e.camera.position;
    let mut drawn: Vec<Vec2> = Vec::new();
    //the picked one first, so the others make room for it
    let order = scene.entities.iter().filter(|e| selected == Some(e.id)).chain(scene.entities.iter().filter(|e| selected != Some(e.id)));
    for e in order {
        if !has_icon(e, selected) {
            continue;
        }
        let world = scene.world_matrix(e.id);
        let at = world.w_axis.truncate();
        let Some(p) = ui.e.world_to_screen(at) else { continue };
        let picked = selected == Some(e.id);
        let distance = at.distance(camera);
        let fade = if picked { 1.0 } else { (1.0 - (distance - FADE_FROM) / (GONE - FADE_FROM)).clamp(0.0, 1.0) * 0.6 };
        let scale = if picked { 1.0 } else { 0.7 * (FULL / distance.max(FULL)).max(0.35) };
        if fade <= 0.02 || (!picked && drawn.iter().any(|d| d.distance(p) < SPACING)) {
            continue;
        }
        drawn.push(p);
        let highlight = Vec4::new(1.0, 0.6, 0.15, 1.0);
        let mut pen = Pen { ui: &mut *ui, color: Vec4::ONE, scale };
        if let Some(l) = &e.light {
            //the light's own colour, brightened so a dim or dark one still shows
            let c = l.color / l.color.max_element().max(1e-3);
            pen.color = if picked { highlight } else { (c * 0.75 + Vec3::splat(0.25)).extend(fade) };
            light_outline(&mut pen, world, at, p, l, picked);
        } else if let Some(camera) = &e.camera {
            pen.color = if picked { highlight } else { Vec4::new(0.8, 0.85, 0.95, fade) };
            camera_outline(&mut pen, world, at, camera.fov);
        } else {
            let r = Rect::new(p.x - 10.0, p.y - 10.0, 20.0, 20.0);
            ui.rect(r, if picked { Vec4::new(1.0, 0.6, 0.15, 0.95) } else { Vec4::new(0.1, 0.1, 0.12, 0.8) });
            ui.outline(r, theme::TEXT_DIM);
            ui.label_centered(r, theme::TEXT, "+");
        }
    }
}

/// Draws outlines, each line over a dark edge so it shows on bright and dark backgrounds alike.
struct Pen<'a, 'b> {
    ui: &'a mut Ui<'b>,
    color: Vec4,
    /// How big icons are drawn (1 = full size): smaller further away.
    scale: f32,
}

impl Pen<'_, '_> {
    fn flat(&mut self, a: Vec2, b: Vec2) {
        self.ui.line(a, b, 2.5, Vec4::new(0.0, 0.0, 0.0, 0.4 * self.color.w));
        self.ui.line(a, b, 1.0, self.color);
    }

    /// A line in the world (left out if it goes behind the camera).
    fn line(&mut self, a: Vec3, b: Vec3) {
        if let (Some(a), Some(b)) = (self.ui.e.world_to_screen(a), self.ui.e.world_to_screen(b)) {
            self.flat(a, b);
        }
    }

    /// A circle in the world round `centre`, in the plane of `u` and `v` (each `radius` long).
    fn circle(&mut self, centre: Vec3, u: Vec3, v: Vec3, segments: u32) {
        let at = |i: u32| {
            let t = i as f32 / segments as f32 * std::f32::consts::TAU;
            centre + u * t.cos() + v * t.sin()
        };
        for i in 0..segments {
            self.line(at(i), at(i + 1));
        }
    }

    /// An arc on the screen, from angle `from` to `to` (radians, 0 to the right, down positive).
    fn arc(&mut self, centre: Vec2, radius: f32, from: f32, to: f32) {
        let segments = 14;
        let at = |i: u32| {
            let t = from + (to - from) * i as f32 / segments as f32;
            centre + Vec2::new(t.cos(), t.sin()) * radius
        };
        for i in 0..segments {
            self.flat(at(i), at(i + 1));
        }
    }
}

fn light_outline(pen: &mut Pen, world: Mat4, at: Vec3, p: Vec2, light: &crate::scene::Light, picked: bool) {
    use crate::scene::LightKind;
    use std::f32::consts::{FRAC_PI_2, PI, TAU};
    let forward = crate::sync::forward(world);
    //two directions square to the way it points, for its circles
    let side = forward.any_orthonormal_vector();
    let up = forward.cross(side);
    match light.kind {
        LightKind::Point => {
            //a light bulb: the glass, its neck, the screw base, and rays off the top
            let k = pen.scale;
            let glass = p + Vec2::new(0.0, -4.0 * k);
            let r = 8.0 * k;
            let open = 0.75; //how far either side of straight down the glass opens to the neck
            pen.arc(glass, r, FRAC_PI_2 + open, FRAC_PI_2 - open + TAU);
            let (left, right) = (glass + Vec2::new(-(open.sin()) * r, open.cos() * r), glass + Vec2::new(open.sin() * r, open.cos() * r));
            let base = p.y + 8.0 * k;
            pen.flat(left, Vec2::new(p.x - 3.5 * k, base));
            pen.flat(right, Vec2::new(p.x + 3.5 * k, base));
            for (y, half) in [(base, 3.5 * k), (base + 3.0 * k, 3.0 * k), (base + 6.0 * k, 1.5 * k)] {
                pen.flat(Vec2::new(p.x - half, y), Vec2::new(p.x + half, y));
            }
            for angle in [-90.0f32, -135.0, -45.0, 180.0, 0.0] {
                let d = Vec2::from_angle(angle.to_radians());
                pen.flat(glass + d * (r + 3.0 * k), glass + d * (r + 7.0 * k));
            }
            if picked {
                //how far it reaches: a wire sphere
                let reach = light.range.max(0.0);
                pen.circle(at, Vec3::X * reach, Vec3::Y * reach, 48);
                pen.circle(at, Vec3::Y * reach, Vec3::Z * reach, 48);
                pen.circle(at, Vec3::X * reach, Vec3::Z * reach, 48);
            }
        }
        LightKind::Spot => {
            //its cone: from the light out to a ring, as long as its reach when picked
            let length = if picked { light.range.max(0.0) } else { world_size(pen.ui.e, at, 26.0 * pen.scale) };
            let half = light.outer_angle.max(light.inner_angle).clamp(1.0, 89.0).to_radians();
            let end = at + forward * length;
            let radius = length * half.tan();
            pen.circle(end, side * radius, up * radius, if picked { 32 } else { 16 });
            for i in 0..4 {
                let t = i as f32 * FRAC_PI_2;
                pen.line(at, end + (side * t.cos() + up * t.sin()) * radius);
            }
            if picked && light.inner_angle < light.outer_angle {
                //where it's at full brightness
                let inner = length * light.inner_angle.clamp(0.0, 89.0).to_radians().tan();
                pen.circle(end, side * inner, up * inner, 32);
            }
            //a small housing at the light itself
            let housing = world_size(pen.ui.e, at, 7.0 * pen.scale);
            pen.circle(at, side * housing, up * housing, 16);
        }
        LightKind::Directional => {
            //a sun: a ring with rays round it...
            let k = pen.scale;
            let r = 7.0 * k;
            pen.arc(p, r, 0.0, TAU);
            for i in 0..8 {
                let d = Vec2::from_angle(i as f32 * PI / 4.0);
                pen.flat(p + d * (r + 3.0 * k), p + d * (r + 8.0 * k));
            }
            //...and parallel arrows the way its light falls
            let size = world_size(pen.ui.e, at, 60.0 * pen.scale);
            let spread = world_size(pen.ui.e, at, 14.0 * pen.scale);
            for offset in [Vec3::ZERO, side * spread, -side * spread] {
                let start = at + offset + forward * world_size(pen.ui.e, at, 18.0 * pen.scale);
                let tip = start + forward * size * if offset == Vec3::ZERO { 1.0 } else { 0.7 };
                pen.line(start, tip);
                let barb = size * 0.18;
                pen.line(tip, tip - forward * barb + side * barb * 0.6);
                pen.line(tip, tip - forward * barb - side * barb * 0.6);
            }
        }
    }
}

/// A camera: a box body with a lens, and the shape of what it sees out in front.
fn camera_outline(pen: &mut Pen, world: Mat4, at: Vec3, fov: f32) {
    let forward = crate::sync::forward(world);
    let right = world.transform_vector3(Vec3::X).normalize_or(Vec3::X);
    let up = world.transform_vector3(Vec3::Y).normalize_or(Vec3::Y);
    let s = world_size(pen.ui.e, at, 10.0 * pen.scale);
    //the body, a box behind the lens
    let corner = |x: f32, y: f32, z: f32| at + right * x * s + up * y * s - forward * z * s;
    let back: Vec<Vec3> = [(-1.0, -0.7), (1.0, -0.7), (1.0, 0.7), (-1.0, 0.7)].iter().map(|&(x, y)| corner(x, y, 2.0)).collect();
    let front: Vec<Vec3> = [(-1.0, -0.7), (1.0, -0.7), (1.0, 0.7), (-1.0, 0.7)].iter().map(|&(x, y)| corner(x, y, 0.0)).collect();
    for i in 0..4 {
        pen.line(back[i], back[(i + 1) % 4]);
        pen.line(front[i], front[(i + 1) % 4]);
        pen.line(back[i], front[i]);
    }
    //what it sees: a pyramid out from the lens
    let depth = s * 3.5;
    let half = (fov.clamp(5.0, 170.0) / 2.0).to_radians().tan() * depth;
    let far: Vec<Vec3> = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
        .iter()
        .map(|&(x, y)| at + forward * depth + right * x * half * 1.6 + up * y * half)
        .collect();
    for i in 0..4 {
        pen.line(at, far[i]);
        pen.line(far[i], far[(i + 1) % 4]);
    }
    //a little triangle on top shows which way is up
    let top = at + forward * depth + up * half * 1.25;
    pen.line(far[3] * 0.5 + far[2] * 0.5 - right * half * 0.4 + up * half * 0.05, top);
    pen.line(far[3] * 0.5 + far[2] * 0.5 + right * half * 0.4 + up * half * 0.05, top);
}

#[cfg(test)]
mod tests {
    use super::near;
    use crate::sync::NEAR;

    #[test]
    fn sees_closer_only_beside_something_small() {
        //zoomed in, then flown off
        assert_eq!(near(0.3, 40.0), NEAR);
        assert_eq!(near(0.3, f32::INFINITY), NEAR);
        //right up to a small thing
        assert_eq!(near(0.3, 0.0), 0.02);
        assert!(near(1.0, 0.3) < 0.3);
        //an ordinary view with something beside it
        assert_eq!(near(10.0, 0.0), NEAR);
    }
}
