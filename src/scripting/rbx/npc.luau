--!nocheck
-- Humanoids: the ones that aren't players' (see walkers.rs), walking to places, their states, and
-- finding the way round things.
local R = ...
local N, HOOKS, methods, props = R.N, R.HOOKS, R.methods, R.props
local wrap, check, id_of, class_of, fire, changed = R.wrap, R.check, R.id_of, R.class_of, R.fire, R.changed
local enum_name, set_prop, lua_props = R.enum_name, R.set_prop, R.lua_props
local State = Enum.HumanoidStateType

for key, v in pairs({ AutoJumpEnabled = true, BreakJointsOnDeath = true, RequiresNeck = true, MaxSlopeAngle = 89, UseJumpPower = true, CameraOffset = Vector3.zero, WalkToPoint = Vector3.zero }) do
	if R.PROP_DEFAULTS.Humanoid[key] == nil then R.PROP_DEFAULTS.Humanoid[key] = v end
end

-- ---- an NPC's Humanoid ----

function HOOKS.npc_get(id, key)
	if class_of(id) ~= "Humanoid" then return nil end
	if key == "RootPart" then local root = N.root_part(N.parent(id)) return root and wrap(root) end
	if key == "MoveDirection" or key == "Jump" or key == "FloorMaterial" then
		if not N.is_walker(id) then return nil end
		local x, y, z, jump, airborne, _, floor = N.humanoid_motion(id)
		if key == "Jump" then return jump end
		if key == "MoveDirection" then return Vector3.new(x, y, z) end
		return Enum.Material[if airborne then "Air" elseif floor and floor ~= "" then floor else "Plastic"]
	end
	if key == "SeatPart" then local seat = N.seat_of(id) return seat and wrap(seat) end
	if key == "Sit" and N.is_walker(id) then return N.seat_of(id) ~= nil end
	return nil
end
function HOOKS.npc_set(id, key, v)
	if key == "Jump" then N.humanoid_jump(id, v) return true end
	if key == "Sit" and not v and N.seat_of(id) then N.sit(N.seat_of(id), nil) return true end
	return false
