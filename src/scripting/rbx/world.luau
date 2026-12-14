--!nocheck
-- What's in the world: rays and shapes cast through it, the parts in a place, collision groups,
-- joints, clicks on parts, explosions, and sending players away.
local R = ...
local N, HOOKS, methods, special = R.N, R.HOOKS, R.methods, R.special
local wrap, check, id_of, class_of, is_a, fire = R.wrap, R.check, R.id_of, R.class_of, R.is_a, R.fire
local enum_name, make, get_native, set_prop, lua_props = R.enum_name, R.make, R.get_native, R.set_prop, R.lua_props
local workspace_id = rawget(workspace, "__id")

-- ---- casts ----

local function ids(list)
	local out = {}
	for _, inst in ipairs(list or {}) do table.insert(out, id_of(inst)) end
	return out
end
-- RaycastParams or OverlapParams, as the natives want them
local function filter_of(params)
	if not params then return { water = true } end
	local kind = enum_name(params.FilterType)
	return {
		list = ids(params.FilterDescendantsInstances), include = kind == "Include" or kind == "Whitelist",
		solid = params.RespectCanCollide == true, water = params.IgnoreWater == false, group = params.CollisionGroup, most = params.MaxParts,
	}
end
local function cast(what, from, size, way, filter)
	local hit, x, y, z, nx, ny, nz, distance = N.cast(what, from, size, way, filter)
	if not hit then return nil end
	local part = wrap(hit)
	if part.ClassName == "TerrainRegion" or part.ClassName == "TerrainWater" then
		local at = Vector3.new(x, y, z)
		local material = if part.ClassName == "TerrainWater" then "Water" else N.terrain_at(at)
		return setmetatable({ Instance = workspace.Terrain, Position = at, Normal = Vector3.new(nx, ny, nz), Material = Enum.Material[material], Distance = distance },
			{ __type = "RaycastResult" })
	end
	return setmetatable({ Instance = part, Position = Vector3.new(x, y, z), Normal = Vector3.new(nx, ny, nz), Material = part.Material, Distance = distance },
		{ __type = "RaycastResult" })
end
function methods:Raycast(origin, way, params) return cast("ray", CFrame.new(origin), nil, way, filter_of(params)) end
function methods:Spherecast(origin, radius, way, params) return cast("ball", CFrame.new(origin), radius, way, filter_of(params)) end
function methods:Blockcast(at, size, way, params) return cast("box", at, size, way, filter_of(params)) end
function methods:Shapecast(part, way, params)
	local filter = filter_of(params)
	filter.own = check(part)
	return cast("part", part.CFrame, filter.own, way, filter)
end
-- the old ones, with a Ray: the part, where, the side's normal, the material
local function find_on_ray(ray, filter)
	local hit = cast("ray", CFrame.new(ray.Origin), nil, ray.Direction, filter)
	if hit then return hit.Instance, hit.Position, hit.Normal, hit.Material end
	return nil, ray.Origin + ray.Direction, Vector3.zero, Enum.Material.Air
end
function methods:FindPartOnRay(ray, ignore) return find_on_ray(ray, { list = ids({ ignore }) }) end
function methods:FindPartOnRayWithIgnoreList(ray, list) return find_on_ray(ray, { list = ids(list) }) end
function methods:FindPartOnRayWithWhitelist(ray, list) return find_on_ray(ray, { list = ids(list), include = true }) end

local function parts(what, from, size, filter)
	local out = {}
	for i, id in ipairs(N.inside(what, from, size, filter)) do out[i] = wrap(id) end
	return out
end
function methods:GetPartBoundsInBox(at, size, params) return parts("box", at, size, filter_of(params)) end
function methods:GetPartBoundsInRadius(at, radius, params) return parts("ball", at, radius, filter_of(params)) end
function methods:GetPartsInPart(part, params) return parts("part", check(part), nil, filter_of(params)) end
function methods:GetTouchingParts() return parts("part", check(self), nil, {}) end
function methods:ArePartsTouchingOthers(list)
	for _, part in ipairs(list) do
		if #part:GetTouchingParts() > 0 then return true end
	end
	return false
