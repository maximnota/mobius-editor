//! How Roblox's old-style meshes, decals and mesh pictures look, worked out from their
//! properties: while a place is imported, and again when its scripts make or change one.
use std::path::{Path, PathBuf};

use glam::{Mat4, Vec3, Vec4};

use crate::scene::{Entity, EntityId, MeshLook, RobloxData, Scene, Settings, Shape};

/// An asset's number: "rbxassetid://123", "https://www.roblox.com/asset/?id=123".
pub fn asset_id(content: &str) -> Option<u64> {
    let content = content.trim();
    let rest = match content.strip_prefix("rbxassetid://") {
        Some(rest) => rest,
        None => content.find("id=").map_or(content, |at| &content[at + 3..]),
    };
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// An image's file in the project: "rbxassetid://123" and the like were downloaded at import
/// into Roblox/Assets; "rbxasset://textures/x.png" came from Roblox Studio.
pub fn image_path(project: &Path, content: &str) -> Option<PathBuf> {
    let path = project.join(image_name(content)?);
    path.is_file().then_some(path)
}

/// The picture something shows, as the scene has it: a file in the project, or one scripts drew.
pub(crate) fn shown_image(project: &Path, content: &str) -> Option<String> {
    if content.starts_with(crate::pixels::NAME) {
        return Some(content.to_string());
    }
    crate::person::portrait(content).or_else(|| image_name(content).filter(|p| project.join(p).is_file()))
}

pub(crate) fn image_name(content: &str) -> Option<String> {
    Some(match content.trim().strip_prefix("rbxasset://") {
        Some(builtin) => format!("Roblox/Assets/builtin/{}.png", Path::new(builtin).with_extension("").to_string_lossy().replace(['/', '\\'], "_")),
        None => format!("Roblox/Assets/{}.png", asset_id(content)?),
    })
}

/// The real size a mesh .obj made at import records on its first line.
pub fn obj_size(path: &Path) -> Option<Vec3> {
    use std::io::BufRead;
    let file = std::fs::File::open(path).ok()?;
    let mut line = String::new();
    std::io::BufReader::new(file).read_line(&mut line).ok()?;
    let numbers: Vec<f32> = line.trim().strip_prefix("# from a Roblox mesh, size ")?.split(' ').filter_map(|n| n.parse().ok()).collect();
    (numbers.len() == 3).then(|| Vec3::new(numbers[0], numbers[1], numbers[2]))
}

/// The built-in shape an old-style mesh shows (None: a mesh file's). `kind`: its MeshType.
pub fn mesh_shape(class: &str, kind: &str) -> Option<&'static str> {
    Some(match (class, kind) {
        ("BlockMesh", _) | (_, "Brick") => "cube",
        ("CylinderMesh", _) => "pillar",
        (_, "Head") => "head",
        (_, "Torso") => "roundbox",
        (_, "Wedge") => "wedge",
        (_, "Sphere") => "sphere",
        (_, "Cylinder") => "cylinder",
        _ => return None,
    })
}

/// Lighting's effects.
pub fn is_light(class: &str) -> bool {
    matches!(class, "BloomEffect" | "ColorCorrectionEffect" | "SunRaysEffect" | "DepthOfFieldEffect" | "BlurEffect" | "Atmosphere")
}

