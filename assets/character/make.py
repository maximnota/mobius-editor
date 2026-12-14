"""Makes the player's figure, a little stickman, and writes it to body.bin, which src/avatar.rs draws.

    blender -b --python assets/character/make.py

Each piece is a solid described by distances (a "signed distance field"), turned into triangles
here, and moves with one bone. Studs, feet at y = 0, facing -Z. Mirrored pieces are described on
the right side (x > 0) only.
"""
import os, struct
import bpy
import numpy as np

V = lambda *a: np.array(a, dtype=float)
HERE = os.path.dirname(os.path.abspath(__file__))

# ---- shapes: each gives the distance from points p (n x 3) to its surface ----

def egg(p, at, r):
    q = (p - V(*at)) / V(*r)
    k = np.linalg.norm(q, axis=1)
    return k * (k - 1) / np.maximum(np.linalg.norm(q / V(*r), axis=1), 1e-9)

def cone(p, a, b, ra, rb):
    a, b = V(*a), V(*b)
    t = np.clip((p - a) @ (b - a) / max((b - a) @ (b - a), 1e-9), 0, 1)
    return np.linalg.norm(p - a - t[:, None] * (b - a), axis=1) - (ra + (rb - ra) * t)

def melt(k, *ds):
    """Joined, with the creases between filled in by about k."""
    d = ds[0]
    for e in ds[1:]:
        h = np.clip(0.5 + 0.5 * (e - d) / k, 0, 1)
        d = e * (1 - h) + d * h - k * h * (1 - h)
    return d

def mirror(p):
    return np.column_stack([np.abs(p[:, 0]), p[:, 1:]])

def both(f):
    return lambda p: f(mirror(p))

# ---- the stickman: a big head on a small body, arms and legs growing towards their ends ----

def head(p):
    return egg(p, (0, 4.17, 0), (1.10, 1.02, 1.02))
def body(p):
    return melt(0.15, egg(p, (0, 2.55, 0), (0.33, 0.78, 0.29)), egg(p, (0, 1.95, 0), (0.40, 0.50, 0.35)))

def oval(x, y, rx, ry):
    """Something drawn, seen from the front."""
    return lambda p: egg(p * V(1, 1, 0), (x, y, 0), (rx, ry, 1))
def stroke(points, w):
    return lambda p: np.min([cone(p * V(1, 1, 0), (*a, 0), (*b, 0), w, w) for a, b in zip(points, points[1:])], axis=0)
def on_face(shape, out):
    """A layer on the front of the head, `out` thick, where the shape is."""
    return lambda p: np.max([head(p) - out, -head(p) - 0.05, shape(p), p[:, 2] + 0.05], axis=0)

eyes = both(oval(0.36, 4.12, 0.115, 0.20))
shine = lambda p: np.minimum(oval(-0.325, 4.205, 0.04, 0.055)(p), oval(0.395, 4.205, 0.04, 0.055)(p))
smile = stroke([(-0.13, 3.92), (-0.07, 3.875), (0.0, 3.86), (0.07, 3.875), (0.13, 3.92)], 0.026)
limb = lambda a, b, ra, rb: lambda p: cone(p, a, b, ra, rb)
hand = lambda p: melt(0.05, egg(p, (1.10, 1.74, -0.01), (0.215, 0.235, 0.20)), cone(p, (1.02, 1.80, -0.12), (0.97, 1.74, -0.25), 0.085, 0.075))
foot = lambda p: np.maximum(egg(p, (0.28, 0.12, -0.08), (0.225, 0.20, 0.32)), -p[:, 1])

