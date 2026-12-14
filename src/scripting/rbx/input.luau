--!nocheck
-- Keyboard, mouse, gamepads and fingers: UserInputService, ContextActionService, haptics, typing
-- in TextBoxes, choosing GUI with a gamepad, and a phone's thumbstick and jump button.
local R = ...
local N, HOOKS, GUI, methods, special, props = R.N, R.HOOKS, R.GUI, R.methods, R.special, R.props
local KEYS, DIGITS, engine_key, input_object = R.KEYS, R.DIGITS, R.engine_key, R.input_object
local wrap, check, fire, changed, enum_name, make, spawn = R.wrap, R.check, R.fire, R.changed, R.enum_name, R.make, R.spawn
local uis = game:GetService("UserInputService")
local uis_id = rawget(uis, "__id")
local State = Enum.UserInputState

HOOKS.inputs = { MouseMovement = input_object("MouseMovement", "Unknown", true) } -- name -> the InputObject it last began
local inputs = HOOKS.inputs
local was = {}    -- name -> held last frame
local last_type = Enum.UserInputType.None
local delta = Vector2.zero
local pads, pad_ids = {}, {} -- gamepad number -> its id, buttons and axes
local touch_screen = false
local PADS = { "Gamepad1", "Gamepad2", "Gamepad3", "Gamepad4" }
local PAD_BUTTONS = { "ButtonA", "ButtonB", "ButtonX", "ButtonY", "ButtonSelect", "", "ButtonStart", "ButtonL3", "ButtonR3", "ButtonL1", "ButtonR1",
	"DPadUp", "DPadDown", "DPadLeft", "DPadRight" }
local MOVES = { W = true, A = true, S = true, D = true, Up = true, Down = true, Left = true, Right = true, Space = true, ButtonA = true, I = true, O = true }

-- ---- actions bound to keys ----

local bound, bound_count = {}, 0 -- name -> { fn, keys, priority, number, button }
local PLAYER_ACTIONS = { CharacterForward = { "W", "Up" }, CharacterBackward = { "S", "Down" }, CharacterLeft = { "A", "Left" }, CharacterRight = { "D", "Right" },
	CharacterJump = { "Space", "ButtonA" } }
local function means(key, input)
	if key == input.KeyCode then return input.KeyCode ~= Enum.KeyCode.Unknown end
	if key == input.UserInputType then return true end
	local list = PLAYER_ACTIONS[enum_name(key)]
	return list ~= nil and table.find(list, enum_name(input.KeyCode)) ~= nil
end
-- the bound actions hear of it, the first in line first, until one takes it. True: one did.
local function act(input, state)
	if next(bound) == nil then return false end
	local line = {}
	for name, a in pairs(bound) do
		for _, key in ipairs(a.keys) do
			if means(key, input) then table.insert(line, a) break end
		end
	end
	table.sort(line, function(a, b) if a.priority ~= b.priority then return a.priority > b.priority end return a.number > b.number end)
	for _, a in ipairs(line) do
		local result
		spawn(function() result = a.fn(a.name, state, input) end, a.name)
		if result ~= Enum.ContextActionResult.Pass then return true end
	end
	return false
end
local function bind(name, fn, button, priority, keys)
	methods.UnbindAction(nil, name)
	bound_count += 1
	bound[name] = { name = name, fn = fn, keys = keys, number = bound_count, priority = if type(priority) == "number" then priority else priority.Value }
	if button then HOOKS.touch_button(bound[name]) end
end
function methods:BindAction(name, fn, button, ...) bind(name, fn, button, 2000, { ... }) end
function methods:BindActionAtPriority(name, fn, button, priority, ...) bind(name, fn, button, priority, { ... }) end
function methods:UnbindAction(name)
	local a = bound[name]
	if not a then return end
	bound[name] = nil
	if a.button then a.button:Destroy() end
	for key, held in pairs(was) do
		local input = held and inputs[key]
		if input then
			for _, k in ipairs(a.keys) do
				if means(k, input) then
					N.sink(engine_key(key), false)
					spawn(a.fn, name, name, State.Cancel, input)
					break
				end
			end
		end
	end
end
function methods:UnbindAllActions() for name in pairs(table.clone(bound)) do methods.UnbindAction(nil, name) end end
local function info(a) return a and { priorityLevel = a.priority, createTouchButton = a.button ~= nil, inputTypes = a.keys, title = a.title } end
function methods:GetBoundActionInfo(name) return info(bound[name]) or {} end
function methods:GetAllBoundActionInfo()
	local out = {}
	for name, a in pairs(bound) do out[name] = info(a) end
	return out
