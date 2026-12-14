//! The Asset Manager: the open folder's files as tiles. Double-click to open, right-click for
//! more, drag files onto objects or the view.

use std::path::Path;

use glam::{Vec2, Vec4};
use mobius_game_engine::{Key, MouseButton, Rect};

use crate::editor::{Editor, Window};
use crate::files::{free_name, numbered};
use crate::icons::{self, Icon};
use crate::panels::{ask, panel};
use crate::scripting::{Language, Level};
use crate::ui::{id, theme, Ui, ROW};

#[derive(Default)]
pub struct Browser {
    /// The open folder, relative to the project ("" for the top).
    pub folder: String,
    pub search: String,
    /// A file being renamed: (its path, the new name being typed).
    renaming: Option<(String, String)>,
    /// A file being dragged: (path, where the drag started, has it moved far enough).
    pub drag: Option<(String, Vec2, bool)>,
    /// What the menu that's open is about: a file, or None for the folder itself.
    menu_target: Option<String>,
    pub selected: Option<String>,
}

pub fn parent(path: &str) -> &str {
    path.rsplit_once('/').map(|(p, _)| p).unwrap_or("")
}

pub fn file_name(path: &str) -> &str {
    path.rsplit_once('/').map(|(_, n)| n).unwrap_or(path)
}

pub fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() { name.to_string() } else { format!("{folder}/{name}") }
}

/// What kind of file: (tag, colour).
pub fn kind(file: &str) -> (&'static str, Vec4) {
    let lower = file.to_lowercase();
    let ext = lower.rsplit('.').next().unwrap_or("");
    match ext {
        "py" => ("PY", Vec4::new(0.35, 0.6, 0.95, 1.0)),
        "luau" | "lua" => ("LUAU", Vec4::new(0.3, 0.75, 0.95, 1.0)),
        "rs" => ("RS", Vec4::new(0.95, 0.5, 0.25, 1.0)),
        "png" => ("PNG", Vec4::new(0.6, 0.85, 0.4, 1.0)),
        "obj" => ("OBJ", Vec4::new(0.85, 0.7, 0.4, 1.0)),
        "wscene" => ("SCENE", Vec4::new(0.85, 0.5, 0.9, 1.0)),
        "wav" | "ogg" | "mp3" => ("AUDIO", Vec4::new(0.95, 0.75, 0.3, 1.0)),
        "json" | "txt" | "md" | "toml" => ("TEXT", theme::TEXT_DIM),
        _ => ("FILE", theme::TEXT_DIM),
    }
}

pub fn draw(ed: &mut Editor, ui: &mut Ui, r: Rect) {
    let body = panel(ui, r, "Asset Manager", &mut ed.layout.assets);
    ed.browser_hovered = r.contains(ui.mouse);
    if !ed.browser.folder.is_empty() && !ed.folders.contains(&ed.browser.folder) {
        ed.browser.folder.clear();
    }
    let (bar, body) = body.cut_top(ROW + 8.0);
    let (search, add) = bar.shrink(4.0).cut_left(bar.w - 34.0);
    ui.search_field(id("browser-search"), search, &mut ed.browser.search, "Search the project's files");
    let add = Rect::new(add.x + 4.0, add.y, add.h, add.h);
    if ui.button(id("browser-add"), add, "+") {
        open_folder_menu(ui, add);
    }
    ui.tooltip(add, "Make a folder, scene or script here");
    file_tiles(ed, ui, body);
    menus(ed, ui);
    drag_ghost(ed, ui);
}

fn folder_icon(ui: &mut Ui, r: Rect) {
    icons::draw(ui, Icon::Folder, r, icons::tint(Icon::Folder));
}

