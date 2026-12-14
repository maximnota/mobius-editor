//! A Roblox place's images (decals and textures) as PNGs in the project, so the imported game
//! has them without Roblox. Uploaded images ("rbxassetid://123") are downloaded with Roblox's
//! Open Cloud asset delivery API, which needs an API key of the user's (the ROBLOX_API_KEY
//! environment variable, or ~/.mobius/roblox-api-key); built-in ones ("rbxasset://textures/...")
//! are read from Roblox Studio's install, if it's on this computer.
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::looks::{asset_id, obj_size};
use std::time::Duration;

const ASSETS_DIR: &str = "Roblox/Assets";

pub struct Assets<'a> {
    project: &'a Path,
    key: Option<String>,
    /// Content id -> the PNG's project path, or why there isn't one.
    done: HashMap<String, Result<String, String>>,
    agent: Option<ureq::Agent>,
    pub downloaded: usize,
    /// Images that needed the API key, when there isn't one.
    pub need_key: usize,
    pub failed: Vec<String>,
    /// Why Roblox refused the key, once it has: no more images are asked for then.
    pub refused: Option<String>,
    /// Images not asked for, after the key was refused.
    pub skipped: usize,
    pub meshes: usize,
    /// Unions' MeshData, by what their files are called.
    unions: HashMap<String, Result<Vec<u8>, String>>,
    pub sounds: usize,
    pub animations: usize,
    /// Told what's being downloaded, for the import's progress bar.
    pub progress: Option<std::sync::Arc<crate::roblox::Progress>>,
    /// Fetching for `image_if_any`: give up early on anything that isn't an image.
    probe: bool,
}

/// The user's Roblox Open Cloud API key, if they've given one.
pub fn api_key() -> Option<String> {
    if let Ok(key) = std::env::var("ROBLOX_API_KEY") {
        if !key.trim().is_empty() {
            return Some(key.trim().to_string());
        }
    }
    let key = std::fs::read_to_string(key_file()).ok()?;
    let key = key.trim();
    (!key.is_empty()).then(|| key.to_string())
}

/// Whether the key comes from the ROBLOX_API_KEY environment variable (which wins over the file).
pub fn key_from_environment() -> bool {
    std::env::var("ROBLOX_API_KEY").is_ok_and(|k| !k.trim().is_empty())
}

/// Saves the API key for later imports; an empty one removes it. Only the user can read the file.
pub fn save_api_key(key: &str) -> Result<(), String> {
    let path = key_file();
    let key = key.trim();
    if key.is_empty() {
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        };
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, key).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Where the API key is kept: in the user's home, never in a project (projects get shared).
pub fn key_file() -> PathBuf {
    crate::project::mobius_folder().join("roblox-api-key")
}

/// The shape a union (or the asset it names) carries, if it does.
pub fn union_data(instance: &rbx_dom_weak::Instance) -> Option<Vec<u8>> {
    use rbx_dom_weak::types::Variant;
    ["MeshData2", "MeshData"].iter().find_map(|wanted| {
        let (_, value) = instance.properties.iter().find(|(name, _)| name.as_str() == *wanted)?;
        let bytes: &[u8] = match value {
            Variant::SharedString(s) => s.data(),
            Variant::BinaryString(s) => s.as_ref(),
            _ => return None,
        };
        (!bytes.is_empty()).then(|| bytes.to_vec())
    })
}

impl<'a> Assets<'a> {
    pub fn new(project: &'a Path) -> Self {
        Self { project, key: api_key(), done: HashMap::new(), agent: None, downloaded: 0, animations: 0, need_key: 0, failed: Vec::new(), refused: None, skipped: 0, meshes: 0, unions: HashMap::new(), sounds: 0, progress: None, probe: false }
    }

    /// Whether there's a Roblox API key to download with.
    pub fn has_key(&self) -> bool {
        self.key.is_some()
    }

