--!nocheck
-- Roblox's script API for imported places, written on top of a few native functions (`N`,
-- see rbx.rs). Every Instance is a scene entity, known by its id; `game` is id 0.

local N = __native
__native = nil

-- Roblox's own values (Instances, Vector3s, signals...) are userdata there and tables here, so
-- game scripts see "userdata" for them; the prelude keeps the plain `type`
local type = (function()
	local rawtype = type
	type = function(v)
		local t = rawtype(v)
		if t == "table" then
			local mt = getmetatable(v)
			if rawtype(mt) == "table" and rawget(mt, "__type") then return "userdata" end
		end
		return t
	end
	return rawtype
end)()
local now = 0          -- seconds since Play

-- ============================================================================================
-- errors and printing
-- ============================================================================================

local function text_of(...)
	local parts = table.pack(...)
	for i = 1, parts.n do parts[i] = tostring(parts[i]) end
	return table.concat(parts, " ", 1, parts.n)
end

print = function(...) N.log("info", text_of(...)) end
warn = function(...) N.log("warn", text_of(...)) end

do
	local rawtypeof = typeof
	typeof = function(v)
		if type(v) == "table" then
			local mt = getmetatable(v)
			if type(mt) == "table" and rawget(mt, "__type") then
				return mt.__type
			end
		end
		return rawtypeof(v)
	end
end

-- ============================================================================================
-- the scheduler: every script, event handler and task runs in its own coroutine
-- ============================================================================================

local SLEEP = {}   -- yielded by task.wait: wake me later
local PARK = {}    -- yielded while waiting for a signal: whoever fires it wakes me
local sleeping = {}
local deferred = {}
-- each thread's name, the script it belongs to (it stops once that script is destroyed, as on
-- Roblox) and the side of the game it runs on ("server" or "client"): a thread has these from
-- whoever made it, and an event handler from whoever connected it
local threads = setmetatable({}, { __mode = "k" })
local current_side = "server"
-- a runtime that runs one side only (the other is in another world, see host.rs), or nil
local only_side = nil
function __run_side(side)
	only_side = side
	current_side = side
end

local function report(co, err)
	local where = threads[co] and threads[co].name
	local trace = debug.traceback(co, tostring(err))
	N.log("error", (where and (where .. ": ") or "") .. trace, threads[co] and threads[co].script)
end

local function thread_info(name)
	local from = threads[coroutine.running()]
	return { name = name or (from and from.name), side = current_side, script = from and from.script }
end

local function resume(co, ...)
	local info = threads[co]
	if info and info.script and not N.exists(info.script) then return end
	local was = current_side
	current_side = info and info.side or was
	local ok, what, arg = coroutine.resume(co, ...)
	current_side = was
	if not ok then
		report(co, what)
		return
	end
	if coroutine.status(co) == "dead" then
		return
	end
	if what == SLEEP then
		table.insert(sleeping, { co = co, wake = now + (arg or 0), start = now })
	end
	-- PARK, or user code yielding on its own: it waits for whoever holds it
end

local function spawn_fn(fn, name, ...)
	local co = coroutine.create(fn)
	threads[co] = thread_info(name)
	resume(co, ...)
	return co
end

local function wait_seconds(seconds)
	local co = coroutine.running()
	if not coroutine.isyieldable() then
		error("Can't wait here: wait only works in scripts and event handlers", 2)
	end
	local elapsed = coroutine.yield(SLEEP, math.max(seconds or 0, 0))
	return elapsed, now
end

task = {}
function task.wait(seconds) return (wait_seconds(seconds)) end
function task.spawn(f, ...)
	if type(f) == "thread" then resume(f, ...) return f end
	return spawn_fn(f, nil, ...)
end
function task.defer(f, ...)
	local co = type(f) == "thread" and f or coroutine.create(f)
	threads[co] = threads[co] or thread_info()
	table.insert(deferred, { co = co, args = table.pack(...) })
	return co
end
function task.delay(seconds, f, ...)
	return spawn_fn(function(...)
		wait_seconds(seconds)
		f(...)
	end, nil, ...)
end
function task.cancel(co)
	for i = #sleeping, 1, -1 do
		if sleeping[i].co == co then table.remove(sleeping, i) end
	end
	pcall(coroutine.close, co)
end
function task.synchronize() end
function task.desynchronize() end

wait = function(seconds) return wait_seconds(seconds or 0.03) end
spawn = function(f) task.defer(f) end
delay = function(seconds, f) task.delay(seconds, f) end
tick = function() return N.unix_time() end
time = function() return now end
elapsedTime = function() return now end
Wait, Spawn, Delay = wait, spawn, delay

-- ============================================================================================
-- signals
-- ============================================================================================

local Connection = { __type = "RBXScriptConnection" }
Connection.__index = Connection
function Connection:Disconnect()
	self.Connected = false
	local list = self.signal.connections
	for i = #list, 1, -1 do
		if list[i] == self then table.remove(list, i) end
	end
end
Connection.disconnect = Connection.Disconnect

local Signal = { __type = "RBXScriptSignal" }
Signal.__index = Signal

local function new_signal(on_connect)
	return setmetatable({ connections = {}, waiting = {}, on_connect = on_connect }, Signal)
end

function Signal:Connect(fn)
	if type(fn) ~= "function" then error("Connect needs a function", 2) end
	local c = setmetatable({ Connected = true, fn = fn, signal = self, thread = thread_info() }, Connection)
	table.insert(self.connections, c)
	if self.on_connect then self.on_connect() end
	return c
end
Signal.connect = Signal.Connect
Signal.ConnectParallel = Signal.Connect
function Signal:Once(fn)
	local c
	c = self:Connect(function(...)
		c:Disconnect()
		fn(...)
	end)
	return c
end
function Signal:Wait()
	table.insert(self.waiting, coroutine.running())
	if self.on_connect then self.on_connect() end
	return coroutine.yield(PARK)
end
Signal.wait = Signal.Wait
function Signal:Fire(...)
	for _, c in ipairs(table.clone(self.connections)) do
		if c.Connected then
			-- (a destroyed script's connections go with it, as on Roblox)
			if c.thread.script and not N.exists(c.thread.script) then
				c:Disconnect()
			else
				local co = coroutine.create(c.fn)
				threads[co] = c.thread
				resume(co, ...)
			end
		end
	end
	local waiting = self.waiting
	self.waiting = {}
	for _, co in ipairs(waiting) do resume(co, ...) end
end
function Signal:has_listeners()
	return #self.connections > 0 or #self.waiting > 0
end

-- ============================================================================================
-- data types
-- ============================================================================================

local function immutable(t, k) error(tostring(k) .. " cannot be assigned to", 2) end

-- ---- Vector3 ----
local V3 = { __type = "Vector3" }
local V3m = {}
Vector3 = {}
local function v3(x, y, z) return setmetatable({ X = x, Y = y, Z = z }, V3) end
local function is_v3(v) return getmetatable(v) == V3 end
V3.__index = function(v, k)
	if k == "Magnitude" or k == "magnitude" then return math.sqrt(v.X * v.X + v.Y * v.Y + v.Z * v.Z) end
	if k == "Unit" or k == "unit" then
		local m = math.sqrt(v.X * v.X + v.Y * v.Y + v.Z * v.Z)
		if m == 0 then return v3(0, 0, 0) end
		return v3(v.X / m, v.Y / m, v.Z / m)
	end
	if k == "x" then return v.X elseif k == "y" then return v.Y elseif k == "z" then return v.Z end
	return V3m[k]
end
V3.__newindex = immutable
V3.__add = function(a, b) return v3(a.X + b.X, a.Y + b.Y, a.Z + b.Z) end
V3.__sub = function(a, b) return v3(a.X - b.X, a.Y - b.Y, a.Z - b.Z) end
V3.__mul = function(a, b)
	if type(a) == "number" then return v3(a * b.X, a * b.Y, a * b.Z) end
	if type(b) == "number" then return v3(a.X * b, a.Y * b, a.Z * b) end
	return v3(a.X * b.X, a.Y * b.Y, a.Z * b.Z)
end
V3.__div = function(a, b)
	if type(b) == "number" then return v3(a.X / b, a.Y / b, a.Z / b) end
	if type(a) == "number" then return v3(a / b.X, a / b.Y, a / b.Z) end
	return v3(a.X / b.X, a.Y / b.Y, a.Z / b.Z)
end
V3.__idiv = function(a, b)
	local q = V3.__div(a, b)
	return v3(math.floor(q.X), math.floor(q.Y), math.floor(q.Z))
end
V3.__unm = function(a) return v3(-a.X, -a.Y, -a.Z) end
V3.__eq = function(a, b) return a.X == b.X and a.Y == b.Y and a.Z == b.Z end
V3.__tostring = function(v) return string.format("%g, %g, %g", v.X, v.Y, v.Z) end
function V3m:Dot(o) return self.X * o.X + self.Y * o.Y + self.Z * o.Z end
function V3m:Cross(o) return v3(self.Y * o.Z - self.Z * o.Y, self.Z * o.X - self.X * o.Z, self.X * o.Y - self.Y * o.X) end
function V3m:Lerp(o, t) return v3(self.X + (o.X - self.X) * t, self.Y + (o.Y - self.Y) * t, self.Z + (o.Z - self.Z) * t) end
function V3m:Abs() return v3(math.abs(self.X), math.abs(self.Y), math.abs(self.Z)) end
function V3m:Floor() return v3(math.floor(self.X), math.floor(self.Y), math.floor(self.Z)) end
function V3m:Ceil() return v3(math.ceil(self.X), math.ceil(self.Y), math.ceil(self.Z)) end
function V3m:Sign() return v3(math.sign(self.X), math.sign(self.Y), math.sign(self.Z)) end
function V3m:Min(o) return v3(math.min(self.X, o.X), math.min(self.Y, o.Y), math.min(self.Z, o.Z)) end
function V3m:Max(o) return v3(math.max(self.X, o.X), math.max(self.Y, o.Y), math.max(self.Z, o.Z)) end
function V3m:FuzzyEq(o, e) e = e or 1e-5 return (self - o).Magnitude <= e end
function V3m:Angle(o)
	local d = self:Dot(o) / math.max(self.Magnitude * o.Magnitude, 1e-12)
	return math.acos(math.clamp(d, -1, 1))
end
V3m.lerp, V3m.dot, V3m.cross = V3m.Lerp, V3m.Dot, V3m.Cross
function Vector3.new(x, y, z) return v3(x or 0, y or 0, z or 0) end
Vector3.zero, Vector3.one = v3(0, 0, 0), v3(1, 1, 1)
Vector3.xAxis, Vector3.yAxis, Vector3.zAxis = v3(1, 0, 0), v3(0, 1, 0), v3(0, 0, 1)
function Vector3.FromNormalId(n)
	local name = type(n) == "table" and n.Name or n
	local map = { Right = v3(1, 0, 0), Left = v3(-1, 0, 0), Top = v3(0, 1, 0), Bottom = v3(0, -1, 0), Back = v3(0, 0, 1), Front = v3(0, 0, -1) }
	return map[name] or v3(0, 0, 0)
end

-- ---- Vector2 ----
local V2 = { __type = "Vector2" }
local V2m = {}
Vector2 = {}
local function v2(x, y) return setmetatable({ X = x, Y = y }, V2) end
V2.__index = function(v, k)
	if k == "Magnitude" then return math.sqrt(v.X * v.X + v.Y * v.Y) end
	if k == "Unit" then local m = math.sqrt(v.X * v.X + v.Y * v.Y) return m == 0 and v2(0, 0) or v2(v.X / m, v.Y / m) end
	if k == "x" then return v.X elseif k == "y" then return v.Y end
	return V2m[k]
end
V2.__newindex = immutable
V2.__add = function(a, b) return v2(a.X + b.X, a.Y + b.Y) end
V2.__sub = function(a, b) return v2(a.X - b.X, a.Y - b.Y) end
V2.__mul = function(a, b)
	if type(a) == "number" then return v2(a * b.X, a * b.Y) end
	if type(b) == "number" then return v2(a.X * b, a.Y * b) end
	return v2(a.X * b.X, a.Y * b.Y)
end
V2.__div = function(a, b) if type(b) == "number" then return v2(a.X / b, a.Y / b) end return v2(a.X / b.X, a.Y / b.Y) end
V2.__unm = function(a) return v2(-a.X, -a.Y) end
V2.__eq = function(a, b) return a.X == b.X and a.Y == b.Y end
V2.__tostring = function(v) return string.format("%g, %g", v.X, v.Y) end
function V2m:Dot(o) return self.X * o.X + self.Y * o.Y end
function V2m:Lerp(o, t) return v2(self.X + (o.X - self.X) * t, self.Y + (o.Y - self.Y) * t) end
function V2m:Cross(o) return self.X * o.Y - self.Y * o.X end
function Vector2.new(x, y) return v2(x or 0, y or 0) end
Vector2.zero, Vector2.one = v2(0, 0), v2(1, 1)
Vector2.xAxis, Vector2.yAxis = v2(1, 0), v2(0, 1)

-- ---- CFrame: a position and a rotation (by rows), like Roblox's ----
local CF = { __type = "CFrame" }
local CFm = {}
CFrame = {}
local function cf(x, y, z, a, b, c, d, e, f, g, h, i)
	return setmetatable({ X = x, Y = y, Z = z, a, b, c, d, e, f, g, h, i }, CF)
end
local function is_cf(v) return getmetatable(v) == CF end
CF.__index = function(m, k)
	if k == "Position" or k == "p" then return v3(m.X, m.Y, m.Z) end
	if k == "LookVector" or k == "lookVector" then return v3(-m[3], -m[6], -m[9]) end
	if k == "RightVector" or k == "XVector" then return v3(m[1], m[4], m[7]) end
	if k == "UpVector" or k == "YVector" then return v3(m[2], m[5], m[8]) end
	if k == "ZVector" then return v3(m[3], m[6], m[9]) end
	if k == "Rotation" then return cf(0, 0, 0, m[1], m[2], m[3], m[4], m[5], m[6], m[7], m[8], m[9]) end
	if k == "x" then return m.X elseif k == "y" then return m.Y elseif k == "z" then return m.Z end
	return CFm[k]
end
CF.__newindex = immutable
local function rotate(m, x, y, z)
	return m[1] * x + m[2] * y + m[3] * z, m[4] * x + m[5] * y + m[6] * z, m[7] * x + m[8] * y + m[9] * z
end
CF.__mul = function(a, b)
	if is_cf(b) then
		local x, y, z = rotate(a, b.X, b.Y, b.Z)
		-- (written out: games do thousands of these a frame)
		local a1, a2, a3, a4, a5, a6, a7, a8, a9 = a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9]
		local b1, b2, b3, b4, b5, b6, b7, b8, b9 = b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9]
		return cf(a.X + x, a.Y + y, a.Z + z,
			a1 * b1 + a2 * b4 + a3 * b7, a1 * b2 + a2 * b5 + a3 * b8, a1 * b3 + a2 * b6 + a3 * b9,
			a4 * b1 + a5 * b4 + a6 * b7, a4 * b2 + a5 * b5 + a6 * b8, a4 * b3 + a5 * b6 + a6 * b9,
			a7 * b1 + a8 * b4 + a9 * b7, a7 * b2 + a8 * b5 + a9 * b8, a7 * b3 + a8 * b6 + a9 * b9)
	end
	local x, y, z = rotate(a, b.X, b.Y, b.Z)
	return v3(a.X + x, a.Y + y, a.Z + z)
end
CF.__add = function(a, b) return cf(a.X + b.X, a.Y + b.Y, a.Z + b.Z, a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9]) end
CF.__sub = function(a, b) return cf(a.X - b.X, a.Y - b.Y, a.Z - b.Z, a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9]) end
CF.__eq = function(a, b)
	for i = 1, 9 do if a[i] ~= b[i] then return false end end
	return a.X == b.X and a.Y == b.Y and a.Z == b.Z
end
CF.__tostring = function(m)
	return string.format("%g, %g, %g, %g, %g, %g, %g, %g, %g, %g, %g, %g", m.X, m.Y, m.Z, m[1], m[2], m[3], m[4], m[5], m[6], m[7], m[8], m[9])
end

local function from_axes(px, py, pz, r, u, b)
	return cf(px, py, pz, r.X, u.X, b.X, r.Y, u.Y, b.Y, r.Z, u.Z, b.Z)
end
local function look_at(pos, target, up)
	up = up or v3(0, 1, 0)
	local forward = (target - pos).Unit
	if forward.Magnitude == 0 then return cf(pos.X, pos.Y, pos.Z, 1, 0, 0, 0, 1, 0, 0, 0, 1) end
	local right = forward:Cross(up)
	if right.Magnitude < 1e-6 then right = forward:Cross(v3(0, 0, 1)) end
	right = right.Unit
	local top = right:Cross(forward).Unit
	return from_axes(pos.X, pos.Y, pos.Z, right, top, -forward)
end
local function from_quat(px, py, pz, qx, qy, qz, qw)
	local n = math.sqrt(qx * qx + qy * qy + qz * qz + qw * qw)
	if n == 0 then n = 1 end
	qx, qy, qz, qw = qx / n, qy / n, qz / n, qw / n
	return cf(px, py, pz,
		1 - 2 * (qy * qy + qz * qz), 2 * (qx * qy - qz * qw), 2 * (qx * qz + qy * qw),
		2 * (qx * qy + qz * qw), 1 - 2 * (qx * qx + qz * qz), 2 * (qy * qz - qx * qw),
		2 * (qx * qz - qy * qw), 2 * (qy * qz + qx * qw), 1 - 2 * (qx * qx + qy * qy))
end
local function to_quat(m)
	local trace = m[1] + m[5] + m[9]
	if trace > 0 then
		local s = math.sqrt(trace + 1) * 2
		return (m[8] - m[6]) / s, (m[3] - m[7]) / s, (m[4] - m[2]) / s, 0.25 * s
	elseif m[1] > m[5] and m[1] > m[9] then
		local s = math.sqrt(1 + m[1] - m[5] - m[9]) * 2
		return 0.25 * s, (m[2] + m[4]) / s, (m[3] + m[7]) / s, (m[8] - m[6]) / s
	elseif m[5] > m[9] then
		local s = math.sqrt(1 + m[5] - m[1] - m[9]) * 2
		return (m[2] + m[4]) / s, 0.25 * s, (m[6] + m[8]) / s, (m[3] - m[7]) / s
	else
		local s = math.sqrt(1 + m[9] - m[1] - m[5]) * 2
		return (m[3] + m[7]) / s, (m[6] + m[8]) / s, 0.25 * s, (m[4] - m[2]) / s
	end
end
local function rx(a) local c, s = math.cos(a), math.sin(a) return cf(0, 0, 0, 1, 0, 0, 0, c, -s, 0, s, c) end
local function ry(a) local c, s = math.cos(a), math.sin(a) return cf(0, 0, 0, c, 0, s, 0, 1, 0, -s, 0, c) end
local function rz(a) local c, s = math.cos(a), math.sin(a) return cf(0, 0, 0, c, -s, 0, s, c, 0, 0, 0, 1) end

function CFrame.new(a, b, c, ...)
	if a == nil then return cf(0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1) end
	if is_v3(a) then
		if is_v3(b) then return look_at(a, b) end
		return cf(a.X, a.Y, a.Z, 1, 0, 0, 0, 1, 0, 0, 0, 1)
	end
	local rest = { ... }
	if #rest == 9 then return cf(a, b, c, table.unpack(rest)) end
	if #rest == 4 then return from_quat(a, b, c, rest[1], rest[2], rest[3], rest[4]) end
	return cf(a, b or 0, c or 0, 1, 0, 0, 0, 1, 0, 0, 0, 1)
end
CFrame.identity = CFrame.new()
function CFrame.lookAt(pos, target, up) return look_at(pos, target, up) end
function CFrame.fromEulerAnglesXYZ(x, y, z) return rx(x or 0) * ry(y or 0) * rz(z or 0) end
CFrame.Angles = CFrame.fromEulerAnglesXYZ
function CFrame.fromEulerAnglesYXZ(x, y, z) return ry(y or 0) * rx(x or 0) * rz(z or 0) end
CFrame.fromOrientation = CFrame.fromEulerAnglesYXZ
function CFrame.fromAxisAngle(axis, angle)
	local u = axis.Unit
	local s = math.sin(angle / 2)
	return from_quat(0, 0, 0, u.X * s, u.Y * s, u.Z * s, math.cos(angle / 2))
end
function CFrame.fromMatrix(pos, right, up, back)
	back = back or right:Cross(up).Unit
	return from_axes(pos.X, pos.Y, pos.Z, right, up, back)
end
function CFrame.lookAlong(pos, direction, up) return look_at(pos, pos + direction, up) end

function CFm:Inverse()
	local m = self
	local t = { m[1], m[4], m[7], m[2], m[5], m[8], m[3], m[6], m[9] }
	local x, y, z = rotate(t, -m.X, -m.Y, -m.Z)
	return cf(x, y, z, table.unpack(t))
end
function CFm:Lerp(goal, alpha)
	local ax, ay, az, aw = to_quat(self)
	local bx, by, bz, bw = to_quat(goal)
	local dot = ax * bx + ay * by + az * bz + aw * bw
	if dot < 0 then bx, by, bz, bw, dot = -bx, -by, -bz, -bw, -dot end
	local qx, qy, qz, qw
	if dot > 0.9995 then
		qx, qy, qz, qw = ax + (bx - ax) * alpha, ay + (by - ay) * alpha, az + (bz - az) * alpha, aw + (bw - aw) * alpha
	else
		local theta = math.acos(dot)
		local s = math.sin(theta)
		local wa, wb = math.sin((1 - alpha) * theta) / s, math.sin(alpha * theta) / s
		qx, qy, qz, qw = ax * wa + bx * wb, ay * wa + by * wb, az * wa + bz * wb, aw * wa + bw * wb
	end
	return from_quat(self.X + (goal.X - self.X) * alpha, self.Y + (goal.Y - self.Y) * alpha, self.Z + (goal.Z - self.Z) * alpha, qx, qy, qz, qw)
end
function CFm:ToWorldSpace(o) return self * o end
function CFm:ToObjectSpace(o) return self:Inverse() * o end
function CFm:PointToWorldSpace(v) return self * v end
function CFm:PointToObjectSpace(v) return self:Inverse() * v end
function CFm:VectorToWorldSpace(v) local x, y, z = rotate(self, v.X, v.Y, v.Z) return v3(x, y, z) end
function CFm:VectorToObjectSpace(v)
	local m = self
	return v3(m[1] * v.X + m[4] * v.Y + m[7] * v.Z, m[2] * v.X + m[5] * v.Y + m[8] * v.Z, m[3] * v.X + m[6] * v.Y + m[9] * v.Z)
end
function CFm:GetComponents() return self.X, self.Y, self.Z, self[1], self[2], self[3], self[4], self[5], self[6], self[7], self[8], self[9] end
CFm.components = CFm.GetComponents
function CFm:ToEulerAnglesXYZ()
	local m = self
	return math.atan2(-m[6], m[9]), math.asin(math.clamp(m[3], -1, 1)), math.atan2(-m[2], m[1])
end
function CFm:ToEulerAnglesYXZ()
	local m = self
	return math.asin(math.clamp(-m[6], -1, 1)), math.atan2(m[3], m[9]), math.atan2(m[4], m[5])
end
CFm.ToOrientation = CFm.ToEulerAnglesYXZ
function CFm:ToAxisAngle()
	local x, y, z, w = to_quat(self)
	local angle = 2 * math.acos(math.clamp(w, -1, 1))
	local s = math.sqrt(1 - w * w)
	if s < 1e-6 then return v3(1, 0, 0), 0 end
	return v3(x / s, y / s, z / s), angle
end
function CFm:Orthonormalize() return self end
CFm.inverse, CFm.lerp, CFm.toWorldSpace, CFm.toObjectSpace = CFm.Inverse, CFm.Lerp, CFm.ToWorldSpace, CFm.ToObjectSpace
CFm.pointToWorldSpace, CFm.pointToObjectSpace = CFm.PointToWorldSpace, CFm.PointToObjectSpace

-- ---- Color3 ----
local C3 = { __type = "Color3" }
local C3m = {}
Color3 = {}
local function c3(r, g, b) return setmetatable({ R = r, G = g, B = b }, C3) end
C3.__index = function(c, k)
	if k == "r" then return c.R elseif k == "g" then return c.G elseif k == "b" then return c.B end
	return C3m[k]
end
C3.__newindex = immutable
C3.__eq = function(a, b) return a.R == b.R and a.G == b.G and a.B == b.B end
C3.__tostring = function(c) return string.format("%g, %g, %g", c.R, c.G, c.B) end
function Color3.new(r, g, b) return c3(r or 0, g or 0, b or 0) end
function Color3.fromRGB(r, g, b) return c3((r or 0) / 255, (g or 0) / 255, (b or 0) / 255) end
function Color3.fromHSV(h, s, v)
	local i = math.floor(h * 6)
	local f = h * 6 - i
	local p, q, t = v * (1 - s), v * (1 - f * s), v * (1 - (1 - f) * s)
	i = i % 6
	if i == 0 then return c3(v, t, p) elseif i == 1 then return c3(q, v, p) elseif i == 2 then return c3(p, v, t)
	elseif i == 3 then return c3(p, q, v) elseif i == 4 then return c3(t, p, v) else return c3(v, p, q) end
end
function Color3.fromHex(hex)
	hex = hex:gsub("#", "")
	return c3(tonumber(hex:sub(1, 2), 16) / 255, tonumber(hex:sub(3, 4), 16) / 255, tonumber(hex:sub(5, 6), 16) / 255)
end
function Color3.toHSV(c)
	local max, min = math.max(c.R, c.G, c.B), math.min(c.R, c.G, c.B)
	local d = max - min
	local h = 0
	if d > 0 then
		if max == c.R then h = ((c.G - c.B) / d) % 6 elseif max == c.G then h = (c.B - c.R) / d + 2 else h = (c.R - c.G) / d + 4 end
		h = h / 6
	end
	return h, max == 0 and 0 or d / max, max
end
C3m.ToHSV = Color3.toHSV
function C3m:Lerp(o, t) return c3(self.R + (o.R - self.R) * t, self.G + (o.G - self.G) * t, self.B + (o.B - self.B) * t) end
function C3m:ToHex() return string.format("%02X%02X%02X", math.floor(self.R * 255 + 0.5), math.floor(self.G * 255 + 0.5), math.floor(self.B * 255 + 0.5)) end
C3m.lerp = C3m.Lerp

-- ---- BrickColor: the common ones ----
local BRICK = {
	[1] = { "White", 242, 243, 243 }, [194] = { "Medium stone grey", 163, 162, 165 }, [199] = { "Dark stone grey", 99, 95, 98 },
	[21] = { "Bright red", 196, 40, 28 }, [23] = { "Bright blue", 13, 105, 172 }, [24] = { "Bright yellow", 245, 205, 48 },
	[26] = { "Black", 27, 42, 53 }, [28] = { "Dark green", 40, 127, 71 }, [37] = { "Bright green", 75, 151, 75 },
	[106] = { "Bright orange", 218, 133, 65 }, [192] = { "Reddish brown", 105, 64, 40 }, [1001] = { "Institutional white", 248, 248, 248 },
	[1003] = { "Really black", 17, 17, 17 }, [1004] = { "Really red", 255, 0, 0 }, [1009] = { "New Yeller", 255, 255, 0 },
	[1010] = { "Really blue", 0, 0, 255 }, [1020] = { "Lime green", 0, 255, 0 }, [1019] = { "Toothpaste", 0, 255, 255 },
	[1032] = { "Hot pink", 255, 0, 191 }, [1005] = { "Deep orange", 255, 176, 0 }, [1013] = { "Cyan", 4, 175, 236 },
	[1015] = { "Magenta", 170, 0, 170 }, [119] = { "Br. yellowish green", 164, 189, 71 }, [5] = { "Brick yellow", 215, 197, 154 },
	[18] = { "Nougat", 204, 142, 105 }, [38] = { "Dark orange", 160, 95, 53 }, [102] = { "Medium blue", 110, 153, 202 },
	[141] = { "Earth green", 39, 70, 45 }, [151] = { "Sand green", 120, 144, 130 }, [217] = { "Brown", 124, 92, 70 },
	[226] = { "Cool yellow", 253, 234, 141 }, [325] = { "Grime", 127, 142, 100 }, [1002] = { "Mid gray", 205, 205, 205 },
	[1006] = { "Alder", 180, 128, 255 }, [1007] = { "Dusty Rose", 163, 75, 75 }, [1008] = { "Olive", 193, 190, 66 },
	[1011] = { "Navy blue", 0, 32, 96 }, [1012] = { "Deep blue", 33, 84, 185 }, [1014] = { "CGA brown", 170, 85, 0 },
	[1016] = { "Pink", 255, 102, 204 }, [1017] = { "Deep orange", 255, 175, 0 }, [1018] = { "Teal", 18, 238, 212 },
	[1021] = { "Camo", 58, 125, 21 }, [1022] = { "Grime", 127, 142, 100 }, [1023] = { "Lavender", 140, 91, 159 },
	[1024] = { "Pastel light blue", 175, 221, 255 }, [1025] = { "Pastel orange", 255, 201, 201 }, [1026] = { "Pastel violet", 177, 167, 255 },
	[1027] = { "Pastel blue-green", 159, 243, 233 }, [1028] = { "Pastel green", 204, 255, 204 }, [1029] = { "Pastel yellow", 255, 255, 204 },
	[1030] = { "Pastel brown", 255, 204, 153 }, [1031] = { "Royal purple", 98, 37, 209 },
}
local brick_by_name = {}
for number, b in pairs(BRICK) do brick_by_name[b[1]] = number end
local BC = { __type = "BrickColor" }
BrickColor = {}
local function brick(number)
	local b = BRICK[number] or BRICK[194]
	return setmetatable({ Number = number, Name = b[1], Color = c3(b[2] / 255, b[3] / 255, b[4] / 255), r = b[2] / 255, g = b[3] / 255, b = b[4] / 255 }, BC)
