--!nocheck
-- Things dragged with the mouse: parts and models with a DragDetector in them, and GUI objects
-- with a UIDragDetector. A part's player says where they point; the server moves it (or with
-- RunLocally, their own machine).
local R = ...
local N, HOOKS, methods, GUI = R.N, R.HOOKS, R.methods, R.GUI
local wrap, check, class_of, fire, changed = R.wrap, R.check, R.class_of, R.fire, R.changed
local enum_name, lua_props = R.enum_name, R.lua_props

for _, event in ipairs({ "DragStart", "DragContinue", "DragEnd" }) do R.EVENTS[event] = true end
local FREE = Vector3.zero
R.PROP_DEFAULTS.DragDetector = {
	DragStyle = Enum.DragDetectorDragStyle.TranslatePlane, ResponseStyle = Enum.DragDetectorResponseStyle.Physical, PermissionPolicy = Enum.DragDetectorPermissionPolicy.Everybody,
	Axis = Vector3.yAxis, SecondaryAxis = Vector3.xAxis, Orientation = Vector3.zero, DragFrame = CFrame.new(), Enabled = true, RunLocally = false, MaxActivationDistance = 32,
	MinDragTranslation = FREE, MaxDragTranslation = FREE, MinDragAngle = 0, MaxDragAngle = 0, Responsiveness = 10, MaxForce = 1e7, MaxTorque = 1e5,
	ApplyAtCenterOfMass = false, CursorIcon = "", ActivatedCursorIcon = "", TrackballRadialPullFactor = 1, TrackballRollFactor = 1,
}
R.PROP_DEFAULTS.UIDragDetector = {
	DragStyle = Enum.UIDragDetectorDragStyle.TranslatePlane, ResponseStyle = Enum.UIDragDetectorResponseStyle.Offset, BoundingBehavior = Enum.UIDragDetectorBoundingBehavior.Automatic,
	DragAxis = Vector2.xAxis, DragRotation = 0, DragUDim2 = UDim2.new(), Enabled = true, MinDragTranslation = UDim2.new(), MaxDragTranslation = UDim2.new(), MinDragAngle = 0, MaxDragAngle = 0,
	CursorIcon = "", ActivatedCursorIcon = "", SelectionModeDragSpeed = UDim2.new(), DragRelativity = Enum.UIDragDetectorDragRelativity.Absolute, DragSpace = Enum.UIDragDetectorDragSpace.Parent,
}

-- what scripts add: limits on where it goes, a way of their own to say where it's dragged to
local own = {} -- detector -> { style, policy, limits }
local function own_of(id)
	own[id] = own[id] or { limits = {} }
	return own[id]
end
function methods:SetDragStyleFunction(f) own_of(check(self)).style = f end
function methods:SetPermissionPolicyFunction(f) own_of(check(self)).policy = f end
function methods:AddConstraintFunction(priority, f)
	local limits = own_of(check(self)).limits
	local entry = { priority = priority, f = f }
	table.insert(limits, entry)
	table.sort(limits, function(a, b) return a.priority < b.priority end)
	local connection = { Connected = true }
	connection.Disconnect = function()
		connection.Connected = false
		local i = table.find(limits, entry)
		if i then table.remove(limits, i) end
	end
	return setmetatable(connection, { __type = "RBXScriptConnection" })
end

-- ---- parts ----

local drags = {} -- detector -> the drag going on

-- what it moves: the part or model it's in, and the frame its axes are in
local function frame_of(detector)
	local to = detector.ReferenceInstance
	local frame = if not to then CFrame.new() elseif to:IsA("Attachment") then to.WorldCFrame elseif to:IsA("PVInstance") then to:GetPivot() else CFrame.new()
	local turn = detector.Orientation
	return frame * CFrame.fromOrientation(math.rad(turn.X), math.rad(turn.Y), math.rad(turn.Z))