    /// The project path of the PNG for a content id ("rbxassetid://123", an asset URL, or
    /// "rbxasset://..."), downloading or copying it the first time.
    pub fn image(&mut self, content: &str) -> Option<String> {
        if let Some(done) = self.done.get(content) {
            return done.as_ref().ok().cloned();
        }
        let result = self.fetch_image(content);
        if let Err(e) = &result {
            if !e.is_empty() {
                self.failed.push(format!("{content}: {e}"));
            }
        }
        self.done.insert(content.to_string(), result.clone());
        result.ok()
    }

    /// `image` for an id that may not be an image at all (a sound, an animation, a mesh: scripts
    /// name all sorts): only its first bytes are looked at before it's fetched, and a miss
    /// isn't reported.
    pub fn image_if_any(&mut self, content: &str) -> Option<String> {
        if let Some(done) = self.done.get(content) {
            return done.as_ref().ok().cloned();
        }
        self.probe = true;
        let result = self.fetch_image(content);
        self.probe = false;
        self.done.insert(content.to_string(), result.clone());
        //scripts name sounds the same way: those are kept too
        if result.as_ref().is_err_and(|e| e == IS_SOUND) {
            self.sound(content);
        }
        result.ok()
    }

    /// An animation, as our own (see `animation::Clip`) in the project.
    pub fn animation(&mut self, content: &str) {
        let key = format!("animation {content}");
        if self.done.contains_key(&key) {
            return;
        }
        let result = self.fetch_animation(content);
        if let Err(e) = &result && !e.is_empty() {
            self.failed.push(format!("{content}: {e}"));
        }
        self.done.insert(key, result);
    }

    fn fetch_animation(&mut self, content: &str) -> Result<String, String> {
        let id = asset_id(content).ok_or("not a Roblox asset id")?;
        let name = format!("Roblox/Animations/{id}.json");
        if self.project.join(&name).exists() {
            return Ok(name);
        }
        self.may_download()?;
        let bytes = self.download(id)?;
        self.keep_animation(id, &bytes)
    }

    fn keep_animation(&mut self, id: u64, bytes: &[u8]) -> Result<String, String> {
        let clip = crate::roblox::clip_of(bytes)?;
        let name = format!("Roblox/Animations/{id}.json");
        self.write(&name, &serde_json::to_vec(&clip).map_err(|e| e.to_string())?)?;
        self.animations += 1;
        Ok(name)
    }

    /// A model on Roblox's website, as a model file: as it is there now, or else as it
    /// was the last time (its maker may change it, or take it away).
    pub fn model(&mut self, id: u64) -> Option<Vec<u8>> {
        let name = format!("Roblox/Models/{id}.rbxm");
        let kept = std::fs::read(self.project.join(&name)).ok();
        if kept.is_some() && (self.key.is_none() || self.refused.is_some()) {
            return kept;
        }
        match self.may_download().and_then(|_| self.download(id)).and_then(|bytes| self.write(&name, &bytes).map(|_| bytes)) {
            Ok(bytes) => Some(bytes),
            Err(e) => {
                if kept.is_none() && !e.is_empty() {
                    self.failed.push(format!("model {id}: {e}"));
                }
                kept
            }
        }
    }

    /// A mesh, as an .obj in the project scaled to a 1 x 1 x 1 box, and the mesh's real size.
    /// `bends`: there are Bones for it, so how it bends is wanted too.
    pub fn mesh(&mut self, content: &str, bends: bool) -> Option<(String, glam::Vec3)> {
        let key = format!("mesh {content}");
        if let Some(done) = self.done.get(&key) {
            return done.as_ref().ok().and_then(|p| Some((p.clone(), obj_size(&self.project.join(p))?)));
        }
        let result = self.fetch_mesh(content, bends);
        if let Err(e) = &result {
            if !e.is_empty() {
                self.failed.push(format!("{content}: {e}"));
            }
        }
        self.done.insert(key, result.clone().map(|(p, _)| p));
        result.ok()
    }

