//! Textures for Roblox's part materials (Wood, Brick, Grass...): photos, and a few made here from
//! noise, never copied from Roblox. Each is a tileable grey detail texture that the part's own
//! colour tints (as in Roblox), and a normal map for its bumps. They're written into the project
//! once, at import.
use std::path::Path;

use crate::scene::{Entity, Material, Shading};

/// Pixels on a side.
const SIZE: usize = 256;

/// How many studs a material's texture covers before it repeats, for the materials that get one
/// (plain ones like SmoothPlastic, Neon and Glass don't).
pub fn tile(material: &str) -> Option<f32> {
    Some(match material {
        "Fabric" => 2.0,
        "Brick" | "Pebble" | "Metal" | "DiamondPlate" | "Foil" => 4.0,
        "Wood" | "Granite" | "Grass" | "LeafyGrass" => 6.0,
        "WoodPlanks" | "Cobblestone" | "Concrete" | "Slate" | "Marble" | "Sand" | "CorrodedMetal" | "Ice" | "Rock" | "Pavement"
        | "CrackedLava" | "Snow" | "Asphalt" | "Salt" | "Ground" | "Mud" | "Sandstone" | "Basalt" | "Limestone" | "Glacier" => 8.0,
        _ => return None,
    })
}

/// How shiny or metal each material is.
fn surface(material: &str) -> Material {
    let pbr = |metallic: f32, roughness: f32| Material { shading: Shading::Pbr, metallic, roughness, ..Default::default() };
    match material {
        "Neon" => Material { shading: Shading::Unlit, ..Default::default() },
        "Metal" | "DiamondPlate" => pbr(1.0, 0.35),
        "Foil" => pbr(1.0, 0.2),
        "CorrodedMetal" => pbr(0.8, 0.7),
        "Glass" => pbr(0.0, 0.05),
        "Ice" => pbr(0.0, 0.15),
        "SmoothPlastic" | "Marble" => pbr(0.0, 0.3),
        "Plastic" => pbr(0.0, 0.55),
        _ => pbr(0.0, 0.85),
    }
}

/// Gives a part a material's look, with its textures when the project has them.
pub fn apply(e: &mut Entity, material: &str, project: &Path) {
    e.material = surface(material);
    e.texture = None;
    if let Some(tile) = tile(material) {
        let (texture, normal) = paths(material);
        if project.join(&texture).exists() {
            e.texture = Some(texture);
            e.material.normal_map = Some(normal);
            e.material.tile = tile;
        }
    }
}

/// Where a material's textures go in the project, relative to it.
pub fn paths(material: &str) -> (String, String) {
    (format!("Roblox/Materials/{material}.png"), format!("Roblox/Materials/{material}_normal.png"))
}

/// A picture's average colour (0..1).
pub fn average_color(path: &Path) -> Option<glam::Vec3> {
    let (_, _, pixels) = decode_rgba(&std::fs::read(path).ok()?).ok()?;
    let sum = pixels.chunks_exact(4).fold(glam::Vec3::ZERO, |sum, p| sum + glam::Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32) / 255.0);
    Some(sum / (pixels.len() / 4).max(1) as f32)
}

