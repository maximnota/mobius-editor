//! What a Roblox place's GUI scripts lay out each frame (see `gui`, which draws it): plain data,
//! so a server can share the scripts runtime without the engine.
use glam::{Vec2, Vec3, Vec4};

use crate::scene::EntityId;

#[cfg(not(mobius_server))]
pub use mobius_game_engine::Rect;

/// A rectangle in pixels (the engine's, where there is one).
#[cfg(mobius_server)]
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[cfg(mobius_server)]
impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Rect { x, y, w, h }
    }
}

/// How wide each font's letters are (the first few hundred), for text a pixel tall: filled in as
/// `gui` loads fonts, so scripts can measure text.
pub static LETTERS: std::sync::Mutex<Option<std::collections::HashMap<(String, u16), Vec<f32>>>> = std::sync::Mutex::new(None);
pub const MEASURED: u32 = 0x250;

/// How big a text is drawn, in lines no wider than `wrap`.
pub fn measure(text: &str, font: (&str, u16), size: f32, wrap: Option<f32>) -> Vec2 {
    let letters = LETTERS.lock().unwrap();
    let known = letters.as_ref().and_then(|l| l.get(&(font.0.to_string(), font.1)));
    //(a guess, for a font that hasn't been drawn yet: about half as wide as it's tall)
    let width = |text: &str| text.chars().map(|c| known.and_then(|k| k.get(c as usize)).copied().unwrap_or(if (c as u32) < MEASURED { 0.5 } else { 1.0 })).sum::<f32>() * size;
    let (mut widest, mut lines) = (0.0f32, 0);
    for line in text.split('\n') {
        lines += 1;
        let mut at = 0.0;
        for (i, word) in line.split(' ').enumerate() {
            let (gap, w) = (if i > 0 { width(" ") } else { 0.0 }, width(word));
            if wrap.is_some_and(|most| at > 0.0 && at + gap + w > most + 0.5) {
                widest = widest.max(at);
                lines += 1;
                at = w;
            } else {
                at += gap + w;
            }
            if let Some(most) = wrap.filter(|most| at > most + 0.5 && *most > 1.0) {
                lines += (at / most) as u32;
                (widest, at) = (most, at % most);
            }
        }
        widest = widest.max(at);
    }
    Vec2::new(widest, lines as f32 * size)
}

/// Where the commands after a `Cmd::Space` are drawn.
#[derive(Clone, Debug, PartialEq)]
pub enum Space {
    /// The game view, in pixels from its top left.
    Screen,
    /// A part's face (a SurfaceGui): canvas pixel (u, v) is at `origin + right * u + down * v`.
    Plane { origin: Vec3, right: Vec3, down: Vec3, normal: Vec3, part: Option<EntityId>, size: Vec2 },
    /// A BillboardGui: its canvas, `size` pixels, centred on where `anchor` is seen, moved by
    /// `offset` pixels. Hidden behind parts unless `on_top`.
    Billboard { anchor: Vec3, offset: Vec2, size: Vec2, on_top: bool, part: Option<EntityId> },
}

#[derive(Clone, Debug, Default)]
pub struct TextStyle {
    pub family: String,
    pub weight: u16,
    pub italic: bool,
    pub size: f32,
    /// 0 left/top, 1 centre, 2 right/bottom.
    pub align: (u8, u8),
    pub wrapped: bool,
    pub scaled: bool,
    pub stroke: Option<(Vec4, f32)>,
    pub line_height: f32,
    /// Where RichText's tags change how it looks, in order (letters between look as usual).
    pub spans: Vec<Span>,
    /// Being typed in: the letter the cursor is before, and the one the selection starts at.
    pub caret: Option<(usize, usize)>,
    /// Only this many of its letters show (text that writes itself); None: all.
    pub visible: Option<usize>,
    /// What doesn't fit its line is cut off, with dots.
    pub cut: bool,
}

/// A stretch of rich text: the letters from `from` up to `to` (counted in the plain text).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Span {
    pub from: usize,
    pub to: usize,
    pub color: Option<Vec3>,
    /// As opaque as this, 0 to 1.
    pub alpha: Option<f32>,
    pub size: Option<f32>,
    pub family: Option<String>,
    pub weight: Option<u16>,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    /// Its own outline: a colour and how thick.
    pub stroke: Option<(Vec4, f32)>,
    /// What's behind it.
    pub mark: Option<Vec4>,
    /// 1: capitals, 2: small capitals.
    pub capitals: u8,
}