/// Sets what one of them does to the picture.
pub fn light(s: &mut Settings, class: &str, number: impl Fn(&str) -> Option<f32>, color: impl Fn(&str) -> Option<Vec3>) {
    let n = |name: &str, default: f32| number(name).unwrap_or(default);
    match class {
        "BloomEffect" => {
            s.bloom = true;
            s.bloom_intensity = (n("Intensity", 1.0) * 0.5).clamp(0.0, 2.0);
            s.bloom_threshold = (n("Threshold", 2.0) * 0.5).clamp(0.2, 4.0);
            s.bloom_size = ((n("Size", 24.0) / 4.0).round() as u32 / 2 * 2).clamp(2, 16);
        }
        "ColorCorrectionEffect" => {
            s.brightness = n("Brightness", 0.0).clamp(-0.5, 0.5);
            s.contrast = (1.0 + n("Contrast", 0.0)).clamp(0.0, 2.0);
            s.saturation = (1.0 + n("Saturation", 0.0)).clamp(0.0, 2.0);
            s.tint = color("TintColor").unwrap_or(Vec3::ONE);
        }
        "Atmosphere" => {
            //Roblox's haze: thicker with Density, coloured, glowing round the sun with Glare
            let haze = n("Haze", 0.0).clamp(0.0, 10.0);
            s.fog_density = s.fog_density.max(n("Density", 0.395).clamp(0.0, 1.0) * (0.0012 + haze * 0.0004));
            s.haze = haze.max(0.2);
            s.haze_glow = color("Decay").unwrap_or(Vec3::new(0.42, 0.44, 0.49));
            s.fog_color = Some(color("Color").unwrap_or(Vec3::new(0.78, 0.67, 0.67)));
            s.fog_start = s.fog_start.min(n("Offset", 0.0).max(0.0) * 100.0);
            s.fog_sun_scatter = (n("Glare", 0.0).clamp(0.0, 10.0) * 0.8).min(1.2);
        }
        "SunRaysEffect" => {
            s.sun_rays = (n("Intensity", 0.25) * 1.5).clamp(0.0, 2.0);
            s.sun_rays_spread = n("Spread", 1.0).clamp(0.0, 1.0);
        }
        "DepthOfFieldEffect" => {
            s.depth_of_field = true;
            s.focus_distance = n("FocusDistance", 0.05).max(0.0);
            s.in_focus_radius = n("InFocusRadius", 10.0).max(0.0);
            s.far_blur = n("FarIntensity", 0.75).clamp(0.0, 1.0);
            s.near_blur = n("NearIntensity", 0.75).clamp(0.0, 1.0);
        }
        //(all of it out of focus: the lens is set to somewhere nothing is)
        "BlurEffect" => {
            s.depth_of_field = true;
            s.focus_distance = 1e7;
            s.in_focus_radius = 1.0;
            s.near_blur = (n("Size", 24.0) / 24.0).clamp(0.0, 1.0);
        }
        _ => {}
    }
}

/// Sets one of Lighting's own properties, as scripts give it: a number, or a colour's three.
pub fn set_lighting(s: &mut Settings, name: &str, value: &[f32]) {
    let n = |i: usize| value.get(i).copied().unwrap_or(0.0);
    match name {
        "ClockTime" => {
            s.time_of_day = n(0).rem_euclid(24.0);
            s.sun_from_time = true;
        }
        "GeographicLatitude" => s.latitude = n(0),
        "FogEnd" => {
            let end = n(0);
            s.fog_density = if end >= 5000.0 { 0.0 } else { 3.0 / (end - s.fog_start).max(1.0) };
        }
        "FogStart" => s.fog_start = n(0).max(0.0),
        "FogColor" => s.fog_color = Some(Vec3::new(n(0), n(1), n(2))),
        "Ambient" | "OutdoorAmbient" => s.ambient = Vec3::new(n(0), n(1), n(2)) * 0.6,
        "GlobalShadows" => s.shadows = n(0) != 0.0,
        "ExposureCompensation" => s.exposure = 2f32.powf(n(0)),
        _ => {}
    }
}

/// Works out the picture's effects again, from the ones there are now.
pub fn relight(scene: &mut Scene) {
    let parents = |e: &Entity| e.parent.and_then(|p| scene.get(p)).is_some_and(|p| matches!(class(p), "Lighting" | "Camera"));
    let mut found: Vec<(String, RobloxData)> = scene.entities.iter()
        .filter(|e| is_light(class(e)) && parents(e))
        .filter_map(|e| e.roblox.clone().filter(|r| !r.disabled && r.props.get("Enabled") != Some(&false.into())))
        .map(|r| (r.class.clone(), r))
        .collect();
    found.sort_by_key(|(class, _)| class == "BlurEffect"); //(over everything else)
    let (old, plain) = (&mut scene.settings, Settings::default());
    old.bloom = false;
    (old.brightness, old.contrast, old.saturation, old.tint) = (plain.brightness, plain.contrast, plain.saturation, plain.tint);
    (old.sun_rays, old.depth_of_field) = (plain.sun_rays, false);
    for (class, r) in found {
        light(old, &class, |name| r.props.get(name)?.as_f64().map(|n| n as f32), |name| vector(&r, name));
    }
}

