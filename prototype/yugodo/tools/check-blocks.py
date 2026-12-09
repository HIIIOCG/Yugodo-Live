"""Find blocky light patches in the open yugodo window, automatically.

A patch is a step in brightness where the surface itself is smooth: no
edge in the normals, the depth or the object ids (and, for clay, none in
the shadows: a real cast shadow is not a patch). Real shading follows the
geometry; a step anywhere else comes from how the light was computed (probe
weights switching, coarse shadow-map texels, material seams...).

For each saved view (camera bookmark) the script freezes the characters,
captures the indirect light and the clay picture plus the normals, depth
and object ids, and counts the pixels of such steps. It writes a marked
picture per view and channel and prints one line each; the last line is
the total, so two runs (before / after a change) compare directly.

    python tools/check-blocks.py                 # every saved view
    python tools/check-blocks.py --views 書桌主角 沙發角 --out target/out/blocks
    python tools/check-blocks.py --port 4192

Only reads the picture; it does change the window's view and debug view
while it runs (the window does not report its debug view, so it ends on
"final") and restarts the characters' motion when done.
"""

import argparse
import io
import json
import sys
import time
import urllib.parse
import urllib.error
import urllib.request

import numpy as np
from PIL import Image
from scipy import ndimage

# Brightness step (relative to the local brightness, per pixel after a
# light blur) that counts as an edge.
STEP = 0.035
# Normal / depth / id differences (0..1 picture units, per pixel) that mark
# a real geometric edge; such pixels and a few around them are skipped.
NORMAL_EDGE = 0.03
DEPTH_EDGE = 0.004
GEOMETRY_MARGIN = 5
# Smallest group of step pixels that counts as a patch.
MIN_PATCH = 40
# Characters' and props' noise (TAA, screen-space terms) is finer than this.
BLUR = 1.2
# Size (pixels) of the smooth version soft patterns are measured against,
# and how far (relative) the light may stray from it.
BLOB = 8.0
STRAY = 0.05
SETTLE_S = 1.6


def call(base, method, path, body=None):
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(base + path, data=data, method=method)
    if data is not None:
        req.add_header("Content-Type", "application/json")
    for attempt in range(4):
        try:
            with urllib.request.urlopen(req, timeout=60) as r:
                return r.read()
        except urllib.error.HTTPError as e:
            # 504: the window was busy (a bake, a reload); try again.
            if e.code != 504 or attempt == 3:
                raise
            time.sleep(2.0)


def frame(base, view):
    call(base, "POST", "/api/window/node?id=display/quality&param=debug_view", view)
    time.sleep(SETTLE_S)
    raw = call(base, "GET", "/api/window/frame.png")
    return np.asarray(Image.open(io.BytesIO(raw)).convert("RGB"), dtype=np.float32) / 255.0


def luminance(rgb):
    return rgb @ np.array([0.2126, 0.7152, 0.0722], dtype=np.float32)


def grad(a):
    a = ndimage.gaussian_filter(a, BLUR)
    return np.hypot(ndimage.sobel(a, 0), ndimage.sobel(a, 1)) / 8.0


def geometry_edges(normals, depth, ids):
    edge = np.zeros(normals.shape[:2], bool)
    for c in range(3):
        edge |= grad(normals[..., c]) > NORMAL_EDGE
    edge |= grad(luminance(depth)) > DEPTH_EDGE
    # Any change of object id (a draw's own colour) is a boundary.
    flat = (ids * 255).astype(np.int32)
    key = flat[..., 0] * 65536 + flat[..., 1] * 256 + flat[..., 2]
    edge |= ndimage.maximum_filter(key, 3) != ndimage.minimum_filter(key, 3)
    # The smooth version spreads an edge over BLOB pixels: skip that far.
    return ndimage.binary_dilation(edge, iterations=int(GEOMETRY_MARGIN + 2 * BLOB))


