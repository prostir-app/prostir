"""Crops of decoded frames next to the original, to check the numbers by eye.

Usage: python3 crops.py OUT_DIR WIDTH HEIGHT THEME SETTING...
SETTING is codec:backend:mbit:tu, e.g. h265:va:33:6
"""

import os
import sys

import numpy as np
from PIL import Image

sys.path.insert(0, os.path.dirname(__file__))
import bench  # noqa: E402
import cards  # noqa: E402
import metrics  # noqa: E402


def rgb_of(yuv, h, w):
    y, u, v = yuv
    return np.clip(metrics.yuv_to_rgb(y, metrics.up420(u, (h, w)), metrics.up420(v, (h, w))), 0, 255).astype(np.uint8)


def main():
    out, w, h, theme = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), sys.argv[4]
    target, bands = cards.make(w, h, theme)
    other = np.ascontiguousarray(target[:, ::-1])
    by = {b.name: b for b in bands}
    box = (8, by["gray12"].y0 + 4, 8 + 420, by["gray12"].y0 + 4 + 60)
    box2 = (8, by["lcd12"].y0 + 4, 8 + 420, by["lcd12"].y0 + 4 + 40)
    rows = []

    def crop(rgb):
        a = rgb[box[1]:box[3], box[0]:box[2]]
        b = rgb[box2[1]:box2[3], box2[0]:box2[2]]
        return np.concatenate([a, b], 0)

    orig = target[:h]
    y, u, v = metrics.rgb_to_yuv(orig)
    rows.append(("original", crop(orig)))
    rows.append(("4:2:0 only", crop(rgb_of((y, metrics.down420(u), metrics.down420(v)), h, w))))
    frames = bench.scenario()
    for s in sys.argv[5:]:
        codec, backend, mbit, tu = s.split(":")
        cfg = dict(codec=codec, backend=backend, kbps=int(mbit) * 1000, tu=int(tu))
        path = os.path.join(out, "streams", "crop." + bench.encoder(**cfg)[3])
        bench.run(target, other, w, h, cfg, path, None, frames)
        dec = bench.decode(path, bench.encoder(**cfg)[3], w, h, "420")
        os.remove(path)
        for k, (lbl, *_r) in enumerate(frames):
            if lbl in ("switch", "still key"):
                rows.append((f"{s} {lbl}", crop(rgb_of(dec[k], h, w))))
    img = np.concatenate([np.pad(r, ((0, 4), (0, 0), (0, 0)), constant_values=128) for _, r in rows], 0)
    name = os.path.join(out, f"crops-{w}x{h}-{theme}.png")
    Image.fromarray(img).resize((img.shape[1] * 3, img.shape[0] * 3), Image.NEAREST).save(name)
    print(name, [n for n, _ in rows])


if __name__ == "__main__":
    main()
