//! Roblox's fonts for GUI text. A Roblox font is a family ("rbxasset://fonts/families/FredokaOne.json")
//! and a weight; the font files come with Roblox Studio. The ones a game uses are copied into its
//! project (Roblox/Fonts), so it has them without Studio. Gotham, which Roblox no longer ships,
//! becomes Montserrat, as it does in Roblox.
use std::path::{Path, PathBuf};

const FONTS_DIR: &str = "Roblox/Fonts";

/// The font file names (newest Roblox names first) that can stand for this family and weight.
fn candidates(family: &str, weight: u16, italic: bool) -> Vec<String> {
    let name = family
        .trim_start_matches("rbxasset://fonts/families/")
        .trim_end_matches(".json");
    //Enum.Font names (Font.fromEnum) carry their weight in the name: GothamBold, SourceSansSemibold...
    let (base, weight) = [("Black", 900), ("ExtraBold", 800), ("Bold", 700), ("Semibold", 600), ("SemiBold", 600), ("Medium", 500), ("Light", 300)]
        .iter()
        .find_map(|(suffix, w)| name.strip_suffix(suffix).filter(|b| !b.is_empty()).map(|b| (b, (*w).max(weight))))
        .unwrap_or((name, weight));
    let family = match base {
        "Gotham" | "GothamSSm" | "BuilderSans" | "BuilderExtended" | "Montserrat" => "Montserrat",
        "SourceSans" | "SourceSansPro" | "Legacy" | "Fantasy" | "Garamond" | "Antique" | "Code" => "SourceSansPro",
        "Arial" | "LegacyArial" | "Arimo" | "LegacyArimo" => "Arimo",
        "Cartoon" | "ComicNeueAngular" | "ComicNeue" => "ComicNeue-Angular",
        "Highway" | "HighwayGothic" => "HWYGOTH",
        "SciFi" | "Zekton" => "zekton_rg",
        "Arcade" | "PressStart2P" => "PressStart2P",
        "Roboto" | "RobotoCondensed" | "RobotoMono" => base,
        other => other,
    };
    let styles: &[&str] = match (family, weight, italic) {
        ("Montserrat", 800..=1000, _) => &["Black", "Bold"],
        ("Montserrat", 600..=799, _) => &["Bold"],
        ("Montserrat", 500..=599, _) => &["Medium", "Regular"],
        ("SourceSansPro", _, true) => &["It", "Regular"],
        ("SourceSansPro", 600..=699, _) => &["Semibold", "Bold"],
        ("SourceSansPro", 700..=1000, _) => &["Bold"],
        ("SourceSansPro", 0..=350, _) => &["Light", "Regular"],
        (_, _, true) => &["Italic", "Regular"],
        (_, 600..=1000, _) => &["Bold", "Regular"],
        _ => &["Regular"],
    };
    let mut out: Vec<String> = styles.iter().flat_map(|s| [format!("{family}-{s}.ttf"), format!("{family}-{s}.otf")]).collect();
    out.push(format!("{family}.ttf"));
    out.push(format!("{family}-Bold.ttf")); //ComicNeue-Angular comes only bold
    out
}

/// Roblox Studio's font folder on this computer, if Studio is installed.
/// Copies Roblox Studio's emoji font into the project (for emoji in GUI text), if it's here.
pub fn copy_emoji_font(project: &Path) {
    let to = crate::emoji::font_path(project);
    if to.exists() {
        return;
    }
    if let Some(from) = studio_fonts().map(|d| d.join("TwemojiMozilla.ttf")).filter(|p| p.exists()) {
        if let Some(dir) = to.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::copy(from, to);
    }
}

/// Where Roblox Studio installs on this computer keep what comes with them.
pub fn studio_content() -> Vec<PathBuf> {
    let app = "Applications/RobloxStudio.app/Contents/Resources/content";
    let mut dirs = vec![Path::new("/").join(app), crate::project::home().join(app)];
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        if let Ok(versions) = std::fs::read_dir(Path::new(&local).join("Roblox").join("Versions")) {
            dirs.extend(versions.flatten().map(|v| v.path().join("content")));
        }
    }
    dirs.retain(|d| d.is_dir());
    dirs
}

fn studio_fonts() -> Option<PathBuf> {
    studio_content().into_iter().map(|d| d.join("fonts")).find(|d| d.is_dir())
}

/// The font file for a Roblox font: the project's copy, else Studio's (copied into the project
/// then, when there is one). None: use the default font.
pub fn resolve(project: &Path, family: &str, weight: u16, italic: bool) -> Option<PathBuf> {
    let names = candidates(family, weight, italic);
    if let Some(found) = names.iter().map(|n| project.join(FONTS_DIR).join(n)).find(|p| p.is_file()) {
        return Some(found);
    }
    let studio = studio_fonts()?;
    let (name, source) = names.iter().map(|n| (n, studio.join(n))).find(|(_, p)| p.is_file())?;
    let copy = project.join(FONTS_DIR).join(name);
    let copied = std::fs::create_dir_all(copy.parent()?).and_then(|_| std::fs::copy(&source, &copy));
    Some(if copied.is_ok() { copy } else { source })
}

/// Copies a family's font into the project, if Studio has it (at import).
pub fn copy_into(project: &Path, family: &str, weight: u16) {
    let _ = resolve(project, family, weight, false);
}

#[cfg(test)]
mod tests {
    use super::candidates;

    #[test]
    fn names() {
        assert_eq!(candidates("rbxasset://fonts/families/FredokaOne.json", 400, false)[0], "FredokaOne-Regular.ttf");
        assert_eq!(candidates("rbxasset://fonts/families/GothamSSm.json", 700, false)[0], "Montserrat-Bold.ttf");
        assert_eq!(candidates("GothamBlack", 400, false)[0], "Montserrat-Black.ttf");
        assert_eq!(candidates("SourceSansSemibold", 400, false)[0], "SourceSansPro-Semibold.ttf");
    }
}
