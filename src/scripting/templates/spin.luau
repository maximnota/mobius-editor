--!strict
-- Spins the object it's on, and bobs it up and down. Space flips the direction.
local script = {}
local speed = 90 -- degrees per second
local start_y = 0

function script.start(obj)
	start_y = obj.position.y
	mobius.log("Press Space to reverse " .. obj.name)
end

function script.update(obj, dt: number)
	if mobius.key_pressed("space") then
		speed = -speed
	end
	obj.rotation += vector.create(0, speed * dt, 0)
	local p = obj.position
	obj.position = vector.create(p.x, start_y + math.sin(mobius.time() * 2) * 0.25, p.z)
end

return script
