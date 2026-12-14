//! What a player looks like: a stickman's colour. Everyone has one that goes by their name until
//! they choose another in the menu (kept for every game they play).
use std::collections::BTreeMap;
use std::sync::Mutex;

use glam::{IVec2, Vec2, Vec3};

use crate::pixels::Image;
use crate::scene::{EntityId, Scene};

/// The figure's property that says its look (see `Look`'s text).
pub const LOOK: &str = "MobiusLook";

pub const COLORS: [(&str, [u8; 3]); 10] = [
    ("Blue", [58, 122, 190]), ("Red", [200, 62, 54]), ("Green", [52, 142, 100]), ("Yellow", [222, 166, 54]), ("Purple", [112, 84, 180]),
    ("Pink", [224, 120, 160]), ("Orange", [224, 112, 48]), ("Teal", [48, 160, 170]), ("White", [226, 224, 218]), ("Black", [52, 54, 62]),
];

/// Which of `COLORS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look(pub u8);

impl Look {
    /// The look that goes by someone's name.
    pub fn of(name: &str) -> Self {
        let hash = name.bytes().fold(2166136263, |h: u32, b| (h ^ b as u32).wrapping_mul(16777619));
        Look(((hash >> 8) % COLORS.len() as u32) as u8)
    }

    /// From its text, a number.
    pub fn parse(text: &str) -> Option<Self> {
        text.trim().parse().ok().filter(|n| (*n as usize) < COLORS.len()).map(Look)
    }

    pub fn color(&self) -> Vec3 {
        Vec3::from(COLORS[self.0 as usize].1.map(|n| n as f32 / 255.0))
    }

    fn file() -> std::path::PathBuf {
        crate::project::mobius_folder().join("look.txt")
    }

    /// What this computer's player chose, if they have.
    pub fn saved() -> Option<Self> {
        Self::parse(&std::fs::read_to_string(Self::file()).ok()?)
    }

    pub fn save(&self) {
        let _ = crate::project::write_file(&Self::file(), &self.to_string());
    }
}

