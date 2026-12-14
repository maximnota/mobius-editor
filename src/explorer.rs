//! The Explorer: everything in the scene as a tree, and putting new things in it.

use std::collections::HashSet;
use std::rc::Rc;

use glam::{Vec2, Vec3};
use mobius_game_engine::{Engine, MouseButton, Rect};

use crate::editor::Editor;
use crate::icons;
use crate::panels::{arrow, panel};
use crate::scene::{CameraComponent, Entity, EntityId, Light, LightKind, Mode, Scene, Shading, Shape};
use crate::scripting::{rbx, Language, Level};
use crate::ui::{id, theme, Ui, ROW};
use crate::viewport::Tool;

const INDENT: f32 = 14.0;

#[derive(Default)]
pub struct Explorer {
    /// The rows shown, and what they were worked out from: a place has thousands of objects, so
    /// that's only done again when the tree, the folding or the search changes.
    rows: Rc<Vec<Row>>,
    made_from: u64,
    /// Objects whose children are hidden.
    folded: HashSet<EntityId>,
    search: String,
    /// What was selected last frame: its row is brought into view when that changes.
    selected: Option<EntityId>,
    /// A row being dragged, where that started, and whether it's gone far enough to count.
    pub drag: Option<(EntityId, Vec2, bool)>,
    /// The row under the mouse, for dropping files on.
    pub hover: Option<EntityId>,
    /// What the Insert Object menu that's open puts things in.
    insert_into: Option<EntityId>,
}

struct Row {
    id: EntityId,
    depth: usize,
    has_children: bool,
}

impl Explorer {
    /// For a scene just opened: everything folded, but for what's in the Workspace.
    pub fn opened(scene: &Scene) -> Self {
        let parents = scene.entities.iter().filter_map(|e| e.parent);
        let folded = parents.filter(|&p| scene.get(p).is_some_and(|e| rbx::class_of(e) != "Workspace")).collect();
        Explorer { folded, ..Default::default() }
    }

    /// Works the rows out again if anything they show has changed.
    fn update(&mut self, scene: &Scene) {
        let mix = |h: u64, v: u64| (h ^ v).wrapping_mul(0x100000001b3).rotate_left(17);
        let mut now = mix(id(&self.search), scene.entities.len() as u64);
        for e in &scene.entities {
            now = mix(now, e.id.wrapping_mul(31) ^ e.parent.map_or(0, |p| p.wrapping_add(1) << 1));
        }
        //the folded set in any order
        now ^= self.folded.iter().fold(0u64, |acc, &c| acc.wrapping_add(mix(0x9e3779b97f4a7c15, c)));
        if now == self.made_from {
            return;
        }
        self.made_from = now;
        //(terrain's tiles aren't things to pick: only the terrain they're in has a row)
        let shown = |id: EntityId| scene.get(id).is_some_and(|e| !crate::terrain::is_terrain(e));
        let mut rows = Vec::new();
        let search = self.search.to_lowercase();
        if !search.is_empty() {
            let found = scene.entities.iter().filter(|e| e.name.to_lowercase().contains(&search) && shown(e.id));
            rows.extend(found.map(|e| Row { id: e.id, depth: 0, has_children: false }));
        } else {
            let parents: HashSet<EntityId> = scene.entities.iter().filter(|e| shown(e.id)).filter_map(|e| e.parent).collect();
            let mut hide_below = usize::MAX;
            for (id, depth) in scene.tree() {
                if depth > hide_below || !shown(id) {
                    continue;
                }
                hide_below = if self.folded.contains(&id) { depth } else { usize::MAX };
                rows.push(Row { id, depth, has_children: parents.contains(&id) });
            }
        }
        self.rows = Rc::new(rows);
    }
}