end
function methods:GetReferenceFrame() return frame_of(self) end
local function on_plane(ray, at, normal)
	local facing = ray.Direction:Dot(normal)
	if math.abs(facing) < 1e-3 then return nil end
	local far = (at - ray.Origin):Dot(normal) / facing
	return far > 0 and far < 10000 and ray.Origin + ray.Direction * far or nil
end
local function on_line(ray, at, way)
	local across = ray.Origin - at
	local b = ray.Direction:Dot(way)
	local d = 1 - b * b
	if d < 1e-4 then return nil end
	return at + way * ((across:Dot(way) - b * across:Dot(ray.Direction)) / d)
end
local function limited(v, low, high) return if high > low then math.clamp(v, low, high) else v end

-- how far it's dragged since `drag` began (in the world), as its style has it
local function dragged(detector, drag, ray, view)
	local style = enum_name(detector.DragStyle)
	local axis = drag.frame:VectorToWorldSpace(detector.Axis).Unit
	if style == "BestForDevice" or style == "TranslatePlaneOrLine" then style = if math.abs(ray.Direction:Dot(axis)) > 0.25 then "TranslatePlane" else "TranslateLine" end
	if style == "TranslateLineOrPlane" then style = if math.abs(ray.Direction:Dot(axis)) > 0.9 then "TranslatePlane" else "TranslateLine" end
	if style == "Scriptable" then
		local f = own_of(rawget(detector, "__id")).style
		local to = f and f(ray)
		return to and drag.start:Inverse() * to, true
	end
	if style == "RotateAxis" or style == "RotateTrackball" then
		local middle = drag.start.Position
		local normal = if style == "RotateAxis" then axis else -view.LookVector
		local to = on_plane(ray, middle, normal)
		local from = on_plane(Ray.new(drag.ray.Origin, drag.ray.Direction), middle, normal)
		if not to or not from then return nil end
		local a, b = from - middle, to - middle
		if style == "RotateTrackball" then
			-- (a ball turned under the mouse: as far as the mouse goes across it)
			local move = to - from
			if move.Magnitude < 1e-4 then return CFrame.new() end
			return CFrame.fromAxisAngle(normal:Cross(move).Unit, move.Magnitude / math.max(drag.reach, 1))
		end
		if a.Magnitude < 1e-3 or b.Magnitude < 1e-3 then return nil end
		return CFrame.fromAxisAngle(axis, math.atan2(axis:Dot(a:Cross(b)), a:Dot(b)))
	end
	local to
	if style == "TranslateLine" then
		local from = on_line(drag.ray, drag.hit, axis)
		to = on_line(ray, drag.hit, axis)
		return to and CFrame.new(to - (from or drag.hit))
	end
	to = on_plane(ray, drag.hit, if style == "TranslateViewPlane" then -view.LookVector else axis)
	return to and CFrame.new(to - drag.hit)
end

