//! Roblox's mesh files (what a MeshPart's MeshId or a SpecialMesh's file names), read into
//! triangles and written into the project as .obj files the engine loads.
//!
//! Every version Roblox has used is read: 1.0x (text), 2.00, 3.0x, 4.0x, 5.00, and the chunked
//! 6.00 and 7.00, whose geometry may be Draco-compressed. Only the most detailed level of
//! detail is kept. Bones and what they hold make a `Skin`; facial animation is left out.
use glam::{Mat3, Quat, Vec2, Vec3};

use crate::bending::{Bone, Skin};

/// The least a mesh measures along any side, in studs.
pub const THINNEST: f32 = 0.001;

#[derive(Default, Debug)]
pub struct Mesh {
    pub positions: Vec<Vec3>,
    pub normals: Vec<Vec3>,
    /// As Roblox has them: (0, 0) is the image's top left.
    pub uvs: Vec<Vec2>,
    pub indices: Vec<u32>,
    /// Its bones (where they are in the mesh), and which hold each vertex and how much.
    pub bones: Vec<Bone>,
    pub ties: Vec<([u16; 4], [u8; 4])>,
}

impl Mesh {
    /// How it bends, if it does.
    pub fn skin(&self) -> Option<Skin> {
        if self.bones.is_empty() || self.ties.len() != self.positions.len() || self.normals.len() != self.positions.len() {
            return None;
        }
        let (low, high) = self.bounds();
        let size = (high - low).max(Vec3::splat(THINNEST));
        let middle = (low + high) / 2.0;
        let corners = self.positions.iter().zip(&self.normals).enumerate().map(|(i, (p, n))| {
            let uv = self.uvs.get(i).copied().unwrap_or_default();
            (((*p - middle) / size).to_array(), (*n * size).normalize_or(Vec3::Y).to_array(), [uv.x, 1.0 - uv.y])
        });
        let bones = self.bones.iter().map(|b| Bone { at: b.at - middle, ..b.clone() });
        Some(Skin { size, corners: corners.collect(), indices: self.indices.clone(), bones: bones.collect(), ties: self.ties.clone() })
    }

    /// The smallest and largest corner of what the triangles use.
    pub fn bounds(&self) -> (Vec3, Vec3) {
        let mut low = Vec3::splat(f32::MAX);
        let mut high = Vec3::splat(f32::MIN);
        for &i in &self.indices {
            let p = self.positions[i as usize];
            low = low.min(p);
            high = high.max(p);
        }
        if low.x > high.x { (Vec3::ZERO, Vec3::ZERO) } else { (low, high) }
    }

    /// The mesh as .obj text, moved and scaled so its box is 1 x 1 x 1 around the middle (as a
    /// MeshPart fills its Size). Gives back the box's size before that.
    pub fn to_unit_obj(&self) -> (String, Vec3) {
        self.unit_obj(&[])
    }

    /// `to_unit_obj` with a colour for each vertex (or none).
    fn unit_obj(&self, colors: &[[u8; 3]]) -> (String, Vec3) {
        let (low, high) = self.bounds();
        //(a flat mesh is flat only to within rounding: stretched up to full height, that would
        //point its triangles every which way. Roblox's parts are never thinner than this either)
        let size = (high - low).max(Vec3::splat(THINNEST));
        let middle = (low + high) / 2.0;
        let scale = size.recip();
        let mut out = String::with_capacity(self.positions.len() * 80 + self.indices.len() * 12);
        use std::fmt::Write;
        let _ = writeln!(out, "# from a Roblox mesh, size {} {} {}", size.x, size.y, size.z);
        for (i, p) in self.positions.iter().enumerate() {
            let p = (*p - middle) * scale;
            let _ = write!(out, "v {} {} {}", p.x, p.y, p.z);
            if let Some(c) = colors.get(i) {
                let [r, g, b] = c.map(|c| c as f32 / 255.0);
                let _ = write!(out, " {r} {g} {b}");
            }
            out.push('\n');
        }
        for n in &self.normals {
            //normals squash the opposite way to positions
            let n = (*n / scale).normalize_or_zero();
            let _ = writeln!(out, "vn {} {} {}", n.x, n.y, n.z);
        }
        for t in &self.uvs {
            //.obj counts v up from the bottom
            let _ = writeln!(out, "vt {} {}", t.x, 1.0 - t.y);
        }
        let has_normals = self.normals.len() == self.positions.len();
        let has_uvs = self.uvs.len() == self.positions.len();
        for face in self.indices.chunks_exact(3) {
            out.push('f');
            for &i in face {
                let i = i + 1;
                let _ = match (has_uvs, has_normals) {
                    (true, true) => write!(out, " {i}/{i}/{i}"),
                    (true, false) => write!(out, " {i}/{i}"),
                    (false, true) => write!(out, " {i}//{i}"),
                    (false, false) => write!(out, " {i}"),
                };
            }
            out.push('\n');
        }
        (out, size)
    }