end
function methods:GetButton(name) return bound[name] and bound[name].button end
local function on_button(name, f)
	local a = bound[name]
	if a and a.button then f(a.button, a) end
end
function methods:SetTitle(name, title) on_button(name, function(b, a) a.title = title b.Text = title end) end
function methods:SetImage(name, image) on_button(name, function(b) b.Picture.Image = image end) end
function methods:SetPosition(name, at) on_button(name, function(b) b.Position = at end) end
function methods:SetDescription() end

-- ---- what's pressed ----

local function sent(event, input, taken) fire(uis_id, event, input, taken) end
-- something went down or came up: actions first, then whoever listens
local function pressed(name, kind, key, held, taken, at)
	local input
	if held then
		input = input_object(kind, key, true, at)
		inputs[name] = input
	else
		input = inputs[name] or input_object(kind, key, false, at)
		input.UserInputState = State.End
		if at then input.Position = at end
	end
	was[name] = held
	if not taken then
		taken = act(input, input.UserInputState)
		if MOVES[name] then N.sink(engine_key(name), taken and held) end
	end
	if Enum.UserInputType[kind] ~= last_type then
		last_type = Enum.UserInputType[kind]
		fire(uis_id, "LastInputTypeChanged", last_type)
	end
	sent(if held then "InputBegan" else "InputEnded", input, taken)
	if not held and rawget(input, "Changed") then input.Changed:Fire("UserInputState") end
	return input
end
local function moved(name, kind, key, at, by, taken)
	local input = inputs[name]
	if not input then
		input = input_object(kind, key, true, at)
		inputs[name] = input
	end
	input.UserInputState, input.Position, input.Delta = State.Change, at, by
	if not taken then taken = act(input, State.Change) end
	sent("InputChanged", input, taken)
	if rawget(input, "Changed") then input.Changed:Fire("Position") end
end

local function keyboard()
	local typing = R.typing()
	if not HOOKS.hears_keys() then return end
	for _, name in ipairs(KEYS) do
		local held = N.key(engine_key(name))
		if held ~= (was[name] or false) then
			pressed(name, "Keyboard", name, held, typing)
			if held and name == "Space" and not typing then fire(uis_id, "JumpRequest") end
		end
	end
end
-- (asking for a hundred keys is only worth it when somebody listens)
function HOOKS.hears_keys()
	if next(bound) ~= nil then return true end
	for _, event in ipairs({ "InputBegan", "InputEnded", "JumpRequest" }) do
		if R.get_signal(uis_id, event):has_listeners() then return true end
	end
	return false
end

local mouse_was = Vector2.zero
local function mouse()
	local x, y, left, _, right, _, wheel = N.mouse()
	local dx, dy, middle, _, pinched = N.pointer()
	delta = Vector2.new(dx, dy)
	local at = Vector3.new(x, y - GUI.TOP, 0)
	local over = R.mouse_on_gui()
	HOOKS.mouse_moved = x ~= mouse_was.X or y ~= mouse_was.Y or dx ~= 0 or dy ~= 0
	if HOOKS.mouse_moved then
		mouse_was = Vector2.new(x, y)
		moved("MouseMovement", "MouseMovement", "Unknown", at, Vector3.new(dx, dy, 0), false)
	end
	-- (a finger's press is a mouse button's too, for the GUI: scripts hear of the finger)
	if not HOOKS.touching then
		for button, held in pairs({ MouseButton1 = left, MouseButton2 = right, MouseButton3 = middle }) do
			if held ~= (was[button] or false) then pressed(button, button, "Unknown", held, over, at) end
		end
	end
	if wheel ~= 0 then moved("MouseWheel", "MouseWheel", "Unknown", Vector3.new(x, y - GUI.TOP, math.sign(wheel)), Vector3.zero, over) end
	if wheel ~= 0 or pinched ~= 0 then fire(uis_id, "PointerAction", wheel, Vector2.zero, pinched, over) end
end

-- ---- gamepads ----

