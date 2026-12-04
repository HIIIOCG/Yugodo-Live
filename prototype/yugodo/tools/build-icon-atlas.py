"""Build PNG icon atlases from the SVGs listed in assets/icons/ui-icons.json
(Lucide originals in assets/icons/lucide/, icons drawn for this project in
assets/icons/custom/; a name is looked up in that order).

Standard library only (no pip install). Lucide icons are stroke drawings on a
24x24 grid (stroke-width 2, round caps and joins), plus a few filled dots, so a
small rasterizer is enough: every path is flattened to line segments; a
sub-sample is inside the stroke when its distance to a segment is at most half
the stroke width (which gives round caps and joins exactly); filled shapes use
the non-zero winding rule. Each pixel takes 4x4 sub-samples.

Output: white lines on transparent pixels (straight alpha), so the program can
tint them with any colour. One atlas per scale plus a JSON manifest.

Usage (from prototype/yugodo):
    python tools/build-icon-atlas.py                # sizes 24 @1x and 48 @2x
    python tools/build-icon-atlas.py --size 20 --scales 1 1.5 2
    python tools/build-icon-atlas.py --check        # fail if outputs are out of date

The output is deterministic: the same inputs always give byte-identical files.
"""

import argparse
import json
import math
import re
import struct
import sys
import xml.etree.ElementTree as ET
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent          # prototype/yugodo
ICONS = ROOT / "assets" / "icons"
SVG_DIRS = [ICONS / "lucide", ICONS / "custom"]
SS = 4                                                  # sub-samples per pixel axis
COLUMNS = 8

# ---------------------------------------------------------------------------
# SVG -> shapes (list of polylines in viewBox units)
# ---------------------------------------------------------------------------

NUM = re.compile(r"[-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?")
TOKEN = re.compile(r"[MmLlHhVvCcSsQqTtAaZz]|[-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?")


def cubic(p0, p1, p2, p3, n=16):
    out = []
    for i in range(1, n + 1):
        t = i / n
        u = 1 - t
        out.append((u**3 * p0[0] + 3 * u * u * t * p1[0] + 3 * u * t * t * p2[0] + t**3 * p3[0],
                    u**3 * p0[1] + 3 * u * u * t * p1[1] + 3 * u * t * t * p2[1] + t**3 * p3[1]))
    return out


def quad(p0, p1, p2, n=12):
    out = []
    for i in range(1, n + 1):
        t = i / n
        u = 1 - t
        out.append((u * u * p0[0] + 2 * u * t * p1[0] + t * t * p2[0],
                    u * u * p0[1] + 2 * u * t * p1[1] + t * t * p2[1]))
    return out


def arc(p0, rx, ry, phi_deg, large, sweep, p1):
    """SVG elliptical arc to points (SVG 1.1 implementation notes, F.6.5)."""
    if p0 == p1:
        return []
    rx, ry = abs(rx), abs(ry)
    if rx == 0 or ry == 0:
        return [p1]
    phi = math.radians(phi_deg)
    cp, sp = math.cos(phi), math.sin(phi)
    dx, dy = (p0[0] - p1[0]) / 2, (p0[1] - p1[1]) / 2
    x1 = cp * dx + sp * dy
    y1 = -sp * dx + cp * dy
    lam = (x1 * x1) / (rx * rx) + (y1 * y1) / (ry * ry)
    if lam > 1:
        s = math.sqrt(lam)
        rx, ry = rx * s, ry * s
    num = rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1
    den = rx * rx * y1 * y1 + ry * ry * x1 * x1
    coef = math.sqrt(max(0.0, num / den)) if den else 0.0
    if large == sweep:
        coef = -coef
    cx1 = coef * rx * y1 / ry
    cy1 = -coef * ry * x1 / rx
    cx = cp * cx1 - sp * cy1 + (p0[0] + p1[0]) / 2
    cy = sp * cx1 + cp * cy1 + (p0[1] + p1[1]) / 2

    def ang(ux, uy, vx, vy):
        a = math.atan2(ux * vy - uy * vx, ux * vx + uy * vy)
        return a

    t1 = ang(1, 0, (x1 - cx1) / rx, (y1 - cy1) / ry)
    dt = ang((x1 - cx1) / rx, (y1 - cy1) / ry, (-x1 - cx1) / rx, (-y1 - cy1) / ry)
    if not sweep and dt > 0:
        dt -= 2 * math.pi
    elif sweep and dt < 0:
        dt += 2 * math.pi
    n = max(4, int(abs(dt) / (math.pi / 32)) + 1)
    out = []
    for i in range(1, n + 1):
        t = t1 + dt * i / n
        x = rx * math.cos(t)
        y = ry * math.sin(t)
        out.append((cp * x - sp * y + cx, sp * x + cp * y + cy))
    out[-1] = p1
    return out