    fn check(self) -> Result<Mesh, String> {
        let count = self.positions.len() as u32;
        if self.indices.is_empty() {
            return Err("the mesh has no triangles".into());
        }
        if self.indices.iter().any(|&i| i >= count) {
            return Err("the mesh's triangles name vertices it doesn't have".into());
        }
        Ok(self)
    }
}

/// A union's shape (Roblox's CSG: UnionOperation, IntersectOperation), and the colour each
/// vertex has from the part its face came from. They show unless the union's UsePartColor is on.
pub struct Union {
    pub mesh: Mesh,
    pub colors: Vec<[u8; 3]>,
}

impl Union {
    /// Its one colour, if it has only one.
    pub fn color(&self) -> Option<[u8; 3]> {
        let first = *self.colors.first()?;
        self.colors.iter().all(|c| *c == first).then_some(first)
    }

    /// As `Mesh::to_unit_obj`, with its colours.
    pub fn to_unit_obj(&self) -> (String, Vec3) {
        self.mesh.unit_obj(&self.colors)
    }
}

/// What a union's MeshData is scrambled with, over and over.
const CSG_KEY: [u8; 31] = [86, 46, 110, 88, 49, 32, 48, 4, 52, 105, 12, 119, 12, 1, 94, 0, 26, 96, 55, 105, 29, 82, 43, 7, 79, 36, 89, 101, 83, 4, 122];

/// Reads a union's MeshData: "CSGMDL" and a version (scrambled), then
/// - version 5 (only that start is scrambled): each thing with how many there are before it
///   (16 bits): positions, normals (16 bits an axis, after their size in bytes), colours, which
///   side each is on, uvs, tangents (as normals); then the triangles' corners as steps from
///   the one before, and where each level of detail starts.
/// - versions 2 and 4 (all scrambled): a hash and salt, then vertices of 84 bytes and their
///   triangles; 4 ends with its levels of detail.
pub fn parse_union(bytes: &[u8]) -> Result<Union, String> {
    let clear: Vec<u8> = bytes.iter().zip(CSG_KEY.iter().cycle()).map(|(b, k)| b ^ k).collect();
    if !clear.starts_with(b"CSGMDL") || clear.len() < 10 {
        return Err("isn't a Roblox union".into());
    }
    let version = u32::from_le_bytes(clear[6..10].try_into().unwrap());
    let mut mesh = Mesh::default();
    let mut colors = Vec::new();
    let mut lods: Vec<u32> = Vec::new();
    match version {
        2 | 4 => {
            let r = &mut Reader::new(&clear[10..]);
            r.skip(32)?;
            let (count, size) = (r.u32()? as usize, r.u32()? as usize);
            if size < 48 {
                return Err(format!("the union's vertices are {size} bytes"));
            }
            for _ in 0..count {
                let v = &mut Reader::new(r.take(size)?);
                mesh.positions.push(v.vec3()?);
                mesh.normals.push(v.vec3()?);
                colors.push([v.u8()?, v.u8()?, v.u8()?]);
                //(the colour's alpha, then which side it's on)
                v.skip(5)?;
                mesh.uvs.push(Vec2::new(v.f32()?, v.f32()?));
            }
            for _ in 0..r.u32()? {
                mesh.indices.push(r.u32()?);
            }
            if version == 4 {
                for _ in 0..r.u32()? {
                    lods.push(r.u32()?);
                }
            }
        }
        5 => {
            let r = &mut Reader::new(&bytes[10..]);
            let count = r.u16()? as usize;
            for _ in 0..count {
                mesh.positions.push(r.vec3()?);
            }
            let same = |n: u16| if n as usize == count { Ok(()) } else { Err(format!("the union has {count} vertices but {n} of something each has")) };
            same(r.u16()?)?;
            r.skip(4)?;
            for _ in 0..count {
                let mut axis = || Ok::<f32, String>(r.u16()? as f32 / 32767.0 - 1.0);
                mesh.normals.push(Vec3::new(axis()?, axis()?, axis()?));
            }
            same(r.u16()?)?;
            for _ in 0..count {
                colors.push([r.u8()?, r.u8()?, r.u8()?]);
                r.skip(1)?;
            }
            same(r.u16()?)?;
            r.skip(count)?;
            same(r.u16()?)?;
            for _ in 0..count {
                mesh.uvs.push(Vec2::new(r.f32()?, r.f32()?));
            }
            same(r.u16()?)?;
            let size = r.u32()? as usize;
            r.skip(size)?;
            let (corners, size) = (r.u32()? as usize, r.u32()? as usize);
            let steps = &mut Reader::new(r.take(size)?);
            let mut at = 0i32;
            for _ in 0..corners {
                //one byte for small steps; a set top bit means three, big end first
                let first = steps.u8()? as i32;
                at += if first & 0x80 == 0 {
                    (first << 25) >> 25
                } else {
                    let wide = (first & 0x7f) << 16 | (steps.u8()? as i32) << 8 | steps.u8()? as i32;
                    (wide << 9) >> 9
                };
                mesh.indices.push(u32::try_from(at).map_err(|_| "the union's triangles name vertices it doesn't have")?);
            }
            for _ in 0..r.u8()? {
                lods.push(r.u32()?);
            }
        }
        other => return Err(format!("Roblox union version {other} isn't known")),
    }
    //(counted in corners, not triangles as in meshes)
    for lod in &mut lods {
        *lod /= 3;
    }
    first_lod(&mut mesh, &lods);
    Ok(Union { mesh: mesh.check()?, colors })
}