    fn fetch_mesh(&mut self, content: &str, bends: bool) -> Result<(String, glam::Vec3), String> {
        let id = asset_id(content).ok_or("not a Roblox asset id")?;
        let name = format!("Roblox/Meshes/{id}.obj");
        let skin = self.project.join(crate::bending::skin_path(&name));
        //(one that bends, kept by an older version: how it does is still to be had)
        let had = obj_size(&self.project.join(&name));
        let lacks = bends && !skin.exists();
        //(flat meshes saved by older versions have their rounding blown up: fetched again if they can be)
        if let Some(size) = had.filter(|s| s.min_element() >= crate::roblox_mesh::THINNEST && !lacks || self.key.is_none() || self.refused.is_some()) {
            return Ok((name, size));
        }
        self.may_download()?;
        let bytes = match (self.download(id), had) {
            (Ok(bytes), _) => bytes,
            (Err(_), Some(size)) => return Ok((name, size)),
            (Err(e), None) => return Err(e),
        };
        let mesh = crate::roblox_mesh::parse(&bytes)?;
        let (obj, size) = mesh.to_unit_obj();
        self.write(&name, obj.as_bytes())?;
        if let Some(skin) = mesh.skin() {
            self.write(&crate::bending::skin_path(&name), &rmp_serde::to_vec(&skin).map_err(|e| e.to_string())?)?;
        }
        self.meshes += 1;
        Ok((name, size))
    }

    /// A union's shape, as an .obj like `mesh`'s: from `data` (its MeshData, when the place has it)
    /// or the asset `content` names. Also its one colour; with more than one, the .obj has them.
    /// `plain`: its own colours don't show, so leave them out.
    pub fn union(&mut self, content: Option<&str>, data: Option<&[u8]>, plain: bool) -> Option<(String, Option<[u8; 3]>)> {
        let key = match data {
            Some(data) => {
                use std::hash::{DefaultHasher, Hash, Hasher};
                let mut hash = DefaultHasher::new();
                data.hash(&mut hash);
                format!("union-{:016x}", hash.finish())
            }
            None => format!("union-{}", asset_id(content?)?),
        };
        let bytes = match (self.unions.get(&key), data) {
            (Some(known), _) => known.clone(),
            (None, Some(data)) => Ok(data.to_vec()),
            (None, None) => self.fetch_union(content?, &key),
        };
        let made = bytes.clone().and_then(|bytes| {
            let union = crate::roblox_mesh::parse_union(&bytes)?;
            let color = union.color();
            let colorful = color.is_none() && !plain;
            let name = format!("Roblox/Meshes/{key}{}.obj", if colorful { "-colours" } else { "" });
            if !self.project.join(&name).exists() {
                let (obj, _) = if colorful { union.to_unit_obj() } else { union.mesh.to_unit_obj() };
                self.write(&name, obj.as_bytes())?;
                self.meshes += 1;
            }
            Ok((name, color))
        });
        if let (Err(e), false) = (&made, self.unions.contains_key(&key)) {
            if !e.is_empty() {
                self.failed.push(format!("{}: {e}", content.unwrap_or("a union")));
            }
        }
        self.unions.insert(key, bytes);
        made.ok()
    }

    /// A union asset's MeshData, kept in the project for the next import.
    fn fetch_union(&mut self, content: &str, key: &str) -> Result<Vec<u8>, String> {
        let name = format!("Roblox/Meshes/{key}.csg");
        if let Ok(bytes) = std::fs::read(self.project.join(&name)) {
            return Ok(bytes);
        }
        self.may_download()?;
        let file = self.download(asset_id(content).ok_or("not a Roblox asset id")?)?;
        //(a little model file holding one PartOperationAsset)
        let dom = rbx_binary::from_reader(&file[..]).map_err(|e| e.to_string())?;
        let data = dom.descendants().find_map(union_data).ok_or("the union has no shape in it")?;
        self.write(&name, &data)?;
        Ok(data)
    }

    /// A sound, as the .ogg or .mp3 file Roblox has, in the project.
    pub fn sound(&mut self, content: &str) -> Option<String> {
        let key = format!("sound {content}");
        if let Some(done) = self.done.get(&key) {
            return done.as_ref().ok().cloned();
        }
        let result = self.fetch_sound(content);
        if let Err(e) = &result {
            if !e.is_empty() {
                self.failed.push(format!("{content}: {e}"));
            }
        }
        self.done.insert(key, result.clone());
        result.ok()
    }