local function gamepads()
	local now = N.pads()
	if #now == 0 and next(pads) == nil then return end
	local seen = {}
	for _, p in ipairs(now) do
		local i = pad_ids[p[1]]
		if not i then
			i = 1
			while pads[i] do i += 1 end
			pad_ids[p[1]] = i
			pads[i] = { buttons = 0, axes = { 0, 0, 0, 0, 0, 0 } }
			if PADS[i] then
				changed(uis_id, "GamepadEnabled")
				fire(uis_id, "GamepadConnected", Enum.UserInputType[PADS[i]])
			end
		end
		seen[i] = true
		local kind, pad = PADS[i], pads[i]
		pad.id = p[1]
		if kind then
			for b, name in ipairs(PAD_BUTTONS) do
				local held = bit32.btest(p[2], bit32.lshift(1, b - 1))
				if name ~= "" and held ~= bit32.btest(pad.buttons, bit32.lshift(1, b - 1)) then
					pressed(name, kind, name, held, held and HOOKS.pad_chose(name))
				end
			end
			for s, name in ipairs({ "Thumbstick1", "Thumbstick2" }) do
				local a, b = s * 2 + 1, s * 2 + 2
				local x, y = p[a], p[b]
				if math.abs(x) < 0.1 and math.abs(y) < 0.1 then x, y = 0, 0 end
				if x ~= pad.axes[a - 2] or y ~= pad.axes[b - 2] then
					local at = Vector3.new(x, -y, 0)
					moved(name, kind, name, at, at - Vector3.new(pad.axes[a - 2], -pad.axes[b - 2], 0), false)
					pad.axes[a - 2], pad.axes[b - 2] = x, y
				end
			end
			for t, name in ipairs({ "ButtonL2", "ButtonR2" }) do
				local value, before = p[6 + t], pad.axes[4 + t]
				if value ~= before then
					pad.axes[4 + t] = value
					local at = Vector3.new(0, 0, value)
					if value > 0.5 and before <= 0.5 then pressed(name, kind, name, true, false, at)
					elseif value <= 0.5 and before > 0.5 then pressed(name, kind, name, false, false, at)
					else moved(name, kind, name, at, Vector3.new(0, 0, value - before), false) end
				end
			end
		end
		pad.buttons = p[2]
	end
	for id, i in pairs(table.clone(pad_ids)) do
		if not seen[i] then
			pad_ids[id], pads[i] = nil, nil
			changed(uis_id, "GamepadEnabled")
			if PADS[i] then fire(uis_id, "GamepadDisconnected", Enum.UserInputType[PADS[i]]) end
		end
	end
end
local function pad_of(which) return pads[table.find(PADS, enum_name(which)) or 0] end
local function connected()
	local out = {}
	for i, name in ipairs(PADS) do if pads[i] then table.insert(out, Enum.UserInputType[name]) end end
	return out
end
methods.GetConnectedGamepads = connected
methods.GetNavigationGamepads = connected
function methods:GetGamepadConnected(which) return pad_of(which) ~= nil end
function methods:IsGamepadButtonDown(which, key) return pad_of(which) ~= nil and was[enum_name(key)] == true end
function methods:GetSupportedGamepadKeyCodes(which)
	local out = { Enum.KeyCode.Thumbstick1, Enum.KeyCode.Thumbstick2, Enum.KeyCode.ButtonL2, Enum.KeyCode.ButtonR2 }
	for _, name in ipairs(PAD_BUTTONS) do if name ~= "" then table.insert(out, Enum.KeyCode[name]) end end
	return if pad_of(which) then out else {}
end
methods.GamepadSupports = function(_, which) return pad_of(which) ~= nil end
function methods:GetGamepadState(which)
	local pad, out = pad_of(which), {}
	if not pad then return out end
	local kind = enum_name(which)
	local function add(name, at, held) table.insert(out, input_object(kind, name, held, at)) end
	for b, name in ipairs(PAD_BUTTONS) do
		if name ~= "" then add(name, Vector3.zero, bit32.btest(pad.buttons, bit32.lshift(1, b - 1))) end
	end
	add("Thumbstick1", Vector3.new(pad.axes[1], -pad.axes[2], 0))
	add("Thumbstick2", Vector3.new(pad.axes[3], -pad.axes[4], 0))
	add("ButtonL2", Vector3.new(0, 0, pad.axes[5]), pad.axes[5] > 0.5)
	add("ButtonR2", Vector3.new(0, 0, pad.axes[6]), pad.axes[6] > 0.5)
	return out
end
-- shaking: each motor stays on until it's told otherwise (the engine is asked again as it fades)
local motors, shaken = {}, 0
function methods:IsVibrationSupported(which) return pad_of(which) ~= nil end
function methods:IsMotorSupported(which, motor) return pad_of(which) ~= nil and (enum_name(motor) == "Large" or enum_name(motor) == "Small") end
function methods:SetMotor(which, motor, value)
	local i = table.find(PADS, enum_name(which))
	if not i then return end
	motors[i] = motors[i] or {}
	motors[i][enum_name(motor)] = tonumber(value) or 0
	shaken = 0