/// Reads a mesh file.
pub fn parse(bytes: &[u8]) -> Result<Mesh, String> {
    let line_end = bytes.iter().take(32).position(|&b| b == b'\n').ok_or("isn't a Roblox mesh")?;
    let first = String::from_utf8_lossy(&bytes[..line_end]).trim().to_string();
    let version = first.strip_prefix("version ").ok_or("isn't a Roblox mesh")?;
    let body = &bytes[line_end + 1..];
    let mesh = match version {
        "1.00" | "1.01" => text(body, version == "1.00")?,
        "2.00" => v2(body)?,
        v if v.starts_with("3.") => v3(body)?,
        v if v.starts_with("4.") || v.starts_with("5.") => v4(body)?,
        v if v.starts_with("6.") || v.starts_with("7.") => chunked(body)?,
        other => return Err(format!("Roblox mesh version {other} isn't known")),
    };
    mesh.check()
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.at.checked_add(n).filter(|&e| e <= self.bytes.len()).ok_or("the mesh file is cut short")?;
        let out = &self.bytes[self.at..end];
        self.at = end;
        Ok(out)
    }
    fn skip(&mut self, n: usize) -> Result<(), String> {
        self.take(n).map(|_| ())
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn f32(&mut self) -> Result<f32, String> {
        Ok(f32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn vec3(&mut self) -> Result<Vec3, String> {
        Ok(Vec3::new(self.f32()?, self.f32()?, self.f32()?))
    }
}

/// Version 1: "[x,y,z][nx,ny,nz][u,v,w]" for every corner of every triangle.
fn text(body: &[u8], halved: bool) -> Result<Mesh, String> {
    let text = String::from_utf8_lossy(body);
    let mut lines = text.lines();
    let faces: usize = lines.next().unwrap_or("").trim().parse().map_err(|_| "the mesh file has no triangle count")?;
    let numbers: Vec<f32> = lines
        .flat_map(|l| l.split(|c: char| c == '[' || c == ']' || c == ','))
        .filter_map(|s| s.trim().parse().ok())
        .collect();
    let corners = (numbers.len() / 9).min(faces * 3);
    let mut mesh = Mesh::default();
    let scale = if halved { 0.5 } else { 1.0 };
    for c in numbers.chunks_exact(9).take(corners) {
        mesh.positions.push(Vec3::new(c[0], c[1], c[2]) * scale);
        mesh.normals.push(Vec3::new(c[3], c[4], c[5]));
        //version 1 counts v up from the bottom
        mesh.uvs.push(Vec2::new(c[6], 1.0 - c[7]));
    }
    mesh.indices = (0..corners as u32 - corners as u32 % 3).collect();
    Ok(mesh)
}

/// Vertices of `size` bytes: position, normal, uv (two or three floats), maybe colour after.
fn vertices(r: &mut Reader, count: usize, size: usize, mesh: &mut Mesh) -> Result<(), String> {
    if size < 32 {
        return Err(format!("mesh vertices of {size} bytes aren't known"));
    }
    for _ in 0..count {
        let start = r.at;
        mesh.positions.push(r.vec3()?);
        mesh.normals.push(r.vec3()?);
        mesh.uvs.push(Vec2::new(r.f32()?, r.f32()?));
        r.at = start;
        r.skip(size)?;
    }
    Ok(())
}

fn faces(r: &mut Reader, count: usize, mesh: &mut Mesh) -> Result<(), String> {
    mesh.indices.reserve(count * 3);
    for _ in 0..count * 3 {
        mesh.indices.push(r.u32()?);
    }
    Ok(())
}

/// Keeps only the triangles of the first (most detailed) level of detail.
fn first_lod(mesh: &mut Mesh, lods: &[u32]) {
    if lods.len() >= 2 {
        let (start, end) = (lods[0] as usize, lods[1] as usize);
        if start < end && end * 3 <= mesh.indices.len() {
            mesh.indices = mesh.indices[start * 3..end * 3].to_vec();
        }
    }
}

fn v2(body: &[u8]) -> Result<Mesh, String> {
    let mut r = Reader::new(body);
    let header = r.u16()? as usize;
    let vertex = r.u8()? as usize;
    let _face = r.u8()?;
    let (nv, nf) = (r.u32()? as usize, r.u32()? as usize);
    r.at = header;
    let mut mesh = Mesh::default();
    vertices(&mut r, nv, vertex, &mut mesh)?;
    faces(&mut r, nf, &mut mesh)?;
    Ok(mesh)
}

fn v3(body: &[u8]) -> Result<Mesh, String> {
    let mut r = Reader::new(body);
    let header = r.u16()? as usize;
    let vertex = r.u8()? as usize;
    let _face = r.u8()?;
    let _lod_size = r.u16()?;
    let lod_count = r.u16()? as usize;
    let (nv, nf) = (r.u32()? as usize, r.u32()? as usize);
    r.at = header;
    let mut mesh = Mesh::default();
    vertices(&mut r, nv, vertex, &mut mesh)?;
    faces(&mut r, nf, &mut mesh)?;
    let lods = (0..lod_count).map(|_| r.u32()).collect::<Result<Vec<_>, _>>()?;
    first_lod(&mut mesh, &lods);
    Ok(mesh)
}

/// Which bones hold each vertex: four, and how much each does.
fn ties(r: &mut Reader, count: usize) -> Result<Vec<([u16; 4], [u8; 4])>, String> {
    (0..count).map(|_| {
        let b: [u8; 8] = r.take(8)?.try_into().map_err(|_| "the mesh file is cut short")?;
        Ok(([b[0], b[1], b[2], b[3]].map(u16::from), [b[4], b[5], b[6], b[7]]))
    }).collect()
}

/// Bones: where each one's name starts among the names, the one it's on, and its place.
fn bones(r: &mut Reader, count: usize) -> Result<Vec<(usize, Bone)>, String> {
    (0..count).map(|i| {
        let name = r.u32()? as usize;
        let parent = r.u16()?;
        r.skip(2 + 4)?; //(for lower detail)
        let rows = [r.vec3()?, r.vec3()?, r.vec3()?];
        let turn = Quat::from_mat3(&Mat3::from_cols(rows[0], rows[1], rows[2]).transpose()).normalize();
        let parent = (parent != u16::MAX && (parent as usize) < i).then_some(parent);
        Ok((name, Bone { name: String::new(), parent, at: r.vec3()?, turn }))
    }).collect()
}

/// Names the bones, and makes the ties name them: each piece of a mesh has a list of up to 26
/// bones, which its vertices' ties count in.
fn bind(mesh: &mut Mesh, found: Vec<(usize, Bone)>, names: &[u8], r: &mut Reader, pieces: usize) -> Result<(), String> {
    mesh.bones = found.into_iter().map(|(at, bone)| {
        let name = names.get(at..).unwrap_or_default().split(|b| *b == 0).next().unwrap_or_default();
        Bone { name: String::from_utf8_lossy(name).into(), ..bone }
    }).collect();
    let last = mesh.bones.len().saturating_sub(1) as u16;
    for _ in 0..pieces {
        r.skip(8)?; //(its triangles)
        let (start, count) = (r.u32()? as usize, r.u32()? as usize);
        let _bones = r.u32()?;
        let list = (0..26).map(|_| r.u16()).collect::<Result<Vec<_>, _>>()?;
        for (bones, weights) in mesh.ties.iter_mut().skip(start).take(count) {
            for (bone, weight) in bones.iter_mut().zip(weights) {
                let named = list.get(*bone as usize).copied().unwrap_or(0);
                (*bone, *weight) = if named > last { (0, 0) } else { (named, *weight) };
            }
        }
    }
    Ok(())
}

/// Versions 4 and 5, which add bones (and 5, facial animation) after the geometry.
fn v4(body: &[u8]) -> Result<Mesh, String> {
    let mut r = Reader::new(body);
    let header = r.u16()? as usize;
    let _lod_type = r.u16()?;
    let (nv, nf) = (r.u32()? as usize, r.u32()? as usize);
    let lod_count = r.u16()? as usize;
    let bone_count = r.u16()? as usize;
    let (names, pieces) = (r.u32()? as usize, r.u16()? as usize);
    r.at = header;
    let mut mesh = Mesh::default();
    vertices(&mut r, nv, 40, &mut mesh)?;
    if bone_count > 0 {
        mesh.ties = ties(&mut r, nv)?;
    }
    faces(&mut r, nf, &mut mesh)?;
    let lods = (0..lod_count).map(|_| r.u32()).collect::<Result<Vec<_>, _>>()?;
    first_lod(&mut mesh, &lods);
    if bone_count > 0 {
        let found = bones(&mut r, bone_count)?;
        let names = r.take(names)?;
        bind(&mut mesh, found, names, &mut r, pieces)?;
    }
    Ok(mesh)
}

/// Versions 6 and 7: named chunks, of which COREMESH has the geometry and LODS the levels.
fn chunked(body: &[u8]) -> Result<Mesh, String> {
    let mut r = Reader::new(body);
    let mut mesh = None;
    let mut lods = Vec::new();
    let mut skinning = None;
    while r.at + 16 <= body.len() {
        let name = r.take(8)?;
        let version = r.u32()?;
        let size = r.u32()? as usize;
        let chunk = r.take(size)?;
        match (name, version) {
            (b"COREMESH", 1) => {
                let mut c = Reader::new(chunk);
                let nv = c.u32()? as usize;
                let mut m = Mesh::default();
                vertices(&mut c, nv, 40, &mut m)?;
                let nf = c.u32()? as usize;
                faces(&mut c, nf, &mut m)?;
                mesh = Some(m);
            }
            (b"COREMESH", 2) => {
                let mut c = Reader::new(chunk);
                let n = c.u32()? as usize;
                mesh = Some(draco(c.take(n)?)?);
            }
            (b"COREMESH", v) => return Err(format!("Roblox mesh geometry version {v} isn't known")),
            (b"SKINNING", _) => skinning = Some(chunk),
            (lods_chunk, _) if lods_chunk.starts_with(b"LODS") => {
                let mut c = Reader::new(chunk);
                let _lod_type = c.u16()?;
                let _high_quality = c.u8()?;
                let count = c.u32()? as usize;
                lods = (0..count).map(|_| c.u32()).collect::<Result<Vec<_>, _>>()?;
            }
            _ => {}
        }
    }
    let mut mesh = mesh.ok_or("the mesh file has no geometry")?;
    first_lod(&mut mesh, &lods);
    if let Some(chunk) = skinning {
        let mut c = Reader::new(chunk);
        let count = c.u32()? as usize;
        mesh.ties = ties(&mut c, count)?;
        let count = c.u32()? as usize;
        let found = bones(&mut c, count)?;
        let size = c.u32()? as usize;
        let names = c.take(size)?;
        let pieces = c.u32()? as usize;
        bind(&mut mesh, found, names, &mut c, pieces)?;
    }
    Ok(mesh)
}

/// Draco-compressed geometry (as version 7 files usually have).
fn draco(bytes: &[u8]) -> Result<Mesh, String> {
    use draco_core::{DecoderBuffer, GeometryAttributeType as Kind, MeshDecoder};
    let mut buffer = DecoderBuffer::new(bytes);
    let mut decoded = draco_core::Mesh::new();
    let status = MeshDecoder::new().decode(&mut buffer, &mut decoded);
    if !status.is_ok() {
        return Err("the mesh's compressed geometry couldn't be read".into());
    }
    let points = decoded.num_points();
    let read = |kind: Kind, components: usize| decoded.named_attribute(kind).map(|a| a.read_f32s(points, components));
    let positions = read(Kind::Position, 3).ok_or("the mesh has no positions")?;
    //Roblox keeps normals as a plain three-float attribute
    let normals = read(Kind::Normal, 3).or_else(|| {
        (0..decoded.num_attributes())
            .map(|i| decoded.attribute(i))
            .find(|a| a.attribute_type() == Kind::Generic && a.num_components() == 3 && a.data_type() == draco_core::DataType::Float32)
            .map(|a| a.read_f32s(points, 3))
    });
    let uvs = read(Kind::TexCoord, 2);
    let mut mesh = Mesh {
        positions: positions.chunks_exact(3).map(Vec3::from_slice).collect(),
        normals: normals.map(|n| n.chunks_exact(3).map(Vec3::from_slice).collect()).unwrap_or_default(),
        uvs: uvs.map(|t| t.chunks_exact(2).map(Vec2::from_slice).collect()).unwrap_or_default(),
        indices: Vec::with_capacity(decoded.num_faces() * 3),
        ..Default::default()
    };
    for face in decoded.faces() {
        mesh.indices.extend(face.iter().map(|p| p.0));
    }
    Ok(mesh)
}

#[cfg(test)]
mod tests {
    use glam::Vec3;
    use super::THINNEST;
    /// A triangle held by two bones, as version 4 has it, and the chunked one.
    #[test]
    fn skinned() {
        let words = |list: &[u32]| list.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<u8>>();
        let floats = |list: &[f32]| list.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<u8>>();
        let shorts = |list: &[u16]| list.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<u8>>();
        let corners: Vec<u8> = [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 4.0, 0.0]].iter()
            .flat_map(|p| [floats(p), floats(&[0.0, 0.0, 1.0, 0.0, 0.0]), vec![0; 8]].concat()).collect();
        let ties = [[0u8, 0, 0, 0, 255, 0, 0, 0], [0, 1, 0, 0, 200, 55, 0, 0], [1, 0, 0, 0, 255, 0, 0, 0]].concat();
        let faces = words(&[0, 1, 2]);
        //(the second one turned a quarter about z: its rows)
        let bone = |name: u32, parent: u16, turn: [f32; 9], at: [f32; 3]| [words(&[name]), shorts(&[parent, parent]), floats(&[0.0]), floats(&turn), floats(&at)].concat();
        let bones = [bone(0, u16::MAX, [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0], [1.0, 0.0, 0.0]),
            bone(5, 0, [0.0, -1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0], [1.0, 2.0, 0.0])].concat();
        let names = b"Root\0Tip\0";
        //(this piece's list has them the other way round)
        let mut list = vec![u16::MAX; 26];
        (list[0], list[1]) = (1, 0);
        let pieces = [words(&[0, 1, 0, 3, 2]), shorts(&list)].concat();

        let header = [shorts(&[24, 0]), words(&[3, 1]), shorts(&[2, 2]), words(&[names.len() as u32]), shorts(&[1]), vec![0, 0]].concat();
        let four = [b"version 4.01\n".to_vec(), header, corners.clone(), ties.clone(), faces.clone(), words(&[0, 1]), bones.clone(), names.to_vec(), pieces.clone()].concat();
        let core = [words(&[3]), corners, words(&[1]), faces].concat();
        let skinning = [words(&[3]), ties, words(&[2]), bones, words(&[names.len() as u32]), names.to_vec(), words(&[1]), pieces].concat();
        let chunk = |name: &[u8; 8], data: Vec<u8>| [name.to_vec(), words(&[1, data.len() as u32]), data].concat();
        let six = [b"version 6.00\n".to_vec(), chunk(b"COREMESH", core), chunk(b"SKINNING", skinning)].concat();
        for file in [four, six] {
            let skin = super::parse(&file).unwrap().skin().expect("it bends");
            assert_eq!(skin.size, Vec3::new(2.0, 4.0, THINNEST));
            let named: Vec<(&str, Option<u16>)> = skin.bones.iter().map(|b| (b.name.as_str(), b.parent)).collect();
            assert_eq!(named, [("Root", None), ("Tip", Some(0))]);
            assert_eq!(skin.bones[1].at, Vec3::ZERO, "from the box's middle");
            assert!((skin.bones[1].turn * Vec3::X).distance(Vec3::Y) < 1e-5, "{:?}", skin.bones[1].turn);
            assert_eq!(skin.ties[0], ([1; 4], [255, 0, 0, 0]));
            assert_eq!(skin.ties[1], ([1, 0, 1, 1], [200, 55, 0, 0]));
        }
    }

    #[test]
    fn version_1() {
        let file = b"version 1.00\n1\n[0,0,0][0,1,0][0,0,0][2,0,0][0,1,0][1,0,0][0,0,2][0,1,0][0,1,0]";
        let mesh = super::parse(file).unwrap();
        assert_eq!(mesh.indices, [0, 1, 2]);
        assert_eq!(mesh.positions[1].x, 1.0);
        let (_, size) = mesh.to_unit_obj();
        assert_eq!(size.x, 1.0);
    }

    /// Two triangles of a square, and one of a second level of detail.
    fn union_5(colors: [[u8; 3]; 4]) -> Vec<u8> {
        let mut clear = b"CSGMDL".to_vec();
        clear.extend(5u32.to_le_bytes());
        let mut file: Vec<u8> = clear.iter().zip(super::CSG_KEY).map(|(b, k)| b ^ k).collect();
        let count = 4u16.to_le_bytes();
        file.extend(count);
        for p in [[-2.0f32, 0.0, -1.0], [2.0, 0.0, -1.0], [2.0, 0.0, 1.0], [-2.0, 0.0, 1.0]] {
            file.extend(p.iter().flat_map(|v| v.to_le_bytes()));
        }
        let up = [32767u16, 65534, 32767].map(|v| v.to_le_bytes()).concat();
        file.extend(count);
        file.extend(24u32.to_le_bytes());
        file.extend(up.repeat(4));
        file.extend(count);
        file.extend(colors.iter().flat_map(|c| [c[0], c[1], c[2], 255]));
        file.extend(count);
        file.extend([2; 4]);
        file.extend(count);
        file.extend([0; 32]);
        file.extend(count);
        file.extend(24u32.to_le_bytes());
        file.extend(up.repeat(4));
        //0 2 1, 0 3 2 (with a step the long way), then 0 3 2 again
        let steps = [0, 2, 0x7f, 0xff, 0xff, 0xff, 3, 0x7f, 0x7e, 3, 0x7f];
        file.extend(9u32.to_le_bytes());
        file.extend((steps.len() as u32).to_le_bytes());
        file.extend(steps);
        file.push(3);
        file.extend([0u32, 6, 9].iter().flat_map(|v| v.to_le_bytes()));
        file
    }

    #[test]
    fn unions() {
        let teal = [88, 218, 171];
        let one = super::parse_union(&union_5([teal; 4])).unwrap();
        assert_eq!(one.mesh.indices, [0, 2, 1, 0, 3, 2]);
        assert_eq!(one.mesh.normals[0], glam::Vec3::Y);
        assert_eq!(one.color(), Some(teal));
        let two = super::parse_union(&union_5([teal, teal, teal, [255, 0, 0]])).unwrap();
        assert_eq!(two.color(), None);
        let (obj, size) = two.to_unit_obj();
        assert_eq!((size.x, size.z), (4.0, 2.0));
        assert!(obj.contains("v -0.5 0 0.5 1 0 0\n"), "{obj}");
        assert!(super::parse_union(&union_5([teal; 4])[..60]).is_err());
        assert!(super::parse_union(b"not a union").is_err());
    }

    #[test]
    fn version_2() {
        let mut file = b"version 2.00\n".to_vec();
        file.extend(12u16.to_le_bytes());
        file.extend([36u8, 12]);
        file.extend(3u32.to_le_bytes());
        file.extend(1u32.to_le_bytes());
        for v in [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
            for f in v.into_iter().chain([0.0, 0.0, 1.0, 0.5, 0.5, 0.0]) {
                file.extend(f.to_le_bytes());
            }
        }
        for i in [0u32, 1, 2] {
            file.extend(i.to_le_bytes());
        }
        let mesh = super::parse(&file).unwrap();
        assert_eq!(mesh.indices, [0, 1, 2]);
        assert_eq!(mesh.uvs[2].x, 0.5);
        assert!(super::parse(b"version 9.00\n").is_err());
        assert!(super::parse(b"not a mesh").is_err());
    }
}