pub fn draw(ed: &mut Editor, ui: &mut Ui, r: Rect) {
    let body = panel(ui, r, "Explorer", &mut ed.layout.explorer);
    let (bar, body) = body.cut_top(ROW + 8.0);
    let (search, add) = bar.shrink(4.0).cut_left(bar.w - 34.0);
    ui.search_field(id("explorer-search"), search, &mut ed.explorer.search, "Search");
    let add = Rect::new(add.x + 4.0, add.y, add.h, add.h);
    if ui.button(id("explorer-add"), add, "+") {
        open_insert_menu(ed, ui, add, ed.selected);
    }
    ui.tooltip(add, "Insert an object (into what's selected)");

    let reveal = ed.selected.filter(|_| ed.explorer.selected != ed.selected);
    ed.explorer.selected = ed.selected;
    let mut above = reveal.and_then(|id| ed.scene.get(id)?.parent);
    while let Some(id) = above {
        ed.explorer.folded.remove(&id);
        above = ed.scene.get(id).and_then(|e| e.parent);
    }
    ed.explorer.update(&ed.scene);
    let rows = ed.explorer.rows.clone();
    let scroll = id("explorer");
    let mut offset = ui.begin_scroll(scroll, body);
    if let Some(i) = reveal.and_then(|id| rows.iter().position(|row| row.id == id)) {
        let y = i as f32 * ROW;
        if y < offset || y + 2.0 * ROW > offset + body.h {
            offset = (y - body.h / 2.0).max(0.0);
            ui.set_scroll(scroll, offset);
        }
    }
    let at = |i: usize| Rect::new(body.x + 2.0, body.y + 2.0 + i as f32 * ROW - offset, body.w - 4.0, ROW);
    //a Roblox place has a Lighting of its own in the tree; other scenes have it at the top
    let top = !rbx::wanted(&ed.scene) as usize;
    if top == 1 {
        lighting_row(ed, ui, at(0));
    }
    ed.explorer.hover = None;
    let first = (offset / ROW) as usize;
    for (i, row) in rows.iter().enumerate().skip(first.saturating_sub(1)).take((body.h / ROW) as usize + 3) {
        object_row(ed, ui, row, at(i + top));
    }
    let hovered = rows.iter().position(|row| Some(row.id) == ed.explorer.hover).map(|i| at(i + top));
    ui.end_scroll(scroll, body, (rows.len() + top) as f32 * ROW + 6.0);

    menus(ed, ui);
    let dragging_file = matches!(ed.browser.drag, Some((_, _, true)));
    let dragging_row = drag(ed, ui, body);
    if let Some(target) = hovered.filter(|_| dragging_file || dragging_row) {
        ui.round_outline(target, theme::YELLOW);
    }
    //clicking empty space clears the selection
    let below = at(rows.len() + top).y;
    if ui.pressed(body) && ui.mouse.y >= below {
        ed.select(None);
    }
}

/// The row of something with an icon, and whether it was clicked.
fn named_row(ui: &mut Ui, key: u64, r: Rect, class: &str, name: &str, depth: usize, selected: bool) -> bool {
    let clicked = ui.selectable(key, r, "", selected, 0.0);
    let x = r.x + 18.0 + depth as f32 * INDENT;
    let (icon, color) = icons::of_class(class);
    icons::draw(ui, icon, Rect::new(x, r.y + 4.0, 14.0, 14.0), color);
    ui.label(Rect::new(x + 19.0, r.y, r.x + r.w - x - 19.0, r.h), theme::TEXT, name);
    clicked
}

fn lighting_row(ed: &mut Editor, ui: &mut Ui, r: Rect) {
    let selected = ed.lighting_selected && ed.selected.is_none();
    if named_row(ui, id("lighting-row"), r, "Lighting", "Lighting", 0, selected) {
        ed.select(None);
        ed.lighting_selected = true;
    }
    ui.tooltip(r, "The sky, sun, fog and effects");
}