/// Dropping a dragged file on a folder moves it there.
fn drop_target(ed: &mut Editor, ui: &mut Ui, r: Rect, folder: &str) {
    let Some((dragged, _, true)) = ed.browser.drag.clone() else { return };
    if !r.contains(ui.mouse) || parent(&dragged) == folder || dragged == folder || folder.starts_with(&format!("{dragged}/")) {
        return;
    }
    ui.round_outline(r, theme::YELLOW);
    if ui.e.mouse_released(MouseButton::Left) {
        let to = join(folder, file_name(&dragged));
        ed.rename_path(&dragged, &to);
        ed.browser.drag = None;
    }
}

fn file_tiles(ed: &mut Editor, ui: &mut Ui, r: Rect) {
    // where we are
    let (crumbs, area) = r.cut_top(ROW + 4.0);
    let mut x = crumbs.x + 8.0;
    let mut path = String::new();
    let mut parts: Vec<(String, String)> = vec![(String::new(), ed.settings.name.clone())];
    for part in ed.browser.folder.split('/').filter(|p| !p.is_empty()) {
        path = join(&path, part);
        parts.push((path.clone(), part.to_string()));
    }
    for (i, (folder, name)) in parts.iter().enumerate() {
        if i > 0 {
            x += ui.text(Vec2::new(x, crumbs.y + 5.0), theme::TEXT_DIM, ">") + 6.0;
        }
        let w = ui.text_width(name) + 10.0;
        let b = Rect::new(x - 5.0, crumbs.y + 2.0, w, ROW - 2.0);
        if ui.hover(b) {
            ui.round(b, theme::HEADER);
        }
        if ui.pressed(b) {
            ed.browser.folder = folder.clone();
        }
        ui.text(Vec2::new(x, crumbs.y + 5.0), if i + 1 == parts.len() { theme::TEXT } else { theme::TEXT_DIM }, name);
        drop_target(ed, ui, b, folder);
        x += w + 4.0;
    }

    // what's in it: folders first, then files; a search looks everywhere
    let search = ed.browser.search.to_lowercase();
    let mut items: Vec<(String, bool)> = Vec::new();
    if search.is_empty() {
        let here = ed.browser.folder.clone();
        items.extend(ed.folders.iter().filter(|f| parent(f) == here).map(|f| (f.clone(), true)));
        items.extend(ed.files.iter().filter(|f| parent(f) == here).map(|f| (f.clone(), false)));
    } else {
        items.extend(ed.files.iter().filter(|f| file_name(f).to_lowercase().contains(&search)).map(|f| (f.clone(), false)));
    }

    let tile = 72.0;
    let cell = Vec2::new(tile + 12.0, tile + 22.0);
    let columns = ((area.w - 12.0) / cell.x).floor().max(1.0) as usize;
    let scroll = id("browser-files");
    let offset = ui.begin_scroll(scroll, area);
    let mut hovered_any = false;
    for (i, (path, is_folder)) in items.iter().enumerate() {
        let (col, row) = (i % columns, i / columns);
        let t = Rect::new(area.x + 8.0 + col as f32 * cell.x, area.y + 6.0 + row as f32 * cell.y - offset, cell.x - 4.0, cell.y - 4.0);
        if t.y + t.h < area.y || t.y > area.y + area.h {
            continue;
        }
        let hovered = ui.hover(t) && area.contains(ui.mouse);
        hovered_any |= hovered;
        let selected = ed.browser.selected.as_deref() == Some(path.as_str());
        if selected {
            ui.round(t, theme::ACCENT_DIM);
        } else if hovered {
            ui.round(t, theme::HEADER);
        }
        let icon = Rect::new(t.x + (t.w - tile) / 2.0 + 8.0, t.y + 6.0, tile - 16.0, tile - 16.0);
        if *is_folder {
            folder_icon(ui, icon.shrink(4.0));
        } else if path.to_lowercase().ends_with(".png") {
            match ed.sync.texture(ui.e, &ed.project, path, false) {
                Some(texture) => ui.e.ui_image(texture, icon, Vec4::ONE),
                None => file_icon(ui, icon, path),
            }
        } else {
            file_icon(ui, icon, path);
        }
        // the name, or the box to rename it
        let name_r = Rect::new(t.x + 2.0, icon.y + icon.h + 4.0, t.w - 4.0, ROW);
        let renaming = ed.browser.renaming.as_ref().is_some_and(|(p, _)| p == path);
        if renaming {
            let (_, mut name) = ed.browser.renaming.take().unwrap();
            ui.text_field(id(("rename", path)), name_r, &mut name);
            // Return or a click away ends it, and so does Escape, which gives back the old name
            let to = join(parent(path), name.trim());
            if ui.s.typing() {
                ed.browser.renaming = Some((path.clone(), name));
            } else if !name.trim().is_empty() && to != *path {
                ed.rename_path(path, &to);
            }
        } else {
            ui.label_centered(name_r, theme::TEXT, file_name(path));
        }
        ui.tooltip(t, path);

        if ui.pressed(t) && area.contains(ui.mouse) {
            ed.browser.selected = Some(path.clone());
            ed.browser.drag = Some((path.clone(), ui.mouse, false));
            if ui.e.mouse_double_clicked() {
                ed.browser.drag = None;
                if *is_folder {
                    ed.browser.folder = path.clone();
                    ed.browser.search.clear();
                } else {
                    open_or_assign(ed, path);
                }
            }
        }
        if ui.right_clicked(t) {
            ed.browser.selected = Some(path.clone());
            ed.browser.menu_target = Some(path.clone());
            let items = ["Open", "Rename", "Duplicate", "Move to Trash", "Show in Finder"];
            ui.open_menu(id("file-menu-item"), Rect::new(ui.mouse.x, ui.mouse.y, 0.0, 0.0), items.map(String::from).to_vec(), 150.0);
        }
        if *is_folder {
            drop_target(ed, ui, t, path);
        }
    }
    let rows = items.len().div_ceil(columns);
    ui.end_scroll(scroll, area, rows as f32 * cell.y + 12.0);
    if items.is_empty() {
        let msg = if search.is_empty() { "This folder is empty. Right-click to make something." } else { "Nothing matches." };
        ui.label_centered(Rect::new(area.x, area.y + 20.0, area.w, ROW), theme::TEXT_DIM, msg);
    }

    // the empty space: right-click to make things, click to deselect
    if ui.right_clicked(area) && !hovered_any {
        ed.browser.menu_target = None;
        open_folder_menu(ui, Rect::new(ui.mouse.x, ui.mouse.y, 0.0, 0.0));
    }
    if ui.pressed(area) && !hovered_any {
        ed.browser.selected = None;
    }
    if !ui.s.typing() && area.contains(ui.mouse) && ui.e.key_pressed(Key::F2) {
        if let Some(selected) = ed.browser.selected.clone() {
            start_rename(ed, ui, &selected);
        }
    }
}