end
function methods:FindPartsInRegion3(region, ignore, most)
	return parts("box", region.CFrame, region.Size, { list = ids({ ignore }), most = most or 20 })
end
function methods:FindPartsInRegion3WithIgnoreList(region, list, most) return parts("box", region.CFrame, region.Size, { list = ids(list), most = most or 20 }) end
function methods:FindPartsInRegion3WithWhiteList(region, list, most)
	return parts("box", region.CFrame, region.Size, { list = ids(list), include = true, most = most or 20 })
end
Region3 = Region3 or {}
function Region3.new(low, high)
	local region = { CFrame = CFrame.new((low + high) / 2), Size = high - low }
	region.ExpandToGrid = function(_, grid)
		local function out(v, f) return Vector3.new(f(v.X / grid) * grid, f(v.Y / grid) * grid, f(v.Z / grid) * grid) end
		return Region3.new(out(low, math.floor), out(high, math.ceil))
	end
	return setmetatable(region, { __type = "Region3" })
end

local function params_of(kind, fields)
	return { new = function()
		local params = table.clone(fields)
		params.FilterDescendantsInstances = {}
		function params:AddToFilter(more)
			local list = table.clone(self.FilterDescendantsInstances)
			for _, inst in ipairs(if typeof(more) == "Instance" then { more } else more) do table.insert(list, inst) end
			self.FilterDescendantsInstances = list
		end
		return setmetatable(params, { __type = kind })
	end }
end
RaycastParams = params_of("RaycastParams", { FilterType = Enum.RaycastFilterType.Exclude, IgnoreWater = false, RespectCanCollide = false, CollisionGroup = "Default" })
OverlapParams = params_of("OverlapParams", { FilterType = Enum.RaycastFilterType.Exclude, MaxParts = 0, RespectCanCollide = false, CollisionGroup = "Default" })

-- which side of a part faces `normal`
function HOOKS.side_of(part, normal)
	local at = part.CFrame:VectorToObjectSpace(normal)
	local x, y, z = math.abs(at.X), math.abs(at.Y), math.abs(at.Z)
	if x > y and x > z then return if at.X > 0 then Enum.NormalId.Right else Enum.NormalId.Left end
	if y > z then return if at.Y > 0 then Enum.NormalId.Top else Enum.NormalId.Bottom end
	return if at.Z > 0 then Enum.NormalId.Back else Enum.NormalId.Front
end

-- ---- collision groups: kept on the Workspace, so every machine has them (physics::Groups) ----

local function groups()
	local names, masks = {}, {}
	for i, g in ipairs(N.groups()) do names[i], masks[i] = g[1], g[2] end
	if not names[1] then names[1], masks[1] = "Default", 0xFFFFFFFF end
	return names, masks
end
local function group_index(names, name, level)
	if type(name) == "number" then return name + 1 end
	return table.find(names, name) or error("There's no collision group called " .. tostring(name), level or 3)
end
function methods:RegisterCollisionGroup(name)
	local names, masks = groups()
	if table.find(names, name) then return end
	if #names >= 32 then error("There can't be more than 32 collision groups", 2) end
	table.insert(names, name)
	table.insert(masks, 0xFFFFFFFF)
	N.set_groups(names, masks)
	return #names - 1
end
methods.CreateCollisionGroup = methods.RegisterCollisionGroup
function methods:UnregisterCollisionGroup(name)
	local names, masks = groups()
	local i = table.find(names, name)
	-- (its place stays, so the others keep theirs)
	if i and i > 1 then names[i], masks[i] = "", 0xFFFFFFFF N.set_groups(names, masks) end
