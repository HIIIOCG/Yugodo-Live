"""What the model benchmark measures from the model file itself (a feature pack's JSON),
with no engine and no GPU: how the shape is put together, and how its parts hold on to
each other. Standard library only.

A part is taken as its real primitive (box, cylinder, torus…), not its bounding box:
contact between two parts is "a point on one's surface lies within TOUCH_MM of the
other's", using each shape's distance function in its own frame. Prefabs and model
files are opaque here (their box), and are not counted as primitives.

Everything here is geometry of the file; nothing is a judgement. The standard
(bench_spec.py) turns the tables into numbers.
"""
import math

TOUCH_MM = 1.0          # two parts this close are joined
SAME_SECTION = 0.25     # neighbours in a faked curve: their two smaller sides agree this closely
CURVE_TURN_DEG = 25.0   # a chain of straight pieces turning at least this much stands in for a curve
CURVE_MIN_PARTS = 3
GROUND_MM = 2.0         # parts whose lowest point is this close to the model's lowest rest on the ground

PRIMITIVES = ["box", "rounded_box", "cylinder", "sphere", "capsule", "cone", "torus", "wedge", "half_sphere", "tube"]
SHAPES = PRIMITIVES + ["prefab", "model"]
STRAIGHT = {"box", "rounded_box", "cylinder", "capsule"}   # pieces a curve gets faked with
ROUND = {"cylinder", "capsule", "cone", "tube", "sphere", "half_sphere", "torus"}


# ---- small vector helpers -------------------------------------------------

def _rot(deg):
    """glam's EulerRot::XYZ (feature.rs euler_quat): R = Rx · Ry · Rz, as rows."""
    a, b, c = (math.radians(v) for v in deg)
    ca, sa, cb, sb, cc, sc = math.cos(a), math.sin(a), math.cos(b), math.sin(b), math.cos(c), math.sin(c)
    rx = [[1, 0, 0], [0, ca, -sa], [0, sa, ca]]
    ry = [[cb, 0, sb], [0, 1, 0], [-sb, 0, cb]]
    rz = [[cc, -sc, 0], [sc, cc, 0], [0, 0, 1]]
    return _mm(_mm(rx, ry), rz)


def _mm(a, b):
    return [[sum(a[i][k] * b[k][j] for k in range(3)) for j in range(3)] for i in range(3)]


def _mv(m, v):
    return [m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
            m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
            m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2]]


def _tv(m, v):  # transpose(m) · v: world → local
    return [m[0][0] * v[0] + m[1][0] * v[1] + m[2][0] * v[2],
            m[0][1] * v[0] + m[1][1] * v[1] + m[2][1] * v[2],
            m[0][2] * v[0] + m[1][2] * v[1] + m[2][2] * v[2]]


def _sub(a, b):
    return [a[0] - b[0], a[1] - b[1], a[2] - b[2]]


def _len(v):
    return math.sqrt(v[0] * v[0] + v[1] * v[1] + v[2] * v[2])


# ---- one part ---------------------------------------------------------------

