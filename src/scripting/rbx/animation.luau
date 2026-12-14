--!nocheck
-- Animations: the tracks an Animator loads and plays (animation.rs moves the parts), and joints
-- that scripts move themselves.
local R = ...
local N, HOOKS, methods, special = R.N, R.HOOKS, R.methods, R.special
local wrap, check, class_of, fire, new_signal, enum_name = R.wrap, R.check, R.class_of, R.fire, R.new_signal, R.enum_name

local Track = { __type = "Instance" }
local methods_of = {}
local playing = {} -- track number (animation.rs's) -> the track it is here
local PRIORITIES = { [-1] = "Core", [0] = "Idle", "Movement", "Action", "Action2", "Action3", "Action4" }

-- the server's clients hear what it plays; a client's own figure is seen by the others as it is
local function tell(track)
	if R.only_side() == "server" then N.anim_tell(track.animator) end
end
local function contents(animation)
	local id = animation.AnimationId
	if id == nil or id == "" then id = animation.AnimationContent end
	return if type(id) == "table" then tostring(id.Uri) else tostring(id or "")
end
local warned = {}
local function missing(content)
	if warned[content] then return end
	warned[content] = true
	warn("The animation " .. content .. " isn't in this project: import the place again, with your Roblox API key in Settings, to get it")
end
local function load(self, animation)
	local animator = check(self)
	if class_of(animator) == "Humanoid" or class_of(animator) == "AnimationController" then
		local own = self:FindFirstChildOfClass("Animator") or R.make("Animator", self, {})
		animator = rawget(own, "__id")
	end
	check(animation, "LoadAnimation needs an Animation")
	local content = contents(animation)
	local length, looped, priority = N.anim_about(content)
	if not length and content ~= "" then missing(content) end
	return setmetatable({ animator = animator, content = content, Animation = animation, Name = animation.Name, length = length or 0, looped = looped or false,
		priority = priority or 2, speed = 1, weight = 1, at = 0, on = false, signals = {}, markers = {}, known = length ~= nil }, Track)
end
methods.LoadAnimation = load

local SIGNALS = { Stopped = true, Ended = true, DidLoop = true, KeyframeReached = true }
function Track.__index(self, key)
	local m = methods_of[key]
	if m then return m end
	if SIGNALS[key] then
		self.signals[key] = self.signals[key] or new_signal()
		return self.signals[key]
	end
	if key == "IsPlaying" then return self.on end
	if key == "Length" then return self.length end
	if key == "Looped" then return self.looped end
	if key == "Priority" then return Enum.AnimationPriority[PRIORITIES[self.priority]] end
	if key == "ClassName" then return "AnimationTrack" end
	local handle = rawget(self, "handle")
	local time, weight, wanted, speed
	if handle then time, weight, wanted, speed = N.anim_get(handle) end
	if key == "TimePosition" then return time or self.at end
	if key == "WeightCurrent" then return weight or 0 end
	if key == "WeightTarget" then return wanted or self.weight end
	if key == "Speed" then return speed or self.speed end
	return nil
end
function Track.__newindex(self, key, v)
	if key == "Looped" then self.looped = v v = if v then 1 else 0
	elseif key == "Priority" then self.priority = N.anim_priority(enum_name(v)) v = self.priority
	elseif key == "TimePosition" then self.at = v
	else rawset(self, key, v) return end
	if rawget(self, "handle") then
		N.anim_set(self.handle, key, v)
		tell(self)
	end
end
Track.__tostring = function(self) return rawget(self, "Name") end
-- (a track's own fields are set raw: __newindex is for the properties)
local function keep(track, key, v) rawset(track, key, v) end

function methods_of:Play(fade, weight, speed)
	if not self.known then
		local length, looped, priority = N.anim_about(self.content)
		if not length then return end
		keep(self, "length", length) keep(self, "looped", looped) keep(self, "priority", priority) keep(self, "known", true)
	end
	if self.on then
		methods_of.AdjustSpeed(self, speed or self.speed)
		N.anim_set(self.handle, "TimePosition", 0)
		tell(self)
		return
	end
	local handle = N.anim_play(self.animator, self.content, fade or 0.1)
	if not handle then return end
	keep(self, "handle", handle) keep(self, "on", true) keep(self, "speed", speed or self.speed)
	playing[handle] = self
	N.anim_set(handle, "Looped", if self.looped then 1 else 0)
	N.anim_set(handle, "Priority", self.priority)
	N.anim_set(handle, "Speed", self.speed)
	N.anim_weight(handle, weight or 1, fade or 0.1)
	tell(self)
	fire(self.animator, "AnimationPlayed", self)
	fire(N.parent(self.animator), "AnimationPlayed", self)
end
function methods_of:Stop(fade)
	if not self.on then return end
	keep(self, "on", false)
	N.anim_stop(self.handle, fade or 0.1)
	tell(self)
	if self.signals.Stopped then self.signals.Stopped:Fire() end
end
function methods_of:AdjustSpeed(speed)
	keep(self, "speed", speed or 1)
	if self.on then N.anim_set(self.handle, "Speed", self.speed) tell(self) end
end
function methods_of:AdjustWeight(weight, fade)
	keep(self, "weight", weight or 1)
	if self.on then N.anim_weight(self.handle, self.weight, fade or 0.1) tell(self) end
end
function methods_of:GetMarkerReachedSignal(name)
	self.markers[name] = self.markers[name] or new_signal()
	return self.markers[name]
end
function methods_of:GetTimeOfKeyframe(name)
	local time = rawget(self, "handle") and N.anim_keyframe(self.handle, name)
	return time or error("There's no keyframe called " .. tostring(name), 2)
end
function methods_of:GetPropertyChangedSignal() return new_signal() end
function methods_of:IsA(class) return class == "AnimationTrack" or class == "Instance" end
function methods_of:Destroy() methods_of.Stop(self, 0) end

function methods:GetPlayingAnimationTracks()
	local id, out = check(self), {}
	for _, t in pairs(playing) do
		if t.on and (t.animator == id or N.parent(t.animator) == id) then table.insert(out, t) end
	end
	return out
end
function methods:StopAnimations() for _, t in ipairs(self:GetPlayingAnimationTracks()) do t:Stop() end end
R.EVENTS.AnimationPlayed = true

table.insert(HOOKS.step, 1, function()
	for _, h in ipairs(N.anim_happened()) do
		local track, what, name, value = playing[h[1]], h[2], h[3], h[4]
		if track then
			if what == "Marker" then
				if track.markers[name] then track.markers[name]:Fire(value) end
			else
				if what == "Stopped" then keep(track, "on", false) end
				if what == "Ended" then
					playing[h[1]] = nil
					if rawget(track, "handle") == h[1] then keep(track, "handle", nil) end
				end
				local signal = track.signals[what]
				if signal then signal:Fire(if what == "KeyframeReached" then name else nil) end
			end
		end
	end
end)

-- KeyframeSequences of the place's own, by a content id to play them by
function methods:RegisterKeyframeSequence(sequence)
	local content = "mobius-sequence:" .. check(sequence)
	N.anim_forget(content)
	return content
end
methods.RegisterActiveKeyframeSequence = methods.RegisterKeyframeSequence
function methods:GetAnimationFromVideosAsync() error("Mobius can't make animations from videos", 2) end
game:GetService("KeyframeSequenceProvider")

-- joints moved by scripts (C0, C1, Transform): what they hold goes where they say
do
	local FRAMES = { C0 = true, C1 = true, Transform = true }
	local identity = CFrame.identity
	local joint = {
		get = function(id, key)
			if FRAMES[key] then return R.decode(N.prop(id, key, false)) or identity end
			if key == "CurrentAngle" or key == "DesiredAngle" or key == "MaxVelocity" then return (R.lua_props(id))[key] or R.decode(N.prop(id, key, false)) or 0 end
		end,
		set = function(id, key, v)
			if key == "DesiredAngle" then
				-- (an old Motor turns to the angle it's given)
				R.lua_props(id).DesiredAngle = v
				wrap(id).Transform = CFrame.Angles(0, 0, v)
				return true
			end
			if not FRAMES[key] then return false end
			R.set_prop(id, key, v)
			-- a figure's limbs are put by its machine each frame; anything else goes there now
			local model = wrap(id):FindFirstAncestorOfClass("Model")
			local who = model and R.player_entry(rawget(model, "__id"))
			if who or (model and key == "Transform") then N.anim_touch(rawget(model, "__id")) else N.rejoin(id) end
			return true
		end,
	}
	for _, class in ipairs({ "Motor6D", "Motor", "Weld", "ManualWeld", "Snap" }) do special[class] = joint end
	-- Bones: their Transform is how animations and scripts have them, on top of their CFrame
	local at = special.Attachment
	special.Bone = {
		get = function(id, key)
			if key == "Transform" then return CFrame.new(N.bone(id, false)) end
			if key == "TransformedWorldCFrame" then return CFrame.new(N.bone(id, true)) end
			if key == "TransformedCFrame" then return at.get(id, "CFrame") * CFrame.new(N.bone(id, false)) end
			return at.get(id, key)
		end,
		set = function(id, key, v)
			if key ~= "Transform" then return at.set(id, key, v) end
			-- (put back: it's its animations' again)
			R.set_prop(id, key, if v == identity then nil else v)
			return true
		end,
	}
end
