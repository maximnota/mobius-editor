"""Roblox's API in Python. Written by the Mobius editor; changes are overwritten.

Everything is used as in Luau, with a dot for methods too:

    from roblox import game, workspace, Instance, Vector3, task

    door = workspace.Door
    door.Transparency = 0.5
    door.Touched.Connect(lambda hit: print(hit.Name))
    game.GetService("Players").PlayerAdded.Connect(lambda player: print(player.Name))
    task.delay(2, lambda: door.Destroy())

Python can't wait in the middle of a function, so what waits in Luau is given a function to call
when it's done: task.after(lambda found: print(found.Name), workspace.WaitForChild, "Door")
"""
from typing import Any

def __getattr__(name: str) -> Any: ...
