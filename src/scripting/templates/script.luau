--!strict
-- Each object this script is on gets its own copy of this table and its locals.
local script = {}
local speed = 5

-- Runs once, before the first update.
function script.start(obj)
	mobius.log("Hello from " .. obj.name)
end

-- Runs every frame. dt is the seconds since the last frame.
function script.update(obj, dt: number)
	local move = 0
	if mobius.key_held("left") or mobius.key_held("a") then
		move -= 1
	end
	if mobius.key_held("right") or mobius.key_held("d") then
		move += 1
	end
	obj.position += vector.create(move * speed * dt, 0, 0)
end

return script
