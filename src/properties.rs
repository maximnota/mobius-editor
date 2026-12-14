//! The Properties panel: the selected object's fields, or the scene's Lighting; and the Terrain
//! Editor, which is the terrain painter's panel.

use std::path::Path;

use glam::{Vec2, Vec3, Vec4};
use serde_json::{json, Value};
use mobius_game_engine::Rect;

use crate::editor::Editor;
use crate::panels::{panel, Form};
use crate::scene::{capitalise, CameraComponent, Entity, EntityId, Light, LightKind, Mode, Settings, Shading, Shape, ToneMapping};
use crate::scripting::{Language, Level};
use crate::terrain_paint::{MAX_SIZE, MIN_SIZE};
use crate::ui::{id, theme, Ui, ROW};

const PRIMITIVES: [&str; 11] = ["cube", "sphere", "plane", "pyramid", "quad", "circle", "triangle", "mobius", "wedge", "corner wedge", "cylinder"];

/// Roblox's materials.
const MATERIALS: [&str; 30] = [
    "Plastic", "SmoothPlastic", "Neon", "Wood", "WoodPlanks", "Marble", "Slate", "Concrete", "Granite", "Brick", "Pebble", "Cobblestone", "Rock", "Sandstone", "Basalt",
    "CrackedLava", "Limestone", "Pavement", "CorrodedMetal", "DiamondPlate", "Foil", "Metal", "Grass", "LeafyGrass", "Sand", "Fabric", "Snow", "Mud", "Ice", "Glass",
];

/// A part's yes-or-no properties that are kept with the rest of what Mobius has no field for.
const FLAGS: [(&str, bool, &str); 3] = [
    ("CanQuery", true, "Raycasts and spatial queries find it"),
    ("Massless", false, "Adds no weight to what it's welded to"),
    ("Locked", false, "Can't be clicked in the view"),
];

pub fn draw(ed: &mut Editor, ui: &mut Ui, r: Rect) {
    let title = match ed.selected.and_then(|id| ed.scene.get(id)) {
        Some(e) => format!("Properties - {} \"{}\"", crate::scripting::rbx::class_of(e), e.name),
        None if ed.lighting_selected => "Properties - Lighting".into(),
        None => "Properties".into(),
    };
    let body = panel(ui, r, &title, &mut ed.layout.properties);
    let (search, body) = body.cut_top(ROW + 8.0);
    ui.search_field(id("properties-search"), search.shrink(4.0), &mut ed.property_search, "Filter Properties");
    let scroll = id("properties");
    let offset = ui.begin_scroll(scroll, body);
    let mut f = Form::new(ui, body, offset, ed.selected.unwrap_or(0), &ed.property_search);
    match ed.selected {
        Some(selected) => object(ed, &mut f, selected),
        None if ed.lighting_selected => {
            let before = ed.scene.settings.clone();
            lighting(&mut ed.scene.settings, &mut f);
            if ed.scene.settings != before {
                ed.scene.touch();
            }
        }
        None => f.note("Select something to see its properties."),
    }
    let content = f.y + offset - body.y + 10.0;
    ui.end_scroll(scroll, body, content);
}

// ---- one object, or several ----