end
function methods:GetMotor(which, motor)
	local m = motors[table.find(PADS, enum_name(which)) or 0]
	return m and m[enum_name(motor)] or 0
end
local function shake()
	if next(motors) == nil or R.now() - shaken < 0.4 then return end
	shaken = R.now()
	for i, m in pairs(motors) do
		local large, small = m.Large or 0, m.Small or 0
		if pads[i] then N.rumble(pads[i].id, large, small) end
		if large == 0 and small == 0 then motors[i] = nil end
	end
end
-- HapticEffect: a short shake of the first gamepad
do
	local LOOKS = { UIHover = { 0, 0.2, 0.05 }, UIClick = { 0.2, 0.4, 0.08 }, UINotification = { 0.4, 0.4, 0.3 }, GameplayExplosion = { 1, 1, 0.5 }, GameplayCollision = { 0.6, 0.3, 0.15 } }
	function HOOKS.haptic(effect)
		local look = LOOKS[enum_name(effect.Type)] or { 0.5, 0.5, 0.2 }
		local pad = Enum.UserInputType.Gamepad1
		methods.SetMotor(nil, pad, "Large", look[1])
		methods.SetMotor(nil, pad, "Small", look[2])
		task.delay(look[3], function()
			methods.SetMotor(nil, pad, "Large", 0)
			methods.SetMotor(nil, pad, "Small", 0)
		end)
	end
end

-- choosing GUI with a gamepad: GuiService.SelectedObject, moved by the D-pad, pressed with A
local gui_service = game:GetService("GuiService")
local gui_id = rawget(gui_service, "__id")
local selected, outline = nil, nil
local function select_gui(object)
	if object == selected then return end
	local before = selected
	selected = object
	if before and N.exists(rawget(before, "__id")) then fire(rawget(before, "__id"), "SelectionLost") end
	if outline then outline:Destroy() outline = nil end
	if object then
		fire(rawget(object, "__id"), "SelectionGained")
		outline = make("UIStroke", object, { Name = "MobiusSelection", Color = Color3.fromRGB(255, 255, 255), Thickness = 3, ApplyStrokeMode = Enum.ApplyStrokeMode.Border })
	end
	changed(gui_id, "SelectedObject")