    fn fetch_sound(&mut self, content: &str) -> Result<String, String> {
        if let Some(builtin) = content.strip_prefix("rbxasset://") {
            let name = format!("Roblox/Sounds/builtin/{}", builtin.replace(['/', '\\'], "_"));
            if self.project.join(&name).exists() {
                return Ok(name);
            }
            let bytes = builtin_file(builtin)?;
            self.write(&name, &bytes)?;
            return Ok(name);
        }
        let id = asset_id(content).ok_or("not a Roblox asset id")?;
        for ext in ["ogg", "mp3", "wav"] {
            let name = format!("Roblox/Sounds/{id}.{ext}");
            if self.project.join(&name).exists() {
                return Ok(name);
            }
        }
        self.may_download()?;
        let bytes = self.download(id)?;
        let ext = sound_kind(&bytes).ok_or("isn't a sound Mobius can play")?;
        let name = format!("Roblox/Sounds/{id}.{ext}");
        self.write(&name, &bytes)?;
        self.sounds += 1;
        Ok(name)
    }

    /// Whether asking Roblox is worth it: an empty error (counted, reported once) if not.
    fn may_download(&mut self) -> Result<(), String> {
        if self.key.is_none() {
            self.need_key += 1;
            return Err(String::new());
        }
        if self.refused.is_some() {
            self.skipped += 1;
            return Err(String::new());
        }
        Ok(())
    }

