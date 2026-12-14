--!nocheck
-- The people in a game: the player list with their leaderstats, the chat and its bubbles, names
-- and health over heads, emotes and notifications. It's all made of ordinary GUI objects in the
-- PlayerGui, so it's drawn as a game's own GUIs are.
local R = ...
local N, HOOKS, GUI, methods, special, props = R.N, R.HOOKS, R.GUI, R.methods, R.special, R.props
local wrap, check, fire, class_of, enum_name, make, spawn = R.wrap, R.check, R.fire, R.class_of, R.enum_name, R.make, R.spawn
local hidden = HOOKS.hidden -- the CoreGui scripts turned off, by CoreGuiType
local WHITE, DARK = Color3.new(1, 1, 1), Color3.fromRGB(20, 22, 26)
local FONT, BOLD = Enum.Font.SourceSans, Enum.Font.SourceSansBold

local function player_gui()
	local me = R.me()
	return me and wrap(me.player):FindFirstChild("PlayerGui")
end
local function alive(inst) return inst and N.exists(rawget(inst, "__id")) end
local function corner(of, radius) make("UICorner", of, { CornerRadius = UDim.new(0, radius or 6) }) end
local function core_gui(name, order)
	local gui = player_gui()
	return gui and make("ScreenGui", gui, { Name = name, ResetOnSpawn = false, DisplayOrder = order, ZIndexBehavior = Enum.ZIndexBehavior.Sibling })
end
-- what's made of labels with the same few properties
local function label(parent, values)
	local base = { BackgroundTransparency = 1, TextColor3 = WHITE, Font = FONT, TextSize = 18, BorderSizePixel = 0 }
	for k, v in pairs(values) do base[k] = v end
	return make("TextLabel", parent, base)
end
local function set(inst, key, value) if inst[key] ~= value then inst[key] = value end end

-- ---- the player list ----

local list = { open = true, at = -1 }
local function short(v)
	if type(v) ~= "number" then return tostring(v) end
	if math.abs(v) < 100000 then return if v % 1 == 0 then string.format("%d", v) else string.format("%.4g", v) end
	for _, u in ipairs({ { 1e15, "Q" }, { 1e12, "T" }, { 1e9, "B" }, { 1e6, "M" }, { 1e3, "K" } }) do
		if math.abs(v) >= u[1] then return string.format("%.4g", v / u[1]) .. u[2] .. "+" end
	end
end
-- who's here, with their stats: { player, name, team, stats = { name -> value } }, and the stats' names
local function standings()
	local rows, names, first = {}, {}, {}
	for _, player in ipairs(game:GetService("Players"):GetPlayers()) do
		local row = { player = player, name = player.DisplayName, team = player.Team, stats = {} }
		local stats = player:FindFirstChild("leaderstats")
		for _, v in ipairs(stats and stats:GetChildren() or {}) do
			if v:IsA("ValueBase") then
				if not table.find(names, v.Name) then table.insert(names, v.Name) end
				local lead = v:FindFirstChild("IsPrimary")
				if lead or v:GetAttribute("IsPrimary") then first[v.Name] = true end
				row.stats[v.Name] = v.Value
			end
		end
		table.insert(rows, row)
	end
	local lead = next(first) or names[1]
	table.sort(rows, function(a, b)
		local x, y = a.stats[lead], b.stats[lead]
		if type(x) == "number" and type(y) == "number" and x ~= y then return x > y end
		return a.name:lower() < b.name:lower()
	end)
	while #names > 4 do table.remove(names) end
	return rows, names