def patches(picture, geometry):
    lum = luminance(picture)
    local = np.maximum(ndimage.gaussian_filter(lum, 3.0), 0.05)
    rel = grad(lum) / local
    # Soft patterns (probe-spaced crosses, blotches) have no sharp step:
    # brightness that strays from its own smooth version, away from edges.
    smooth = ndimage.gaussian_filter(lum, BLOB)
    stray = np.abs(ndimage.gaussian_filter(lum, BLUR) - smooth) / local
    step = ((rel > STEP) | (stray > STRAY)) & ~geometry
    labels, n = ndimage.label(step, structure=np.ones((3, 3)))
    if n == 0:
        return np.zeros_like(step), []
    sizes = ndimage.sum(step, labels, range(1, n + 1))
    keep = np.isin(labels, np.nonzero(sizes >= MIN_PATCH)[0] + 1)
    boxes = []
    for i, sl in enumerate(ndimage.find_objects(labels)):
        if sizes[i] >= MIN_PATCH:
            boxes.append((int(sizes[i]), sl[1].start, sl[0].start, sl[1].stop, sl[0].stop))
    boxes.sort(reverse=True)
    return keep, boxes


def marked(picture, keep):
    out = (picture * 255).astype(np.uint8).copy()
    out[keep] = (out[keep] * 0.3 + np.array([255, 0, 0]) * 0.7).astype(np.uint8)
    return Image.fromarray(out)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=4250)  # a development build (src/build_info.rs)
    ap.add_argument("--views", nargs="*", help="bookmark names (default: all saved views)")
    ap.add_argument("--out", default="target/out/blocks")
    ap.add_argument("--channels", nargs="*", default=["indirect", "clay"])
    args = ap.parse_args()
    base = f"http://127.0.0.1:{args.port}"
    import os

    os.makedirs(args.out, exist_ok=True)
    window = json.loads(call(base, "GET", "/api/window"))
    views = args.views or [v for v in window.get("views", {}) if not v.startswith("_")]
    if not views:
        sys.exit("no saved views: save some with POST /api/window/view?save=<name>")
    call(base, "POST", "/api/window/animation?run=0")
    total = {c: 0 for c in args.channels}
    try:
        for name in views:
            call(base, "POST", "/api/window/view?recall=" + urllib.parse.quote(name))
            before = frame(base, "normals")
            geo = geometry_edges(before, frame(base, "depth"), frame(base, "object_id"))
            # Clay holds the direct light: its real cast-shadow edges (the
            # visibility's own steps) are not patches.
            shadow_edges = None
            for ch in args.channels:
                pic = frame(base, ch)
                skip = geo
                if ch != "indirect":
                    if shadow_edges is None:
                        sh = luminance(frame(base, "shadows"))
                        shadow_edges = ndimage.binary_dilation(grad(sh) / np.maximum(ndimage.gaussian_filter(sh, 3.0), 0.05) > STEP, iterations=GEOMETRY_MARGIN)
                    skip = geo | shadow_edges
                keep, boxes = patches(pic, skip)
                px = int(keep.sum())
                total[ch] += px
                marked(pic, keep).save(os.path.join(args.out, f"{name}-{ch}.png"))
                biggest = ", ".join(f"{s}px@({x0},{y0})-({x1},{y1})" for s, x0, y0, x1, y1 in boxes[:4])
                print(f"{name:10s} {ch:9s} patches={len(boxes):3d} pixels={px:7d}  {biggest}")
            # The camera must not have moved during the captures.
            after = frame(base, "normals")
            moved = float(np.abs(after - before).mean())
            if moved > 0.01:
                print(f"{name:10s} WARNING the picture changed during the captures ({moved:.3f}); someone moved the view")
    finally:
        call(base, "POST", "/api/window/node?id=display/quality&param=debug_view", "final")
        call(base, "POST", "/api/window/animation?run=1")
    print("TOTAL " + " ".join(f"{c}={v}" for c, v in total.items()))


if __name__ == "__main__":
    main()