def parse_path(d):
    """Return a list of (points, closed) subpaths."""
    toks = TOKEN.findall(d)
    i = 0
    subs = []
    pts = []
    cur = (0.0, 0.0)
    start = (0.0, 0.0)
    last_ctrl = None
    last_cmd = ""
    cmd = None

    def num():
        nonlocal i
        v = float(toks[i])
        i += 1
        return v

    def flag():
        # Arc flags may be written without separators ("0 01 1"); the tokenizer
        # then yields "01" — take one digit at a time.
        nonlocal i
        t = toks[i]
        if len(t) > 1 and t[0] in "01" and not t.startswith(("0.", "1.")):
            toks[i] = t[1:]
            return t[0] == "1"
        i += 1
        return float(t) != 0

    def finish(closed=False):
        nonlocal pts
        if pts:
            subs.append((pts, closed))
        pts = []

    while i < len(toks):
        if toks[i].isalpha():
            cmd = toks[i]
            i += 1
            if cmd in "Zz":
                if pts:
                    pts.append(start)
                finish(True)
                cur = start
                last_cmd = cmd
                continue
        elif cmd is None:
            raise ValueError("path data does not start with a command")
        rel = cmd.islower()
        c = cmd.upper()
        ox, oy = (cur if rel else (0.0, 0.0))
        if c == "M":
            finish()
            cur = (ox + num(), oy + num())
            start = cur
            pts = [cur]
            cmd = "l" if rel else "L"      # following pairs are implicit line-tos
            last_ctrl = None
        elif c == "L":
            cur = (ox + num(), oy + num())
            pts.append(cur)
            last_ctrl = None
        elif c == "H":
            cur = ((cur[0] if rel else 0.0) + num(), cur[1])
            pts.append(cur)
            last_ctrl = None
        elif c == "V":
            cur = (cur[0], (cur[1] if rel else 0.0) + num())
            pts.append(cur)
            last_ctrl = None
        elif c == "C":
            p1 = (ox + num(), oy + num())
            p2 = (ox + num(), oy + num())
            p3 = (ox + num(), oy + num())
            pts += cubic(cur, p1, p2, p3)
            last_ctrl, cur = p2, p3
        elif c == "S":
            p1 = (2 * cur[0] - last_ctrl[0], 2 * cur[1] - last_ctrl[1]) if last_cmd.upper() in "CS" and last_ctrl else cur
            p2 = (ox + num(), oy + num())
            p3 = (ox + num(), oy + num())
            pts += cubic(cur, p1, p2, p3)
            last_ctrl, cur = p2, p3
        elif c == "Q":
            p1 = (ox + num(), oy + num())
            p2 = (ox + num(), oy + num())
            pts += quad(cur, p1, p2)
            last_ctrl, cur = p1, p2
        elif c == "T":
            p1 = (2 * cur[0] - last_ctrl[0], 2 * cur[1] - last_ctrl[1]) if last_cmd.upper() in "QT" and last_ctrl else cur
            p2 = (ox + num(), oy + num())
            pts += quad(cur, p1, p2)
            last_ctrl, cur = p1, p2
        elif c == "A":
            rx, ry, rot = num(), num(), num()
            large, sweep = flag(), flag()
            p1 = (ox + num(), oy + num())
            pts += arc(cur, rx, ry, rot, large, sweep, p1)
            cur = p1
            last_ctrl = None
        else:
            raise ValueError(f"unsupported path command {cmd!r}")
        last_cmd = cmd
    finish()
    return subs


def ellipse_pts(cx, cy, rx, ry, n=None):
    n = n or max(24, int(2 * math.pi * max(rx, ry) * 4))
    return [(cx + rx * math.cos(2 * math.pi * k / n), cy + ry * math.sin(2 * math.pi * k / n)) for k in range(n + 1)]


def rect_pts(x, y, w, h, rx, ry):
    if rx <= 0 and ry <= 0:
        return [(x, y), (x + w, y), (x + w, y + h), (x, y + h), (x, y)]
    rx = min(rx or ry, w / 2)
    ry = min(ry or rx, h / 2)
    pts = []
    for (cx, cy, a0) in ((x + w - rx, y + ry, -90), (x + w - rx, y + h - ry, 0), (x + rx, y + h - ry, 90), (x + rx, y + ry, 180)):
        for k in range(9):
            a = math.radians(a0 + 90 * k / 8)
            pts.append((cx + rx * math.cos(a), cy + ry * math.sin(a)))
    pts.append(pts[0])
    return pts