/// The main selected object's fields. What's changed on it changes on the rest of the selection.
fn object(ed: &mut Editor, f: &mut Form, selected: EntityId) {
    let Some(before) = ed.scene.get(selected).cloned() else { return };
    let mut e = before.clone();
    if !ed.also_selected.is_empty() {
        f.note(&format!("{} selected: a change here changes them all", ed.also_selected.len() + 1));
    }
    f.section("Data");
    f.text("Name", "", &mut e.name);
    f.check("Active", "Inactive objects (and what's in them) are hidden and their scripts don't run", &mut e.active);
    tags(f, &mut e);

    let is_part = e.roblox.as_ref().is_some_and(|r| r.size.is_some());
    let placed = e.roblox.is_none() || is_part || e.shape != Shape::None || e.light.is_some() || e.camera.is_some();
    if placed {
        f.section("Transform");
        f.vec3("Position", "", &mut e.transform.position, 0.02);
        f.vec3("Orientation", "Degrees round X, Y and Z", &mut e.transform.rotation, 0.5);
        if is_part { size(f, &mut e) } else { _ = f.vec3("Scale", "", &mut e.transform.scale, 0.01) }
    }
    if e.roblox.is_none() || e.shape != Shape::None {
        appearance(ed, f, &mut e);
    }
    if is_part {
        part(f, &mut e);
    }
    if let Some(light) = &mut e.light {
        light_fields(f, light);
        if f.button("Remove light") {
            e.light = None;
        }
    }
    if let Some(camera) = &mut e.camera {
        f.section("Camera");
        f.check("Orthographic", "No perspective: what's far looks as big as what's near", &mut camera.orthographic);
        if camera.orthographic {
            f.number("Size", "How much is seen from top to bottom", &mut camera.size, 0.05);
            camera.size = camera.size.max(0.1);
        } else {
            f.slider("FieldOfView", "Degrees, from top to bottom", &mut camera.fov, 10.0, 120.0);
        }
        f.note("The first active camera is the game's.");
        if f.button("Remove camera") {
            e.camera = None;
        }
    }
    let new_script = script(ed, f, &mut e);
    if e.roblox.is_none() {
        f.section("Add");
        if e.light.is_none() && f.button("Light") {
            e.light = Some(Light::default());
        }
        if e.camera.is_none() && f.button("Camera") {
            e.camera = Some(CameraComponent { orthographic: ed.mode() == Mode::TwoD, ..Default::default() });
        }
    }
    if let Some(r) = &mut e.roblox {
        kept(f, "Properties", &mut r.props, &["Reflectance", "CanQuery", "Massless", "Locked"]);
        kept(f, "Attributes", &mut r.attributes, &[]);
    }

    if material_of(&e) != material_of(&before) {
        set_material(&mut e, &ed.project);
    }
    if e != before {
        change_others(ed, &before, &e);
        if let Some(entity) = ed.scene.get_mut(selected) {
            *entity = e;
        }
    }
    if let Some(language) = new_script {
        if let Some(path) = ed.new_script_in(language, &before.name, "scripts", language.template()) {
            if let Some(entity) = ed.scene.get_mut(selected) {
                entity.script = Some(path.clone());
            }
            ed.open_file(&path);
        }
    }
}

fn tags(f: &mut Form, e: &mut Entity) {
    let Some(r) = &mut e.roblox else { return };
    let mut tags = r.tags.join(", ");
    if f.text("Tags", "CollectionService tags, separated by commas", &mut tags) {
        r.tags = tags.split(',').map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
    }
}

/// A part's size in studs; its scale follows, as a ball's or a mesh's can differ from it.
fn size(f: &mut Form, e: &mut Entity) {
    let Some(old) = e.roblox.as_ref().and_then(|r| r.size) else { return };
    let mut size = old;
    if f.vec3("Size", "In studs", &mut size, 0.05) {
        resize(e, size.max(Vec3::splat(0.05)));
    }
}

fn resize(e: &mut Entity, size: Vec3) {
    if let Some(old) = e.roblox.as_mut().and_then(|r| r.size.replace(size)) {
        e.transform.scale *= size / old.max(Vec3::splat(0.001));
    }
}

fn appearance(ed: &Editor, f: &mut Form, e: &mut Entity) {
    f.section("Appearance");
    let models = ed.files_with(&["obj"]);
    let mut meshes = vec!["None".to_string()];
    meshes.extend(PRIMITIVES.iter().map(|p| capitalise(p)));
    meshes.extend(models.iter().cloned());
    if let Some(i) = f.choose("Mesh", "A shape, or a .obj file of the project", &e.shape.label(), &meshes) {
        e.shape = match i {
            0 => Shape::None,
            i if i <= PRIMITIVES.len() => Shape::Primitive(PRIMITIVES[i - 1].into()),
            i => Shape::Model(models[i - 1 - PRIMITIVES.len()].clone()),
        };
    }
    if e.shape == Shape::None {
        return;
    }
    if let Some((r, id)) = f.row("Color", "") {
        f.ui.color(id, r, &mut e.color, true);
    }
    f.file("Texture", "A picture of the project", &mut e.texture, &ed.files_with(&["png"]));
    let material = &mut e.material;
    f.pick("Shading", "PBR is the most real; Unlit ignores light", &mut material.shading, &[(Shading::Lit, "Lit"), (Shading::Pbr, "PBR"), (Shading::Unlit, "Unlit")]);
    match material.shading {
        Shading::Pbr => {
            f.slider("Metallic", "", &mut material.metallic, 0.0, 1.0);
            f.slider("Roughness", "", &mut material.roughness, 0.03, 1.0);
        }
        Shading::Lit => _ = f.slider("Shininess", "", &mut material.shininess, 1.0, 256.0),
        Shading::Unlit => {}
    }
    f.check("Pixel art", "Keep the texture blocky instead of smoothing it", &mut material.pixel_art);
    f.check("CastShadow", "", &mut e.cast_shadows);
}