    fn write(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        let path = self.project.join(name);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, bytes).map_err(|e| e.to_string())
    }

    fn fetch_image(&mut self, content: &str) -> Result<String, String> {
        if let Some(builtin) = content.strip_prefix("rbxasset://") {
            let name = format!("{ASSETS_DIR}/builtin/{}.png", Path::new(builtin).with_extension("").to_string_lossy().replace(['/', '\\'], "_"));
            if self.project.join(&name).exists() {
                return Ok(name);
            }
            let bytes = builtin_file(builtin)?;
            if bytes.starts_with(b"DDS ") {
                let (width, height, pixels) = crate::dds::decode(&bytes)?;
                crate::roblox_materials::save_png(&self.project.join(&name), &pixels, width, height)?;
            } else {
                self.save(&name, &bytes)?;
            }
            return Ok(name);
        }
        let id = asset_id(content).ok_or("not a Roblox asset id")?;
        let name = format!("{ASSETS_DIR}/{id}.png");
        if self.project.join(&name).exists() {
            return Ok(name);
        }
        if self.key.is_none() {
            if !self.probe {
                self.need_key += 1;
            }
            return Err(String::new());
        }
        if self.refused.is_some() {
            if !self.probe {
                self.skipped += 1;
            }
            return Err(String::new());
        }
        let mut bytes = self.download(id)?;
        //a Decal asset is a little file naming its image: follow it once
        if !is_png(&bytes) && !is_jpeg(&bytes) {
            //(scripts name their animations the same way as images)
            if self.probe && self.keep_animation(id, &bytes).is_ok() {
                return Err("an animation".into());
            }
            let text = String::from_utf8_lossy(&bytes);
            let inner = text.find("<url>").and_then(|start| asset_id(&text[start + 5..]))
                .or_else(|| text.find("rbxassetid://").and_then(|start| asset_id(&text[start..])))
                .ok_or("isn't an image")?;
            bytes = self.download(inner)?;
        }
        self.save(&name, &bytes)?;
        self.downloaded += 1;
        Ok(name)
    }

    fn download(&mut self, id: u64) -> Result<Vec<u8>, String> {
        if let Some(p) = &self.progress {
            let got = self.downloaded + self.meshes + self.sounds;
            p.say(format!("Downloading asset {id} from Roblox ({got} downloaded so far)"));
        }
        let key = self.key.clone().unwrap_or_default();
        let agent = self.agent.get_or_insert_with(|| {
            ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(20))).build().into()
        });
        let url = format!("https://apis.roblox.com/asset-delivery-api/v1/assetId/{id}");
        let reply = agent.get(&url).header("x-api-key", &key).config().http_status_as_error(false).build().call().map_err(|e| e.to_string())?;
        let status = reply.status().as_u16();
        if status != 200 {
            //Roblox says why in {"errors": [{"message": ...}]}
            let body = reply.into_body().read_to_string().unwrap_or_default();
            let message = serde_json::from_str::<serde_json::Value>(&body).ok()
                .and_then(|j| j.pointer("/errors/0/message").and_then(|m| m.as_str()).map(str::to_string))
                .unwrap_or(body);
            return Err(match status {
                401 => {
                    self.refused = Some("Roblox didn't accept the API key: check it was copied whole and hasn't expired or been deleted".into());
                    String::new()
                }
                403 if message.contains("Scope") => {
                    self.refused = Some(
                        "The Roblox API key doesn't have the permission to download assets: on the Creator Dashboard, edit the key \
                         and add the \"legacy-asset\" API system with the \"manage\" operation (legacy-asset:manage)"
                            .into(),
                    );
                    String::new()
                }
                403 => format!("Roblox won't share it with this key ({message})"),
                404 => "Roblox has no such asset".into(),
                429 => "Roblox says too many downloads at once; import again in a minute".into(),
                _ => format!("Roblox answered {status}: {message}"),
            });
        }
        let text = reply.into_body().read_to_string().map_err(|e| e.to_string())?;
        let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        let location = json.get("location").and_then(|l| l.as_str()).ok_or("Roblox didn't say where the file is")?.to_string();
        if self.probe {
            //the first bytes say what it is: images and decals (a little XML file) go on
            //(some files come gzipped: a bigger piece, of which what unzips is enough)
            let mut head = agent.get(&location).header("Range", "bytes=0-4095").call().map_err(|e| e.to_string())?;
            let whole = head.headers().get("content-range").and_then(|r| r.to_str().ok()).and_then(|r| r.rsplit('/').next()?.parse::<u64>().ok()).is_some_and(|n| n <= 4096);
            let mut start = Vec::new();
            {
                use std::io::Read;
                let mut reader = head.body_mut().with_config().limit(64 * 1024).reader();
                let mut chunk = [0u8; 1024];
                while start.len() < 64 {
                    match reader.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => start.extend_from_slice(&chunk[..n]),
                    }
                }
            }
            let text = String::from_utf8_lossy(&start[..start.len().min(64)]).to_lowercase();
            if sound_kind(&start).is_some() {
                return Err(IS_SOUND.into());
            }
            if !(is_png(&start) || is_jpeg(&start) || text.contains("<roblox")) {
                return Err("not an image".into());
            }
            if whole && start.len() < 64 {
                return Ok(start); //that was all of it
            }
        }
        let mut reply = agent.get(&location).call().map_err(|e| e.to_string())?;
        reply.body_mut().with_config().limit(32 * 1024 * 1024).read_to_vec().map_err(|e| e.to_string())
    }

    /// Writes an image into the project as PNG (converting a JPEG).
    fn save(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        let path = self.project.join(name);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        if is_png(bytes) {
            return std::fs::write(&path, bytes).map_err(|e| e.to_string());
        }
        if !is_jpeg(bytes) {
            return Err("isn't a PNG or JPEG image".into());
        }
        let options = zune_jpeg::zune_core::options::DecoderOptions::default()
            .jpeg_set_out_colorspace(zune_jpeg::zune_core::colorspace::ColorSpace::RGBA);
        let mut decoder = zune_jpeg::JpegDecoder::new_with_options(bytes, options);
        let pixels = decoder.decode().map_err(|e| format!("{e:?}"))?;
        let (width, height) = decoder.dimensions().ok_or("JPEG without a size")?;
        let file = std::fs::File::create(&path).map_err(|e| e.to_string())?;
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width as u32, height as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        writer.write_image_data(&pixels).map_err(|e| e.to_string())
    }
}

