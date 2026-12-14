--!nocheck
-- workspace.Terrain: reading its voxels, filling and digging it. What the server does is told to
-- everyone; whoever joins later asks for all that changed.
local R = ...
local N, HOOKS, methods = R.N, R.HOOKS, R.methods
local check, enum_name = R.check, R.enum_name
local CELL = 4

local function is_server() return R.side() == "server" end
-- one change made here, and told to the players
local function told(change)
	if change and is_server() then HOOKS.send("terrain", 0, nil, change) end
end
HOOKS.messages.terrain = function(_, _, ...)
	if is_server() then return end
	for _, change in ipairs({ ... }) do N.terrain_apply(change) end
end
HOOKS.messages.terrain_news = function(_, from)
	if not from or not is_server() then return end
	-- (a few at a time: it may be a lot)
	for _, change in ipairs(N.terrain_news()) do HOOKS.send("terrain", 0, from.player, change) end
end
local asked = false
table.insert(HOOKS.step, function()
	if asked or R.only_side() ~= "client" or not R.me() then return end
	asked = true
	R.on_side("client", function() HOOKS.send("terrain_news", 0, nil) end)
end)

-- the voxels a Region3 covers: the first, and how many each way
local function voxels_of(region)
	local low, high = region.CFrame.Position - region.Size / 2, region.CFrame.Position + region.Size / 2
	local function cell(v, f) return Vector3.new(f(v.X / CELL), f(v.Y / CELL), f(v.Z / CELL)) end
	local min = cell(low + Vector3.one * 0.001, math.floor)
	return min, cell(high - Vector3.one * 0.001, math.ceil) - min
end
local function checked(region, resolution)
	if typeof(region) ~= "Region3" then error("The terrain is read and written by Region3", 3) end
	if resolution and resolution ~= CELL then error("Resolution has to be 4", 3) end
	local min, size = voxels_of(region)
	if size.X * size.Y * size.Z > 4194304 then error("Region is too large", 3) end
	return min, size
end

methods.FillBlock = function(_, at, size, material) told(N.terrain_fill("Block", at, size, enum_name(material))) end
methods.FillBall = function(_, at, radius, material) told(N.terrain_fill("Ball", CFrame.new(at), Vector3.one * radius * 2, enum_name(material))) end
methods.FillCylinder = function(_, at, height, radius, material) told(N.terrain_fill("Cylinder", at, Vector3.new(radius * 2, height, radius * 2), enum_name(material))) end
methods.FillWedge = function(_, at, size, material) told(N.terrain_fill("Wedge", at, size, enum_name(material))) end
methods.FillRegion = function(_, region, resolution, material)
	checked(region, resolution)
	told(N.terrain_fill("Block", region.CFrame, region.Size, enum_name(material)))
end
methods.ReplaceMaterial = function(_, region, resolution, from, to)
	local min, size = checked(region, resolution)
	told(N.terrain_replace(min, size, enum_name(from), enum_name(to)))
end

-- [x][y][z] of what `one(i)` says for each voxel (counted x first, then y, then z), with its Size
local function cube(size, one)
	local out = { Size = size }
	for x = 1, size.X do
		out[x] = table.create(size.Y)
		for y = 1, size.Y do
			local row = table.create(size.Z)
			for z = 1, size.Z do row[z] = one(x + (y - 1) * size.X + (z - 1) * size.X * size.Y) end
			out[x][y] = row
		end
	end
	return out
end
local function flat(size, from)
	local out = table.create(size.X * size.Y * size.Z)
	for z = 1, size.Z do
		for y = 1, size.Y do
			for x = 1, size.X do table.insert(out, from(x, y, z)) end
		end
	end
	return out
end
methods.ReadVoxels = function(_, region, resolution)
	local min, size = checked(region, resolution)
	local materials, full = N.terrain_read(min, size)
	return cube(size, function(i) return Enum.Material[materials[i]] end), cube(size, function(i) return full[i] end)