/// What only Roblox's parts have.
fn part(f: &mut Form, e: &mut Entity) {
    let Some(r) = &mut e.roblox else { return };
    f.section("Part");
    if f.slider("Transparency", "0 is solid, 1 is invisible", &mut r.transparency, 0.0, 1.0) {
        //as at import: see-through parts are blended, nearly invisible ones hidden
        e.color.w = if r.transparency >= 0.95 { 0.0 } else { 1.0 - r.transparency };
    }
    let mut reflectance = r.props.get("Reflectance").and_then(Value::as_f64).unwrap_or(0.0) as f32;
    if f.slider("Reflectance", "", &mut reflectance, 0.0, 1.0) {
        r.props.insert("Reflectance".into(), json!(reflectance));
    }
    let current = if r.material.is_empty() { "Plastic" } else { &r.material };
    if let Some(i) = f.choose("Material", "", current, &MATERIALS.map(String::from)) {
        r.material = MATERIALS[i].into();
    }
    f.check("Anchored", "Stays where it is instead of falling", &mut r.anchored);
    f.check("CanCollide", "Other things bump into it", &mut r.can_collide);
    f.check("CanTouch", "Fires Touched when something touches it", &mut r.can_touch);
    for (name, default, tip) in FLAGS {
        let mut value = r.props.get(name).and_then(Value::as_bool).unwrap_or(default);
        if f.check(name, tip, &mut value) {
            r.props.insert(name.into(), json!(value));
        }
    }
}

fn light_fields(f: &mut Form, light: &mut Light) {
    f.section("Light");
    f.pick("Type", "", &mut light.kind, &[(LightKind::Point, "Point"), (LightKind::Directional, "Directional"), (LightKind::Spot, "Spot")]);
    f.color("Light color", "", &mut light.color);
    f.number("Brightness", "", &mut light.intensity, 0.02);
    light.intensity = light.intensity.max(0.0);
    if light.kind != LightKind::Directional {
        f.number("Range", "How far it reaches", &mut light.range, 0.05);
        light.range = light.range.max(0.0);
    }
    if light.kind == LightKind::Spot {
        f.slider("Inner angle", "", &mut light.inner_angle, 1.0, 89.0);
        f.slider("Outer angle", "", &mut light.outer_angle, 1.0, 89.0);
    }
    f.check("Shadows", "", &mut light.shadows);
}

/// The object's script. Gives back the language of a new one to make for it.
fn script(ed: &mut Editor, f: &mut Form, e: &mut Entity) -> Option<Language> {
    f.section("Script");
    let source = e.roblox.as_ref().and_then(|r| r.source.clone());
    if source.is_none() {
        f.file("File", "A Luau, Python or Rust script of the project", &mut e.script, &ed.files_with(&["luau", "lua", "py", "rs"]));
    }
    if let Some(r) = e.roblox.as_mut().filter(|_| source.is_some()) {
        f.check("Disabled", "Doesn't run when the game starts", &mut r.disabled);
    }
    if let Some(path) = source.or(e.script.clone()) {
        if f.button("Open script") {
            ed.open_file(&path);
        }
        return None;
    }
    let r = f.full(ROW)?;
    let third = (r.w + 4.0) / 3.0;
    let mut made = None;
    for (i, language) in [Language::Luau, Language::Python, Language::Rust].into_iter().enumerate() {
        let button = Rect::new(r.x + i as f32 * third, r.y, third - 4.0, r.h);
        if f.ui.button(id(("new-script", i)), button, &format!("New .{}", language.extension())) {
            made = Some(language);
        }
    }
    made
}