impl std::fmt::Display for Look {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// The look of everyone met since the program started, by UserId.
static MET: Mutex<BTreeMap<u64, u8>> = Mutex::new(BTreeMap::new());

/// Someone's here, with this figure: pictures of them are to be like it.
pub fn met(scene: &Scene, user: u64, name: &str, figure: EntityId) {
    let chosen = scene.get(figure).and_then(|e| Look::parse(e.roblox.as_ref()?.props.get(LOOK)?.as_str()?));
    MET.lock().unwrap().insert(user, chosen.unwrap_or_else(|| Look::of(name)).0);
}

/// The picture of a player that one of Roblox's addresses is of ("rbxthumb://type=AvatarHeadShot
/// &id=1&w=150&h=150"), drawn the first time. None: it's of something else.
pub fn portrait(content: &str) -> Option<String> {
    let lower = content.to_lowercase();
    let after = |key: &str| lower.split(['?', '&', '/']).find_map(|p| p.strip_prefix(key));
    let head = lower.contains("headshot") || lower.contains("avatarbust");
    if !(lower.starts_with("rbxthumb://type=avatar") || lower.contains("roblox.com/") && lower.contains("-thumbnail/")) {
        return None;
    }
    let user: u64 = after("id=").or(after("userid="))?.parse().ok()?;
    let look = MET.lock().unwrap().get(&user).copied().unwrap_or((user % COLORS.len() as u64) as u8);
    let name = format!("{}portrait {look} {head}", crate::pixels::NAME);
    crate::pixels::all().entry(name.clone()).or_insert_with(|| draw(Look(look).color(), head));
    Some(name)
}

/// The stickman from the front: just the head, or all of it.
fn draw(color: Vec3, head: bool) -> Image {
    const SIZE: i32 = 180;
    const DARK: Vec3 = Vec3::splat(0.07);
    //how far inside an ellipse or a thick line a point is (above 0: in it)
    let round = |p: Vec2, at: Vec2, size: Vec2| 1.0 - ((p - at) / size).length();
    let line = |p: Vec2, a: Vec2, b: Vec2, thick: f32| {
        let t = ((p - a).dot(b - a) / (b - a).length_squared()).clamp(0.0, 1.0);
        thick - p.distance(a + (b - a) * t)
    };
    //(x across from the middle, y down from the head's middle, the head 2 wide)
    let seen = |p: Vec2| -> Option<Vec3> {
        let side = Vec2::new(p.x.abs(), p.y);
        if round(p, Vec2::ZERO, Vec2::new(1.0, 0.94)) > 0.0 {
            let eye = side - Vec2::new(0.36, 0.14);
            if round(p - Vec2::new(0.36f32.copysign(p.x), 0.14), Vec2::new(-0.03, -0.08), Vec2::new(0.045, 0.06)) > 0.0 {
                return Some(Vec3::splat(0.95));
            }
            let smile = p - Vec2::new(0.0, 0.3);
            let smiles = (smile.length() - 0.17).abs() < 0.025 && smile.y > 0.07;
            if round(eye, Vec2::ZERO, Vec2::new(0.11, 0.18)) > 0.0 || smiles {
                return Some(DARK);
            }
            let light = (1.0 - (p - Vec2::new(-0.35, -0.5)).length() * 0.45).clamp(0.0, 1.0);
            return Some(color * (0.8 + 0.3 * light));
        }
        let body = line(p, Vec2::new(0.0, 0.9), Vec2::new(0.0, 1.9), 0.28);
        let arm = line(side, Vec2::new(0.2, 1.15), Vec2::new(0.8, 1.9), 0.11).max(0.17 - side.distance(Vec2::new(0.84, 1.95)));
        let leg = line(side, Vec2::new(0.16, 1.9), Vec2::new(0.22, 2.9), 0.12).max(round(side, Vec2::new(0.25, 2.95), Vec2::new(0.22, 0.14)));
        (body.max(arm).max(leg) > 0.0).then_some(color * 0.85)
    };
    let mut image = Image::new(IVec2::splat(SIZE));
    for (i, pixel) in image.pixels.chunks_exact_mut(4).enumerate() {
        let (x, y) = ((i as i32 % SIZE) as f32, (i as i32 / SIZE) as f32);
        //(nine looks at each pixel, for smooth edges)
        let looks = (0..9).filter_map(|k| {
            let p = Vec2::new(x + (k % 3) as f32 / 3.0, y + (k / 3) as f32 / 3.0) / SIZE as f32;
            seen(if head { p * 2.5 - Vec2::new(1.25, 1.1) } else { p * 4.5 - Vec2::new(2.25, 1.2) })
        });
        let (sum, count) = looks.fold((Vec3::ZERO, 0.0), |(sum, n), c| (sum + c, n + 1.0));
        let rgba = (sum / f32::max(count, 1.0)).min(Vec3::ONE).extend(count / 9.0) * 255.0;
        pixel.copy_from_slice(&rgba.to_array().map(|v| v as u8));
    }
    image
}

#[cfg(test)]
mod tests {
    use super::{draw, portrait, Look};

    #[test]
    fn portraits() {
        let name = portrait("rbxthumb://type=AvatarHeadShot&id=12&w=150&h=150").expect("it's a player's");
        assert_eq!(portrait("https://www.roblox.com/headshot-thumbnail/image?userId=12&width=420"), Some(name.clone()));
        assert_eq!(portrait("rbxthumb://type=Asset&id=12&w=150&h=150"), None);
        assert_eq!(portrait("rbxassetid://12"), None);
        let image = crate::pixels::all()[&name].clone();
        let at = |x: usize, y: usize| image.pixels[(y * 180 + x) * 4..][..4].to_vec();
        assert_eq!((at(0, 0)[3], at(90, 60)[3]), (0, 255), "a head, and nothing round it");
        assert!(at(64, 90)[..3].iter().all(|c| *c < 60), "an eye: {:?}", at(64, 90));
    }

    /// Writes one to PORTRAIT_OUT: the head, and all of them under it.
    #[test]
    #[ignore]
    fn portrait_picture() {
        let out = std::fs::File::create(std::env::var("PORTRAIT_OUT").expect("no PORTRAIT_OUT")).unwrap();
        let [head, all] = [true, false].map(|head| draw(Look(0).color(), head).pixels);
        let mut encoder = png::Encoder::new(out, 180, 360);
        encoder.set_color(png::ColorType::Rgba);
        encoder.write_header().unwrap().write_image_data(&[head, all].concat()).unwrap();
    }

    #[test]
    fn looks_are_kept_as_text() {
        for name in ["Ana", "Bo", "Cleo", "Dev", "Eli", "Fay", "Gus"] {
            let look = Look::of(name);
            assert_eq!(Look::parse(&look.to_string()), Some(look));
        }
        assert_eq!(Look::parse("10"), None, "there's no such colour");
        assert_eq!(Look::parse("0 1 2 1 9 1 5"), None, "from when there were outfits");
    }
}