fn is_mesh(class: &str) -> bool {
    matches!(class, "SpecialMesh" | "BlockMesh" | "CylinderMesh")
}

/// Where a Decal's picture (a unit square) goes on a part of this size, measured from the part's
/// middle. `face`: Enum.NormalId.
pub fn decal_place(size: Vec3, face: &str) -> Mat4 {
    let (normal, up) = match face {
        "Right" => (Vec3::X, Vec3::Y),
        "Top" => (Vec3::Y, Vec3::NEG_Z),
        "Back" => (Vec3::Z, Vec3::Y),
        "Left" => (Vec3::NEG_X, Vec3::Y),
        "Bottom" => (Vec3::NEG_Y, Vec3::Z),
        _ => (Vec3::NEG_Z, Vec3::Y),
    };
    let right = up.cross(normal);
    let along = |axis: Vec3| (axis * size).abs().max_element();
    Mat4::from_cols(
        (right * along(right)).extend(0.0),
        (up * along(up)).extend(0.0),
        normal.extend(0.0),
        (normal * (along(normal) / 2.0 + 0.01)).extend(1.0),
    )
}

fn class(e: &Entity) -> &str {
    e.roblox.as_ref().map_or("", |r| r.class.as_str())
}

fn text<'a>(r: &'a RobloxData, name: &str) -> &'a str {
    r.props.get(name).and_then(|v| v.as_str()).unwrap_or_default()
}

fn item<'a>(r: &'a RobloxData, name: &str) -> &'a str {
    r.props.get(name).and_then(|v| v.get("v")?.as_str()).unwrap_or_default()
}

fn vector(r: &RobloxData, name: &str) -> Option<Vec3> {
    let v = r.props.get(name)?.get("v")?.as_array()?;
    let n = |i: usize| v.get(i).and_then(|n| n.as_f64()).unwrap_or(0.0) as f32;
    Some(Vec3::new(n(0), n(1), n(2)))
}

/// Whether what it looks like goes by its properties here.
pub fn shown_by(class: &str) -> bool {
    is_mesh(class) || is_light(class) || matches!(class, "Decal" | "Texture" | "MeshPart")
}

/// After a script made, changed or moved `id` (one of `shown_by`'s classes): what it looks like.
pub fn refresh(scene: &mut Scene, project: &Path, id: EntityId) {
    let Some(e) = scene.get(id) else { return };
    match class(e) {
        c if is_light(c) => relight(scene),
        "Decal" | "Texture" => paint(scene, project, id),
        "MeshPart" => {
            let picture = e.roblox.as_ref().and_then(|r| shown_image(project, text(r, "TextureID")));
            if let (Some(picture), Some(e)) = (picture, scene.get_mut(id)) {
                e.texture = Some(picture);
                e.color = Vec4::new(1.0, 1.0, 1.0, e.color.w);
            }
        }
        c if is_mesh(c) => {
            if let Some(part) = e.parent {
                wear(scene, project, part);
            }
        }
        _ => {}
    }
}

