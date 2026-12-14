--!nocheck
-- What scripts run in: errors, the log and the developer console, tags, threads (Actors), dates,
-- modules and models by their number, and text in other languages.
local R = ...
local N, HOOKS, methods, special = R.N, R.HOOKS, R.methods, R.special
for _, event in ipairs({ "MessageOut", "Error" }) do R.EVENTS[event] = true end

-- what the engine itself refuses is a string too, as scripts expect
do
	local function plain(ok, why, ...)
		if not ok and type(why) == "userdata" then
			why = tostring(why):gsub("^runtime error: ", ""):gsub("\nstack traceback.*", "")
		end
		return ok, why, ...
	end
	local call = pcall
	function pcall(fn, ...) return plain(call(fn, ...)) end
end

-- ---- the log, and the developer console (F9, or /console in the chat) ----

local KINDS = { info = "MessageOutput", warn = "MessageWarning", error = "MessageError" }
local history, telling = {}, false
local shown -- the console's, while it's open
do
	local write = N.log
	function N.log(level, text, from)
		write(level, text)
		local line = { message = text, messageType = Enum.MessageType[KINDS[level]], timestamp = os.time() }
		table.insert(history, line)
		if #history > 500 then table.remove(history, 1) end
		if shown then shown.changed = true end
		-- (something said by what hears of it isn't told again, or it would go on for ever)
		if telling then return end
		telling = true
		R.fire(rawget(game:GetService("LogService"), "__id"), "MessageOut", text, line.messageType)
		if level == "error" then
			local said, trace = text:match("^(.-)\n(.*)$")
			local owner = from and N.exists(from) and R.wrap(from) or nil
			R.fire(rawget(game:GetService("ScriptContext"), "__id"), "Error", said or text, trace or "", owner)
		end
		telling = false
	end
end
function methods:GetLogHistory() return table.clone(history) end
function methods:ClearOutput() table.clear(history) end

local COLORS = { MessageOutput = Color3.new(1, 1, 1), MessageWarning = Color3.fromRGB(255, 190, 80), MessageError = Color3.fromRGB(255, 100, 100) }
local make = R.make
local server_lines = {}
HOOKS.messages.log = function(_, e)
	-- (a hub's games don't tell players what their servers say)
	if R.side() ~= "server" or not e or not N.own_server() then return end
	local lines = {}
	for i = math.max(1, #history - 80), #history do table.insert(lines, { history[i].message:sub(1, 400), history[i].messageType.Name }) end
	HOOKS.send("server log", nil, e.player, lines)
end
HOOKS.messages["server log"] = function(_, _, lines)
	server_lines = lines
	if shown then shown.changed = true end
end
local function close()
	if shown and shown.gui.Parent then shown.gui:Destroy() end
	shown = nil
end
local function button(parent, text, x, act)
	local b = make("TextButton", parent, { Text = text, Size = UDim2.fromOffset(74, 24), Position = UDim2.fromOffset(x, 6), BackgroundColor3 = Color3.fromRGB(60, 64, 72), TextColor3 = COLORS.MessageOutput, TextSize = 16, BorderSizePixel = 0 })
	b.Activated:Connect(act)
	return b
end
function HOOKS.console(on)
	if on == nil then on = shown == nil end
	close()
	local me = R.me()
	if not on or not me or R.side() ~= "client" then return end
	local gui = make("ScreenGui", R.wrap(me.player):FindFirstChild("PlayerGui"), { Name = "MobiusConsole", ResetOnSpawn = false, DisplayOrder = 1000 })
	local box = make("Frame", gui, { Size = UDim2.new(0.8, 0, 0.6, 0), Position = UDim2.fromScale(0.1, 0.15), BackgroundColor3 = Color3.fromRGB(20, 22, 26), BackgroundTransparency = 0.1, BorderSizePixel = 0, Active = true })
	local list = make("ScrollingFrame", box, { Size = UDim2.new(1, -16, 1, -44), Position = UDim2.fromOffset(8, 36), BackgroundTransparency = 1, BorderSizePixel = 0, AutomaticCanvasSize = Enum.AutomaticSize.Y, CanvasSize = UDim2.new() })
	make("UIListLayout", list, {})
	shown = { gui = gui, list = list, server = false, changed = true, lines = {} }
	button(box, "Client", 8, function() shown.server, shown.changed = false, true end)
	button(box, "Server", 88, function()
		shown.server, shown.changed = true, true
		HOOKS.send("log", nil, nil)
	end)
	button(box, "Clear", 168, function() table.clear(history) server_lines = {} shown.changed = true end)
	button(box, "Close", 248, close)
end
local function show_lines()
	shown.changed = false
	for _, l in ipairs(shown.lines) do l:Destroy() end
	shown.lines = {}
	local from = shown.server and server_lines or history
	for i = math.max(1, #from - 80), #from do
		local text, kind = from[i].message or from[i][1], from[i].messageType and from[i].messageType.Name or from[i][2]
		table.insert(shown.lines, make("TextLabel", shown.list, {
			Text = text, TextColor3 = COLORS[kind], TextSize = 15, Size = UDim2.new(1, -12, 0, 0), AutomaticSize = Enum.AutomaticSize.Y, TextWrapped = true,
			BackgroundTransparency = 1, TextXAlignment = Enum.TextXAlignment.Left, LayoutOrder = i,
		}))
	end
	shown.list.CanvasPosition = Vector2.new(0, 1e6)
end
local listening, shown_at = false, 0
table.insert(HOOKS.step, function()
	if R.only_side() == "server" or not R.me() then return end
	if not listening then
		listening = true
		R.on_side("client", function()
			game:GetService("UserInputService").InputBegan:Connect(function(input)
				if input.KeyCode == Enum.KeyCode.F9 then HOOKS.console() end
			end)
		end)
	end
	if not shown then return end
	if not shown.gui.Parent then shown = nil return end
	if shown.changed and R.now() - shown_at > 0.2 then
		shown_at = R.now()
		R.on_side("client", show_lines)
	end
end)

-- ---- tags ----

local added, removed, there = {}, {}, {} -- tag -> its signals, and what has it now (in the game)
local function look(inst, gone)
	local id = rawget(inst, "__id")
	local tags = not gone and N.tags(id) or {}
	for tag, having in pairs(there) do
		local has = table.find(tags, tag) ~= nil
		if has ~= (having[id] == true) then
			having[id] = has or nil
			local signal = if has then added[tag] else removed[tag]
			if signal then signal:Fire(inst) end
		end
	end
end
local function watch(tag)
	if there[tag] then return end
	there[tag] = {}
	for _, id in ipairs(N.tagged(tag)) do there[tag][id] = R.wrap(id):IsDescendantOf(game) or nil end
	-- (called of whatever moves in the tree from now on)
	HOOKS.tagged = function(inst, parent)
		local gone = not parent or parent ~= rawget(game, "__id") and not R.wrap(parent):IsDescendantOf(game)
		look(inst, gone)
		for _, d in ipairs(inst:GetDescendants()) do look(d, gone) end
	end
end
function methods:GetInstanceAddedSignal(tag)
	watch(tag)
	added[tag] = added[tag] or R.new_signal()
	return added[tag]
end
function methods:GetInstanceRemovedSignal(tag)
	watch(tag)
	removed[tag] = removed[tag] or R.new_signal()
	return removed[tag]
end
function methods:GetAllTags() return N.all_tags() end
local function set_tag(self, inst, tag, on)
	if tag == nil then inst, tag = self, inst end
	N.set_tag(R.check(inst), tag, on)
	look(inst, not inst:IsDescendantOf(game))
end
-- (CollectionService:AddTag(part, tag), or part:AddTag(tag))
function methods:AddTag(inst, tag) set_tag(self, inst, tag, true) end
function methods:RemoveTag(inst, tag) set_tag(self, inst, tag, false) end

-- ---- Actors: their messages arrive as on Roblox, but it all runs on one thread ----

local bound = {} -- actor -> topic -> signal
function methods:GetActor()
	local at = self
	while at and not at:IsA("Actor") do at = at.Parent end
	return at
end
function methods:BindToMessage(topic, fn)
	local id = R.check(self)
	bound[id] = bound[id] or {}
	bound[id][topic] = bound[id][topic] or R.new_signal()
	return bound[id][topic]:Connect(fn)
end
methods.BindToMessageParallel = methods.BindToMessage
function methods:SendMessage(topic, ...)
	local signal = bound[R.check(self)] and bound[R.check(self)][topic]
	if signal then task.defer(function(...) signal:Fire(...) end, ...) end
end
local SharedMT = { __type = "SharedTable" }
local function shared_table(from)
	local out = setmetatable({}, SharedMT)
	for k, v in pairs(from or {}) do out[k] = if type(v) == "table" and not getmetatable(v) then shared_table(v) else v end
	return out
end
SharedMT.__iter = function(t) return next, t end
SharedTable = {
	new = shared_table,
	clone = function(t, deep) return if deep then shared_table(t) else setmetatable(table.clone(t), SharedMT) end,
	clear = function(t) table.clear(t) end,
	size = function(t)
		local n = 0
		for _ in next, t do n += 1 end
		return n
	end,
	increment = function(t, key, by)
		local was = t[key] or 0
		t[key] = was + by
		return was
	end,
	update = function(t, key, fn) t[key] = fn(t[key]) end,
	isFrozen = function(t) return table.isfrozen(t) end,
	cloneAndFreeze = function(t, deep) return table.freeze(SharedTable.clone(t, deep)) end,
}
local registry = {}
function methods:GetSharedTable(name)
	registry[name] = registry[name] or shared_table()
	return registry[name]
end
function methods:SetSharedTable(name, t) registry[name] = t end

-- ---- dates ----

local Date = { __type = "DateTime" }
Date.__index = Date
local function date(ms)
	ms = ms // 1
	return setmetatable({ UnixTimestamp = ms // 1000, UnixTimestampMillis = ms }, Date)
end
Date.__eq = function(a, b) return a.UnixTimestampMillis == b.UnixTimestampMillis end
local function parts(self, format)
	local d = os.date(format, self.UnixTimestamp)
	return { Year = d.year, Month = d.month, Day = d.day, Hour = d.hour, Minute = d.min, Second = d.sec, Millisecond = self.UnixTimestampMillis % 1000 }
end
function Date:ToUniversalTime() return parts(self, "!*t") end
function Date:ToLocalTime() return parts(self, "*t") end
function Date:ToIsoDate() return os.date("!%Y-%m-%dT%H:%M:%SZ", self.UnixTimestamp) end
local TOKENS = {
	YYYY = "%Y", YY = "%y", MMMM = "%B", MMM = "%b", MM = "%m", DDDD = "%j", DD = "%d", dddd = "%A", ddd = "%a", HH = "%H", hh = "%I", mm = "%M", ss = "%S", A = "%p",
	LTS = "%I:%M:%S %p", LT = "%I:%M %p", LLLL = "%A, %B %d, %Y %I:%M %p", LLL = "%B %d, %Y %I:%M %p", LL = "%B %d, %Y", L = "%m/%d/%Y",
}
local function format(self, how, utc)
	return (how:gsub("%a+", function(word)
		if TOKENS[word] then return os.date((if utc then "!" else "") .. TOKENS[word], self.UnixTimestamp) end
		local d = parts(self, if utc then "!*t" else "*t")
		local short = { M = d.Month, D = d.Day, H = d.Hour, h = (d.Hour - 1) % 12 + 1, m = d.Minute, s = d.Second, a = if d.Hour < 12 then "am" else "pm", SSS = string.format("%03d", d.Millisecond), X = self.UnixTimestamp, x = self.UnixTimestampMillis }
		return if short[word] ~= nil then tostring(short[word]) else nil
	end))
end
function Date:FormatUniversalTime(how) return format(self, how, true) end
function Date:FormatLocalTime(how) return format(self, how, false) end
local function universal(year, month, day, hour, minute, second, ms)
	local noon = os.time({ year = year or 1970, month = month or 1, day = day or 1, hour = 12 })
	-- (os.time reads a Luau table as universal time)
	return date((noon + ((hour or 0) - 12) * 3600 + (minute or 0) * 60 + (second or 0)) * 1000 + (ms or 0))
end
DateTime = {
	now = function() return date(N.unix_time() * 1000) end,
	fromUnixTimestamp = function(t) return date(t * 1000) end,
	fromUnixTimestampMillis = date,
	fromUniversalTime = universal,
	fromLocalTime = function(...)
		local as = universal(...)
		local off = os.time(os.date("*t", as.UnixTimestamp)) - as.UnixTimestamp
		return date(as.UnixTimestampMillis - off * 1000)
	end,
	fromIsoDate = function(text)
		local y, m, d, rest = text:match("^(%d+)%-(%d+)%-(%d+)(.*)$")
		if not y then return nil end
		local h, min, s = rest:match("(%d+):(%d+):?(%d*)")
		return universal(tonumber(y), tonumber(m), tonumber(d), tonumber(h), tonumber(min), tonumber(s))
	end,
}

-- ---- other languages: a LocalizationTable's entries are { Key, Source, Context, Example, Values } ----

local locale
local function player_locale()
	locale = locale or N.locale()
	return locale
end
local function entries_of(inst)
	local text = inst.Contents
	if type(text) ~= "string" or text == "" then return {} end
	local list = {}
	for _, e in ipairs(N.json_decode(text)) do
		table.insert(list, { Key = e.key or "", Source = e.source or "", Context = e.context or "", Example = e.example or "", Values = e.values or {} })
	end
	return list
end
R.PROP_DEFAULTS.LocalizationTable = { Contents = "[]", SourceLocaleId = "en-us" }
function methods:GetEntries() return entries_of(self) end
function methods:SetEntries(list)
	local out = {}
	for _, e in ipairs(list) do table.insert(out, { key = e.Key, source = e.Source, context = e.Context, example = e.Example, values = e.Values }) end
	self.Contents = N.json_encode(out)
end
function methods:SetEntryValue(key, source, context, language, value)
	local list = entries_of(self)
	for _, e in ipairs(list) do
		if e.Key == key and e.Source == source then
			e.Values[language] = value
			return self:SetEntries(list)
		end
	end
	table.insert(list, { Key = key, Source = source, Context = context, Example = "", Values = { [language] = value } })
	self:SetEntries(list)
end
-- the value for a language: its own ("fr-ca"), or the language's anywhere ("fr")
local function value_for(values, language)
	language = language:lower():gsub("_", "-")
	for pass = 1, 2 do
		for name, text in pairs(values) do
			name = name:lower():gsub("_", "-")
			if text ~= "" and (name == language or pass == 2 and name:match("^%a+") == language:match("^%a+")) then return text end
		end
	end
	return nil
end
local function filled(text, args)
	return (text:gsub("{([%w_]+):?([^}]*)}", function(name, kind)
		local v = args and (args[name] or args[tonumber(name)])
		if v == nil then return nil end
		if kind == "int" or kind == "fixed" then return string.format(if kind == "int" then "%d" else "%.2f", v) end
		return tostring(v)
	end))
end
local function translator(language, tables)
	local out = { LocaleId = language }
	local function find(field, what)
		for _, t in ipairs(tables()) do
			for _, e in ipairs(entries_of(t)) do
				if e[field] == what then return value_for(e.Values, language) or (language:match("^en") and e.Source ~= "" and e.Source or nil) end
			end
		end
	end
	function out:Translate(_, text) return find("Source", text) or text end
	function out:FormatByKey(key, args)
		local text = find("Key", key)
		if not text then error(`LocalizationTable has nothing for the key "{key}" in {language}`, 2) end
		return filled(text, args)
	end
	return out
end
local function every_table()
	local list = {}
	for _, id in ipairs(N.instances_of("LocalizationTable")) do table.insert(list, R.wrap(id)) end
	return list
end
function methods:GetTranslator(language) return translator(language, function() return { self } end) end
function methods:GetTranslatorForLocaleAsync(language) return translator(language, every_table) end
function methods:GetTranslatorForPlayerAsync() return translator(player_locale(), every_table) end
methods.GetTranslatorForPlayer = methods.GetTranslatorForPlayerAsync
function methods:GetCountryRegionForPlayerAsync() return (player_locale():match("%-(%a%a)$") or "us"):upper() end
special.LocalizationService = {
	get = function(_, key) if key == "RobloxLocaleId" or key == "SystemLocaleId" then return player_locale() end end,
	set = function() return false end,
}
-- a GUI's own text, in the player's language (AutoLocalize)
local translated, read_at = nil, -math.huge
function HOOKS.translate(text)
	if R.now() - read_at > 5 then
		read_at, translated = R.now(), nil
		if not player_locale():match("^en") then
			for _, t in ipairs(every_table()) do
				for _, e in ipairs(entries_of(t)) do
					local to = value_for(e.Values, player_locale())
					if to and e.Source ~= "" then translated = translated or {} translated[e.Source] = to end
				end
			end
		end
	end
	return translated and translated[text] or text
end

-- ---- what's counted of a game, by day (its owner reads it on the hub) ----

local function count(name, by, sum)
	if R.side() == "client" or game.JobId == "" then return end -- (a hub's games only)
	local key = os.date("!%Y-%m-%d") .. "/" .. name
	while true do
		local was, version = N.kept_get("analytics", key)
		local ok, done = pcall(N.kept_put, "analytics", key, { (was and was[1] or 0) + (by or 1), (was and was[2] or 0) + (sum or 0) }, nil, nil, version or 0)
		if not ok or done then return end
	end
end
local function named(v) return if typeof(v) == "EnumItem" then R.enum_name(v) else tostring(v) end
function methods:LogCustomEvent(_, name, value) count("custom " .. tostring(name), 1, value) end
function methods:LogEconomyEvent(_, flow, currency, amount, _, kind, item) count(`economy {named(flow)} {currency} {named(kind or "")} {item or ""}`, 1, amount) end
function methods:LogProgressionEvent(_, path, status, level) count(`progress {path} {named(status)} {level or ""}`) end
function methods:LogOnboardingFunnelStepEvent(_, step, name) count(`onboarding {step} {name or ""}`) end
function methods:LogFunnelStepEvent(_, funnel, _, step, name) count(`funnel {funnel} {step} {name or ""}`) end
function methods:FireCustomEvent(_, name) count("custom " .. tostring(name)) end
local here, counted_at = {}, 0 -- who was playing at the last count
table.insert(HOOKS.step, function()
	if R.only_side() == "client" or R.now() - counted_at < 60 and next(here) then return end -- (or at once, when there's been nobody)
	local minutes = (R.now() - counted_at) / 60
	local playing = 0
	R.on_side("server", function()
		local now_here = {}
		for _, e in pairs((R.players())) do
			now_here[e.user] = true
			playing += 1
			if not here[e.user] then
				count("visits")
				if game.JobId ~= "" and N.kept_put("visitors", tostring(e.user), N.unix_time(), nil, nil, 0) then count("new players") end
			end
		end
		if playing > 0 then count("minutes", 0, playing * minutes) end
		here = now_here
	end)
	counted_at = R.now()
end)

-- ---- each character gets its own copy of the StarterCharacterScripts; GUIs start afresh with it ----

local given = {} -- character -> what it was given last time
local function starter(class)
	local id = N.instances_of(class)[1]
	return if id then R.wrap(id):GetChildren() else {}
end
table.insert(HOOKS.spawned, function(e, first)
	if R.only_side() == "client" then return end
	local character = R.wrap(e.character)
	for _, old in ipairs(given[e.character] or {}) do old:Destroy() end
	given[e.character] = {}
	for _, thing in ipairs(starter("StarterCharacterScripts")) do
		local copy = thing:Clone()
		copy.Parent = character
		table.insert(given[e.character], copy)
	end
	if first then return end -- (the GUIs came with the player)
	local gui = R.wrap(e.player):FindFirstChildOfClass("PlayerGui")
	for _, thing in ipairs(if gui then starter("StarterGui") else {}) do
		if not (thing:IsA("LayerCollector") and thing.ResetOnSpawn == false) then
			local old = gui:FindFirstChild(thing.Name)
			if old then old:Destroy() end
			thing:Clone().Parent = gui
		end
	end
end)