end
-- dead, it falls apart (unless it's told not to)
function HOOKS.npc_died(id)
	local humanoid = wrap(id)
	local model = humanoid.Parent
	fire(id, "StateChanged", State.Running, State.Dead)
	if not model or R.side() == "client" or humanoid.BreakJointsOnDeath == false then return end
	set_prop(id, "Dead", true)
	for _, d in ipairs(model:GetDescendants()) do
		if d:IsA("Motor6D") or d.ClassName == "Weld" or d.ClassName == "WeldConstraint" or d:IsA("BallSocketConstraint") then
			if not d:FindFirstAncestorOfClass("Accessory") then d:Destroy() end
		elseif d:IsA("BasePart") and d.Name ~= "HumanoidRootPart" and not d:FindFirstAncestorOfClass("Accessory") then
			d.CanCollide = true
		end
	end
end

-- ---- walking to places ----

local walking = {} -- Humanoid's id -> where to
HOOKS.walking = walking
function HOOKS.walk_to(id, position, part)
	local entry = R.player_entry(id)
	if entry and R.only_side() == "server" then
		HOOKS.send("walk_to", id, entry.player, position, part and id_of(part))
		return
	end
	walking[id] = { to = position, part = part, till = R.now() + 8, part_at = part and part.CFrame:PointToObjectSpace(position) }
	if not entry and not N.is_walker(id) then
		-- (held in place by an anchored part, or only just made: it may yet be let go)
		walking[id].waiting = R.now() + 0.5
	end
end
HOOKS.messages.walk_to = function(id, _, position, part) HOOKS.walk_to(id, position, part and wrap(part)) end
local function arrived(id, reached)
	walking[id] = nil
	if N.exists(id) then
		N.humanoid_walk(id, 0, 0, 0)
		fire(id, "MoveToFinished", reached)
	end
end
local function step_walking()
	for id, w in pairs(table.clone(walking)) do
		local entry = R.player_entry(id)
		local root = N.exists(id) and (entry and entry.root or N.root_part(N.parent(id)))
		if not root then
			walking[id] = nil
		elseif w.waiting and not N.is_walker(id) then
			if R.now() > w.waiting then arrived(id, false) end
		else
			w.waiting = nil
			local goal = if w.part and N.exists(rawget(w.part, "__id")) then w.part.CFrame:PointToWorldSpace(w.part_at) else w.to
			local x, y, z = N.humanoid_motion(id)
			local way = (goal - wrap(root).Position) * Vector3.new(1, 0, 1)
			if entry and w.going and (Vector3.new(x, y, z) - w.going).Magnitude > 0.01 and Vector3.new(x, y, z).Magnitude > 0.1 then
				walking[id] = nil -- the player's walking it themself
			elseif way.Magnitude < 1 then
				arrived(id, true)
			elseif R.now() > w.till then
				arrived(id, false)
			else
				N.humanoid_walk(id, way.Unit.X, 0, way.Unit.Z)
				if entry then w.going = nil end
			end
		end
	end
end

-- ---- states ----

local LIMP = { Physics = true, Ragdoll = true, FallingDown = true, PlatformStanding = true }
function methods:ChangeState(state)
	local id, name = check(self), enum_name(state)
	if name == "Dead" then self.Health = 0 return end
	-- (anything but sitting gets up from its seat: how cars that turn jumping off let people out)
	local seat = name ~= "Seated" and N.seat_of(id)
	if seat then N.sit(seat, nil) end
	if name == "Jumping" then N.humanoid_leap(id) end
	local limp = LIMP[name] == true
	if limp or name == "GettingUp" or name == "Running" or name == "Jumping" or name == "Freefall" or name == "Landed" then
		local was = props[id] and props[id].LimpState
		if limp ~= (was ~= nil) then set_prop(id, "Limp", limp or nil) end
		lua_props(id).LimpState = if limp then name else nil
		if limp then fire(id, if name == "Ragdoll" then "Ragdoll" elseif name == "FallingDown" then "FallingDown" else "PlatformStanding", true) end
		if name == "GettingUp" and was then fire(id, "GettingUp", true) end
	end
end
function methods:GetState() return R.humanoid_state(check(self)) end
function methods:SetStateEnabled(state, on)
	local id, name = check(self), enum_name(state)
	local list = {}
	for s in string.gmatch(R.decode(N.prop(id, "StatesOff", false)) or "", "[^,]+") do if s ~= name then table.insert(list, s) end end
	if not on then table.insert(list, name) end
	set_prop(id, "StatesOff", if #list > 0 then table.concat(list, ",") else nil)
	fire(id, "StateEnabledChanged", state, on)
end
function methods:GetStateEnabled(state)
	local off = "," .. (R.decode(N.prop(check(self), "StatesOff", false)) or "") .. ","
	return not off:find("," .. enum_name(state) .. ",", 1, true)
end

local states = {} -- Humanoid's id -> the state it was last in
table.insert(HOOKS.step, function()
	local news = N.walker_news()
	for i = 1, #news, 3 do
		local id, name, pace = news[i], news[i + 1], news[i + 2]
		local state, was = State[name], states[id] or State.None
		states[id] = state
		if was ~= state then
			fire(id, "StateChanged", was, state)
			fire(id, "FreeFalling", name == "Freefall")
			fire(id, "Jumping", name == "Jumping")
			fire(id, "Climbing", if name == "Climbing" then 10 else 0)
			fire(id, "Swimming", if name == "Swimming" then 16 else 0)
			fire(id, "Seated", name == "Seated", if name == "Seated" and N.seat_of(id) then wrap(N.seat_of(id)) else nil)
			changed(id, "FloorMaterial")
		end
		fire(id, "Running", pace)
		changed(id, "MoveDirection")
	end
	for _, model in ipairs(N.walkers_fallen()) do
		local m = wrap(model)
		local humanoid = m:FindFirstChildOfClass("Humanoid")
		if humanoid then humanoid.Health = 0 end
		m:Destroy()
	end
	step_walking()
end)

-- ---- finding the way ----

local Path = { __type = "Path" }
Path.__index = Path
R.EVENTS.StateEnabledChanged = true
PathWaypoint = { new = function(position, action, label)
	return setmetatable({ Position = position, Action = action or Enum.PathWaypointAction.Walk, Label = label or "" }, { __type = "PathWaypoint" })
end }
local service = game:GetService("PathfindingService")
local watched = setmetatable({}, { __mode = "k" }) -- paths someone waits for Blocked on
function methods:CreatePath(agent)
	agent = agent or {}
	local numbers, costs = {}, {}
	for _, key in ipairs({ "AgentRadius", "AgentHeight", "WaypointSpacing" }) do numbers[key] = agent[key] end
	numbers.AgentCanJump = if agent.AgentCanJump == false then 0 else 1
	for label, cost in pairs(agent.Costs or {}) do costs[enum_name(label) or label] = cost end
	local path = setmetatable({ Status = Enum.PathStatus.NoPath, Blocked = R.new_signal(), Unblocked = R.new_signal(), numbers = numbers, costs = costs, points = {} }, Path)
	watched[path] = true
	return path
end
function Path:ComputeAsync(from, to)
	local whole, way = N.find_path(from.X, from.Y, from.Z, to.X, to.Y, to.Z, self.numbers, self.costs)
	self.points = {}
	if whole then
		for i = 1, #way, 5 do
			table.insert(self.points, PathWaypoint.new(Vector3.new(way[i], way[i + 1], way[i + 2]), Enum.PathWaypointAction[way[i + 3]], way[i + 4]))
		end
	end
	self.Status = if whole then Enum.PathStatus.Success else Enum.PathStatus.NoPath
	self.blocked = nil
end
function Path:GetWaypoints() return table.clone(self.points) end
function Path:GetPointCoordinates() local list = {} for i, p in ipairs(self.points) do list[i] = p.Position end return list end
-- the first stretch after `start` with something new in the way, or -1
function Path:CheckOcclusionAsync(start)
	local people = {}
	for _, id in ipairs(N.instances_of("Humanoid")) do table.insert(people, wrap(N.parent(id))) end
	local params = RaycastParams.new()
	params.FilterDescendantsInstances, params.RespectCanCollide = people, true
	for i = math.max(start or 1, 1), #self.points - 1 do
		local a, b = self.points[i], self.points[i + 1]
		if b.Action == Enum.PathWaypointAction.Walk and workspace:Raycast(a.Position + Vector3.yAxis * 2.5, b.Position - a.Position, params) then return i + 1 end
	end
	return -1
end
function Path:Destroy() watched[self] = nil self.points = {} end
function methods:FindPathAsync(from, to)
	local path = methods.CreatePath(self)
	path:ComputeAsync(from, to)
	return path
end
methods.ComputeRawPathAsync, methods.ComputeSmoothPathAsync = methods.FindPathAsync, methods.FindPathAsync
local looked = 0
table.insert(HOOKS.step, function()
	if R.now() - looked < 0.5 then return end
	looked = R.now()
	for path in pairs(watched) do
		if #path.points > 1 and path.Blocked:has_listeners() then
			local at = path:CheckOcclusionAsync(1)
			if at > 0 and not path.blocked then path.Blocked:Fire(at) elseif at < 0 and path.blocked then path.Unblocked:Fire(1) end
			path.blocked = at > 0
		end
	end
end)