def f(el, name, default=0.0):
    v = el.get(name)
    return float(v) if v not in (None, "") else default


def load_svg(path):
    root = ET.parse(path).getroot()
    vb = [float(v) for v in NUM.findall(root.get("viewBox", "0 0 24 24"))]
    default_fill = root.get("fill", "black")
    default_width = float(root.get("stroke-width", "1"))
    default_stroke = root.get("stroke", "none")
    shapes = []   # (subpaths, stroke_width or 0, filled)
    for el in root.iter():
        tag = el.tag.split("}")[-1]
        if tag == "path":
            subs = parse_path(el.get("d", ""))
        elif tag == "circle":
            r = f(el, "r")
            subs = [(ellipse_pts(f(el, "cx"), f(el, "cy"), r, r), True)]
        elif tag == "ellipse":
            subs = [(ellipse_pts(f(el, "cx"), f(el, "cy"), f(el, "rx"), f(el, "ry")), True)]
        elif tag == "rect":
            subs = [(rect_pts(f(el, "x"), f(el, "y"), f(el, "width"), f(el, "height"), f(el, "rx"), f(el, "ry")), True)]
        elif tag == "line":
            subs = [([(f(el, "x1"), f(el, "y1")), (f(el, "x2"), f(el, "y2"))], False)]
        elif tag in ("polyline", "polygon"):
            vals = [float(v) for v in NUM.findall(el.get("points", ""))]
            pts = list(zip(vals[0::2], vals[1::2]))
            if tag == "polygon" and pts:
                pts.append(pts[0])
            subs = [(pts, tag == "polygon")]
        elif tag == "svg":
            continue
        else:
            raise ValueError(f"{path.name}: unsupported element <{tag}>")
        fill = el.get("fill", default_fill)
        stroke = el.get("stroke", default_stroke)
        width = float(el.get("stroke-width", default_width)) if stroke != "none" else 0.0
        shapes.append((subs, width, fill != "none"))
    return vb, shapes


# ---------------------------------------------------------------------------
# Rasterizer
# ---------------------------------------------------------------------------

def rasterize(vb, shapes, size):
    n = size * SS
    k = n / vb[2]
    grid = bytearray(n * n)
    for subs, width, filled in shapes:
        polys = [[((x - vb[0]) * k, (y - vb[1]) * k) for x, y in pts] for pts, _ in subs]
        if filled:
            fill_nonzero(grid, n, polys)
        if width > 0:
            hw = width * k / 2
            for pts in polys:
                if len(pts) == 1:
                    pts = pts * 2
                for a, b in zip(pts, pts[1:]):
                    stroke_segment(grid, n, a, b, hw)
    # Box filter the sub-samples into alpha.
    out = bytearray(size * size)
    full = SS * SS
    for py in range(size):
        for px in range(size):
            c = 0
            for sy in range(SS):
                row = (py * SS + sy) * n + px * SS
                c += sum(grid[row:row + SS])
            out[py * size + px] = (c * 255 + full // 2) // full
    return out


def stroke_segment(grid, n, a, b, hw):
    (ax, ay), (bx, by) = a, b
    x0 = max(0, int(math.floor(min(ax, bx) - hw)))
    x1 = min(n - 1, int(math.ceil(max(ax, bx) + hw)))
    y0 = max(0, int(math.floor(min(ay, by) - hw)))
    y1 = min(n - 1, int(math.ceil(max(ay, by) + hw)))
    dx, dy = bx - ax, by - ay
    ll = dx * dx + dy * dy
    hw2 = hw * hw
    for y in range(y0, y1 + 1):
        cy = y + 0.5
        base = y * n
        for x in range(x0, x1 + 1):
            if grid[base + x]:
                continue
            cx = x + 0.5
            if ll > 0:
                t = ((cx - ax) * dx + (cy - ay) * dy) / ll
                t = 0.0 if t < 0 else 1.0 if t > 1 else t
                ex, ey = ax + t * dx - cx, ay + t * dy - cy
            else:
                ex, ey = ax - cx, ay - cy
            if ex * ex + ey * ey <= hw2:
                grid[base + x] = 1


def fill_nonzero(grid, n, polys):
    edges = []
    for pts in polys:
        if len(pts) < 3:
            continue
        ring = pts if pts[0] == pts[-1] else pts + [pts[0]]
        for (x0, y0), (x1, y1) in zip(ring, ring[1:]):
            if y0 != y1:
                edges.append((x0, y0, x1, y1))
    if not edges:
        return
    ymin = max(0, int(min(min(e[1], e[3]) for e in edges)))
    ymax = min(n - 1, int(max(max(e[1], e[3]) for e in edges)) + 1)
    for y in range(ymin, ymax + 1):
        cy = y + 0.5
        xs = []
        for x0, y0, x1, y1 in edges:
            if (y0 <= cy < y1) or (y1 <= cy < y0):
                xs.append((x0 + (cy - y0) * (x1 - x0) / (y1 - y0), 1 if y1 > y0 else -1))
        xs.sort()
        wind = 0
        for (xa, w), nxt in zip(xs, xs[1:] + [(None, 0)]):
            wind += w
            if wind != 0 and nxt[0] is not None:
                for x in range(max(0, int(math.ceil(xa - 0.5))), min(n, int(math.ceil(nxt[0] - 0.5)))):
                    grid[y * n + x] = 1


# ---------------------------------------------------------------------------
# PNG encoder (RGBA 8-bit, deterministic)
# ---------------------------------------------------------------------------

def png_bytes(w, h, rgba):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)
    raw = b"".join(b"\x00" + bytes(rgba[y * w * 4:(y + 1) * w * 4]) for y in range(h))
    data = (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b""))
    return data


