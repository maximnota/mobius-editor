//! Drawing a Roblox place's GUIs (ScreenGuis, SurfaceGuis, BillboardGuis) while it plays. The
//! Roblox scripts runtime lays them out each frame (see `step_gui` in the prelude) and leaves a
//! list of `Cmd`s in the World; this draws them over the game view with the engine's 2D overlay.
use std::collections::HashMap;
use std::path::Path;

use glam::{Mat3, Vec2, Vec4};
use mobius_game_engine::{Engine, FontId, Rect, TextureId};

use crate::scene::Scene;

pub use crate::gui_cmds::*;

/// Where the engine's camera is, for laying out world-space GUIs.
pub fn camera_info(engine: &Engine, view: Vec2) -> CameraInfo {
    let c = &engine.camera;
    let view_proj = c.projection_matrix(view.x / view.y.max(1.0)) * c.view_matrix();
    CameraInfo { position: c.position, forward: c.front.normalize_or_zero(), up: c.up, fov: c.fov, view, view_proj }
}

/// The fonts and images GUIs use, loaded the first time they're drawn.
#[derive(Default)]
pub struct Gui {
    fonts: HashMap<(String, u16, bool), Option<FontId>>,
    /// Pictures scripts draw, and which version of each is shown.
    drawn: HashMap<String, (TextureId, u64)>,
    images: HashMap<String, Option<(TextureId, Vec2)>>,
    /// The emoji font (once looked for), and each emoji's picture.
    /// ViewportFrames' pictures (see `Sync::little_scenes`).
    pub scenes: crate::sync::extras::Pictures,
    emoji_font: Option<Option<crate::emoji::Font>>,
    emoji: HashMap<char, Option<TextureId>>,
}

/// Emoji pictures for one text: drawn in its place, a square as tall as the text size.
type Emoji = HashMap<char, TextureId>;

/// The size fonts are drawn into their atlas at; text is scaled from it.
const FONT_PIXELS: f32 = 48.0;

impl Gui {
    fn font(&mut self, engine: &mut Engine, project: &Path, (family, weight, italic): (&str, u16, bool), fallback: FontId) -> FontId {
        let key = (family.to_string(), weight, italic);
        if let Some(font) = self.fonts.get(&key) {
            return font.unwrap_or(fallback);
        }
        let mut font = crate::roblox_fonts::resolve(project, family, weight, italic)
            .and_then(|path| engine.load_font(&path.to_string_lossy(), FONT_PIXELS).ok());
        if font.is_none() && !family.contains("SourceSans") {
            //Roblox's own default, if Studio is here
            font = crate::roblox_fonts::resolve(project, "SourceSansPro", weight, false).and_then(|path| engine.load_font(&path.to_string_lossy(), FONT_PIXELS).ok());
        }
        self.fonts.insert(key, font);
        let used = font.unwrap_or(fallback);
        let widths = (0..crate::gui_cmds::MEASURED).map(|c| char::from_u32(c).map_or(0.0, |c| engine.ui_text_width(used, 1.0, c.encode_utf8(&mut [0; 4])))).collect();
        crate::gui_cmds::LETTERS.lock().unwrap().get_or_insert_default().insert((family.to_string(), weight), widths);
        font.unwrap_or(fallback)
    }

    /// Pictures for the emoji in `text` (none for those the font hasn't got).
    fn emoji_in(&mut self, engine: &mut Engine, project: &Path, text: &str) -> Emoji {
        let mut found = Emoji::new();
        for c in text.chars().filter(|&c| crate::emoji::is_emoji(c)) {
            let texture = match self.emoji.get(&c) {
                Some(t) => *t,
                None => {
                    let font = self.emoji_font.get_or_insert_with(|| crate::emoji::Font::load(&crate::emoji::font_path(project)));
                    let size = crate::emoji::PIXELS;
                    let t = font.as_ref().and_then(|f| f.draw(c)).and_then(|px| engine.add_texture_rgba(size, size, &px, false).ok());
                    self.emoji.insert(c, t);
                    t
                }
            };
            if let Some(t) = texture {
                found.insert(c, t);
            }
        }
        found
    }