fn color_of(text: &str) -> Option<Vec3> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix('#') {
        let n = u32::from_str_radix(hex, 16).ok().filter(|_| hex.len() == 6)?;
        return Some(Vec3::new((n >> 16 & 255) as f32, (n >> 8 & 255) as f32, (n & 255) as f32) / 255.0);
    }
    let numbers: Vec<f32> = text.strip_prefix("rgb(")?.strip_suffix(')')?.split(',').filter_map(|n| n.trim().parse().ok()).collect();
    (numbers.len() == 3).then(|| Vec3::new(numbers[0], numbers[1], numbers[2]) / 255.0)
}

/// Takes Roblox's rich text tags out of a text: what's left, and how its parts look.
pub fn rich(text: &str) -> (String, Vec<Span>) {
    let (mut plain, mut count) = (String::new(), 0);
    let mut spans: Vec<Span> = Vec::new();
    //the tags open here, each with how things looked before it
    let mut open: Vec<(String, Span)> = Vec::new();
    let mut now = Span::default();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c == '<' && let Some(end) = rest.find('>') {
            let tag = &rest[1..end];
            let name = tag.trim_start_matches('/').split([' ', '/']).next().unwrap_or("").to_lowercase();
            let known = ["b", "i", "u", "s", "font", "stroke", "mark", "br", "uc", "uppercase", "sc", "smallcaps"].contains(&name.as_str()) || tag.starts_with("!--");
            if known {
                rest = &rest[end + 1..];
                if now.from < count && now != (Span { from: now.from, ..Default::default() }) {
                    spans.push(Span { to: count, ..now.clone() });
                }
                if let Some(closed) = tag.strip_prefix('/') {
                    if let Some(i) = open.iter().rposition(|(n, _)| n.eq_ignore_ascii_case(closed.trim())) {
                        now = open.swap_remove(i).1;
                        open.truncate(i);
                    }
                } else if name == "br" {
                    plain.push('\n');
                    count += 1;
                } else if !tag.starts_with("!--") {
                    open.push((name.clone(), now.clone()));
                    style(&mut now, &name, tag);
                }
                now.from = count;
                continue;
            }
        }
        let code = [("&lt;", '<'), ("&gt;", '>'), ("&quot;", '"'), ("&apos;", '\''), ("&amp;", '&')].into_iter().find(|(code, _)| rest.starts_with(code));
        let (c, length) = code.map_or((c, c.len_utf8()), |(code, c)| (c, code.len()));
        let before = plain.len();
        if now.capitals > 0 { plain.extend(c.to_uppercase()) } else { plain.push(c) }
        count += plain[before..].chars().count();
        rest = &rest[length..];
    }
    if now.from < count && now != (Span { from: now.from, ..Default::default() }) {
        spans.push(Span { to: count, ..now });
    }
    (plain, spans)
}

fn style(now: &mut Span, name: &str, tag: &str) {
    let value = |key: &str| {
        let at = tag.find(&format!(" {key}="))? + key.len() + 2;
        let quote = tag[at..].chars().next()?;
        tag[at + 1..].split(quote).next()
    };
    let number = |key: &str| value(key).and_then(|v| v.parse::<f32>().ok());
    let seen = || 1.0 - number("transparency").unwrap_or(0.0);
    match name {
        "b" => now.weight = Some(700),
        "i" => now.italic = true,
        "u" => now.underline = true,
        "s" => now.strike = true,
        "uc" | "uppercase" => now.capitals = 1,
        "sc" | "smallcaps" => now.capitals = 2,
        "mark" => now.mark = Some(value("color").and_then(color_of).unwrap_or(Vec3::new(1.0, 0.9, 0.2)).extend(seen())),
        "stroke" => now.stroke = Some((value("color").and_then(color_of).unwrap_or(Vec3::ZERO).extend(seen()), number("thickness").unwrap_or(1.0))),
        "font" => {
            now.color = value("color").and_then(color_of).or(now.color);
            now.alpha = number("transparency").map(|t| 1.0 - t).or(now.alpha);
            now.size = number("size").or(now.size);
            now.family = value("family").or(value("face")).map(String::from).or(now.family.take());
            now.weight = value("weight").and_then(|w| match w.to_lowercase().as_str() {
                "thin" => Some(100), "extralight" => Some(200), "light" => Some(300), "regular" => Some(400), "medium" => Some(500),
                "semibold" => Some(600), "bold" => Some(700), "extrabold" => Some(800), "heavy" => Some(900),
                w => w.parse().ok(),
            }).or(now.weight);
        }
        _ => {}
    }
}

