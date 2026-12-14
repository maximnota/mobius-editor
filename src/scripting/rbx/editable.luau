--!nocheck
-- Pictures and meshes scripts make while the game runs: EditableImage, EditableMesh, and Content,
-- which says what's shown (by address, or one of these).
local R = ...
local N, HOOKS, methods, special = R.N, R.HOOKS, R.methods, R.special
local wrap, check, class_of, enum_name, lua_props, make = R.wrap, R.check, R.class_of, R.enum_name, R.lua_props, R.make

-- ---- Content ----

local ContentMT = { __type = "Content", __eq = function(a, b) return a.Uri == b.Uri and a.Object == b.Object end }
ContentMT.__tostring = function(c) return c.Uri or "" end
local function content(kind, uri, object) return setmetatable({ SourceType = Enum.ContentSourceType[kind], Uri = uri, Object = object }, ContentMT) end
Content = {
	none = content("None"),
	fromUri = function(uri) return if uri == "" then Content.none else content("Uri", uri) end,
	fromAssetId = function(id) return content("Uri", "rbxassetid://" .. tostring(id)) end,
	fromObject = function(object) return content("Object", nil, object) end,
}
-- the name of what it shows, as the old properties have it
local function name_of(c)
	if type(c) == "string" then return c end
	return c.Object and lua_props(check(c.Object)).__name or c.Uri or ""
end
local function content_of(name)
	if name and name:sub(1, 5) == "made:" then
		for _, class in ipairs({ "EditableImage", "EditableMesh" }) do
			for _, id in ipairs(N.instances_of(class)) do
				if lua_props(id).__name == name then return Content.fromObject(wrap(id)) end
			end
		end
	end
	return Content.fromUri(name or "")
end
-- the new properties, by the old ones they stand for
local OLD = { ImageContent = "Image", HoverImageContent = "HoverImage", PressedImageContent = "PressedImage" }
local function contents(class, old, base)
	local was = special[class] or base and { get = function(...) return special[base].get(...) end, set = function(...) return special[base].set(...) end }
	special[class] = {
		get = function(id, key)
			if old[key] then return content_of(wrap(id)[old[key]]) end
			if was then return was.get(id, key) end
		end,
		set = function(id, key, v)
			if old[key] and v ~= nil then wrap(id)[old[key]] = name_of(v) return true end
			return was ~= nil and was.set(id, key, v) or false
		end,
		step = was and was.step,
	}
end
contents("ImageLabel", OLD, "GuiObject")
contents("ImageButton", OLD, "GuiObject")
contents("MeshPart", { TextureContent = "TextureID", MeshContent = "MeshId" }, "BasePart")
contents("Decal", { TextureContent = "Texture", ColorMapContent = "Texture" })
contents("Texture", { TextureContent = "Texture", ColorMapContent = "Texture" })

-- ---- EditableImage ----

local number = 0
local function new(class)
	number += 1
	return make(class, nil, {})
