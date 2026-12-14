import mobius

# Each object this script is on gets its own copy of these variables.
speed = 5.0


def start(obj):
    """Runs once, before the first update."""
    mobius.log(f"Hello from {obj.name}")


def update(obj, dt):
    """Runs every frame. dt is the seconds since the last frame."""
    x, y, z = obj.position
    if mobius.key_held("left") or mobius.key_held("a"):
        x -= speed * dt
    if mobius.key_held("right") or mobius.key_held("d"):
        x += speed * dt
    obj.position = (x, y, z)