#[derive(Clone, Debug, Default)]
pub struct ImageStyle {
    /// 0 stretch, 1 slice, 2 tile, 3 fit, 4 crop.
    pub scale_type: u8,
    /// SliceCenter, in image pixels: left, top, right, bottom.
    pub slice: [f32; 4],
    pub slice_scale: f32,
    pub tile: Vec2,
    /// ImageRectOffset and ImageRectSize (zero size: the whole image).
    pub rect_offset: Vec2,
    pub rect_size: Vec2,
}

#[derive(Clone, Debug)]
pub enum Cmd {
    Space(Space),
    /// A rectangle with rounded corners of `radius`; with `corners` it's shaded between the four
    /// colours (top left, top right, bottom right, bottom left).
    Rect { rect: Rect, clip: Option<Rect>, color: Vec4, radius: f32, corners: Option<[Vec4; 4]> },
    /// An outline `thickness` wide just inside `rect`.
    Stroke { rect: Rect, clip: Option<Rect>, color: Vec4, radius: f32, thickness: f32 },
    /// A ViewportFrame: the things in it, as its camera sees them.
    Scene { rect: Rect, clip: Option<Rect>, color: Vec4, frame: EntityId, camera: EntityId, fov: f32 },
    Image { rect: Rect, clip: Option<Rect>, color: Vec4, image: String, style: ImageStyle },
    Text { rect: Rect, clip: Option<Rect>, color: Vec4, text: String, style: TextStyle },
}

/// What the scripts need of the camera to lay out billboards.
#[derive(Clone, Copy, Debug)]
pub struct CameraInfo {
    pub position: Vec3,
    pub forward: Vec3,
    pub up: Vec3,
    /// Vertical field of view, in degrees.
    pub fov: f32,
    pub view: Vec2,
    /// World to clip space (projection * view), for turning the mouse into a world point.
    pub view_proj: glam::Mat4,
}

impl Default for CameraInfo {
    fn default() -> Self {
        Self { position: Vec3::ZERO, forward: -Vec3::Z, up: Vec3::Y, fov: 70.0, view: Vec2::new(1280.0, 720.0), view_proj: glam::Mat4::IDENTITY }
    }
}

impl CameraInfo {
    /// Where a point of the view (pixels from its top left) meets the z = 0 plane, the plane 2D
    /// games are on. None if the camera looks along that plane.
    pub fn on_ground_plane(&self, at: Vec2) -> Option<Vec3> {
        let ndc = Vec2::new(at.x / self.view.x.max(1.0) * 2.0 - 1.0, 1.0 - at.y / self.view.y.max(1.0) * 2.0);
        let inverse = self.view_proj.inverse();
        let near = inverse.project_point3(ndc.extend(-1.0));
        let far = inverse.project_point3(ndc.extend(1.0));
        let dir = far - near;
        if dir.z.abs() < 1e-6 {
            return None;
        }
        Some(near + dir * (-near.z / dir.z))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rich_text_loses_its_tags() {
        let (text, spans) = rich("a <b>bold</b> &lt;<font color=\"#FF0000\" size='20'>re<i>d</i></font>> 1 < 2");
        assert_eq!(text, "a bold <red> 1 < 2");
        let looks: Vec<_> = spans.iter().map(|s| (s.from, s.to, s.weight, s.color.is_some(), s.size, s.italic)).collect();
        assert_eq!(looks, [(2, 6, Some(700), false, None, false), (8, 10, None, true, Some(20.0), false), (10, 11, None, true, Some(20.0), true)]);
        assert_eq!(rich("x<br/>y").0, "x\ny");
    }
}