fn object_row(ed: &mut Editor, ui: &mut Ui, row: &Row, r: Rect) {
    let Some(e) = ed.scene.get(row.id) else { return };
    let lighting = rbx::class_of(e) == "Lighting";
    //the fold arrow, for rows with children
    let fold = Rect::new(r.x + row.depth as f32 * INDENT, r.y, 18.0, ROW);
    if row.has_children && ui.pressed(fold) {
        if !ed.explorer.folded.remove(&row.id) {
            ed.explorer.folded.insert(row.id);
        }
        return;
    }
    let clicked = named_row(ui, id(("row", e.id)), r, rbx::class_of(e), &e.name, row.depth, ed.is_selected(e.id));
    if !ed.scene.active_in_hierarchy(e.id) {
        ui.rect(r, theme::PANEL.with_w(0.45));
    }
    if row.has_children {
        let color = if ui.hover(fold) { theme::TEXT } else { theme::TEXT_DIM };
        arrow(ui, fold.center(), ed.explorer.folded.contains(&row.id), color);
    }
    if ui.hover(r) {
        ed.explorer.hover = Some(row.id);
        let add = Rect::new(r.x + r.w - 24.0, r.y + 2.0, 18.0, ROW - 4.0);
        if ui.button(id("row-add"), add, "+") {
            open_insert_menu(ed, ui, add, Some(row.id));
            return;
        }
        if add.contains(ui.mouse) {
            return;
        }
    }
    if clicked {
        //(a Roblox place's Lighting is the scene's: its settings show in Properties)
        ed.click_select((!lighting).then_some(row.id), ui.shift() || ui.modifier());
        ed.lighting_selected = lighting;
        if ui.e.mouse_double_clicked() {
            open_script(ed, row.id);
        }
    }
    if ui.right_clicked(r) {
        //right-clicking something already selected keeps the whole selection for the menu
        if !ed.is_selected(row.id) {
            ed.select(Some(row.id));
        }
        let items = ["Cut", "Copy", "Paste", "Paste Into", "Duplicate", "Delete", "Insert Object...", "Group as Model", "Ungroup", "Move to Top"];
        ui.open_menu(id("row-menu"), Rect::new(ui.mouse.x, ui.mouse.y, 0.0, 0.0), items.map(String::from).to_vec(), 140.0);
    }
    if ui.pressed(r) {
        ed.explorer.drag = Some((row.id, ui.mouse, false));
    }
}

/// Opens an object's script, if it has one.
fn open_script(ed: &mut Editor, id: EntityId) {
    let Some(e) = ed.scene.get(id) else { return };
    let source = e.roblox.as_ref().and_then(|r| r.source.clone());
    if let Some(path) = source.or(e.script.clone()) {
        ed.open_file(&path);
    }
}

fn menus(ed: &mut Editor, ui: &mut Ui) {
    if let Some(i) = ui.menu_result(id("row-menu")) {
        match i {
            0 => ed.copy(ui.e, true),
            1 => ed.copy(ui.e, false),
            2 | 3 => ed.paste_clipboard(ui.e, i == 3),
            4 => ed.duplicate_selected(),
            5 => ed.delete_selected(),
            6 => open_insert_menu(ed, ui, Rect::new(ui.mouse.x, ui.mouse.y, 0.0, 0.0), ed.selected),
            7 => ed.group(),
            8 => ed.ungroup(),
            _ => {
                for id in ed.selection() {
                    ed.scene.set_parent(id, None);
                }
            }
        }
    }
    if let Some(i) = ui.menu_result(id("insert-menu")) {
        let into = ed.explorer.insert_into.filter(|&p| ed.scene.get(p).is_some());
        ed.insert(insertable(rbx::wanted(&ed.scene))[i], into);
    }
}

pub fn open_insert_menu(ed: &mut Editor, ui: &mut Ui, under: Rect, into: Option<EntityId>) {
    ed.explorer.insert_into = into;
    let items = insertable(rbx::wanted(&ed.scene)).iter().map(|s| s.to_string()).collect();
    ui.open_menu(id("insert-menu"), under, items, 190.0);
}

