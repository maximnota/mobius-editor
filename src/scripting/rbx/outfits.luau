--!nocheck
-- What people wear: each player's own look, accessories, body colours and HumanoidDescriptions;
-- and the force fields that keep them safe. (Shirts and Pants are drawn by sync/clothes.rs.)
local R = ...
local N, HOOKS, methods, special, props = R.N, R.HOOKS, R.methods, R.special, R.props
local wrap, check, set_prop, lua_props = R.wrap, R.check, R.set_prop, R.lua_props

-- ---- each player's own look, chosen in the menu ----

local looks, told = {}, nil -- the server's: player -> their look; this machine's: what it said last
HOOKS.messages.look = function(_, from, look)
	if R.side() ~= "server" or not from or type(look) ~= "string" then return end
	looks[from.player] = look
	N.set_look(from.character, look)
end
table.insert(HOOKS.step, function()
	local look = N.my_look()
	if not look or look == told or R.only_side() == "server" then return end
	local me = R.me()
	if not me then return end
	told = look
	R.on_side("client", function() HOOKS.send("look", me.player, nil, look) end)
end)
table.insert(HOOKS.spawned, function(entry)
	if R.only_side() == "client" then return end
	if looks[entry.player] then N.set_look(entry.character, looks[entry.player]) end
	-- safe for a while after starting on a SpawnLocation
	for _, d in ipairs(workspace:GetDescendants()) do
		if d.ClassName == "SpawnLocation" then
			local long = d.Duration
			if type(long) == "number" and long > 0 then
				local field = Instance.new("ForceField")
				field.Parent = wrap(entry.character)
				task.delay(long, function() field:Destroy() end)
			end
			break
		end
	end
end)

-- ---- force fields ----

local hurt = methods.TakeDamage
function methods:TakeDamage(amount)
	local model = self.Parent
	if amount > 0 and model and model:FindFirstChildOfClass("ForceField") then return end
	hurt(self, amount)
end

-- ---- accessories ----

-- where an R6 character's attachments are
local PLACES = {
	Head = { HairAttachment = { 0, 0.6, 0 }, HatAttachment = { 0, 0.6, 0 }, FaceFrontAttachment = { 0, 0, -0.6 }, FaceCenterAttachment = { 0, 0, 0 } },
	Torso = { NeckAttachment = { 0, 1, 0 }, BodyFrontAttachment = { 0, 0, -0.5 }, BodyBackAttachment = { 0, 0, 0.5 }, LeftCollarAttachment = { -1, 1, 0 },
		RightCollarAttachment = { 1, 1, 0 }, WaistFrontAttachment = { 0, -1, -0.5 }, WaistCenterAttachment = { 0, -1, 0 }, WaistBackAttachment = { 0, -1, 0.5 } },
	["Left Arm"] = { LeftShoulderAttachment = { 0, 1, 0 }, LeftGripAttachment = { 0, -1, 0 } },
	["Right Arm"] = { RightShoulderAttachment = { 0, 1, 0 }, RightGripAttachment = { 0, -1, 0 } },
	["Left Leg"] = { LeftFootAttachment = { 0, -1, 0 } }, ["Right Leg"] = { RightFootAttachment = { 0, -1, 0 } },
}
-- where an attachment of this name is on a character: the part, and the place on it
local function spot(character, name)
	for _, part in ipairs(character:GetChildren()) do
		if part:IsA("BasePart") then
			local own = part:FindFirstChild(name)
			if own and own:IsA("Attachment") then return part, own.CFrame end
			local at = PLACES[part.Name] and PLACES[part.Name][name]
			if at then return part, CFrame.new(table.unpack(at)) end
		end
	end