    fn image(&mut self, engine: &mut Engine, project: &Path, content: &str) -> Option<(TextureId, Vec2)> {
        let portrait = crate::person::portrait(content);
        let content = portrait.as_deref().unwrap_or(content);
        if content.starts_with(crate::pixels::NAME) {
            //(one scripts draw on: copied over again when they have)
            let images = crate::pixels::all();
            let image = images.get(content)?;
            let (w, h) = (image.size.x as u32, image.size.y as u32);
            let (id, version) = match self.drawn.get(content) {
                Some(&shown) => shown,
                None => (engine.add_texture_rgba(w, h, &image.pixels, false).ok()?, image.version),
            };
            if version != image.version {
                engine.update_texture_rgba(id, w, h, &image.pixels, false).ok()?;
            }
            self.drawn.insert(content.to_string(), (id, image.version));
            return Some((id, image.size.as_vec2()));
        }
        if let Some(image) = self.images.get(content) {
            return *image;
        }
        let image = crate::looks::image_path(project, content).and_then(|path| {
            let size = png_size(&path)?;
            let texture = engine.load_texture(&path.to_string_lossy()).ok()?;
            Some((texture, size))
        });
        self.images.insert(content.to_string(), image);
        image
    }

    /// Draws a frame's GUI commands over the game view `view` (in window points).
    pub fn draw(&mut self, engine: &mut Engine, project: &Path, scene: &Scene, view: Rect, commands: &[Cmd], fallback: FontId) {
        if commands.is_empty() {
            return;
        }
        let origin = view.min();
        //Some(transform, offset): drawing; None: this space can't be seen
        let mut space: Option<(Option<Mat3>, Vec2)> = Some((None, origin));
        let camera = engine.camera.position;
        for cmd in commands {
            if let Cmd::Space(s) = cmd {
                space = match s {
                    Space::Screen => {
                        engine.ui_transform(None);
                        Some((None, origin))
                    }
                    Space::Plane { origin: o, right, down, normal, part: _, size } => {
                        let centre = *o + *right * size.x * 0.5 + *down * size.y * 0.5;
                        let facing = (camera - centre).dot(*normal) > 0.0;
                        let near = (camera - centre).length() < 400.0;
                        //the scene's depth hides it wherever something is in front, pixel by pixel
                        if facing && near {
                            engine.ui_world_plane(*o, *right, *down);
                            Some((Some(Mat3::IDENTITY), Vec2::ZERO))
                        } else {
                            engine.ui_transform(None);
                            None
                        }
                    }
                    Space::Billboard { anchor, offset, size, on_top, part } => {
                        engine.ui_transform(None);
                        let at = engine.world_to_screen(*anchor).map(|p| (None, p - *size * 0.5 + *offset));
                        if at.is_some() && !*on_top {
                            //measured from the near side of its part, so the part itself doesn't hide it
                            let radius = part.map_or(0.0, |p| scene.world_matrix(p).to_scale_rotation_translation().0.abs().length() * 0.5);
                            let to_camera = camera - *anchor;
                            let pull = radius.min(to_camera.length() * 0.9);
                            engine.ui_depth_at(Some(*anchor + to_camera.normalize_or_zero() * pull));
                        }
                        at
                    }
                };
                continue;
            }
            let Some((transform, offset)) = space else { continue };
            let at = |r: &Rect| Rect::new(r.x + offset.x, r.y + offset.y, r.w, r.h);
            let clip = |c: &Option<Rect>| -> Option<Rect> {
                let c = (*c)?;
                //clipping is in the window: only for flat GUIs
                if transform.is_some() {
                    return None;
                }
                let c = at(&c);
                Some(intersect(c, view))
            };
            match cmd {
                Cmd::Space(_) => {}
                Cmd::Rect { rect, clip: c, color, radius, corners } => {
                    engine.ui_clip(clip(c).or(transform.is_none().then_some(view)));
                    match corners {
                        Some(corners) => engine.ui_rounded_gradient_rect(at(rect), *radius, *corners),
                        None => engine.ui_rounded_rect(at(rect), *radius, *color),
                    }
                }
                Cmd::Stroke { rect, clip: c, color, radius, thickness } => {
                    engine.ui_clip(clip(c).or(transform.is_none().then_some(view)));
                    if *radius >= 0.5 {
                        engine.ui_rounded_rect_outline(at(rect), *radius, *thickness, *color);
                    } else {
                        engine.ui_rect_outline(at(rect), *thickness, *color);
                    }
                }
                Cmd::Scene { rect, clip: c, color, frame, .. } => {
                    let Some(texture) = self.scenes.get(*frame) else { continue };
                    engine.ui_clip(clip(c).or(transform.is_none().then_some(view)));
                    engine.ui_image(texture, at(rect), *color);
                }
                Cmd::Image { rect, clip: c, color, image, style } => {
                    let Some((texture, size)) = self.image(engine, project, image) else { continue };
                    engine.ui_clip(clip(c).or(transform.is_none().then_some(view)));
                    draw_image(engine, texture, size, at(rect), *color, style);
                }
                Cmd::Text { rect, clip: c, color, text, style } => {
                    let font = self.font(engine, project, (&style.family, style.weight, style.italic), fallback);
                    let fonts = style.spans.iter().map(|s| {
                        let family = s.family.as_deref().unwrap_or(&style.family);
                        self.font(engine, project, (family, s.weight.unwrap_or(style.weight), s.italic || style.italic), fallback)
                    }).collect();
                    let emoji = if text.chars().any(crate::emoji::is_emoji) { self.emoji_in(engine, project, text) } else { Emoji::new() };
                    let starts = text.char_indices().map(|(i, _)| i).chain([text.len()]).collect();
                    engine.ui_clip(clip(c).or(transform.is_none().then_some(view)));
                    Letters { text, starts, style, font, fonts, emoji }.draw(engine, at(rect), *color);
                }
            }
        }
        engine.ui_transform(None);
        engine.ui_clip(None);
    }
}