end
methods.RemoveCollisionGroup = methods.UnregisterCollisionGroup
function methods:RenameCollisionGroup(from, to)
	local names, masks = groups()
	names[group_index(names, from)] = to
	N.set_groups(names, masks)
end
function methods:CollisionGroupSetCollidable(a, b, collide)
	local names, masks = groups()
	local i, j = group_index(names, a), group_index(names, b)
	local set = if collide then bit32.bor else function(mask, bit) return bit32.band(mask, bit32.bnot(bit)) end
	masks[i] = set(masks[i], bit32.lshift(1, j - 1))
	masks[j] = set(masks[j], bit32.lshift(1, i - 1))
	N.set_groups(names, masks)
end
function methods:CollisionGroupsAreCollidable(a, b)
	local names, masks = groups()
	return bit32.btest(masks[group_index(names, a)], bit32.lshift(1, group_index(names, b) - 1))
end
function methods:IsCollisionGroupRegistered(name) return table.find(groups(), name) ~= nil end
function methods:GetRegisteredCollisionGroups()
	local names, masks = groups()
	local out = {}
	for i, name in ipairs(names) do if name ~= "" then table.insert(out, { name = name, mask = masks[i], id = i - 1 }) end end
	return out
end
methods.GetCollisionGroups = methods.GetRegisteredCollisionGroups
function methods:GetMaxCollisionGroups() return 32 end
function methods:GetCollisionGroupId(name) return group_index(groups(), name) - 1 end
function methods:GetCollisionGroupName(id) return (groups())[id + 1] end
function methods:SetPartCollisionGroup(part, name) part.CollisionGroup = name end
function methods:CollisionGroupContainsPart(name, part) return part.CollisionGroup == name end
R.PROP_DEFAULTS.BasePart.CollisionGroup = "Default"
R.PROP_DEFAULTS.BasePart.CanQuery = true
do
	local part = special.BasePart
	local get, set = part.get, part.set
	part.get = function(id, key)
		if key == "CollisionGroupId" then return table.find(groups(), wrap(id).CollisionGroup) - 1 end
		return get(id, key)
	end
	part.set = function(id, key, v)
		if key == "CollisionGroupId" then wrap(id).CollisionGroup = (groups())[v + 1] or "Default" return true end
		if key == "CollisionGroup" then
			set_prop(id, key, v)
			N.part_changed(id)
			return true
		end
		return set(id, key, v)
	end
end

-- ---- joints ----

function methods:GetJoints()
	local out = {}
	for i, id in ipairs(N.joints(check(self))) do out[i] = wrap(id) end
	return out
end
function methods:GetConnectedParts(all)
	local found, list = { [check(self)] = true }, { self }
	local i = 0
	while i < #list do
		i += 1
		for _, joint in ipairs(list[i]:GetJoints()) do
			for _, part in ipairs({ joint.Part0, joint.Part1 }) do
				if not found[rawget(part, "__id")] then
					found[rawget(part, "__id")] = true
					table.insert(list, part)
				end
			end
		end
		if not all then break end
	end
	return list
