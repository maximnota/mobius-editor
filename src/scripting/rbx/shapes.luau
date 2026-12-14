--!nocheck
-- Parts joined, cut and met while the game runs (see carve.rs).
local R = ...
local N, methods = R.N, R.methods
local wrap, check, id_of = R.wrap, R.check, R.id_of

local function carve(op, first, others, options)
	local ids = { check(first) }
	for _, part in ipairs(others) do table.insert(ids, id_of(part)) end
	local made = N.carve(op, ids)
	if not made then return nil end
	local part = wrap(made)
	if options and options.CollisionFidelity then part.CollisionFidelity = options.CollisionFidelity end
	return part
end
for _, op in ipairs({ "Union", "Subtract", "Intersect" }) do
	-- part:SubtractAsync(parts), and GeometryService:SubtractAsync(part, parts, options), which gives a list
	methods[op .. "Async"] = function(self, parts, also, options)
		if self.ClassName ~= "GeometryService" then
			return carve(op, self, parts, { CollisionFidelity = also }) or error(op .. " left nothing", 2)
		end
		local part = carve(op, parts, also, options)
		return if part then { part } else {}
	end
end