end
local function wear(accessory)
	local character = accessory.Parent
	local handle = accessory:FindFirstChild("Handle")
	if not (handle and character and character:FindFirstChildOfClass("Humanoid")) or handle:FindFirstChild("AccessoryWeld") then return end
	local on = handle:FindFirstChildOfClass("Attachment")
	local part, at = spot(character, on and on.Name or "HatAttachment")
	if not part then part, at = character:FindFirstChild("Head"), CFrame.new(0, 0.5, 0) end
	if not part then return end
	handle.Anchored, handle.CanCollide, handle.Massless = false, false, true
	-- (layered clothing is made for Roblox's body: it would hang in the air round a stickman)
	if handle:FindFirstChildOfClass("WrapLayer") and N.prop(check(character), "MobiusFigure", false) then handle.Transparency = 1 end
	local from = if on then on.CFrame else accessory.AttachmentPoint or CFrame.new()
	handle.CFrame = part.CFrame * at * from:Inverse()
	local weld = Instance.new("Weld")
	weld.Name, weld.Part0, weld.Part1, weld.C0, weld.C1 = "AccessoryWeld", handle, part, from, at
	weld.Parent = handle
end
for _, class in ipairs({ "Accessory", "Hat", "Accoutrement" }) do
	if class ~= "Accoutrement" then R.class_parents[class] = "Accoutrement" end
	HOOKS.parented[class] = function(accessory) if R.only_side() ~= "client" or R.side() == "client" then wear(accessory) end end
end
function methods:AddAccessory(accessory) accessory.Parent = self.Parent end
function methods:GetAccessories()
	local list = {}
	for _, kid in ipairs(self.Parent and self.Parent:GetChildren() or {}) do if kid:IsA("Accoutrement") then table.insert(list, kid) end end
	return list
end
function methods:RemoveAccessories() for _, accessory in ipairs(self:GetAccessories()) do accessory:Destroy() end end

-- ---- body colours and descriptions ----

local BLOCKS = { Head = "Head", Torso = "Torso", LeftArm = "Left Arm", RightArm = "Right Arm", LeftLeg = "Left Leg", RightLeg = "Right Leg" }
local R15 = {
	UpperTorso = "Torso", LowerTorso = "Torso", LeftUpperArm = "LeftArm", LeftLowerArm = "LeftArm", LeftHand = "LeftArm", RightUpperArm = "RightArm",
	RightLowerArm = "RightArm", RightHand = "RightArm", LeftUpperLeg = "LeftLeg", LeftLowerLeg = "LeftLeg", LeftFoot = "LeftLeg",
	RightUpperLeg = "RightLeg", RightLowerLeg = "RightLeg", RightFoot = "RightLeg",
}
for which, block in pairs(BLOCKS) do R15[block] = which end
local function paint(character, colors)
	for _, part in ipairs(character:GetChildren()) do
		local color = part:IsA("BasePart") and colors[R15[part.Name]]
		if color then part.Color = color end
	end
end
local function body_colors(id)
	local at = wrap(id)
	local character = at.Parent
	if not character or not character:FindFirstChildOfClass("Humanoid") then return end
	local colors = {}
	for which in pairs(BLOCKS) do colors[which] = at[which .. "Color3"] end
	paint(character, colors)
end
local grey = {}
for which in pairs(BLOCKS) do grey[which .. "Color3"] = Color3.fromRGB(163, 162, 165) end
R.PROP_DEFAULTS.BodyColors = grey
special.BodyColors = {
	get = function(id, key)
		if type(key) == "string" and key:sub(-5) == "Color" then return BrickColor.new(wrap(id)[key .. "3"]) end
	end,
	set = function(id, key, value)
		if type(key) ~= "string" or not key:find("Color") then return false end
		if key:sub(-5) == "Color" then key, value = key .. "3", value.Color end
		set_prop(id, key, value)
		body_colors(id)
		return true
	end,
}
HOOKS.parented.BodyColors = function(_, id) body_colors(id) end

local blank = {
	Shirt = 0, Pants = 0, GraphicTShirt = 0, Face = 0, HeightScale = 1, WidthScale = 1, HeadScale = 1, DepthScale = 1, BodyTypeScale = 0.3, ProportionScale = 1,
	Head = 0, Torso = 0, LeftArm = 0, RightArm = 0, LeftLeg = 0, RightLeg = 0,
	ClimbAnimation = 0, FallAnimation = 0, IdleAnimation = 0, JumpAnimation = 0, MoodAnimation = 0, RunAnimation = 0, SwimAnimation = 0, WalkAnimation = 0,
}
for _, kind in ipairs({ "Back", "Face", "Front", "Hair", "Hat", "Neck", "Shoulders", "Waist" }) do blank[kind .. "Accessory"] = "" end
for which in pairs(BLOCKS) do blank[which .. "Color"] = Color3.fromRGB(163, 162, 165) end
R.PROP_DEFAULTS.HumanoidDescription = blank
-- (how a head's face is pulled about; the stickman shows the eyes and lips, see avatar.rs)
local pulls = {}
for _, name in ipairs({ "ChinRaiser", "ChinRaiserUpperLip", "Corrugator", "FlatPucker", "Funneler", "JawDrop", "LipPresser", "LipsTogether", "LowerLipSuck", "Pucker", "TongueDown", "TongueOut", "TongueUp", "UpperLipSuck", "JawLeft", "JawRight", "MouthLeft", "MouthRight", "EyesLookDown", "EyesLookLeft", "EyesLookRight", "EyesLookUp" }) do pulls[name] = 0 end
for _, name in ipairs({ "BrowLowerer", "CheekPuff", "CheekRaiser", "Dimpler", "EyeClosed", "EyeUpperLidRaiser", "InnerBrowRaiser", "LipCornerDown", "LipCornerPuller", "LipStretcher", "LowerLipDepressor", "NoseWrinkler", "OuterBrowRaiser", "UpperLipRaiser" }) do
	pulls["Left" .. name], pulls["Right" .. name] = 0, 0
end
R.PROP_DEFAULTS.FaceControls = pulls
R.PROP_DEFAULTS.IKControl = { Enabled = true, Type = Enum.IKControlType.Transform, Weight = 1, Priority = 0, SmoothTime = 0.05, Offset = CFrame.identity, EndEffectorOffset = CFrame.identity }
local CLOTHES = { Shirt = { "Shirt", "ShirtTemplate" }, Pants = { "Pants", "PantsTemplate" }, GraphicTShirt = { "ShirtGraphic", "Graphic" } }
local SIZES = { HeightScale = "BodyHeightScale", WidthScale = "BodyWidthScale", DepthScale = "BodyDepthScale", HeadScale = "HeadScale" }
local worn = {} -- humanoid -> the description put on it
function methods:ApplyDescription(description)
	local character = self.Parent
	if not character then return end
	local colors, some = {}, false
	for which in pairs(BLOCKS) do
		colors[which] = description[which .. "Color"]
		some = some or colors[which] ~= blank[which .. "Color"]
	end
	if some then paint(character, colors) end
	for key, what in pairs(CLOTHES) do
		local id = tonumber(description[key]) or 0
		local old = character:FindFirstChildOfClass(what[1])
		if id > 0 then
			local garment = old or Instance.new(what[1])
			garment[what[2]] = "rbxassetid://" .. id
			garment.Parent = character
		elseif old and worn[check(self)] then
			old:Destroy()
		end
	end
	for key, name in pairs(SIZES) do
		local value = self:FindFirstChild(name)
		if value then value.Value = description[key] end
	end
	worn[check(self)] = description:Clone()
end
methods.ApplyDescriptionReset = methods.ApplyDescription
methods.ApplyDescriptionAsync = methods.ApplyDescription
function methods:GetAppliedDescription()
	if worn[check(self)] then return worn[check(self)]:Clone() end
	local description = Instance.new("HumanoidDescription")
	for _, part in ipairs(self.Parent and self.Parent:GetChildren() or {}) do
		local which = part:IsA("BasePart") and R15[part.Name]
		if which then description[which .. "Color"] = part.Color end
	end
	for key, name in pairs(SIZES) do
		local value = self:FindFirstChild(name)
		if value then description[key] = value.Value end
	end
	for key, what in pairs(CLOTHES) do
		local garment = self.Parent and self.Parent:FindFirstChildOfClass(what[1])
		description[key] = garment and tonumber(string.match(garment[what[2]], "%d+")) or 0
	end
	return description
end
function methods:GetLimb(part)
	local which = R15[part.Name]
	return Enum.Limb[which or "Unknown"]
end
local emotes = {} -- a description's own: emotes, and those on the wheel
function methods:GetEmotes() return emotes[check(self)] or {} end
function methods:SetEmotes(list) emotes[check(self)] = list end
function methods:AddEmote(name, id)
	local own = emotes[check(self)] or {}
	emotes[check(self)] = own
	own[name] = own[name] or {}
	table.insert(own[name], id)
end
function methods:RemoveEmote(name) if emotes[check(self)] then emotes[check(self)][name] = nil end end
function methods:GetEquippedEmotes() return lua_props(check(self)).__equipped or {} end
function methods:SetEquippedEmotes(list) lua_props(check(self)).__equipped = list end

-- someone's look, as a description (their colours: what they wear is Mobius's own)
local function described(user)
	local description = Instance.new("HumanoidDescription")
	for _, entry in pairs(R.players()) do
		local character = entry.user == user and wrap(entry.character)
		local humanoid = character and character:FindFirstChildOfClass("Humanoid")
		if humanoid then return humanoid:GetAppliedDescription() end
	end
	return description
end
function methods:GetHumanoidDescriptionFromUserId(user) return described(user) end
methods.GetHumanoidDescriptionFromUserIdAsync = methods.GetHumanoidDescriptionFromUserId
function methods:GetHumanoidDescriptionFromOutfitId() return Instance.new("HumanoidDescription") end
-- a figure like a player's
local function person(name, description, rig)
	local model = wrap(N.figure(name, rig ~= Enum.HumanoidRigType.R15))
	model.PrimaryPart = model.HumanoidRootPart
	model.Humanoid:ApplyDescription(description)
	return model
end
function methods:CreateHumanoidModelFromDescription(description, rig) return person("Player", description, rig) end
methods.CreateHumanoidModelFromDescriptionAsync = methods.CreateHumanoidModelFromDescription
function methods:CreateHumanoidModelFromUserId(user, rig) return person(self:GetNameFromUserIdAsync(user), described(user), rig) end
methods.CreateHumanoidModelFromUserIdAsync = methods.CreateHumanoidModelFromUserId