/// Writes the material's two textures into the project, if they aren't there already.
pub fn write(project: &Path, material: &str) -> Result<(), String> {
    if tile(material).is_none() {
        return Ok(());
    }
    let (color_path, normal_path) = paths(material);
    let (color_path, normal_path) = (project.join(color_path), project.join(normal_path));
    if color_path.exists() && normal_path.exists() {
        return Ok(());
    }
    if let Some((color, normal)) = photo(material) {
        let (w, h, grey) = grey_detail(color)?;
        save_png(&color_path, &grey, w, h)?;
        let (w, h, normal) = decode_rgba(normal)?;
        return save_png(&normal_path, &normal, w, h);
    }
    let Some((shade, height, bump)) = generate(material) else { return Ok(()) };
    let grey: Vec<u8> = shade.iter().flat_map(|&v| {
        let v = (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        [v, v, v, 255]
    }).collect();
    save_png(&color_path, &grey, SIZE as u32, SIZE as u32)?;
    save_png(&normal_path, &normal_map(&height, bump), SIZE as u32, SIZE as u32)
}

/// Real photo textures (CC0, from ambientCG; see assets/materials/LICENSE.txt) for the materials
/// that have one: the colour picture and its normal map, as PNG bytes.
#[cfg(feature = "editor")]
pub(crate) fn photo(material: &str) -> Option<(&'static [u8], &'static [u8])> {
    macro_rules! pair {
        ($name:literal) => {
            (
                include_bytes!(concat!("../assets/materials/", $name, "_color.png")).as_slice(),
                include_bytes!(concat!("../assets/materials/", $name, "_normal.png")).as_slice(),
            )
        };
    }
    Some(match material {
        "Wood" => pair!("WoodFloor064"),
        "WoodPlanks" => pair!("Planks040"),
        "Brick" => pair!("Bricks105"),
        "Concrete" => pair!("Concrete034"),
        "Grass" | "LeafyGrass" => pair!("Grass004"),
        "Sand" | "Ground" | "Mud" => pair!("Ground054"),
        "Snow" | "Salt" | "Glacier" => pair!("Snow014"),
        "Marble" => pair!("Marble012"),
        "Slate" | "Rock" | "Sandstone" | "Basalt" | "Limestone" => pair!("Rock063"),
        "Asphalt" | "Pavement" => pair!("Asphalt033"),
        "Metal" => pair!("Metal063"),
        "Fabric" => pair!("Fabric086"),
        "CrackedLava" => pair!("Lava004"),
        "Foil" => pair!("Foil002"),
        _ => return None,
    })
}

#[cfg(not(feature = "editor"))]
pub(crate) fn photo(_material: &str) -> Option<(&'static [u8], &'static [u8])> {
    None
}

/// A PNG as RGBA bytes: (width, height, pixels).
pub(crate) fn decode_rgba(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let mut buffer = vec![0; reader.output_buffer_size().ok_or("image too big")?];
    let info = reader.next_frame(&mut buffer).map_err(|e| e.to_string())?;
    let pixels = &buffer[..info.buffer_size()];
    let channels = info.color_type.samples();
    let rgba = pixels.chunks_exact(channels).flat_map(|p| match channels {
        1 => [p[0], p[0], p[0], 255],
        2 => [p[0], p[0], p[0], p[1]],
        3 => [p[0], p[1], p[2], 255],
        _ => [p[0], p[1], p[2], p[3]],
    }).collect();
    Ok((info.width, info.height, rgba))
}

/// A photo turned into a grey detail texture for the part's colour to tint, as Roblox does:
/// bright on average, with its light and dark kept but evened out a little.
fn grey_detail(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let (w, h, rgba) = decode_rgba(bytes)?;
    let light: Vec<f32> = rgba.chunks_exact(4).map(|p| (0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32) / 255.0).collect();
    let n = light.len().max(1) as f32;
    let mean = light.iter().sum::<f32>() / n;
    let spread = (light.iter().map(|l| (l - mean) * (l - mean)).sum::<f32>() / n).sqrt().max(1e-3);
    let gain = (0.14 / spread).min(1.5);
    let grey = light.iter().flat_map(|l| {
        let v = ((0.8 + (l - mean) * gain).clamp(0.0, 1.0) * 255.0).round() as u8;
        [v, v, v, 255]
    }).collect();
    Ok((w, h, grey))
}

pub fn save_png(path: &Path, rgba: &[u8], width: u32, height: u32) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let file = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(rgba).map_err(|e| e.to_string())
}

/// Tangent-space normals from a height map (both wrap around at the edges).
fn normal_map(height: &[f32], bump: f32) -> Vec<u8> {
    let at = |x: isize, y: isize| height[(y.rem_euclid(SIZE as isize) as usize) * SIZE + x.rem_euclid(SIZE as isize) as usize];
    let strength = bump * SIZE as f32 / 64.0;
    let mut out = Vec::with_capacity(SIZE * SIZE * 4);
    for y in 0..SIZE as isize {
        for x in 0..SIZE as isize {
            let du = (at(x + 1, y) - at(x - 1, y)) * 0.5 * strength;
            //image rows go down, the texture's v goes up
            let dv = -(at(x, y + 1) - at(x, y - 1)) * 0.5 * strength;
            let n = glam::Vec3::new(-du, -dv, 1.0).normalize();
            out.extend([(n.x * 0.5 + 0.5) * 255.0, (n.y * 0.5 + 0.5) * 255.0, (n.z * 0.5 + 0.5) * 255.0, 255.0].map(|v| v.round() as u8));
        }
    }
    out
}

// ---------- tileable noise ----------

fn hash(x: i32, y: i32, seed: u32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x8da6b343) ^ (y as u32).wrapping_mul(0xd8163841) ^ seed.wrapping_mul(0xcb1ab31f);
    h ^= h >> 13;
    h = h.wrapping_mul(0x5bd1e995);
    h ^= h >> 15;
    (h & 0xffffff) as f32 / 0xffffff as f32
}

/// Smooth value noise on a `period`-cell grid that repeats across the texture. u, v in 0..1.
fn value(u: f32, v: f32, period: i32, seed: u32) -> f32 {
    let (x, y) = (u * period as f32, v * period as f32);
    let (x0, y0) = (x.floor() as i32, y.floor() as i32);
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let s = |t: f32| t * t * (3.0 - 2.0 * t);
    let corner = |dx: i32, dy: i32| hash((x0 + dx).rem_euclid(period), (y0 + dy).rem_euclid(period), seed);
    let top = corner(0, 0) + (corner(1, 0) - corner(0, 0)) * s(fx);
    let bottom = corner(0, 1) + (corner(1, 1) - corner(0, 1)) * s(fx);
    top + (bottom - top) * s(fy)
}