fn intersect(a: Rect, b: Rect) -> Rect {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = (a.x + a.w).min(b.x + b.w);
    let y1 = (a.y + a.h).min(b.y + b.h);
    Rect::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
}

/// A PNG's size in pixels, from its header.
fn png_size(path: &Path) -> Option<Vec2> {
    use std::io::Read;
    let mut head = [0u8; 24];
    std::fs::File::open(path).ok()?.read_exact(&mut head).ok()?;
    if &head[1..4] != b"PNG" {
        return None;
    }
    let w = u32::from_be_bytes(head[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(head[20..24].try_into().ok()?);
    Some(Vec2::new(w as f32, h as f32))
}

fn draw_image(engine: &mut Engine, texture: TextureId, size: Vec2, rect: Rect, color: Vec4, style: &ImageStyle) {
    if rect.w <= 0.0 || rect.h <= 0.0 {
        return;
    }
    //the part of the image used, in pixels
    let (src_min, src_size) = if style.rect_size.x > 0.0 && style.rect_size.y > 0.0 {
        (style.rect_offset, style.rect_size)
    } else {
        (Vec2::ZERO, size)
    };
    let uv = |p: Vec2| (src_min + p) / size.max(Vec2::ONE);
    match style.scale_type {
        //Slice: the corners keep their size, the edges and middle stretch
        1 => {
            let [l, t, r, b] = style.slice;
            let (r, b) = (if r <= l { src_size.x - l } else { src_size.x - r }, if b <= t { src_size.y - t } else { src_size.y - b });
            let scale = if style.slice_scale > 0.0 { style.slice_scale } else { 1.0 };
            //corners shrink together when the rect is smaller than they are
            let fit = (rect.w / ((l + r) * scale).max(1e-3)).min(rect.h / ((t + b) * scale).max(1e-3)).min(1.0);
            let (pl, pt, pr, pb) = (l * scale * fit, t * scale * fit, r * scale * fit, b * scale * fit);
            let xs = [rect.x, rect.x + pl, rect.x + rect.w - pr, rect.x + rect.w];
            let ys = [rect.y, rect.y + pt, rect.y + rect.h - pb, rect.y + rect.h];
            let us = [0.0, l, src_size.x - r, src_size.x];
            let vs = [0.0, t, src_size.y - b, src_size.y];
            for j in 0..3 {
                for i in 0..3 {
                    let piece = Rect::new(xs[i], ys[j], xs[i + 1] - xs[i], ys[j + 1] - ys[j]);
                    if piece.w <= 0.01 || piece.h <= 0.01 {
                        continue;
                    }
                    engine.ui_image_part(texture, piece, uv(Vec2::new(us[i], vs[j])), uv(Vec2::new(us[i + 1], vs[j + 1])), color);
                }
            }
        }
        //Tile: TileSize pieces from the top left
        2 => {
            let tile = Vec2::new(if style.tile.x > 0.5 { style.tile.x } else { rect.w }, if style.tile.y > 0.5 { style.tile.y } else { rect.h });
            let (nx, ny) = ((rect.w / tile.x).ceil() as i32, (rect.h / tile.y).ceil() as i32);
            if nx * ny > 4096 {
                return engine.ui_image_part(texture, rect, uv(Vec2::ZERO), uv(src_size), color);
            }
            for j in 0..ny {
                for i in 0..nx {
                    let x = rect.x + i as f32 * tile.x;
                    let y = rect.y + j as f32 * tile.y;
                    let w = tile.x.min(rect.x + rect.w - x);
                    let h = tile.y.min(rect.y + rect.h - y);
                    let part = Vec2::new(w / tile.x, h / tile.y) * src_size;
                    engine.ui_image_part(texture, Rect::new(x, y, w, h), uv(Vec2::ZERO), uv(part), color);
                }
            }
        }
        //Fit: as big as fits, centred
        3 => {
            let s = (rect.w / src_size.x).min(rect.h / src_size.y);
            let (w, h) = (src_size.x * s, src_size.y * s);
            let r = Rect::new(rect.x + (rect.w - w) / 2.0, rect.y + (rect.h - h) / 2.0, w, h);
            engine.ui_image_part(texture, r, uv(Vec2::ZERO), uv(src_size), color);
        }
        //Crop: fills the rect, cutting off what doesn't fit
        4 => {
            let s = (rect.w / src_size.x).max(rect.h / src_size.y);
            let shown = Vec2::new(rect.w, rect.h) / s;
            let start = (src_size - shown) / 2.0;
            engine.ui_image_part(texture, rect, uv(start), uv(start + shown), color);
        }
        _ => engine.ui_image_part(texture, rect, uv(Vec2::ZERO), uv(src_size), color),
    }
}

/// A text to lay out: what its letters are and how they look.
struct Letters<'a> {
    text: &'a str,
    /// Where each letter starts in the text, and where the text ends.
    starts: Vec<usize>,
    style: &'a TextStyle,
    font: FontId,
    /// The fonts of the style's spans.
    fonts: Vec<FontId>,
    emoji: Emoji,
}

/// Letters of a line that look alike: in the font (and as a span says), or one emoji picture.
struct Run {
    from: usize,
    to: usize,
    span: Option<usize>,
    picture: Option<TextureId>,
}

impl<'a> Letters<'a> {
    fn letter(&self, i: usize) -> char {
        self.text[self.starts[i]..].chars().next().unwrap_or(' ')
    }

    fn slice(&self, from: usize, to: usize) -> &'a str {
        &self.text[self.starts[from]..self.starts[to]]
    }

    fn runs(&self, from: usize, to: usize) -> Vec<Run> {
        let mut out: Vec<Run> = Vec::new();
        if self.emoji.is_empty() && self.style.spans.is_empty() {
            out.push(Run { from, to, span: None, picture: None });
            return out;
        }
        for i in from..to {
            let c = self.letter(i);
            let picture = self.emoji.get(&c).copied();
            if picture.is_none() && !self.emoji.is_empty() && crate::emoji::is_invisible(c) {
                continue;
            }
            let span = self.style.spans.iter().position(|s| s.from <= i && i < s.to);
            match out.last_mut() {
                Some(run) if picture.is_none() && run.picture.is_none() && run.span == span && run.to == i => run.to += 1,
                _ => out.push(Run { from: i, to: i + 1, span, picture }),
            }
        }
        out
    }

    /// How big a run's letters are, in a text of this size.
    fn size(&self, run: &Run, size: f32) -> f32 {
        let own = run.span.and_then(|s| self.style.spans[s].size);
        own.map_or(size, |own| if self.style.scaled { own * size / self.style.size.max(1.0) } else { own })
    }

    fn run_width(&self, engine: &Engine, run: &Run, size: f32) -> f32 {
        let size = self.size(run, size);
        if run.picture.is_some() {
            return size;
        }
        engine.ui_text_width(run.span.map_or(self.font, |s| self.fonts[s]), size, self.slice(run.from, run.to))
    }

    fn width(&self, engine: &Engine, size: f32, from: usize, to: usize) -> f32 {
        self.runs(from, to).iter().map(|r| self.run_width(engine, r, size)).sum()
    }

    /// Breaks it into lines: at its line breaks and, when wrapped, between words that don't fit.
    fn lines(&self, engine: &Engine, size: f32, wrap: Option<f32>) -> Vec<(usize, usize)> {
        let (mut out, mut start, end) = (Vec::new(), 0, self.starts.len() - 1);
        loop {
            let stop = (start..end).find(|i| self.text.as_bytes()[self.starts[*i]] == b'\n').unwrap_or(end);
            if let Some(width) = wrap {
                let (mut from, mut word) = (start, start);
                while word < stop {
                    let next = (word..stop).find(|i| self.text.as_bytes()[self.starts[*i]] == b' ').unwrap_or(stop);
                    if word > from && self.width(engine, size, from, next) > width + 0.5 {
                        out.push((from, word - 1));
                        from = word;
                    }
                    //(a word too long for a line is cut)
                    while !self.style.scaled && next > from + 1 && self.width(engine, size, from, next) > width + 0.5 {
                        let mut fits = next - 1;
                        while fits > from + 1 && self.width(engine, size, from, fits) > width + 0.5 {
                            fits -= 1;
                        }
                        out.push((from, fits));
                        from = fits;
                    }
                    word = next + 1;
                }
                out.push((from, stop));
            } else {
                out.push((start, stop));
            }
            if stop == end {
                return out;
            }
            start = stop + 1;
        }
    }

    /// How tall a line of a text of this size is, for its biggest letters.
    fn height(&self, (from, to): (usize, usize), size: f32) -> f32 {
        let biggest = if self.style.spans.iter().all(|s| s.size.is_none()) { size } else {
            self.runs(from, to).iter().map(|r| self.size(r, size)).fold(0.0, f32::max).max(if from == to { size } else { 1.0 })
        };
        biggest * self.style.line_height.max(0.1)
    }

    /// The largest whole text size (up to Roblox's 100) at which the text fits the rect.
    fn scaled_size(&self, engine: &Engine, rect: Rect) -> f32 {
        let fits = |size: f32| {
            let lines = self.lines(engine, size, self.style.wrapped.then_some(rect.w));
            let height: f32 = lines.iter().map(|l| self.height(*l, size)).sum();
            height <= rect.h + 0.5 && lines.iter().all(|l| self.width(engine, size, l.0, l.1) <= rect.w + 0.5)
        };
        let (mut low, mut high) = (1.0f32, self.style.size.clamp(1.0, 100.0));
        if fits(high) {
            return high;
        }
        while high - low > 0.5 {
            let mid = ((low + high) / 2.0).floor().max(low + 0.5);
            if fits(mid) {
                low = mid;
            } else {
                high = mid;
            }
        }
        low
    }

    fn draw(&self, engine: &mut Engine, rect: Rect, color: Vec4) {
        let style = self.style;
        if self.text.trim().is_empty() && style.caret.is_none() || color.w <= 0.004 {
            return;
        }
        let size = if style.scaled { self.scaled_size(engine, rect) } else { style.size };
        if size < 1.0 {
            return;
        }
        let lines = self.lines(engine, size, style.wrapped.then_some(rect.w));
        let block: f32 = lines.iter().map(|l| self.height(*l, size)).sum();
        let mut line_top = match style.align.1 {
            0 => rect.y,
            2 => rect.y + rect.h - block,
            _ => rect.y + (rect.h - block) / 2.0,
        };
        for &(from, to) in &lines {
            let advance = self.height((from, to), size);
            let width = self.width(engine, size, from, to);
            let x = match style.align.0 {
                0 => rect.x,
                2 => rect.x + rect.w - width,
                _ => rect.x + (rect.w - width) / 2.0,
            };
            if let Some((cursor, selected)) = style.caret {
                let at = |i: usize| x + self.width(engine, size, from, i);
                let (low, high) = (cursor.min(selected).clamp(from, to), cursor.max(selected).clamp(from, to));
                let (low_x, high_x, here) = (at(low), at(high), (from..=to).contains(&cursor).then(|| at(cursor)));
                if high > low {
                    engine.ui_rect(Rect::new(low_x, line_top, high_x - low_x, advance), Vec4::new(0.2, 0.45, 0.9, 0.5));
                }
                if let Some(x) = here && engine.time().fract() < 0.55 {
                    engine.ui_rect(Rect::new(x, line_top, (size / 14.0).max(1.0), advance), color);
                }
            }
            let mut pen = x;
            let seen = style.visible.unwrap_or(usize::MAX);
            let cut = style.cut && !style.wrapped && width > rect.w + 0.5;
            let dots = engine.ui_text_width(self.font, size, "...");
            let to = if cut { (from..to).rev().find(|t| self.width(engine, size, from, *t) + dots <= rect.w).unwrap_or(from) } else { to };
            if cut {
                pen = rect.x;
                engine.ui_text(self.font, Vec2::new(rect.x + self.width(engine, size, from, to), line_top), size, color, "...");
            }
            for mut run in self.runs(from, to) {
                if run.from >= seen {
                    break;
                }
                run.to = run.to.min(seen);
                let width = self.run_width(engine, &run, size);
                let own = self.size(&run, size);
                //(letters of different sizes stand on the same line)
                let top = line_top + (advance - own) * if own < size { 0.8 } else { 0.5 };
                if let Some(picture) = run.picture {
                    engine.ui_image(picture, Rect::new(pen, top, own, own), Vec4::new(1.0, 1.0, 1.0, color.w));
                } else {
                    let span = run.span.map(|s| &style.spans[s]);
                    self.draw_run(engine, &run, span, Rect::new(pen, top, width, own), color);
                }
                pen += width;
            }
            line_top += advance;
        }
    }

    fn draw_run(&self, engine: &mut Engine, run: &Run, span: Option<&Span>, at: Rect, color: Vec4) {
        let text = self.slice(run.from, run.to);
        let font = run.span.map_or(self.font, |s| self.fonts[s]);
        let size = at.h;
        let color = span.map_or(color, |s| s.color.unwrap_or(color.truncate()).extend(s.alpha.unwrap_or(1.0) * color.w));
        //the font's lines are a little taller than the text size: centred on it
        let (_, line_height) = engine.ui_font_metrics(font);
        let spot = Vec2::new(at.x, at.y + (size - line_height * size) / 2.0);
        if let Some(mark) = span.and_then(|s| s.mark) {
            engine.ui_rect(at, mark * Vec4::new(1.0, 1.0, 1.0, color.w));
        }
        //the outline first, then the text over it
        let stroke = span.and_then(|s| s.stroke).or(self.style.stroke);
        if let Some((stroke, thickness)) = stroke.filter(|(c, t)| c.w > 0.004 && *t > 0.0) {
            let steps = if thickness > 2.0 { 16 } else { 8 };
            for k in 0..steps {
                let angle = k as f32 / steps as f32 * std::f32::consts::TAU;
                engine.ui_text(font, spot + Vec2::new(angle.cos(), angle.sin()) * thickness, size, stroke, text);
            }
        }
        engine.ui_text(font, spot, size, color, text);
        let line = (size / 14.0).max(1.0);
        if span.is_some_and(|s| s.underline) {
            engine.ui_rect(Rect::new(at.x, at.y + size * 0.92, at.w, line), color);
        }
        if span.is_some_and(|s| s.strike) {
            engine.ui_rect(Rect::new(at.x, at.y + size * 0.55, at.w, line), color);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    #[test]
    fn image_paths() {
        let dir = std::env::temp_dir().join("mobius-gui-test");
        std::fs::create_dir_all(dir.join("Roblox/Assets")).unwrap();
        std::fs::write(dir.join("Roblox/Assets/123.png"), b"x").unwrap();
        assert!(crate::looks::image_path(&dir, "rbxassetid://123").is_some());
        assert!(crate::looks::image_path(&dir, "http://www.roblox.com/asset/?id=123").is_some());
        assert!(crate::looks::image_path(&dir, "rbxassetid://9").is_none());
        assert!(crate::looks::image_path(Path::new("/nonexistent"), "").is_none());
    }
}