/// Roblox values Mobius has no field for: numbers, true/false and text can be changed.
fn kept(f: &mut Form, title: &str, values: &mut std::collections::BTreeMap<String, Value>, skip: &[&str]) {
    if values.keys().all(|name| skip.contains(&name.as_str())) {
        return;
    }
    f.section(title);
    for (name, value) in values.iter_mut().filter(|(name, _)| !skip.contains(&name.as_str())) {
        match value {
            Value::Bool(on) => _ = f.check(name, name, on),
            Value::String(text) => _ = f.text(name, name, text),
            Value::Number(n) => {
                let mut number = n.as_f64().unwrap_or(0.0) as f32;
                if f.number(name, name, &mut number, 0.05) {
                    *value = json!(number);
                }
            }
            _ => {
                if let Some((r, _)) = f.row(name, name) {
                    let shown = value.get("v").map(Value::to_string).unwrap_or_default();
                    f.ui.label(r, theme::TEXT_DIM, &format!("{} {shown}", value["t"].as_str().unwrap_or("")));
                }
            }
        }
    }
}

fn material_of(e: &Entity) -> Option<&str> {
    e.roblox.as_ref().map(|r| r.material.as_str())
}

/// Makes a part look like its material.
fn set_material(e: &mut Entity, project: &Path) {
    let Some(material) = material_of(e).map(String::from) else { return };
    let _ = crate::roblox_materials::write(project, &material);
    //a mesh's own picture stays: materials only change plain parts' textures
    let own = e.texture.clone().filter(|t| !t.contains("Materials"));
    crate::roblox_materials::apply(e, &material, project);
    if own.is_some() {
        e.texture = own;
    }
}

/// What changed from `before` to `after` changes on the rest of the selection too.
fn change_others(ed: &mut Editor, before: &Entity, after: &Entity) {
    if ed.also_selected.is_empty() {
        return;
    }
    let size = |e: &Entity| e.roblox.as_ref().and_then(|r| r.size);
    let resized = size(before) != size(after);
    if before.transform != after.transform && !resized {
        //(moved, turned or scaled along with it, as by dragging)
        let parent = ed.scene.parent_matrix(before.id);
        ed.move_others(parent * after.transform.matrix() * (parent * before.transform.matrix()).inverse());
    }
    let json = |e: &Entity| serde_json::to_value(Entity { transform: before.transform.clone(), ..e.clone() }).unwrap_or_default();
    let (from, to) = (json(before), json(after));
    for other in ed.also_selected.clone() {
        let Some(old) = ed.scene.get(other) else { continue };
        let mut value = serde_json::to_value(old).unwrap_or_default();
        copy_change(&from, &to, &mut value);
        let Ok(mut new) = serde_json::from_value::<Entity>(value) else { continue };
        if before.color.truncate() == after.color.truncate() {
            //(only how see-through it is)
            new.color = old.color.truncate().extend(new.color.w);
        }
        if let (true, Some(old_size), Some(new_size)) = (resized, size(old), size(&new)) {
            new.roblox.as_mut().unwrap().size = Some(old_size);
            resize(&mut new, new_size);
        }
        if material_of(&new) != material_of(old) {
            new.texture = old.texture.clone();
            set_material(&mut new, &ed.project);
        }
        if let Some(entity) = ed.scene.get_mut(other) {
            *entity = new;
        }
    }
}

/// Changes in `target` what's different between `before` and `after`.
fn copy_change(before: &Value, after: &Value, target: &mut Value) {
    let (Value::Object(b), Value::Object(a), Value::Object(t)) = (before, after, &mut *target) else {
        *target = after.clone();
        return;
    };
    t.retain(|key, _| a.contains_key(key) || !b.contains_key(key));
    for (key, value) in a {
        match (b.get(key), t.get_mut(key)) {
            (Some(was), _) if was == value => {}
            (Some(was), Some(theirs)) => copy_change(was, value, theirs),
            _ => _ = t.insert(key.clone(), value.clone()),
        }
    }
}

// ---- Lighting ----