/// Layers of value noise, each twice as fine: 0..1.
fn fbm(u: f32, v: f32, period: i32, octaves: u32, seed: u32) -> f32 {
    let (mut sum, mut amp, mut total, mut p) = (0.0, 0.5, 0.0, period);
    for o in 0..octaves {
        sum += value(u, v, p, seed + o * 17) * amp;
        total += amp;
        amp *= 0.5;
        p *= 2;
    }
    sum / total
}

/// Cells around scattered points (Worley noise), repeating across the texture: the distance to
/// the nearest point, to the second nearest, and the nearest one's random id.
fn cells(u: f32, v: f32, period: i32, seed: u32) -> (f32, f32, f32) {
    let (x, y) = (u * period as f32, v * period as f32);
    let (cx, cy) = (x.floor() as i32, y.floor() as i32);
    let (mut d1, mut d2, mut id) = (f32::MAX, f32::MAX, 0.0);
    for dy in -1..=1 {
        for dx in -1..=1 {
            let (gx, gy) = (cx + dx, cy + dy);
            let (wx, wy) = (gx.rem_euclid(period), gy.rem_euclid(period));
            let px = gx as f32 + 0.15 + hash(wx, wy, seed) * 0.7;
            let py = gy as f32 + 0.15 + hash(wx, wy, seed + 1) * 0.7;
            let d = ((px - x).powi(2) + (py - y).powi(2)).sqrt();
            if d < d1 {
                d2 = d1;
                d1 = d;
                id = hash(wx, wy, seed + 2);
            } else if d < d2 {
                d2 = d;
            }
        }
    }
    (d1, d2, id)
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// For a material with no photo: how light each texel is (around 0.85), how high (0..1), and how
/// bumpy that makes its normal map.
fn generate(material: &str) -> Option<(Vec<f32>, Vec<f32>, f32)> {
    let bump = match material {
        "Cobblestone" => 5.0,
        "Pebble" | "DiamondPlate" => 4.0,
        "CorrodedMetal" => 2.5,
        "Granite" => 1.5,
        "Ice" => 1.0,
        _ => return None,
    };
    let at = |i: usize| ((i % SIZE) as f32 / SIZE as f32, (i / SIZE) as f32 / SIZE as f32);
    let (shade, height) = (0..SIZE * SIZE).map(at).map(|(u, v)| texel(material, u, v)).unzip();
    Some((shade, height, bump))
}

fn texel(material: &str, u: f32, v: f32) -> (f32, f32) {
    match material {
        "Cobblestone" | "Pebble" => {
            let (period, seed) = if material == "Pebble" { (6, 7) } else { (4, 8) };
            let (d1, d2, id) = cells(u, v, period, seed);
            let edge = smoothstep(0.0, 0.18, d2 - d1);
            let dome = (1.0 - d1 * 1.2).max(0.0).sqrt();
            let rough = fbm(u, v, 32, 2, seed + 3);
            let s = (0.66 + id * 0.24 + rough * 0.08) * (0.55 + 0.45 * edge);
            (s, edge * (0.6 * dome + 0.4) + rough * 0.05)
        }
        "Granite" => {
            let n = fbm(u, v, 32, 3, 13);
            let flecks = smoothstep(0.62, 0.7, value(u, v, 96, 14));
            let light = smoothstep(0.7, 0.75, value(u, v, 80, 15));
            (0.78 + n * 0.12 - flecks * 0.25 + light * 0.12, n)
        }
        "DiamondPlate" => {
            //raised diamonds in a grid, alternating direction like tread plate
            let n = 8.0;
            let (cx, cy) = ((u * n).floor() as i32, (v * n).floor() as i32);
            let (fx, fy) = ((u * n).fract() - 0.5, (v * n).fract() - 0.5);
            let (a, b) = if (cx + cy) % 2 == 0 { (fx + fy, fx - fy) } else { (fx - fy, fx + fy) };
            let ridge = smoothstep(0.42, 0.3, a.abs()) * smoothstep(0.1, 0.04, b.abs());
            (0.84 + ridge * 0.1, ridge)
        }
        "CorrodedMetal" => {
            let rust = smoothstep(0.45, 0.65, fbm(u, v, 4, 5, 24));
            let pits = fbm(u, v, 32, 3, 25);
            (0.86 - rust * 0.28 + pits * 0.06, rust * 0.5 + pits * 0.5)
        }
        "Ice" => {
            let (d1, d2, _) = cells(u, v, 3, 27);
            let crack = 1.0 - smoothstep(0.0, 0.03, d2 - d1);
            let frost = fbm(u, v, 16, 3, 28);
            (0.94 + frost * 0.05 - crack * 0.06, 0.5 - crack * 0.3 + frost * 0.1)
        }
        _ => (1.0, 0.5),
    }
}