end
BC.__eq = function(a, b) return a.Number == b.Number end
BC.__tostring = function(b) return b.Name end
local function closest_brick(c)
	local best, dist = 194, math.huge
	for number, b in pairs(BRICK) do
		local d = (b[2] / 255 - c.R) ^ 2 + (b[3] / 255 - c.G) ^ 2 + (b[4] / 255 - c.B) ^ 2
		if d < dist then best, dist = number, d end
	end
	return brick(best)
end
function BrickColor.new(v, g, b)
	if type(v) == "number" and g then return closest_brick(c3(v, g, b)) end
	if type(v) == "number" then return brick(v) end
	if type(v) == "string" then return brick(brick_by_name[v] or 194) end
	if getmetatable(v) == C3 then return closest_brick(v) end
	return brick(194)
end
BrickColor.palette = function(i) return brick(194) end
BrickColor.random = function()
	local keys = {}
	for k in pairs(BRICK) do table.insert(keys, k) end
	return brick(keys[math.random(#keys)])
end
for fn, number in pairs({ White = 1, Gray = 194, DarkGray = 199, Black = 26, Red = 21, Yellow = 24, Green = 28, Blue = 23 }) do
	BrickColor[fn] = function() return brick(number) end
end

-- ---- UDim, UDim2, ranges, sequences, rays, TweenInfo, Random ----
local UD = { __type = "UDim" }
UD.__index = UD
UD.__add = function(a, b) return UDim.new(a.Scale + b.Scale, a.Offset + b.Offset) end
UD.__sub = function(a, b) return UDim.new(a.Scale - b.Scale, a.Offset - b.Offset) end
UD.__eq = function(a, b) return a.Scale == b.Scale and a.Offset == b.Offset end
UD.__tostring = function(u) return u.Scale .. ", " .. u.Offset end
UDim = { new = function(s, o) return setmetatable({ Scale = s or 0, Offset = o or 0 }, UD) end }
local UD2 = { __type = "UDim2" }
UD2.__index = function(u, k)
	if k == "Width" then return u.X elseif k == "Height" then return u.Y end
	if k == "Lerp" then return function(self, g, t) return UDim2.new(self.X.Scale + (g.X.Scale - self.X.Scale) * t, self.X.Offset + (g.X.Offset - self.X.Offset) * t, self.Y.Scale + (g.Y.Scale - self.Y.Scale) * t, self.Y.Offset + (g.Y.Offset - self.Y.Offset) * t) end end
end
UD2.__add = function(a, b) return UDim2.new(a.X.Scale + b.X.Scale, a.X.Offset + b.X.Offset, a.Y.Scale + b.Y.Scale, a.Y.Offset + b.Y.Offset) end
UD2.__sub = function(a, b) return UDim2.new(a.X.Scale - b.X.Scale, a.X.Offset - b.X.Offset, a.Y.Scale - b.Y.Scale, a.Y.Offset - b.Y.Offset) end
UD2.__eq = function(a, b) return a.X == b.X and a.Y == b.Y end
UD2.__tostring = function(u) return "{" .. tostring(u.X) .. "}, {" .. tostring(u.Y) .. "}" end
UDim2 = {}
function UDim2.new(xs, xo, ys, yo)
	if getmetatable(xs) == UD then return setmetatable({ X = xs, Y = xo }, UD2) end
	return setmetatable({ X = UDim.new(xs, xo), Y = UDim.new(ys, yo) }, UD2)
end
function UDim2.fromScale(x, y) return UDim2.new(x, 0, y, 0) end
function UDim2.fromOffset(x, y) return UDim2.new(0, x, 0, y) end

NumberRange = (function()
	local range = { __type = "NumberRange", __eq = function(a, b) return a.Min == b.Min and a.Max == b.Max end, __tostring = function(r) return r.Min .. " " .. r.Max end }
	return { new = function(a, b) return setmetatable({ Min = a, Max = b or a }, range) end }
end)()
NumberSequenceKeypoint = { new = function(t, v, e) return setmetatable({ Time = t, Value = v, Envelope = e or 0 }, { __type = "NumberSequenceKeypoint" }) end }
ColorSequenceKeypoint = { new = function(t, c) return setmetatable({ Time = t, Value = c }, { __type = "ColorSequenceKeypoint" }) end }
-- a sequence: one value all along, from one value to another, or keypoints
local NumberSequenceMT = { __type = "NumberSequence" }
NumberSequence = { new = function(a, b)
	if type(a) == "table" then return setmetatable({ Keypoints = a }, NumberSequenceMT) end
	return setmetatable({ Keypoints = { NumberSequenceKeypoint.new(0, a or 0), NumberSequenceKeypoint.new(1, b or a or 0) } }, NumberSequenceMT)
end }
local ColorSequenceMT = { __type = "ColorSequence" }
ColorSequence = { new = function(a, b)
	if type(a) == "table" and a[1] ~= nil then return setmetatable({ Keypoints = a }, ColorSequenceMT) end
	return setmetatable({ Keypoints = { ColorSequenceKeypoint.new(0, a), ColorSequenceKeypoint.new(1, b or a) } }, ColorSequenceMT)
end }
PhysicalProperties = { new = function(density, friction, elasticity, frictionWeight, elasticityWeight)
	if typeof(density) == "EnumItem" then density, friction, elasticity = 0.7, 0.3, 0.5 end
	return setmetatable({ Density = density or 0.7, Friction = friction or 0.3, Elasticity = elasticity or 0.5,
		FrictionWeight = frictionWeight or 1, ElasticityWeight = elasticityWeight or 1 }, { __type = "PhysicalProperties" })
end }
Rect = { new = function(a, b, c, d) return setmetatable({ Min = v2(a or 0, b or 0), Max = v2(c or 0, d or 0) }, { __type = "Rect" }) end }
Region3 = { new = function(a, b) return setmetatable({ CFrame = CFrame.new((a + b) / 2), Size = (b - a):Abs() }, { __type = "Region3" }) end }
Ray = { new = function(o, d) return setmetatable({ Origin = o, Direction = d, Unit = { Origin = o, Direction = d.Unit } }, { __type = "Ray" }) end }

local RandomMT = { __type = "Random" }
RandomMT.__index = RandomMT
function RandomMT:NextNumber(a, b) a, b = a or 0, b or 1 return a + math.random() * (b - a) end
function RandomMT:NextInteger(a, b) return math.random(a, b) end
function RandomMT:NextUnitVector() local v repeat v = v3(math.random() * 2 - 1, math.random() * 2 - 1, math.random() * 2 - 1) until v.Magnitude > 0.01 and v.Magnitude <= 1 return v.Unit end
function RandomMT:Shuffle(t) for i = #t, 2, -1 do local j = math.random(i) t[i], t[j] = t[j], t[i] end end
function RandomMT:Clone() return setmetatable({}, RandomMT) end
Random = { new = function(seed) if seed then math.randomseed(seed) end return setmetatable({}, RandomMT) end }

-- ---- Enum: any Enum.Type.Item works; items compare by identity ----
local enum_items = {}
local EnumItemMT = { __type = "EnumItem" }
EnumItemMT.__index = function(item, k) if k == "IsA" then return function(self, t) return self.EnumType == t or tostring(self.EnumType) == tostring(t) end end end
EnumItemMT.__tostring = function(i) return "Enum." .. i.EnumTypeName .. "." .. i.Name end
local EnumTypeMT = { __type = "Enum" }
EnumTypeMT.__tostring = function(t) return rawget(t, "__name") end
EnumTypeMT.__index = function(t, name)
	if name == "GetEnumItems" then
		return function(self)
			local list = {}
			for _, item in pairs(enum_items[rawget(self, "__name")] or {}) do table.insert(list, item) end
			table.sort(list, function(a, b) return a.Value < b.Value end)
			return list
		end
	end
	if name == "FromName" then return function(self, n) return self[n] end end
	local type_name = rawget(t, "__name")
	local items = enum_items[type_name]
	if not items then items = {} enum_items[type_name] = items end
	local item = items[name]
	if not item then
		local count = 0
		for _ in pairs(items) do count += 1 end
		item = setmetatable({ Name = name, Value = count, EnumType = t, EnumTypeName = type_name }, EnumItemMT)
		items[name] = item
	end
	return item
end
local enum_types = {}
Enum = setmetatable({}, {
	__index = function(_, type_name)
		local t = enum_types[type_name]
		if not t then
			t = setmetatable({ __name = type_name }, EnumTypeMT)
			enum_types[type_name] = t
		end
		return t
	end,
	__type = "Enums",
})
-- a few Roblox enums whose numbers scripts compare against
for i, n in ipairs({ "Linear", "Sine", "Back", "Quad", "Quart", "Quint", "Bounce", "Elastic", "Exponential", "Circular", "Cubic" }) do local _ = Enum.EasingStyle[n] end
for _, n in ipairs({ "In", "Out", "InOut" }) do local _ = Enum.EasingDirection[n] end
for i, n in ipairs({ "Automatic", "QualityLevel1", "QualityLevel2", "QualityLevel3", "QualityLevel4", "QualityLevel5", "QualityLevel6", "QualityLevel7", "QualityLevel8", "QualityLevel9", "QualityLevel10" }) do local _ = Enum.SavedQualitySetting[n] end
for n, v in pairs({ First = 0, Input = 100, Camera = 200, Character = 300, Last = 2000 }) do Enum.RenderPriority[n].Value = v end

local function enum_name(v)
	if type(v) == "table" and getmetatable(v) == EnumItemMT then return v.Name end
	return v
end

-- fonts: a family, weight and style
local FONT_WEIGHTS = { Thin = 100, ExtraLight = 200, Light = 300, Regular = 400, Medium = 500, SemiBold = 600, Bold = 700, ExtraBold = 800, Heavy = 900 }
local function font_weight_item(w)
	local wanted = math.clamp(math.floor((tonumber(w) or 400) / 100 + 0.5) * 100, 100, 900)
	for name, weight in pairs(FONT_WEIGHTS) do
		if weight == wanted then return Enum.FontWeight[name] end
	end
end
local FontMT = { __type = "Font" }
FontMT.__index = FontMT
FontMT.__eq = function(a, b) return a.Family == b.Family and a.Weight == b.Weight and a.Style == b.Style end
Font = {}
function Font.new(family, weight, style)
	return setmetatable({ Family = family, Weight = weight or Enum.FontWeight.Regular, Style = style or Enum.FontStyle.Normal, Bold = false }, FontMT)
end
function Font.fromEnum(font) return Font.new("rbxasset://fonts/families/" .. tostring(enum_name(font)) .. ".json") end
function Font.fromName(name, weight, style) return Font.new("rbxasset://fonts/families/" .. name .. ".json", weight, style) end
function Font.fromId(id, weight, style) return Font.new("rbxassetid://" .. tostring(id), weight, style) end

TweenInfo = {
	new = function(time, style, direction, repeats, reverses, delay_time)
		return setmetatable({
			Time = time or 1,
			EasingStyle = style or Enum.EasingStyle.Quad,
			EasingDirection = direction or Enum.EasingDirection.Out,
			RepeatCount = repeats or 0,
			Reverses = reverses or false,
			DelayTime = delay_time or 0,
		}, { __type = "TweenInfo" })
	end,
}

-- ============================================================================================
-- Instances
-- ============================================================================================

local GAME = 0
local Inst = { __type = "Instance" }
local proxies = setmetatable({}, { __mode = "v" })
local props = {}      -- id -> properties set by scripts that the scene can't hold (tables, functions...)
local seen = {}       -- id -> properties read from (or written to) the scene, decoded once
local gui_missing = {} -- id -> properties the scene doesn't have (so it isn't asked again)
-- what changed since the GUI was last laid out, so a GUI none of it touched is drawn as it was
-- (see step_gui): ids whose properties were set (counted if they're GUI objects), and ids
-- whose place in the tree changed or that stand for something else changing (always counted)
-- TOP: the strip at the top of the screen kept for the menu's button, as on Roblox. ScreenGuis
-- start below it (unless they ignore it), and scripts count from there.
local GUI = { touched = {}, moved = {}, cache = {}, kinds = {}, heard = {}, recording = nil, TOP = 58 }
local signals = {}    -- id -> event name -> Signal
local attributes = {} -- id -> attributes, decoded from the scene once
local methods = {}
local game_service
local special = {}    -- class -> getters/setters for properties of that class
local sound_moved     -- (id): an instance moved: sounds in it start or stop (set with the sounds)
-- The players and their characters: each { player, character, humanoid, root, user, name, mine },
-- by Player id (`roster`), in the order they joined (`roster_order`), and by the ids of their
-- character, Humanoid and root part (`by_part`). `me` is this machine's (a client's, or the only
-- one of a game played alone). Asked for again once a frame: players join and leave between them.
local players_id
local roster, roster_order, by_part = {}, {}, {}
local me
local roster_frame, roster_known = 0, -1
-- players join on the first frame, after the scripts first run (as on a Roblox server)
local player_joined_yet = false
local function know_players()
	if roster_known == roster_frame then return end
	roster_known = roster_frame
	local here = {}
	for _, p in ipairs(N.players()) do
		local e = roster[p.player]
		if not e then
			e = {}
			roster[p.player] = e
			table.insert(roster_order, p.player)
		end
		e.player, e.character, e.humanoid, e.root, e.user, e.name, e.mine, e.leaving = p.player, p.model, p.humanoid, p.root, p.user, p.name, p.mine, p.leaving
		by_part[p.model], by_part[p.humanoid], by_part[p.root] = e, e, e
		if p.mine then me = e end
		players_id = players_id or N.parent(p.player)
		here[p.player] = true
	end
	for i = #roster_order, 1, -1 do
		local id = roster_order[i]
		if not here[id] then
			local e = roster[id]
			e.gone = true
			by_part[e.character], by_part[e.humanoid], by_part[e.root] = nil, nil, nil
			roster[id] = nil
			table.remove(roster_order, i)
			if me == e then me = nil end
		end
	end
end
-- this machine's Player id, once it has one
local function know_player()
	know_players()
	return me and me.player
end

local function wrap(id)
	if id == nil then return nil end
	local p = proxies[id]
	if not p then
		p = setmetatable({ __id = id }, Inst)
		proxies[id] = p
	end
	return p
end
-- a player's character, with its HumanoidRootPart as PrimaryPart like Roblox's
local function character(e)
	if not e or not e.character then return nil end
	local id = e.character
	props[id] = props[id] or {}
	props[id].PrimaryPart = props[id].PrimaryPart or wrap(e.root)
	return wrap(id)
end
-- whose Humanoid (or character, or root part) this is
local function player_entry(id)
	know_players()
	return by_part[id]
end
local function id_of(v)
	if type(v) == "table" and getmetatable(v) == Inst then return rawget(v, "__id") end
	return nil
end
local function check(v, what)
	local id = id_of(v)
	if not id then error((what or "Expected an Instance") .. ", got " .. typeof(v), 3) end
	return id
end

local class_parents = {
	Part = "BasePart", SpawnLocation = "Part", WedgePart = "BasePart", CornerWedgePart = "BasePart", TrussPart = "BasePart",
	MeshPart = "BasePart", UnionOperation = "BasePart", NegateOperation = "BasePart", Seat = "Part", VehicleSeat = "BasePart",
	BasePart = "PVInstance", Model = "PVInstance", Workspace = "Model", PVInstance = "Instance",
	Script = "BaseScript", LocalScript = "Script", BaseScript = "LuaSourceContainer", ModuleScript = "LuaSourceContainer",
	IntValue = "ValueBase", NumberValue = "ValueBase", StringValue = "ValueBase", BoolValue = "ValueBase", ObjectValue = "ValueBase",
	Vector3Value = "ValueBase", CFrameValue = "ValueBase", Color3Value = "ValueBase", BrickColorValue = "ValueBase", RayValue = "ValueBase",
	PointLight = "Light", SpotLight = "Light", SurfaceLight = "Light",
	Players = "Instance", Player = "Instance", Humanoid = "Instance", Folder = "Instance",
	ScreenGui = "LayerCollector", BillboardGui = "LayerCollector", SurfaceGui = "LayerCollector", LayerCollector = "GuiBase2d",
	Frame = "GuiObject", TextLabel = "GuiObject", TextButton = "GuiButton", ImageButton = "GuiButton", ImageLabel = "GuiObject",
	TextBox = "GuiObject", ScrollingFrame = "GuiObject", GuiButton = "GuiObject", GuiObject = "GuiBase2d",
}
do
	for _, c in { "AlignOrientation", "AlignPosition", "LinearVelocity", "AngularVelocity", "VectorForce", "Torque", "LineForce",
		"PlaneConstraint", "HingeConstraint", "CylindricalConstraint", "PrismaticConstraint", "SpringConstraint", "RodConstraint",
		"RopeConstraint", "BallSocketConstraint", "UniversalConstraint", "TorsionSpringConstraint", "WeldConstraint",
		"NoCollisionConstraint", "RigidConstraint" } do
		class_parents[c] = "Constraint"
	end
	for _, c in { "BodyVelocity", "BodyGyro", "BodyPosition", "BodyForce", "BodyAngularVelocity", "BodyThrust" } do
		class_parents[c] = "BodyMover"
	end
end
local function is_a(class, wanted)
	while class do
		if class == wanted then return true end
		class = class_parents[class]
	end
	return wanted == "Instance"
end

local VALUE_DEFAULTS = {
	IntValue = 0, NumberValue = 0, StringValue = "", BoolValue = false, ObjectValue = nil,
	Vector3Value = Vector3.zero, CFrameValue = CFrame.identity, Color3Value = Color3.new(), BrickColorValue = BrickColor.new(194),
}
local PROP_DEFAULTS = {
	BasePart = { Velocity = Vector3.zero, AssemblyLinearVelocity = Vector3.zero, AssemblyAngularVelocity = Vector3.zero, Reflectance = 0, Locked = false, Massless = false },
	Model = { PrimaryPart = nil },
	Sound = { Volume = 0.5, Playing = false, Looped = false, SoundId = "", TimePosition = 0, PlaybackSpeed = 1, IsPlaying = false, RollOffMinDistance = 10, RollOffMaxDistance = 10000, TimeLength = 0 },
	AudioPlayer = { Volume = 1, IsPlaying = false, IsReady = true, Looping = false, AutoPlay = false, AutoLoad = true, Asset = "", AssetId = "", TimePosition = 0, TimeLength = 0, PlaybackSpeed = 1 },
	AudioFader = { Volume = 1, Bypass = false },
	Wire = { SourceName = "Output", TargetName = "Input", Connected = true },
	ClickDetector = { MaxActivationDistance = 32 },
	ProximityPrompt = { ActionText = "Interact", ObjectText = "", MaxActivationDistance = 10, HoldDuration = 0, KeyboardKeyCode = Enum.KeyCode.E, Enabled = true,
		RequiresLineOfSight = true, Style = Enum.ProximityPromptStyle.Default, Exclusivity = Enum.ProximityPromptExclusivity.OnePerButton,
		UIOffset = Vector2.zero, ClickablePrompt = true, GamepadKeyCode = Enum.KeyCode.ButtonX, MaxIndicatorDistance = 0, AutoLocalize = true },
	Player = { UserId = 1, DisplayName = "Player1", AccountAge = 365, MembershipType = Enum.MembershipType.None, Team = nil, Neutral = true, RespawnLocation = nil,
		CameraMaxZoomDistance = 128, CameraMinZoomDistance = 0.5, CameraMode = Enum.CameraMode.Classic },
	StarterPlayer = { CameraMaxZoomDistance = 128, CameraMinZoomDistance = 0.5, CameraMode = Enum.CameraMode.Classic },
	Humanoid = { Health = 100, MaxHealth = 100, WalkSpeed = 16, JumpPower = 50, DisplayName = "", Sit = false, PlatformStand = false, AutoRotate = true, HipHeight = 0, UseJumpPower = true, JumpHeight = 7.2, MoveDirection = Vector3.zero, FloorMaterial = Enum.Material.Plastic, RigType = Enum.HumanoidRigType.R6 },
	SpawnLocation = { Neutral = true, TeamColor = BrickColor.new("Medium stone grey"), Enabled = true, AllowTeamChangeOnTouch = false, Duration = 10 },
	Workspace = { Gravity = 196.2, FallenPartsDestroyHeight = -500, StreamingEnabled = false },
}
local function default_of(class, key)
	if key == "Value" and VALUE_DEFAULTS[class] ~= nil then return VALUE_DEFAULTS[class] end
	local c = class
	while c do
		local d = PROP_DEFAULTS[c]
		if d and d[key] ~= nil then return d[key] end
		c = class_parents[c]
	end
	return nil
end

local EVENTS = {
	-- (every Instance has these, so they win over a child of the same name; the rest are true
	-- and a child named like them wins on classes without them, such as a script's "Event")
	Changed = "all", ChildAdded = "all", ChildRemoved = "all", DescendantAdded = "all", DescendantRemoving = "all",
	Destroying = "all", StyledPropertiesChanged = "all", AncestryChanged = "all", AttributeChanged = "all",
	Touched = true, TouchEnded = true,
	Died = true, HealthChanged = true, Running = true, Jumping = true, StateChanged = true, MoveToFinished = true, FreeFalling = true,
	Climbing = true, GettingUp = true, Swimming = true, Seated = true, PlatformStanding = true, Ragdoll = true, FallingDown = true,
	Strafing = true, StateEnabledChanged = true, AnimationPlayed = true, ApplyDescriptionFinished = true,
	MouseButton1Up = true, MouseButton2Click = true, MouseButton2Down = true, MouseButton2Up = true, MouseEnter = true,
	MouseLeave = true, MouseMoved = true, MouseWheelForward = true, MouseWheelBackward = true, FocusLost = true, Focused = true,
	ReturnPressedFromOnScreenKeyboard = true, DidLoop = true, KeyframeReached = true,
	ChildRemoving = "all",
	PlayerAdded = true, PlayerRemoving = true, CharacterAdded = true, CharacterRemoving = true, CharacterAppearanceLoaded = true, Chatted = true,
	Heartbeat = true, Stepped = true, RenderStepped = true, PreSimulation = true, PostSimulation = true, PreRender = true, PreAnimation = true,
	InputBegan = true, InputEnded = true, InputChanged = true, JumpRequest = true, LastInputTypeChanged = true,
	GamepadConnected = true, GamepadDisconnected = true, TextBoxFocused = true, TextBoxFocusReleased = true,
	WindowFocused = true, WindowFocusReleased = true, TouchStarted = true, TouchMoved = true, TouchTap = true,
	PointerAction = true, TouchPinch = true, TouchPan = true, TouchRotate = true, TouchSwipe = true, TouchLongPress = true,
	DeviceAccelerationChanged = true, DeviceGravityChanged = true, DeviceRotationChanged = true, JumpRequestChanged = true,
	MouseClick = true, RightMouseClick = true, MouseHoverEnter = true, MouseHoverLeave = true,
	Triggered = true, TriggerEnded = true, PromptButtonHoldBegan = true, PromptButtonHoldEnded = true, PromptShown = true, PromptHidden = true,
	PromptTriggered = true, PromptTriggerEnded = true, PromptPurchaseFinished = true, PromptGamePassPurchaseFinished = true, PromptProductPurchaseFinished = true,
	PromptBundlePurchaseFinished = true, PromptPremiumPurchaseFinished = true, PromptSubscriptionPurchaseFinished = true,
	Close = true, Event = true, OnServerEvent = true, OnClientEvent = true, Completed = true, Activated = true, MouseButton1Click = true, MouseButton1Down = true,
	Equipped = true, Unequipped = true, Ended = true, Played = true, Stopped = true, Loaded = true,
}

-- what the files in rbx/ add to: run each frame before physics (`step`) and after (`render`),
-- when something of a class gets a new parent (`parented`), when a message of their own comes
-- from the other side (`messages`; see `send`), and when a player's character is new (`spawned`)
-- pointed: events of GUI objects the mouse (or a finger) makes happen
-- made: what Instance.new makes that is no Instance here; hidden: the CoreGui scripts turned off; empty: services' properties that can be nil (a server has no LocalPlayer)
local HOOKS = { made = {}, hidden = {}, empty = { LocalPlayer = true, SelectedObject = true }, listened = {}, pointed = { InputBegan = true, InputChanged = true, InputEnded = true, MouseEnter = true, MouseLeave = true, MouseMoved = true,
	MouseWheelForward = true, MouseWheelBackward = true, TouchTap = true, TouchPan = true, TouchLongPress = true }, step = {}, render = {}, parented = {}, messages = {}, spawned = {}, descendants = 0, ancestries = 0 }
local touch_listeners = {}
local function get_signal(id, name)
	local list = signals[id]
	if not list then list = {} signals[id] = list end
	local s = list[name]
	if not s then
		local on_connect = nil
		if name == "Touched" or name == "TouchEnded" then
			on_connect = function()
				if not touch_listeners[id] then
					touch_listeners[id] = true
					N.listen_touch(id)
				end
			end
		end
		if name == "DescendantAdded" or name == "DescendantRemoving" then
			on_connect = function() HOOKS.descendants += 1 end
		elseif name == "AncestryChanged" then
			on_connect = function() HOOKS.ancestries += 1 end
		end
		if HOOKS.pointed[name] then
			on_connect = function() HOOKS.listened[id] = true end
		end
		s = new_signal(on_connect)
		list[name] = s
	end
	return s
end
local function fire(id, name, ...)
	local list = signals[id]
	local s = list and list[name]
	if s then s:Fire(...) end
end
-- tells scripts a property changed
local function changed(id, key)
	fire(id, "Changed", key)
	fire(id, "Changed:" .. key)
end

local children_ids = N.children
local function child_named(id, name)
	if type(name) == "number" then name = tostring(name) end -- (a name's often a player's UserId)
	for _, child in ipairs(children_ids(id)) do
		if N.name(child) == name then return wrap(child) end
	end
end
-- what's kept in Lua for an instance
local function lua_props(id)
	local kept = props[id]
	if not kept then kept = {} props[id] = kept end
	return kept
end

-- a property or attribute the place was saved with (see the "prop" native)
local function decode(kind, ...)
	if kind == nil then return nil end
	if kind == "value" then return (...) end
	if kind == "bytes" then return N.unhex(...) end
	if kind == "buffer" then return buffer.fromstring(N.unhex(...)) end
	if kind == "Vector3" then return v3(...) end
	if kind == "Vector2" then return v2(...) end
	if kind == "Color3" then return c3(...) end
	if kind == "BrickColor" then return BrickColor.new(c3(...)) end
	if kind == "CFrame" then return cf(...) end
	if kind == "UDim" then return UDim.new(...) end
	if kind == "UDim2" then return UDim2.new(...) end
	if kind == "NumberRange" then return NumberRange.new(...) end
	if kind == "Enum" then
		local type_name, item = ...
		return Enum[type_name][item]
	end
	if kind == "Instance" then return wrap((...)) end
	if kind == "Font" then
		local family, weight, style = ...
		return Font.new(family, font_weight_item(weight), Enum.FontStyle[style or "Normal"])
	end
	if kind == "Rect" then return Rect.new(...) end
	if kind == "PhysicalProperties" then return PhysicalProperties.new(...) end
	if kind == "ColorSequence" then
		local v, points = table.pack(...), {}
		for i = 1, v.n - 3, 4 do table.insert(points, ColorSequenceKeypoint.new(v[i], c3(v[i + 1], v[i + 2], v[i + 3]))) end
		return ColorSequence.new(points)
	end
	if kind == "NumberSequence" then
		local v, points = table.pack(...), {}
		for i = 1, v.n - 2, 3 do table.insert(points, NumberSequenceKeypoint.new(v[i], v[i + 1], v[i + 2])) end
		return NumberSequence.new(points)
	end
	return nil
end
-- the other way: a value as the scene stores it ("prop" reads it back), or nothing when only Lua
-- can hold it (tables, functions, infinities...)
local function encode(v)
	local t = typeof(v)
	if t == "boolean" then return "value", v end
	if t == "number" then if v == v then return "value", v end return nil end
	if t == "string" then if utf8.len(v) then return "value", v end return "bytes", N.hex(v) end
	if t == "buffer" then return "buffer", N.hex(buffer.tostring(v)) end
	if t == "Instance" then return "Instance", rawget(v, "__id") end
	if t == "Vector3" then return "Vector3", v.X, v.Y, v.Z end
	if t == "Vector2" then return "Vector2", v.X, v.Y end
	if t == "Color3" then return "Color3", v.R, v.G, v.B end
	if t == "BrickColor" then local c = v.Color return "BrickColor", c.R, c.G, c.B end
	if t == "CFrame" then return "CFrame", v:GetComponents() end
	if t == "UDim" then return "UDim", v.Scale, v.Offset end
	if t == "UDim2" then return "UDim2", v.X.Scale, v.X.Offset, v.Y.Scale, v.Y.Offset end
	if t == "NumberRange" then return "NumberRange", v.Min, v.Max end
	if t == "EnumItem" then return "Enum", v.EnumTypeName, v.Name end
	if t == "ColorSequence" then
		local out = {}
		for _, k in ipairs(v.Keypoints) do
			local c = k.Value
			table.insert(out, k.Time) table.insert(out, c.R) table.insert(out, c.G) table.insert(out, c.B)
		end
		return "ColorSequence", table.unpack(out)
	end
	if t == "NumberSequence" then
		local out = {}
		for _, k in ipairs(v.Keypoints) do
			table.insert(out, k.Time) table.insert(out, k.Value) table.insert(out, k.Envelope or 0)
		end
		return "NumberSequence", table.unpack(out)
	end
	if t == "Rect" then return "Rect", v.Min.X, v.Min.Y, v.Max.X, v.Max.Y end
	if t == "PhysicalProperties" then return "PhysicalProperties", v.Density, v.Friction, v.Elasticity, v.FrictionWeight, v.ElasticityWeight end
	if t == "Font" then
		return "Font", tostring(v.Family), FONT_WEIGHTS[enum_name(v.Weight)] or 400, enum_name(v.Style) or "Normal"
	end
	return nil
end
local function finite(kind, ...)
	if kind == nil then return false end
	if kind == "value" or kind == "Instance" or kind == "Enum" then return true end
	for i = 1, select("#", ...) do
		local n = select(i, ...)
		if n ~= n then return false end
	end
	return true
end
-- keeps what a script set in the scene, so it goes wherever the scene goes (to clients, into
-- saves); false when only Lua can hold it. nil removes it.
local function store(id, key, value, attribute)
	if value == nil then
		N.set_prop(id, key, attribute)
		return true
	end
	local function put(kind, ...)
		if not finite(kind, ...) then return false end
		N.set_prop(id, key, attribute, kind, ...)
		return true
	end
	return put(encode(value))
end
local function saved_attributes(id)
	local a = attributes[id]
	if not a then
		a = {}
		for _, name in ipairs(N.attribute_names(id)) do
			a[name] = decode(N.prop(id, name, true))
		end
		attributes[id] = a
	end
	return a
end
local class_of = N.class
local function child_of_class(id, class)
	for _, child in ipairs(children_ids(id)) do
		if class_of(child) == class then return child end
	end
end
local function in_degrees(at)
	local x, y, z = at:ToOrientation()
	return v3(math.deg(x), math.deg(y), math.deg(z))
end
local function from_degrees(v) return CFrame.fromOrientation(math.rad(v.X), math.rad(v.Y), math.rad(v.Z)) end

-- ---- converting the scene's numbers to Roblox values ----
local function get_native(id, key)
	if key == "Position" or key == "Size" then local x, y, z = N.get(id, key) if x then return v3(x, y, z) end
	elseif key == "CFrame" or key == "Orientation" or key == "Rotation" then
		local t = table.pack(N.get(id, "CFrame"))
		if t.n ~= 12 then return nil end
		local at = cf(table.unpack(t, 1, 12))
		return if key == "CFrame" then at else in_degrees(at)
	elseif key == "Color" then local r, g, b = N.get(id, key) if r then return c3(r, g, b) end
	elseif key == "BrickColor" then local r, g, b = N.get(id, "Color") if r then return closest_brick(c3(r, g, b)) end
	elseif key == "Material" then local m = N.get(id, key) if m then return Enum.Material[m] end
	elseif key == "Shape" then return Enum.PartType[N.get(id, key) or "Block"]
	else return N.get(id, key) end
	return nil
end
-- properties Mobius keeps in the entity itself, and the type each has there (a GUI object's Size
-- is a UDim2 and its Rotation a number: those are ordinary properties instead)
local NATIVE = {
	Position = "Vector3", Size = "Vector3", CFrame = "CFrame", Orientation = "Vector3", Rotation = "Vector3", Color = "Color3",
	BrickColor = "BrickColor", Material = "EnumItem", Shape = "EnumItem", Transparency = "number", Anchored = "boolean", CanCollide = "boolean",
	CanTouch = "boolean", CastShadow = "boolean", Disabled = "boolean", Enabled = "boolean", Brightness = "number", Range = "number",
}
-- (a constraint's or a mover's Position, CFrame... are its target, not where it is)
NATIVE.effects = { ParticleEmitter = true, Beam = true, Trail = true, Fire = true, Smoke = true, Sparkles = true }
function NATIVE.skip(class, key)
	if key == "Shape" then return class ~= "Part" end
	if is_a(class, "GuiBase2d") or is_a(class, "UIComponent") or NATIVE.effects[class] or class == "Pose" then return true end
	return (key == "Position" or key == "CFrame" or key == "Size" or key == "Orientation" or key == "Rotation")
		and (is_a(class, "Constraint") or is_a(class, "BodyMover"))
end
local function set_native(id, key, v)
	if key == "Position" or key == "Size" then N.set(id, key, v.X, v.Y, v.Z)
	elseif key == "CFrame" then N.set(id, key, v:GetComponents())
	elseif key == "Orientation" or key == "Rotation" then
		N.set(id, "CFrame", (from_degrees(v) + get_native(id, "Position")):GetComponents())
	elseif key == "Color" then N.set(id, key, v.R, v.G, v.B)
	elseif key == "BrickColor" then local c = v.Color N.set(id, "Color", c.R, c.G, c.B)
	elseif key == "Material" or key == "Shape" then N.set(id, key, enum_name(v))
	else N.set(id, key, v) end
end

-- a property with no field of its own in the scene: kept with the entity's Roblox properties
-- when the scene can hold it, else in Lua
local function set_prop(id, key, value)
	GUI.touched[id] = true
	local known = seen[id]
	if type(key) == "string" and store(id, key, value, false) then
		local own = props[id]
		if own then own[key] = nil end
		if value ~= nil then
			if not known then known = {} seen[id] = known end
			known[key] = value
		elseif known then
			known[key] = nil
		end
	else
		if type(key) == "string" then N.set_prop(id, key, false) end
		lua_props(id)[key] = value
		if known then known[key] = nil end
	end
end

-- ---- class-specific properties ----
local function health_changed(id, before, after)
	if after == before then return end
	fire(id, "HealthChanged", after)
	if after <= 0 and before > 0 then fire(id, "Died") end
end
local function humanoid_state(id)
	local _, _, _, _, airborne, rising, _, state = N.humanoid_motion(id)
	if not state or state == "" then state = "Running" end
	if N.is_walker(id) then return Enum.HumanoidStateType[state] end
	if (N.humanoid_get(id, "Health") or 100) <= 0 then state = "Dead"
	elseif N.seat_of(id) then state = "Seated"
	elseif airborne and state == "Running" then state = if rising > 0 then "Jumping" else "Freefall" end
	return Enum.HumanoidStateType[state]
end
special.Humanoid = {
	get = function(id, key)
		local e = player_entry(id)
		if not e or e.humanoid ~= id then return HOOKS.npc_get(id, key) end
		if key == "Health" or key == "MaxHealth" or key == "WalkSpeed" or key == "JumpPower" then return N.humanoid_get(id, key) end
		if key == "RootPart" then return wrap(e.root) end
		if key == "DisplayName" then return props[id] and props[id].DisplayName or e.name end
		if key == "SeatPart" then local seat = N.seat_of(id) return seat and wrap(seat) or nil end
		if key == "Sit" then return N.seat_of(id) ~= nil end
		if key == "JumpHeight" then return N.humanoid_get(id, "JumpPower") ^ 2 / (2 * workspace.Gravity) end
		if key == "Jump" or key == "MoveDirection" or key == "FloorMaterial" then
			local x, y, z, jump, airborne, _, floor = N.humanoid_motion(id)
			if key == "Jump" then return jump end
			if key == "MoveDirection" then return v3(x, y, z) end
			return Enum.Material[if airborne then "Air" elseif floor and floor ~= "" then floor else "Plastic"]
		end
	end,
	set = function(id, key, v)
		local e = player_entry(id)
		if not e or e.humanoid ~= id then
			-- anyone else's (an NPC's): Health is kept as a property, between 0 and MaxHealth
			if key == "Health" and type(v) == "number" then
				local h = wrap(id)
				local before = h.Health
				local after = math.clamp(v, 0, h.MaxHealth or 100)
				set_prop(id, "Health", after)
				health_changed(id, before, after)
				if after <= 0 and before > 0 then HOOKS.npc_died(id) end
				return true
			end
			return HOOKS.npc_set(id, key, v)
		end
		if key == "Health" or key == "MaxHealth" or key == "WalkSpeed" or key == "JumpPower" then
			local before = N.humanoid_get(id, "Health")
			N.humanoid_set(id, key, v)
			health_changed(id, before, N.humanoid_get(id, "Health"))
			return true
		end
		if key == "JumpHeight" then
			N.humanoid_set(id, "JumpPower", math.sqrt(2 * workspace.Gravity * math.max(v, 0)))
			return true
		end
		if key == "Jump" then N.humanoid_jump(id, v) end
		if (key == "Jump" and v) or (key == "Sit" and not v) then
			local seat = N.seat_of(id)
			if seat then N.sit(seat, nil) end
			return true
		end
		return key == "Sit" or key == "Jump"
	end,
	-- tells scripts how this machine's character moves now, when that changed
	step = function(id)
		local was, state = props.__state, humanoid_state(id)
		props.__state = state
		if was == state then return end
		fire(id, "StateChanged", was or Enum.HumanoidStateType.None, state)
		fire(id, "Changed:FloorMaterial")
		local running = state == Enum.HumanoidStateType.Running
		fire(id, "Climbing", if state == Enum.HumanoidStateType.Climbing then 10 else 0)
		fire(id, "Swimming", if state == Enum.HumanoidStateType.Swimming then 16 else 0)
		fire(id, "PlatformStanding", state == Enum.HumanoidStateType.Physics)
		fire(id, "FreeFalling", state == Enum.HumanoidStateType.Freefall)
		fire(id, "Jumping", state == Enum.HumanoidStateType.Jumping)
		fire(id, "Running", if running then methods.GetMoveVelocity(wrap(id)).Magnitude else 0)
	end,
}
-- parts' motion (as physics last saw it; still parts don't move) and setting it
special.BasePart = {
	get = function(id, key)
		if key == "AssemblyLinearVelocity" or key == "Velocity" or key == "AssemblyAngularVelocity" or key == "RotVelocity" then
			local x, y, z = N.velocity(id, key == "AssemblyAngularVelocity" or key == "RotVelocity")
			return x and v3(x, y, z) or Vector3.zero
		end
		if key == "AssemblyMass" then return methods.GetMass(wrap(id)) end
	end,
	set = function(id, key, v)
		if (key == "AssemblyLinearVelocity" or key == "Velocity") and typeof(v) == "Vector3" then
			N.push(id, "Velocity", v.X, v.Y, v.Z) return true
		end
		if (key == "AssemblyAngularVelocity" or key == "RotVelocity") and typeof(v) == "Vector3" then
			N.push(id, "Spin", v.X, v.Y, v.Z) return true
		end
		return false
	end,
}
-- what a constraint measures now (from where its attachments are)
do
	local measured = { get = function(id, key)
		if key == "CurrentLength" or key == "CurrentDistance" or key == "CurrentPosition" or key == "CurrentAngle" then
			return N.measure(id, key) or 0
		end
	end, set = function() return false end }
	for _, c in ipairs({ "SpringConstraint", "RopeConstraint", "RodConstraint", "PrismaticConstraint", "CylindricalConstraint", "HingeConstraint", "SlidingBallConstraint" }) do
		special[c] = measured
	end
end
-- teams and tools (filled in below, once what they need is defined)
local TEAMS = {}
function HOOKS.run(list, ...) for _, f in ipairs(list) do f(...) end end
-- `name`, with what's after it, to the other side: to the server, or to a player (nil: everyone)
function HOOKS.send(name, about, player, ...)
	N.net_send(about, if current_side == "server" then "client" else "server", player, "+" .. name, 0, HOOKS.net_encode(...))
end
-- something's parent changed: what hears of it, up the tree. Where it was, where it is now.
-- AncestryChanged, for something and all that's in it: who hears of it now, told when this is called
function HOOKS.uprooted(inst, parent)
	local told = {}
	if HOOKS.ancestries > 0 then
		for _, d in ipairs({ inst, table.unpack(methods.GetDescendants(inst)) }) do
			local list = signals[rawget(d, "__id")]
			if list and list.AncestryChanged then table.insert(told, list.AncestryChanged) end
		end
	end
	return function()
		for _, signal in ipairs(told) do signal:Fire(inst, parent) end
	end
end
function HOOKS.moved(inst, before, after, also)
	local everything
	local function up(from, event)
		while from do
			local list = signals[from]
			if list and list[event] and list[event]:has_listeners() then
				everything = everything or { inst, table.unpack(methods.GetDescendants(inst)) }
				for _, d in ipairs(everything) do fire(from, event, d) end
			end
			from = N.parent(from)
		end
	end
	if before then
		fire(before, "ChildRemoved", inst)
		if HOOKS.descendants > 0 then up(before, "DescendantRemoving") end
	end
	if after then
		fire(after, "ChildAdded", inst)
		if HOOKS.descendants > 0 then up(after, "DescendantAdded") end
	end
	if HOOKS.tagged then HOOKS.tagged(inst, after) end
	if also then
		HOOKS.uprooted(inst, wrap(after))()
		local f = HOOKS.parented[class_of(rawget(inst, "__id"))]
		if f and after then f(inst, rawget(inst, "__id")) end
	end
end
special.Player = {
	get = function(id, key)
		if key == "Team" or key == "TeamColor" or key == "Neutral" then return TEAMS.get(id, key) end
		if key == "Character" then know_players() return character(roster[id]) end
		if key == "Name" then return N.name(id) end
		if key == "UserId" then know_players() local e = roster[id] return e and e.user end
		if key == "DisplayName" then return (props[id] and props[id].DisplayName) or N.name(id) end
	end,
	set = function(id, key, v)
		if key == "RespawnLocation" then
			lua_props(id).RespawnLocation = v
			if v then N.set_spawn(id, check(v)) end
			return true
		end
		if key == "Character" then return true end
		if key == "Team" or key == "TeamColor" or key == "Neutral" then return TEAMS.set(id, key, v) end
		return false
	end,
}
special.Team = {
	get = function(id, key)
		if key == "TeamColor" then
			local c = TEAMS.own_color(id)
			if c ~= nil then return c end
			return BrickColor.new("White")
		end
	end,
	set = function() return false end,
}
special.Players = {
	get = function(id, key)
		-- only a client has a LocalPlayer, as on Roblox (the server is every player's)
		if key == "LocalPlayer" then return current_side == "client" and wrap(know_player()) or nil end
		if key == "RespawnTime" then return N.humanoid_get(nil, "RespawnTime") end
		if key == "CharacterAutoLoads" then return true end
	end,
	set = function(id, key, v)
		if key == "RespawnTime" then N.humanoid_set(nil, "RespawnTime", v) return true end
		return false
	end,
}
special.Lighting = {
	get = function(id, key)
		if key == "ClockTime" then return N.lighting_get(key) end
		if key == "TimeOfDay" then
			local t = N.lighting_get("ClockTime")
			local h = math.floor(t)
			local m = math.floor((t - h) * 60)
			local s = math.floor(((t - h) * 60 - m) * 60)
			return string.format("%02d:%02d:%02d", h, m, s)
		end
		if key == "FogEnd" or key == "FogStart" or key == "GeographicLatitude" or key == "GlobalShadows" or key == "ExposureCompensation" then return N.lighting_get(key) end
		if key == "FogColor" or key == "Ambient" or key == "OutdoorAmbient" then local r, g, b = N.lighting_get(key) return c3(r, g, b) end
		if key == "Brightness" then return 2 end
	end,
	set = function(id, key, v)
		if key == "ClockTime" or key == "FogEnd" or key == "FogStart" or key == "GeographicLatitude" or key == "ExposureCompensation" then N.lighting_set(key, v) return true end
		if key == "GlobalShadows" then N.lighting_set(key, v and 1 or 0) return true end
		if key == "TimeOfDay" then
			local h, m, s = tostring(v):match("(%d+):?(%d*):?(%d*)")
			N.lighting_set("ClockTime", (tonumber(h) or 0) + (tonumber(m) or 0) / 60 + (tonumber(s) or 0) / 3600)
			return true
		end
		if key == "FogColor" or key == "Ambient" or key == "OutdoorAmbient" then N.lighting_set(key, v.R, v.G, v.B) return true end
		return false
	end,
}
special.Camera = {
	get = function(id, key)
		if key == "ViewportSize" then return v2(N.viewport()) end
		local own = props[id]
		if key == "FieldOfView" then return own and own.FieldOfView or 70 end
		if key == "CameraType" then return own and own.CameraType or Enum.CameraType.Custom end
		if key == "CameraSubject" then
			if own and own.CameraSubject ~= nil then return own.CameraSubject end
			know_players() return me and wrap(me.humanoid)
		end
		if key == "Focus" then return get_native(id, "CFrame") end
	end,
	-- Scriptable: scripts place the camera (the character's camera stays out of it)
	set = function(id, key, v)
		if key == "CameraType" or key == "FieldOfView" then
			local own = lua_props(id)
			own[key] = v
			N.camera_set(id, enum_name(own.CameraType or Enum.CameraType.Custom) == "Scriptable", own.FieldOfView or 70)
			return true
		end
		if key == "CameraSubject" then
			lua_props(id).CameraSubject = v
			-- (someone's Humanoid or a part that isn't this machine's character's)
			local at, entry = v and id_of(v), v and player_entry(id_of(v))
			if at and class_of(at) == "Humanoid" then at = entry and entry.root or N.root_part(N.parent(at)) end
			N.camera_subject(if entry and entry.mine then nil else at)
			return true
		end
		return false
	end,
}
-- Attachments (and Bones): CFrame, Position, Axis... are their parent's; World* the world's
do
	local function parent_cf(id)
		local p = N.parent(id)
		return p and get_native(p, "CFrame") or CFrame.identity
	end
	special.Attachment = {
		get = function(id, key)
			if key == "WorldCFrame" then return get_native(id, "CFrame") end
			if key == "WorldPosition" then return get_native(id, "Position") end
			local world = get_native(id, "CFrame")
			if not world then return nil end
			if key == "WorldAxis" then return world.RightVector end
			if key == "WorldSecondaryAxis" then return world.UpVector end
			if key == "WorldOrientation" then return in_degrees(world) end
			local own = parent_cf(id):ToObjectSpace(world)
			if key == "CFrame" then return own end
			if key == "Position" then return own.Position end
			if key == "Axis" then return own.RightVector end
			if key == "SecondaryAxis" then return own.UpVector end
			if key == "Orientation" or key == "Rotation" then return in_degrees(own) end
		end,
		set = function(id, key, v)
			local pcf = parent_cf(id)
			local world = get_native(id, "CFrame") or CFrame.identity
			local own = pcf:ToObjectSpace(world)
			local to
			if key == "WorldCFrame" and typeof(v) == "CFrame" then to = v
			elseif key == "WorldPosition" and typeof(v) == "Vector3" then to = world.Rotation + v
			elseif key == "CFrame" and typeof(v) == "CFrame" then to = pcf * v
			elseif key == "Position" and typeof(v) == "Vector3" then to = pcf * (own.Rotation + v)
			elseif (key == "Orientation" or key == "Rotation") and typeof(v) == "Vector3" then
				to = pcf * (from_degrees(v) + own.Position)
			elseif key == "WorldOrientation" and typeof(v) == "Vector3" then
				to = from_degrees(v) + world.Position
			elseif (key == "Axis" or key == "SecondaryAxis") and typeof(v) == "Vector3" then
				local x = key == "Axis" and v.Unit or own.RightVector
				local y = key == "SecondaryAxis" and v.Unit or own.UpVector
				local z = x:Cross(y)
				if z.Magnitude < 1e-6 then return true end
				z = z.Unit
				to = pcf * CFrame.fromMatrix(own.Position, x, z:Cross(x))
			else
				return false
			end
			N.set(id, "CFrame", to:GetComponents())
			return true
		end,
	}
	class_parents.Bone = class_parents.Bone or "Attachment"
end
-- where a point shows on screen: (pixels x, y, depth), whether it's in view
function methods:WorldToViewportPoint(p)
	local l = self.CFrame:PointToObjectSpace(p)
	local size = self.ViewportSize
	local t = math.tan(math.rad(self.FieldOfView) / 2)
	local depth = -l.Z
	local d = math.abs(depth) > 1e-6 and depth or 1e-6
	local nx, ny = l.X / (d * t * size.X / math.max(size.Y, 1)), l.Y / (d * t)
	local x, y = (nx + 1) / 2 * size.X, (1 - ny) / 2 * size.Y
	return Vector3.new(x, y, depth), depth > 0 and x >= 0 and y >= 0 and x <= size.X and y <= size.Y
end
function methods:WorldToScreenPoint(p)
	local at, seen = self:WorldToViewportPoint(p)
	return at - Vector3.new(0, GUI.TOP, 0), seen
end
-- the ray from the camera through a point on screen
function methods:ViewportPointToRay(x, y, depth)
	local size = self.ViewportSize
	local t = math.tan(math.rad(self.FieldOfView) / 2)
	local nx, ny = x / math.max(size.X, 1) * 2 - 1, 1 - y / math.max(size.Y, 1) * 2
	local cf = self.CFrame
	local dir = cf:VectorToWorldSpace(Vector3.new(nx * t * size.X / math.max(size.Y, 1), ny * t, -1)).Unit
	return Ray.new(cf.Position + dir * (depth or 0), dir)
end
function methods:ScreenPointToRay(x, y, depth) return self:ViewportPointToRay(x, y + GUI.TOP, depth) end
-- the DataModel (game): this place, running on this computer
special.DataModel = {
	get = function(id, key)
		if key == "GameId" or key == "CreatorId" or key == "PlaceVersion" then return 0 end
		if key == "CreatorType" then return Enum.CreatorType.User end
		if key == "Name" then return "Game" end
	end,
	set = function() return false end,
}
do
	local closing = {}
	function methods:BindToClose(fn) table.insert(closing, fn) end
	function __close()
		for _, fn in ipairs(closing) do task.spawn(fn) end
	end
end
methods.IsLoaded = function() return true end

local function special_for(class)
	while class do
		if special[class] then return special[class] end
		class = class_parents[class]
	end
end

local SERVICE_NAMES = {
	Workspace = true, Players = true, Lighting = true, ReplicatedStorage = true, ReplicatedFirst = true, ServerStorage = true,
	ServerScriptService = true, StarterGui = true, StarterPack = true, StarterPlayer = true, Teams = true, SoundService = true,
	Chat = true, TextChatService = true, RunService = true, TweenService = true, UserInputService = true, Debris = true,
	CollectionService = true, HttpService = true, MarketplaceService = true,
}
Inst.__index = function(self, key)
	local id = rawget(self, "__id")
	local m = methods[key]
	-- (Fire and Invoke are only bindables' own: on anything else, a child of that name, like a
	-- gun's "Fire" sound, is what's meant)
	if m and (key == "Fire" or key == "Invoke") then
		local c = class_of(id)
		if c ~= "BindableEvent" and c ~= "BindableFunction" then
			local child = child_named(id, key)
			if child then return child end
		end
	end
	-- (a seat's Sit is a method; a Humanoid's is a property)
	if m and key == "Sit" then
		local c = class_of(id)
		if c ~= "Seat" and c ~= "VehicleSeat" then m = nil end
	end
	if m then return m end
	-- old scripts' lowercase names: :clone(), :findFirstChild(), :remove()...
	if type(key) == "string" then
		local b = string.byte(key)
		if b and b >= 97 and b <= 122 then
			m = methods[string.upper(string.sub(key, 1, 1)) .. string.sub(key, 2)]
			if m then
				-- (a child of exactly that name is what's meant: a module "getStringForKeyCode")
				return child_named(id, key) or m
			end
		end
	end
	local event = EVENTS[key]
	if event then
		if event ~= "all" and (key ~= "Event" or class_of(id) ~= "BindableEvent") then
			local child = child_named(id, key)
			if child then return child end
		end
		return get_signal(id, key)
	end
	if key == "Name" then return N.name(id) end
	if key == "ClassName" then return class_of(id) end
	if key == "Parent" then return wrap(N.parent(id)) end
	if key == "Archivable" then return true end
	local class = class_of(id)
	local sp = special_for(class)
	if sp then
		local v = sp.get(id, key)
		if v ~= nil then return v end
	end
	local own = props[id]
	if own and own[key] ~= nil then return own[key] end
	local known = seen[id]
	if known and known[key] ~= nil then return known[key] end
	local saved = decode(N.prop(id, key, false))
	if saved ~= nil then
		if not known then known = {} seen[id] = known end
		known[key] = saved
		return saved
	end
	if NATIVE[key] and not NATIVE.skip(class, key) then
		local v = get_native(id, key)
		if v ~= nil then return v end
	end
	-- game.Lighting, game.Players...: services by name
	if id == GAME and type(key) == "string" and SERVICE_NAMES[key] then return game_service(key) end
	-- children by name, after properties (like Roblox)
	local child = child_named(id, key)
	if child then return child end
	local d = default_of(class, key)
	if d ~= nil then return d end
	if class == "Workspace" and key == "CurrentCamera" then
		return wrap(child_of_class(GAME, "Camera"))
	end
	return nil
end

Inst.__newindex = function(self, key, value)
	local id = rawget(self, "__id")
	GUI.touched[id] = true
	if key == "Parent" then
		local before = N.parent(id)
		if before then GUI.moved[before] = true end
		GUI.moved[id] = true
		local parent = value and check(value, "Parent must be an Instance or nil") or nil
		if parent == id then error("Attempt to set " .. N.name(id) .. " as its own parent", 2) end
		N.set_parent(id, parent)
		sound_moved(id)
		HOOKS.moved(self, before, parent, true)
		return
	end
	if key == "Name" then
		N.set_name(id, tostring(value))
	else
		local class = class_of(id)
		local sp = special_for(class)
		if not (sp and sp.set(id, key, value)) then
			local kind = NATIVE[key]
			if kind and NATIVE.skip(class, key) then kind = nil end
			local fits = kind and (typeof(value) == kind or (kind == "EnumItem" and type(value) == "string"))
			if fits and N.get(id, key == "BrickColor" and "Color" or (key == "Orientation" or key == "Rotation") and "CFrame" or key) ~= nil then
				-- (the place's own value of it, kept as a property, is out of date now: a prompt's
				-- Enabled read the imported true after scripts set it false)
				local known, own = seen[id], props[id]
				if (known and known[key] ~= nil) or N.prop(id, key, false) ~= nil then N.set_prop(id, key, false) end
				if known then known[key] = nil end
				if own then own[key] = nil end
				set_native(id, key, value)
			else
				set_prop(id, key, value)
			end
		end
		if is_a(class, "ValueBase") and key == "Value" then
			if class == "NumberValue" then HOOKS.sized(self) end
			fire(id, "Changed", value)
			fire(id, "Changed:Value", value)
			return
		end
	end
	changed(id, key)
end
Inst.__eq = function(a, b) return rawget(a, "__id") == rawget(b, "__id") end
Inst.__tostring = function(self) return N.name(rawget(self, "__id")) end

-- ---- Instance methods ----
function methods:FindFirstChild(name, recursive)
	local id = check(self)
	local child = child_named(id, name)
	if child then return child end
	if recursive then
		for _, child in ipairs(children_ids(id)) do
			local found = methods.FindFirstChild(wrap(child), name, true)
			if found then return found end
		end
	end
	return nil
end
function methods:FindFirstChildOfClass(class)
	return wrap(child_of_class(check(self), class))
end
function methods:FindFirstChildWhichIsA(class, recursive)
	local id = check(self)
	for _, child in ipairs(children_ids(id)) do
		if is_a(class_of(child), class) then return wrap(child) end
	end
	if recursive then
		for _, child in ipairs(children_ids(id)) do
			local found = methods.FindFirstChildWhichIsA(wrap(child), class, true)
			if found then return found end
		end
	end
end
function methods:FindFirstDescendant(name) return methods.FindFirstChild(self, name, true) end
local function ancestor(self, fits)
	local p = N.parent(check(self))
	while p and not fits(p) do p = N.parent(p) end
	return wrap(p)
end
function methods:FindFirstAncestor(name) return ancestor(self, function(p) return N.name(p) == tostring(name) end) end
function methods:FindFirstAncestorOfClass(class) return ancestor(self, function(p) return class_of(p) == class end) end
function methods:FindFirstAncestorWhichIsA(class) return ancestor(self, function(p) return is_a(class_of(p), class) end) end
function methods:WaitForChild(name, timeout)
	local id = check(self)
	local start = now
	local warned = false
	while true do
		local found = methods.FindFirstChild(self, name)
		if found then return found end
		if timeout and now - start >= timeout then return nil end
		if not warned and not timeout and now - start > 5 then
			warned = true
			warn("Infinite yield possible on '" .. methods.GetFullName(self) .. ":WaitForChild(\"" .. tostring(name) .. "\")'")
		end
		if not N.exists(id) then return nil end
		wait_seconds(0)
	end
end
function methods:GetChildren()
	local list = {}
	for i, child in ipairs(children_ids(check(self))) do list[i] = wrap(child) end
	return list
end
function methods:GetDescendants()
	local list = {}
	local function walk(id)
		for _, child in ipairs(children_ids(id)) do
			table.insert(list, wrap(child))
			walk(child)
		end
	end
	walk(check(self))
	return list
end
function methods:IsA(class) return is_a(class_of(check(self)), class) end
function methods:IsDescendantOf(other)
	local target = check(other)
	return ancestor(self, function(p) return p == target end) ~= nil
end
function methods:IsAncestorOf(other) return methods.IsDescendantOf(other, self) end
function methods:Destroy()
	local id = check(self)
	if id == GAME then return end
	local parent = N.parent(id)
	if parent then GUI.moved[parent] = true end
	if props[id] and props[id].IsPlaying then N.sound_stop(id) end
	fire(id, "Destroying")
	local tell = HOOKS.uprooted(self, nil)
	for _, d in ipairs(methods.GetDescendants(self)) do
		local did = rawget(d, "__id")
		if props[did] and props[did].IsPlaying then N.sound_stop(did) end
		signals[did] = nil
		props[did], seen[did], attributes[did] = nil, nil, nil
	end
	if HOOKS.tagged then HOOKS.tagged(self, nil) end
	if parent and HOOKS.descendants > 0 then HOOKS.moved(self, parent, nil) end
	N.destroy(id)
	if parent and HOOKS.descendants == 0 then fire(parent, "ChildRemoved", self) end
	signals[id] = nil
	props[id], seen[id], attributes[id] = nil, nil, nil
	tell()
end
methods.Remove = methods.Destroy
function methods:ClearAllChildren()
	for _, child in ipairs(methods.GetChildren(self)) do methods.Destroy(child) end
end
function methods:Clone()
	local id = check(self)
	local copy = N.clone(id)
	if not copy then return nil end
	-- copy what only scripts know about, child by child
	local function copy_props(from, to)
		if props[from] then props[to] = table.clone(props[from]) end
		if attributes[from] then attributes[to] = table.clone(attributes[from]) end
		local a, b = children_ids(from), children_ids(to)
		for i = 1, math.min(#a, #b) do copy_props(a[i], b[i]) end
	end
	copy_props(id, copy)
	return wrap(copy)
end
function methods:GetFullName()
	local parts = {}
	local id = check(self)
	while id and id ~= GAME do
		table.insert(parts, 1, N.name(id))
		id = N.parent(id)
	end
	return table.concat(parts, ".")
end
function methods:GetAttribute(name) return saved_attributes(check(self))[name] end
function methods:SetAttribute(name, value)
	local id = check(self)
	store(id, name, value, true)
	saved_attributes(id)[name] = value
	fire(id, "AttributeChanged", name)
	fire(id, "Attribute:" .. name)
end
function methods:GetAttributes() return table.clone(saved_attributes(check(self))) end
function methods:GetAttributeChangedSignal(name) return get_signal(check(self), "Attribute:" .. name) end
function methods:GetPropertyChangedSignal(prop) return get_signal(check(self), "Changed:" .. prop) end
function methods:GetDebugId() return tostring(check(self)) end
function methods:IsPropertyModified() return false end

-- models and parts
local function model_parts(self)
	local list = {}
	for _, d in ipairs(methods.GetDescendants(self)) do
		if methods.IsA(d, "BasePart") then table.insert(list, d) end
	end
	return list
end
function methods:GetPivot()
	local id = check(self)
	if is_a(class_of(id), "BasePart") then return get_native(id, "CFrame") end
	local who = player_entry(id)
	if who and who.character == id then return get_native(who.root, "CFrame") end
	local primary = self.PrimaryPart
	if primary then return primary.CFrame end
	-- a model's pivot, once known, is kept (as Roblox keeps WorldPivot) and moves with PivotTo
	local kept = props[id] and props[id].__pivot
	if kept then return kept end
	local x, y, z = N.parts_middle(id)
	local pivot = x and CFrame.new(x, y, z) or CFrame.identity
	lua_props(id).__pivot = pivot
	return pivot
end
function methods:PivotTo(target)
	local id = check(self)
	if is_a(class_of(id), "BasePart") then
		set_native(id, "CFrame", target)
		return
	end
	local pivot = methods.GetPivot(self)
	local delta = target * pivot:Inverse()
	local who = player_entry(id)
	if who and who.character == id then
		-- the character is one body: moving its root part teleports it (the limbs follow)
		set_native(who.root, "CFrame", delta * get_native(who.root, "CFrame"))
		return
	end
	N.move_parts(id, delta:GetComponents())
	if not self.PrimaryPart then
		lua_props(id).__pivot = target
	end
end
methods.SetPrimaryPartCFrame = methods.PivotTo
function methods:GetPrimaryPartCFrame() return methods.GetPivot(self) end
function methods:MoveTo(position, part)
	local id = check(self)
	if class_of(id) == "Humanoid" then return HOOKS.walk_to(id, position, part) end
	local pivot = methods.GetPivot(self)
	methods.PivotTo(self, pivot - pivot.Position + position)
end
function methods:TranslateBy(offset) methods.PivotTo(self, methods.GetPivot(self) + offset) end
function methods:GetBoundingBox()
	local parts = model_parts(self)
	if #parts == 0 then return CFrame.identity, Vector3.zero end
	local lo, hi = Vector3.new(math.huge, math.huge, math.huge), Vector3.new(-math.huge, -math.huge, -math.huge)
	for _, p in ipairs(parts) do
		local half = p.Size / 2
		lo = lo:Min(p.Position - half)
		hi = hi:Max(p.Position + half)
	end
	return CFrame.new((lo + hi) / 2), hi - lo
end
function methods:GetExtentsSize() local _, size = methods.GetBoundingBox(self) return size end
function methods:MakeJoints() end
function methods:GetMass()
	if player_entry(check(self)) then return N.character_mass end
	local s = self.Size return s.X * s.Y * s.Z * 0.7
end
function methods:SetWaveformKeys() end
function methods:ApplyImpulse(v) N.push(rawget(self, "__id"), "Impulse", v.X, v.Y, v.Z) end
function methods:ApplyAngularImpulse(v) N.push(rawget(self, "__id"), "AngularImpulse", v.X, v.Y, v.Z) end

-- humanoids
function methods:TakeDamage(amount)
	local id = check(self)
	local e = player_entry(id)
	if e and e.humanoid == id then
		self.Health = math.max(N.humanoid_get(id, "Health") - amount, 0)
	else
		self.Health = math.max((self.Health or 100) - amount, 0)
	end
end
function methods:Move(direction, from_camera)
	if from_camera then
		local _, yaw = workspace.CurrentCamera.CFrame:ToOrientation()
		direction = CFrame.Angles(0, yaw, 0):VectorToWorldSpace(direction)
	end
	HOOKS.walking[check(self)] = nil
	N.humanoid_walk(check(self), direction.X, direction.Y, direction.Z)
end
function methods:GetMoveVelocity()
	local direction = self.MoveDirection
	return if direction.Magnitude > 1 then direction.Unit * self.WalkSpeed else direction * self.WalkSpeed
end
-- players
local announced = {} -- players PlayerAdded was fired for
function methods:GetPlayerFromCharacter(model)
	local id = model and id_of(model)
	local e = id and player_entry(id)
	if e and e.character == id then return wrap(e.player) end
	return nil
end
methods.playerFromCharacter = methods.GetPlayerFromCharacter
do
	local function who(key, value)
		know_players()
		for _, id in ipairs(roster_order) do
			if roster[id][key] == value then return roster[id] end
		end
	end
	function methods:GetPlayerByUserId(user)
		local e = who("user", user)
		return e and wrap(e.player)
	end
	function methods:GetUserIdFromNameAsync(name)
		local e = who("name", name)
		return e and e.user or 1
	end
	function methods:GetNameFromUserIdAsync(user)
		local e = who("user", user)
		return e and e.name or "Player" .. tostring(user)
	end
end
function methods:GetUserThumbnailAsync(user, kind)
	return `rbxthumb://type={if kind == Enum.ThumbnailType.AvatarThumbnail then "Avatar" else "AvatarHeadShot"}&id={user}&w=180&h=180`, true
end
function methods:LoadCharacter() N.respawn(check(self)) end
-- the camera: where it is, ahead, right and up of it, the tangent of half its view, the view's size
local function camera_view()
	local px, py, pz, fx, fy, fz, ux, uy, uz, fov, vh = N.camera()
	local ahead = v3(fx, fy, fz)
	local right = ahead:Cross(v3(ux, uy, uz)).Unit
	return v3(px, py, pz), ahead, right, right:Cross(ahead).Unit, math.tan(math.rad(fov or 70) / 2), N.viewport(), math.max(vh or 1, 1)
end
-- the way from the camera through a point on the screen
local function screen_ray(x, y)
	local cam, ahead, right, up, t, vw, vh = camera_view()
	return cam, ahead + right * ((x - vw / 2) * 2 * t / vh) - up * ((y - vh / 2) * 2 * t / vh)
end
-- this machine's Mouse (one per machine, as on Roblox): where it points is worked out when asked
function methods:GetMouse()
	if TEAMS.mouse then return TEAMS.mouse end
	local mouse = { TargetFilter = nil, Icon = "" }
	mouse.Button1Down, mouse.Button1Up, mouse.Button2Down, mouse.Button2Up, mouse.Move, mouse.Idle, mouse.KeyDown, mouse.KeyUp, mouse.WheelForward, mouse.WheelBackward =
		new_signal(), new_signal(), new_signal(), new_signal(), new_signal(), new_signal(), new_signal(), new_signal(), new_signal(), new_signal()
	local function ray()
		local from, way = screen_ray(N.mouse())
		return from, way.Unit
	end
	local function hit()
		local origin, dir = ray()
		local filter = rawget(mouse, "TargetFilter")
		local list = filter and { rawget(filter, "__id") } or nil
		local id, x, y, z, nx, ny, nz = N.cast("ray", CFrame.new(origin), nil, dir * 5000, { list = list, own = me and me.character })
		if id then return Vector3.new(x, y, z), wrap(id), dir, v3(nx, ny, nz) end
		return origin + dir * 5000, nil, dir
	end
	TEAMS.mouse = setmetatable(mouse, { __type = "Instance", __index = function(_, k)
		local x, y = N.mouse()
		if k == "X" then return x elseif k == "Y" then return y - GUI.TOP end
		if k == "ViewSizeX" then return (N.viewport()) end
		if k == "ViewSizeY" then local _, h = N.viewport() return h - GUI.TOP end
		if k == "Hit" then
			local at, _, dir = hit()
			return CFrame.lookAt(at, at + dir)
		end
		if k == "Target" then local _, target = hit() return target end
		if k == "Origin" then local o, dir = ray() return CFrame.lookAt(o, o + dir) end
		if k == "UnitRay" then local o, dir = ray() return Ray.new(o, dir) end
		if k == "TargetSurface" then
			local _, target, _, normal = hit()
			return if target then HOOKS.side_of(target, normal) else Enum.NormalId.Right
		end
		if k == "hit" then return mouse.Hit end
		if k == "target" then return mouse.Target end
		if k == "keyDown" then return mouse.KeyDown end
		if k == "button1Down" then return mouse.Button1Down end
		if k == "button1Up" then return mouse.Button1Up end
		if k == "move" then return mouse.Move end
	end })
	return TEAMS.mouse
end
function methods:DistanceFromCharacter(point)
	know_players()
	local e = roster[check(self)]
	if not e or not e.character or not N.exists(e.character) then return 0 end
	local head = wrap(e.character):FindFirstChild("Head")
	local at = head and get_native(rawget(head, "__id"), "Position") or get_native(e.root, "Position")
	return at and (at - point).Magnitude or 0
end
function methods:HasAppearanceLoaded() return true end

-- scripts
function methods:GetService(name) return game_service(name) end
methods.service = methods.GetService
function methods:FindService(name) return game_service(name) end

-- events, functions, values
function methods:Fire(...) fire(check(self), "Event", ...) end
function methods:Invoke(...)
	local f = props[check(self)] and props[check(self)].OnInvoke
	if f then return f(...) end
end
-- ---- what crosses between the server and clients (see net.rs) ----
-- Arguments are copied into plain data, the way Roblox sends them over the network: numbers,
-- strings, booleans, Instances (by reference), the common data types, and tables (copied, without
-- metatables). Functions and coroutines can't be sent and arrive as nil.
local function net_value(v, seen)
	local kind = type(v)
	if v == nil then return { ["$"] = "nil" } end
	if kind == "boolean" or kind == "number" or kind == "string" and utf8.len(v) then return v end
	local packed = table.pack(encode(v))
	if packed[1] then return { ["$"] = packed[1], v = { table.unpack(packed, 2, packed.n) } } end
	if kind ~= "table" then return { ["$"] = "nil" } end
	if seen[v] then error("Can't send a table that contains itself", 4) end
	seen[v] = true
	local n, count = #v, 0
	for _ in pairs(v) do count += 1 end
	local out
	if n > 0 and n == count then
		out = { ["$"] = "A", v = {} }
		for i = 1, n do out.v[i] = net_value(v[i], seen) end
	else
		out = { ["$"] = "D", k = {}, v = {} }
		for k, value in pairs(v) do
			table.insert(out.k, net_value(k, seen))
			table.insert(out.v, net_value(value, seen))
		end
	end
	seen[v] = nil
	return out
end
local function net_unvalue(v)
	if type(v) ~= "table" then return v end
	local tag, x = v["$"], v.v
	if tag == "nil" then return nil end
	if tag == "Instance" and not N.exists(x[1]) then return nil end
	if tag ~= "A" and tag ~= "D" then return decode(tag, table.unpack(x)) end
	local out = {}
	if tag == "A" then
		for i, item in ipairs(x) do out[i] = net_unvalue(item) end
	elseif tag == "D" then
		for i, k in ipairs(v.k) do
			local key = net_unvalue(k)
			if key ~= nil then out[key] = net_unvalue(x[i]) end
		end
	end
	return out
end
local function net_encode(...)
	local args = table.pack(...)
	local out = { n = args.n, a = {} }
	for i = 1, args.n do out.a[i] = net_value(args[i], {}) end
	return out
end
HOOKS.net_encode = net_encode
local function net_decode(data)
	local out = { n = data.n or 0 }
	for i = 1, out.n do out[i] = net_unvalue(data.a and data.a[i]) end
	return out
end

-- RemoteFunction calls waiting for their answer: call number -> the waiting thread
local net_calls = {}
local net_next_call = 0
local function net_invoke(remote, to, player, ...)
	if not coroutine.isyieldable() then error("Can't wait for a RemoteFunction here", 3) end
	net_next_call += 1
	local call = net_next_call
	net_calls[call] = coroutine.running()
	N.net_send(remote, to, player, "invoke", call, net_encode(...))
	local reply = coroutine.yield(PARK)
	if not reply[1] then error(tostring(reply[2]), 3) end
	return table.unpack(reply, 2, reply.n)
end

-- RemoteEvents and RemoteFunctions: what's sent is copied as plain data (see net_encode) and
-- arrives the next frame, as over a network (see net.rs)
function methods:FireServer(...)
	if current_side ~= "client" then error("FireServer can only be called from the client", 2) end
	N.net_send(check(self), "server", know_player(), "event", 0, net_encode(...))
end
function methods:FireClient(player, ...)
	if current_side ~= "server" then error("FireClient can only be called from the server", 2) end
	N.net_send(check(self), "client", check(player, "FireClient needs a Player"), "event", 0, net_encode(...))
end
function methods:FireAllClients(...)
	if current_side ~= "server" then error("FireAllClients can only be called from the server", 2) end
	N.net_send(check(self), "client", nil, "event", 0, net_encode(...))
end
function methods:InvokeServer(...)
	if current_side ~= "client" then error("InvokeServer can only be called from the client", 2) end
	return net_invoke(check(self), "server", know_player(), ...)
end
function methods:InvokeClient(player, ...)
	if current_side ~= "server" then error("InvokeClient can only be called from the server", 2) end
	return net_invoke(check(self), "client", check(player, "InvokeClient needs a Player"), ...)
end

-- sounds: played by the editor from the project's copy of the file (imported into Roblox/Sounds)
-- (in a block of its own: one function can only have 200 locals, and this file is near that)
local play_sound, step_sounds, start_playing_sounds
do
local sound_started = {} -- sound id -> when it started, and from where, for TimePosition
local function sound_prop(id, key)
	return wrap(id)[key]
end
local audible -- below
-- (an AudioPlayer's own names for what a Sound has)
local function sound_file(id)
	if class_of(id) ~= "AudioPlayer" then return tostring(sound_prop(id, "SoundId") or "") end
	for _, key in ipairs({ "Asset", "AssetId", "SoundId" }) do
		local v = sound_prop(id, key)
		if type(v) == "table" then v = v.Uri end
		if v ~= nil and v ~= "" then return tostring(v) end
	end
	return ""
end
play_sound = function(id, from)
	lua_props(id).Playing, props[id].IsPlaying = true, true
	if class_of(id) == "AudioPlayer" then
		-- heard wherever its wires lead, if anywhere: `sounds.rs` follows them
		from = from or 0
		sound_started[id] = { now, from }
		N.sound_play(id, sound_file(id), tonumber(sound_prop(id, "Volume")) or 1, tonumber(sound_prop(id, "PlaybackSpeed")) or 1, sound_prop(id, "Looping") == true, from, 10, 10000)
		return
	end
	-- somewhere it can't be heard (a ViewportFrame's model, storage): it counts as playing, silently
	if not audible(id) then
		sound_started[id] = { now, from or 0 }
		return
	end
	from = from or 0
	sound_started[id] = { now, from }
	local volume = tonumber(sound_prop(id, "Volume")) or 0.5
	local speed = tonumber(sound_prop(id, "PlaybackSpeed")) or 1
	local near = tonumber(sound_prop(id, "RollOffMinDistance")) or 10
	local far = tonumber(sound_prop(id, "RollOffMaxDistance")) or 10000
	N.sound_play(id, tostring(sound_prop(id, "SoundId") or ""), volume, speed, sound_prop(id, "Looped") == true, from, near, far)
	fire(id, "Played", sound_prop(id, "SoundId"))
end
local function stop_sound(id, event)
	local was = lua_props(id).IsPlaying
	props[id].Playing, props[id].IsPlaying = false, false
	sound_started[id] = nil
	N.sound_stop(id)
	if was and event then fire(id, event, sound_prop(id, "SoundId")) end
end
local function sound_position(id)
	local started = sound_started[id]
	if not started then return (props[id] and props[id].TimePosition) or 0 end
	return started[2] + (now - started[1]) * (tonumber(sound_prop(id, "PlaybackSpeed")) or 1)
end
special.Sound = {
	get = function(id, key)
		if key == "TimeLength" then return N.sound_length(sound_file(id)) or 0 end
		if key == "TimePosition" then return sound_position(id) end
		if key == "IsPaused" then return not (props[id] and props[id].IsPlaying) end
	end,
	set = function(id, key, v)
		props[id] = props[id] or {}
		if key == "Playing" then
			if v and not props[id].IsPlaying then play_sound(id) elseif not v and props[id].IsPlaying then stop_sound(id, "Paused") end
			return true
		end
		-- (its group is looked up in the scene: see sounds.rs)
		if key == "SoundGroup" then set_prop(id, key, v) return true end
		props[id][key] = v
		if props[id].IsPlaying then
			if key == "Volume" or key == "PlaybackSpeed" then
				N.sound_set(id, tonumber(sound_prop(id, "Volume")) or 0.5, tonumber(sound_prop(id, "PlaybackSpeed")) or 1)
			elseif key == "SoundId" or key == "Looped" then
				play_sound(id, sound_position(id))
			elseif key == "TimePosition" then
				play_sound(id, tonumber(v) or 0)
			end
		end
		return true
	end,
}
-- the newer audio objects: an AudioPlayer plays through Wires to faders and emitters. Its Play
-- goes on from TimePosition, which Stop leaves where it was
special.AudioPlayer = {
	get = function(id, key)
		if key == "TimePosition" then return sound_position(id) end
		if key == "TimeLength" then return N.sound_length(sound_file(id)) or 0 end
	end,
	set = function(id, key, v)
		props[id] = props[id] or {}
		local at = sound_position(id)
		if key == "TimePosition" then
			at = tonumber(v) or 0
			props[id].TimePosition = at
		elseif key == "Asset" or key == "AssetId" or key == "AudioContent" then
			local file = type(v) == "table" and v.Uri or v
			for _, name in ipairs({ "Asset", "AssetId", "SoundId" }) do set_prop(id, name, file) end
			set_prop(id, "AudioContent", v)
		else
			set_prop(id, key, v)
		end
		if props[id].IsPlaying then
			if key == "Volume" or key == "PlaybackSpeed" then
				if key == "PlaybackSpeed" then sound_started[id] = { now, at } end
				N.sound_set(id, tonumber(sound_prop(id, "Volume")) or 1, tonumber(sound_prop(id, "PlaybackSpeed")) or 1)
			elseif key == "TimePosition" or key == "Looping" or key == "Asset" or key == "AssetId" or key == "AudioContent" then
				play_sound(id, at)
			end
		end
		return true
	end,
}
-- the editor says which sounds finished
step_sounds = function()
	for _, id in ipairs(N.sound_ended()) do
		if props[id] and props[id].IsPlaying then
			props[id].Playing, props[id].IsPlaying = false, false
			sound_started[id] = nil
			props[id].TimePosition = 0
			fire(id, "Ended", sound_prop(id, "SoundId"))
		end
	end
end
-- where sounds are heard: the world, SoundService, the player's GUI (not storage, and not the
-- models shown in a ViewportFrame, which aren't in the world: an index card's fire insect is silent)
audible = function(id)
	local p = N.parent(id)
	while p do
		local class = class_of(p)
		if class == "ViewportFrame" then return false end
		if class == "Workspace" or class == "SoundService" or class == "PlayerGui" then return true end
		if class == "DataModel" then return false end
		p = N.parent(p)
	end
	return false
end
sound_moved = function(id)
	local list = { wrap(id) }
	if #N.children(id) > 0 then for _, d in ipairs(methods.GetDescendants(wrap(id))) do table.insert(list, d) end end
	for _, d in ipairs(list) do
		local did = rawget(d, "__id")
		if class_of(did) == "Sound" then
			local here = audible(did)
			local playing = props[did] and props[did].IsPlaying
			if here and not playing and sound_prop(did, "Playing") == true then
				play_sound(did, 0)
			elseif not here and playing then
				N.sound_stop(did)
				props[did].IsPlaying = false
				sound_started[did] = nil
			end
		end
	end
end
-- sounds saved playing start when the game does, as in Roblox
start_playing_sounds = function()
	for _, root in ipairs({ workspace, game:GetService("SoundService") }) do
		for _, d in ipairs(root:GetDescendants()) do
			if d.ClassName == "Sound" and d.Playing == true or d.ClassName == "AudioPlayer" and d.AutoPlay == true then play_sound(check(d)) end
		end
	end
end

function methods:Play()
	local id = check(self)
	if class_of(id) == "AudioPlayer" then
		if not (props[id] and props[id].IsPlaying) then play_sound(id, tonumber(sound_position(id)) or 0) end
		return
	end
	play_sound(id, 0)
end
function methods:Stop()
	local id = check(self)
	if class_of(id) == "AudioPlayer" then
		local at = sound_position(id)
		stop_sound(id)
		props[id].TimePosition = at
		return
	end
	stop_sound(id, "Stopped")
	props[id].TimePosition = 0
end
-- { [distance] = volume }: kept as the scene has it, in order of distance
function methods:SetDistanceAttenuation(curve)
	local distances, flat = {}, {}
	for d in pairs(curve or {}) do table.insert(distances, d) end
	table.sort(distances)
	for _, d in ipairs(distances) do table.insert(flat, d) table.insert(flat, curve[d]) end
	N.set_prop(check(self), "DistanceAttenuation", false, "Curve", table.unpack(flat))
end
function methods:GetDistanceAttenuation()
	local v, curve = table.pack(N.prop(check(self), "DistanceAttenuation", false)), {}
	if v[1] == "Curve" then for i = 2, v.n - 1, 2 do curve[v[i]] = v[i + 1] end end
	return curve
end
function methods:Pause()
	local id = check(self)
	local at = sound_position(id)
	stop_sound(id, "Paused")
	props[id].TimePosition = at
end
function methods:Resume()
	local id = check(self)
	play_sound(id, (props[id] and props[id].TimePosition) or 0)
	fire(id, "Resumed")
end
end
function methods:Emit(count)
	N.particle_emit(check(self), math.max(0, math.floor(tonumber(count) or 16)))
end
function methods:Clear() N.particle_clear(check(self)) end
do
	-- effects are drawn from their properties in the scene; this says when to read them again
	local effect = {
		get = function() return nil end,
		set = function(id) N.particle_set(id) return false end,
	}
	for class in NATIVE.effects do special[class] = effect end
	local times = 0
	function methods:SetTextureOffset(offset)
		local id = check(self)
		times += 1
		N.set_prop(id, "SetTextureOffset", false, "Vector2", tonumber(offset) or 0, times)
		N.particle_set(id)
	end
	local num, rgb, range = NumberSequence.new, ColorSequence.new, NumberRange.new
	local white = rgb(Color3.new(1, 1, 1))
	for class, defaults in {
		ParticleEmitter = {
			Enabled = true, Rate = 20, Lifetime = range(5, 10), Speed = range(5), SpreadAngle = Vector2.zero, Acceleration = Vector3.zero,
			Drag = 0, VelocityInheritance = 0, WindAffectsDrag = false, LockedToPart = false, TimeScale = 1, Size = num(1), Squash = num(0),
			Transparency = num(0), Color = white, Rotation = range(0), RotSpeed = range(0), Brightness = 1, LightEmission = 0,
			LightInfluence = 0, ZOffset = 0, LocalTransparencyModifier = 0, Texture = "rbxasset://textures/particles/sparkles_main.dds",
			EmissionDirection = Enum.NormalId.Top, Orientation = Enum.ParticleOrientation.FacingCamera,
			Shape = Enum.ParticleEmitterShape.Box, ShapeStyle = Enum.ParticleEmitterShapeStyle.Volume,
			ShapeInOut = Enum.ParticleEmitterShapeInOut.Outward, ShapePartial = 1,
			FlipbookLayout = Enum.ParticleFlipbookLayout.None, FlipbookMode = Enum.ParticleFlipbookMode.Loop,
			FlipbookFramerate = range(1), FlipbookStartRandom = false, FlipbookBlendFrames = true, FlipbookSizeX = 1, FlipbookSizeY = 1,
		},
		Beam = {
			Enabled = true, Width0 = 1, Width1 = 1, CurveSize0 = 0, CurveSize1 = 0, Segments = 10, FaceCamera = false, ZOffset = 0,
			Color = white, Transparency = num(0.5), Brightness = 1, LightEmission = 0, LightInfluence = 0, LocalTransparencyModifier = 0,
			Texture = "", TextureLength = 1, TextureSpeed = 1, TextureMode = Enum.TextureMode.Stretch,
		},
		Trail = {
			Enabled = true, Lifetime = 2, MinLength = 0.1, MaxLength = 0, WidthScale = num(1), FaceCamera = false,
			Color = white, Transparency = num(0.5), Brightness = 1, LightEmission = 0, LightInfluence = 0, LocalTransparencyModifier = 0,
			Texture = "", TextureLength = 1, TextureMode = Enum.TextureMode.Stretch,
		},
		Fire = { Enabled = true, Size = 5, Heat = 9, TimeScale = 1, LocalTransparencyModifier = 0,
			Color = Color3.fromRGB(236, 139, 70), SecondaryColor = Color3.fromRGB(139, 80, 55) },
		Smoke = { Enabled = true, Size = 1, Opacity = 0.5, RiseVelocity = 1, TimeScale = 1, LocalTransparencyModifier = 0, Color = Color3.new(1, 1, 1) },
		Sparkles = { Enabled = true, TimeScale = 1, LocalTransparencyModifier = 0, SparkleColor = Color3.fromRGB(144, 25, 255), Color = Color3.fromRGB(144, 25, 255) },
	} do PROP_DEFAULTS[class] = defaults end
end

-- ============================================================================================
-- Instance.new, game, workspace, services
-- ============================================================================================

Instance = {}
function Instance.new(class, parent)
	if type(class) ~= "string" then error("Instance.new needs a class name", 2) end
	if HOOKS.made[class] then return HOOKS.made[class]() end
	local id = N.create(class)
	local inst = wrap(id)
	if parent then inst.Parent = parent end
	return inst
end
-- an instance with these properties (its Parent last, once it's ready)
local function make(class, parent, values)
	local inst = Instance.new(class)
	for key, value in pairs(values) do inst[key] = value end
	inst.Parent = parent
	return inst
end
function Instance.fromExisting(other) return methods.Clone(other) end

game = wrap(GAME)
local service_cache = {}
game_service = function(name)
	local cached = service_cache[name]
	if cached and N.exists(rawget(cached, "__id")) then return cached end
	local id = N.service(name)
	local s = wrap(id)
	service_cache[name] = s
	return s
end
Game = game
workspace = game_service("Workspace")
Workspace = workspace

-- services' members that are functions, beyond the Instance ones
local function service_methods(name, list)
	for k, f in pairs(list) do
		methods[k] = methods[k] or f
	end
end

-- RunService
local run_service = game_service("RunService")
service_methods("RunService", {
	IsServer = function() return current_side == "server" end,
	IsClient = function() return current_side == "client" end,
	IsStudio = function() return true end,
	IsRunning = function() return true end,
	IsRunMode = function() return false end,
	IsEdit = function() return false end,
	BindToRenderStep = function(self, name, priority, fn)
		-- (run in order of priority, before RenderStepped: see __render)
		priority = tonumber(priority) or tonumber(priority.Value) or 0
		local steps = props.__render_order or {}
		props.__render_order = steps
		if not table.find(steps, priority) then table.insert(steps, priority) table.sort(steps) end
		local c = get_signal(rawget(run_service, "__id"), "RenderStep" .. priority):Connect(fn)
		props.__render_steps = props.__render_steps or {}
		props.__render_steps[name] = c
	end,
	UnbindFromRenderStep = function(self, name)
		local list = props.__render_steps
		if list and list[name] then list[name]:Disconnect() list[name] = nil end
	end,
})

-- UserInputService and ContextActionService
local KEYS = {
	"A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q", "R", "S", "T", "U", "V", "W", "X", "Y", "Z",
	"Zero", "One", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight", "Nine",
	"Space", "Return", "Escape", "Tab", "Backspace", "LeftShift", "RightShift", "LeftControl", "RightControl", "LeftAlt", "RightAlt",
	"Up", "Down", "Left", "Right", "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", "Delete", "Insert", "Home", "End", "PageUp", "PageDown",
	"Minus", "Equals", "LeftBracket", "RightBracket", "BackSlash", "Semicolon", "Quote", "Backquote", "Comma", "Period", "Slash", "CapsLock", "LeftMeta", "RightMeta",
}
local DIGITS = { Zero = "0", One = "1", Two = "2", Three = "3", Four = "4", Five = "5", Six = "6", Seven = "7", Eight = "8", Nine = "9" }
local KEY_NAMES = { LeftControl = "leftctrl", RightControl = "rightctrl", Return = "return", Quote = "apostrophe", Backquote = "grave", LeftMeta = "leftgui", RightMeta = "rightgui" }
local function engine_key(name) return DIGITS[name] or KEY_NAMES[name] or name end
local uis = game_service("UserInputService")
game_service("ContextActionService")
local gui_focused = false
-- no VR headset (an unknown member would be a stand-in function, which reads as true)
props[rawget(game_service("VRService"), "__id")] = { VREnabled = false, VRDeviceName = "", AutomaticScaling = Enum.VRScaling and Enum.VRScaling.World or nil }

-- seats: who sits in one (the server decides; the character stays on it until it jumps out),
-- and a VehicleSeat's throttle and steering from its driver's keys
do
	local function axis(plus, minus)
		local function down(list) for _, k in ipairs(list) do if N.key(engine_key(k)) then return true end end return false end
		return (down(plus) and 1 or 0) - (down(minus) and 1 or 0)
	end
	local seat_special = {
		get = function(id, key)
			if key == "Occupant" then local h = N.occupant(id) return h and wrap(h) or nil end
			if key == "Throttle" or key == "ThrottleFloat" or key == "Steer" or key == "SteerFloat" then
				local h = N.occupant(id)
				know_players()
				if not h or only_side == "server" or not me or me.humanoid ~= h then return 0 end
				if key == "Throttle" or key == "ThrottleFloat" then return axis({ "W", "Up" }, { "S", "Down" }) end
				return axis({ "D", "Right" }, { "A", "Left" })
			end
			return special.BasePart.get(id, key)
		end,
		set = function(id, key, v)
			if key == "Occupant" then return true end
			return special.BasePart.set(id, key, v)
		end,
	}
	special.Seat = seat_special
	special.VehicleSeat = seat_special
end
function methods:Sit(humanoid)
	local id = check(self)
	if humanoid == nil then return end
	local h = check(humanoid)
	if N.occupant(id) or not N.sit(id, h) then return end
	-- the weld Roblox makes (scripts look for it)
	local who = player_entry(h)
	make("Weld", self, { Name = "SeatWeld", Part0 = self, Part1 = who and wrap(who.root) })
end

-- TweenService
local tween_service = game_service("TweenService")
local tweens = {}
local function ease(style, direction, t)
	style, direction = enum_name(style), enum_name(direction)
	local function e_in(x)
		if style == "Linear" then return x
		elseif style == "Sine" then return 1 - math.cos(x * math.pi / 2)
		elseif style == "Quad" then return x * x
		elseif style == "Cubic" then return x * x * x
		elseif style == "Quart" then return x ^ 4
		elseif style == "Quint" then return x ^ 5
		elseif style == "Exponential" then return x == 0 and 0 or 2 ^ (10 * x - 10)
		elseif style == "Circular" then return 1 - math.sqrt(1 - x * x)
		elseif style == "Back" then local c = 1.70158 return (c + 1) * x ^ 3 - c * x * x
		elseif style == "Elastic" then
			if x == 0 or x == 1 then return x end
			return -(2 ^ (10 * x - 10)) * math.sin((x * 10 - 10.75) * (2 * math.pi) / 3)
		elseif style == "Bounce" then
			local function out(y)
				if y < 1 / 2.75 then return 7.5625 * y * y
				elseif y < 2 / 2.75 then y -= 1.5 / 2.75 return 7.5625 * y * y + 0.75
				elseif y < 2.5 / 2.75 then y -= 2.25 / 2.75 return 7.5625 * y * y + 0.9375
				else y -= 2.625 / 2.75 return 7.5625 * y * y + 0.984375 end
			end
			return 1 - out(1 - x)
		end
		return x * x
	end
	if direction == "In" then return e_in(t)
	elseif direction == "InOut" then
		if t < 0.5 then return e_in(t * 2) / 2 end
		return 1 - e_in((1 - t) * 2) / 2
	end
	return 1 - e_in(1 - t)
end
local function lerp_value(a, b, t)
	local kind = typeof(a)
	if kind == "number" then return a + (b - a) * t
	elseif kind == "Vector3" or kind == "Vector2" or kind == "Color3" or kind == "CFrame" or kind == "UDim2" then return a:Lerp(b, t)
	elseif kind == "UDim" then return UDim.new(a.Scale + (b.Scale - a.Scale) * t, a.Offset + (b.Offset - a.Offset) * t)
	end
	return t < 1 and a or b
end
local TweenMT = { __type = "Instance" }
TweenMT.__index = TweenMT
function TweenMT:Play()
	if self.PlaybackState == Enum.PlaybackState.Playing then return end
	self.start = {}
	for k in pairs(self.goals) do self.start[k] = self.Instance[k] end
	self.elapsed = -self.TweenInfo.DelayTime
	self.repeats = 0
	self.backwards = false
	self.PlaybackState = Enum.PlaybackState.Playing
	-- like Roblox: a tween already playing on any of the same properties is cancelled, so the
	-- newest one wins (otherwise which wins depends on table order)
	local id = rawget(self.Instance, "__id")
	for other in pairs(tweens) do
		if other ~= self and rawget(other.Instance, "__id") == id then
			for k in pairs(self.goals) do
				if other.goals[k] ~= nil then other:Cancel() break end
			end
		end
	end
	tweens[self] = true
end
function TweenMT:Pause() tweens[self] = nil self.PlaybackState = Enum.PlaybackState.Paused end
function TweenMT:Cancel() tweens[self] = nil self.PlaybackState = Enum.PlaybackState.Cancelled self.Completed:Fire(Enum.PlaybackState.Cancelled) end
function TweenMT:Destroy() tweens[self] = nil end
local function step_tweens(dt)
	for tween in pairs(tweens) do
		local info = tween.TweenInfo
		tween.elapsed += dt
		if tween.elapsed >= 0 then
			local t = info.Time > 0 and math.clamp(tween.elapsed / info.Time, 0, 1) or 1
			local alpha = ease(info.EasingStyle, info.EasingDirection, tween.backwards and 1 - t or t)
			if N.exists(rawget(tween.Instance, "__id")) then
				for k, goal in pairs(tween.goals) do
					tween.Instance[k] = lerp_value(tween.start[k], goal, alpha)
				end
			else
				tweens[tween] = nil
			end
			if t >= 1 then
				if info.Reverses and not tween.backwards then
					tween.backwards = true
					tween.elapsed = 0
				elseif info.RepeatCount < 0 or tween.repeats < info.RepeatCount then
					tween.repeats += 1
					tween.backwards = false
					tween.elapsed = -info.DelayTime
				else
					tweens[tween] = nil
					tween.PlaybackState = Enum.PlaybackState.Completed
					tween.Completed:Fire(Enum.PlaybackState.Completed)
				end
			end
		end
	end
end
service_methods("TweenService", {
	Create = function(self, instance, info, goals)
		return setmetatable({ Instance = instance, TweenInfo = info, goals = goals, PlaybackState = Enum.PlaybackState.Begin, Completed = new_signal() }, TweenMT)
	end,
	GetValue = function(self, alpha, style, direction) return ease(style, direction, alpha) end,
})

-- the old GuiObject tweens: TweenPosition(end, direction, style, time, override, callback)
do
local function gui_tween(self, goals, direction, style, time, override, callback)
	local id = rawget(self, "__id")
	for other in pairs(tweens) do
		if rawget(other.Instance, "__id") == id and other.gui_tween then
			if not override then return false end
			other:Cancel()
		end
	end
	local info = TweenInfo.new(time or 1, style or Enum.EasingStyle.Quad, direction or Enum.EasingDirection.Out)
	local tween = tween_service:Create(self, info, goals)
	tween.gui_tween = true
	if callback then
		tween.Completed:Connect(function(state) callback(state == Enum.PlaybackState.Completed and Enum.TweenStatus.Completed or Enum.TweenStatus.Canceled) end)
	end
	tween:Play()
	return true
end
function methods:TweenPosition(position, direction, style, time, override, callback)
	return gui_tween(self, { Position = position }, direction, style, time, override, callback)
end
function methods:TweenSize(size, direction, style, time, override, callback)
	return gui_tween(self, { Size = size }, direction, style, time, override, callback)
end
function methods:TweenSizeAndPosition(size, position, direction, style, time, override, callback)
	return gui_tween(self, { Size = size, Position = position }, direction, style, time, override, callback)
end
end

-- Debris, CollectionService, HttpService, DataStoreService, MarketplaceService, others
service_methods("Debris", {
	AddItem = function(self, item, lifetime)
		task.delay(lifetime or 10, function() if id_of(item) and N.exists(id_of(item)) then item:Destroy() end end)
	end,
})
do
service_methods("CollectionService", {
	GetTagged = function(self, tag)
		local list = {}
		for i, id in ipairs(N.tagged(tag)) do list[i] = wrap(id) end
		return list
	end,
})
function methods:HasTag(inst, tag)
	if tag == nil then inst, tag = self, inst end
	return table.find(N.tags(check(inst)), tag) ~= nil
end
function methods:GetTags(inst) return N.tags(check(inst or self)) end
end
service_methods("HttpService", {
	JSONEncode = function(self, v) return N.json_encode(v) end,
	JSONDecode = function(self, s) return N.json_decode(s) end,
	GenerateGUID = function(self, braces)
		local g = N.guid()
		if braces == false then return g end
		return "{" .. g .. "}"
	end,
	UrlEncode = function(self, s) return (tostring(s):gsub("[^%w%-_%.~]", function(c) return string.format("%%%02X", string.byte(c)) end)) end,
})
-- the game's shop (see shop.rs and payments.rs): real purchases are the hub's, through Stripe;
-- here scripts offer things, hear what came of it, and hand out what was paid for
do
local function product_info(id)
	for _, p in ipairs(N.shop_list()) do
		if p.id == id then return p end
	end
end
local function described(p)
	return {
		Name = p.name, Description = p.description, PriceInRobux = p.robux, IsForSale = p.on_sale, AssetId = p.id, ProductId = p.id, TargetId = p.id,
		DeveloperProductId = p.id, AssetTypeId = p.pass and 34 or 0, ProductType = p.pass and "Game Pass" or "Developer Product", IconImageAssetId = 0,
		Creator = { Id = 0, Name = "", CreatorType = "User" },
	}
end
local function offer(player, id)
	know_players()
	local e = player and roster[check(player)]
	if e then N.shop_offer(e.user, id) end
end
local service = game_service("MarketplaceService")
local function refuse(event)
	return function(self, player, id)
		warn("Only game passes and developer products can be sold in Mobius")
		fire(rawget(service, "__id"), event, player, id, false)
	end
end
service_methods("MarketplaceService", {
	UserOwnsGamePassAsync = function(self, user, pass)
		local owns = N.shop_owns(user, pass)
		local until_ = now + 10
		while owns == nil and now < until_ and coroutine.isyieldable() do
			task.wait()
			owns = N.shop_owns(user, pass)
		end
		return owns == true
	end,
	PlayerOwnsAsset = function() return false end,
	PlayerOwnsAssetAsync = function() return false end,
	PromptGamePassPurchase = function(self, player, id) offer(player, id) end,
	PromptProductPurchase = function(self, player, id) offer(player, id) end,
	PromptPurchase = refuse("PromptPurchaseFinished"),
	PromptBundlePurchase = refuse("PromptBundlePurchaseFinished"),
	PromptPremiumPurchase = refuse("PromptPremiumPurchaseFinished"),
	-- (a subscription is a pass that lasts some days: "EXP-123" is number 123)
	PromptSubscriptionPurchase = function(self, player, id) offer(player, tonumber((tostring(id):match("%d+$")))) end,
	GetUserSubscriptionStatusAsync = function(self, player, id)
		return { IsSubscribed = self:UserOwnsGamePassAsync(player.UserId, tonumber((tostring(id):match("%d+$")))), IsRenewing = false }
	end,
	GetSubscriptionProductInfoAsync = function(self, id) return self:GetProductInfo(tonumber((tostring(id):match("%d+$")))) end,
	GetProductInfo = function(self, id)
		local p = product_info(id)
		return p and described(p) or { Name = "", Description = "", PriceInRobux = 0, IsForSale = false }
	end,
	GetProductInfoAsync = function(self, id) return self:GetProductInfo(id) end,
	GetDeveloperProductsAsync = function()
		local page = {}
		for _, p in ipairs(N.shop_list()) do if not p.pass then table.insert(page, described(p)) end end
		return { GetCurrentPage = function() return page end, AdvanceToNextPageAsync = function() end, IsFinished = true }
	end,
})
local tried = {} -- purchase -> when to ask ProcessReceipt again
function __step_shop()
	local id = rawget(service, "__id")
	for user, product, bought in N.shop_answer do
		if user == 0 then break end
		local p = product_info(product)
		if p and not p.pass then
			fire(id, "PromptProductPurchaseFinished", user, product, bought)
		else
			for player, e in pairs(roster) do
				if e.user == user and p and p.days > 0 then fire(id, "PromptSubscriptionPurchaseFinished", wrap(player), product, bought) end
				if e.user == user then fire(id, "PromptGamePassPurchaseFinished", wrap(player), product, bought) end
			end
		end
	end
	if only_side == "client" then return end
	local process = props[id] and props[id].ProcessReceipt
	if not process then return end
	local i = 0
	while true do
		i += 1
		local purchase, user, product = N.shop_receipt(i)
		if user == 0 then break end
		if (tried[purchase] or 0) <= now then
			tried[purchase] = now + 10
			local was = current_side
			current_side = "server"
			spawn_fn(function()
				local p = product_info(product)
				local decision = process({
					PurchaseId = purchase, PlayerId = user, ProductId = product, CurrencySpent = p and p.robux or 0,
					CurrencyType = Enum.CurrencyType.Robux, PlaceIdWherePurchased = game.PlaceId,
				})
				if decision == Enum.ProductPurchaseDecision.PurchaseGranted then N.shop_granted(purchase) end
			end, "ProcessReceipt")
			current_side = was
		end
	end
end
end
service_methods("SoundService", { PlayLocalSound = function(_, sound) if sound then play_sound(check(sound), 0) end end })
-- how big text is drawn: in a font, in lines no wider than `wrap`
local function text_size(text, size, wrap, font)
	local family, weight = "rbxasset://fonts/families/LegacyArial.json", 400
	if typeof(font) == "EnumItem" then font = Font.fromEnum(font) end
	if typeof(font) == "Font" then family, weight = tostring(font.Family), FONT_WEIGHTS[enum_name(font.Weight)] or 400 end
	return N.text_size(text, family, weight, size, if wrap and wrap < math.huge then wrap else nil)
end
service_methods("TextService", {
	GetTextSize = function(self, text, size, font, frame)
		local w, h = text_size(tostring(text), size or 14, frame and frame.X > 0 and frame.X, font)
		return v2(math.ceil(w), math.ceil(h))
	end,
	GetTextBoundsAsync = function(self, params)
		local text = tostring(params.Text or "")
		if params.RichText then text = text:gsub("<[^<>]->", "") end
		local w, h = text_size(text, params.Size or 14, params.Width, params.Font)
		return v2(math.ceil(w), math.ceil(h))
	end,
	FilterStringAsync = function(self, text)
		text = HOOKS.clean(tostring(text))
		local function given() return text end
		return { GetNonChatStringForBroadcastAsync = given, GetNonChatStringForUserAsync = given, GetChatForUserAsync = given }
	end,
})
GetTextBoundsParams = { new = function() return { Text = "", Size = 14, Width = math.huge } end }
service_methods("ContentProvider", {
	PreloadAsync = function(self, list, callback)
		for _, item in ipairs(if callback then list else {}) do callback(tostring(item), Enum.AssetFetchStatus.Success) end
	end,
})
service_methods("ReplicatedFirst", { RemoveDefaultLoadingScreen = function() end })
PROP_DEFAULTS.ContentProvider = { RequestQueueSize = 0, BaseUrl = "" }
service_methods("PolicyService", {
	GetPolicyInfoForPlayerAsync = function()
		return { AreAdsAllowed = false, ArePaidRandomItemsRestricted = false, AllowedExternalLinkReferences = {}, IsPaidItemTradingAllowed = true, IsSubjectToChinaPolicies = false }
	end,
})
service_methods("GuiService", { IsTenFootInterface = function() return false end, GetGuiInset = function() return v2(0, GUI.TOP), v2(0, 0) end, Select = function() end, CloseInspectMenu = function() end })
service_methods("SocialService", { CanSendGameInviteAsync = function() return false end, PromptGameInvite = function() end })
service_methods("Workspace", {
	GetServerTimeNow = function() return N.unix_time() end,
	GetRealPhysicsFPS = function() return 60 end,
})

-- anything else a service is asked to do: say so instead of crashing the script (a property it
-- hasn't got is nil: what does something is named by what it does)
do
local DOES = {}
for verb in ("Get Set Is Has Can Add Remove Create Destroy Delete Open Close Show Hide Play Stop Pause Resume Prompt Request Send Fire Bind Unbind Register Unregister Load Unload Save Update Log Record Report Compute Check Clear Make Insert Import Export Search Find Fetch Enable Disable Start End Begin Finish Toggle Subscribe Unsubscribe Publish Post Upload Verify Ban Unban Block Unblock Kick Teleport Translate Filter Apply Build Capture Take Force Reset Render Invoke Launch Wait Promote Preload Download Generate Broadcast Validate Change Claim Award Use Run Execute Delay Call Try Convert Copy Move Bulk List Join Leave Grant Revoke Rank Accept Decline Cancel Inspect Display Map Unmap Enter Exit Inform Scan Sort Submit"):gmatch("%a+") do DOES[verb] = true end
local missing_warned = {}
local plain_index = Inst.__index
Inst.__index = function(self, key)
	local v = plain_index(self, key)
	if v ~= nil then return v end
	local id = rawget(self, "__id")
	if HOOKS.empty[key] then return nil end
	if N.parent(id) == GAME and type(key) == "string" and (DOES[key:match("^%u%l+")] or key:match("Async$")) and id ~= rawget(workspace, "__id") then
		return function()
			local what = N.class(id) .. ":" .. key
			if not missing_warned[what] then
				missing_warned[what] = true
				warn(what .. " isn't supported in Mobius yet")
			end
		end
	end
	return nil
end
end

local step_gui, gui_input, gui_mouse_taken
-- a key, button, finger or the mouse doing something; the one that begins is the one that ends
local INPUT = { __type = "InputObject", __index = function(self, key)
	if key == "Changed" then
		rawset(self, key, new_signal())
		return rawget(self, key)
	end
	if key == "GetPropertyChangedSignal" then return function(it) return it.Changed end end
	if key == "IsModifierKeyDown" then
		return function(_, which)
			local name = enum_name(which)
			return (N.key("left" .. name)) or (N.key("right" .. name))
		end
	end
end }
local function input_object(kind, key, held, position)
	return setmetatable({ KeyCode = Enum.KeyCode[key], UserInputType = Enum.UserInputType[kind], Position = position or Vector3.zero,
		UserInputState = if held then Enum.UserInputState.Begin else Enum.UserInputState.End, Delta = Vector3.zero }, INPUT)
end
-- GUI.cache: GUI root -> how it was last drawn: { w, h, screen, calls (G's), hits, scrolls }
function GUI.kind(class)
	local k = GUI.kinds[class]
	if k == nil then
		k = is_a(class, "GuiBase2d") or is_a(class, "UIComponent")
		GUI.kinds[class] = k
	end
	return k
end
-- (a function, as one can only have 200 locals)
local function guis()
-- ============================================================================================
-- GUIs: laid out each frame and handed to the editor to draw (see gui.rs); buttons clicked
-- ============================================================================================

local GUI_OBJECT = { Frame = true, TextLabel = true, TextButton = true, TextBox = true, ImageLabel = true, ImageButton = true,
	ScrollingFrame = true, CanvasGroup = true, ViewportFrame = true, VideoFrame = true }
local TEXT_CLASS = { TextLabel = true, TextButton = true, TextBox = true }
local IMAGE_CLASS = { ImageLabel = true, ImageButton = true }
local BUTTON_CLASS = { TextButton = true, ImageButton = true }
for class in pairs(GUI_OBJECT) do class_parents[class] = class_parents[class] or "GuiObject" end
for _, class in ipairs({ "UICorner", "UIStroke", "UIGradient", "UIPadding", "UIScale", "UIListLayout", "UIGridLayout", "UIPageLayout",
	"UITableLayout", "UIAspectRatioConstraint", "UISizeConstraint", "UITextSizeConstraint", "UIFlexItem" }) do
	class_parents[class] = "UIComponent"
end

local NONE = Enum.AutomaticSize.None
local GUI_DEFAULTS = {
	Visible = true, Size = UDim2.new(0, 100, 0, 100), Position = UDim2.new(0, 0, 0, 0), AnchorPoint = v2(0, 0), Rotation = 0, ZIndex = 1,
	LayoutOrder = 0, BackgroundColor3 = c3(1, 1, 1), BackgroundTransparency = 0, BorderColor3 = c3(27 / 255, 42 / 255, 53 / 255),
	BorderSizePixel = 1, ClipsDescendants = false, AutomaticSize = NONE, Active = false, Selectable = false, Interactable = true,
	GroupTransparency = 0, GroupColor3 = c3(1, 1, 1),
	Text = "", TextColor3 = c3(27 / 255, 42 / 255, 53 / 255), TextSize = 14, TextTransparency = 0, TextStrokeColor3 = c3(0, 0, 0),
	TextStrokeTransparency = 1, TextScaled = false, TextWrapped = false, TextXAlignment = Enum.TextXAlignment.Center,
	TextYAlignment = Enum.TextYAlignment.Center, RichText = false, TextTruncate = Enum.TextTruncate.None, LineHeight = 1, MaxVisibleGraphemes = -1, PlaceholderText = "",
	PlaceholderColor3 = c3(0.7, 0.7, 0.7), ClearTextOnFocus = true, MultiLine = false, TextEditable = true,
	FontFace = Font.new("rbxasset://fonts/families/LegacyArial.json"), Font = Enum.Font.Legacy,
	Image = "", ImageColor3 = c3(1, 1, 1), ImageTransparency = 0, ScaleType = Enum.ScaleType.Stretch, SliceCenter = Rect.new(0, 0, 0, 0),
	SliceScale = 1, TileSize = UDim2.new(1, 0, 1, 0), ImageRectOffset = v2(0, 0), ImageRectSize = v2(0, 0), HoverImage = "", PressedImage = "",
	AutoButtonColor = true, Modal = false, Selected = false,
	Enabled = true, DisplayOrder = 0, IgnoreGuiInset = false, ResetOnSpawn = true, ZIndexBehavior = Enum.ZIndexBehavior.Sibling,
	Face = Enum.NormalId.Front, CanvasSize = v2(800, 600), SizingMode = Enum.SurfaceGuiSizingMode.FixedSize, PixelsPerStud = 50,
	AlwaysOnTop = false, LightInfluence = 1, Brightness = 1, StudsOffset = Vector3.zero, StudsOffsetWorldSpace = Vector3.zero,
	ExtentsOffset = Vector3.zero, ExtentsOffsetWorldSpace = Vector3.zero, SizeOffset = v2(0, 0), MaxDistance = math.huge,
	FillDirection = Enum.FillDirection.Vertical, Padding = UDim.new(0, 0), HorizontalAlignment = Enum.HorizontalAlignment.Left,
	VerticalAlignment = Enum.VerticalAlignment.Top, SortOrder = Enum.SortOrder.LayoutOrder, Wraps = false,
	CellSize = UDim2.new(0, 100, 0, 100), CellPadding = UDim2.new(0, 5, 0, 5), FillDirectionMaxCells = 0, StartCorner = Enum.StartCorner.TopLeft,
	PaddingTop = UDim.new(0, 0), PaddingBottom = UDim.new(0, 0), PaddingLeft = UDim.new(0, 0), PaddingRight = UDim.new(0, 0),
	Scale = 1, CornerRadius = UDim.new(0, 8), Thickness = 1, ApplyStrokeMode = Enum.ApplyStrokeMode.Contextual,
	BorderStrokePosition = Enum.BorderStrokePosition.Outer, BorderOffset = UDim.new(0, 0),
	LineJoinMode = Enum.LineJoinMode.Round, Offset = v2(0, 0), AspectRatio = 1, AspectType = Enum.AspectType.FitWithinMaxSize,
	DominantAxis = Enum.DominantAxis.Width, MinSize = v2(0, 0), MaxSize = v2(math.huge, math.huge), MinTextSize = 1, MaxTextSize = 100,
	CanvasPosition = v2(0, 0), ScrollBarThickness = 12, AbsoluteCanvasSize = Vector2.zero, AbsoluteWindowSize = Vector2.zero, ScrollingEnabled = true, AutomaticCanvasSize = NONE,
	ScrollingDirection = Enum.ScrollingDirection.XY, ScrollBarImageColor3 = c3(0, 0, 0), ScrollBarImageTransparency = 0,
}
PROP_DEFAULTS.GuiBase2d = GUI_DEFAULTS
PROP_DEFAULTS.UIComponent = GUI_DEFAULTS
PROP_DEFAULTS.UIStroke = { Color = c3(0, 0, 0), Transparency = 0 }
PROP_DEFAULTS.UIGradient = { Color = ColorSequence.new(c3(1, 1, 1)), Transparency = NumberSequence.new(0), Rotation = 0 }
PROP_DEFAULTS.UIGridLayout = { FillDirection = Enum.FillDirection.Horizontal }
PROP_DEFAULTS.ScrollingFrame = { CanvasSize = UDim2.new(0, 0, 2, 0) }
PROP_DEFAULTS.BillboardGui = { Size = UDim2.new(0, 0, 0, 0) }
PROP_DEFAULTS.TextLabel = { Text = "Label" }
PROP_DEFAULTS.TextButton = { Text = "Button" }
PROP_DEFAULTS.ViewportFrame = { Ambient = c3(200 / 255, 200 / 255, 200 / 255), LightColor = c3(140 / 255, 140 / 255, 140 / 255), LightDirection = v3(-1, -1, -1) }
PROP_DEFAULTS.Frame = { BackgroundColor3 = c3(163 / 255, 162 / 255, 165 / 255) }

-- properties, quickly: what scripts set, else what the place was saved with, else the default
local gui_classes = {}
local function gclass(id)
	local c = gui_classes[id]
	if not c then c = class_of(id) gui_classes[id] = c end
	return c
end
local function gp(id, key)
	local own = props[id]
	if own then
		local v = own[key]
		if v ~= nil then return v end
	end
	local known = seen[id]
	if known then
		local v = known[key]
		if v ~= nil then return v end
	end
	local miss = gui_missing[id]
	if not (miss and miss[key]) then
		local v = decode(N.prop(id, key, false))
		if v ~= nil then
			if not known then known = {} seen[id] = known end
			known[key] = v
			return v
		end
		if not miss then miss = {} gui_missing[id] = miss end
		miss[key] = true
	end
	return default_of(gclass(id), key)
end

local kid_cache = {}
local function kids(id)
	local k = kid_cache[id]
	if not k then k = N.children(id) kid_cache[id] = k end
	return k
end
-- the first enabled child of this class
local function component(id, class)
	for _, k in ipairs(kids(id)) do
		if gclass(k) == class and gp(k, "Enabled") ~= false then return k end
	end
end

-- where each object was put last frame: id -> { x, y, w, h, screen }
local gui_abs = {}
-- every shape a GUI is drawn with goes through G; while a GUI is laid out they're kept, so the
-- next frame can send the same ones again without laying it out (see step_gui)
GUI.G = N.gui
local function G(...)
	local recording = GUI.recording
	if recording then
		recording[#recording + 1] = table.pack(...)
	end
	return GUI.G(...)
end

local function udim(u, size, scale) return u.Scale * size + u.Offset * scale end

local function strip_rich(text)
	text = text:gsub("<[^<>]->", "")
	return (text:gsub("&lt;", "<"):gsub("&gt;", ">"):gsub("&quot;", "\""):gsub("&apos;", "'"):gsub("&amp;", "&"))
end
local function display_text(id, class)
	local text = gp(id, "Text")
	text = text == nil and "" or tostring(text)
	if gp(id, "RichText") then text = strip_rich(text) end
	return text
end

-- the size children and text need, for AutomaticSize; `avail` is the width it has
local function natural_size(id, class, scale, avail)
	avail = avail or math.huge
	local w, h = 0, 0
	if TEXT_CLASS[class] then
		w, h = text_size(display_text(id, class), gp(id, "TextSize") * scale, gp(id, "TextWrapped") and avail, gp(id, "FontFace"))
		h *= gp(id, "LineHeight")
		w = math.ceil(w)
	end
	local pad = component(id, "UIPadding")
	local pw, ph = 0, 0
	if pad then
		pw = (gp(pad, "PaddingLeft").Offset + gp(pad, "PaddingRight").Offset) * scale
		ph = (gp(pad, "PaddingTop").Offset + gp(pad, "PaddingBottom").Offset) * scale
	end
	local inner = math.max(avail - pw, 0)
	local grid = component(id, "UIGridLayout")
	local list = not grid and component(id, "UIListLayout")
	local horizontal = list and enum_name(gp(list, "FillDirection")) == "Horizontal"
	local gap = list and gp(list, "Padding").Offset * scale or 0
	local count = 0
	for _, k in ipairs(kids(id)) do
		local c = gclass(k)
		if GUI_OBJECT[c] and gp(k, "Visible") then
			count += 1
			if not grid then
				local s = gp(k, "Size")
				local kw = s.X.Offset * scale + (inner < math.huge and s.X.Scale * inner or 0)
				local kh = s.Y.Offset * scale
				local auto = enum_name(gp(k, "AutomaticSize"))
				if auto ~= "None" then
					local nw, nh = natural_size(k, c, scale, auto == "Y" and kw or math.huge)
					if auto ~= "Y" then kw = math.max(kw, nw) end
					if auto ~= "X" then kh = math.max(kh, nh) end
				end
				if list and horizontal then w += kw h = math.max(h, kh)
				elseif list then h += kh w = math.max(w, kw)
				else
					local p = gp(k, "Position")
					w = math.max(w, p.X.Offset * scale + kw)
					h = math.max(h, p.Y.Offset * scale + kh)
				end
			end
		end
	end
	if grid and count > 0 then
		local cell, cgap = gp(grid, "CellSize"), gp(grid, "CellPadding")
		local cw = cell.X.Offset * scale + (inner < math.huge and cell.X.Scale * inner or 0)
		local ch = cell.Y.Offset * scale
		local ratio = component(grid, "UIAspectRatioConstraint")
		if ratio and gp(ratio, "AspectRatio") > 0 then ch = cw / gp(ratio, "AspectRatio") end
		local gx, gy = cgap.X.Offset * scale, cgap.Y.Offset * scale
		local per = inner < math.huge and math.max(1, math.floor((inner + gx) / math.max(cw + gx, 1))) or count
		local most = gp(grid, "FillDirectionMaxCells")
		if most > 0 then per = math.min(per, most) end
		local cols, rows = math.min(count, per), math.ceil(count / per)
		if enum_name(gp(grid, "FillDirection")) == "Vertical" then cols, rows = rows, cols end
		w, h = math.max(w, cols * cw + (cols - 1) * gx), math.max(h, rows * ch + (rows - 1) * gy)
	end
	if list and count > 1 then
		if horizontal then w += gap * (count - 1) else h += gap * (count - 1) end
	end
	return w + pw, h + ph
end

-- an object's size in its parent (cw x ch), and the UI scale for what's inside it
local function size_of(id, class, cw, ch, scale)
	local s = gp(id, "Size")
	local w, h = udim(s.X, cw, scale), udim(s.Y, ch, scale)
	local auto = enum_name(gp(id, "AutomaticSize"))
	if auto ~= "None" then
		local nw, nh = natural_size(id, class, scale, auto == "Y" and w or nil)
		if auto ~= "Y" then w = math.max(w, nw) end
		if auto ~= "X" then h = math.max(h, nh) end
	end
	local inner = scale
	for _, k in ipairs(kids(id)) do
		local c = gclass(k)
		if c == "UIAspectRatioConstraint" then
			local ratio = gp(k, "AspectRatio")
			if ratio > 0 and h > 0 then
				if w / h > ratio then w = h * ratio else h = w / ratio end
			end
		elseif c == "UISizeConstraint" then
			local lo, hi = gp(k, "MinSize"), gp(k, "MaxSize")
			w = math.clamp(w, lo.X, math.max(lo.X, hi.X))
			h = math.clamp(h, lo.Y, math.max(lo.Y, hi.Y))
		elseif c == "UIScale" then
			local f = gp(k, "Scale")
			w, h, inner = w * f, h * f, inner * f
		end
	end
	return math.max(w, 0), math.max(h, 0), inner
end

-- ---- colour gradients ----
-- a sequence's value along the way (`t`, 0 to 1)
local function sample(seq, t)
	local points = seq.Keypoints
	local before = points[1]
	for _, point in ipairs(points) do
		if t <= point.Time then
			return lerp_value(before.Value, point.Value, math.max(t - before.Time, 0) / math.max(point.Time - before.Time, 1e-6))
		end
		before = point
	end
	return before.Value
end
-- the gradient's colour and opacity at a point (in -1..1 across the object)
local function gradient_at(g, nx, ny)
	local r = math.rad(gp(g, "Rotation") or 0)
	local o = gp(g, "Offset")
	local dx, dy = math.cos(r), math.sin(r)
	local t = math.clamp(0.5 + 0.5 * ((nx - o.X * 2) * dx + (ny - o.Y * 2) * dy), 0, 1)
	local color = gp(g, "Color")
	local see_through = gp(g, "Transparency")
	return if typeof(color) == "Color3" then color else sample(color, t),
		1 - (if type(see_through) == "number" then see_through else sample(see_through, t))
end
-- a colour and opacity with a gradient's on it
local function tint(g, nx, ny, color, alpha)
	local c, a = gradient_at(g, nx, ny)
	return c3(color.R * c.R, color.G * c.G, color.B * c.B), alpha * a
end
-- a shape kept inside `clip` (if there is one)
GUI.tint = nil -- the GroupColor3 of the CanvasGroup what's being drawn is in
local function shape(kind, clip, ...)
	if GUI.tint and kind ~= "grad" then
		local tinted, t = table.pack(...), GUI.tint
		GUI.tint = nil
		tinted[5], tinted[6], tinted[7] = tinted[5] * t.R, tinted[6] * t.G, tinted[7] * t.B
		shape(kind, clip, table.unpack(tinted, 1, tinted.n))
		GUI.tint = t
		return
	end
	if clip then return G(kind, clip[1], clip[2], clip[3], clip[4], ...) end
	return G(kind, nil, nil, nil, nil, ...)
end
local function emit_fill(clip, x, y, w, h, color, alpha, radius, g)
	if alpha <= 0.004 then return end
	if not g then
		shape("rect", clip, x, y, w, h, color.R, color.G, color.B, alpha, radius)
		return
	end
	local corners = {}
	for _, p in ipairs({ { -1, -1 }, { 1, -1 }, { 1, 1 }, { -1, 1 } }) do
		local c, a = tint(g, p[1], p[2], color, alpha)
		table.move({ c.R, c.G, c.B, a }, 1, 4, #corners + 1, corners)
	end
	shape("grad", clip, x, y, w, h, radius, table.unpack(corners))
end

-- ---- buttons ----
local gui_hovered, gui_pressed = nil, nil
local gui_hits = {}   -- what the mouse can land on, in drawing order: { id, x, y, w, h, clip }
local world_maps = {} -- SurfaceGui/BillboardGui root -> how the mouse finds its own pixels on it
local gui_scrolls = {} -- ScrollingFrames, in drawing order: { id, x, y, w, h, clip }

local SCALE_TYPES = { Stretch = 0, Slice = 1, Tile = 2, Fit = 3, Crop = 4 }
local X_ALIGN = { Left = 0, Center = 1, Right = 2 }
local Y_ALIGN = { Top = 0, Center = 1, Bottom = 2 }

local function draw_object(e)
	local id, class, x, y, w, h, clip, scale, alpha = e.id, e.class, e.x, e.y, e.w, e.h, e.clip, e.scale, e.alpha
	-- a button's colour, darker under the mouse
	local function shaded(color)
		if gui_hovered ~= id then return color end
		return color:Lerp(c3(0, 0, 0), if gui_pressed == id then 0.3 else 0.15)
	end
	local radius, gradient, strokes = 0, nil, nil
	for _, k in ipairs(kids(id)) do
		local c = gclass(k)
		if c == "UICorner" then
			radius = math.min(udim(gp(k, "CornerRadius"), math.min(w, h), scale), math.min(w, h) / 2)
		elseif c == "UIGradient" and gp(k, "Enabled") ~= false then
			gradient = k
		elseif c == "UIStroke" and gp(k, "Enabled") ~= false then
			strokes = strokes or {}
			table.insert(strokes, k)
		end
	end
	local text_stroke = nil
	-- the background
	local bt = gp(id, "BackgroundTransparency")
	if bt < 1 then
		local color = gp(id, "BackgroundColor3")
		if BUTTON_CLASS[class] and gp(id, "AutoButtonColor") then color = shaded(color) end
		emit_fill(clip, x, y, w, h, color, (1 - bt) * alpha, radius, gradient)
		local border = gp(id, "BorderSizePixel")
		if border > 0 and radius < 0.5 and class ~= "ScrollingFrame" then
			local bc = gp(id, "BorderColor3")
			shape("stroke", clip, x - border, y - border, w + 2 * border, h + 2 * border, bc.R, bc.G, bc.B, (1 - bt) * alpha, 0, border)
		end
	end
	-- the image
	if IMAGE_CLASS[class] then
		local image = gp(id, "Image")
		if class == "ImageButton" then
			if gui_pressed == id and gui_hovered == id and gp(id, "PressedImage") ~= "" then image = gp(id, "PressedImage")
			elseif gui_hovered == id and gp(id, "HoverImage") ~= "" then image = gp(id, "HoverImage") end
		end
		local it = gp(id, "ImageTransparency")
		if image ~= "" and it < 1 then
			local color = gp(id, "ImageColor3")
			local a = (1 - it) * alpha
			if gradient then color, a = tint(gradient, 0, 0, color, a) end
			if class == "ImageButton" and gp(id, "AutoButtonColor") and gp(id, "HoverImage") == "" then color = shaded(color) end
			local slice, tile = gp(id, "SliceCenter"), gp(id, "TileSize")
			local ro, rs = gp(id, "ImageRectOffset"), gp(id, "ImageRectSize")
			shape("image", clip, x, y, w, h, color.R, color.G, color.B, a, tostring(image),
				SCALE_TYPES[enum_name(gp(id, "ScaleType"))] or 0, slice.Min.X, slice.Min.Y, slice.Max.X, slice.Max.Y, gp(id, "SliceScale") * scale,
				udim(tile.X, w, scale), udim(tile.Y, h, scale), ro.X, ro.Y, rs.X, rs.Y)
		end
	end
	-- what's in a ViewportFrame: drawn into a picture of its own (see sync.rs)
	if class == "ViewportFrame" and gp(id, "ImageTransparency") < 1 then
		local color, camera = gp(id, "ImageColor3"), gp(id, "CurrentCamera")
		camera = camera and id_of(camera) or component(id, "Camera")
		if camera then shape("scene", clip, x, y, w, h, color.R, color.G, color.B, (1 - gp(id, "ImageTransparency")) * alpha, id, camera, camera and gp(camera, "FieldOfView") or 70) end
	end
	-- outlines: around the box, or (on text, by default) around the letters
	if strokes then
		for _, s in ipairs(strokes) do
			local mode = enum_name(gp(s, "ApplyStrokeMode"))
			local color, t = gp(s, "Color"), gp(s, "Transparency")
			local thick = gp(s, "Thickness") * scale
			if gradient == nil then
				local sg = component(s, "UIGradient")
				if sg then color = tint(sg, 0, 0, color, 1) end
			end
			if TEXT_CLASS[class] and mode == "Contextual" then
				text_stroke = { color, (1 - t) * alpha, thick }
			elseif t < 1 and thick > 0 then
				-- outside the box, across its edge or inside it, and moved out by BorderOffset
				local where = enum_name(gp(s, "BorderStrokePosition"))
				local out = (where == "Inner" and 0 or where == "Center" and thick / 2 or thick) + udim(gp(s, "BorderOffset"), math.min(w, h), scale)
				shape("stroke", clip, x - out, y - out, w + 2 * out, h + 2 * out, color.R, color.G, color.B, (1 - t) * alpha,
					radius > 0 and math.max(radius + out, 0) or 0, thick)
			end
		end
	end
	-- a ScrollingFrame's bar, when there's more than fits
	if e.canvas and e.canvas[2] > h + 0.5 and gp(id, "ScrollBarImageTransparency") < 1 then
		local thick = gp(id, "ScrollBarThickness") * scale
		local bar = math.max(h * h / e.canvas[2], thick * 2)
		local by = y + (h - bar) * (e.canvas[4] / math.max(e.canvas[2] - h, 1))
		local bc = gp(id, "ScrollBarImageColor3")
		shape("rect", clip, x + w - thick, by, thick, bar, bc.R, bc.G, bc.B, (1 - gp(id, "ScrollBarImageTransparency")) * alpha, thick / 2)
	end
	-- the text
	if TEXT_CLASS[class] then
		local rich = gp(id, "RichText")
		local text = if rich then tostring(gp(id, "Text") or "") else display_text(id, class)
		local caret = GUI.caret
		if caret and caret.id ~= id then caret = nil end
		local color, tt = gp(id, "TextColor3"), gp(id, "TextTransparency")
		if text == "" and class == "TextBox" and not caret then
			text, color = tostring(gp(id, "PlaceholderText") or ""), gp(id, "PlaceholderColor3")
		end
		if (text ~= "" or caret) and tt < 1 then
			local a = (1 - tt) * alpha
			if gradient then color, a = tint(gradient, 0, 0, color, a) end
			local font = gp(id, "FontFace")
			local family = font and font.Family or "rbxasset://fonts/families/LegacyArial.json"
			local weight = font and FONT_WEIGHTS[enum_name(font.Weight)] or 400
			local italic = font and enum_name(font.Style) == "Italic" or false
			local scaled = gp(id, "TextScaled")
			local size = gp(id, "TextSize") * scale
			local limit = component(id, "UITextSizeConstraint")
			if scaled then size = limit and gp(limit, "MaxTextSize") * scale or 100 * scale
			elseif limit then size = math.clamp(size, gp(limit, "MinTextSize") * scale, gp(limit, "MaxTextSize") * scale) end
			local sc, sa, st = c3(0, 0, 0), 0, 0
			local pad = component(id, "UIPadding")
			if pad then
				local l, t = udim(gp(pad, "PaddingLeft"), w, scale), udim(gp(pad, "PaddingTop"), h, scale)
				x, y, w, h = x + l, y + t, math.max(w - l - udim(gp(pad, "PaddingRight"), w, scale), 0), math.max(h - t - udim(gp(pad, "PaddingBottom"), h, scale), 0)
			end
			if text_stroke then
				sc, sa, st = text_stroke[1], text_stroke[2], text_stroke[3]
			elseif gp(id, "TextStrokeTransparency") < 1 then
				sc, sa, st = gp(id, "TextStrokeColor3"), (1 - gp(id, "TextStrokeTransparency")) * alpha, math.max(1, scale)
			end
			shape("text", clip, x, y, w, h, color.R, color.G, color.B, a, if HOOKS.translate and class ~= "TextBox" then HOOKS.translate(text) else text, family, weight, italic, size,
				X_ALIGN[enum_name(gp(id, "TextXAlignment"))] or 1, Y_ALIGN[enum_name(gp(id, "TextYAlignment"))] or 1,
				gp(id, "TextWrapped") or scaled, scaled, sc.R, sc.G, sc.B, sa, st, gp(id, "LineHeight"),
				rich, caret and caret.at, caret and caret.from, scale, gp(id, "MaxVisibleGraphemes") or -1, enum_name(gp(id, "TextTruncate")) ~= "None")
		end
	end
end

-- ---- layout ----
local order_seq = 0
local lay_children

-- notes where an object is now, for scripts that ask
local function put_at(id, x, y, w, h, screen)
	local old = gui_abs[id]
	gui_abs[id] = { x, y, w, h, screen }
	if not old or not signals[id] then return end
	if old[3] ~= w or old[4] ~= h then fire(id, "Changed:AbsoluteSize") end
	if old[1] ~= x or old[2] ~= y then fire(id, "Changed:AbsolutePosition") end
end
-- one object at (x, y), w x h: noted for drawing and clicking, then what's inside it
local function place(list, id, class, x, y, w, h, inner, ctx)
	order_seq += 1
	-- scrolled or clipped out of sight: nothing of it (or what's inside it) can be seen or
	-- clicked, so only where it is gets kept, for scripts that ask
	local outer = ctx.clip
	put_at(id, x, y, w, h, ctx.screen)
	if outer and (x >= outer[1] + outer[3] or y >= outer[2] + outer[4] or x + w <= outer[1] or y + h <= outer[2]) then return end
	local alpha = ctx.alpha
	local entry = { id = id, class = class, x = x, y = y, w = w, h = h, clip = ctx.clip, scale = ctx.scale, alpha = alpha,
		z = gp(id, "ZIndex"), seq = order_seq }
	table.insert(list, entry)
	if (ctx.screen or world_maps[ctx.root]) and (BUTTON_CLASS[class] or gp(id, "Active") or class == "TextBox" or GUI.drags[id]) then
		table.insert(gui_hits, { id = id, x = x, y = y, w = w, h = h, clip = ctx.clip, seq = order_seq, z = entry.z, root = ctx.root })
	elseif HOOKS.listened[id] and (ctx.screen or world_maps[ctx.root]) then
		-- (hears of the mouse, without keeping clicks from what's behind it)
		table.insert(gui_hits, { id = id, x = x, y = y, w = w, h = h, clip = ctx.clip, seq = order_seq, z = entry.z, root = ctx.root, soft = true })
	end
	local clip = ctx.clip
	if gp(id, "ClipsDescendants") or class == "ScrollingFrame" then
		local x0, y0, x1, y1 = x, y, x + w, y + h
		if clip then
			x0, y0 = math.max(x0, clip[1]), math.max(y0, clip[2])
			x1, y1 = math.min(x1, clip[1] + clip[3]), math.min(y1, clip[2] + clip[4])
		end
		clip = { x0, y0, math.max(x1 - x0, 0), math.max(y1 - y0, 0) }
	end
	entry.tint = ctx.tint
	if class == "CanvasGroup" then
		alpha *= 1 - gp(id, "GroupTransparency")
		local color = gp(id, "GroupColor3")
		if color.R * color.G * color.B < 1 then entry.tint = if ctx.tint then c3(color.R * ctx.tint.R, color.G * ctx.tint.G, color.B * ctx.tint.B) else color end
	end
	local inner_ctx = { scale = inner, clip = clip, alpha = alpha, screen = ctx.screen, root = ctx.root, tint = entry.tint }
	if class == "ScrollingFrame" then
		local cs, cp = gp(id, "CanvasSize"), gp(id, "CanvasPosition")
		local canvas_w, canvas_h = udim(cs.X, w, inner), udim(cs.Y, h, inner)
		local auto = enum_name(gp(id, "AutomaticCanvasSize"))
		local nw, nh = 0, 0
		if auto ~= "None" then nw, nh = natural_size(id, class, inner, auto == "Y" and w or nil) end
		if auto == "X" or auto == "XY" then canvas_w = math.max(canvas_w, nw) end
		if auto == "Y" or auto == "XY" then canvas_h = math.max(canvas_h, nh) end
		lua_props(id).AbsoluteCanvasSize = v2(canvas_w, canvas_h)
		props[id].AbsoluteWindowSize = v2(w, h)
		local px = math.clamp(cp.X, 0, math.max(canvas_w - w, 0))
		local py = math.clamp(cp.Y, 0, math.max(canvas_h - h, 0))
		entry.canvas = { canvas_w, canvas_h, px, py }
		if ctx.screen and gp(id, "ScrollingEnabled") then
			table.insert(gui_scrolls, { id = id, x = x, y = y, w = w, h = h, clip = ctx.clip })
		end
		lay_children(list, id, x - px, y - py, math.max(canvas_w, w), math.max(canvas_h, h), inner_ctx)
	else
		lay_children(list, id, x, y, w, h, inner_ctx)
	end
end

-- where something goes in the room there is
local function aligned(how, at, room, size)
	if how == "Center" then return at + (room - size) / 2 end
	return if how == "Right" or how == "Bottom" then at + room - size else at
end
local function by_layout_order(sort_order)
	if sort_order == "Name" then
		return function(a, b) if a.name ~= b.name then return a.name < b.name end return a.i < b.i end
	end
	return function(a, b) if a.order ~= b.order then return a.order < b.order end return a.i < b.i end
end

GUI.gp, GUI.udim, GUI.component, GUI.aligned, GUI.forced = gp, udim, component, aligned, {}
function GUI.objects_in(id)
	local list = {}
	for _, k in ipairs(kids(id)) do if GUI_OBJECT[gclass(k)] and gp(k, "Visible") then table.insert(list, k) end end
	table.sort(list, function(a, b) return (gp(a, "LayoutOrder") or 0) < (gp(b, "LayoutOrder") or 0) end)
	return list
end
-- the GUI objects in `parent`, whose inside is (x, y) w x h
lay_children = function(list, parent, x, y, w, h, ctx)
	local scale = ctx.scale
	local objects, layout, grid, c_of_layout = {}, nil, nil, nil
	for _, k in ipairs(kids(parent)) do
		local c = gclass(k)
		if GUI_OBJECT[c] then
			if gp(k, "Visible") then table.insert(objects, k) end
		elseif c == "UIListLayout" or c == "UIPageLayout" or c == "UITableLayout" then layout, c_of_layout = k, c
		elseif c == "UIGridLayout" then grid = k
		elseif c == "UIPadding" then
			local l, r = udim(gp(k, "PaddingLeft"), w, scale), udim(gp(k, "PaddingRight"), w, scale)
			local t, b = udim(gp(k, "PaddingTop"), h, scale), udim(gp(k, "PaddingBottom"), h, scale)
			x, y, w, h = x + l, y + t, math.max(w - l - r, 0), math.max(h - t - b, 0)
		end
	end
	if #objects == 0 then return end
	local items = {}
	for i, k in ipairs(objects) do
		local c = gclass(k)
		local kw, kh, inner = size_of(k, c, w, h, scale)
		items[i] = { id = k, class = c, w = kw, h = kh, inner = inner, i = i, order = gp(k, "LayoutOrder") or 0, z = gp(k, "ZIndex") or 1 }
	end
	local arranger = layout or grid
	if arranger then
		local sort_order = enum_name(gp(arranger, "SortOrder"))
		if sort_order == "Name" then for _, it in ipairs(items) do it.name = N.name(it.id) end end
		if sort_order ~= "Custom" then table.sort(items, by_layout_order(sort_order)) end
		local halign = enum_name(gp(arranger, "HorizontalAlignment"))
		local valign = enum_name(gp(arranger, "VerticalAlignment"))
		local horizontal = enum_name(gp(arranger, "FillDirection")) == "Horizontal"
		if layout then
			GUI[if c_of_layout == "UIPageLayout" then "arrange_pages" elseif c_of_layout == "UITableLayout" then "arrange_table" else "arrange_list"](items, layout, x, y, w, h, scale, function(k, ...)
				return size_of(k, gclass(k), ...)
			end)
		else
			local cell, gap = gp(grid, "CellSize"), gp(grid, "CellPadding")
			local cwid, chei = udim(cell.X, w, scale), udim(cell.Y, h, scale)
			local ratio = component(grid, "UIAspectRatioConstraint")
			if ratio and gp(ratio, "AspectRatio") > 0 then chei = cwid / gp(ratio, "AspectRatio") end
			local gx, gy = udim(gap.X, w, scale), udim(gap.Y, h, scale)
			local most = gp(grid, "FillDirectionMaxCells")
			local per = if horizontal then (w + gx) / math.max(cwid + gx, 1) else (h + gy) / math.max(chei + gy, 1)
			per = math.max(1, math.floor(per))
			if most > 0 then per = math.min(per, most) end
			local n = #items
			local lines = math.ceil(n / per)
			local cols = horizontal and math.min(n, per) or lines
			local rows = horizontal and lines or math.min(n, per)
			local gw, gh = cols * cwid + (cols - 1) * gx, rows * chei + (rows - 1) * gy
			local ox, oy = aligned(halign, x, w, gw), aligned(valign, y, h, gh)
			for i, it in ipairs(items) do
				local a, b = (i - 1) % per, math.floor((i - 1) / per)
				local col, row = horizontal and a or b, horizontal and b or a
				it.w, it.h = cwid, chei
				it.x, it.y = ox + col * (cwid + gx), oy + row * (chei + gy)
			end
		end
	else
		for _, it in ipairs(items) do
			local p, anchor = gp(it.id, "Position"), gp(it.id, "AnchorPoint")
			local cell = GUI.forced[it.id] -- (a table's)
			if cell then
				it.x, it.y, it.w, it.h = cell[1], cell[2], cell[3], cell[4]
				continue
			end
			it.x = x + udim(p.X, w, scale) - anchor.X * it.w
			it.y = y + udim(p.Y, h, scale) - anchor.Y * it.h
		end
	end
	-- higher ZIndex in front, among siblings
	table.sort(items, function(a, b) if a.z ~= b.z then return a.z < b.z end return a.i < b.i end)
	for _, it in ipairs(items) do
		place(list, it.id, it.class, it.x, it.y, it.w, it.h, it.inner, ctx)
	end
end

-- where a world GUI is drawn: its canvas size, after telling the editor where it is (nil: unseen)
local FACES = {
	Right = { v3(1, 0, 0), v3(0, 1, 0) }, Left = { v3(-1, 0, 0), v3(0, 1, 0) }, Top = { v3(0, 1, 0), v3(0, 0, -1) },
	Bottom = { v3(0, -1, 0), v3(0, 0, 1) }, Back = { v3(0, 0, 1), v3(0, 1, 0) }, Front = { v3(0, 0, -1), v3(0, 1, 0) },
}
-- whether a flat quad (its corners) can be seen at all: not wholly behind the camera, or past one
-- edge of the screen, and at least a few pixels tall. Unseen world GUIs aren't laid out.
function GUI.seen_quad(corners, height)
	local cam, fwd, right, up, t, vw, vh = camera_view()
	local aspect = vw / vh
	local left, rightside, below, above, behind, nearest = 0, 0, 0, 0, 0, math.huge
	for _, c in ipairs(corners) do
		local rel = c - cam
		local depth = rel:Dot(fwd)
		if depth <= 0.05 then
			behind += 1
			continue
		end
		local x, y = rel:Dot(right) / (depth * t * aspect), rel:Dot(up) / (depth * t)
		if x < -1 then left += 1 end
		if x > 1 then rightside += 1 end
		if y < -1 then below += 1 end
		if y > 1 then above += 1 end
		nearest = math.min(nearest, depth)
	end
	local n = #corners
	if behind == n then return false end
	if behind > 0 then return true end -- partly behind the camera: kept, to be safe
	if left == n or rightside == n or below == n or above == n then return false end
	-- how tall it is on screen, at its nearest
	return height / (2 * t * nearest) * vh >= 3
end

local function world_space(id, class)
	local adornee = gp(id, "Adornee")
	local target = adornee and id_of(adornee) or N.parent(id)
	if not target or target == GAME or not N.exists(target) then return nil end
	local target_class = gclass(target)
	if class == "SurfaceGui" then
		if not is_a(target_class, "BasePart") then return nil end
		local cf, size = get_native(target, "CFrame"), get_native(target, "Size")
		if not cf or not size then return nil end
		local face = FACES[enum_name(gp(id, "Face"))] or FACES.Front
		local n, up = face[1], face[2]
		local right = up:Cross(n)
		local abs = function(v) return v3(math.abs(v.X), math.abs(v.Y), math.abs(v.Z)) end
		local width, height, depth = abs(right):Dot(size), abs(up):Dot(size), abs(n):Dot(size)
		local cw, ch
		if enum_name(gp(id, "SizingMode")) == "PixelsPerStud" then
			local pps = gp(id, "PixelsPerStud")
			cw, ch = width * pps, height * pps
		else
			local canvas = gp(id, "CanvasSize")
			cw, ch = canvas.X, canvas.Y
		end
		if cw <= 0 or ch <= 0 then return nil end
		local nw, uw, rw = cf:VectorToWorldSpace(n), cf:VectorToWorldSpace(up), cf:VectorToWorldSpace(right)
		local origin = cf.Position + nw * (depth / 2 + 0.02) + uw * (height / 2) - rw * (width / 2)
		local px, py = rw * (width / cw), uw * (-height / ch)
		-- only its front shows, within MaxDistance, when on screen
		local cx, cy, cz = N.camera()
		local cam = v3(cx, cy, cz)
		if (cam - origin):Dot(nw) <= 0 then return nil end
		local middle = origin + rw * (width / 2) - uw * (height / 2)
		if (cam - middle).Magnitude > gp(id, "MaxDistance") then return nil end
		local across, down = rw * width, uw * -height
		if not GUI.seen_quad({ origin, origin + across, origin + down, origin + across + down }, math.min(width, height)) then return nil end
		G("plane", origin.X, origin.Y, origin.Z, px.X, px.Y, px.Z, py.X, py.Y, py.Z, nw.X, nw.Y, nw.Z, target, cw, ch)
		world_maps[id] = { plane = true, origin = origin, px = px, py = py, n = nw }
		return cw, ch
	end
	-- BillboardGui: at a part, attachment or model, sized in studs (scale) and pixels (offset)
	local at
	if target_class == "Model" then
		local ok, pivot = pcall(methods.GetPivot, wrap(target))
		at = ok and pivot and pivot.Position
	else
		at = get_native(target, "Position")
	end
	if not at then return nil end
	local cam, fwd, right, up, t, vw, vh = camera_view()
	local so = gp(id, "StudsOffset")
	local anchor = at + gp(id, "StudsOffsetWorldSpace") + right * so.X + up * so.Y - fwd * so.Z
	local depth = (anchor - cam):Dot(fwd)
	if depth <= 0.1 or (anchor - cam).Magnitude > gp(id, "MaxDistance") then return nil end
	local pps = vh / (2 * t * depth)
	local size = gp(id, "Size")
	local w, h = size.X.Scale * pps + size.X.Offset, size.Y.Scale * pps + size.Y.Offset
	if w <= 0 or h <= 0 then return nil end
	local sizeoff = gp(id, "SizeOffset")
	-- its middle on screen: off it, it isn't drawn
	local rel = anchor - cam
	local cx, cy = vw / 2 + rel:Dot(right) * pps + sizeoff.X * w, vh / 2 - rel:Dot(up) * pps - sizeoff.Y * h
	if cx + w / 2 < 0 or cx - w / 2 > vw or cy + h / 2 < 0 or cy - h / 2 > vh or w < 1 or h < 1 then return nil end
	G("billboard", anchor.X, anchor.Y, anchor.Z, sizeoff.X * w, -sizeoff.Y * h, w, h, gp(id, "AlwaysOnTop"), target)
	world_maps[id] = { plane = false, x = cx - w / 2, y = cy - h / 2 }
	return w, h
end

-- the ScreenInsets that use the whole screen
GUI.WHOLE = { None = true, DeviceSafeInsets = true }
step_gui = function()
	kid_cache = {}
	G("begin")
	local roots = N.gui_roots()
	if #roots == 0 then
		gui_hits = {}
		return
	end
	local vw, vh = N.viewport()
	local screens, worlds = {}, {}
	for _, id in ipairs(roots) do
		if gp(id, "Enabled") ~= false then
			if gclass(id) == "ScreenGui" then table.insert(screens, id) else table.insert(worlds, id) end
		end
	end
	table.sort(screens, function(a, b)
		local da, db = gp(a, "DisplayOrder"), gp(b, "DisplayOrder")
		if da ~= db then return da < db end
		return a < b
	end)
	gui_hits = {}
	gui_scrolls = {}
	world_maps = {}
	order_seq = 0
	-- which GUIs something changed in: everything above each changed GUI object
	local changed = {}
	local function up(id)
		local depth = 0
		while id and not changed[id] and depth < 100 do
			changed[id] = true
			id = N.parent(id)
			depth += 1
		end
	end
	for id in pairs(GUI.touched) do
		if not GUI.moved[id] and N.exists(id) and GUI.kind(gclass(id)) then up(id) end
	end
	for id in pairs(GUI.moved) do
		if N.exists(id) then up(id) end
	end
	for id in pairs(HOOKS.listened) do
		if not GUI.heard[id] then
			GUI.heard[id] = true
			if N.exists(id) and GUI.kind(gclass(id)) then up(id) end
		end
	end
	GUI.touched, GUI.moved = {}, {}
	-- (letters are measured better once a font's been drawn)
	local fonts = N.fonts_known()
	if fonts ~= GUI.fonts then GUI.fonts, GUI.cache = fonts, {} end
	local cache = {}
	local function draw_root(id, w, h, screen)
		local top = 0
		if screen and not gp(id, "IgnoreGuiInset") and not GUI.WHOLE[enum_name(gp(id, "ScreenInsets"))] then
			top, h = GUI.TOP, h - GUI.TOP
		end
		local kept = GUI.cache[id]
		if kept and not changed[id] and kept.w == w and kept.h == h and kept.screen == screen then
			-- as it was: the same shapes, clickable in the same places
			cache[id] = kept
			for _, call in ipairs(kept.calls) do GUI.G(table.unpack(call, 1, call.n)) end
			for _, hit in ipairs(kept.hits) do table.insert(gui_hits, hit) end
			for _, f in ipairs(kept.scrolls) do table.insert(gui_scrolls, f) end
			gui_abs[id] = { 0, top, w, h, screen }
			return
		end
		local hits, scrolls = #gui_hits, #gui_scrolls
		GUI.recording = {}
		local list = {}
		local s = component(id, "UIScale")
		local scale = s and gp(s, "Scale") or 1
		gui_abs[id] = { 0, top, w, h, screen }
		lay_children(list, id, 0, top, w, h, { scale = scale, clip = nil, alpha = 1, screen = screen, root = id })
		if enum_name(gp(id, "ZIndexBehavior")) == "Global" then
			table.sort(list, function(a, b) if a.z ~= b.z then return a.z < b.z end return a.seq < b.seq end)
		end
		for _, e in ipairs(list) do
			GUI.tint = e.tint
			draw_object(e)
		end
		GUI.tint = nil
		cache[id] = { w = w, h = h, screen = screen, calls = GUI.recording,
			hits = table.move(gui_hits, hits + 1, #gui_hits, 1, {}), scrolls = table.move(gui_scrolls, scrolls + 1, #gui_scrolls, 1, {}) }
		GUI.recording = nil
	end
	for _, id in ipairs(worlds) do
		local w, h = world_space(id, gclass(id))
		if w then draw_root(id, w, h, false) end
	end
	G("screen")
	for _, id in ipairs(screens) do draw_root(id, vw, vh, true) end
	-- GUIs not drawn this frame (out of sight) keep theirs for when they're back
	for _, id in ipairs(worlds) do
		if not cache[id] and GUI.cache[id] and not changed[id] then cache[id] = GUI.cache[id] end
	end
	GUI.cache = cache
end

-- the topmost thing under the mouse that takes clicks
-- the mouse on a SurfaceGui or BillboardGui, in that GUI's own pixels (nil: not on it)
local function mouse_on(root, mx, my, cache)
	local map = world_maps[root]
	if not map then return mx, my end
	if cache[root] ~= nil then local c = cache[root] if c then return c[1], c[2] end return nil end
	local x, y
	if map.plane then
		local cam, dir = screen_ray(mx, my)
		local facing = dir:Dot(map.n)
		if facing < 0 then
			local t = (map.origin - cam):Dot(map.n) / facing
			if t > 0 then
				local d = cam + dir * t - map.origin
				x, y = d:Dot(map.px) / map.px:Dot(map.px), d:Dot(map.py) / map.py:Dot(map.py)
			end
		end
	else
		x, y = mx - map.x, my - map.y
	end
	cache[root] = x and { x, y } or false
	return x, y
end

-- whether a point is on something drawn (and not where it's clipped away)
local function on_it(it, x, y)
	local c = it.clip
	return x >= it.x and y >= it.y and x < it.x + it.w and y < it.y + it.h
		and (not c or x >= c[1] and y >= c[2] and x < c[1] + c[3] and y < c[2] + c[4])
end
-- the topmost thing there that takes clicks, and everything there that hears of the mouse
GUI.drags = {} -- what's dragged by a UIDragDetector in it
local function gui_under(mx, my)
	local under, cache = {}, {}
	for i = #gui_hits, 1, -1 do
		local hit = gui_hits[i]
		local x, y = mouse_on(hit.root, mx, my, cache)
		if x and on_it(hit, x, y) and N.exists(hit.id) then
			table.insert(under, hit.id)
			if not hit.soft then return hit.id, under end
		end
	end
	return nil, under
end

local BUTTONS = { { "MouseButton1", "Button1" }, { "MouseButton2", "Button2" } }
local gui_over, gui_downs = {}, {} -- what the mouse is on; button -> what it was pressed on: { top, under }
local gui_dragged = nil -- the ScrollingFrame being dragged: { its entry, the mouse and canvas then, by its bar }
local function scroll_to(f, y)
	local canvas, view = props[f.id].AbsoluteCanvasSize, props[f.id].AbsoluteWindowSize
	local p = gp(f.id, "CanvasPosition")
	y = math.clamp(y, 0, math.max(canvas.Y - view.Y, 0))
	if y ~= p.Y then
		GUI.moved[f.id] = true
		props[f.id].CanvasPosition = v2(p.X, y)
		changed(f.id, "CanvasPosition")
	end
end
gui_input = function()
	if #gui_hits == 0 and #gui_scrolls == 0 and #gui_over == 0 and not gui_pressed then
		gui_hovered = nil
		if HOOKS.clicked_gui and select(4, N.mouse()) then HOOKS.clicked_gui(nil) end
		N.gui_mouse(false)
		return
	end
	local mx, my, held, pressed, right, right_pressed, wheel = N.mouse()
	local over_scroll = nil
	for _, f in ipairs(gui_scrolls) do
		if on_it(f, mx, my) and N.exists(f.id) then over_scroll = f end
	end
	N.gui_mouse(over_scroll ~= nil)
	-- the mouse wheel scrolls the innermost ScrollingFrame under the mouse; its bar can be
	-- dragged, and a finger drags the list itself
	if over_scroll then
		local y = gp(over_scroll.id, "CanvasPosition").Y
		if wheel ~= 0 then scroll_to(over_scroll, y - wheel * 60) end
		local bar = mx >= over_scroll.x + over_scroll.w - math.max(gp(over_scroll.id, "ScrollBarThickness"), 6)
		if pressed and (bar or HOOKS.touching) then gui_dragged = { over_scroll, my, y, bar } end
	end
	if gui_dragged then
		local f, from, y, bar = table.unpack(gui_dragged)
		if not held or not N.exists(f.id) then gui_dragged = nil
		else scroll_to(f, y + if bar then (my - from) * props[f.id].AbsoluteCanvasSize.Y / f.h else from - my) end
	end
	local top, under = gui_under(mx, my)
	local inputs = HOOKS.inputs
	if top ~= gui_hovered then
		if gui_hovered then GUI.moved[gui_hovered] = true end
		if top then GUI.moved[top] = true end
		gui_hovered = top
	end
	for _, id in ipairs(gui_over) do
		if not table.find(under, id) and N.exists(id) then
			fire(id, "MouseLeave", mx, my)
			fire(id, "InputEnded", inputs.MouseMovement)
		end
	end
	for _, id in ipairs(under) do
		if not table.find(gui_over, id) then
			fire(id, "MouseEnter", mx, my)
			fire(id, "InputBegan", inputs.MouseMovement)
		end
		if HOOKS.mouse_moved then
			fire(id, "MouseMoved", mx, my)
			fire(id, "InputChanged", inputs.MouseMovement)
		end
		if wheel ~= 0 then
			fire(id, if wheel > 0 then "MouseWheelForward" else "MouseWheelBackward", mx, my)
			fire(id, "InputChanged", inputs.MouseWheel)
		end
	end
	gui_over = under
	for i, b in ipairs(BUTTONS) do
		local down, now_pressed = if i == 1 then held else right, if i == 1 then pressed else right_pressed
		local input = (HOOKS.touching and i == 1 and inputs.Touch) or inputs[b[1]] or input_object(b[1], "Unknown", down, v3(mx, my - GUI.TOP, 0))
		if now_pressed then
			if i == 1 then
				if HOOKS.clicked_gui then HOOKS.clicked_gui(top) end
				gui_pressed = top
				if top and HOOKS.pressed_gui then HOOKS.pressed_gui(top) end
			end
			if top then GUI.moved[top] = true end
			gui_downs[i] = { top, under }
			if top then fire(top, "Mouse" .. b[2] .. "Down", mx, my) end
			for _, id in ipairs(under) do fire(id, "InputBegan", input) end
		end
		local was = gui_downs[i]
		if was and not down then
			gui_downs[i] = nil
			if i == 1 then gui_pressed = nil end
			for _, id in ipairs(was[2]) do if N.exists(id) then fire(id, "InputEnded", input) end end
			local on = was[1]
			if on and N.exists(on) then
				GUI.moved[on] = true
				if on == top then
					fire(on, "Mouse" .. b[2] .. "Up", mx, my)
					GUI.click(on, b[2], input)
				end
			end
		end
	end
end
-- a button clicked: by the mouse, a finger, or a gamepad on what's selected
function GUI.click(id, button, input)
	fire(id, "Mouse" .. button .. "Click")
	if button == "Button1" then
		if BUTTON_CLASS[gclass(id)] then fire(id, "Activated", input, 1) end
		if HOOKS.touching then fire(id, "TouchTap", { v2(input.Position.X, input.Position.Y) }) end
	end
end
-- what can be clicked, for choosing with a gamepad: { id, x, y, w, h... } each
function GUI.hits() return gui_hits end
gui_mouse_taken = function() return gui_hovered ~= nil end

-- ---- what scripts read of a laid-out GUI ----
special.GuiObject = {
	get = function(id, key)
		if key == "AbsoluteSize" or key == "AbsolutePosition" then
			local a = gui_abs[id]
			if not a then
				if gclass(id) == "ScreenGui" then local w, h = N.viewport() return key == "AbsoluteSize" and v2(w, h - GUI.TOP) or v2(0, 0) end
				return v2(0, 0)
			end
			return key == "AbsoluteSize" and v2(a[3], a[4]) or v2(a[1], a[5] and a[2] - GUI.TOP or a[2])
		end
		if key == "AbsoluteRotation" then return 0 end
		if key == "TextBounds" then
			local at = gui_abs[id]
			local w, h = text_size(display_text(id, gclass(id)), gp(id, "TextSize"), gp(id, "TextWrapped") and at and at[3] > 0 and at[3], gp(id, "FontFace"))
			return v2(math.ceil(w), math.ceil(h * gp(id, "LineHeight")))
		end
		if key == "TextFits" then return true end
		if key == "ContentText" then return display_text(id, gclass(id)) end
		if key == "GuiState" then
			if gui_pressed == id then return Enum.GuiState.Press end
			if gui_hovered == id then return Enum.GuiState.Hover end
			return Enum.GuiState.Idle
		end
	end,
	set = function(id, key, v)
		if key == "Font" then
			lua_props(id).Font = v
			props[id].FontFace = Font.fromEnum(v)
			fire(id, "Changed", "Font")
			return true
		end
		if key == "AbsoluteSize" or key == "AbsolutePosition" or key == "TextBounds" then return true end
		return false
	end,
}
special.GuiBase2d = special.GuiObject
end
guis()

-- shared, legacy globals
shared = {}
version = function() return "0.0.0" end
-- settings() and UserSettings(): their services (UserGameSettings...) with Roblox's defaults
do
	local quiet = { Connect = function() return { Disconnect = function() end, Connected = false } end, Wait = function() end, Once = function() return { Disconnect = function() end } end }
	local function settings_object(name)
		return setmetatable({ Name = name }, { __index = function(_, k)
			if k == "GetService" or k == "GetFamily" or k == "FindFirstChild" then return function(_, n) return settings_object(n) end end
			if k == "GameSettings" or k == "UserGameSettings" or k == "Rendering" or k == "Physics" or k == "Network" then return settings_object(k) end
			if k == "GetCameraYInvertValue" then return function() return N.choice(k) end end
			if k == "GetTutorialState" then return function() return false end end
			if k == "GetPropertyChangedSignal" then return function() return quiet end end
			if k == "IsUserFeatureEnabled" or k == "InFullScreen" or k == "InStudioMode" then return function() return false end end
			if k == "Changed" or k == "FullscreenChanged" or k == "StudioModeChanged" then return quiet end
			if k == "SavedQualityLevel" then
				local level = N.choice(k)
				return if level > 0 then Enum.SavedQualitySetting["QualityLevel" .. level] else Enum.SavedQualitySetting.Automatic
			end
			if k == "MouseSensitivity" or k == "GamepadCameraSensitivity" or k == "MasterVolume" then return N.choice(k) end
			if type(k) == "string" and k:sub(1, 3) == "Get" then return function() return 0 end end
			return 0
		end })
	end
	settings = function() return settings_object("Settings") end
	UserSettings = function() return settings_object("UserSettings") end
end
FloatCurveKey = { new = function(time, value, interpolation)
	return setmetatable({ Time = time, Value = value, Interpolation = interpolation }, { __type = "FloatCurveKey" })
end }
stats = function() return game_service("Stats") end
-- ============================================================================================
-- require, script environments, starting scripts
-- ============================================================================================

do
local modules = {}
local loading = {}
local failed = {}
local script_env = getfenv and getfenv(1) or _G
-- what scripts get from Roblox's website by its number: the import puts it here
function HOOKS.from_roblox(id)
	local all = game_service("ServerStorage"):FindFirstChild("From Roblox")
	return all and all:FindFirstChild(tostring(id))
end
HOOKS.not_here = "this isn't in the project: import the place again, with your Roblox API key in Settings, to get it (it has to be yours, or free for everyone)"
service_methods("InsertService", {
	LoadAsset = function(_, id)
		if current_side == "client" then error("LoadAsset: only server scripts can, as on Roblox", 2) end
		local own = HOOKS.from_roblox(id)
		if not own then error("LoadAsset(" .. tostring(id) .. "): " .. HOOKS.not_here, 2) end
		local model = Instance.new("Model")
		model.Name = own.Name
		for _, kid in ipairs(own:GetChildren()) do kid:Clone().Parent = model end
		return model
	end,
})

function require(module)
	if type(module) == "number" then
		if current_side == "client" then error("require(" .. module .. "): only server scripts can require a module by its number, as on Roblox", 2) end
		local own = HOOKS.from_roblox(module)
		local found = own and (own:FindFirstChild("MainModule") or own:FindFirstChildOfClass("ModuleScript"))
		if not found then
			error("require(" .. module .. "): " .. (if own then "there's no ModuleScript in it" else HOOKS.not_here), 2)
		end
		module = found
	end
	local id = check(module, "require needs a ModuleScript")
	-- each side has its own copy of a module, as the server and a client do on Roblox
	local side = current_side
	modules[side] = modules[side] or {}
	loading[side] = loading[side] or {}
	failed[side] = failed[side] or {}
	local modules, loading, failed = modules[side], loading[side], failed[side]
	if modules[id] ~= nil then return if modules[id] == modules then nil else modules[id] end
	if failed[id] then error("Requested module experienced an error while loading", 2) end
	if loading[id] then error("Requested module was required recursively", 2) end
	local source, name = N.source(id)
	if not source and HOOKS.own_modules[N.name(id)] then
		modules[id] = HOOKS.own_modules[N.name(id)]()
		return modules[id]
	end
	if not source then error(tostring(N.name(id)) .. " has no code to run", 2) end
	loading[id] = true
	local chunk, err = loadstring(source, "=" .. name)
	if not chunk then
		loading[id] = nil
		error(err, 2)
	end
	setfenv(chunk, __make_env(id, side))
	local returned = table.pack(pcall(chunk))
	local ok, result = returned[1], returned[2]
	loading[id] = nil
	if not ok then
		failed[id] = true
		error(result, 2)
	end
	if returned.n ~= 2 then error("Module code did not return exactly one value", 2) end
	modules[id] = if result == nil then modules else result -- (a module of types alone returns nil)
	return result
end

function __make_env(id, side)
	return setmetatable({ script = wrap(id) }, { __index = script_env })
end
end

function __start_script(fn, id, side)
	local co = coroutine.create(fn)
	threads[co] = { name = N.name(id), side = side or "server", script = id }
	resume(co)
end

-- ============================================================================================
-- each frame
-- ============================================================================================

local players_ready = false

-- ---- teams ----
do
-- A player's Team is kept as a property (so it reaches every machine); TeamColor and Neutral
-- follow from it. Setting TeamColor picks the team of that colour, as on Roblox.
local function all_teams()
	local service = game_service("Teams")
	local out = {}
	if not service then return out end
	for _, child in ipairs(children_ids(rawget(service, "__id"))) do
		if class_of(child) == "Team" then table.insert(out, child) end
	end
	return out
end
function TEAMS.own_color(team)
	local saved = props[team] and props[team].TeamColor
	if saved == nil and seen[team] then saved = seen[team].TeamColor end
	if saved == nil then saved = decode(N.prop(team, "TeamColor", false)) end
	return saved
end
local function team_of(player)
	local t = props[player] and props[player].Team
	if t == nil and seen[player] then t = seen[player].Team end
	if t == nil then t = decode(N.prop(player, "Team", false)) end
	if t ~= nil and not N.exists(rawget(t, "__id")) then return nil end
	return t
end
function TEAMS.get(player, key)
	local team = team_of(player)
	if key == "Team" then return team end
	if key == "Neutral" then return team == nil end
	if team then return team.TeamColor end
	return BrickColor.new("White")
end
-- `set`: the property a script set (its Changed is fired by the setter)
local function put_team(player, team, set)
	local before = team_of(player)
	set_prop(player, "Team", team)
	if before ~= team then
		TEAMS.spawn(player, false)
		for _, key in ipairs({ "Team", "TeamColor", "Neutral" }) do
			if key ~= set then changed(player, key) end
		end
	end
end
function TEAMS.set(player, key, v)
	if key == "Team" then
		put_team(player, v and wrap(check(v, "Team must be a Team")) or nil, key)
	elseif key == "TeamColor" then
		local found
		for _, t in ipairs(all_teams()) do
			if TEAMS.own_color(t) == v then found = wrap(t) break end
		end
		put_team(player, found, key)
	elseif key == "Neutral" and v then
		put_team(player, nil, key)
	end
	-- (the Changed events are fired above, only when the team really changed)
	return "handled"
end
-- a new player goes on the AutoAssignable team with the fewest players, as on Roblox
function TEAMS.auto(player)
	if current_side == "client" or team_of(player) then return end
	local best, fewest
	for _, t in ipairs(all_teams()) do
		local auto = wrap(t).AutoAssignable
		if auto == nil or auto == true then
			local n = 0
			for _, p in ipairs(roster_order) do
				if p ~= player and roster[p] and not roster[p].leaving and team_of(p) == wrap(t) then n += 1 end
			end
			if not fewest or n < fewest then best, fewest = t, n end
		end
	end
	if best then put_team(player, wrap(best)) end
end
-- the spawns a player may use: enabled ones that are neutral or of their team's colour
function TEAMS.spawns(player)
	local team = team_of(player)
	local colour = team and tostring(team.TeamColor)
	local out = {}
	local function walk(id)
		for _, child in ipairs(children_ids(id)) do
			if class_of(child) == "SpawnLocation" then
				local s = wrap(child)
				if s.Enabled ~= false and (s.Neutral ~= false or (colour and tostring(s.TeamColor) == colour)) then
					table.insert(out, child)
				end
			end
			walk(child)
		end
	end
	walk(rawget(workspace, "__id"))
	return out
end
-- on the server, a new player (or one whose team changed) starts on one of their spawns
function TEAMS.spawn(player, now)
	if current_side == "client" then return end
	if props[player] and props[player].RespawnLocation then return end
	local spawns = TEAMS.spawns(player)
	if #spawns == 0 then return end
	local at = spawns[math.random(1, #spawns)]
	N.set_spawn(player, at)
	if now then
		local e = roster[player]
		local root = e and e.root
		if root then
			local cf = get_native(at, "CFrame") * CFrame.new(0, wrap(at).Size.Y / 2 + 3, 0)
			set_native(root, "CFrame", CFrame.new(cf.Position))
		end
	end
end
function methods:GetPlayers()
	local id = check(self)
	if class_of(id) == "Team" then
		local out = {}
		for _, p in ipairs(roster_order) do
			if roster[p] and not roster[p].leaving and team_of(p) == self then table.insert(out, wrap(p)) end
		end
		return out
	end
	know_players()
	local list = {}
	for _, p in ipairs(roster_order) do
		if announced[p] then table.insert(list, wrap(p)) end
	end
	return list
end
end

-- players who joined since last frame get PlayerAdded and CharacterAdded; those who left, PlayerRemoving
local function players_changed()
	know_players()
	for _, id in ipairs(roster_order) do
		if not announced[id] and not roster[id].leaving then
			announced[id] = true
			roster[id].announced_at = roster_frame
			TEAMS.auto(id)
			TEAMS.spawn(id, true)
			TEAMS.fresh_backpack(roster[id])
			HOOKS.run(HOOKS.spawned, roster[id], true)
			fire(players_id, "PlayerAdded", wrap(id))
			fire(id, "CharacterAdded", character(roster[id]))
			changed(id, "Character")
		end
	end
	-- (a leaving player is still there while their PlayerRemoving runs, as on Roblox)
	for id in pairs(announced) do
		if not roster[id] or roster[id].leaving then
			announced[id] = nil
			if players_id then fire(players_id, "PlayerRemoving", wrap(id)) end
		end
	end
end

-- ProximityPrompts. A client shows the ones near its player (within MaxActivationDistance, in
-- sight if RequiresLineOfSight, one per key unless Exclusivity says otherwise), with Roblox's
-- default look unless Style is Custom: a BillboardGui in PlayerGui with the key, ActionText,
-- ObjectText and, while the key is held, how long is left of HoldDuration. Holding the key
-- fires PromptButtonHoldBegan, then Triggered once HoldDuration has passed; letting go fires
-- PromptButtonHoldEnded and TriggerEnded. Each fires on the prompt and on
-- ProximityPromptService, here and on the server (which has no keyboard: as a message).
local PROMPT = { list = {}, frame = -1000, state = {} }
-- what can happen to a prompt: its event, and ProximityPromptService's
PROMPT.events = {
	hold_began = { "PromptButtonHoldBegan", "PromptButtonHoldBegan" }, hold_ended = { "PromptButtonHoldEnded", "PromptButtonHoldEnded" },
	triggered = { "Triggered", "PromptTriggered" }, trigger_ended = { "TriggerEnded", "PromptTriggerEnded" },
	shown = { "PromptShown", "PromptShown" }, hidden = { "PromptHidden", "PromptHidden" },
}
function PROMPT.happened(id, what, ...)
	local names = PROMPT.events[what]
	if not names then return end
	fire(id, names[1], ...)
	fire(rawget(game_service("ProximityPromptService"), "__id"), names[2], wrap(id), ...)
end
local function step_prompts(dt)
	if only_side == "server" then return end
	know_players()
	local alive = me and (N.humanoid_get(me.humanoid, "Health") or 0) > 0
	-- the prompts there are, looked for again now and then (they're rarely made or removed)
	if roster_frame - PROMPT.frame >= 30 then
		PROMPT.frame = roster_frame
		PROMPT.list = N.instances_of("ProximityPrompt")
	end
	local player = me and wrap(me.player)
	local function did(id, action)
		PROMPT.happened(id, action, player)
		if only_side == "client" then N.net_send(id, "server", me.player, "prompt", 0, net_encode(action)) end
	end
	-- which could show: (id, distance, key)
	local here = alive and get_native(me.root, "Position")
	local cx, cy, cz = N.camera()
	local camera = v3(cx, cy, cz)
	local near = {}
	if here and game_service("ProximityPromptService").Enabled ~= false then
		for _, id in ipairs(PROMPT.list) do
			if N.exists(id) then
				local prompt = wrap(id)
				local parent = N.parent(id)
				local at
				if parent and parent ~= GAME then
					local pc = class_of(parent)
					if pc == "Attachment" or is_a(pc, "BasePart") then
						at = get_native(parent, "Position")
					elseif pc == "Model" then
						local ok, pivot = pcall(methods.GetPivot, wrap(parent))
						at = ok and pivot and pivot.Position
					end
				end
				local d = at and (at - here).Magnitude
				if d and prompt.Enabled ~= false and d <= (prompt.MaxActivationDistance or 10) then
					local seen = true
					if prompt.RequiresLineOfSight ~= false then
						-- in sight of the camera or the character's head (a camera inside a wall
						-- doesn't hide everything)
						local part = class_of(parent) == "Attachment" and N.parent(parent) or parent
						local params = RaycastParams.new()
						params.FilterType = Enum.RaycastFilterType.Exclude
						params.FilterDescendantsInstances = { wrap(me.character) }
						local function clear(from)
							local hit = methods.Raycast(workspace, from, at - from, params)
							return not (hit and hit.Instance and rawget(hit.Instance, "__id") ~= part
								and (at - from).Magnitude - (hit.Position - from).Magnitude > 0.5)
						end
						seen = clear(camera) or clear(here + v3(0, 1.5, 0))
					end
					if seen then
						table.insert(near, { id = id, d = d, key = enum_name(prompt.KeyboardKeyCode or Enum.KeyCode.E), ex = enum_name(prompt.Exclusivity or "OnePerButton") })
					end
				end
			end
		end
	end
	table.sort(near, function(a, b) return a.d < b.d end)
	local show, keys, one = {}, {}, false
	for _, n in ipairs(near) do
		if n.ex == "AlwaysShow" then
			show[n.id] = n
		elseif n.ex == "OneGlobally" then
			if not one then one = true show[n.id] = n end
		elseif not keys[n.key] then
			keys[n.key] = true
			show[n.id] = n
		end
	end
	-- the default look
	local function ui(id, st)
		local prompt = wrap(id)
		if enum_name(prompt.Style or "Default") == "Custom" then
			if st.gui then st.gui:Destroy() st.gui = nil end
			return
		end
		local action, object = tostring(prompt.ActionText or ""), tostring(prompt.ObjectText or "")
		local key = st.key == "Return" and "Enter" or st.key:gsub("^Left", ""):gsub("^Right", "")
		local keyw = math.max(40, 14 + #key * 11)
		local w = keyw + 26 + math.max(#action * 10, #object * 8, 40)
		local h = 64
		local gui = st.gui
		if not gui or not gui.Parent then
			local pg = player and player:FindFirstChildOfClass("PlayerGui")
			if not pg then return end
			local white, round = Color3.new(1, 1, 1), UDim.new(0, 10)
			gui = make("BillboardGui", nil, { Name = "ProximityPrompt", AlwaysOnTop = true, LightInfluence = 0, ResetOnSpawn = false, Active = true })
			local bg = make("Frame", gui, { Name = "Background", Size = UDim2.fromScale(1, 1), BorderSizePixel = 0,
				BackgroundColor3 = Color3.fromRGB(18, 18, 21), BackgroundTransparency = 0.25 })
			make("UICorner", bg, { CornerRadius = round })
			local box = make("Frame", bg, { Name = "Key", Position = UDim2.fromOffset(10, 12), BorderSizePixel = 0, BackgroundColor3 = Color3.fromRGB(245, 245, 245) })
			make("UICorner", box, { CornerRadius = round })
			make("TextLabel", box, { Name = "KeyLabel", Size = UDim2.fromScale(1, 1), BackgroundTransparency = 1,
				Font = Enum.Font.GothamBold, TextSize = 20, TextColor3 = Color3.fromRGB(20, 20, 20) })
			make("Frame", bg, { Name = "Progress", Position = UDim2.new(0, 10, 1, -8), Size = UDim2.fromOffset(0, 3), BorderSizePixel = 0, BackgroundColor3 = white })
			local left = Enum.TextXAlignment.Left
			make("TextLabel", bg, { Name = "ActionText", BackgroundTransparency = 1, TextXAlignment = left,
				Font = Enum.Font.GothamMedium, TextSize = 19, TextColor3 = white })
			make("TextLabel", bg, { Name = "ObjectText", BackgroundTransparency = 1, TextXAlignment = left,
				Font = Enum.Font.Gotham, TextSize = 14, TextColor3 = Color3.fromRGB(190, 190, 190) })
			gui.Parent = pg
			st.gui = gui
			st.drawn = nil
		end
		local looks = action .. "\0" .. object .. "\0" .. key .. "\0" .. tostring(prompt.UIOffset)
		if st.drawn ~= looks then
			st.drawn = looks
			local parent = N.parent(id)
			gui.Adornee = parent and wrap(parent) or nil
			gui.Size = UDim2.fromOffset(w, h)
			local off = prompt.UIOffset
			if typeof(off) == "Vector2" then gui.SizeOffset = Vector2.new(off.X / w, -off.Y / h) end
			local bg = gui.Background
			bg.Key.Size = UDim2.fromOffset(keyw, 40)
			bg.Key.KeyLabel.Text = key
			local tx = 10 + keyw + 12
			bg.ActionText.Text = action
			bg.ObjectText.Text = object
			bg.ObjectText.Visible = object ~= ""
			bg.ObjectText.Position = UDim2.fromOffset(tx, 10)
			bg.ObjectText.Size = UDim2.fromOffset(w - tx - 8, 18)
			bg.ActionText.Position = UDim2.fromOffset(tx, if object ~= "" then 28 else 19)
			bg.ActionText.Size = UDim2.fromOffset(w - tx - 8, 26)
		end
		local hold = prompt.HoldDuration or 0
		local done = (st.holding and hold > 0) and math.min(st.held / hold, 1) or 0
		local want = math.floor(done * keyw + 0.5)
		if st.bar ~= want then
			st.bar = want
			gui.Background.Progress.Size = UDim2.fromOffset(want, 3)
		end
	end
	local function let_go(id, st)
		if st.holding then
			st.holding = false
			if (wrap(id).HoldDuration or 0) > 0 then
				did(id, "hold_ended")
			end
			if st.triggered then
				st.triggered = false
				did(id, "trigger_ended")
			end
		end
	end
	-- shown and hidden
	for id, st in pairs(PROMPT.state) do
		if not show[id] then
			let_go(id, st)
			if st.gui then st.gui:Destroy() end
			PROMPT.state[id] = nil
			if N.exists(id) then PROMPT.happened(id, "hidden") end
		end
	end
	for id, n in pairs(show) do
		local st = PROMPT.state[id]
		if not st then
			st = { held = 0, key = n.key }
			PROMPT.state[id] = st
			PROMPT.happened(id, "shown", Enum.ProximityPromptInputType.Keyboard)
		end
		st.key = n.key
		-- the key
		local down, pressed = N.key(engine_key(n.key))
		if gui_focused then down, pressed = false, false end
		local prompt = wrap(id)
		local hold = prompt.HoldDuration or 0
		if pressed and not st.holding then
			st.holding, st.held, st.triggered = true, 0, false
			if hold > 0 then
				did(id, "hold_began")
			end
		end
		if st.holding then
			if not down and not pressed then
				let_go(id, st)
			else
				st.held += dt or 0
				if not st.triggered and st.held >= hold then
					st.triggered = true
					did(id, "triggered")
				end
			end
		end
		if PROMPT.state[id] then ui(id, st) end
	end
end

-- ---- tools ----
-- A Tool in a character is held (in the right hand: its Handle at the grip), one in the Backpack
-- isn't. Keys 1-9 and the hotbar equip one; that's done by the server (it owns the tool) and
-- reaches everyone like any other change. Equipped and Unequipped fire wherever the tool's
-- parent is seen to change; Activated fires on the client, and on the server through a message.
do
	local held = {}       -- character id -> the tool it holds
	local slots = {}      -- this machine's hotbar: tool ids in the order they came
	local bar             -- its ScreenGui
	local bar_slots = {}  -- and its buttons
	local pressed_on      -- the tool the left button went down with
	local KEY_CHARS = { Space = " ", Return = "\r", Tab = "\t", Backspace = "\b", LeftShift = "0", RightShift = "/", LeftControl = "2", RightControl = "1", LeftAlt = "4", RightAlt = "3" }

	local function tool_in(model) return child_of_class(model, "Tool") end
	local function backpack_of(player) return child_of_class(player, "Backpack") end
	-- the tool's parts, kept where they are against its Handle, go to the right hand
	local function grip(tool, e)
		local w = wrap(tool)
		local handle = w:FindFirstChild("Handle")
		if not handle or not handle:IsA("BasePart") then return end
		local arm = wrap(e.character):FindFirstChild("Right Arm") or wrap(e.character):FindFirstChild("RightHand")
		local root = wrap(e.character):FindFirstChild("HumanoidRootPart")
		local hand
		if root then
			-- the right arm held out in front, as the figure holds it while it has a tool
			hand = get_native(rawget(root, "__id"), "CFrame") * CFrame.new(1.5, 0.9, -0.9) * CFrame.Angles(math.pi / 2, 0, 0)
		elseif arm then
			hand = get_native(rawget(arm, "__id"), "CFrame")
		else
			return
		end
		local target = hand * CFrame.new(0, -1, 0, 1, 0, 0, 0, 0, 1, 0, -1, 0) * (w.Grip or CFrame.new()):Inverse()
		local was = get_native(rawget(handle, "__id"), "CFrame")
		local move = target * was:Inverse()
		for _, part in ipairs(w:GetDescendants()) do
			if part:IsA("BasePart") then
				local id = rawget(part, "__id")
				set_native(id, "CFrame", move * get_native(id, "CFrame"))
				set_native(id, "CanCollide", false)
			end
		end
		-- (what holds it there, as on Roblox: the tool goes where animations put the arm)
		if arm then
			local old = arm:FindFirstChild("RightGrip")
			if old then old:Destroy() end
			make("Weld", arm, { Name = "RightGrip", Part0 = arm, Part1 = handle, C0 = CFrame.new(0, if arm.Name == "RightHand" then -0.15 else -1, 0, 1, 0, 0, 0, 0, 1, 0, -1, 0), C1 = w.Grip or CFrame.new() })
		end
	end

	-- a new character starts with what's in the StarterPack (and StarterGear), as on Roblox:
	-- the tools held before go
	function TEAMS.fresh_backpack(e)
		if only_side == "client" or not e then return end
		local backpack = backpack_of(e.player)
		if not backpack then return end
		for _, t in ipairs(children_ids(backpack)) do
			if class_of(t) == "Tool" or class_of(t) == "HopperBin" then wrap(t):Destroy() end
		end
		local holding = e.character and N.exists(e.character) and tool_in(e.character)
		if holding then wrap(holding):Destroy() end
		local function give(from)
			if not from then return end
			for _, t in ipairs(children_ids(from)) do
				if class_of(t) == "Tool" or class_of(t) == "HopperBin" then wrap(t):Clone().Parent = wrap(backpack) end
			end
		end
		give(rawget(game_service("StarterPack"), "__id"))
		for _, g in ipairs(children_ids(e.player)) do
			if class_of(g) == "StarterGear" then give(g) end
		end
	end

	-- the server equips: `tool` (or nothing) into the character
	function TEAMS.equip(e, tool)
		local current = tool_in(e.character)
		if current == tool then return end
		local backpack = backpack_of(e.player)
		if current and backpack then wrap(current).Parent = wrap(backpack) end
		local arm = wrap(e.character):FindFirstChild("Right Arm") or wrap(e.character):FindFirstChild("RightHand")
		local held = arm and arm:FindFirstChild("RightGrip")
		if held then held:Destroy() end
		if tool then
			wrap(tool).Parent = wrap(e.character)
			grip(tool, e)
		end
	end
	local function ask(tool, action)
		know_players()
		if not me then return end
		if only_side == "client" then
			N.net_send(tool or me.player, "server", me.player, "tool", 0, net_encode(action))
		elseif action == "equip" then
			TEAMS.equip(me, tool)
		elseif action == "unequip" then
			TEAMS.equip(me, nil)
		end
	end
	-- a message from a client: equip, unequip, activate or deactivate
	function TEAMS.tool_message(m, action)
		local e = roster[m.player]
		if not e then return end
		local tool = m.remote
		if action == "unequip" then TEAMS.equip(e, nil) return end
		if class_of(tool) ~= "Tool" then return end
		local parent = N.parent(tool)
		if action == "equip" then
			-- only a tool of theirs
			if parent == backpack_of(e.player) or parent == e.character then TEAMS.equip(e, tool) end
		elseif parent == e.character then
			fire(tool, action == "activate" and "Activated" or "Deactivated")
		end
	end
	function methods:EquipTool(tool)
		local e = player_entry(N.parent(check(self)))
		if not e or not tool then return end
		if current_side == "client" and only_side == "client" then ask(rawget(tool, "__id"), "equip") return end
		TEAMS.equip(e, rawget(tool, "__id"))
	end
	function methods:UnequipTools()
		local e = player_entry(N.parent(check(self)))
		if not e then return end
		if current_side == "client" and only_side == "client" then ask(nil, "unequip") return end
		TEAMS.equip(e, nil)
	end

	-- the hotbar: a slot per tool, its number and name; the held one lit
	local function draw_bar(list, holding)
		local gui = me and backpack_of(me.player) and wrap(me.player):FindFirstChild("PlayerGui")
		if not gui then return end
		if HOOKS.hidden.Backpack then list = {} end
		if not bar or not N.exists(rawget(bar, "__id")) then
			bar = make("ScreenGui", gui, { Name = "MobiusBackpack", ResetOnSpawn = false, DisplayOrder = 5 })
			bar_slots = {}
		end
		local slotsw = bar_slots
		local n = #list
		for i = 1, math.max(n, #slotsw) do
			local f = slotsw[i]
			if i <= n then
				if not f then
					f = make("TextButton", bar, { Size = UDim2.fromOffset(60, 60), AnchorPoint = Vector2.new(0.5, 1), BorderSizePixel = 0,
						TextColor3 = Color3.new(1, 1, 1), TextScaled = true, TextWrapped = true, Font = Enum.Font.SourceSansBold })
					make("TextLabel", f, { Name = "Number", BackgroundTransparency = 1, Size = UDim2.fromOffset(16, 16), Position = UDim2.fromOffset(3, 1),
						TextColor3 = Color3.new(1, 1, 1), TextSize = 14, Font = Enum.Font.SourceSansBold })
					f.MouseButton1Click:Connect(function()
						local t = slots[i]
						if t then ask(t, t == held[me and me.character] and "unequip" or "equip") end
					end)
					slotsw[i] = f
				end
				local tool = list[i]
				f.Visible = true
				f.Position = UDim2.new(0.5, (i - (n + 1) / 2) * 66, 1, -8)
				f.Text = N.name(tool)
				f.BackgroundTransparency = tool == holding and 0.1 or 0.45
				f.BackgroundColor3 = tool == holding and Color3.fromRGB(90, 140, 220) or Color3.fromRGB(30, 30, 30)
				f.Number.Text = tostring(i)
			elseif f then
				f.Visible = false
			end
		end
	end

	-- each frame: who holds what (Equipped/Unequipped), then this machine's keys, clicks and bar
	function TEAMS.step_tools()
		know_players()
		for _, id in ipairs(roster_order) do
			local e = roster[id]
			if e and e.character and not e.leaving then
				local now_held = N.exists(e.character) and tool_in(e.character) or nil
				local before = held[e.character]
				if now_held ~= before then
					held[e.character] = now_held
					if e.mine then N.set_holding(e.player, now_held ~= nil) end
					local mine = e.mine and only_side ~= "server"
					if before and N.exists(before) then fire(before, "Unequipped") end
					if now_held then
						fire(now_held, "Equipped", mine and methods.GetMouse(wrap(e.player)) or nil)
					end
				end
			end
		end
		if only_side == "server" then return end
		know_players()
		if not me then return end
		local holding = held[me.character]
		-- the hotbar's tools: the ones kept so far, then new ones
		local backpack = backpack_of(me.player)
		local have = {}
		if backpack then for _, t in ipairs(children_ids(backpack)) do if class_of(t) == "Tool" then have[t] = true end end end
		if holding then have[holding] = true end
		local list = {}
		for _, t in ipairs(slots) do if have[t] then table.insert(list, t) have[t] = nil end end
		if backpack then for _, t in ipairs(children_ids(backpack)) do if have[t] then table.insert(list, t) have[t] = nil end end end
		if holding and have[holding] then table.insert(list, holding) end
		slots = list
		local dead = (N.humanoid_get(me.humanoid, "Health") or 0) <= 0
		local typing = gui_focused
		if not dead and not typing then
			for i, name in ipairs({ "One", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight", "Nine" }) do
				local _, down = N.key(engine_key(name))
				if down and slots[i] then
					ask(slots[i], slots[i] == holding and "unequip" or "equip")
				end
			end
		end
		draw_bar(slots, holding)

		-- the mouse's events (once a script has asked for it)
		local mouse = TEAMS.mouse
		local x, y, left, _, right = N.mouse()
		local was = TEAMS.mouse_was or {}
		TEAMS.mouse_was = { x = x, y = y, left = left, right = right }
		local over_gui = gui_mouse_taken()
		if mouse then
			if x ~= was.x or y ~= was.y then mouse.Move:Fire() end
			if left ~= (was.left or false) and (not left or not over_gui) then
				if left then mouse.Button1Down:Fire() else mouse.Button1Up:Fire() end
			end
			if right ~= (was.right or false) and (not right or not over_gui) then
				if right then mouse.Button2Down:Fire() else mouse.Button2Up:Fire() end
			end
			if not typing then
				for _, name in ipairs(KEYS) do
					local key_held, key_down = N.key(engine_key(name))
					local char = KEY_CHARS[name] or DIGITS[name] or (#name == 1 and name:lower())
					if char then
						local up_key = TEAMS.keys_was and TEAMS.keys_was[name] and not key_held
						if key_down then mouse.KeyDown:Fire(char) end
						if up_key then mouse.KeyUp:Fire(char) end
					end
					TEAMS.keys_was = TEAMS.keys_was or {}
					TEAMS.keys_was[name] = key_held
				end
			end
		end
		-- the held tool's Activated: the left button, not on a GUI
		if left and not (was.left or false) and not over_gui and holding and not dead then
			pressed_on = holding
			fire(holding, "Activated")
			if only_side == "client" then N.net_send(holding, "server", me.player, "tool", 0, net_encode("activate")) end
		elseif not left and (was.left or false) and pressed_on then
			if N.exists(pressed_on) then
				fire(pressed_on, "Deactivated")
				if only_side == "client" then N.net_send(pressed_on, "server", me.player, "tool", 0, net_encode("deactivate")) end
			end
			pressed_on = nil
		end
	end
end

-- remote calls sent last frame arrive (see net.rs); an invoke waits until its remote has a callback
local net_later = {}
local function deliver(m)
	local remote = m.remote
	if not N.exists(remote) then return end
	local args = net_decode(m.args)
	local own = string.sub(m.kind, 1, 1) == "+" and HOOKS.messages[string.sub(m.kind, 2)]
	if own then
		own(remote, roster[m.player], table.unpack(args, 1, args.n))
	elseif m.kind == "prompt" then
		-- what a player's client did with a prompt (an old client sent nothing: triggered)
		PROMPT.happened(remote, args[1] or "triggered", wrap(m.player))
	elseif m.kind == "tool" then
		TEAMS.tool_message(m, args[1])
	elseif m.kind == "event" then
		if m.to == "server" then
			fire(remote, "OnServerEvent", wrap(m.player), table.unpack(args, 1, args.n))
		else
			fire(remote, "OnClientEvent", table.unpack(args, 1, args.n))
		end
	elseif m.kind == "invoke" then
		local key = m.to == "server" and "OnServerInvoke" or "OnClientInvoke"
		local f = props[remote] and props[remote][key]
		if not f then
			table.insert(net_later, m)
			return
		end
		local back = m.to == "server" and "client" or "server"
		local was = current_side
		current_side = m.to
		spawn_fn(function()
			local results
			if m.to == "server" then
				results = table.pack(pcall(f, wrap(m.player), table.unpack(args, 1, args.n)))
			else
				results = table.pack(pcall(f, table.unpack(args, 1, args.n)))
			end
			N.net_send(remote, back, m.player, "reply", m.call, net_encode(table.unpack(results, 1, results.n)))
		end, N.name(remote))
		current_side = was
	elseif m.kind == "reply" then
		local co = net_calls[m.call]
		net_calls[m.call] = nil
		if co then resume(co, args) end
	end
end
local function deliver_messages()
	local waiting = net_later
	net_later = {}
	for _, m in ipairs(waiting) do deliver(m) end
	for _, m in ipairs(N.net_take()) do deliver(m) end
end

-- The server changed things in this (client's) world (see host.rs): what was read of them is out
-- of date, and scripts hear about it the way they would of their own changes. Each change:
-- { id, added, gone, parent (where it was, when it moved or went), props, attributes }.
function __replicated(list)
	for _, r in ipairs(list) do
		seen[r.id], attributes[r.id], gui_missing[r.id] = nil, nil, nil
		GUI.moved[r.id] = true
		if r.parent then GUI.moved[r.parent] = true end
	end
	for _, r in ipairs(list) do
		local id = r.id
		if r.gone then
			HOOKS.moved(wrap(id), r.parent and N.exists(r.parent) and r.parent or nil, nil)
			local list = signals[id]
			signals[id], props[id] = nil, nil
			if list and list.AncestryChanged then list.AncestryChanged:Fire(wrap(id), nil) end
		else
			if r.added or r.moved then
				HOOKS.moved(wrap(id), r.moved and r.parent and N.exists(r.parent) and r.parent or nil, N.parent(id), true)
			end
			if r.props then
				local value_object = is_a(class_of(id), "ValueBase")
				for _, name in ipairs(r.props) do
					if value_object and name == "Value" then
						local v = wrap(id).Value
						fire(id, "Changed", v)
						fire(id, "Changed:Value", v)
					else
						changed(id, name)
					end
				end
			end
			if r.attributes then
				for _, name in ipairs(r.attributes) do
					fire(id, "AttributeChanged", name)
					fire(id, "Attribute:" .. name)
				end
			end
		end
	end
end

function __step(dt, t, began, ended, events)
	now = t
	roster_frame += 1
	if not players_ready then
		if only_side == "client" and not N.player() then return end -- the server hasn't made us yet
		players_ready = true
		player_joined_yet = true
		-- sounds the place starts with play on the server (and are heard through it)
		if only_side ~= "client" then start_playing_sounds() end
	end
	players_changed()
	step_sounds()
	deliver_messages()
	__step_shop()

	-- the character died or came back
	for _, e in ipairs(events) do
		local who = roster[e.player]
		if who and e.event == "died" then
			fire(who.humanoid, "HealthChanged", 0)
			fire(who.humanoid, "Died")
		elseif who and (e.event == "seated" or e.event == "unseated") then
			local seat = wrap(e.seat)
			local sitting = e.event == "seated"
			if not sitting and only_side ~= "client" then
				local weld = seat and seat:FindFirstChild("SeatWeld")
				if weld then weld:Destroy() end
			end
			fire(who.humanoid, "Seated", sitting, sitting and seat or nil)
			changed(who.humanoid, "Sit")
			changed(who.humanoid, "SeatPart")
			if seat then
				changed(e.seat, "Occupant")
			end
		elseif who and e.event == "spawned" and who.announced_at ~= roster_frame then
			-- (a player's first spawn is their joining, announced above)
			fire(who.humanoid, "HealthChanged", N.humanoid_get(who.humanoid, "Health"))
			TEAMS.fresh_backpack(who)
			HOOKS.run(HOOKS.spawned, who, false)
			fire(who.player, "CharacterAdded", character(who))
			changed(who.player, "Character")
		end
	end

	-- touches
	for _, pair in ipairs(began) do
		fire(pair[1], "Touched", wrap(pair[2]))
	end
	for _, pair in ipairs(ended) do
		fire(pair[1], "TouchEnded", wrap(pair[2]))
	end

	-- input and GUIs are the client's (a server only sees ProximityPrompts used)
	if only_side ~= "server" then
		local me = roster[know_player()]
		if me then special.Humanoid.step(me.humanoid) end
		HOOKS.input()
		gui_input()
	end
	step_prompts(dt)
	TEAMS.step_tools()
	HOOKS.run(HOOKS.step, dt)

	-- what comes before physics; the rest is in __render, after it
	local rs = rawget(run_service, "__id")
	fire(rs, "Stepped", t, dt)
	fire(rs, "PreSimulation", dt)
	step_tweens(dt)
end
-- The frame's second half, once physics has moved things: scripts that place the camera by a car
-- (RenderStepped) must see where it is in this picture. Before physics, they saw where it was a
-- frame ago, and as frames aren't equally long, it shook.
function __render(dt)
	if not players_ready then return end
	local rs = rawget(run_service, "__id")
	fire(rs, "Heartbeat", dt)
	fire(rs, "PostSimulation", dt)
	for _, priority in ipairs(table.clone(props.__render_order or {})) do
		fire(rs, "RenderStep" .. priority, dt)
		N.camera_refresh()
	end
	fire(rs, "RenderStepped", dt)
	fire(rs, "PreRender", dt)

	local due = {}
	local i = 1
	while i <= #sleeping do
		local s = sleeping[i]
		if s.wake <= now then
			table.insert(due, s)
			table.remove(sleeping, i)
		else
			i += 1
		end
	end
	for _, s in ipairs(due) do resume(s.co, now - s.start) end

	local queue = deferred
	deferred = {}
	for _, d in ipairs(queue) do resume(d.co, table.unpack(d.args, 1, d.args.n)) end

	HOOKS.run(HOOKS.render, dt)
	if only_side ~= "server" then
		N.camera_refresh()
		step_gui()
	end
end

-- for Python and Rust scripts, which reach all of the above through these (see bridge.rs)
__bridge = {
	get = function(t, key)
		local v = t[key]
		if type(v) == "function" and getmetatable(t) then return function(...) return v(t, ...) end end
		return v
	end,
	set = function(t, key, v) t[key] = v end,
	instance = wrap,
	object = function(v) return typeof(v) == "Instance" and rawget(v, "__id") or nil end,
	operate = function(op, a, b)
		if op == "+" then return a + b end
		if op == "-" then if b == nil then return -a end return a - b end
		if op == "*" then return a * b end
		if op == "/" then return a / b end
		if op == "<" then return a < b end
		return #a
	end,
}
-- Python and Rust can't wait in the middle of a function as Luau can: this runs something that
-- waits (WaitForChild, InvokeServer...) and then calls `after` with what it gave back
function task.after(after, fn, ...)
	return spawn_fn(function(...) after(fn(...)) end, nil, ...)
end

-- what the files in rbx/ build on (see HOOKS)
return {
	N = N, HOOKS = HOOKS, GUI = GUI, TEAMS = TEAMS, NATIVE = NATIVE, PROMPT = PROMPT, KEYS = KEYS, DIGITS = DIGITS,
	methods = methods, special = special, props = props, seen = seen, EVENTS = EVENTS, PROP_DEFAULTS = PROP_DEFAULTS, class_parents = class_parents,
	wrap = wrap, check = check, id_of = id_of, class_of = class_of, is_a = is_a, children_ids = children_ids, child_of_class = child_of_class,
	fire = fire, changed = changed, get_signal = get_signal, new_signal = new_signal, get_native = get_native, set_native = set_native,
	service_methods = service_methods, set_prop = set_prop, lua_props = lua_props, encode = encode, decode = decode, net_value = net_value, net_unvalue = net_unvalue,
	enum_name = enum_name, make = make, spawn = spawn_fn, engine_key = engine_key, input_object = input_object, player_entry = player_entry,
	humanoid_state = humanoid_state, health_changed = health_changed, ease = ease, lerp_value = lerp_value,
	-- (these change as the game runs)
	now = function() return now end,
	me = function() know_players() return me end,
	players = function() know_players() return roster, roster_order end,
	side = function() return current_side end,
	only_side = function() return only_side end,
	on_side = function(side, f, ...)
		local was = current_side
		current_side = side
		f(...)
		current_side = was
	end,
	typing = function(now_focused)
		if now_focused ~= nil then gui_focused = now_focused end
		return gui_focused
	end,
	mouse_on_gui = function() return gui_mouse_taken() end,
}