/// Everything about how the world looks that isn't one object.
fn lighting(s: &mut Settings, f: &mut Form) {
    let three_d = s.mode == Mode::ThreeD;
    f.section("Sky and sun");
    f.color("Background", "Behind everything when there's no sky (and the fog's colour unless it has its own)", &mut s.background);
    f.color("Ambient", "Light that reaches everywhere, even in shadow", &mut s.ambient);
    if three_d {
        f.check("Sky", "A sky that also lights shiny and metal (PBR) materials", &mut s.sky);
        f.slider("Sky light", "How strongly the sky lights PBR materials", &mut s.environment_intensity, 0.0, 3.0);
        f.check("Time of day", "The sun follows ClockTime instead of the sun light's rotation", &mut s.sun_from_time);
        if s.sun_from_time {
            f.slider("ClockTime", "Hours: 6 sunrise, 12 noon, 18 sunset", &mut s.time_of_day, 0.0, 24.0);
            f.slider("Latitude", "Degrees north: how high the sun gets at noon", &mut s.latitude, -90.0, 90.0);
        }
        f.slider("Sun size", "Degrees across of a sun drawn in the sky. 0 = none (the sky made without a picture has its own)", &mut s.sun_disc, 0.0, 30.0);
        f.slider("Clouds", "How much of the sky clouds cover", &mut s.cloud_cover, 0.0, 1.0);
        if s.cloud_cover > 0.0 {
            f.slider("Cloud density", "How solid the clouds are", &mut s.cloud_density, 0.0, 1.0);
            f.color("Cloud colour", "", &mut s.cloud_color);
        }
    }

    f.section("Camera");
    f.check("HDR", "Light can be brighter than white, then is toned down like a camera (needed for bloom and nice sunsets)", &mut s.hdr);
    f.slider("Exposure", "Overall brightness", &mut s.exposure, 0.0, 4.0);
    f.pick("Tone mapping", "How bright light is squeezed into the screen's range", &mut s.tone_mapping, &ToneMapping::ALL.map(|t| (t, t.name())));
    f.check("Antialiasing", "Smooths jagged edges", &mut s.antialiasing);
    if s.antialiasing {
        f.check("Temporal", "Smooths edges over several frames (TAA): smoother than FXAA, and fills a lower Resolution back in to full sharpness. Off: FXAA, one frame at a time", &mut s.temporal_aa);
    }

    if three_d {
        let mut indoors = s.indoor_ambient.is_some();
        if f.check("Dark indoors", "Keeps the sky's light out of buildings: under a roof there's only the light below, lamps, and what comes in at doors and windows", &mut indoors) {
            s.indoor_ambient = indoors.then_some(Vec3::splat(0.08));
        }
        if let Some(light) = &mut s.indoor_ambient {
            f.color("Indoor light", "The light where no sky can be seen", light);
        }

        f.section("Shadows");
        f.check("GlobalShadows", "Lights with Shadows on cast them", &mut s.shadows);
        f.slider("Distance", "How far from the camera the sun's shadows reach", &mut s.shadow_distance, 10.0, 2000.0);
        f.slider("Softness", "Blur of shadow edges, 0 = hard", &mut s.shadow_softness, 0.0, 4.0);
        f.pick("Quality", "Shadow map size: higher is sharper but slower", &mut s.shadow_resolution, &[(1024, "Low (1024)"), (2048, "Medium (2048)"), (4096, "High (4096)")]);
        let mut cascades = s.shadow_cascades as f32;
        f.slider("Cascades", "The sun's shadow is split into this many maps; more keeps nearby shadows sharp over long distances", &mut cascades, 1.0, 4.0);
        s.shadow_cascades = cascades.round() as u32;

        f.section("Terrain");
        f.slider("Grass height", "How tall the blades are on terrain painted with Grass. 0 = none", &mut s.grass, 0.0, 5.0);
        if s.grass > 0.0 {
            f.color("Grass colour", "The blades' colour", &mut s.grass_color);
        }
    }

    f.section("Atmosphere");
    f.slider("Fog density", "0 = no fog", &mut s.fog_density, 0.0, 0.05);
    let mut fog = s.fog_color.unwrap_or(s.background);
    if f.color("Fog colour", "The background's until you change it", &mut fog) {
        s.fog_color = Some(fog);
    }
    f.slider("Fog start", "No fog closer than this", &mut s.fog_start, 0.0, 500.0);
    if three_d {
        f.slider("Height falloff", "0: fog is the same everywhere. More: it thins out going up and pools low down", &mut s.fog_height_falloff, 0.0, 0.5);
        f.slider("Sun glow", "How much the sun lights up the fog looking towards it", &mut s.fog_sun_scatter, 0.0, 2.0);
        f.slider("Haze", "0: fog of one colour. More: haze lit by the sky, that lies along the horizon too and reaches this far up", &mut s.haze, 0.0, 10.0);
        if s.haze > 0.0 {
            f.color("Haze glow", "The haze's colour around the sun (Sun glow says how much)", &mut s.haze_glow);
        }
    }

    f.section("Bloom");
    f.check("Bloom", "Glow around bright things (works best with HDR)", &mut s.bloom);
    if s.bloom {
        f.slider("Intensity", "How strong the glow is", &mut s.bloom_intensity, 0.0, 2.0);
        f.slider("Threshold", "Only things brighter than this glow", &mut s.bloom_threshold, 0.0, 4.0);
        let mut size = s.bloom_size as f32;
        f.slider("Size", "How far the glow spreads", &mut size, 2.0, 16.0);
        s.bloom_size = (size.round() as u32 / 2 * 2).max(2);
    }

    if three_d {
        f.section("Ambient occlusion");
        f.check("SSAO", "Darkens creases and corners where ambient light can't reach", &mut s.ssao);
        if s.ssao {
            f.slider("Radius", "How far around a point to look for things blocking light", &mut s.ssao_radius, 0.05, 3.0);
            f.slider("Intensity", "How dark the corners get", &mut s.ssao_intensity, 0.0, 4.0);
        }

        f.section("Sun rays");
        f.slider("Intensity", "Light streaming from the sun past what's in front of it, 0 = none", &mut s.sun_rays, 0.0, 2.0);
        if s.sun_rays > 0.0 {
            f.slider("Spread", "How far across the screen the rays reach", &mut s.sun_rays_spread, 0.0, 1.0);
        }

        f.section("Depth of field");
        f.check("Enabled", "Blurs what's out of focus, as a camera lens does", &mut s.depth_of_field);
        if s.depth_of_field {
            f.slider("Focus distance", "How far away things are sharpest", &mut s.focus_distance, 0.0, 500.0);
            f.slider("In focus", "How far either side of that stays sharp", &mut s.in_focus_radius, 0.0, 200.0);
            f.slider("Far blur", "How blurred what's further is", &mut s.far_blur, 0.0, 1.0);
            f.slider("Near blur", "How blurred what's nearer is", &mut s.near_blur, 0.0, 1.0);
        }
    }

    f.section("Performance");
    f.slider("Resolution", "How many of the screen's pixels the 3D view is drawn with (1 = all). Lower is faster but softer; on a Retina screen 0.75 looks nearly the same", &mut s.resolution_scale, 0.25, 1.0);
    f.check("Dynamic", "Lowers the resolution a little when frames can't keep up with the screen's refresh rate, and raises it back when they can (needs Temporal antialiasing to stay sharp)", &mut s.dynamic_resolution);

    f.section("Colour correction");
    f.slider("Contrast", "1 = unchanged", &mut s.contrast, 0.0, 2.0);
    f.slider("Saturation", "0 = black and white, 1 = unchanged", &mut s.saturation, 0.0, 2.0);
    f.slider("Brightness", "Added to every colour, 0 = unchanged", &mut s.brightness, -0.5, 0.5);
    f.color("Tint", "Multiplies every colour, white = unchanged", &mut s.tint);
    f.slider("Vignette", "Darkens the corners of the screen", &mut s.vignette, 0.0, 1.0);
    if f.button("Reset effects to defaults") {
        let d = Settings::default();
        (s.contrast, s.saturation, s.brightness, s.tint, s.vignette) = (d.contrast, d.saturation, d.brightness, d.tint, d.vignette);
        (s.exposure, s.tone_mapping) = (d.exposure, d.tone_mapping);
    }
}

