--!nocheck
-- Dialogs: the old way of talking to a character. A bubble over it starts the talk when someone's
-- near, and the DialogChoices in it are what they can say, each leading to the ones inside it.
local R = ...
local N, HOOKS = R.N, R.HOOKS
local wrap, fire, make = R.wrap, R.fire, R.make
R.EVENTS.DialogChoiceSelected = true
R.PROP_DEFAULTS.Dialog = { InitialPrompt = "", GoodbyeDialog = "Goodbye", GoodbyeChoiceActive = true, ConversationDistance = 25, InUse = false, TriggerDistance = 0, TriggerOffset = Vector3.zero }
R.PROP_DEFAULTS.DialogChoice = { UserDialog = "", ResponseDialog = "", GoodbyeDialog = "", GoodbyeChoiceActive = true }

local WHITE, DARK = Color3.new(1, 1, 1), Color3.fromRGB(25, 27, 32)
local talking, looked_at = nil, -math.huge -- the talk that's on: { dialog, gui }
local bubbles = {} -- dialog's id -> its bubble

local function button(parent, values)
	local b = make("TextButton", parent, { BackgroundColor3 = DARK, TextColor3 = WHITE, Font = Enum.Font.SourceSansBold, TextSize = 20, BorderSizePixel = 0, TextWrapped = true })
	for k, v in pairs(values) do b[k] = v end
	make("UICorner", b, { CornerRadius = UDim.new(0, 8) })
	return b
end
local function stop()
	if talking then talking.gui:Destroy() end
	talking = nil
end
-- what's said to the player, and what they can say to it: the choices in `from`
local function say(text, from)
	local dialog = talking.dialog
	if talking.gui then talking.gui:Destroy() end
	local gui = make("ScreenGui", wrap(R.me().player):FindFirstChild("PlayerGui"), { Name = "MobiusDialog", ResetOnSpawn = false, DisplayOrder = 15 })
	talking.gui = gui
	local box = make("Frame", gui, { AnchorPoint = Vector2.new(0.5, 1), Position = UDim2.new(0.5, 0, 1, -110), Size = UDim2.fromOffset(460, 0), AutomaticSize = Enum.AutomaticSize.Y, BackgroundTransparency = 1 })
	make("UIListLayout", box, { Padding = UDim.new(0, 6), SortOrder = Enum.SortOrder.LayoutOrder })
	local line = { Size = UDim2.new(1, 0, 0, 38) }
	if text ~= "" then
		local said = button(box, { Size = UDim2.new(1, 0, 0, 56), Text = text, BackgroundColor3 = WHITE, TextColor3 = DARK, AutoButtonColor = false })
		said.LayoutOrder = 0
	end
	local choices = {}
	for _, choice in ipairs(from:GetChildren()) do if choice:IsA("DialogChoice") then table.insert(choices, choice) end end
	table.sort(choices, function(a, b) return a.Name < b.Name end)
	for i, choice in ipairs(choices) do
		local b = button(box, { Size = line.Size, Text = choice.UserDialog, LayoutOrder = i })
		b.Activated:Connect(function()
			fire(rawget(dialog, "__id"), "DialogChoiceSelected", wrap(R.me().player), choice)
			HOOKS.send("dialog", rawget(dialog, "__id"), nil, choice)
			say(choice.ResponseDialog, choice)
		end)
	end
	local bye = if #choices == 0 then "(close)" elseif from.GoodbyeChoiceActive then from.GoodbyeDialog else nil
	if bye then
		button(box, { Size = line.Size, Text = if bye == "" then "Goodbye" else bye, LayoutOrder = 100 }).Activated:Connect(stop)
	end
end
HOOKS.messages.dialog = function(dialog, e, choice)
	if e and R.side() == "server" and choice then fire(dialog, "DialogChoiceSelected", wrap(e.player), choice) end
end

local function part_of(dialog)
	local parent = dialog.Parent
	return parent and (parent:IsA("BasePart") and parent or parent:IsA("Model") and (parent:FindFirstChild("Head") or parent.PrimaryPart)) or nil
end
local function look()
	local me = R.me()
	local root = me.root and N.exists(me.root) and wrap(me.root)
	if not root then return end
	local function near(dialog)
		local part = part_of(dialog)
		return part and part:IsDescendantOf(workspace) and (part.Position - root.Position).Magnitude <= dialog.ConversationDistance and part
	end
	if talking and not (N.exists(rawget(talking.dialog, "__id")) and near(talking.dialog)) then stop() end
	for id, bubble in pairs(bubbles) do
		if not N.exists(id) or talking or not near(wrap(id)) then
			bubble:Destroy()
			bubbles[id] = nil
		end
	end
	if talking then return end
	for _, id in ipairs(N.instances_of("Dialog")) do
		local dialog = wrap(id)
		local part = not bubbles[id] and near(dialog)
		if part then
			local gui = make("BillboardGui", wrap(me.player):FindFirstChild("PlayerGui"), { Name = "MobiusTalk", Adornee = part, Size = UDim2.fromOffset(54, 44), StudsOffset = Vector3.new(0, 2.6, 0), AlwaysOnTop = true, Active = true })
			bubbles[id] = gui
			button(gui, { Size = UDim2.fromScale(1, 1), Text = "...", TextSize = 30, BackgroundColor3 = WHITE, TextColor3 = DARK }).Activated:Connect(function()
				talking = { dialog = dialog }
				say(dialog.InitialPrompt, dialog)
				look()
			end)
		end
	end
end
table.insert(HOOKS.step, function()
	if R.only_side() == "server" or not R.me() or R.now() - looked_at < 0.25 then return end
	looked_at = R.now()
	if next(bubbles) or talking or #N.instances_of("Dialog") > 0 then R.on_side("client", look) end
end)