# the bones; a left limb's is LEFT less than the right's
BODY, HEAD, ARM, FOREARM, THIGH, SHIN, FOOT, LEFT = 0, 1, 7, 8, 9, 10, 11, 5
# colours: None is the player's own
BLACK, WHITE = (0.045, 0.045, 0.05), (0.9, 0.9, 0.9)
# (its shape, colour, bone, mirrored, size of the grid, triangles)
PIECES = [
    (head, None, HEAD, False, 0.06, 1500), (body, None, BODY, False, 0.05, 900),
    (on_face(eyes, 0.014), BLACK, HEAD, False, 0.02, 500), (on_face(shine, 0.024), WHITE, HEAD, False, 0.012, 200),
    (on_face(smile, 0.014), BLACK, HEAD, False, 0.014, 400),
    (limb((0.26, 2.78, 0), (0.70, 2.28, 0), 0.075, 0.12), None, ARM, True, 0.03, 420),
    (lambda p: melt(0.08, cone(p, (0.70, 2.28, 0), (1.06, 1.82, 0), 0.12, 0.17), hand(p)), None, FOREARM, True, 0.03, 900),
    (limb((0.20, 1.64, 0), (0.25, 0.86, 0), 0.10, 0.135), None, THIGH, True, 0.03, 420),
    (limb((0.25, 0.86, 0), (0.28, 0.22, 0), 0.135, 0.165), None, SHIN, True, 0.03, 420), (foot, None, FOOT, True, 0.03, 420),
]
REACH = V(1.6, 5.5, 1.4)  # everything's within this of the middle of the floor

# ---- making triangles of them ----