end
local function image_of(self) return lua_props(check(self)).__name or error("This EditableImage was destroyed", 3) end
function methods:CreateEditableImage(options)
	local size = options and options.Size or Vector2.new(512, 512)
	if size.X < 1 or size.Y < 1 or size.X > 1024 or size.Y > 1024 then error("An EditableImage is 1 to 1024 pixels each way", 2) end
	local image = new("EditableImage")
	lua_props(rawget(image, "__id")).__name = N.image_new(size.X // 1, size.Y // 1)
	return image
end
function methods:CreateEditableImageAsync(of)
	local name = N.image_from(name_of(of))
	if not name then error("That picture isn't in this game", 2) end
	local image = new("EditableImage")
	lua_props(rawget(image, "__id")).__name = name
	return image
end
special.EditableImage = {
	get = function(id, key)
		if key == "Size" then
			local w, h = N.image_size(lua_props(id).__name or "")
			return Vector2.new(w or 0, h or 0)
		end
	end,
	set = function() return false end,
}
local MIX = { AlphaBlend = "Over", Overwrite = "Replace", Add = "Add" }
local function mix(of) return MIX[of and enum_name(of) or "AlphaBlend"] or "Over" end
local function ink(self, kind, a, b, c, d, color, transparency, how, other)
	N.image_draw(image_of(self), kind, a, b, c, d, color.R, color.G, color.B, 1 - transparency, mix(how), other)
end
function methods:DrawRectangle(at, size, color, transparency, how) ink(self, "Rect", at.X, at.Y, size.X, size.Y, color, transparency, how) end
function methods:DrawCircle(at, radius, color, transparency, how) ink(self, "Circle", at.X, at.Y, radius, 0, color, transparency, how) end
function methods:DrawLine(from, to, color, transparency, how) ink(self, "Line", from.X, from.Y, to.X, to.Y, color, transparency, how) end
local WHITE = Color3.new(1, 1, 1)
function methods:DrawImage(at, image, how)
	local middle = at + image.Size / 2
	N.image_draw(image_of(self), "Picture", middle.X, middle.Y, 1, 1, 1, 1, 1, 1, mix(how), image_of(image), 0)
end
function methods:DrawImageTransformed(at, scale, rotation, image, options)
	local pivot = (options and options.PivotPoint or image.Size / 2) - image.Size / 2
	local turn = math.rad(rotation)
	local px, py = pivot.X * scale.X, pivot.Y * scale.Y
	local x, y = at.X - (px * math.cos(turn) - py * math.sin(turn)), at.Y - (px * math.sin(turn) + py * math.cos(turn))
	N.image_draw(image_of(self), "Picture", x, y, scale.X, scale.Y, WHITE.R, WHITE.G, WHITE.B, 1, mix(options and options.CombineType), image_of(image), turn)
end
function methods:ReadPixelsBuffer(at, size)
	return N.image_read(image_of(self), at.X, at.Y, size.X, size.Y) or error("That's outside the picture", 2)
end
function methods:WritePixelsBuffer(at, size, pixels)
	if not N.image_write(image_of(self), at.X, at.Y, size.X, size.Y, pixels) then error("That's outside the picture, or too few pixels for it", 2) end
end

-- ---- EditableMesh: its corners and faces are numbers; what they look like is worked out once a
-- frame for whatever shows it ----

local meshes = {} -- id -> { points, faces, normals, uvs, colors, next }
local KINDS = { Normal = "normals", UV = "uvs", Color = "colors" }
local function mesh_of(self) return meshes[check(self)] or error("This isn't an EditableMesh (or it was destroyed)", 3) end
function methods:CreateEditableMesh()
	local inst = new("EditableMesh")
	local id = rawget(inst, "__id")
	meshes[id] = { points = {}, faces = {}, normals = {}, uvs = {}, colors = {}, alphas = {}, next = 1, dirty = true }
	lua_props(id).__name = "made:mesh" .. N.unique() .. "/" .. number
	return inst
end
local function add(m, to, v)
	local id = m.next
	m.next, m.dirty, m[to][id] = id + 1, true, v
	return id
end
function methods:CreateEditableMeshAsync(of)
	if typeof(of) == "Content" and of.Object then return of.Object end
	local name = name_of(of)
	local points, triangles = N.mesh_read(name)
	if not points then error("That mesh isn't in this game", 2) end
	local inst = methods.CreateEditableMesh(self)
	local m = meshes[rawget(inst, "__id")]
	local ids = {}
	for i = 1, #points, 3 do table.insert(ids, add(m, "points", Vector3.new(points[i], points[i + 1], points[i + 2]))) end
	for i = 1, #triangles, 3 do inst:AddTriangle(ids[triangles[i] + 1], ids[triangles[i + 1] + 1], ids[triangles[i + 2] + 1]) end
	return inst
end
function methods:AddVertex(at) return add(mesh_of(self), "points", at) end
function methods:AddNormal(v) return add(mesh_of(self), "normals", v or Vector3.yAxis) end
function methods:AddUV(v) return add(mesh_of(self), "uvs", v) end
function methods:AddColor(v, alpha)
	local m = mesh_of(self)
	local id = add(m, "colors", v)
	m.alphas[id] = alpha or 1
	return id
end
function methods:AddTriangle(a, b, c)
	local m = mesh_of(self)
	for _, v in ipairs({ a, b, c }) do if not m.points[v] then error("There's no vertex " .. tostring(v), 2) end end
	return add(m, "faces", { points = { a, b, c } })
end
for kind, list in pairs(KINDS) do
	methods["Set" .. kind] = function(self, id, v, alpha)
		local m = mesh_of(self)
		m[list][id], m.dirty = v, true
		if alpha then m.alphas[id] = alpha end
	end
	methods["Get" .. kind] = function(self, id) return mesh_of(self)[list][id] end
	methods["SetFace" .. kind .. "s"] = function(self, face, ids)
		local m = mesh_of(self)
		m.faces[face][list], m.dirty = table.clone(ids), true
	end
	methods["GetFace" .. kind .. "s"] = function(self, face) return table.clone(mesh_of(self).faces[face][list] or {}) end
end
function methods:SetColorAlpha(id, alpha) local m = mesh_of(self) m.alphas[id], m.dirty = alpha, true end
function methods:GetColorAlpha(id) return mesh_of(self).alphas[id] end
local position = methods.GetPosition
function methods:SetPosition(id, at) local m = mesh_of(self) m.points[id], m.dirty = at, true end
function methods:GetPosition(id) return if position and not meshes[check(self)] then position(self, id) else mesh_of(self).points[id] end
local function keys(of)
	local out = {}
	for id in pairs(of) do table.insert(out, id) end
	table.sort(out)
	return out
end
function methods:GetVertices() return keys(mesh_of(self).points) end
function methods:GetFaces() return keys(mesh_of(self).faces) end
function methods:GetFaceVertices(face) return table.clone(mesh_of(self).faces[face].points) end
function methods:SetFaceVertices(face, ids) local m = mesh_of(self) m.faces[face].points, m.dirty = table.clone(ids), true end
function methods:RemoveFace(face) local m = mesh_of(self) m.faces[face], m.dirty = nil, true end
function methods:RemoveUnused()
	local m = mesh_of(self)
	local used = {}
	for _, f in pairs(m.faces) do for _, p in ipairs(f.points) do used[p] = true end end
	local gone = {}
	for id in pairs(m.points) do if not used[id] then table.insert(gone, id) end end
	for _, id in ipairs(gone) do m.points[id] = nil end
	m.dirty = true
	return gone
end
local function bounds(m)
	local low, high = Vector3.one * math.huge, Vector3.one * -math.huge
	for _, p in pairs(m.points) do low, high = low:Min(p), high:Max(p) end
	if low.X > high.X then return Vector3.zero, Vector3.one end
	return (low + high) / 2, (high - low):Max(Vector3.one * 0.001)
end
function methods:GetCenter() return (bounds(mesh_of(self))) end
local size = methods.GetSize
function methods:GetSize()
	if size and not meshes[check(self)] then return size(self) end
	local _, across = bounds(mesh_of(self))
	return across
end
-- gives what shows it how it is now, made to fit a box one across (as it was when first shown)
local function upload(id)
	local m = meshes[id]
	m.dirty = false
	if not m.middle then m.middle, m.across = bounds(m) end
	local points, normals, uvs, colors = {}, {}, {}, {}
	for _, face in ipairs(keys(m.faces)) do
		local f = m.faces[face]
		local a, b, c = m.points[f.points[1]], m.points[f.points[2]], m.points[f.points[3]]
		local flat = (b - a):Cross(c - a)
		flat = if flat.Magnitude > 1e-9 then flat.Unit else Vector3.yAxis
		for i, p in ipairs({ a, b, c }) do
			local at = (p - m.middle) / m.across
			local n = (f.normals and m.normals[f.normals[i]] or flat) * m.across
			local uv = f.uvs and m.uvs[f.uvs[i]] or Vector2.zero
			local color = f.colors and m.colors[f.colors[i]] or WHITE
			table.insert(points, at.X) table.insert(points, at.Y) table.insert(points, at.Z)
			table.insert(normals, n.X) table.insert(normals, n.Y) table.insert(normals, n.Z)
			table.insert(uvs, uv.X) table.insert(uvs, uv.Y)
			table.insert(colors, color.R) table.insert(colors, color.G) table.insert(colors, color.B)
			table.insert(colors, f.colors and m.alphas[f.colors[i]] or 1)
		end
	end
	N.mesh_set(lua_props(id).__name, points, normals, uvs, colors)
end
table.insert(HOOKS.step, function()
	for id, m in pairs(meshes) do
		if not N.exists(id) then meshes[id] = nil
		elseif m.dirty and m.middle then upload(id) end
	end
end)
function methods:CreateMeshPartAsync(of)
	local part = make("MeshPart", nil, {})
	local id = rawget(part, "__id")
	local object = typeof(of) == "Content" and of.Object
	if object then
		local own = check(object)
		upload(own)
		N.set_mesh(id, lua_props(own).__name)
		part.Size = meshes[own].across
	elseif not N.set_mesh(id, name_of(of)) then
		error("That mesh isn't in this game", 2)
	end
	return part
end
function methods:ApplyMesh(from)
	N.set_mesh(check(self), N.mesh_name(check(from)))
	self.Size, self.TextureID = from.Size, from.TextureID
end