class Part:
    def __init__(self, index, raw, scale):
        self.index, self.raw = index, raw
        self.shape = raw.get("shape", "box")
        self.size = [max(float(s) * scale, 1e-6) for s in raw.get("size", [0.1, 0.1, 0.1])]
        self.half = [s / 2 for s in self.size]
        self.pos = [float(p) * scale for p in raw.get("pos", [0, 0, 0])]
        self.r = _rot(raw.get("rot", [0, 0, 0]))
        self.material = raw.get("material") or "plain"
        self.color = (raw.get("color") or "").upper().lstrip("#")
        self.primitive = self.shape in PRIMITIVES
        self.what = raw.get("what")
        self.top = raw.get("top", 0.0 if self.shape == "cone" else 1.0)
        hx, hy, hz = self.half
        self.radius = min(float(raw.get("radius") or 0) * scale, min(self.half)) if self.shape == "rounded_box" else 0.0
        self.tube = min(float(raw.get("tube") or self.size[1]) * scale / 2, hx * 0.9, hz * 0.9) if self.shape == "torus" else 0.0
        self.wall = float(raw.get("wall") or 0) * scale or min(hx, hz) * 0.2
        self.bound = _len(self.half)
        self.sorted_mm = sorted(s * 1000 for s in self.size)
        self.samples = [self.world(p) for p in self._surface()]
        self.low = min(p[1] for p in self.samples)

    def world(self, p):
        v = _mv(self.r, p)
        return [v[0] + self.pos[0], v[1] + self.pos[1], v[2] + self.pos[2]]

    def local(self, p):
        return _tv(self.r, _sub(p, self.pos))

    # Distance (metres, negative inside) from a point in the part's own frame to its
    # surface. Exact for boxes, spheres and round capsules; close enough to tell
    # "touching" from "a few millimetres apart" for the rest.
    def distance(self, p):
        x, y, z = p
        hx, hy, hz = self.half
        s = self.shape
        if s in ("cylinder", "cone", "tube"):
            t = min(max((y + hy) / (2 * hy), 0.0), 1.0)
            rad = 1.0 + (self.top - 1.0) * t
            k = math.hypot(x / hx, z / hz)
            side = (k - rad) * min(hx, hz)
            d = max(side, abs(y) - hy)
            if s == "tube":
                inner = min(hx, hz) - self.wall
                if inner > 0:
                    d = max(d, -(k * min(hx, hz) - inner))
            return d
        if s == "capsule":
            r = min(hx, hz)
            seg = max(hy - r, 0.0)
            cy = min(max(y, -seg), seg)
            return math.sqrt(x * x + (y - cy) ** 2 + z * z) - r
        if s == "sphere":
            return (_len([x / hx, y / hy, z / hz]) - 1.0) * min(hx, hy, hz)
        if s == "half_sphere":   # a dome, flat side down
            dome = (_len([x / hx, (y + hy) / (2 * hy), z / hz]) - 1.0) * min(hx, 2 * hy, hz)
            return max(dome, -(y + hy))
        if s == "torus":
            zz = z * hx / hz
            ring = math.hypot(x, zz) - (hx - self.tube)
            return (math.hypot(ring / self.tube, y / hy) - 1.0) * min(self.tube, hy)
        r = self.radius
        q = [abs(x) - (hx - r), abs(y) - (hy - r), abs(z) - (hz - r)]
        box = _len([max(q[0], 0), max(q[1], 0), max(q[2], 0)]) + min(max(q[0], q[1], q[2]), 0.0) - r
        if s == "wedge":         # the top slopes from full height at -z down to the base at +z
            n = _len([hz, hy])
            return max(box, (y * hz + z * hy) / n)
        return box               # box, rounded_box, and what can't be seen into (prefab, model)

    def _surface(self):
        hx, hy, hz = self.half
        s = self.shape
        pts = []
        if s in ("cylinder", "cone", "tube", "capsule", "sphere", "half_sphere"):
            rings, around = 7, 16
            for j in range(rings + 1):
                t = j / rings
                if s == "sphere":
                    lat = (t - 0.5) * math.pi
                    y, rad = hy * math.sin(lat), math.cos(lat)
                elif s == "half_sphere":
                    lat = t * math.pi / 2
                    y, rad = -hy + 2 * hy * math.sin(lat), math.cos(lat)
                elif s == "capsule":
                    r = min(hx, hz)
                    seg = max(hy - r, 0.0)
                    if t < 0.25:
                        lat = (t / 0.25 - 1) * math.pi / 2
                        y, rad = -seg + r * math.sin(lat), math.cos(lat)
                    elif t > 0.75:
                        lat = (t - 0.75) / 0.25 * math.pi / 2
                        y, rad = seg + r * math.sin(lat), math.cos(lat)
                    else:
                        y, rad = -seg + 2 * seg * (t - 0.25) / 0.5, 1.0
                else:
                    y, rad = -hy + 2 * hy * t, 1.0 + (self.top - 1.0) * t
                for i in range(around):
                    a = 2 * math.pi * i / around
                    pts.append([hx * rad * math.cos(a), y, hz * rad * math.sin(a)])
            if s in ("cylinder", "cone", "tube", "half_sphere"):   # the flat ends
                for y, rad in ((-hy, 1.0), (hy, self.top)):
                    if s == "half_sphere" and y > 0:
                        continue
                    for f in (0.0, 0.5):
                        for i in range(8 if f else 1):
                            a = 2 * math.pi * i / 8
                            pts.append([hx * rad * f * math.cos(a), y, hz * rad * f * math.sin(a)])
            return pts
        if s == "torus":
            for i in range(24):
                a = 2 * math.pi * i / 24
                for j in range(8):
                    b = 2 * math.pi * j / 8
                    ring = (hx - self.tube) + self.tube * math.cos(b)
                    pts.append([ring * math.cos(a), hy * math.sin(b), ring * math.sin(a) * hz / hx])
            return pts
        n = 5
        grid = [-1 + 2 * i / (n - 1) for i in range(n)]
        for axis in range(3):
            for side in (-1, 1):
                for u in grid:
                    for v in grid:
                        p = [0, 0, 0]
                        p[axis] = side * self.half[axis]
                        p[(axis + 1) % 3] = u * self.half[(axis + 1) % 3]
                        p[(axis + 2) % 3] = v * self.half[(axis + 2) % 3]
                        pts.append(p)
        if s == "wedge":
            pts = [p for p in pts if self.distance(p) <= 1e-4]
            pts += [[u * hx, -v * hy, v * hz] for u in grid for v in grid]
        return pts

    def volume_cm3(self):
        a, b, c = (s * 100 for s in self.size)
        box = a * b * c
        s = self.shape
        if s in ("cylinder", "capsule"):
            return box * math.pi / 4
        if s == "cone":
            t = self.top
            return box * math.pi / 4 * (1 + t + t * t) / 3
        if s == "tube":
            inner = max(1 - self.wall / min(self.half[0], self.half[2]), 0)
            return box * math.pi / 4 * (1 - inner * inner)
        if s == "sphere":
            return box * math.pi / 6
        if s == "half_sphere":
            return box * math.pi / 6
        if s == "torus":
            return 2 * math.pi ** 2 * (self.half[0] - self.tube) * 100 * (self.tube * 100) * (self.half[1] * 100)
        if s == "wedge":
            return box / 2
        return box

    def section_mm2(self):
        """The area of its thinnest cross-section: what it has to carry a load with."""
        a, b = self.sorted_mm[0], self.sorted_mm[1]
        return a * b * (math.pi / 4 if self.shape in ROUND else 1.0)