/// A mesh's picture laid over the part's colour, as Roblox shows it (the colour fills where the
/// picture is see-through): a new PNG next to it, or the picture itself if it's solid.
pub fn over_color(project: &Path, image: &str, color: glam::Vec3) -> Result<String, String> {
    let to_byte = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
    let rgb = [to_byte(color.x), to_byte(color.y), to_byte(color.z)];
    let stem = image.strip_suffix(".png").unwrap_or(image);
    let name = format!("{stem}_{:02x}{:02x}{:02x}.png", rgb[0], rgb[1], rgb[2]);
    if project.join(&name).exists() {
        return Ok(name);
    }
    let file = std::fs::File::open(project.join(image)).map_err(|e| e.to_string())?;
    let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let mut buffer = vec![0; reader.output_buffer_size().ok_or("image too big")?];
    let info = reader.next_frame(&mut buffer).map_err(|e| e.to_string())?;
    let channels = info.color_type.samples();
    if channels != 2 && channels != 4 {
        return Ok(image.to_string());
    }
    let pixels = &buffer[..info.buffer_size()];
    if pixels.chunks_exact(channels).all(|p| p[channels - 1] == 255) {
        return Ok(image.to_string());
    }
    let mut out = Vec::with_capacity(pixels.len() / channels * 3);
    for p in pixels.chunks_exact(channels) {
        let a = p[channels - 1] as u32;
        let source = if channels == 2 { [p[0]; 3] } else { [p[0], p[1], p[2]] };
        for k in 0..3 {
            out.push(((source[k] as u32 * a + rgb[k] as u32 * (255 - a) + 127) / 255) as u8);
        }
    }
    let file = std::fs::File::create(project.join(&name)).map_err(|e| e.to_string())?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), info.width, info.height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(&out).map_err(|e| e.to_string())?;
    Ok(name)
}

/// A picture with no see-through parts, in its own colours: a new PNG next to it, or the picture
/// itself if it's solid already.
pub fn solid(project: &Path, image: &str) -> Result<String, String> {
    let name = format!("{}_solid.png", image.strip_suffix(".png").unwrap_or(image));
    if !project.join(&name).exists() {
        let bytes = std::fs::read(project.join(image)).map_err(|e| e.to_string())?;
        let (w, h, mut pixels) = crate::roblox_materials::decode_rgba(&bytes)?;
        if pixels.chunks_exact(4).all(|p| p[3] == 255) {
            return Ok(image.to_string());
        }
        pixels.chunks_exact_mut(4).for_each(|p| p[3] = 255);
        crate::roblox_materials::save_png(&project.join(&name), &pixels, w, h)?;
    }
    Ok(name)
}

/// A metalness picture with its values as the engine reads them: Roblox's are brightened like a
/// photo's colours (sRGB), so half-grey asphalt is only a little metal. A new PNG next to it.
pub fn metalness(project: &Path, image: &str) -> Result<String, String> {
    let name = format!("{}_metal.png", image.strip_suffix(".png").unwrap_or(image));
    if !project.join(&name).exists() {
        let bytes = std::fs::read(project.join(image)).map_err(|e| e.to_string())?;
        let (w, h, mut pixels) = crate::roblox_materials::decode_rgba(&bytes)?;
        for p in pixels.chunks_exact_mut(4) {
            let metal = ((p[0] as f32 / 255.0).powf(2.2) * 255.0).round() as u8;
            p[..3].fill(metal);
        }
        crate::roblox_materials::save_png(&project.join(&name), &pixels, w, h)?;
    }
    Ok(name)
}

/// What `fetch_image` says, probing, of a sound.
const IS_SOUND: &str = "a sound";

/// What its file name should end in, if it's a sound.
fn sound_kind(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [b'O', b'g', b'g', b'S', ..] => Some("ogg"),
        [b'R', b'I', b'F', b'F', ..] => Some("wav"),
        [b'I', b'D', b'3', ..] => Some("mp3"),
        [0xFF, second, ..] if second & 0xE0 == 0xE0 => Some("mp3"),
        _ => None,
    }
}

fn is_png(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x89, b'P', b'N', b'G'])
}

fn is_jpeg(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xFF, 0xD8])
}

/// A file that comes with Roblox Studio (what rbxasset:// names), if Studio is on this computer.
fn builtin_file(name: &str) -> Result<Vec<u8>, String> {
    let file = crate::roblox_fonts::studio_content().into_iter().map(|dir| dir.join(name)).find(|p| p.exists());
    std::fs::read(file.ok_or("not found in a Roblox Studio install on this computer")?).map_err(|e| e.to_string())
}