/// A Decal or Texture on the face of its part, or nothing where there's no part.
fn paint(scene: &mut Scene, project: &Path, id: EntityId) {
    let Some(e) = scene.get(id) else { return };
    let part = e.parent.and_then(|p| scene.get(p)).and_then(|p| p.roblox.as_ref()?.size.map(|size| (p.id, size)));
    let Some((part, size)) = part else {
        if let Some(e) = scene.get_mut(id) {
            e.shape = Shape::None;
        }
        return;
    };
    let (scale, _, _) = scene.world_matrix(part).to_scale_rotation_translation();
    let Some(r) = e.roblox.as_ref() else { return };
    let picture = shown_image(project, text(r, "Texture"));
    let local = Mat4::from_scale(scale).inverse() * decal_place(size, item(r, "Face"));
    let tile = (class(e) == "Texture").then(|| r.props.get("StudsPerTileU").and_then(|v| v.as_f64()).unwrap_or(2.0) as f32);
    let tint = vector(r, "Color3").unwrap_or(Vec3::ONE);
    let alpha = if picture.is_none() || r.transparency >= 0.95 { 0.0 } else { 1.0 - r.transparency };
    let Some(e) = scene.get_mut(id) else { return };
    e.transform.set_from_matrix(local);
    e.shape = Shape::Primitive("quad".into());
    e.cast_shadows = false;
    e.material.shading = crate::scene::Shading::Pbr;
    e.material.roughness = 0.8;
    e.material.tile = tile.map_or(0.0, |t| t.max(0.05));
    e.texture = picture;
    e.color = tint.extend(alpha);
}

/// What a part shows with the old-style mesh that's in it now, or with none.
pub fn wear(scene: &mut Scene, project: &Path, part: EntityId) {
    let mesh = scene.children(Some(part)).find(|e| is_mesh(class(e))).and_then(|e| e.roblox.clone());
    let Some(e) = scene.get(part) else { return };
    let Some(r) = e.roblox.as_ref() else { return };
    let (Some(size), false) = (r.size, matches!(r.class.as_str(), "MeshPart" | "UnionOperation")) else { return };
    let before = r.mesh.clone();
    let own = match (&before, &e.shape) {
        (Some(look), _) => look.solid.clone(),
        (None, Shape::Primitive(name)) => name.clone(),
        _ => return,
    };
    let Some(mesh) = mesh else {
        if before.is_some() {
            set(scene, part, Shape::Primitive(own), None, size);
        }
        return;
    };
    let mut look = MeshLook { solid: own, scale: vector(&mesh, "Scale").unwrap_or(Vec3::ONE), offset: vector(&mesh, "Offset").unwrap_or(Vec3::ZERO), file: None };
    let shape = match mesh_shape(&mesh.class, item(&mesh, "MeshType")) {
        Some(name) => Shape::Primitive(name.into()),
        None => {
            let Some(path) = asset_id(text(&mesh, "MeshId")).map(|id| format!("Roblox/Meshes/{id}.obj")) else { return };
            let known = before.filter(|_| e.shape == Shape::Model(path.clone())).and_then(|l| l.file);
            let Some(file) = known.or_else(|| obj_size(&project.join(&path))) else { return };
            look.file = Some(file);
            Shape::Model(path)
        }
    };
    let drawn = look.drawn_size(size);
    set(scene, part, shape, Some(look), drawn);
    let picture = shown_image(project, text(&mesh, "TextureId"));
    if let (Some(picture), Some(e)) = (picture, scene.get_mut(part)) {
        if e.texture.as_ref() != Some(&picture) {
            e.texture = Some(picture);
            e.material.tile = 0.0;
            e.material.normal_map = None;
            e.color = Vec4::new(1.0, 1.0, 1.0, e.color.w);
        }
    }
}

fn set(scene: &mut Scene, part: EntityId, shape: Shape, look: Option<MeshLook>, size: Vec3) {
    let (_, rotation, position) = scene.world_matrix(part).to_scale_rotation_translation();
    let world = Mat4::from_scale_rotation_translation(size.max(Vec3::splat(0.001)), rotation, position);
    let parent = scene.parent_matrix(part);
    if let Some(e) = scene.get_mut(part) {
        e.shape = shape;
        e.transform.set_from_matrix(parent.inverse() * world);
        if let Some(r) = &mut e.roblox {
            r.mesh = look;
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn asset_ids() {
        assert_eq!(super::asset_id("rbxassetid://123"), Some(123));
        assert_eq!(super::asset_id("http://www.roblox.com/asset/?id=456"), Some(456));
        assert_eq!(super::asset_id("https://www.roblox.com/asset/?id=789&x=1"), Some(789));
        assert_eq!(super::asset_id("rbxasset://textures/a.png"), None);
    }
}