def touching(a, b):
    if _len(_sub(a.pos, b.pos)) > a.bound + b.bound + TOUCH_MM / 1000:
        return False
    tol = TOUCH_MM / 1000
    return any(b.distance(b.local(p)) <= tol for p in a.samples) or any(a.distance(a.local(p)) <= tol for p in b.samples)


# ---- the whole model --------------------------------------------------------

def analyse(prop):
    """Tables (lists of dict rows, numbers only) worked out from one prop of a feature pack."""
    scale = float(prop.get("scale") or 1)
    parts = [Part(i, raw, scale) for i, raw in enumerate(prop.get("parts", []))]
    n = len(parts)
    near = [[] for _ in parts]
    for i in range(n):
        for j in range(i + 1, n):
            if touching(parts[i], parts[j]):
                near[i].append(j)
                near[j].append(i)

    # Groups: parts joined to each other, directly or through others.
    group = [-1] * n
    groups = []
    for i in range(n):
        if group[i] < 0:
            members, todo = [], [i]
            group[i] = len(groups)
            while todo:
                k = todo.pop()
                members.append(k)
                for m in near[k]:
                    if group[m] < 0:
                        group[m] = len(groups)
                        todo.append(m)
            groups.append(sorted(members))
    floor = min(p.low for p in parts) if parts else 0.0
    grounded = [p.low <= floor + GROUND_MM / 1000 for p in parts]
    main = max(range(len(groups)), key=lambda g: sum(parts[i].volume_cm3() for i in groups[g])) if groups else -1

    # What each part alone holds up: the parts that lose their way to the ground without it.
    carried = [0.0] * n
    for g, members in enumerate(groups):
        roots = [i for i in members if grounded[i]]
        if not roots or len(members) < 3:
            continue
        for p in members:
            seen = {r for r in roots if r != p}
            todo = list(seen)
            while todo:
                k = todo.pop()
                for m in near[k]:
                    if m != p and m not in seen:
                        seen.add(m)
                        todo.append(m)
            carried[p] = sum(parts[i].volume_cm3() for i in members if i != p and i not in seen)

    # Curves faked with straight pieces: neighbours of one kind, in a line that turns.
    def alike(i, j):
        a, b = parts[i], parts[j]
        if a.shape not in STRAIGHT or (a.shape, a.material, a.color) != (b.shape, b.material, b.color):
            return False
        return all(abs(x - y) <= SAME_SECTION * max(x, y) for x, y in zip(a.sorted_mm[:2], b.sorted_mm[:2]))

    link = [[j for j in near[i] if alike(i, j)] for i in range(n)]
    chain = [0] * n
    curves = []
    seen = set()
    for i in range(n):
        if i in seen or not link[i]:
            continue
        members, todo = [], [i]
        seen.add(i)
        while todo:
            k = todo.pop()
            members.append(k)
            for m in link[k]:
                if m not in seen:
                    seen.add(m)
                    todo.append(m)
        if len(members) < CURVE_MIN_PARTS:
            continue
        ends = [k for k in members if sum(1 for m in link[k] if m in members) <= 1] or [members[0]]
        # Neighbours in a faked curve usually overlap their next-but-one too, so walk by nearest centre.
        order, left = [ends[0]], set(members) - {ends[0]}
        while left:
            last = parts[order[-1]].pos
            nxt = min(left, key=lambda k: _len(_sub(parts[k].pos, last)))
            order.append(nxt)
            left.discard(nxt)
        steps = [_sub(parts[b].pos, parts[a].pos) for a, b in zip(order, order[1:])]
        length = sum(_len(s) for s in steps)
        turn = 0.0
        for u, v in zip(steps, steps[1:]):
            lu, lv = _len(u), _len(v)
            if lu > 1e-9 and lv > 1e-9:
                c = max(-1.0, min(1.0, (u[0] * v[0] + u[1] * v[1] + u[2] * v[2]) / (lu * lv)))
                turn += math.degrees(math.acos(c))
        if turn >= CURVE_TURN_DEG:
            curves.append({"chain": len(curves) + 1, "parts": len(members), "length_mm": length * 1000, "turn_deg": turn,
                           "first_part": order[0], "last_part": order[-1]})
            for k in members:
                chain[k] = len(curves)

    rows = []
    for p in parts:
        section = p.section_mm2()
        rows.append({"part": p.index, "shape": SHAPES.index(p.shape) if p.shape in SHAPES else -1,
                     "primitive": int(p.primitive), "labelled": int(bool(p.what)), "in_chain": int(chain[p.index] > 0),
                     "chain": chain[p.index], "group": group[p.index] + 1, "main_group": int(group[p.index] == main),
                     "grounded": int(grounded[p.index]), "joined_to": len(near[p.index]),
                     "short_mm": p.sorted_mm[0], "mid_mm": p.sorted_mm[1], "long_mm": p.sorted_mm[2],
                     "vol_cm3": p.volume_cm3(), "section_mm2": section, "thick_mm": math.sqrt(4 * section / math.pi),
                     "carried_cm3": carried[p.index], "strain": carried[p.index] / section if section > 0 else 0.0})
    group_rows = [{"group": g + 1, "parts": len(m), "main": int(g == main), "grounded": int(any(grounded[i] for i in m)),
                   "vol_cm3": sum(parts[i].volume_cm3() for i in m), "first_part": m[0]} for g, m in enumerate(groups)]
    return {"parts": rows, "curves": curves, "groups": group_rows}, parts