end
methods.WriteVoxels = function(_, region, resolution, materials, full)
	local min, size = checked(region, resolution)
	local function at(of) return function(x, y, z) return of[x] and of[x][y] and of[x][y][z] end end
	local m, f = at(materials), at(full)
	told(N.terrain_write(min, size,
		flat(size, function(x, y, z) return enum_name(m(x, y, z) or Enum.Material.Air) end),
		flat(size, function(x, y, z) return f(x, y, z) or 0 end)))
end
methods.ReadVoxelChannels = function(_, region, resolution)
	local min, size = checked(region, resolution)
	local materials, full = N.terrain_read(min, size)
	local water = function(i) return materials[i] == "Water" end
	return {
		SolidMaterial = cube(size, function(i) return Enum.Material[if water(i) then "Air" else materials[i]] end),
		SolidOccupancy = cube(size, function(i) return if water(i) then 0 else full[i] end),
		LiquidOccupancy = cube(size, function(i) return if water(i) then full[i] else 0 end),
	}
end
methods.WriteVoxelChannels = function(self, region, resolution, channels)
	local _, size = checked(region, resolution)
	local solid, full, liquid = channels.SolidMaterial, channels.SolidOccupancy, channels.LiquidOccupancy
	local function value(of, x, y, z) return of and of[x] and of[x][y] and of[x][y][z] end
	local materials, occupancy = {}, {}
	for x = 1, size.X do
		materials[x], occupancy[x] = {}, {}
		for y = 1, size.Y do
			materials[x][y], occupancy[x][y] = {}, {}
			for z = 1, size.Z do
				local ground, water = value(full, x, y, z) or 0, value(liquid, x, y, z) or 0
				materials[x][y][z] = if ground == 0 and water > 0 then Enum.Material.Water else value(solid, x, y, z) or Enum.Material.Air
				occupancy[x][y][z] = if ground == 0 then water else ground
			end
		end
	end
	methods.WriteVoxels(self, region, resolution, materials, occupancy)
end
methods.CopyRegion = function(_, region)
	local min = region.CFrame.Position - region.Size / 2
	local materials, full = N.terrain_read(min, region.Size)
	return setmetatable({ SizeInCells = region.Size, __materials = materials, __full = full }, { __type = "TerrainRegion" })
end
methods.PasteRegion = function(_, copy, corner, empty)
	local size = copy.SizeInCells
	local materials, full = copy.__materials, copy.__full
	if not empty then
		local was, how = N.terrain_read(corner, size)
		materials, full = table.clone(materials), table.clone(full)
		for i, m in ipairs(materials) do
			if m == "Air" then materials[i], full[i] = was[i], how[i] end
		end
	end
	told(N.terrain_write(corner, size, materials, full))
end
methods.CountCells = function() return N.terrain_count() end

methods.WorldToCell = function(_, at) return Vector3.new(at.X // CELL, at.Y // CELL, at.Z // CELL) end
methods.CellCenterToWorld = function(_, x, y, z) return Vector3.new(x + 0.5, y + 0.5, z + 0.5) * CELL end
methods.CellCornerToWorld = function(_, x, y, z) return Vector3.new(x, y, z) * CELL end
local function prefer(self, at, good)
	local cell = methods.WorldToCell(self, at)
	local best, near = cell, math.huge
	local low = cell - Vector3.one
	local materials = N.terrain_read(low, Vector3.one * 3)
	for i, m in ipairs(materials) do
		local c = low + Vector3.new((i - 1) % 3, (i - 1) // 3 % 3, (i - 1) // 9)
		local far = ((c + Vector3.one / 2) * CELL - at).Magnitude
		if good(m) and far < near then best, near = c, far end
	end
	return best
end
methods.WorldToCellPreferSolid = function(self, at) return prefer(self, at, function(m) return m ~= "Air" and m ~= "Water" end) end
methods.WorldToCellPreferEmpty = function(self, at) return prefer(self, at, function(m) return m == "Air" end) end

-- Clear is many things' (a Dragger's, a ParticleEmitter's...): the Terrain's only for it
local clear = methods.Clear
methods.Clear = function(self, ...)
	if R.class_of(check(self)) == "Terrain" then told(N.terrain_clear()) return end
	if clear then return clear(self, ...) end
end