// ---- the Terrain Editor ----

pub fn terrain(ed: &mut Editor, ui: &mut Ui, r: Rect) {
    let mut open = true;
    let body = panel(ui, r, "Terrain Editor", &mut open);
    if !open {
        ed.tool = crate::viewport::Tool::Select;
    }
    let scroll = id("terrain-editor");
    let offset = ui.begin_scroll(scroll, body);
    let mut f = Form::new(ui, body, offset, 0, "");
    let grounds = ed.painter.grounds(&ed.scene, &ed.project);
    if grounds.is_empty() {
        f.note("There's no terrain in this scene.");
        if f.button("Add a flat terrain") {
            ed.add_terrain();
        }
    } else {
        brush(ed, &mut f, &grounds);
    }
    let content = f.y + offset - body.y + 10.0;
    ui.end_scroll(scroll, body, content);
}

fn brush(ed: &mut Editor, f: &mut Form, grounds: &[(String, u32, crate::terrain_paint::Kind)]) {
    f.section("Brush Settings");
    f.slider("Brush Size", "How far the brush reaches from its middle, in studs ([ and ] change it)", &mut ed.painter.size, MIN_SIZE, MAX_SIZE);
    f.slider("Strength", "How much of the new ground one stroke puts down", &mut ed.painter.strength, 0.05, 1.0);
    f.slider("Soft edge", "How much of the brush fades out towards its edge", &mut ed.painter.softness, 0.0, 1.0);

    f.section("Material");
    let across = (f.w / 76.0).floor().max(2.0);
    let gap = 6.0;
    let size = (f.w - gap * (across - 1.0)) / across;
    for line in grounds.chunks(across as usize) {
        let Some(r) = f.full(size + 16.0) else { break };
        for (i, (texture, grid, kind)) in line.iter().enumerate() {
            let cell = Rect::new(r.x + i as f32 * (size + gap), r.y, size, size + 16.0);
            let (swatch, name) = cell.cut_top(size);
            if f.ui.pressed(cell) {
                ed.painter.ground = kind.name.clone();
            }
            if let Some(image) = ed.sync.texture(f.ui.e, &ed.project, texture, false) {
                //the middle of its cell of the atlas (cell 0 is at the bottom left)
                let g = (*grid).max(1) as f32;
                let corner = Vec2::new((kind.cell % grid) as f32, g - 1.0 - (kind.cell / grid) as f32);
                f.ui.e.ui_image_part(image, swatch, (corner + 0.1) / g, (corner + 0.6) / g, Vec4::ONE);
            }
            let chosen = ed.painter.ground == kind.name;
            if chosen {
                f.ui.e.ui_rect_outline(swatch, 3.0, theme::ACCENT);
            } else if f.ui.hover(cell) {
                f.ui.outline(swatch, theme::TEXT);
            }
            f.ui.label_centered(name, if chosen { theme::TEXT } else { theme::TEXT_DIM }, &kind.name);
        }
    }
    let have = |name: &str| grounds.iter().any(|(_, _, kind)| kind.name == name);
    let others: Vec<(usize, &str)> = crate::roblox_terrain::MATERIALS.iter().copied().enumerate().skip(2).filter(|(_, m)| !have(m)).collect();
    let names: Vec<String> = others.iter().map(|(_, name)| name.to_string()).collect();
    if let Some(i) = f.choose("Add material", "Another kind of ground for this terrain", "Choose...", &names) {
        if let Err(e) = ed.painter.add_ground(&mut ed.scene, &ed.project, others[i].0 as u8) {
            ed.log(Level::Error, format!("Couldn't add {}: {e}", others[i].1));
        }
        ed.refresh_files();
    }
    f.note("Drag on the ground to paint it.");
    f.note("Shift+click takes the material under the mouse.");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_changed_is_copied() {
        let before = json!({ "name": "a", "shape": { "Primitive": "cube" }, "r": { "anchored": true, "tags": ["x"] } });
        let after = json!({ "name": "a", "shape": { "Model": "m.obj" }, "r": { "tags": ["x"], "size": 2 } });
        let mut other = json!({ "name": "b", "shape": { "Primitive": "ball" }, "r": { "anchored": true, "tags": ["y"], "mine": 1 } });
        copy_change(&before, &after, &mut other);
        assert_eq!(other, json!({ "name": "b", "shape": { "Model": "m.obj" }, "r": { "tags": ["y"], "size": 2, "mine": 1 } }));
    }
}
