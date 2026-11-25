"""How a monitor shown smaller than 1:1 loses text, and what helps: the headset's
sampler (one bilinear tap, or a 2x2 supersample as a model of the compositor's
QUALITY_SUPER_SAMPLING, with or without a light sharpening) against a good
downscale on the PC (Lanczos) shown 1:1. A model: the compositor's real filters are
not published; the codec is left out (a still picture loses little, see bench.py),
the 4:2:0 round trip is kept.

`s` is headset pixels per monitor pixel (1.0 is "1:1"); `phase` is where the
headset's pixel grid falls on the monitor's (it moves with the head).

Usage: python3 downscale.py OUT_DIR
"""

import json
import os
import sys

import numpy as np
from PIL import Image

sys.path.insert(0, os.path.dirname(__file__))
import cards  # noqa: E402
import metrics  # noqa: E402


def through_420(rgb):
    y, u, v = metrics.rgb_to_yuv(rgb)
    h, w = y.shape
    return metrics.yuv_to_rgb(y, metrics.up420(metrics.down420(u), (h, w)),
                              metrics.up420(metrics.down420(v), (h, w)))


def sample(img, s, phase, taps):
    """The headset's view of `img` at `s` headset pixels per image pixel: `taps`
    is 1 (one bilinear tap per pixel) or 2 (2x2 taps over the pixel's footprint)."""
    h, w = img.shape[:2]
    ho, wo = int(round(h * s)), int(round(w * s))
    out = np.zeros((ho, wo, img.shape[2]), np.float64)
    offs = [0.0] if taps == 1 else [-0.25, 0.25]
    for dy in offs:
        for dx in offs:
            ys = (np.arange(ho) + 0.5 + dy) / s - 0.5 + phase
            xs = (np.arange(wo) + 0.5 + dx) / s - 0.5 + phase
            out += metrics.bilinear(img.astype(np.float64), ys, xs)
    return out / len(offs) ** 2


def sharpen(img, amount=0.35):
    """A light 3x3 unsharp mask (a model of QUALITY_SHARPENING)."""
    p = np.pad(img, ((1, 1), (1, 1), (0, 0)), mode="edge")
    blur = sum(p[i:i + img.shape[0], j:j + img.shape[1]] for i in range(3) for j in range(3)) / 9
    return np.clip(img + amount * (img - blur), 0, 255)


def lanczos_matrix(n_in, n_out, s, phase, a=3):
    """Weights of a Lanczos-`a` resample from `n_in` to `n_out` samples at `s`
    output samples per input sample, the grid moved by `phase` input samples
    (support widened when shrinking, as a good scaler does)."""
    scale = min(s, 1.0)
    x = (np.arange(n_out) + 0.5) / s - 0.5 + phase
    j = np.arange(n_in)
    d = (j[None, :] - x[:, None]) * scale
    wgt = np.sinc(d) * np.sinc(d / a) * (np.abs(d) < a)
    return wgt / wgt.sum(axis=1, keepdims=True)


def lanczos(rgb, s, phase=0.0):
    h, w = rgb.shape[:2]
    ry = lanczos_matrix(h, int(round(h * s)), s, phase)
    rx = lanczos_matrix(w, int(round(w * s)), s, phase)
    f = rgb.astype(np.float64)
    return np.stack([ry @ f[..., c] @ rx.T for c in range(f.shape[2])], -1)


def score(ref, got, bg):
    ry = metrics.rgb_to_yuv(np.clip(ref, 0, 255).astype(np.uint8))[0]
    gy = metrics.rgb_to_yuv(np.clip(got, 0, 255).astype(np.uint8))[0]
    bgy = metrics.rgb_to_yuv(np.array([[bg]], np.uint8))[0][0, 0]
    mask = metrics.text_mask(ry, bgy)
    keep, _ = metrics.edge(ry, gy, mask)
    return dict(psnr_y_text=round(metrics.psnr(ry, gy, mask), 2),
                ssim_y=round(float(metrics.ssim_map(ry, gy).mean()), 4),
                edge_keep=round(keep, 3))


def main():
    out = sys.argv[1]
    rows = []
    for (w, h) in ((1920, 1080),):
        for theme in ("dark", "light"):
            rgb, _ = cards.make(w, h, theme)
            rgb = np.ascontiguousarray(rgb[:h])
            bg = cards.THEMES[theme]["bg"]
            sent = through_420(rgb)
            for s in (0.6, 0.7, 0.85, 1.0):
                pc = through_420(np.clip(np.round(lanczos(rgb, s)), 0, 255).astype(np.uint8))
                for phase in (0.0, 0.5):
                    # What an ideal sampler would show at this phase.
                    ref = lanczos(rgb, s, phase)
                    r = dict(card=f"{w}x{h}-{theme}", s=s, phase=phase)
                    if not os.environ.get("PC_ONLY"):
                        a = sample(sent, s, phase, 1)
                        b = sample(sent, s, phase, 2)
                        r["bilinear"] = score(ref, a, bg)
                        r["ss2x2"] = score(ref, b, bg)
                        r["ss2x2+sharp"] = score(ref, sharpen(b), bg)
                        r["bilinear+sharp"] = score(ref, sharpen(a), bg)
                    # The PC downscales well, the headset shows it 1:1 (at the same
                    # phase: `phase` monitor pixels are `phase * s` pixels of the
                    # smaller picture).
                    p1 = sample(pc, 1.0, phase * s, 1)
                    r["pc-lanczos"] = score(ref, p1, bg)
                    r["pc-lanczos+sharp"] = score(ref, sharpen(p1), bg)
                    r["pc-lanczos+ss"] = score(ref, sample(pc, 1.0, phase * s, 2), bg)
                    rows.append(r)
                    print(json.dumps(r), flush=True)
    with open(os.path.join(out, "downscale.json"), "w") as f:
        json.dump(rows, f, indent=1)


if __name__ == "__main__":
    main()