end
local function draw_list()
	local rows, names = standings()
	local wide = 170 + 70 * #names
	-- the lines to show: players under their teams
	local lines, teams = {}, game:GetService("Teams"):GetChildren()
	if #names > 0 then table.insert(lines, { "head", "", names }) end
	local function add(r)
		local cells = {}
		for i, name in ipairs(names) do cells[i] = if r.stats[name] == nil then "-" else short(r.stats[name]) end
		table.insert(lines, { if r.player == game:GetService("Players").LocalPlayer then "me" else "player", r.name, cells })
	end
	for _, team in ipairs(teams) do
		if team:IsA("Team") then
			table.insert(lines, { "team", team.Name, {}, team.TeamColor.Color })
			for _, r in ipairs(rows) do if r.team == team then add(r) end end
		end
	end
	for _, r in ipairs(rows) do if not r.team then add(r) end end
	if not alive(list.gui) then list.gui, list.frames = core_gui("MobiusPlayerList", 3), {} end
	if not list.gui then return end
	for i, line in ipairs(lines) do
		local f = list.frames[i]
		if not f then
			f = { row = make("Frame", list.gui, { AnchorPoint = Vector2.new(1, 0), BorderSizePixel = 0 }), cells = {} }
			corner(f.row, 4)
			f.name = label(f.row, { Size = UDim2.new(0, 154, 1, 0), Position = UDim2.fromOffset(8, 0), TextXAlignment = Enum.TextXAlignment.Left, TextTruncate = Enum.TextTruncate.AtEnd })
			list.frames[i] = f
		end
		local kind = line[1]
		set(f.row, "Visible", true)
		set(f.row, "Position", UDim2.new(1, -8, 0, 4 + 29 * (i - 1)))
		set(f.row, "Size", UDim2.fromOffset(wide, 27))
		set(f.row, "BackgroundColor3", line[4] or DARK)
		set(f.row, "BackgroundTransparency", if kind == "me" then 0.2 else 0.45)
		set(f.name, "Text", line[2])
		set(f.name, "Font", if kind == "player" then FONT else BOLD)
		for c = 1, math.max(#names, #f.cells) do
			local cell = f.cells[c]
			if not cell then
				cell = label(f.row, { Size = UDim2.new(0, 68, 1, 0), TextTruncate = Enum.TextTruncate.AtEnd })
				f.cells[c] = cell
			end
			set(cell, "Position", UDim2.fromOffset(166 + 70 * (c - 1), 0))
			set(cell, "Text", line[3][c] or "")
			set(cell, "Font", if kind == "head" then BOLD else FONT)
		end
	end
	for i = #lines + 1, #list.frames do set(list.frames[i].row, "Visible", false) end
end
local function step_list()
	local _, tab = N.key("tab")
	if tab and not R.typing() then list.open = not list.open end
	local show = list.open and not hidden.PlayerList
	if alive(list.gui) then set(list.gui, "Enabled", show) end
	if show and R.now() - list.at >= 0.25 then
		list.at = R.now()
		draw_list()
	end
end

-- ---- what's said ----

-- The server's word list: whole words, however they're written, become hashes.
local RUDE = { "fuck%a*", "shit%a*", "bitch%a*", "cunt%a*", "asshole%a*", "bastard%a*", "dick%a*head", "whore%a*", "slut%a*", "nigg%a+", "fag%a*", "retard%a*" }
function HOOKS.clean(text)
	return (text:gsub("[%a@$!013457]+", function(word)
		local plain = word:lower():gsub("[@4]", "a"):gsub("3", "e"):gsub("[1!]", "i"):gsub("0", "o"):gsub("[$5]", "s"):gsub("7", "t")
		for _, rude in ipairs(RUDE) do
			if plain:match("^" .. rude .. "$") then return string.rep("#", #word) end
		end
		return nil
	end))
end

local chat = game:GetService("TextChatService")
local chat_id = rawget(chat, "__id")
for _, name in ipairs({ "MessageReceived", "SendingMessage", "BubbleDisplayed", "ChatWindowConfigurationChanged" }) do R.EVENTS[name] = true end
R.EVENTS.Triggered = true
R.PROP_DEFAULTS.TextChatService = { ChatVersion = Enum.ChatVersion.TextChatService, CreateDefaultTextChannels = true, CreateDefaultCommands = true }
R.PROP_DEFAULTS.TextSource = { CanSend = true }
R.PROP_DEFAULTS.TextChatCommand = { PrimaryAlias = "", SecondaryAlias = "", Enabled = true, AutocompleteVisible = true }
R.PROP_DEFAULTS.BubbleChatConfiguration = { Enabled = true, MaxDistance = 100, MinimizeDistance = 40, BubbleDuration = 15, MaxBubbles = 3, TextSize = 16, VerticalStudsOffset = 0,
	BackgroundColor3 = WHITE, BackgroundTransparency = 0.1, TextColor3 = Color3.fromRGB(57, 59, 61), BubblesSpacing = 6, TailVisible = true }
R.PROP_DEFAULTS.ChatWindowConfiguration = { Enabled = true, TextSize = 16, TextColor3 = WHITE, BackgroundColor3 = DARK, BackgroundTransparency = 0.45, HeightScale = 1, WidthScale = 1 }
R.PROP_DEFAULTS.ChatInputBarConfiguration = { Enabled = true, KeyboardKeyCode = Enum.KeyCode.Slash, TextSize = 16 }
local function config(class) return chat:FindFirstChildOfClass(class) or chat:FindFirstChild(class) end

local function callback(inst, name)
	local own = props[rawget(inst, "__id")]
	local f = own and own[name]
	return type(f) == "function" and f or nil
end
local function channels() return chat:FindFirstChild("TextChannels") end
local function general() local all = channels() return all and all:FindFirstChild("RBXGeneral") end

-- the server: channels, who's in them, and passing on what's said
local said = {} -- player -> when they said things lately
local function sources(channel)
	for _, player in ipairs(game:GetService("Players"):GetPlayers()) do
		if not channel:FindFirstChild(player.Name) then make("TextSource", channel, { Name = player.Name, UserId = player.UserId }) end
	end
end
local function set_up_channels()
	if chat.CreateDefaultTextChannels == false or channels() then return end
	local all = make("Folder", chat, { Name = "TextChannels" })
	make("TextChannel", all, { Name = "RBXGeneral" })
	make("TextChannel", all, { Name = "RBXSystem" })
end
local function message(channel, source, text, prefix, metadata)
	return setmetatable({ MessageId = game:GetService("HttpService"):GenerateGUID(false), Text = text, PrefixText = prefix or "", TextChannel = channel, TextSource = source,
		Metadata = metadata or "", Status = Enum.TextChatMessageStatus.Success, Timestamp = DateTime.now(), Translation = "" }, { __type = "TextChatMessage" })
end
HOOKS.messages.chat = function(about, from, text, metadata, name, user)
	if R.side() == "server" then
		if not from or type(text) ~= "string" then return end
		local channel = wrap(about)
		if channel.ClassName ~= "TextChannel" then return end
		-- no more than 7 things said in 15 seconds
		local lately = said[from.player] or {}
		said[from.player] = lately
		while lately[1] and R.now() - lately[1] > 15 do table.remove(lately, 1) end
		if #lately >= 7 then
			HOOKS.send("chat_told", about, from.player, "You're sending messages too fast: wait a moment")
			return
		end
		table.insert(lately, R.now())
		text = string.sub(text, 1, 200)
		fire(from.player, "Chatted", text)
		if text:sub(1, 1) == "/" then return end
		text = HOOKS.clean(text)
		sources(channel)
		local source = channel:FindFirstChild(from.name)
		if source and source.CanSend == false then return end
		local deliver = callback(channel, "ShouldDeliverCallback")
		local it = message(channel, source, text, nil, metadata)
		for _, player in ipairs(game:GetService("Players"):GetPlayers()) do
			local to = channel:FindFirstChild(player.Name)
			if to and (not deliver or deliver(it, to) ~= false) then
				HOOKS.send("chat", about, rawget(player, "__id"), text, metadata or "", from.name, player.UserId and wrap(from.player).UserId)
			end
		end
	else
		HOOKS.heard(wrap(about), text, metadata, name, user)
	end
end
HOOKS.messages.chat_told = function(_, _, text) HOOKS.tell(text) end
-- (whispers: only the two of them hear)
HOOKS.messages.whisper = function(_, from, to, text, back)
	if R.side() ~= "server" then HOOKS.tell(string.format("[%s %s] %s", if back then "To" else "From", to, text)) return end
	if not from or type(to) ~= "string" or type(text) ~= "string" then return end
	for _, player in ipairs(game:GetService("Players"):GetPlayers()) do
		if player.Name:lower() == to:lower() then
			local clean = HOOKS.clean(string.sub(text, 1, 200))
			HOOKS.send("whisper", chat_id, rawget(player, "__id"), from.name, clean, false)
			HOOKS.send("whisper", chat_id, from.player, player.Name, clean, true)
			return
		end
	end
	HOOKS.send("chat_told", chat_id, from.player, "There's nobody called " .. to .. " here")
end
HOOKS.messages.command = function(about, from, text)
	if R.side() == "server" and from and type(text) == "string" then
		local channel = general()
		if channel then sources(channel) end
		fire(about, "Triggered", channel and channel:FindFirstChild(from.name), text)
		fire(from.player, "Chatted", text)
	end
end

-- the player's side: the window, the bar to type in, bubbles
local window = { lines = {} }
local NAMES = { Color3.fromRGB(253, 41, 67), Color3.fromRGB(1, 162, 255), Color3.fromRGB(2, 184, 87), Color3.fromRGB(180, 128, 255), Color3.fromRGB(255, 140, 40),
	Color3.fromRGB(245, 205, 48), Color3.fromRGB(255, 152, 220), Color3.fromRGB(215, 197, 154) }
local function name_color(name)
	local player = game:GetService("Players"):FindFirstChild(name)
	if player and player:IsA("Player") and player.Team then return player.TeamColor.Color end
	local sum = 0
	for i = 1, #name do sum = (sum * 31 + name:byte(i)) % 65521 end
	return NAMES[sum % #NAMES + 1]
end
local function escaped(text) return (text:gsub("&", "&amp;"):gsub("<", "&lt;"):gsub(">", "&gt;")) end
local function colored(text, color) return string.format('<font color="#%s"><b>%s</b></font>', color:ToHex(), text) end

local function chat_window()
	if alive(window.gui) then return true end
	local gui = core_gui("MobiusChat", 2)
	if not gui then return false end
	window.gui, window.lines = gui, {}
	local look = config("ChatWindowConfiguration")
	window.back = make("Frame", gui, { Size = UDim2.new(0.28, 60, 0.25, 60), Position = UDim2.fromOffset(8, 4), BorderSizePixel = 0,
		BackgroundColor3 = look and look.BackgroundColor3 or DARK, BackgroundTransparency = look and look.BackgroundTransparency or 0.45 })
	make("UISizeConstraint", window.back, { MaxSize = Vector2.new(475, 300) })
	corner(window.back, 8)
	window.list = make("ScrollingFrame", window.back, { Name = "Messages", Size = UDim2.new(1, -16, 1, -50), Position = UDim2.fromOffset(8, 6), BackgroundTransparency = 1, BorderSizePixel = 0,
		CanvasSize = UDim2.new(), AutomaticCanvasSize = Enum.AutomaticSize.Y, ScrollBarThickness = 5 })
	make("UIListLayout", window.list, { Padding = UDim.new(0, 3), SortOrder = Enum.SortOrder.LayoutOrder })
	window.box = make("TextBox", window.back, { Name = "InputBar", Size = UDim2.new(1, -16, 0, 32), Position = UDim2.new(0, 8, 1, -38), BackgroundColor3 = DARK, BackgroundTransparency = 0.2, BorderSizePixel = 0,
		Text = "", PlaceholderText = "To chat click here or press / key", TextColor3 = WHITE, Font = FONT, TextSize = 16, TextXAlignment = Enum.TextXAlignment.Left, ClearTextOnFocus = false })
	corner(window.box, 6)
	make("UIPadding", window.box, { PaddingLeft = UDim.new(0, 8) })
	window.box.FocusLost:Connect(function(entered)
		local text = window.box.Text
		if not entered then return end
		window.box.Text = ""
		HOOKS.say(text:match("^%s*(.-)%s*$"))
	end)
	return true
end
-- a line in the window (rich text)
local function show_line(text)
	if not chat_window() then return end
	local look = config("ChatWindowConfiguration")
	window.count = (window.count or 0) + 1
	table.insert(window.lines, label(window.list, { Size = UDim2.new(1, -8, 0, 0), AutomaticSize = Enum.AutomaticSize.Y, RichText = true, Text = text, TextWrapped = true, LayoutOrder = window.count,
		TextSize = look and look.TextSize or 16, TextColor3 = look and look.TextColor3 or WHITE, TextXAlignment = Enum.TextXAlignment.Left, TextStrokeTransparency = 0.7 }))
	if #window.lines > 100 then table.remove(window.lines, 1):Destroy() end
	-- (it stays at the newest, unless it's been scrolled up)
	local view = window.list
	if view.CanvasPosition.Y >= view.AbsoluteCanvasSize.Y - view.AbsoluteWindowSize.Y - 40 then window.down = 3 end
end
function HOOKS.tell(text, color) show_line(colored(escaped(text), color or Color3.fromRGB(255, 230, 120))) end

local bubbles = {} -- what it's over -> { gui, the bubbles in it }
local function bubble(part, text, look)
	local gui = player_gui()
	look = look or config("BubbleChatConfiguration")
	if not gui or not part or (look and look.Enabled == false) then return end
	local function setting(key) if look then return look[key] end return R.PROP_DEFAULTS.BubbleChatConfiguration[key] end
	local b = bubbles[part]
	if not b or not alive(b.gui) then
		b = { list = {}, gui = make("BillboardGui", gui, { Name = "MobiusBubbles", Adornee = part, Size = UDim2.fromOffset(300, 260), StudsOffsetWorldSpace = Vector3.new(0, part.Size.Y / 2 + 0.9 + setting("VerticalStudsOffset"), 0),
			SizeOffset = Vector2.new(0, 0.5), MaxDistance = setting("MaxDistance"), ResetOnSpawn = false }) }
		make("UIListLayout", b.gui, { Padding = UDim.new(0, 5), VerticalAlignment = Enum.VerticalAlignment.Bottom, HorizontalAlignment = Enum.HorizontalAlignment.Center, SortOrder = Enum.SortOrder.LayoutOrder })
		bubbles[part] = b
	end
	local size = setting("TextSize")
	local bounds = game:GetService("TextService"):GetTextSize(text, size, BOLD, Vector2.new(270, math.huge))
	b.count = (b.count or 0) + 1
	local one = label(b.gui, { Size = UDim2.fromOffset(bounds.X + 20, bounds.Y + 12), LayoutOrder = b.count, BackgroundTransparency = setting("BackgroundTransparency"),
		BackgroundColor3 = setting("BackgroundColor3"), TextColor3 = setting("TextColor3"), Font = BOLD, TextSize = size, Text = text, TextWrapped = true })
	corner(one, 10)
	table.insert(b.list, one)
	if #b.list > setting("MaxBubbles") then table.remove(b.list, 1):Destroy() end
	task.delay(setting("BubbleDuration"), function()
		local i = table.find(b.list, one)
		if not i then return end
		table.remove(b.list, i)
		if alive(one) then one:Destroy() end
		if #b.list == 0 and bubbles[part] == b then
			bubbles[part] = nil
			if alive(b.gui) then b.gui:Destroy() end
		end
	end)
end

local function speak(text, metadata, channel)
	fire(chat_id, "SendingMessage", message(channel, channel:FindFirstChild(R.me().name), text, nil, metadata))
	HOOKS.send("chat", rawget(channel, "__id"), R.me().player, text, metadata or "")
end
function HOOKS.heard(channel, text, metadata, name, user)
	if N.muted(name) then return end
	local it = message(channel, channel:FindFirstChild(name), text, name .. ":", metadata)
	it.PrefixText = colored(escaped(name .. ":"), name_color(name))
	for _, at in ipairs({ chat, channel }) do
		local f = callback(at, "OnIncomingMessage")
		local changes = f and f(it)
		if changes then
			if changes.PrefixText and changes.PrefixText ~= "" then it.PrefixText = changes.PrefixText end
			if changes.Text and changes.Text ~= "" then it.Text = changes.Text end
		end
	end
	fire(rawget(channel, "__id"), "MessageReceived", it)
	fire(chat_id, "MessageReceived", it)
	local player = game:GetService("Players"):FindFirstChild(name)
	if player and player:IsA("Player") and player ~= game:GetService("Players").LocalPlayer then fire(rawget(player, "__id"), "Chatted", text) end
	show_line(it.PrefixText .. " " .. if it.Text == text then escaped(text) else it.Text)
	local head = player and player.Character and player.Character:FindFirstChild("Head")
	if head then bubble(head, text) end
end

local COMMANDS = {
	["/e"] = function(rest) HOOKS.emote(rest) end,
	["/w"] = function(rest)
		local to, text = rest:match("^(%S+)%s+(.+)$")
		if to then HOOKS.send("whisper", chat_id, R.me().player, to, text) else HOOKS.tell("/w name message") end
	end,
	["/mute"] = function(rest) N.mute(rest, true) HOOKS.tell("You won't hear from " .. rest) end,
	["/unmute"] = function(rest) N.mute(rest, false) HOOKS.tell("You'll hear from " .. rest .. " again") end,
	["/clear"] = function() for _, l in ipairs(window.lines) do l:Destroy() end window.lines = {} end,
	["/console"] = function() if HOOKS.console then HOOKS.console() end end,
	["/help"] = function() HOOKS.tell("/e wave, dance, cheer, laugh or point   /w name message   /mute name   /unmute name   /clear   /console") end,
}
COMMANDS["/emote"], COMMANDS["/whisper"], COMMANDS["/?"] = COMMANDS["/e"], COMMANDS["/w"], COMMANDS["/help"]
-- what the player typed: a command, or something to say
function HOOKS.say(text)
	if text == "" then return end
	local word, rest = text:match("^(/%S*)%s*(.*)$")
	if word then
		for _, c in ipairs(chat:GetDescendants()) do
			if c.ClassName == "TextChatCommand" and c.Enabled and (c.PrimaryAlias:lower() == word:lower() or c.SecondaryAlias ~= "" and c.SecondaryAlias:lower() == word:lower()) then
				local channel = general()
				fire(rawget(c, "__id"), "Triggered", channel and channel:FindFirstChild(R.me().name), text)
				if R.only_side() == "client" then HOOKS.send("command", rawget(c, "__id"), R.me().player, text) end
				return
			end
		end
		local own = chat.CreateDefaultCommands ~= false and COMMANDS[word:lower()]
		if own then own(rest) return end
	end
	local channel = general()
	if channel then speak(text, nil, channel) end
end

function methods:SendAsync(text, metadata)
	if R.side() == "server" then error("SendAsync can only be called by a player's scripts", 2) end
	speak(tostring(text), metadata, self)
end
function methods:DisplaySystemMessage(text, metadata)
	local it = message(self, nil, text, "", metadata)
	local f = callback(self, "OnIncomingMessage") or callback(chat, "OnIncomingMessage")
	local changes = f and f(it)
	fire(rawget(self, "__id"), "MessageReceived", it)
	fire(chat_id, "MessageReceived", it)
	show_line((changes and changes.PrefixText or "") .. (changes and changes.Text ~= "" and changes.Text or text))
	return it
end
function methods:AddUserAsync(user)
	local player = game:GetService("Players"):GetPlayerByUserId(user)
	if not player then return nil, false end
	return self:FindFirstChild(player.Name) or make("TextSource", self, { Name = player.Name, UserId = user }), true
end
function methods:DisplayBubble(part, text) bubble(part, text) end
function methods:CanUserChatAsync() return true end
methods.CanUsersChatAsync, methods.CanUsersDirectChatAsync = methods.CanUserChatAsync, methods.CanUserChatAsync
-- the older Chat service
function methods:Chat(part, text)
	if class_of(check(self)) == "Player" then HOOKS.say(text) return end
	if part:IsA("Model") then part = part:FindFirstChild("Head") or part.PrimaryPart end
	if R.only_side() == "server" then
		for _, player in ipairs(game:GetService("Players"):GetPlayers()) do HOOKS.send("bubble", rawget(part, "__id"), rawget(player, "__id"), text) end
	else
		bubble(part, text)
	end
end
HOOKS.messages.bubble = function(part, _, text) if R.side() == "client" then bubble(wrap(part), text) end end
function methods:FilterStringForBroadcast(text) return HOOKS.clean(tostring(text)) end
HOOKS.made.TextChatMessageProperties = function() return setmetatable({ PrefixText = "", Text = "", Translation = "" }, { __type = "TextChatMessageProperties" }) end

local function step_chat()
	local bar, look = config("ChatInputBarConfiguration"), config("ChatWindowConfiguration")
	local show = not hidden.Chat and not (look and look.Enabled == false)
	if show and channels() then chat_window() end
	if not alive(window.gui) then return end
	set(window.gui, "Enabled", show)
	set(window.box, "Visible", not (bar and bar.Enabled == false))
	if window.down then
		window.down -= 1
		window.list.CanvasPosition = Vector2.new(0, 1e6)
		if window.down == 0 then window.down = nil end
	end
	local key = if bar then enum_name(bar.KeyboardKeyCode) else "Slash"
	local _, slash = N.key(R.engine_key(key))
	if slash and show and window.box.Visible and not R.typing() then window.box:CaptureFocus() end
end

-- ---- names and health over heads ----

local heads = {} -- Humanoid -> { gui, name, back, bar }
local tags_at = -1
for key, v in pairs({ DisplayDistanceType = Enum.HumanoidDisplayDistanceType.Viewer, NameDisplayDistance = 100, HealthDisplayDistance = 100,
	HealthDisplayType = Enum.HumanoidHealthDisplayType.DisplayWhenDamaged, NameOcclusion = Enum.NameOcclusion.OccludeAll }) do
	R.PROP_DEFAULTS.Humanoid[key] = v
end
local function step_names()
	if R.now() - tags_at < 0.2 then return end
	tags_at = R.now()
	local me, gui = R.me(), player_gui()
	if not gui then return end
	local seen, x, y, z = {}, N.camera()
	local eye = Vector3.new(x, y, z)
	for _, id in ipairs(N.instances_of("Humanoid")) do
		local humanoid = wrap(id)
		local model = humanoid.Parent
		local head = model and model:FindFirstChild("Head")
		if head and id ~= me.humanoid and model:IsDescendantOf(workspace) then
			local far = (head.Position - eye).Magnitude
			local how = enum_name(humanoid.DisplayDistanceType)
			local names, healths = humanoid.NameDisplayDistance, humanoid.HealthDisplayDistance
			if how ~= "None" and far < math.max(names, healths) then
				seen[id] = true
				local t = heads[id]
				if not t or not alive(t.gui) or t.head ~= head then
					if t and alive(t.gui) then t.gui:Destroy() end
					t = { head = head, gui = make("BillboardGui", gui, { Name = "MobiusName", Adornee = head, Size = UDim2.fromOffset(220, 44), StudsOffsetWorldSpace = Vector3.new(0, head.Size.Y / 2 + 0.75, 0),
						SizeOffset = Vector2.new(0, 0.2), ResetOnSpawn = false }) }
					t.name = label(t.gui, { Size = UDim2.new(1, 0, 0, 22), Font = BOLD, TextSize = 20, TextStrokeTransparency = 0.4 })
					t.back = make("Frame", t.gui, { Size = UDim2.fromOffset(80, 6), Position = UDim2.new(0.5, -40, 0, 26), BackgroundColor3 = DARK, BorderSizePixel = 0, BackgroundTransparency = 0.3 })
					corner(t.back, 3)
					t.bar = make("Frame", t.back, { BorderSizePixel = 0 })
					corner(t.bar, 3)
					heads[id] = t
				end
				local who = R.player_entry(id)
				local called = rawget(props[id] or {}, "DisplayName") or (if who then who.name else R.decode(N.prop(id, "DisplayName", false)))
				if called == nil or called == "" then called = model.Name end
				local part = math.clamp(humanoid.Health / math.max(humanoid.MaxHealth, 1), 0, 1)
				local health = enum_name(humanoid.HealthDisplayType)
				set(t.name, "Text", if far < names then tostring(called) else "")
				set(t.back, "Visible", far < healths and (health == "AlwaysOn" or health ~= "AlwaysOff" and part < 1))
				set(t.bar, "Size", UDim2.fromScale(part, 1))
				set(t.bar, "BackgroundColor3", Color3.fromHSV(part * 0.33, 0.8, 0.85))
				set(t.gui, "AlwaysOnTop", enum_name(humanoid.NameOcclusion) == "NoOcclusion")
			end
		end
	end
	for id, t in pairs(table.clone(heads)) do
		if not seen[id] then
			heads[id] = nil
			if alive(t.gui) then t.gui:Destroy() end
		end
	end
end
-- one's own health, at the top, once hurt
local own = {}
local function step_health()
	local me = R.me()
	local health, most = N.humanoid_get(me.humanoid, "Health") or 0, N.humanoid_get(me.humanoid, "MaxHealth") or 100
	local part = math.clamp(health / math.max(most, 1), 0, 1)
	local show = part < 1 and not hidden.Health
	if show and not alive(own.gui) then
		own.gui = core_gui("MobiusHealth", 3)
		if not own.gui then return end
		own.gui.IgnoreGuiInset = true
		own.back = make("Frame", own.gui, { Size = UDim2.fromOffset(170, 12), Position = UDim2.new(1, -182, 0, 23), BackgroundColor3 = DARK, BackgroundTransparency = 0.3, BorderSizePixel = 0 })
		corner(own.back, 6)
		own.bar = make("Frame", own.back, { BorderSizePixel = 0 })
		corner(own.bar, 6)
	end
	if not alive(own.gui) then return end
	set(own.gui, "Enabled", show)
	set(own.bar, "Size", UDim2.fromScale(part, 1))
	set(own.bar, "BackgroundColor3", Color3.fromHSV(part * 0.33, 0.8, 0.85))
end

-- ---- emotes ----

local EMOTES = { wave = 128777973, point = 128853357, dance = 182435998, dance2 = 182436842, dance3 = 182436935, laugh = 129423131, cheer = 129423030 }
local emoting = nil
function HOOKS.emote(name)
	local id = EMOTES[tostring(name):lower()]
	local me = R.me()
	if not id or not me then return false end
	if emoting then emoting:Stop() end
	local animation = Instance.new("Animation")
	animation.AnimationId = "rbxassetid://" .. id
	emoting = wrap(me.humanoid):LoadAnimation(animation)
	emoting:Play()
	return true
end
function methods:PlayEmote(name) return HOOKS.emote(name) end
methods.PlayEmoteAsync = methods.PlayEmote
local menu = nil
local function step_emotes()
	if emoting then
		local moving = wrap(R.me().humanoid).MoveDirection.Magnitude > 0.1
		if moving or not emoting.IsPlaying then emoting:Stop() emoting = nil end
	end
	local _, dot = N.key("period")
	if dot and not R.typing() and not hidden.EmotesMenu then
		if alive(menu) then menu:Destroy() menu = nil return end
		menu = core_gui("MobiusEmotes", 6)
		if not menu then return end
		local back = make("Frame", menu, { Size = UDim2.fromOffset(300, 300), AnchorPoint = Vector2.new(0.5, 0.5), Position = UDim2.fromScale(0.5, 0.5), BackgroundColor3 = DARK, BackgroundTransparency = 0.3, BorderSizePixel = 0 })
		corner(back, 150)
		for i, name in ipairs({ "wave", "point", "cheer", "laugh", "dance", "dance2", "dance3" }) do
			local turn = math.rad((i - 1) / 7 * 360 - 90)
			local b = make("TextButton", back, { Size = UDim2.fromOffset(76, 50), AnchorPoint = Vector2.new(0.5, 0.5), Position = UDim2.new(0.5, math.cos(turn) * 102, 0.5, math.sin(turn) * 102),
				Text = name, TextColor3 = WHITE, Font = BOLD, TextSize = 18, BackgroundColor3 = Color3.fromRGB(60, 64, 72), BorderSizePixel = 0 })
			corner(b, 10)
			b.Activated:Connect(function()
				HOOKS.emote(name)
				if alive(menu) then menu:Destroy() end
				menu = nil
			end)
		end
	end
end

-- ---- StarterGui's SetCore: what's hidden, notifications ----

function methods:SetCoreGuiEnabled(kind, on)
	local name = enum_name(kind)
	for _, one in ipairs(if name == "All" then { "PlayerList", "Health", "Backpack", "Chat", "EmotesMenu" } else { name }) do hidden[one] = if on then nil else true end
end
function methods:GetCoreGuiEnabled(kind) return not hidden[enum_name(kind)] end
local notes = {}
local function notify(note)
	local at = core_gui("MobiusNotification", 20)
	if not at then return end
	local buttons = {}
	if note.Button1 then table.insert(buttons, note.Button1) end
	if note.Button2 then table.insert(buttons, note.Button2) end
	local tall = if #buttons > 0 then 100 else 70
	local card = make("Frame", at, { Size = UDim2.fromOffset(280, tall), AnchorPoint = Vector2.new(1, 1), BackgroundColor3 = DARK, BackgroundTransparency = 0.15, BorderSizePixel = 0 })
	corner(card, 8)
	local left = 12
	if note.Icon and note.Icon ~= "" then
		make("ImageLabel", card, { Size = UDim2.fromOffset(46, 46), Position = UDim2.fromOffset(10, 12), BackgroundTransparency = 1, Image = note.Icon })
		left = 66
	end
	label(card, { Text = tostring(note.Title or ""), Font = BOLD, TextSize = 18, Size = UDim2.new(1, -left - 8, 0, 22), Position = UDim2.fromOffset(left, 8), TextXAlignment = Enum.TextXAlignment.Left })
	label(card, { Text = tostring(note.Text or ""), TextSize = 16, Size = UDim2.new(1, -left - 8, 0, 36), Position = UDim2.fromOffset(left, 30), TextXAlignment = Enum.TextXAlignment.Left, TextYAlignment = Enum.TextYAlignment.Top, TextWrapped = true })
	local entry = { gui = at, card = card, tall = tall }
	table.insert(notes, entry)
	local function place()
		local y = -12
		for i = #notes, 1, -1 do
			notes[i].card.Position = UDim2.new(1, -12, 1, y)
			y -= notes[i].tall + 8
		end
	end
	local function close()
		local i = table.find(notes, entry)
		if i then table.remove(notes, i) if alive(at) then at:Destroy() end place() end
	end
	for i, text in ipairs(buttons) do
		local b = make("TextButton", card, { Text = text, Size = UDim2.new(1 / #buttons, -12, 0, 26), Position = UDim2.new((i - 1) / #buttons, 6, 1, -32), BackgroundColor3 = Color3.fromRGB(60, 64, 72), TextColor3 = WHITE, Font = BOLD, TextSize = 16, BorderSizePixel = 0 })
		corner(b, 5)
		b.Activated:Connect(function()
			close()
			local back = note.Callback
			if type(back) == "function" then spawn(back, nil, text) elseif back then back:Invoke(text) end
		end)
	end
	place()
	task.delay(note.Duration or 5, close)
end
local core = {}
function methods:SetCore(name, value)
	if name == "SendNotification" then notify(value)
	elseif name == "ChatMakeSystemMessage" then HOOKS.tell(tostring(value.Text), value.Color)
	elseif name == "ChatActive" then hidden.Chat = if value then nil else true
	elseif name == "DevConsoleVisible" then if HOOKS.console then HOOKS.console(value) end
	elseif name == "TopbarEnabled" then methods.SetCoreGuiEnabled(nil, "All", value) end
	core[name] = value
end
function methods:GetCore(name)
	if name == "ChatActive" then return not hidden.Chat end
	if name == "ChatWindowSize" then return UDim2.new(0.28, 60, 0.25, 60) end
	if name == "ChatWindowPosition" then return UDim2.fromOffset(8, 4) end
	return core[name]
end

local started = false
table.insert(HOOKS.step, function()
	if R.only_side() ~= "client" then
		if not started then R.on_side("server", set_up_channels) end
		started = true
	end
	if R.only_side() == "server" or not R.me() then return end
	step_list()
	step_chat()
	step_names()
	step_health()
	step_emotes()
end)
table.insert(HOOKS.spawned, function(entry, first)
	if R.only_side() == "client" or not first then return end
	local all = channels()
	for _, channel in ipairs(all and all:GetChildren() or {}) do if channel.ClassName == "TextChannel" then sources(channel) end end
end)
