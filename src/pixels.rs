//! Pictures scripts draw while the game runs (EditableImage), kept by name ("made:image…") and
//! shown wherever a picture's name can go. Each machine has its own.
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, OnceLock};

use glam::{IVec2, Vec2, Vec4};

#[derive(Clone, Default)]
pub struct Image {
    /// Goes up each time it's drawn on.
    pub version: u64,
    pub size: IVec2,
    /// RGBA, top row first.
    pub pixels: Vec<u8>,
}

/// What's drawn does to what's there.
#[derive(Clone, Copy, PartialEq)]
pub enum Mix {
    Over,
    Replace,
    Add,
}

pub enum Ink<'a> {
    Rect { at: Vec2, size: Vec2 },
    Circle { at: Vec2, radius: f32 },
    Line { from: Vec2, to: Vec2 },
    /// Another picture, its middle at `at`, turned and stretched.
    Picture { image: &'a Image, at: Vec2, turn: f32, scale: Vec2 },
}

impl Image {
    pub fn new(size: IVec2) -> Self {
        Self { version: 1, size, pixels: vec![0; (size.x * size.y * 4) as usize] }
    }

    fn at(&self, p: IVec2) -> Option<usize> {
        (p.cmpge(IVec2::ZERO).all() && p.cmplt(self.size).all()).then(|| ((p.y * self.size.x + p.x) * 4) as usize)
    }

    fn get(&self, p: IVec2) -> Vec4 {
        self.at(p).map_or(Vec4::ZERO, |i| Vec4::from_array(std::array::from_fn(|k| self.pixels[i + k] as f32 / 255.0)))
    }

    fn put(&mut self, p: IVec2, color: Vec4, cover: f32, mix: Mix) {
        let Some(i) = self.at(p) else { return };
        let was = self.get(p);
        let now = match mix {
            Mix::Replace => was.lerp(color, cover),
            Mix::Add => was + color * Vec4::splat(color.w * cover).with_w(1.0),
            Mix::Over => {
                let a = color.w * cover;
                let all = a + was.w * (1.0 - a);
                let rgb = if all > 0.0 { (color.truncate() * a + was.truncate() * was.w * (1.0 - a)) / all } else { was.truncate() };
                rgb.extend(all)
            }
        };
        let now = (now.clamp(Vec4::ZERO, Vec4::ONE) * 255.0).round().to_array();
        self.pixels[i..i + 4].copy_from_slice(&now.map(|v| v as u8));
    }

    pub fn draw(&mut self, ink: Ink, color: Vec4, mix: Mix) {
        self.version += 1;
        let (low, high) = match ink {
            Ink::Rect { at, size } => (at, at + size),
            Ink::Circle { at, radius } => (at - radius - 1.0, at + radius + 1.0),
            Ink::Line { from, to } => (from.min(to) - 1.0, from.max(to) + 1.0),
            Ink::Picture { image, at, scale, .. } => {
                let reach = (image.size.as_vec2() * scale.abs()).length() / 2.0 + 1.0;
                (at - reach, at + reach)
            }
        };
        let (low, high) = (low.floor().as_ivec2().max(IVec2::ZERO), high.ceil().as_ivec2().min(self.size));
        for y in low.y..high.y {
            for x in low.x..high.x {
                let (p, middle) = (IVec2::new(x, y), Vec2::new(x as f32 + 0.5, y as f32 + 0.5));
                let (color, cover) = match &ink {
                    Ink::Rect { .. } => (color, 1.0),
                    Ink::Circle { at, radius } => (color, (radius + 0.5 - middle.distance(*at)).clamp(0.0, 1.0)),
                    Ink::Line { from, to } => {
                        let way = *to - *from;
                        let t = ((middle - *from).dot(way) / way.length_squared().max(1e-6)).clamp(0.0, 1.0);
                        (color, (1.2 - middle.distance(*from + way * t)).clamp(0.0, 1.0))
                    }
                    Ink::Picture { image, at, turn, scale } => {
                        let own = Vec2::from_angle(-turn).rotate(middle - *at) / *scale + image.size.as_vec2() / 2.0;
                        let own = own.floor().as_ivec2();
                        if image.at(own).is_none() {
                            continue;
                        }
                        (image.get(own) * color, 1.0)
                    }
                };
                if cover > 0.0 {
                    self.put(p, color, cover, mix);
                }
            }
        }
    }

    /// A box of it, as RGBA bytes (None: it's not all inside).
    pub fn read(&self, at: IVec2, size: IVec2) -> Option<Vec<u8>> {
        let inside = at.cmpge(IVec2::ZERO).all() && size.cmpge(IVec2::ZERO).all() && (at + size).cmple(self.size).all();
        inside.then(|| (at.y..at.y + size.y).flat_map(|y| {
            let i = ((y * self.size.x + at.x) * 4) as usize;
            self.pixels[i..i + size.x as usize * 4].iter().copied()
        }).collect())
    }

    /// Puts RGBA bytes in a box of it. False: it's not all inside, or there are too few.
    pub fn write(&mut self, at: IVec2, size: IVec2, bytes: &[u8]) -> bool {
        let inside = at.cmpge(IVec2::ZERO).all() && size.cmpge(IVec2::ZERO).all() && (at + size).cmple(self.size).all();
        if !inside || bytes.len() < (size.x * size.y * 4) as usize {
            return false;
        }
        let row = size.x as usize * 4;
        for y in 0..size.y {
            let i = (((at.y + y) * self.size.x + at.x) * 4) as usize;
            self.pixels[i..i + row].copy_from_slice(&bytes[y as usize * row..][..row]);
        }
        self.version += 1;
        true
    }
}

pub const NAME: &str = "made:image";

/// Every one there is, by name.
pub fn all() -> MutexGuard<'static, HashMap<String, Image>> {
    static ALL: OnceLock<Mutex<HashMap<String, Image>>> = OnceLock::new();
    ALL.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_shapes() {
        let mut image = Image::new(IVec2::splat(16));
        let red = Vec4::new(1.0, 0.0, 0.0, 1.0);
        image.draw(Ink::Rect { at: Vec2::ZERO, size: Vec2::splat(4.0) }, red, Mix::Replace);
        assert_eq!((image.get(IVec2::new(3, 3)), image.get(IVec2::new(4, 4))), (red, Vec4::ZERO));
        image.draw(Ink::Circle { at: Vec2::splat(10.0), radius: 3.0 }, red.with_w(0.5), Mix::Over);
        assert!((image.get(IVec2::splat(10)).w - 0.5).abs() < 0.01 && image.get(IVec2::new(14, 10)).w == 0.0);
        let copy = image.clone();
        image.draw(Ink::Picture { image: &copy, at: Vec2::splat(8.0), turn: std::f32::consts::PI, scale: Vec2::ONE }, Vec4::ONE, Mix::Over);
        assert_eq!(image.get(IVec2::splat(15)), red);
        let read = image.read(IVec2::ZERO, IVec2::new(2, 1)).unwrap();
        assert_eq!(read, [255, 0, 0, 255, 255, 0, 0, 255]);
        assert!(image.write(IVec2::splat(6), IVec2::new(2, 1), &read) && !image.write(IVec2::splat(15), IVec2::new(2, 1), &read));
    }
}