fn file_icon(ui: &mut Ui, r: Rect, path: &str) {
    let (tag, color) = kind(path);
    let page = Rect::new(r.x + r.w * 0.12, r.y, r.w * 0.76, r.h);
    ui.e.ui_rounded_rect(page, 6.0, color.with_w(0.18));
    ui.e.ui_rounded_rect_outline(page, 6.0, 1.5, color.with_w(0.7));
    ui.label_centered(page, color, tag);
}

fn open_folder_menu(ui: &mut Ui, under: Rect) {
    let items = ["New Folder", "New Scene", "New Luau Script", "New Python Script", "New Rust Script", "Show in Finder", "Refresh"];
    ui.open_menu(id("folder-menu"), under, items.map(String::from).to_vec(), 170.0);
}

fn start_rename(ed: &mut Editor, ui: &mut Ui, path: &str) {
    ed.browser.renaming = Some((path.to_string(), file_name(path).to_string()));
    // start typing straight away, with the name selected
    ui.begin_typing(id(("rename", path)), file_name(path));
}

fn menus(ed: &mut Editor, ui: &mut Ui) {
    if let Some(i) = ui.menu_result(id("folder-menu")) {
        let folder = ed.browser.folder.clone();
        match i {
            0 => {
                let name = free_name(&ed.project.join(&folder), numbered("New Folder", ""));
                let rel = join(&folder, &name);
                match std::fs::create_dir_all(ed.project.join(&rel)) {
                    Ok(()) => {
                        ed.refresh_files();
                        ed.browser.selected = Some(rel.clone());
                        start_rename(ed, ui, &rel);
                    }
                    Err(e) => ed.log(Level::Error, format!("Couldn't make the folder: {e}")),
                }
            }
            1 => {
                if let Some(rel) = ed.new_scene_in(&folder) {
                    ed.browser.selected = Some(rel.clone());
                    start_rename(ed, ui, &rel);
                }
            }
            2..=4 => {
                let language = [Language::Luau, Language::Python, Language::Rust][i - 2];
                if let Some(rel) = ed.new_script_in(language, "script", &folder, language.template()) {
                    ed.browser.selected = Some(rel.clone());
                    start_rename(ed, ui, &rel);
                }
            }
            5 => {
                if let Err(e) = crate::files::open_with_system(&ed.project.join(&folder)) {
                    ed.log(Level::Error, e);
                }
            }
            _ => ed.refresh_files(),
        }
    }
    if let Some(i) = ui.menu_result(id("file-menu-item")) {
        let Some(path) = ed.browser.menu_target.clone() else { return };
        match i {
            0 => {
                if ed.folders.contains(&path) {
                    ed.browser.folder = path;
                } else {
                    open_or_assign(ed, &path);
                }
            }
            1 => start_rename(ed, ui, &path),
            2 => ed.duplicate_path(&path),
            3 => ed.window = Some(Window::Trash(path)),
            _ => reveal(&ed.project.join(&path)),
        }
    }
    if ed.browser.renaming.as_ref().is_some_and(|(p, _)| !ui.s.typing() && !ed.files.contains(p) && !ed.folders.contains(p)) {
        ed.browser.renaming = None;
    }
}

