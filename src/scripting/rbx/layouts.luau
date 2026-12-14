--!nocheck
-- How GUI objects are arranged: lists that wrap and share their room out (UIFlexItem), pages
-- (UIPageLayout) and tables (UITableLayout). Each gets the things to place, with their sizes, and
-- the room there is.
local R = ...
local HOOKS, GUI, methods, props = R.HOOKS, R.GUI, R.methods, R.props
local N, wrap, check, fire, changed, enum_name = R.N, R.wrap, R.check, R.fire, R.changed, R.enum_name
local gp, udim, component, aligned = GUI.gp, GUI.udim, GUI.component, GUI.aligned

for key, v in pairs({ HorizontalFlex = Enum.UIFlexAlignment.None, VerticalFlex = Enum.UIFlexAlignment.None, ItemLineAlignment = Enum.ItemLineAlignment.Automatic,
	FlexMode = Enum.UIFlexMode.None, GrowRatio = 0, ShrinkRatio = 0 }) do R.PROP_DEFAULTS.UIComponent[key] = v end
R.PROP_DEFAULTS.UIPageLayout = { Animated = true, Circular = false, EasingStyle = Enum.EasingStyle.Back, EasingDirection = Enum.EasingDirection.Out, TweenTime = 1,
	FillDirection = Enum.FillDirection.Horizontal, GamepadInputEnabled = true, ScrollWheelInputEnabled = true, TouchInputEnabled = true }
R.PROP_DEFAULTS.UITableLayout = { Padding = UDim2.new(0, 0, 0, 0), FillEmptySpaceColumns = false, FillEmptySpaceRows = false, MajorAxis = Enum.TableMajorAxis.RowMajor }

-- ---- lists ----

