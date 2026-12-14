--!nocheck
-- What a game keeps and shares between its servers (see kept.rs): data stores, memory stores,
-- messages, badges and bans; going between its places and servers; friends; and asking the web.
local R = ...
local N, HOOKS, GUI, methods, special = R.N, R.HOOKS, R.GUI, R.methods, R.special
local wrap, check, fire, enum_name, make = R.wrap, R.check, R.fire, R.enum_name, R.make
local new_signal, net_value, net_unvalue = R.new_signal, R.net_value, R.net_unvalue
for _, event in ipairs({ "OnTeleport", "TeleportInitFailed", "LocalPlayerArrivedFromTeleport" }) do R.EVENTS[event] = true end
local function service(name) return game:GetService(name) end
local function only_server(what)
	if R.side() == "client" then error(what .. " can only be used by server scripts", 3) end
end
local function packed(v) if v ~= nil then return net_value(v, {}) end end
local function unpacked(v) if v ~= nil then return net_unvalue(v) end end

-- a long list, a page at a time
local function pages(list, size)
	local at, out = 1, { IsFinished = #list <= size }
	function out:GetCurrentPage() return table.move(list, (at - 1) * size + 1, math.min(at * size, #list), 1, {}) end
	function out:AdvanceToNextPageAsync()
		if out.IsFinished then error("No pages to advance to", 2) end
		at += 1
		out.IsFinished = at * size >= #list
	end
	out.AdvanceToNextPage = out.AdvanceToNextPageAsync
	return out
end

-- ---- data stores ----

local Store = {}
Store.__index = Store
local function key_of(key)
	key = tostring(key)
	if key == "" or #key > 50 then error("A data store's key is 1 to 50 characters", 3) end
	return key
end
local function key_info(version, created, updated, extra)
	return {
		Version = tostring(version), CreatedTime = created * 1000 // 1, UpdatedTime = updated * 1000 // 1,
		GetUserIds = function() return extra and extra.users or {} end,
		GetMetadata = function() return extra and extra.about or {} end,
	}
end
local function extra_of(users, options)
	local about = if type(options) == "table" then options.about or options else nil
	if about or users and #users > 0 then return { users = users, about = about } end
	return nil
end
function Store:GetAsync(key)
	local value, version, created, updated, extra = N.kept_get(self.at, key_of(key))
	if value ~= nil then return unpacked(value), key_info(version, created, updated, extra) end
	return nil
end
function Store:SetAsync(key, value, users, options)
	if value == nil then error("A data store can't keep nil (use RemoveAsync)", 2) end
	if self.sorted and (type(value) ~= "number" or value % 1 ~= 0) then error("An ordered data store keeps whole numbers", 2) end
	return tostring(N.kept_put(self.at, key_of(key), packed(value), extra_of(users, options)))
end
-- (nothing else changes it between `fn` seeing it and what it gave being kept)
function Store:UpdateAsync(key, fn)
	key = key_of(key)
	while true do
		local value, version, created, updated, extra = N.kept_get(self.at, key)
		local info = value ~= nil and key_info(version, created, updated, extra) or nil
		local new, users, about = fn(unpacked(value), info)
		if new == nil then return nil end
		local done = N.kept_put(self.at, key, packed(new), extra_of(users, about), nil, version or 0)
		if done then return new, key_info(done, created or N.unix_time(), N.unix_time(), extra_of(users, about)) end
	end
end
function Store:IncrementAsync(key, by, users, options)
	local now = self:UpdateAsync(key, function(v)
		if v ~= nil and type(v) ~= "number" then error("That key doesn't keep a number", 2) end
		return (v or 0) + (by or 1), users, options and options.about
	end)
	return now
end
function Store:RemoveAsync(key)
	local value, info = self:GetAsync(key)
	if value ~= nil then N.kept_put(self.at, key_of(key), nil) end
	return value, info
end
function Store:ListKeysAsync(prefix, size, _, skip_removed)
	local list = {}
	for _, e in ipairs(N.kept_list(self.at, skip_removed == true)) do
		if (e.value ~= nil or not skip_removed) and e.key:sub(1, #(prefix or "")) == (prefix or "") then table.insert(list, { KeyName = e.key }) end
	end
	return pages(list, if size and size > 0 then size else 50)
end
local function versions(self, key)
	local list = N.kept_before(self.at, key_of(key))
	local value, version, _, updated, extra = N.kept_get(self.at, key_of(key))
	if version then table.insert(list, { value = value, version = version, updated = updated, created = updated, extra = extra }) end
	return list
end
function Store:ListVersionsAsync(key, direction, from, to, size)
	local list = {}
	for _, e in ipairs(versions(self, key)) do
		local at = e.updated * 1000 // 1
		if at >= (from or 0) and at <= (if to and to > 0 then to else math.huge) then
			local item = { Version = tostring(e.version), CreatedTime = at, IsDeleted = e.value == nil }
			if direction and enum_name(direction) == "Descending" then table.insert(list, 1, item) else table.insert(list, item) end
		end
	end
	return pages(list, if size and size > 0 then size else 50)
end
function Store:GetVersionAsync(key, version)
	for _, e in ipairs(versions(self, key)) do
		if tostring(e.version) == tostring(version) then return unpacked(e.value), key_info(e.version, e.created, e.updated, e.extra) end
	end
	return nil
end
function Store:GetVersionAtTimeAsync(key, at)
	local found
	for _, e in ipairs(versions(self, key)) do if e.updated * 1000 <= at then found = e end end
	if found then return unpacked(found.value), key_info(found.version, found.created, found.updated, found.extra) end
	return nil
end
function Store:GetSortedAsync(ascending, size, low, high)
	local list = {}
	for _, e in ipairs(N.kept_list(self.at, true)) do
		local v = unpacked(e.value)
		if type(v) == "number" and v >= (low or -math.huge) and v <= (high or math.huge) then table.insert(list, { key = e.key, value = v }) end
	end
	table.sort(list, function(a, b)
		if a.value == b.value then return a.key < b.key end
		if ascending then return a.value < b.value end
		return a.value > b.value
	end)
	return pages(list, math.clamp(size or 50, 1, 100))
end
function Store:OnUpdate() return { Disconnect = function() end } end
Store.RemoveVersionAsync = function() end

local open = {}
local function open_store(name, sorted)
	only_server("Data stores")
	local at = (if sorted then "sorted:" else "data:") .. name
	if not open[at] then
		-- (a game's saves from before each key was kept by itself)
		local old = N.kept_count(at) == 0 and N.load("DataStore " .. (if sorted then "ordered:" else "") .. name)
		for key, value in pairs(old and net_unvalue(old) or {}) do N.kept_put(at, key, packed(value), nil, nil, 0) end
		open[at] = setmetatable({ at = at, sorted = sorted, Name = name:match("^(.*)/") or name }, Store)
	end
	return open[at]
end
function methods:GetDataStore(name, scope) return open_store(tostring(name) .. "/" .. tostring(scope or "global")) end
function methods:GetOrderedDataStore(name, scope) return open_store(tostring(name) .. "/" .. tostring(scope or "global"), true) end
function methods:GetGlobalDataStore() return open_store("global") end
function methods:ListDataStoresAsync(prefix, size)
	local list = {}
	for _, at in ipairs(N.kept_names()) do
		local name = at:match("^data:(.*)/")
		if name and name:sub(1, #(prefix or "")) == (prefix or "") then table.insert(list, { DataStoreName = name }) end
	end
	return pages(list, if size and size > 0 then size else 50)
end
DataStoreSetOptions = { new = function()
	return { SetMetadata = function(self, about) self.about = about end, GetMetadata = function(self) return self.about or {} end }
end }
DataStoreIncrementOptions = DataStoreSetOptions
DataStoreOptions = { new = function() return { SetExperimentalFeatures = function() end } end }

-- ---- memory stores: shared by the game's servers while any's running, each thing for a while ----

-- the key, what it's sorted by, and the value of each of a map's items
local function items(at)
	local list = {}
	for _, e in ipairs(N.kept_list(at, true)) do table.insert(list, { key = e.key, value = unpacked(e.value), sortKey = e.extra and e.extra.sort }) end
	return list
end
-- sort keys first (numbers before text), then keys
local function before(a, b)
	if a.sortKey ~= b.sortKey then
		if type(a.sortKey) == type(b.sortKey) then return a.sortKey < b.sortKey end
		return if a.sortKey == nil or b.sortKey == nil then a.sortKey ~= nil else type(a.sortKey) == "number"
	end
	return a.key < b.key
end
local Map = {}
Map.__index = Map
local function until_(seconds) return N.unix_time() + math.clamp(seconds or 60, 0, 3888000) end
function Map:GetAsync(key)
	local value, _, _, _, extra = N.kept_get(self.at, tostring(key))
	return unpacked(value), extra and extra.sort
end
function Map:SetAsync(key, value, seconds, sort)
	N.kept_put(self.at, tostring(key), packed(value), sort ~= nil and { sort = sort } or nil, until_(seconds))
	return true
end
function Map:UpdateAsync(key, fn, seconds)
	while true do
		local value, version, _, _, extra = N.kept_get(self.at, tostring(key))
		local new, sort = fn(unpacked(value), extra and extra.sort)
		if new == nil then return nil end
		if N.kept_put(self.at, tostring(key), packed(new), sort ~= nil and { sort = sort } or nil, until_(seconds), version or 0) then return new, sort end
	end
end
function Map:RemoveAsync(key) N.kept_put(self.at, tostring(key), nil) end
function Map:GetRangeAsync(direction, count, low, high)
	local list, out = items(self.at), {}
	local down = enum_name(direction) == "Descending"
	table.sort(list, function(a, b) if down then return before(b, a) end return before(a, b) end)
	for _, item in ipairs(list) do
		if #out >= (count or 100) then break end
		-- (the bounds aren't in it, nor, for one with no key, is anything sorted by the same)
		local after = not low or before(low.key and low or { key = "\u{10FFFF}", sortKey = low.sortKey }, item)
		local under = not high or before(item, { key = high.key or "", sortKey = high.sortKey })
		if after and under then table.insert(out, item) end
	end
	return out
end
function Map:ListItemsAsync(count) return pages(items(self.at), count or 100) end
function Map:GetSizeAsync() return N.kept_count(self.at) end

local Queue = {}
Queue.__index = Queue
function Queue:AddAsync(value, seconds, priority)
	N.kept_put(self.at, string.format("%012d", N.unique()), packed(value), { first = priority or 0 }, until_(seconds))
end
-- takes the first ones out of everybody's sight for a while; RemoveAsync takes them away for good
function Queue:ReadAsync(count, all_or_nothing, wait)
	local give_up = if (wait or -1) < 0 then math.huge else R.now() + wait
	while true do
		local now, list = N.unix_time(), {}
		for _, e in ipairs(N.kept_list(self.at, true)) do if (e.extra.hidden or 0) <= now then table.insert(list, e) end end
		table.sort(list, function(a, b) if a.extra.first ~= b.extra.first then return a.extra.first > b.extra.first end return a.key < b.key end)
		if #list >= (if all_or_nothing then count else 1) then
			local read, out = N.guid(), {}
			for i = 1, math.min(count, #list) do
				local e = list[i]
				if N.kept_put(self.at, e.key, e.value, { first = e.extra.first, hidden = now + self.hides, read = read }, e.expires, e.version) then
					table.insert(out, unpacked(e.value))
				end
			end
			return out, read
		end
		if R.now() >= give_up or not coroutine.isyieldable() then return {}, nil end
		task.wait(0.25)
	end
end
function Queue:RemoveAsync(read)
	for _, e in ipairs(N.kept_list(self.at, true)) do if e.extra.read == read then N.kept_put(self.at, e.key, nil) end end
end
function Queue:GetSizeAsync(skip_hidden)
	local count, now = 0, N.unix_time()
	for _, e in ipairs(N.kept_list(self.at, true)) do if not skip_hidden or (e.extra.hidden or 0) <= now then count += 1 end end
	return count
end
function methods:GetSortedMap(name) only_server("Memory stores") return setmetatable({ at = "memory:sorted:" .. name }, Map) end
function methods:GetHashMap(name) only_server("Memory stores") return setmetatable({ at = "memory:hash:" .. name }, Map) end
function methods:GetQueue(name, hides) only_server("Memory stores") return setmetatable({ at = "memory:queue:" .. name, hides = hides or 30 }, Queue) end

-- ---- messages between servers ----

local listeners, heard = {}, nil -- topic -> its signal; the last message heard
function methods:SubscribeAsync(topic, fn)
	only_server("MessagingService")
	heard = heard or N.kept_heard(math.huge)
	listeners[topic] = listeners[topic] or new_signal()
	return listeners[topic]:Connect(fn)
end
function methods:PublishAsync(topic, message)
	only_server("MessagingService")
	if #N.json_encode(packed(message)) > 1024 then error("A message is at most 1 KB", 2) end
	N.kept_say(tostring(topic), { data = packed(message), sent = N.unix_time() })
end
table.insert(HOOKS.step, function()
	if not heard or R.side() == "client" then return end
	local last, list = N.kept_heard(heard)
	heard = last
	for _, m in ipairs(list) do
		if listeners[m.topic] then listeners[m.topic]:Fire({ Data = unpacked(m.message.data), Sent = m.message.sent }) end
	end
end)

-- ---- badges: what they're called is in the project's badges.json ([{ "id", "name", "description", "image" }]) ----

local function badge(id)
	for _, b in ipairs(N.badges()) do if b.id == id then return b end end
	return { id = id, name = "Badge", description = "" }
end
function methods:UserHasBadgeAsync(user, id) return N.kept_get("badges", user .. "/" .. id) ~= nil end
methods.UserHasBadge = methods.UserHasBadgeAsync
function methods:CheckUserBadgesAsync(user, ids)
	local has = {}
	for _, id in ipairs(ids) do if methods.UserHasBadgeAsync(self, user, id) then table.insert(has, id) end end
	return has
end
function methods:GetBadgeInfoAsync(id)
	local b = badge(id)
	return { Name = b.name, Description = b.description or "", IconImageId = b.image or "", IsEnabled = true }
end
function methods:AwardBadgeAsync(user, id)
	only_server("AwardBadge")
	if not N.kept_put("badges", user .. "/" .. id, N.unix_time(), nil, nil, 0) then return false end
	for _, e in ipairs(R.players()) do
		if e.user == user then HOOKS.send("badge", e.player, e.player, badge(id).name, badge(id).image or "") end
	end
	return true
end
methods.AwardBadge = methods.AwardBadgeAsync
HOOKS.messages.badge = function(_, _, name, image)
	service("StarterGui"):SetCore("SendNotification", { Title = "Badge awarded", Text = name, Icon = image, Duration = 6 })
end

-- ---- sent away for good ----

function methods:BanAsync(config)
	only_server("BanAsync")
	local seconds = config.Duration or -1
	for _, user in ipairs(config.UserIds) do
		local ban = { reason = config.DisplayReason or "", private = config.PrivateReason or "", from = N.unix_time() }
		if seconds > 0 then ban["until"] = N.unix_time() + seconds end
		N.kept_put("bans", tostring(user), ban)
		N.kept_put("ban history", user .. "/" .. N.unix_time() // 1, ban)
		for _, e in ipairs(R.players()) do if e.user == user then wrap(e.player):Kick("You're banned from this game: " .. ban.reason) end end
	end
end
function methods:UnbanAsync(config)
	only_server("UnbanAsync")
	for _, user in ipairs(config.UserIds) do N.kept_put("bans", tostring(user), nil) end
end
function methods:GetBanHistoryAsync(user)
	only_server("GetBanHistoryAsync")
	local list = {}
	for _, e in ipairs(N.kept_list("ban history", true)) do
		if e.key:match("^(.-)/") == tostring(user) then
			local v = e.value
			table.insert(list, 1, { Ban = true, DisplayReason = v.reason, PrivateReason = v.private, Duration = v["until"] and v["until"] - v.from or -1, StartTime = os.date("!%Y-%m-%dT%H:%M:%SZ", v.from // 1) })
		end
	end
	return pages(list, 50)
end

-- ---- other places of the game, and other servers ----

local teleport = service("TeleportService")
local function fail(player, place, why)
	fire(rawget(teleport, "__id"), "TeleportInitFailed", player, Enum.TeleportResult.Failure, why, place, nil)
	error(why, 3)
end
-- the scene a place is: by its number in project.json's "places", or the scene's own name
local function scene_of(place)
	if place == game.PlaceId or place == nil or place == 0 then return N.here().place end
	local scene = if type(place) == "string" and place:match("%.wscene$") then place else N.places()[tostring(place)]
	return scene or nil, `Place {place} isn't in this game: say which scene it is, in project.json's "places"`
end
local function go(players, place, options)
	local scene, why = scene_of(place)
	if not scene then fail(players[1], place, why) end
	local user_list = {}
	for _, p in ipairs(players) do table.insert(user_list, p.UserId) end
	local here = N.here()
	for _, player in ipairs(players) do
		N.kept_put("memory:arrivals", tostring(player.UserId), {
			data = packed(options.data), from = game.PlaceId, with = user_list, code = options.code and here.private,
		}, nil, N.unix_time() + 300)
		fire(check(player), "OnTeleport", Enum.TeleportState.Started, place, options.spawn)
		N.go(check(player), scene, options.server or "", options.code or "")
	end
end
local function private_id(code) return N.hashed(code) end
function methods:ReserveServerAsync(place)
	only_server("ReserveServer")
	local code = (N.guid() .. N.guid()):gsub("-", ""):lower()
	N.kept_put("reserved", code, tostring(place))
	return code, private_id(code)
end
methods.ReserveServer = methods.ReserveServerAsync
function methods:TeleportAsync(place, players, options)
	only_server("TeleportAsync")
	local opts = options or {}
	local code = opts.ReservedServerAccessCode
	if opts.ShouldReserveServer then code = self:ReserveServerAsync(place) end
	go(players, place, { data = options and options:GetTeleportData(), server = opts.ServerInstanceId ~= "" and opts.ServerInstanceId or nil, code = code ~= "" and code or nil })
	return { PrivateServerId = code and private_id(code) or "", ReservedServerAccessCode = code or "" }
end
R.PROP_DEFAULTS.TeleportOptions = { ReservedServerAccessCode = "", ServerInstanceId = "", ShouldReserveServer = false }
function methods:SetTeleportData(data) R.lua_props(check(self)).__data = data end
function methods:GetTeleportData() return R.lua_props(check(self)).__data end
function methods:TeleportToPrivateServer(place, code, players, spawn, data)
	only_server("TeleportToPrivateServer")
	go(players, place, { data = data, code = code, spawn = spawn })
end
function methods:TeleportPartyAsync(place, players, data)
	only_server("TeleportPartyAsync")
	go(players, place, { data = data })
	return ""
end
-- (these two a client can ask for too: for its own player)
local function self_or(player) return player or service("Players").LocalPlayer end
function methods:Teleport(place, player, data)
	if R.side() == "client" then return HOOKS.send("teleport", nil, nil, place, nil, data) end
	go({ player }, place, { data = data })
end
function methods:TeleportToPlaceInstance(place, server, player, spawn, data)
	if R.side() == "client" then return HOOKS.send("teleport", nil, nil, place, server, data) end
	go({ self_or(player) }, place, { data = data, server = server, spawn = spawn })
end
HOOKS.messages.teleport = function(_, e, place, server, data)
	if not e or R.side() ~= "server" then return end
	local ok, why = pcall(go, { wrap(e.player) }, place, { data = data, server = server })
	if not ok then HOOKS.send("teleport failed", e.player, e.player, place, tostring(why)) end
end
HOOKS.messages["teleport failed"] = function(player, _, place, why)
	warn(why)
	fire(rawget(teleport, "__id"), "TeleportInitFailed", wrap(player), Enum.TeleportResult.Failure, why, place, nil)
end
local function arrival(user)
	local came = if R.side() == "client" then N.here().arrived else N.kept_get("memory:arrivals", tostring(user))
	return came or nil
end
function methods:GetJoinData()
	local came = arrival(self.UserId)
	if not came then return {} end
	return { SourcePlaceId = came.from, SourceGameId = game.GameId, TeleportData = unpacked(came.data), Members = came.with }
end
function methods:GetLocalPlayerTeleportData()
	local came = N.here().arrived
	return came and unpacked(came.data)
end
function methods:GetArrivingTeleportGui() return nil end
function methods:SetTeleportGui() end
function methods:GetPlayerPlaceInstanceAsync(user)
	local friend = {}
	for _, f in ipairs(N.kept_get("memory:friends", tostring(user)) or {}) do friend = f end
	return false, "", game.PlaceId, friend.server or ""
end
local settings = {}
function methods:SetTeleportSetting(name, value) settings[name] = value N.save("Teleport settings", packed(settings)) end
function methods:GetTeleportSetting(name)
	if next(settings) == nil then settings = unpacked(N.load("Teleport settings")) or {} end
	return settings[name]
end
function methods:GetGamePlacesAsync()
	local list = {}
	for id, scene in pairs(N.places()) do table.insert(list, { Name = scene:match("([^/]+)%.wscene$") or scene, PlaceId = tonumber(id) }) end
	return pages(list, 50)
end

-- which place and server this is
local was = special.DataModel.get
special.DataModel.get = function(id, key)
	if key == "PlaceId" then
		local here = N.here().place
		for number, scene in pairs(N.places()) do if scene == here then return tonumber(number) end end
		return 0
	end
	if key == "JobId" then return N.here().server end
	if key == "PrivateServerId" then return N.here().private end
	if key == "PrivateServerOwnerId" then return N.here().owner end
	return was(id, key)
end
local players_get = special.Players.get
special.Players.get = function(id, key)
	if key == "MaxPlayers" or key == "PreferredPlayers" then return N.here().max_players end
	return players_get(id, key)
end

-- ---- friends (made on the hub) ----

local function friends(user)
	local list = if R.side() == "client" then N.here().friends else N.kept_get("memory:friends", tostring(user))
	return list or {}
end
function methods:IsFriendsWithAsync(user)
	for _, f in ipairs(friends(self.UserId)) do if f.id == user then return true end end
	return false
end
methods.IsFriendsWith = methods.IsFriendsWithAsync
function methods:GetFriendsAsync(user)
	local list = {}
	for _, f in ipairs(friends(user)) do table.insert(list, { Id = f.id, Username = f.name, DisplayName = f.name, IsOnline = f.server ~= "" }) end
	return pages(list, 50)
end
function methods:GetFriendsOnlineAsync(most)
	local list = {}
	for _, f in ipairs(friends(self.UserId)) do
		if f.server ~= "" and #list < (most or 200) then
			table.insert(list, { VisitorId = f.id, UserName = f.name, DisplayName = f.name, IsOnline = true, LastLocation = f.game, PlaceId = 0, GameId = f.server })
		end
	end
	return list
end
methods.GetFriendsOnline = methods.GetFriendsOnlineAsync
function methods:GetUserInfosByUserIdsAsync(ids)
	local list = {}
	for _, user in ipairs(ids) do
		local name = service("Players"):GetNameFromUserIdAsync(user)
		table.insert(list, { Id = user, Username = name, DisplayName = name, HasVerifiedBadge = false })
	end
	return list
end

-- ---- groups (who's in them: Game Settings has it) ----

local here -- what N.here says, the first time
-- "Ana 255, Ben 10": each name's number
local function ranks(text)
	local out = {}
	for _, one in ipairs(string.split(text, ",")) do
		local name, rank = string.match(one, "^%s*(.-)%s+(%d+)%s*$")
		if name then table.insert(out, { name = name, rank = math.min(tonumber(rank), 255) }) end
	end
	return out
end
local function group(number)
	here = here or N.here()
	for _, g in ipairs(here.groups or {}) do
		if g.number == tostring(number) then return g end
	end
end
local function rank_of(name, number)
	local g, rank = group(number), 0
	if here.maker == "*" or string.lower(here.maker) == string.lower(name) then return 255 end
	for _, member in ipairs(if g then ranks(g.members) else {}) do
		if string.lower(member.name) == string.lower(name) then rank = member.rank end
	end
	return rank
end
local function role(number, rank)
	local g = group(number)
	for _, r in ipairs(if g then ranks(g.roles) else {}) do
		if r.rank == rank then return r.name end
	end
	return if rank == 0 then "Guest" elseif rank == 255 then "Owner" else "Member"
end
function methods:GetRankInGroupAsync(number) return rank_of(self.Name, number) end
function methods:IsInGroupAsync(number) return rank_of(self.Name, number) > 0 end
function methods:GetRoleInGroupAsync(number) return role(number, rank_of(self.Name, number)) end
methods.GetRankInGroup, methods.IsInGroup, methods.GetRoleInGroup = methods.GetRankInGroupAsync, methods.IsInGroupAsync, methods.GetRoleInGroupAsync
local function about(number)
	local g = group(number)
	local roles = {}
	for _, r in ipairs(if g then ranks(g.roles) else {}) do table.insert(roles, { Name = r.name, Rank = r.rank }) end
	local maker = if here.maker == "*" then "" else here.maker
	return { Id = number, Name = g and g.name or "", Description = "", EmblemUrl = "", Owner = { Id = 0, Name = maker }, Roles = roles }
end
R.service_methods("GroupService", {
	GetGroupInfoAsync = function(_, number) return about(number) end,
	GetGroupsAsync = function(_, user)
		local name, list = service("Players"):GetNameFromUserIdAsync(user), {}
		for _, g in ipairs(N.here().groups or {}) do
			local number = tonumber(g.number) or 0
			local rank = rank_of(name, number)
			if rank > 0 then
				local one = about(number)
				one.Rank, one.Role, one.IsPrimary, one.IsInClan = rank, role(number, rank), false, false
				table.insert(list, one)
			end
		end
		return list
	end,
	GetAlliesAsync = function() return pages({}, 50) end,
	GetEnemiesAsync = function() return pages({}, 50) end,
})

-- ---- parties: friends who play on the same server ----

R.PROP_DEFAULTS.Player = R.PROP_DEFAULTS.Player or {}
R.PROP_DEFAULTS.Player.PartyId = ""
local function party_up()
	local all = service("Players"):GetPlayers()
	local lead = {} -- each player's party goes by the least UserId in it
	for _, p in ipairs(all) do lead[p.UserId] = p.UserId end
	for _ = 1, #all do
		for _, p in ipairs(all) do
			for _, f in ipairs(friends(p.UserId)) do
				if lead[f.id] then
					local least = math.min(lead[f.id], lead[p.UserId])
					lead[f.id], lead[p.UserId] = least, least
				end
			end
		end
	end
	local count = {}
	for _, l in pairs(lead) do count[l] = (count[l] or 0) + 1 end
	for _, p in ipairs(all) do
		local id = if count[lead[p.UserId]] > 1 then "party-" .. lead[p.UserId] else ""
		if p.PartyId ~= id then R.set_prop(rawget(p, "__id"), "PartyId", id) end
	end
end
table.insert(HOOKS.spawned, function(_, joined) if joined and R.side() ~= "client" then party_up() end end)
R.service_methods("SocialService", {
	GetPlayersByPartyId = function(_, id)
		local list = {}
		for _, p in ipairs(service("Players"):GetPlayers()) do if id ~= "" and p.PartyId == id then table.insert(list, p) end end
		return list
	end,
	GetPartyAsync = function(self, id)
		local list = {}
		for _, p in ipairs(self:GetPlayersByPartyId(id)) do table.insert(list, { UserId = p.UserId, PlaceId = game.PlaceId, JobId = game.JobId }) end
		return list
	end,
})

-- ---- asking the web (only the sites in the project's "web" list) ----

local asked = {} -- when each request of the last minute was made
local function ask(request)
	only_server("HttpService's requests")
	if not coroutine.isyieldable() then error("Web requests only work in scripts and event handlers", 3) end
	local now = R.now()
	while asked[1] and asked[1] < now - 60 do table.remove(asked, 1) end
	if #asked >= 500 then error("Number of requests exceeded limit", 3) end
	table.insert(asked, now)
	local headers = {}
	for name, value in pairs(request.Headers or {}) do headers[tostring(name)] = tostring(value) end
	local id = N.web_ask(request.Method or "GET", tostring(request.Url), headers, tostring(request.Body or ""))
	while true do
		local done, status, body = N.web_answer(id)
		if done then
			if not status then error(body, 3) end
			return { Success = status >= 200 and status < 300, StatusCode = status, StatusMessage = "", Headers = {}, Body = body }
		end
		task.wait()
	end
end
function methods:RequestAsync(request) return ask(request) end
local function body_of(answer)
	if not answer.Success then error("HTTP " .. answer.StatusCode, 3) end
	return answer.Body
end
function methods:GetAsync(url, _, headers) return body_of(ask({ Url = url, Headers = headers })) end
local TYPES = { ApplicationJson = "application/json", ApplicationXml = "application/xml", ApplicationUrlEncoded = "application/x-www-form-urlencoded", TextPlain = "text/plain", TextXml = "text/xml" }
function methods:PostAsync(url, body, kind, _, headers)
	headers = table.clone(headers or {})
	headers["Content-Type"] = TYPES[kind and enum_name(kind) or "ApplicationJson"]
	return body_of(ask({ Url = url, Method = "POST", Body = body, Headers = headers }))
end