# ---------------------------------------------------------------------------

def build(size, scales):
    spec = json.loads((ICONS / "ui-icons.json").read_text(encoding="utf-8"))
    names = sorted(set(spec["roles"].values()))
    def svg_path(n):
        return next((d / f"{n}.svg" for d in SVG_DIRS if (d / f"{n}.svg").exists()), None)
    missing = [n for n in names if svg_path(n) is None]
    if missing:
        raise SystemExit(f"missing SVG files in {', '.join(str(d) for d in SVG_DIRS)}: {', '.join(missing)}")
    shapes = {n: load_svg(svg_path(n)) for n in names}
    files = {}
    manifest = {
        "generator": "tools/build-icon-atlas.py",
        "lucide": spec.get("lucide"),
        "size": size,
        "color": "white lines, straight alpha; tint in the program",
        "roles": spec["roles"],
        "atlases": {},
    }
    rows = (len(names) + COLUMNS - 1) // COLUMNS
    for scale in scales:
        px = int(round(size * scale))
        pad = max(1, int(round(scale)))          # empty border around each cell (no bleeding with linear filtering)
        cell = px + 2 * pad
        w, h = COLUMNS * cell, rows * cell
        rgba = bytearray(w * h * 4)
        for i in range(0, len(rgba), 4):
            rgba[i:i + 3] = b"\xff\xff\xff"      # white everywhere; alpha carries the shape
        rects = {}
        for idx, name in enumerate(names):
            vb, sh = shapes[name]
            alpha = rasterize(vb, sh, px)
            ox = (idx % COLUMNS) * cell + pad
            oy = (idx // COLUMNS) * cell + pad
            for y in range(px):
                for x in range(px):
                    rgba[((oy + y) * w + ox + x) * 4 + 3] = alpha[y * px + x]
            rects[name] = [ox, oy, px, px]
        label = f"{scale:g}x"
        fname = f"lucide-{size}@{label}.png"
        files[fname] = png_bytes(w, h, rgba)
        manifest["atlases"][label] = {"file": fname, "width": w, "height": h, "icon_px": px, "rects": rects}
    files["lucide-atlas.json"] = (json.dumps(manifest, ensure_ascii=False, indent=1, sort_keys=True) + "\n").encode("utf-8")
    return files


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--size", type=int, default=24, help="icon size in pixels at 1x (default 24)")
    ap.add_argument("--scales", type=float, nargs="+", default=[1.0, 2.0], help="scales to build (default 1 2)")
    ap.add_argument("--check", action="store_true", help="only check that the files on disk are up to date")
    args = ap.parse_args()
    files = build(args.size, args.scales)
    stale = []
    for name, data in files.items():
        path = ICONS / name
        if args.check:
            if not path.exists() or path.read_bytes() != data:
                stale.append(name)
        else:
            path.write_bytes(data)
            print(f"wrote {path.relative_to(ROOT)} ({len(data)} bytes)")
    if args.check:
        if stale:
            print("out of date: " + ", ".join(stale))
            return 1
        print("icon atlases are up to date")
    return 0


if __name__ == "__main__":
    sys.exit(main())