local function move(detector, drag, ray, view)
	local id = rawget(detector, "__id")
	local step, whole = dragged(detector, drag, ray, view)
	if not step then return end
	-- since it was first dragged, in its own frame: what its limits are about, and DragFrame
	local goal
	if whole then
		goal = drag.start * step
	else
		goal = CFrame.new(drag.start.Position + step.Position) * step.Rotation * drag.start.Rotation
	end
	local frame, first = drag.frame, drag.first
	local moved = frame:VectorToObjectSpace(goal.Position - first.Position)
	local low, high = detector.MinDragTranslation, detector.MaxDragTranslation
	moved = Vector3.new(limited(moved.X, low.X, high.X), limited(moved.Y, low.Y, high.Y), limited(moved.Z, low.Z, high.Z))
	local turn = frame.Rotation:Inverse() * goal.Rotation * first.Rotation:Inverse() * frame.Rotation
	if detector.MaxDragAngle > detector.MinDragAngle then
		local around, angle = turn:ToAxisAngle()
		local axis = detector.Axis.Unit
		angle *= math.sign(around:Dot(axis))
		turn = CFrame.fromAxisAngle(axis, math.rad(math.clamp(math.deg(angle), detector.MinDragAngle, detector.MaxDragAngle)))
	end
	local motion = turn + moved
	for _, limit in ipairs(own_of(id).limits) do motion = limit.f(motion) or motion end
	lua_props(id).DragFrame = motion
	changed(id, "DragFrame")
	if enum_name(detector.ResponseStyle) == "Custom" then return end
	goal = CFrame.new(first.Position + frame:VectorToWorldSpace(motion.Position)) * (frame.Rotation * motion.Rotation * frame.Rotation:Inverse() * first.Rotation)
	local what = drag.what
	local now = what:GetPivot()
	local dt = math.max(R.now() - drag.when, 1 / 240)
	drag.when = R.now()
	if enum_name(detector.ResponseStyle) == "Physical" and not drag.anchored then
		-- (it's drawn along, quicker the more responsive it is)
		goal = now:Lerp(goal, 1 - math.exp(-detector.Responsiveness * 3 * dt))
		drag.speed = (goal.Position - now.Position) / dt
	end
	what:PivotTo(goal)
	if not drag.anchored then
		for _, part in ipairs(drag.parts) do part.AssemblyLinearVelocity = Vector3.zero end
	end
end

local function start(detector, player, part, ray, hit, view)
	local id, what = rawget(detector, "__id"), detector.Parent
	if not what or not what:IsA("PVInstance") or drags[id] then return end
	local kept = lua_props(id)
	local at = what:GetPivot()
	local frame = frame_of(detector)
	if not kept.__first then kept.__first = at end
	local parts = if what:IsA("BasePart") then { what } else {}
	for _, p in ipairs(what:GetDescendants()) do if p:IsA("BasePart") then table.insert(parts, p) end end
	local root = if what:IsA("BasePart") then what else what.PrimaryPart or parts[1]
	drags[id] = { what = what, start = at, first = kept.__first, frame = frame, ray = ray, hit = hit, player = player, parts = parts,
		anchored = not root or root.Anchored, reach = math.max((hit - at.Position).Magnitude, 1), when = R.now() }
	fire(id, "DragStart", player, ray, view, CFrame.new(hit), part, nil, false)
end
local function stop(detector)
	local id = rawget(detector, "__id")
	local drag = drags[id]
	if not drag then return end
	drags[id] = nil
	-- let go, it flies on as it went
	if drag.speed and not drag.anchored and N.exists(rawget(drag.what, "__id")) then
		for _, part in ipairs(drag.parts) do part.AssemblyLinearVelocity = drag.speed end
	end
	fire(id, "DragEnd", drag.player)
end
local function go_on(detector, ray, view)
	local drag = drags[rawget(detector, "__id")]
	if not drag then return end
	if not N.exists(rawget(drag.what, "__id")) then return stop(detector) end
	move(detector, drag, ray, view)
	fire(rawget(detector, "__id"), "DragContinue", drag.player, ray, view, nil, false)
end
function methods:RestartDrag()
	local drag = drags[check(self)]
	if drag then drag.start, drag.frame, drag.ray = drag.what:GetPivot(), frame_of(self), drag.last or drag.ray end
end

local function allowed(detector, player, part)
	if not detector.Enabled then return false end
	local policy = enum_name(detector.PermissionPolicy)
	if policy == "Nobody" then return false end
	local f = own_of(rawget(detector, "__id")).policy
	return not (policy == "Scriptable" and f) or f(player, part) == true
end

-- what a player's machine says: where they point while they drag
HOOKS.messages.drag = function(id, e, what, part, origin, way, hit, view)
	if R.side() ~= "server" or not e or not N.exists(id) or class_of(id) ~= "DragDetector" then return end
	local detector, player = wrap(id), wrap(e.player)
	local drag = drags[id]
	if what == "stop" then
		if drag and drag.player == player then stop(detector) end
		return
	end
	if typeof(origin) ~= "Vector3" or typeof(way) ~= "Vector3" or typeof(view) ~= "CFrame" or way.Magnitude < 0.5 then return end
	local ray = Ray.new(origin, way.Unit)
	if what == "start" and not drag and typeof(hit) == "Vector3" then
		local touched = type(part) == "number" and N.exists(part) and wrap(part)
		local here = e.character and wrap(e.character):GetPivot().Position
		if not touched or not touched:IsDescendantOf(detector.Parent) and touched ~= detector.Parent then return end
		if not here or (hit - here).Magnitude > detector.MaxActivationDistance + 12 or not allowed(detector, player, touched) then return end
		start(detector, player, touched, ray, hit, view)
	elseif what == "move" and drag and drag.player == player then
		go_on(detector, ray, view)
	end
end

local held, sent = nil, 0
local was_down = false
local function detector_of(part)
	while part and part ~= workspace do
		local found = part:FindFirstChildOfClass("DragDetector")
		if found then return found end
		part = part.Parent
	end
end
table.insert(HOOKS.step, function()
	if R.only_side() == "server" then return end
	local _, _, down = N.mouse()
	local press = down and not was_down
	was_down = down
	if not held and not press then return end
	local e = R.me()
	if not e or not workspace.CurrentCamera then return end
	local player = wrap(e.player)
	local mouse = player:GetMouse()
	local ray, view = mouse.UnitRay, workspace.CurrentCamera.CFrame
	local function tell(what, ...) HOOKS.send("drag", rawget(held, "__id"), nil, what, ...) end
	if press and not R.mouse_on_gui() then
		local target = mouse.Target
		local found = target and detector_of(target)
		local here = wrap(e.character):GetPivot().Position
		if not found or (mouse.Hit.Position - here).Magnitude > found.MaxActivationDistance or not allowed(found, player, target) then return end
		held = found
		HOOKS.dragging = true
		local hit = mouse.Hit.Position
		if found.RunLocally or R.only_side() ~= "client" then
			start(found, player, target, ray, hit, view)
		else
			fire(rawget(found, "__id"), "DragStart", player, ray, view, CFrame.new(hit), target, nil, false)
			tell("start", rawget(target, "__id"), ray.Origin, ray.Direction, hit, view)
		end
		return
	end
	if not held then return end
	local gone = not N.exists(rawget(held, "__id"))
	local here = gone or held.RunLocally or R.only_side() ~= "client"
	if gone or not down then
		HOOKS.dragging = false
		if not gone then
			if here then stop(held) else
				fire(rawget(held, "__id"), "DragEnd", player)
				tell("stop")
			end
		end
		held = nil
	elseif here then
		go_on(held, ray, view)
	elseif R.now() - sent > 1 / 40 then
		sent = R.now()
		fire(rawget(held, "__id"), "DragContinue", player, ray, view, nil, false)
		tell("move", nil, ray.Origin, ray.Direction, nil, view)
	end
end)

-- ---- GUI objects ----

local dragging = nil
local function ui_start(object, detector, x, y)
	local middle = object.AbsolutePosition + object.AbsoluteSize / 2
	dragging = { object = object, detector = detector, from = Vector2.new(x, y), at = object.Position, turn = object.Rotation, middle = middle, corner = object.AbsolutePosition,
		base = detector and lua_props(rawget(detector, "__id")).DragUDim2 or UDim2.new(), spun = detector and lua_props(rawget(detector, "__id")).DragRotation or 0 }
	if detector then fire(rawget(detector, "__id"), "DragStart", dragging.from) end
end
-- kept inside `bounds` all over
local function kept_in(bounds, object, corner, by)
	local low, size = bounds.AbsolutePosition, bounds.AbsoluteSize - object.AbsoluteSize
	local function one(c, b, l, s) return math.clamp(c + b, l, l + math.max(s, 0)) - c end
	return Vector2.new(one(corner.X, by.X, low.X, size.X), one(corner.Y, by.Y, low.Y, size.Y))
end
local function ui_move(x, y)
	local d = dragging
	local object, detector = d.object, d.detector
	local to = Vector2.new(x, y)
	if to == d.last then return end
	d.last = to
	if not detector then
		local by = to - d.from
		object.Position = d.at + UDim2.fromOffset(by.X, by.Y)
		return
	end
	local id = rawget(detector, "__id")
	local style, response = enum_name(detector.DragStyle), enum_name(detector.ResponseStyle)
	if style == "Rotate" then
		local a, b = d.from - d.middle, to - d.middle
		local turn = math.deg(math.atan2(a.X * b.Y - a.Y * b.X, a:Dot(b)))
		local all = limited(d.spun + turn, detector.MinDragAngle, detector.MaxDragAngle)
		lua_props(id).DragRotation = all
		if response:sub(1, 6) ~= "Custom" then object.Rotation = d.turn + all - d.spun end
	else
		local by = to - d.from
		if style == "TranslateLine" then
			local axis = detector.DragAxis.Unit
			by = axis * by:Dot(axis)
		end
		if style == "Scriptable" then
			local f = own_of(id).style
			local goal = f and f(to)
			by = if typeof(goal) == "UDim2" then Vector2.new(goal.X.Offset, goal.Y.Offset) elseif typeof(goal) == "Vector2" then goal else Vector2.zero
		end
		if detector.BoundingUI then by = kept_in(detector.BoundingUI, object, d.corner, by) end
		local holder = object.Parent
		local size = if holder and holder:IsA("GuiObject") then holder.AbsoluteSize else workspace.CurrentCamera.ViewportSize
		local scaled = response:find("Scale") ~= nil
		local move = if scaled then UDim2.fromScale(by.X / math.max(size.X, 1), by.Y / math.max(size.Y, 1)) else UDim2.fromOffset(by.X, by.Y)
		local low, high = detector.MinDragTranslation, detector.MaxDragTranslation
		local function one(all, low_, high_, across)
			local px = all.Scale * across + all.Offset
			local held_to = limited(px, low_.Scale * across + low_.Offset, high_.Scale * across + high_.Offset)
			if held_to == px then return all end
			return if scaled then UDim.new(held_to / math.max(across, 1), 0) else UDim.new(0, held_to)
		end
		local all = d.base + move
		all = UDim2.new(one(all.X, low.X, high.X, size.X), one(all.Y, low.Y, high.Y, size.Y))
		for _, limit in ipairs(own_of(id).limits) do
			all = limit.f(all, 0) or all
		end
		lua_props(id).DragUDim2 = all
		changed(id, "DragUDim2")
		if response:sub(1, 6) ~= "Custom" then object.Position = d.at + (all - d.base) end
	end
	fire(id, "DragContinue", to)
end
local function drags_gui(detector)
	local parent = detector.Parent
	local id = parent and rawget(parent, "__id")
	if id and not GUI.drags[id] then GUI.drags[id], GUI.moved[id] = true, true end
end
HOOKS.parented.UIDragDetector = drags_gui
-- (those that came with the place, or in a copy of something)
local looked = -math.huge
table.insert(HOOKS.step, function()
	if R.now() - looked < 0.5 then return end
	looked = R.now()
	for _, id in ipairs(N.instances_of("UIDragDetector")) do drags_gui(wrap(id)) end
end)
-- pressed on this GUI object: it, or the nearest one it's in, may be dragged
function HOOKS.pressed_gui(id)
	local object = wrap(id)
	local x, y = N.mouse()
	y -= GUI.TOP
	while object and object:IsA("GuiObject") do
		local detector = object:FindFirstChildOfClass("UIDragDetector")
		if detector and detector.Enabled then return ui_start(object, detector, x, y) end
		if object.Draggable and object.Active then return ui_start(object, nil, x, y) end
		object = object.Parent
	end
end
table.insert(HOOKS.step, function()
	if not dragging then return end
	local x, y, down = N.mouse()
	y -= GUI.TOP
	local detector = dragging.detector
	local gone = not N.exists(rawget(dragging.object, "__id")) or detector and not N.exists(rawget(detector, "__id"))
	if down and not gone then return ui_move(x, y) end
	dragging = nil
	if detector and not gone then fire(rawget(detector, "__id"), "DragEnd", Vector2.new(x, y)) end
end)