end
special.GuiService = {
	get = function(_, key)
		if key == "SelectedObject" then
			if selected and not N.exists(rawget(selected, "__id")) then selected = nil end
			return selected
		end
		-- (the top of the screen, beside the menu's button)
		if key == "TopbarInset" then return Rect.new(60, 0, N.viewport(), GUI.TOP) end
		if key == "AutoSelectGuiEnabled" or key == "GuiNavigationEnabled" then return true end
		if key == "MenuIsOpen" or key == "TouchControlsEnabled" then return false end
	end,
	set = function(_, key, v)
		if key == "SelectedObject" then select_gui(v) return true end
		return false
	end,
}
local WAYS = { DPadUp = { 0, -1, "NextSelectionUp" }, DPadDown = { 0, 1, "NextSelectionDown" }, DPadLeft = { -1, 0, "NextSelectionLeft" }, DPadRight = { 1, 0, "NextSelectionRight" } }
-- a button of the gamepad's, when something is selected. True: it was for the GUI.
function HOOKS.pad_chose(name)
	if name == "ButtonSelect" then
		local first = GUI.hits()[1]
		select_gui(if selected or not first then nil else wrap(first.id))
		return true
	end
	if not gui_service.SelectedObject then return false end
	local id = rawget(selected, "__id")
	if name == "ButtonA" then GUI.click(id, "Button1", input_object("Gamepad1", "ButtonA", true)) return true end
	if name == "ButtonB" then select_gui(nil) return true end
	local way = WAYS[name]
	if not way then return false end
	local told = selected[way[3]]
	if told then select_gui(told) return true end
	local from = selected.AbsolutePosition + selected.AbsoluteSize / 2 + Vector2.new(0, GUI.TOP)
	local best, best_at = nil, math.huge
	for _, hit in ipairs(GUI.hits()) do
		if hit.id ~= id and not hit.soft then
			local to = Vector2.new(hit.x + hit.w / 2, hit.y + hit.h / 2) - from
			local along, across = to.X * way[1] + to.Y * way[2], math.abs(to.X * way[2]) + math.abs(to.Y * way[1])
			if along > 1 and along + across * 2 < best_at then best, best_at = hit.id, along + across * 2 end
		end
	end
	if best then select_gui(wrap(best)) end
	return true
end

-- ---- fingers: what scripts hear, and the thumbstick, jump button and camera a phone has ----

local fingers = {} -- number -> { input, start, at, since, over (the GUI it began on), role }
local pinch = nil
local touch_gui, stick, knob, jump_button
local function touch_controls()
	local me = R.me()
	local gui = me and wrap(me.player):FindFirstChild("PlayerGui")
	if not gui or (touch_gui and N.exists(rawget(touch_gui, "__id"))) then return end
	local function round(parent, values)
		local b = make(values.Class or "Frame", parent, values.Props)
		make("UICorner", b, { CornerRadius = UDim.new(0.5, 0) })
		return b
	end
	touch_gui = make("ScreenGui", gui, { Name = "TouchGui", ResetOnSpawn = false, DisplayOrder = 4 })
	local look = { BackgroundColor3 = Color3.new(0, 0, 0), BackgroundTransparency = 0.6, BorderSizePixel = 0 }
	local function with(more) local t = table.clone(look) for k, v in pairs(more) do t[k] = v end return t end
	stick = round(touch_gui, { Props = with({ Name = "Thumbstick", Size = UDim2.fromOffset(130, 130), Position = UDim2.new(0, 40, 1, -180) }) })
	knob = round(stick, { Props = with({ Name = "Knob", Size = UDim2.fromOffset(56, 56), AnchorPoint = Vector2.new(0.5, 0.5), Position = UDim2.fromScale(0.5, 0.5), BackgroundColor3 = Color3.new(1, 1, 1) }) })
	jump_button = round(touch_gui, { Class = "TextButton", Props = with({ Name = "JumpButton", Size = UDim2.fromOffset(84, 84), Position = UDim2.new(1, -130, 1, -150), Text = "Jump",
		TextColor3 = Color3.new(1, 1, 1), TextSize = 20, Font = Enum.Font.SourceSansBold }) })
end
-- a button on the screen for an action bound with one
local touch_count = 0
function HOOKS.touch_button(a)
	if not touch_screen then return end
	touch_controls()
	if not touch_gui then return end
	touch_count += 1
	a.button = make("TextButton", touch_gui, { Name = a.name, Size = UDim2.fromOffset(60, 60), Position = UDim2.new(1, -130 - 70 * ((touch_count - 1) % 3 + 1), 1, -110), Text = "",
		BackgroundColor3 = Color3.new(0, 0, 0), BackgroundTransparency = 0.6, TextColor3 = Color3.new(1, 1, 1), TextSize = 18, Font = Enum.Font.SourceSansBold })
	make("UICorner", a.button, { CornerRadius = UDim.new(0.5, 0) })
	make("ImageLabel", a.button, { Name = "Picture", Size = UDim2.fromScale(0.7, 0.7), Position = UDim2.fromScale(0.15, 0.15), BackgroundTransparency = 1 })
	local function tell(held)
		spawn(a.fn, a.name, a.name, if held then State.Begin else State.End, input_object("Touch", "Unknown", held))
	end
	a.button.MouseButton1Down:Connect(function() tell(true) end)
	a.button.InputEnded:Connect(function(input) if input.UserInputType ~= Enum.UserInputType.MouseMovement then tell(false) end end)
end
local function in_box(object, at)
	local p, s = object.AbsolutePosition, object.AbsoluteSize
	return at.X >= p.X and at.Y >= p.Y and at.X < p.X + s.X and at.Y < p.Y + s.Y
end
local function touches()
	local now = N.fingers()
	HOOKS.touching = #now > 0 or next(fingers) ~= nil
	if not HOOKS.touching then return end
	touch_controls()
	local here, turning = {}, {}
	for _, f in ipairs(now) do
		local id, at = f[1], Vector2.new(f[2], f[3] - GUI.TOP)
		local at3 = Vector3.new(at.X, at.Y, 0)
		here[id] = true
		local t = fingers[id]
		if not t then
			local over = R.mouse_on_gui()
			local role = "camera"
			if over then role = "gui" end
			if stick and in_box(stick, at) then role = "stick" end
			if jump_button and in_box(jump_button, at) then role = "jump" end
			t = { input = pressed("Touch", "Touch", "Unknown", true, role ~= "camera", at3), start = at, at = at, since = R.now(), role = role }
			fingers[id] = t
			fire(uis_id, "TouchStarted", t.input, role ~= "camera")
		elseif at ~= t.at then
			local by = at - t.at
			inputs.Touch = t.input
			moved("Touch", "Touch", "Unknown", at3, Vector3.new(by.X, by.Y, 0), t.role ~= "camera")
			fire(uis_id, "TouchMoved", t.input, t.role ~= "camera")
			if t.role == "camera" and not HOOKS.dragging then table.insert(turning, { t, by }) end
			t.at = at
		end
		if t.role == "camera" and not t.long and R.now() - t.since > 0.5 and (at - t.start).Magnitude < 10 then
			t.long = true
			fire(uis_id, "TouchLongPress", { at }, State.Begin, false)
		end
	end
	for id, t in pairs(table.clone(fingers)) do
		if not here[id] then
			fingers[id] = nil
			inputs.Touch = t.input
			pressed("Touch", "Touch", "Unknown", false, t.role ~= "camera", Vector3.new(t.at.X, t.at.Y, 0))
			fire(uis_id, "TouchEnded", t.input, t.role ~= "camera")
			if t.role == "camera" and R.now() - t.since < 0.3 and (t.at - t.start).Magnitude < 10 then fire(uis_id, "TouchTap", { t.at }, false) end
		end
	end
	-- one finger turns the camera, two pinch it closer
	local free = {}
	for _, t in pairs(fingers) do if t.role == "camera" then table.insert(free, t) end end
	if #free == 2 then
		local apart = math.max((free[1].at - free[2].at).Magnitude, 1)
		if pinch then
			N.turn_camera(0, 0, math.log(apart / pinch) / -math.log(0.85)) -- (as the wheel's steps)
			fire(uis_id, "TouchPinch", { free[1].at, free[2].at }, apart / pinch, 0, State.Change, false)
		end
		pinch = apart
	else
		pinch = nil
		for _, m in ipairs(turning) do
			N.turn_camera(m[2].X * 1.5, m[2].Y * 1.5, 0)
			fire(uis_id, "TouchPan", { m[1].at }, m[1].at - m[1].start, m[2], State.Change, false)
		end
	end
	local me = R.me()
	local walk, jumping = Vector2.zero, false
	for _, t in pairs(fingers) do
		if t.role == "stick" then walk = (t.at - (stick.AbsolutePosition + stick.AbsoluteSize / 2)) / 50 end
		if t.role == "jump" then jumping = true end
	end
	if walk.Magnitude > 1 then walk = walk.Unit end
	if stick then knob.Position = UDim2.new(0.5, walk.X * 50, 0.5, walk.Y * 50) end
	if me and not HOOKS.still then
		local humanoid = wrap(me.humanoid)
		if walk.Magnitude > 0.15 then humanoid:Move(Vector3.new(walk.X, 0, walk.Y), true) end
		if jumping then humanoid.Jump = true end
	end
end

-- ---- TextBoxes ----

local box = nil -- the one being typed in
local repeating = {} -- key -> when it repeats next
local function focus(new, entered)
	if box == new then return end
	local old = box
	box = new
	R.typing(new ~= nil)
	N.typing(new ~= nil)
	GUI.caret = nil
	if old and N.exists(rawget(old, "__id")) then
		local id = rawget(old, "__id")
		GUI.moved[id] = true
		fire(id, "FocusLost", entered or false, inputs[if entered then "Return" else "MouseButton1"])
		fire(uis_id, "TextBoxFocusReleased", old)
		changed(id, "CursorPosition")
	end
	if new then
		local id = rawget(new, "__id")
		if new.ClearTextOnFocus then new.Text = "" end
		local length = utf8.len(new.Text) or #new.Text
		GUI.caret = { id = id, at = length, from = length }
		GUI.moved[id] = true
		repeating = {}
		fire(id, "Focused")
		fire(uis_id, "TextBoxFocused", new)
	end
end
function HOOKS.clicked_gui(id)
	local hit = id and wrap(id)
	focus(if hit and hit.ClassName == "TextBox" and hit.TextEditable and hit.Interactable ~= false then hit else nil)
end
function methods:CaptureFocus() if self.TextEditable then focus(self) end end
function methods:ReleaseFocus(submitted) if box == self then focus(nil, submitted) end end
function methods:IsFocused() return box == self end
function methods:GetFocusedTextBox() return box end
special.TextBox = {
	get = function(id, key)
		if key == "CursorPosition" or key == "SelectionStart" then
			local c = GUI.caret
			if not c or c.id ~= id then return -1 end
			if key == "CursorPosition" then return c.at + 1 end
			return if c.from == c.at then -1 else c.from + 1
		end
		return special.GuiObject.get(id, key)
	end,
	set = function(id, key, v)
		if key == "CursorPosition" or key == "SelectionStart" then
			local c = GUI.caret
			if c and c.id == id then
				local at = math.max(v - 1, 0)
				if key == "CursorPosition" then c.at, c.from = at, at elseif v > 0 then c.from = at end
				GUI.moved[id] = true
			end
			return true
		end
		return special.GuiObject.set(id, key, v)
	end,
}
for key, v in pairs({ ClearTextOnFocus = true, TextEditable = true, MultiLine = false, ShowNativeInput = true }) do
	R.PROP_DEFAULTS.TextBox = R.PROP_DEFAULTS.TextBox or {}
	R.PROP_DEFAULTS.TextBox[key] = v
end
local function struck(name) -- pressed now, or held long enough to happen again
	local held, down = N.key(name)
	if down then repeating[name] = R.now() + 0.4 return true end
	if held and repeating[name] and R.now() >= repeating[name] then repeating[name] = R.now() + 0.035 return true end
	return false
end
local function down(name) local _, now = N.key(name) return now end
local function type_in()
	if not box then return end
	if not N.exists(rawget(box, "__id")) then focus(nil) return end
	local c = GUI.caret
	local letters = {}
	local ok = pcall(function() for _, code in utf8.codes(box.Text) do table.insert(letters, utf8.char(code)) end end)
	if not ok then letters = string.split(box.Text, "") end
	c.at, c.from = math.min(c.at, #letters), math.min(c.from, #letters)
	local at, from, typed = c.at, c.from, N.typed()
	local command = N.key("leftgui") or N.key("rightgui") or N.key("leftctrl") or N.key("rightctrl")
	local shift = N.key("leftshift") or N.key("rightshift")
	local function cut()
		local low, high = math.min(c.at, c.from), math.max(c.at, c.from)
		for _ = low + 1, high do table.remove(letters, low + 1) end
		c.at, c.from = low, low
		return high > low
	end
	local edited = false
	if command then
		local low, high = math.min(c.at, c.from), math.max(c.at, c.from)
		if down("a") then c.from, c.at = 0, #letters end
		if (down("c") or down("x")) and high > low then
			N.copy(table.concat(letters, "", low + 1, high))
			if down("x") then edited = cut() end
		end
	end
	local entered = down("return")
	if entered and box.MultiLine and not command then typed, entered = typed .. "\n", false end
	if typed ~= "" then
		if not box.MultiLine then typed = typed:gsub("[\r\n]+", " ") end
		cut()
		for _, code in utf8.codes(typed) do
			c.at += 1
			table.insert(letters, c.at, utf8.char(code))
		end
		c.from, edited = c.at, true
	end
	if struck("backspace") then
		if not cut() and c.at > 0 then table.remove(letters, c.at) c.at -= 1 c.from = c.at end
		edited = true
	end
	if struck("delete") then
		if not cut() then table.remove(letters, c.at + 1) end
		edited = true
	end
	local function go(to)
		c.at = math.clamp(to, 0, #letters)
		if not shift then c.from = c.at end
	end
	if struck("left") then go(if command then 0 else c.at - 1) end
	if struck("right") then go(if command then #letters else c.at + 1) end
	if down("home") then go(0) end
	if down("end") then go(#letters) end
	if edited then box.Text = table.concat(letters) end
	if c.at ~= at or c.from ~= from then
		GUI.moved[c.id] = true
		changed(c.id, "CursorPosition")
	end
	if entered then focus(nil, true) elseif down("escape") or down("tab") then focus(nil) end
end

function HOOKS.input()
	local _, _, _, touch = N.pointer()
	if touch ~= touch_screen then
		touch_screen = touch
		changed(uis_id, "TouchEnabled")
		if touch then touch_controls() end
	end
	touches()
	keyboard()
	mouse()
	gamepads()
	shake()
	type_in()
end

-- ---- UserInputService ----

local BEHAVIORS = { Default = 0, LockCenter = 1, LockCurrentPosition = 2 }
local behavior, icon = Enum.MouseBehavior.Default, true
special.UserInputService = {
	get = function(_, key)
		if key == "MouseBehavior" then return behavior end
		if key == "MouseIconEnabled" then return icon end
		if key == "TouchEnabled" then return touch_screen end
		if key == "GamepadEnabled" then return next(pads) ~= nil end
		if key == "MouseEnabled" or key == "KeyboardEnabled" then return not touch_screen end
		if key == "PreferredInput" then return Enum.PreferredInput[if next(pads) then "Gamepad" elseif touch_screen then "Touch" else "KeyboardAndMouse"] end
		if key == "VREnabled" or key == "GyroscopeEnabled" or key == "AccelerometerEnabled" or key == "OnScreenKeyboardVisible" then return false end
		if key == "MouseDeltaSensitivity" then return 1 end
	end,
	set = function(_, key, v)
		if key == "MouseBehavior" then
			behavior = Enum.MouseBehavior[enum_name(v)]
			N.mouse_lock(BEHAVIORS[enum_name(v)] or 0)
			return true
		end
		if key == "MouseIconEnabled" then icon = v N.mouse_hidden(not v) return true end
		return false
	end,
}
function methods:IsKeyDown(key)
	local name = enum_name(key)
	if was[name] and not DIGITS[name] and inputs[name] and enum_name(inputs[name].UserInputType) ~= "Keyboard" then return true end
	return (N.key(engine_key(name)))
end
function methods:GetImageForKeyCode() return "" end -- (only controllers' buttons have one)
-- what a key's labelled on this keyboard (a US one): "E", "1", "Space"...
function methods:GetStringForKeyCode(key)
	local n = enum_name(key) or ""
	return DIGITS[n] or n
end
function methods:IsMouseButtonPressed(button)
	local _, _, left, _, right = N.mouse()
	local _, _, middle = N.pointer()
	return ({ MouseButton1 = left, MouseButton2 = right, MouseButton3 = middle })[enum_name(button)] or false
end
function methods:GetMouseLocation() local x, y = N.mouse() return Vector2.new(x, y) end
function methods:GetMouseDelta() return if enum_name(behavior) == "Default" then Vector2.zero else delta end
function methods:GetMouseButtonsPressed()
	local out = {}
	for _, name in ipairs({ "MouseButton1", "MouseButton2", "MouseButton3" }) do
		if self:IsMouseButtonPressed(Enum.UserInputType[name]) then table.insert(out, inputs[name] or input_object(name, "Unknown", true)) end
	end
	return out
end
function methods:GetKeysPressed()
	local list = {}
	for _, k in ipairs(KEYS) do
		if N.key(engine_key(k)) then table.insert(list, inputs[k] or input_object("Keyboard", k, true)) end
	end
	return list
end
function methods:GetLastInputType() return last_type end
function methods:RecenterUserHeadCFrame() end

-- ---- Roblox's own PlayerModule: how games turn the controls off, and read the stick ----

local controls = {}
function controls:Enable(on)
	HOOKS.still = on == false
	N.still(HOOKS.still)
end
function controls:Disable() self:Enable(false) end
-- (right, up, back: as Humanoid:Move takes it, with the camera)
function controls:GetMoveVector()
	if HOOKS.still then return Vector3.zero end
	local user = game:GetService("UserInputService")
	local function axis(plus, plus2, minus, minus2)
		local function held(key) return if user:IsKeyDown(Enum.KeyCode[key]) then 1 else 0 end
		return math.max(held(plus), held(plus2)) - math.max(held(minus), held(minus2))
	end
	local at = Vector3.new(axis("D", "Right", "A", "Left"), 0, axis("S", "Down", "W", "Up"))
	for _, input in ipairs(user:GetGamepadState(Enum.UserInputType.Gamepad1)) do
		if input.KeyCode == Enum.KeyCode.Thumbstick1 and input.Position.Magnitude > 0.2 then at += Vector3.new(input.Position.X, 0, -input.Position.Y) end
	end
	return if at.Magnitude > 1 then at.Unit else at
end
function controls:GetActiveController()
	return { GetMoveVector = function() return controls:GetMoveVector() end, GetIsJumping = function() return game:GetService("UserInputService"):IsKeyDown(Enum.KeyCode.Space) end, Enable = function(_, on) controls:Enable(on) end }
end
-- (the camera is the engine's: what's asked of it here does nothing)
local cameras = setmetatable({}, { __index = function(_, name) return if tostring(name):match("^%u") then function() end else nil end })
HOOKS.own_modules = {
	PlayerModule = function() return { GetControls = function() return controls end, GetCameras = function() return cameras end } end,
	ControlModule = function() return controls end,
	CameraModule = function() return cameras end,
}