/// Dragging one row onto another puts it in there; onto empty space, at the top. True while one
/// is being dragged.
fn drag(ed: &mut Editor, ui: &mut Ui, body: Rect) -> bool {
    let Some((dragged, start, moving)) = ed.explorer.drag else { return false };
    let moving = moving || ui.mouse.distance(start) > 5.0;
    ed.explorer.drag = Some((dragged, start, moving));
    if moving {
        let name = ed.scene.get(dragged).map_or("", |e| &e.name);
        ui.label(Rect::new(ui.mouse.x + 12.0, ui.mouse.y, 200.0, 18.0), theme::YELLOW, name);
    }
    if !ui.e.mouse_held(MouseButton::Left) {
        ed.explorer.drag = None;
        if moving && ed.explorer.hover != Some(dragged) && body.contains(ui.mouse) {
            ed.scene.set_parent(dragged, ed.explorer.hover);
        }
    }
    moving
}

// ---- putting new things in ----

/// What Insert Object offers: Roblox's classes in a Roblox place, Mobius's own things elsewhere.
pub fn insertable(roblox: bool) -> &'static [&'static str] {
    if roblox {
        &[
            "Part", "Ball", "Cylinder", "WedgePart", "CornerWedgePart", "SpawnLocation", "Model", "Folder",
            "Script (Luau)", "Script (Python)", "Script (Rust)", "LocalScript (Luau)", "LocalScript (Python)", "LocalScript (Rust)", "ModuleScript (Luau)",
            "PointLight", "SpotLight", "ParticleEmitter", "Sound", "RemoteEvent", "RemoteFunction", "ScreenGui", "SurfaceGui", "BillboardGui", "Frame", "TextLabel", "TextButton", "ImageLabel",
        ]
    } else {
        &[
            "Cube", "Sphere", "Cylinder", "Wedge", "Corner wedge", "Plane", "Pyramid", "Quad", "Circle", "Triangle", "Mobius", "Sprite", "Empty",
            "Point light", "Spot light", "Directional light", "Camera", "Terrain", "Script (Luau)", "Script (Python)", "Script (Rust)",
        ]
    }
}

/// A new object of one of Mobius's own kinds.
fn new_object(name: &str, mode: Mode) -> Entity {
    let light = |kind, intensity| Some(Light { kind, intensity, ..Default::default() });
    let mut e = Entity { name: name.into(), ..Default::default() };
    match name {
        "Empty" | "Model" | "Script" => {}
        "Sprite" => {
            e.shape = Shape::Primitive("quad".into());
            e.material.shading = Shading::Unlit;
        }
        "Point light" => e.light = light(LightKind::Point, 1.0),
        "Directional light" => {
            e.light = light(LightKind::Directional, 2.0);
            e.transform.rotation = Vec3::new(-50.0, 30.0, 0.0);
        }
        "Spot light" => {
            e.light = light(LightKind::Spot, 3.0);
            e.transform.rotation.x = -90.0;
            e.transform.position.y = 3.0;
        }
        "Camera" => {
            e.camera = Some(CameraComponent { orthographic: mode == Mode::TwoD, ..Default::default() });
            e.transform.position.z = if mode == Mode::TwoD { 10.0 } else { 5.0 };
        }
        _ => {
            e.shape = Shape::Primitive(name.to_lowercase());
            if mode == Mode::ThreeD && name != "Plane" {
                e.transform.position.y = 0.5;
            }
        }
    }
    e
}