end
function methods:BreakJoints()
	local id = check(self)
	local who = R.player_entry(id)
	local humanoid = who and wrap(who.humanoid) or self:FindFirstChildOfClass("Humanoid")
	if humanoid then humanoid.Health = 0 end
	if who then return end -- (a player's figure is whole again when it comes back)
	for _, part in ipairs(if is_a(class_of(id), "BasePart") then { self } else self:GetDescendants()) do
		if part:IsA("BasePart") then
			for _, joint in ipairs(part:GetJoints()) do joint:Destroy() end
		end
	end
end
function methods:SetNetworkOwner(player)
	for _, part in ipairs(self:GetConnectedParts(true)) do N.set_owner(rawget(part, "__id"), player and check(player) or nil) end
end
function methods:SetNetworkOwnershipAuto() methods.SetNetworkOwner(self, nil) end
function methods:GetNetworkOwner() return wrap(N.owner(check(self))) end
function methods:CanSetNetworkOwnership() return not self.Anchored end

-- RigidConstraints that break: where a knock would take more than they can (DestructionForce) to
-- bring the part they hold along. Whoever simulates the parts feels it, and tells the server.
R.PROP_DEFAULTS.RigidConstraint = { DestructionEnabled = false, DestructionForce = math.huge, DestructionTorque = math.huge, Broken = false, Enabled = true }
local brittle, checked, speeds, weighed = {}, -math.huge, {}, 0
HOOKS.messages.snap = function(id, e)
	if e and R.side() == "server" and class_of(id) == "RigidConstraint" and wrap(id).DestructionEnabled then wrap(id):Destroy() end
end
table.insert(HOOKS.step, function()
	local now = R.now()
	if now - checked > 0.5 then
		checked, brittle = now, {}
		for _, id in ipairs(N.instances_of("RigidConstraint")) do
			if wrap(id).DestructionEnabled then table.insert(brittle, wrap(id)) end
		end
	end
	local dt = now - weighed
	weighed = now
	if #brittle == 0 or dt <= 0 then return end
	local before = speeds
	speeds = {}
	for i = #brittle, 1, -1 do
		local joint = brittle[i]
		local ends = { joint.Attachment0, joint.Attachment1 }
		local a, b = ends[1] and ends[1].Parent, ends[2] and ends[2].Parent
		if N.exists(rawget(joint, "__id")) and a and b and a:IsA("BasePart") and b:IsA("BasePart") then
			-- (the lighter one is what's brought along)
			local part = if a.Anchored or not b.Anchored and b:GetMass() < a:GetMass() then b else a
			local id = rawget(part, "__id")
			speeds[id] = part.AssemblyLinearVelocity
			local change = before[id] and (speeds[id] - before[id]) / dt
			if change and (change + Vector3.yAxis * workspace.Gravity).Magnitude * part:GetMass() > joint.DestructionForce then
				table.remove(brittle, i)
				if R.only_side() == "client" then HOOKS.send("snap", rawget(joint, "__id"), nil) else joint:Destroy() end
			end
		end
	end
end)

-- ---- a model's size ----

function methods:GetScale() return lua_props(check(self)).ModelScale or self:GetAttribute("__Scale") or 1 end
-- makes a model `by` times what it is each way, and its head `top` times
local function grow(model, by, top)
	local pivot = model:GetPivot()
	local head = model:FindFirstChildOfClass("Humanoid") and model:FindFirstChild("Head")
	top = if head then Vector3.one * top else by
	local figure = N.grow_figure(rawget(model, "__id"), by.X, by.Y, by.Z, top.X)
	local function shifted(at, on) return at.Rotation + at.Position * (if on == head then top else by) end
	for _, d in ipairs(model:GetDescendants()) do
		if d:IsA("BasePart") then
			if not figure then
				local own = pivot:ToObjectSpace(d.CFrame)
				d.Size *= if d == head then top else by
				d.CFrame = pivot * shifted(own)
			end
		elseif d:IsA("Attachment") then
			d.CFrame = shifted(d.CFrame, d.Parent)
		elseif d.ClassName == "Weld" or d.ClassName == "Motor6D" or d.ClassName == "ManualWeld" then
			d.C0, d.C1 = shifted(d.C0, d.Part0), shifted(d.C1, d.Part1)
		elseif d.ClassName == "SpecialMesh" then
			d.Offset *= by
			if enum_name(d.MeshType) == "FileMesh" then d.Scale *= by end
		end
	end
end
function methods:ScaleTo(scale)
	local by = scale / self:GetScale()
	self:SetAttribute("__Scale", scale)
	grow(self, Vector3.one * by, by)
end

-- an R15 character's size, which its Humanoid keeps in values that scripts set
local SIZES = { BodyWidthScale = true, BodyHeightScale = true, BodyDepthScale = true, HeadScale = true }
function HOOKS.sized(value)
	local humanoid = value.Parent
	local character = humanoid and SIZES[value.Name] and humanoid:IsA("Humanoid") and humanoid.Parent
	if not character then return end
	local function size(name)
		local v = humanoid:FindFirstChild(name)
		return if v then math.clamp(v.Value, 0.05, 100) else 1
	end
	local body, head = Vector3.new(size("BodyWidthScale"), size("BodyHeightScale"), size("BodyDepthScale")), size("HeadScale")
	local was, top = character:GetAttribute("__Body") or Vector3.one, character:GetAttribute("__Head") or 1
	if body == was and head == top then return end
	character:SetAttribute("__Body", body)
	character:SetAttribute("__Head", head)
	grow(character, body / was, head / top)
	humanoid.HipHeight *= body.Y / was.Y
end

-- ---- ClickDetectors: the mouse on their part (or anything in their model), close enough ----

local detectors, looked, over = {}, -math.huge, nil
local function click_distance(detector, e)
	local parent = detector.Parent
	local at = parent and (if parent:IsA("BasePart") then parent.Position else parent:GetPivot().Position)
	local here = get_native(e.root, "Position")
	return if at and here then (at - here).Magnitude else math.huge
end
-- the detector a part's clicks go to: its own, or the nearest one above it
local function detector_of(part)
	while part and part ~= workspace do
		local found = part:FindFirstChildOfClass("ClickDetector") or part:FindFirstChildOfClass("DragDetector")
		if found then return found end
		part = part.Parent
	end
end
local function clicked(detector, event, e)
	fire(rawget(detector, "__id"), event, wrap(e.player))
	if R.only_side() == "client" then HOOKS.send("click", rawget(detector, "__id"), nil, event) end
end
local CLICKS = { MouseClick = true, RightMouseClick = true, MouseHoverEnter = true, MouseHoverLeave = true }
HOOKS.messages.click = function(id, e, event)
	if not e or not CLICKS[event] or class_of(id) ~= "ClickDetector" and class_of(id) ~= "DragDetector" then return end
	-- (a little further than it says: they've walked on since)
	if event == "MouseHoverLeave" or click_distance(wrap(id), e) <= wrap(id).MaxActivationDistance + 12 then fire(id, event, wrap(e.player)) end
end
local was_left, was_right = false, false
table.insert(HOOKS.step, function()
	if R.only_side() == "server" then return end
	if R.now() - looked > 0.5 then
		looked = R.now()
		detectors = N.instances_of("ClickDetector")
	end
	local _, _, left, _, right = N.mouse()
	local press, right_press = left and not was_left, right and not was_right
	was_left, was_right = left, right
	if #detectors == 0 and not over then return end
	local e = R.me()
	local found
	if e and not R.mouse_on_gui() then
		local target = wrap(e.player):GetMouse().Target
		found = target and detector_of(target)
		if found and click_distance(found, e) > found.MaxActivationDistance then found = nil end
	end
	if found ~= over then
		if over and N.exists(rawget(over, "__id")) then clicked(over, "MouseHoverLeave", e) end
		over = found
		if found then clicked(found, "MouseHoverEnter", e) end
	end
	if found and press then clicked(found, "MouseClick", e) end
	if found and right_press then clicked(found, "RightMouseClick", e) end
end)
R.PROP_DEFAULTS.ClickDetector.CursorIcon = ""

-- ---- explosions: what's near is thrown, characters die, and it's seen ----

R.PROP_DEFAULTS.Explosion = { BlastPressure = 500000, BlastRadius = 4, DestroyJointRadiusPercent = 1, ExplosionType = Enum.ExplosionType.Craters,
	Position = Vector3.zero, Visible = true, TimeScale = 1 }
R.EVENTS.Hit = true
R.NATIVE.effects.Explosion = true -- (its Position is a plain property)
local function blast_look(at, size)
	local spot = make("Part", workspace, { Name = "Explosion", Anchored = true, CanCollide = false, CanTouch = false, CanQuery = false, Transparency = 1, Size = Vector3.one, Position = at })
	local function puff(color, speed, life, count, from, to, glow)
		local e = make("ParticleEmitter", spot, {
			Enabled = false, Texture = "", Color = ColorSequence.new(color), LightEmission = glow, Speed = NumberRange.new(speed * 0.3, speed), SpreadAngle = Vector2.new(180, 180),
			Lifetime = NumberRange.new(life * 0.6, life), Drag = 3, Size = NumberSequence.new(from, to), Transparency = NumberSequence.new(0.1, 1), Rotation = NumberRange.new(0, 360),
		})
		e:Emit(count)
	end
	puff(Color3.fromRGB(255, 170, 60), size * 5, 0.6, 40, size * 0.5, size, 1)
	puff(Color3.fromRGB(90, 85, 80), size * 3, 1.4, 25, size * 0.5, size * 1.3, 0)
	task.delay(2, function() spot:Destroy() end)
end
HOOKS.parented.Explosion = function(explosion, id)
	if not explosion:IsDescendantOf(workspace) or lua_props(id).__blown then return end
	-- (one a client is sent went off on the server already)
	if R.only_side() == "client" and N.prop(id, "Blown", false) ~= nil then return end
	lua_props(id).__blown = true
	set_prop(id, "Blown", true)
	-- (at the end of the frame: scripts set it up, and listen to Hit, after parenting it too)
	task.defer(function()
		if not N.exists(id) then return end
		local at, radius = explosion.Position, explosion.BlastRadius
		if explosion.Visible then blast_look(at, math.clamp(radius, 2, 30)) end
		local killed = {}
		for _, part in ipairs(workspace:GetPartBoundsInRadius(at, radius)) do
			local away = part.Position - at
			local distance = away.Magnitude
			fire(id, "Hit", part, distance)
			if N.exists(rawget(part, "__id")) then
				local model = part:FindFirstAncestorOfClass("Model")
				local humanoid = model and model:FindFirstChildOfClass("Humanoid")
				if distance <= radius * explosion.DestroyJointRadiusPercent or humanoid then
					if humanoid then
						if not killed[model] and explosion.DestroyJointRadiusPercent > 0 and not model:FindFirstChildOfClass("ForceField") then
							killed[model] = true
							model:BreakJoints()
						end
					else
						part:BreakJoints()
					end
				end
				if not part.Anchored then
					local push = (if distance > 0.1 then away.Unit else Vector3.yAxis) + Vector3.new(0, 0.5, 0)
					local speed = math.clamp(explosion.BlastPressure / 5000 * (1 - distance / radius * 0.7), 0, 250)
					part:ApplyImpulse(push * speed * part:GetMass())
				end
			end
		end
		task.delay(1, function() if N.exists(id) then explosion:Destroy() end end)
	end)
end

-- ---- players sent away ----

function methods:Kick(message)
	local id = check(self)
	N.kick(if R.only_side() == "client" then nil else id, tostring(message or "You have been kicked from the game"))
end

function methods:BulkMoveTo(parts, places)
	for i, part in ipairs(parts) do part.CFrame = places[i] end
end

-- ---- big maps, and voices ----

-- (a map's far parts are only not drawn, see sync/streaming.rs: everywhere's always there)
local defaults = R.PROP_DEFAULTS
defaults.Workspace.StreamingTargetRadius, defaults.Workspace.StreamingMinRadius = 1024, 64
defaults.Model.ModelStreamingMode = Enum.ModelStreamingMode.Default
function methods:RequestStreamAroundAsync() end
function methods:AddPersistentPlayer() end
function methods:RemovePersistentPlayer() end
function methods:GetPersistentPlayers() return {} end
-- (there's no voice chat: scripts are told nobody has it on)
R.service_methods("VoiceChatService", { IsVoiceEnabledForUserIdAsync = function() return false end })