def triangles(f, lo, hi, step):
    """Surface nets: a corner in each cell the surface passes through, joined up across them."""
    n = np.ceil((V(*hi) - V(*lo)) / step).astype(int) + 1
    axes = [lo[i] + np.arange(n[i]) * step for i in range(3)]
    points = np.stack(np.meshgrid(*axes, indexing="ij"), -1).reshape(-1, 3)
    d = np.concatenate([f(part) for part in np.array_split(points, max(len(points) // 200000, 1))]).reshape(n)
    cell = n - 1
    total, count = np.zeros((*cell, 3)), np.zeros(cell)
    for axis in range(3):
        a, b = [slice(None)] * 3, [slice(None)] * 3
        a[axis], b[axis] = slice(0, -1), slice(1, None)
        da, db = d[tuple(a)], d[tuple(b)]
        cross = (da < 0) != (db < 0)
        t = np.where(cross, da / np.where(cross, da - db, 1), 0)
        others = [k for k in range(3) if k != axis]
        for i in (0, 1):
            for j in (0, 1):
                s = [slice(None)] * 3
                s[others[0]], s[others[1]] = slice(i, i + cell[others[0]]), slice(j, j + cell[others[1]])
                on, at = cross[tuple(s)], t[tuple(s)]
                offset = np.zeros((*cell, 3))
                offset[..., axis], offset[..., others[0]], offset[..., others[1]] = at, i, j
                total += offset * on[..., None]
                count += on
    used = count > 0
    number = np.full(cell, -1)
    number[used] = np.arange(used.sum())
    grid = np.stack(np.meshgrid(*[np.arange(c) for c in cell], indexing="ij"), -1)
    corners = V(*lo) + (grid[used] + total[used] / count[used][:, None]) * step
    faces = []
    for axis in range(3):
        b, c = (axis + 1) % 3, (axis + 2) % 3
        a = [slice(1, -1)] * 3
        a[axis] = slice(0, -1)
        e = list(a)
        e[axis] = slice(1, None)
        start, end = d[tuple(a)] < 0, d[tuple(e)] < 0
        where = np.argwhere(start != end)
        flip = start[tuple(where.T)]
        at = where + np.array([0 if k == axis else 1 for k in range(3)])
        quad = []
        for db, dc in ((0, 0), (1, 0), (1, 1), (0, 1)):
            q = at.copy()
            q[:, b] -= db
            q[:, c] -= dc
            quad.append(number[tuple(q.T)])
        quad = np.column_stack(quad)
        faces += [tuple(q if f else q[::-1]) for q, f in zip(quad.tolist(), flip)]
    return corners, faces

def thinned(name, corners, faces, most):
    """Fewer triangles where it's flat (Blender's Decimate)."""
    mesh = bpy.data.meshes.new(name)
    mesh.from_pydata(corners.tolist(), [], faces)
    made = bpy.data.objects.new(name, mesh)
    bpy.context.collection.objects.link(made)
    count = sum(len(f) - 2 for f in faces)
    thin = made.modifiers.new("thin", "DECIMATE")
    thin.ratio = min(most / max(count, 1), 1)
    thin.use_collapse_triangulate = True
    done = made.evaluated_get(bpy.context.evaluated_depsgraph_get()).to_mesh()
    done.calc_loop_triangles()
    return np.array([v.co[:] for v in done.vertices]), np.array([t.vertices[:] for t in done.loop_triangles]).reshape(-1, 3)

def facing(f, p):
    e = 0.006
    n = np.column_stack([f(p + V(*np.eye(3)[i]) * e) - f(p - V(*np.eye(3)[i]) * e) for i in range(3)])
    return n / np.maximum(np.linalg.norm(n, axis=1), 1e-9)[:, None]

def bounds(f):
    """The box a piece is in, found on a coarse grid (small ones are near the surface of that)."""
    step = 0.05
    axes = [np.arange(-REACH[0], REACH[0], step), np.arange(-0.1, REACH[1], step), np.arange(-REACH[2], REACH[2], step)]
    points = np.stack(np.meshgrid(*axes, indexing="ij"), -1).reshape(-1, 3)
    near = points[f(points) < step]
    if not len(near):
        return None
    return near.min(axis=0) - step, near.max(axis=0) + step

def shading(p, n, near):
    """How much light gets to each corner: less where other pieces stand over it."""
    dark = np.zeros(len(p))
    for i, h in enumerate((0.04, 0.09, 0.18, 0.32)):
        d = np.min([f(p + n * h) for f in near], axis=0)
        dark += np.clip(h - d, 0, h) / h * (0.42, 0.34, 0.26, 0.20)[i]
    return np.clip(1.08 - 0.85 * dark, 0.38, 1.0)

# ---- everything ----

# everything of one colour that moves with one bone is one mesh
meshes = {}
for f, colour, bone, mirrored, step, most in PIECES:
    corners, faces = triangles(f, *bounds(f), step)
    p, t = thinned("piece", corners, faces, most)
    n = facing(f, p)
    #(the head shades the body; a limb has nothing over it, or its joints would show as they bend)
    light = shading(p, n, [head, body]) if bone in (BODY, HEAD) else np.ones(len(p))
    made = (p, n, np.outer(light, colour or (1, 1, 1)), t)
    meshes.setdefault((bone, int(colour is not None)), []).append(made)
    if mirrored:
        meshes.setdefault((bone - LEFT, 0), []).append((p * V(-1, 1, 1), n * V(-1, 1, 1), made[2], t[:, ::-1]))

# how many there are, then each's bone, colour (1: its own), number of corners and of triangles,
# its corners (place in 5000ths of a stud, the way it faces, its tint, where 255 is 2) and triangles
out = struct.pack("<I", len(meshes))
for key, parts in meshes.items():
    starts = np.cumsum([0] + [len(p) for p, *_ in parts])
    p, n, c = (np.vstack([part[i] for part in parts]) for i in range(3))
    joined = np.vstack([t + start for (*_, t), start in zip(parts, starts)])
    assert len(p) < 65536
    corners = np.zeros(len(p), dtype=[("p", "<i2", 3), ("n", "i1", 3), ("c", "u1", 3)])
    c = c if key[1] else c ** (1 / 2.2)
    corners["p"], corners["n"], corners["c"] = np.round(p * 5000), np.round(n * 127), np.round(np.clip(c, 0, 2) * 127.5)
    out += struct.pack("<4I", *key, len(p), len(joined)) + corners.tobytes() + joined.astype("<u2").tobytes()
open(os.path.join(HERE, "body.bin"), "wb").write(out)
print(f"body.bin: {len(meshes)} meshes, {len(out) // 1000} KB, {sum(len(t) for parts in meshes.values() for *_, t in parts)} triangles")
