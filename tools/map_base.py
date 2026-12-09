# Renders the Altify M.A.P base map from scatter.json + locations.json (map_locations.py): every
# script coordinate is a spot of land, blurred into land masses. Code only.
# Writes base.png (to look at) and altmap-base.bin (what the plugin loads: "AMB1", u32 w, u32 h,
# f32 min_x, min_y, max_x, max_y, then w*h bytes of land intensity, row 0 = north).
# usage: python map_base.py <dir with scatter.json and locations.json> [size]   (needs Pillow)
import json, os, struct, sys
from PIL import Image, ImageDraw, ImageFilter

D = sys.argv[1]
N = int(sys.argv[2]) if len(sys.argv) > 2 else 1024
pts = [tuple(p) for p in json.load(open(os.path.join(D, "scatter.json")))]
pts += [(e["x"], e["y"]) for e in json.load(open(os.path.join(D, "locations.json"), encoding="utf-8"))["locations"]]
xs, ys = sorted(p[0] for p in pts), sorted(p[1] for p in pts)
q = lambda v, f: v[int(f * (len(v) - 1))]
lo_x, hi_x, lo_y, hi_y = q(xs, 0.002), q(xs, 0.998), q(ys, 0.002), q(ys, 0.998)
span = max(hi_x - lo_x, hi_y - lo_y) * 1.12
cx, cy = (lo_x + hi_x) / 2, (lo_y + hi_y) / 2
min_x, max_x, min_y, max_y = cx - span / 2, cx + span / 2, cy - span / 2, cy + span / 2
img = Image.new("L", (N, N), 0)
d = ImageDraw.Draw(img)
r = max(1, N // 512)
for x, y in pts:
    px, py = (x - min_x) / span * N, (max_y - y) / span * N
    d.ellipse([px - r, py - r, px + r, py + r], fill=255)
wide = img.filter(ImageFilter.GaussianBlur(N / 90)).point(lambda v: min(255, v * 9))
near = img.filter(ImageFilter.GaussianBlur(N / 400)).point(lambda v: min(255, v * 4))
land = Image.blend(wide, near, 0.35)
open(os.path.join(D, "altmap-base.bin"), "wb").write(b"AMB1" + struct.pack("<II4f", N, N, min_x, min_y, max_x, max_y) + land.tobytes())
land.convert("RGB").save(os.path.join(D, "base.png"))
print("altmap-base.bin", N, "x", N, "->", D)
