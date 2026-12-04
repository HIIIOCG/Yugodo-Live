"""Run Yugo's compositor (preset.blend) on fx's synthetic inputs.

Read-only use of the preset: the file is opened, changed in memory and never
saved. Run in background mode, for example:

    blender --background --factory-startup <preset.blend> \
        --python tools/blender_yugo_compare.py -- <io dir> [CPU|GPU [suffix]]

<io dir> holds what `fx-blender-compare export` wrote (meta.txt, in_*.f32);
this script adds blender_<config>.f32 for every configuration: raw
little-endian f32 RGBA, rows top first, linear (scene linear, no view
transform).

The Render Layers outputs (Image, Depth, AO) and every Cryptomatte output
(Matte, Pick) are rerouted to image nodes holding the inputs, so the
MainFX graph itself runs unchanged. One effect at a time is isolated by
setting the other effects' Mix values to 0, which is how Yugo turns an
effect off.
"""

import os
import sys

import bpy
import numpy as np

args = sys.argv[sys.argv.index("--") + 1:]
io_dir = args[0]
device = args[1] if len(args) > 1 else None
width, height = map(int, open(os.path.join(io_dir, "meta.txt")).read().split())

MIX = {
    "sep_shadow": "SeparatedShadows_Mix",
    "sep_rim": "SeparatedRim_Mix",
    "ao": "MainFX_AmbientOcclusion_Mix",
    "scene_blend": "MainFX_SceneColorBlend_Mix",
    "tint": "MainFX_GradientColor_Mix",
    "rim_light": "MainFX_RimLight_Mix",
    "drop_shadow": "MainFX_SeconderyShadow_Mix",
    "dark_halo": "MainFX_DarkBloom_Mix",
    "light_halo": "MainFX_LightBloom_Mix",
}
EFFECTS = list(MIX)
CONFIGS = [("off", [])] + [(f"{i + 1}_{e}", [e]) for i, e in enumerate(EFFECTS)] + [("all", EFFECTS)]


def image(name, channels, colorspace):
    data = np.fromfile(os.path.join(io_dir, name), dtype="<f4").reshape(height, width, channels)
    if channels == 1:
        data = np.concatenate([np.repeat(data, 3, axis=2), np.ones((height, width, 1), "f4")], axis=2)
    data = np.ascontiguousarray(data[::-1])  # Blender images start at the bottom row
    img = bpy.data.images.new(name, width, height, alpha=True, float_buffer=True)
    img.colorspace_settings.name = colorspace
    img.pixels.foreach_set(data.ravel())
    img.update()
    return img


sc = bpy.context.scene
tree = sc.compositing_node_group
render_layers = next(n for n in tree.nodes if n.bl_idname == "CompositorNodeRLayers")


def image_node(img):
    node = tree.nodes.new("CompositorNodeImage")
    node.image = img
    return node.outputs["Image"]


color = image_node(image("in_color.f32", 4, "Linear Rec.709"))
sources = {
    "Image": color,
    "Depth": image_node(image("in_depth.f32", 1, "Non-Color")),
    "Ambient Occlusion": image_node(image("in_ao.f32", 1, "Non-Color")),
    "Matte": image_node(image("in_mask.f32", 1, "Non-Color")),
    "Pick": image_node(image("in_pick.f32", 4, "Non-Color")),
}
relinked = 0
for link in list(tree.links):
    node = link.from_node
    if node == render_layers or node.bl_idname == "CompositorNodeCryptomatteV2":
        tree.links.new(sources[link.from_socket.name], link.to_socket)
        relinked += 1
print("relinked", relinked, "links")

mix_nodes = {}
for node in tree.nodes:
    for key, label in MIX.items():
        if node.label == label:
            mix_nodes[key] = node
assert len(mix_nodes) == len(MIX), sorted(mix_nodes)
preset_mix = {k: n.outputs[0].default_value for k, n in mix_nodes.items()}
print("preset mix", preset_mix)

# Nothing to render but the compositor: hide the scene, one sample.
for obj in sc.objects:
    obj.hide_render = True
sc.render.resolution_x = width
sc.render.resolution_y = height
sc.render.resolution_percentage = 100
sc.eevee.taa_render_samples = 1
sc.render.use_compositing = True
if device:
    sc.render.compositor_device = device
print("compositor device", sc.render.compositor_device, "precision", sc.render.compositor_precision)
settings = sc.render.image_settings
settings.file_format = "OPEN_EXR"
settings.color_depth = "32"
settings.exr_codec = "ZIP"
settings.color_mode = "RGBA"

# Output name suffix: third argument, else "_cpu" / "_gpu" when a device was given.
suffix = args[2] if len(args) > 2 else ("" if not device else f"_{device.lower()}")
for name, effects in CONFIGS:
    for key, node in mix_nodes.items():
        node.outputs[0].default_value = preset_mix[key] if key in effects else 0.0
    path = os.path.join(io_dir, f"blender_{name}{suffix}.exr")
    sc.render.filepath = path
    bpy.ops.render.render(write_still=True)
    out = bpy.data.images.load(path)
    out.colorspace_settings.name = "Linear Rec.709"
    pixels = np.empty(width * height * 4, "f4")
    out.pixels.foreach_get(pixels)
    pixels = pixels.reshape(height, width, 4)[::-1]
    np.ascontiguousarray(pixels).astype("<f4").tofile(os.path.join(io_dir, f"blender_{name}{suffix}.f32"))
    bpy.data.images.remove(out)
    print("wrote", name)