/// A new Roblox object: one of its classes, or a ball or cylinder (which are Parts there).
fn new_instance(name: &str) -> Entity {
    let (class, shape) = match name {
        "Ball" => ("Part", Some(("sphere", Vec3::splat(4.0)))),
        "Cylinder" => ("Part", Some(("cylinder", Vec3::new(4.0, 2.0, 2.0)))),
        _ => (name, None),
    };
    let mut e = rbx::new_instance(class);
    if let (Some((shape, size)), Some(r)) = (shape, &mut e.roblox) {
        e.name = name.into();
        e.shape = Shape::Primitive(shape.into());
        e.transform.scale = size;
        r.size = Some(size);
    }
    if let Some(r) = e.roblox.as_mut().filter(|r| r.size.is_some()) {
        r.anchored = true;
    }
    if let (Some(r), Some((width, height))) = (&mut e.roblox, gui_size(class)) {
        r.props.insert("Size".into(), serde_json::json!({ "t": "UDim2", "v": [0, width, 0, height] }));
        if class.starts_with("Text") {
            r.props.insert("Text".into(), class.into());
        }
    }
    if let "PointLight" | "SpotLight" = class {
        let kind = if class == "SpotLight" { LightKind::Spot } else { LightKind::Point };
        e.light = Some(Light { kind, ..Default::default() });
    }
    e
}

/// How big Roblox Studio makes a new GUI object, in pixels.
fn gui_size(class: &str) -> Option<(u32, u32)> {
    match class {
        "Frame" | "ImageLabel" => Some((100, 100)),
        "TextLabel" | "TextButton" | "BillboardGui" => Some((200, 50)),
        _ => None,
    }
}

/// Where Roblox Studio would put a new object when nothing says: the service for its class.
fn home_of(scene: &Scene, class: &str) -> Option<EntityId> {
    let home = match class {
        "Script" => "ServerScriptService",
        "LocalScript" => "StarterPlayerScripts",
        "ModuleScript" | "RemoteEvent" | "RemoteFunction" => "ReplicatedStorage",
        "ScreenGui" => "StarterGui",
        _ => "Workspace",
    };
    let find = |class: &str| scene.entities.iter().find(|e| rbx::class_of(e) == class).map(|e| e.id);
    find(home).or_else(|| find("Workspace"))
}

impl Editor {
    /// Makes what Insert Object calls `name`, in `into` or where its kind usually goes.
    pub fn insert(&mut self, name: &str, into: Option<EntityId>) {
        if name == "Terrain" {
            return self.add_terrain();
        }
        let (kind, language) = match name.split_once(" (") {
            Some((kind, language)) => (kind, Language::named(language.trim_end_matches(')'))),
            None => (name, None),
        };
        let roblox = rbx::wanted(&self.scene);
        if let (Some(language), false, Some(object)) = (language, roblox, into) {
            //outside Roblox places scripts aren't objects: they're on one
            let name = self.scene.get(object).map(|e| e.name.clone()).unwrap_or_default();
            let script = self.new_script_in(language, &name, "scripts", language.template());
            if let (Some(path), Some(e)) = (&script, self.scene.get_mut(object)) {
                e.script = script.clone();
                self.open_file(path);
            }
            return;
        }
        let mut e = if roblox { new_instance(kind) } else { new_object(kind, self.mode()) };
        if let Some(language) = language {
            let template = if roblox { language.roblox_template() } else { language.template() };
            let script = self.new_script_in(language, kind, "scripts", template);
            match &mut e.roblox {
                Some(r) => r.source = script.clone(),
                None => e.script = script.clone(),
            }
            if let Some(path) = script {
                self.open_file(&path);
            }
        }
        let parent = into.or_else(|| home_of(&self.scene, kind).filter(|_| roblox));
        let id = self.add_entity(e);
        if let Some(parent) = parent {
            self.explorer.folded.remove(&parent);
            self.scene.set_parent(id, Some(parent));
        }
    }

    /// Adds a flat terrain, ready to paint.
    pub fn add_terrain(&mut self) {
        if self.mode() != Mode::ThreeD {
            self.log(Level::Warning, "Terrain is for 3D projects");
            return;
        }
        match crate::terrain_paint::add_flat(&mut self.scene, &self.project, 0.0) {
            Ok(_) => self.tool = Tool::Paint,
            Err(e) => self.log(Level::Error, format!("Couldn't make a terrain: {e}")),
        }
    }