/// Shows a file in Finder / Explorer.
pub fn reveal(path: &Path) {
    let _ = if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg("-R").arg(path).spawn()
    } else if cfg!(windows) {
        std::process::Command::new("explorer").arg(format!("/select,{}", path.display())).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(path.parent().unwrap_or(path)).spawn()
    };
}

/// Double-click: a scene opens, a script opens in VS Code, a texture or model goes on the
/// selected object.
pub fn open_or_assign(ed: &mut Editor, file: &str) {
    let lower = file.to_lowercase();
    if lower.ends_with(".png") || lower.ends_with(".obj") {
        let Some(e) = ed.selected.and_then(|s| ed.scene.get_mut(s)) else {
            ed.log(Level::Warning, format!("Select an object first to give it {file}, or drag it into the view"));
            return;
        };
        if lower.ends_with(".png") {
            e.texture = Some(file.to_string());
        } else {
            e.shape = crate::scene::Shape::Model(file.to_string());
        }
        return;
    }
    ed.open_file(file);
}

fn drag_ghost(ed: &mut Editor, ui: &mut Ui) {
    let Some((path, start, moving)) = ed.browser.drag.clone() else { return };
    let moving = moving || (ui.mouse - start).length() > 6.0;
    ed.browser.drag = Some((path.clone(), start, moving));
    if moving {
        let name = file_name(&path);
        let w = ui.text_width(name) + 16.0;
        let r = Rect::new(ui.mouse.x + 12.0, ui.mouse.y + 6.0, w, ROW);
        ui.round(r, theme::ACCENT);
        ui.label_centered(r, theme::TEXT, name);
    }
}

/// "Move to Trash?", for a file or folder.
pub fn confirm_delete(ed: &mut Editor, ui: &mut Ui, path: String) {
    let question = format!("Move {} to the Trash?", file_name(&path));
    let answer = ask(ui, "Delete", [&question, "You can get it back from the Trash."], &["Move to Trash", "Cancel"], theme::RED * 0.8);
    if let Some(answer) = answer {
        ed.window = None;
        if answer == 0 {
            ed.trash_path(&path);
        }
    }
}
