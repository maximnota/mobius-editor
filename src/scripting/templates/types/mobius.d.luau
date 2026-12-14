-- Types for the Mobius editor's Luau API, for the Luau Language Server in VS Code.
-- Written by the editor; changes are overwritten.

declare class MobiusObject
	id: number
	name: string
	position: vector
	rotation: vector
	scale: vector
	--- 0 to 255, read as c.r / c.g / c.b / c.a (or c[1]..c[4]); set with a table or a hex code like "#ff8000"
	color: { [number]: number, r: number, g: number, b: number, a: number } | string
	active: boolean
	exists: boolean
	function overlaps(self, other: MobiusObject): boolean
	function destroy(self): ()
end

declare mobius: {
	log: (...any) -> (),
	find: (name: string) -> MobiusObject?,
	spawn: (shape: string?) -> MobiusObject,
	instantiate: (object: MobiusObject) -> MobiusObject,
	destroy: (object: MobiusObject) -> (),
	--- an object in Roblox's API, and back: `mobius.instance(obj).Transparency = 0.5`
	instance: (object: MobiusObject) -> Instance,
	object: (instance: Instance) -> MobiusObject?,
	overlaps: (a: MobiusObject, b: MobiusObject) -> boolean,
	key_held: (key: string) -> boolean,
	key_pressed: (key: string) -> boolean,
	mouse_held: (button: string?) -> boolean,
	mouse_pressed: (button: string?) -> boolean,
	mouse_position: () -> vector,
	--- the point of the game world under the mouse, on the z = 0 plane (where a 2D game is)
	mouse_world: () -> vector,
	time: () -> number,
	--- plays a sound file of the project once, e.g. "sounds/jump.wav"; volume 0 to 1 (default 1)
	play_sound: (path: string, volume: number?) -> (),
	--- keeps a number, text or true/false between runs of the game (nil forgets it)
	save: (key: string, value: number | string | boolean | nil) -> (),
	--- a value kept with save, or `default` if there isn't one
	load: (key: string, default: any?) -> any,
	rgb: (r: number, g: number, b: number, a: number?) -> { number },
	hex: (code: string) -> { number },
}