    /// Puts what's selected in a new Model.
    pub fn group(&mut self) {
        let tops = self.selection_tops();
        let Some(&first) = tops.first() else { return };
        let mut model = if rbx::wanted(&self.scene) { new_instance("Model") } else { new_object("Model", self.mode()) };
        model.parent = self.scene.get(first).and_then(|e| e.parent);
        let model = self.scene.add(model);
        for id in tops {
            self.scene.set_parent(id, Some(model));
        }
        self.select(Some(model));
    }

    /// Takes everything out of the selected objects, and removes the ones that were just groups.
    pub fn ungroup(&mut self) {
        let mut out = Vec::new();
        for group in self.selection_tops() {
            let parent = self.scene.get(group).and_then(|e| e.parent);
            let children: Vec<EntityId> = self.scene.children(Some(group)).map(|e| e.id).collect();
            if children.is_empty() {
                continue;
            }
            for &child in &children {
                self.scene.set_parent(child, parent);
            }
            out.extend(children);
            if self.scene.get(group).is_some_and(|e| e.shape == Shape::None && e.light.is_none() && e.camera.is_none()) {
                self.scene.remove(group);
            }
        }
        if !out.is_empty() {
            self.select_many(out, false);
        }
    }

    /// Anchors the selected parts, or frees them when they all are already.
    pub fn toggle_anchored(&mut self) {
        let selection = self.selection();
        let anchored = |scene: &Scene, id| scene.get(id).and_then(|e| e.roblox.as_ref()).is_none_or(|r| r.size.is_none() || r.anchored);
        let all = selection.iter().all(|&id| anchored(&self.scene, id));
        for id in selection {
            if let Some(r) = self.scene.get_mut(id).and_then(|e| e.roblox.as_mut()).filter(|r| r.size.is_some()) {
                r.anchored = !all;
            }
        }
    }

    /// Copies (or cuts) what's selected.
    pub fn copy(&mut self, engine: &Engine, cut: bool) {
        let Some(text) = self.copy_selected() else { return };
        engine.set_clipboard_text(&text);
        if cut {
            self.delete_selected();
        }
    }

    pub fn paste_clipboard(&mut self, engine: &Engine, into: bool) {
        if let Err(e) = self.paste(&engine.clipboard_text(), into) {
            self.log(Level::Warning, e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Everything the menus offer is something that can be made.
    #[test]
    fn everything_offered_can_be_made() {
        for name in insertable(false).iter().filter(|n| !n.contains('(') && **n != "Terrain") {
            let e = new_object(name, Mode::ThreeD);
            if let Shape::Primitive(shape) = &e.shape {
                assert!(crate::shapes::NAMES.contains(&shape.replace(' ', "").as_str()), "{shape}");
            }
            assert!(*name == "Empty" || e.shape != Shape::None || e.light.is_some() || e.camera.is_some(), "{name}");
        }
        for name in insertable(true) {
            let e = new_instance(name.split(" (").next().unwrap());
            assert_eq!(e.shape != Shape::None, e.roblox.unwrap().size.is_some(), "{name}");
        }
    }

    #[test]
    fn rows_follow_folding_and_search() {
        let mut scene = Scene::default();
        let house = scene.add(Entity { name: "House".into(), ..Default::default() });
        let door = scene.add(Entity { name: "Door".into(), parent: Some(house), ..Default::default() });
        let mut explorer = Explorer::default();
        let mut shown = |change: &dyn Fn(&mut Explorer)| {
            change(&mut explorer);
            explorer.update(&scene);
            explorer.rows.iter().map(|r| (r.id, r.depth)).collect::<Vec<_>>()
        };
        assert_eq!(shown(&|_| {}), [(house, 0), (door, 1)]);
        assert_eq!(shown(&|e| _ = e.folded.insert(house)), [(house, 0)]);
        assert_eq!(shown(&|e| e.search = "doo".into()), [(door, 0)]);
    }
}