def measure_reference(parts, sheet):
    """One row for each thing the reference sheet of the real product asks for: a
    component the model should have (found when a part is labelled as it), and a
    dimension that should fall in the real range (measured over the parts labelled so)."""
    rows = []
    labelled = {}
    for p in parts:
        if p.what:
            labelled.setdefault(p.what, []).append(p)
    for i, item in enumerate(sheet.get("components", [])):
        rows.append({"item": i + 1, "kind": 1, "found": int(item["what"] in labelled), "ok": int(item["what"] in labelled),
                     "value_mm": "", "lo_mm": "", "hi_mm": ""})
    for i, item in enumerate(sheet.get("dimensions", [])):
        found = labelled.get(item["what"], [])
        value = ""
        if found:
            lo = [min(s[k] for p in found for s in p.samples) for k in range(3)]
            hi = [max(s[k] for p in found for s in p.samples) for k in range(3)]
            spans = sorted((h - l) * 1000 for l, h in zip(lo, hi))
            value = {"largest": spans[2], "middle": spans[1], "smallest": spans[0],
                     "thinnest": min(p.sorted_mm[0] for p in found)}[item["measure"]]   # thinnest: of any one part (a cable's gauge)
        ok = int(value != "" and item["mm"][0] <= value <= item["mm"][1])
        rows.append({"item": len(sheet.get("components", [])) + i + 1, "kind": 2, "found": int(bool(found)), "ok": ok,
                     "value_mm": value, "lo_mm": item["mm"][0], "hi_mm": item["mm"][1]})
    return rows