local RATIOS = { Grow = { 1, 0 }, Shrink = { 0, 1 }, Fill = { 1, 1 } }
function GUI.arrange_list(items, layout, x, y, w, h, scale)
	local across = enum_name(gp(layout, "FillDirection")) == "Horizontal"
	local halign, valign = enum_name(gp(layout, "HorizontalAlignment")), enum_name(gp(layout, "VerticalAlignment"))
	local room, side = if across then w else h, if across then h else w
	local long, short = if across then "w" else "h", if across then "h" else "w"
	local gap = udim(gp(layout, "Padding"), room, scale)
	local flex = enum_name(gp(layout, if across then "HorizontalFlex" else "VerticalFlex"))
	-- in lines: one, unless it wraps
	local lines = { { items = {}, total = -gap, thick = 0 } }
	local wraps = gp(layout, "Wraps")
	for _, it in ipairs(items) do
		local line = lines[#lines]
		if wraps and #line.items > 0 and line.total + gap + it[long] > room + 0.5 then
			line = { items = {}, total = -gap, thick = 0 }
			table.insert(lines, line)
		end
		table.insert(line.items, it)
		line.total += it[long] + gap
		line.thick = math.max(line.thick, it[short])
	end
	local line_gap = if wraps then gap else 0
	local thick = -line_gap
	for _, line in ipairs(lines) do thick += line.thick + line_gap end
	local at_side = if across then aligned(valign, y, side, thick) else aligned(halign, x, side, thick)
	for _, line in ipairs(lines) do
		local spare, grow, shrink = room - line.total, 0, 0
		for _, it in ipairs(line.items) do
			local item = component(it.id, "UIFlexItem")
			local mode = item and enum_name(gp(item, "FlexMode"))
			local ratio = RATIOS[mode] or (mode == "Custom" and { gp(item, "GrowRatio"), gp(item, "ShrinkRatio") }) or (flex == "Fill" and { 1, 1 }) or { 0, 0 }
			it.grow, it.shrink = ratio[1], ratio[2] * it[long]
			it.line = enum_name(if item then gp(item, "ItemLineAlignment") else nil)
			grow += it.grow
			shrink += it.shrink
		end
		local share = if spare > 0 then grow else shrink
		if math.abs(spare) > 0.01 and share > 0 then
			for _, it in ipairs(line.items) do it[long] = math.max(it[long] + spare * (if spare > 0 then it.grow else it.shrink) / share, 0) end
			spare = 0
		end
		-- what's left over, round the things
		local n, between = #line.items, gap
		local start = if across then aligned(halign, x, room, room - spare) else aligned(valign, y, room, room - spare)
		if spare > 0 then
			local from = if across then x else y
			if flex == "SpaceBetween" and n > 1 then start, between = from, gap + spare / (n - 1)
			elseif flex == "SpaceAround" then start, between = from + spare / n / 2, gap + spare / n
			elseif flex == "SpaceEvenly" then start, between = from + spare / (n + 1), gap + spare / (n + 1) end
		end
		local whole = if wraps then line.thick else side
		local from = if wraps then at_side else (if across then y else x)
		local default = enum_name(gp(layout, "ItemLineAlignment"))
		for _, it in ipairs(line.items) do
			local how = if it.line and it.line ~= "Automatic" then it.line else default
			if how == "Stretch" then it[short] = whole end
			local where = if how == "Start" then "Left" elseif how == "Center" then "Center" elseif how == "End" then "Right" elseif across then valign else halign
			local cross = aligned(where, from, whole, it[short])
			if across then it.x, it.y = start, cross else it.x, it.y = cross, start end
			start += it[long] + between
		end
		at_side += line.thick + line_gap
	end
end

-- ---- pages ----

local pages = {} -- UIPageLayout -> { ids, at = which, from, to, began }
local function page_at(p, layout)
	if not p.began then return p.to end
	local t = (R.now() - p.began) / math.max(gp(layout, "TweenTime"), 0.01)
	if t >= 1 then return p.to end
	return p.from + (p.to - p.from) * R.ease(gp(layout, "EasingStyle"), gp(layout, "EasingDirection"), t)
end
function GUI.arrange_pages(items, layout, x, y, w, h, scale)
	local p = pages[layout] or { at = 1, from = 0, to = 0 }
	pages[layout] = p
	p.ids = {}
	for i, it in ipairs(items) do p.ids[i] = it.id end
	p.at = math.clamp(p.at, 1, #items)
	local across = enum_name(gp(layout, "FillDirection")) == "Horizontal"
	local gap = udim(gp(layout, "Padding"), if across then w else h, scale)
	local at = page_at(p, layout)
	for i, it in ipairs(items) do
		local off = (i - 1 - at) * ((if across then w else h) + gap)
		it.x = aligned(enum_name(gp(layout, "HorizontalAlignment")), x, w, it.w) + if across then off else 0
		it.y = aligned(enum_name(gp(layout, "VerticalAlignment")), y, h, it.h) + if across then 0 else off
	end
end
local function turn_to(layout, i)
	local p = pages[layout]
	if not p or not p.ids or #p.ids == 0 then
		pages[layout] = { at = math.max(i, 1), from = math.max(i - 1, 0), to = math.max(i - 1, 0) }
		return
	end
	if gp(layout, "Circular") then i = (i - 1) % #p.ids + 1 end
	i = math.clamp(i, 1, #p.ids)
	if i == p.at then return end
	fire(layout, "PageLeave", wrap(p.ids[p.at]))
	p.from = page_at(p, layout)
	p.at, p.to, p.began = i, i - 1, if gp(layout, "Animated") then R.now() else nil
	GUI.touched[layout] = true
	fire(layout, "PageEnter", wrap(p.ids[i]))
	changed(layout, "CurrentPage")
	if not p.began then fire(layout, "Stopped", wrap(p.ids[i])) end
end
function methods:Next() local id = check(self) turn_to(id, (pages[id] and pages[id].at or 1) + 1) end
function methods:Previous() local id = check(self) turn_to(id, (pages[id] and pages[id].at or 1) - 1) end
function methods:JumpToIndex(i) turn_to(check(self), i + 1) end
function methods:JumpTo(page)
	local id = check(self)
	local siblings = {}
	for _, k in ipairs(self.Parent:GetChildren()) do if k:IsA("GuiObject") and k.Visible then table.insert(siblings, k) end end
	table.sort(siblings, function(a, b) return a.LayoutOrder < b.LayoutOrder end)
	local i = table.find(pages[id] and pages[id].ids or {}, check(page)) or table.find(siblings, page)
	if i then turn_to(id, i) end
end
for _, name in ipairs({ "PageEnter", "PageLeave", "Stopped" }) do R.EVENTS[name] = true end
R.special.UIPageLayout = {
	get = function(id, key)
		if key == "CurrentPage" then local p = pages[id] return p and p.ids and p.ids[p.at] and wrap(p.ids[p.at]) end
	end,
	set = function() return false end,
}
table.insert(HOOKS.step, function()
	for id, p in pairs(pages) do
		if not N.exists(id) then
			pages[id] = nil
		elseif p.began then
			GUI.touched[id] = true
			if R.now() - p.began >= gp(id, "TweenTime") then
				p.began = nil
				fire(id, "Stopped", wrap(p.ids[p.at]))
			end
		end
	end
end)

-- ---- tables: each thing is a row, what's in it are its cells ----

function GUI.arrange_table(items, layout, x, y, w, h, scale, size_of)
	local gap = gp(layout, "Padding")
	local gx, gy = udim(gap.X, w, scale), udim(gap.Y, h, scale)
	local by_row = enum_name(gp(layout, "MajorAxis")) ~= "ColumnMajor"
	local wide, tall, rows = {}, {}, {}
	for r, it in ipairs(items) do
		rows[r] = {}
		local c = 0
		for _, k in ipairs(GUI.objects_in(it.id)) do
			c += 1
			local kw, kh = size_of(k, w, h, scale)
			rows[r][c] = k
			local row, column = if by_row then r else c, if by_row then c else r
			wide[column], tall[row] = math.max(wide[column] or 0, kw), math.max(tall[row] or 0, kh)
		end
	end
	local function fill(list, room, between)
		local total = between * (#list - 1)
		for _, v in ipairs(list) do total += v end
		for i in ipairs(list) do list[i] += math.max(room - total, 0) / #list end
	end
	if gp(layout, "FillEmptySpaceColumns") then fill(wide, w, gx) end
	if gp(layout, "FillEmptySpaceRows") then fill(tall, h, gy) end
	local function starts(list, between)
		local at, out = 0, {}
		for i, v in ipairs(list) do out[i] = at at += v + between end
		return out, math.max(at - between, 0)
	end
	local lefts, all_wide = starts(wide, gx)
	local tops, all_tall = starts(tall, gy)
	local ox = aligned(enum_name(gp(layout, "HorizontalAlignment")), x, w, all_wide)
	local oy = aligned(enum_name(gp(layout, "VerticalAlignment")), y, h, all_tall)
	for r, it in ipairs(items) do
		it.x, it.y = ox + (if by_row then 0 else lefts[r] or 0), oy + (if by_row then tops[r] or 0 else 0)
		it.w, it.h = if by_row then all_wide else wide[r] or it.w, if by_row then tall[r] or it.h else all_tall
		for c, k in ipairs(rows[r]) do
			local row, column = if by_row then r else c, if by_row then c else r
			GUI.forced[k] = { ox + lefts[column], oy + tops[row], wide[column], tall[row] }
		end
	end
end
