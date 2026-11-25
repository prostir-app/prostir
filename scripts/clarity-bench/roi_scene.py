"""The scene of the ROI bench: typing into a text field on a test card while a video
plays in a corner, as a desktop would hand it to Prostir.

The screen is a clarity card (`cards.py`). On it:
  - a text field; two lines of code are typed into it at about 10 characters a
    second with a natural rhythm; the caret stays on while typing and blinks every
    0.5 s when idle;
  - a video in the bottom right corner (a panning textured picture with a moving
    disc), a new picture every second tick (30 frames/s), or no video.
The desktop sends a frame only when something changed (damage), on the 60 Hz grid,
with the changed rectangles, as KWin (`spa_meta_region`) and Hyprland
(`copy_with_damage`) do. `fill` sends every tick instead (a source without damage).

Timeline: 1 s of video only; typing (about 8 s); 4 s of pause. 0.7 s into the pause
one frame is marked `refine`: the refinement under test is applied to it (with no
video it is the last picture sent again, as Prostir's `picture_again`).
"""

import math
from functools import lru_cache

import numpy as np
from PIL import Image, ImageDraw, ImageFilter, ImageFont

import cards
import metrics

LINES = [
    "let total: f64 = items.iter().map(|it| it.price).sum();",
    'println!("{total:.2} il1| 0O rn m");',
]
TEXT = "\n".join(LINES)
CPS = 10
FONT_PX = 14
START = 60          # typing starts at this tick (1 s)
REFINE_AFTER = 42   # ticks after the last key (0.7 s)
PAUSE = 240         # ticks of pause after the last key (4 s)
BLINK = 30          # caret blink half period, ticks
FIELD_BG = {"dark": (24, 24, 37), "light": (246, 248, 250)}


def align(v, a=16, up=False):
    return (v + a - 1) // a * a if up else v // a * a


def snap(rect, w, h, a=16):
    """The rectangle grown to the encoder's block grid, inside the frame."""
    x, y, rw, rh = rect
    x0, y0 = max(0, align(x, a)), max(0, align(y, a))
    x1, y1 = min(w, align(x + rw, a, True)), min(h, align(y + rh, a, True))
    return (x0, y0, x1 - x0, y1 - y0)


def union(rects):
    x0 = min(r[0] for r in rects)
    y0 = min(r[1] for r in rects)
    x1 = max(r[0] + r[2] for r in rects)
    y1 = max(r[1] + r[3] for r in rects)
    return (x0, y0, x1 - x0, y1 - y0)


def overlap(a, b):
    w = min(a[0] + a[2], b[0] + b[2]) - max(a[0], b[0])
    h = min(a[1] + a[3], b[1] + b[3]) - max(a[1], b[1])
    return max(w, 0) * max(h, 0)


def area(r):
    return r[2] * r[3]


def to_nv12(rgb):
    """RGB patch (even size) to its Y plane and interleaved UV plane."""
    y, u, v = metrics.rgb_to_yuv(rgb)
    u2, v2 = metrics.down420(u), metrics.down420(v)
    uv = np.stack([u2, v2], axis=-1).reshape(u2.shape[0], -1)
    return y, uv


class Scene:
    def __init__(self, width, height, theme, video=True, fill=False, seed=7):
        self.w, self.h, self.theme_name = width, height, theme
        self.video, self.fill, self.seed = video, fill, seed
        self.th = cards.THEMES[theme]
        card, _ = cards.make(width, height, theme)
        self.base = np.ascontiguousarray(card[:height])
        self.font = ImageFont.truetype(cards.MONO, FONT_PX)
        self.adv = self.font.getlength("x")
        self.line_h = int(round(FONT_PX * 1.6))
        self.pad = 12
        cols = max(len(line) for line in LINES) + 2
        fw = align(int(cols * self.adv) + 2 * self.pad, 16, True)
        fh = align(len(LINES) * self.line_h + 2 * self.pad, 16, True)
        self.field = (160, align(int(height * 0.3)), fw, fh)
        self.field_bg = FIELD_BG[theme]
        self.field_bg_y = int(metrics.rgb_to_yuv(np.array([[self.field_bg]], np.uint8))[0][0, 0])
        self.card_bg_y = int(metrics.rgb_to_yuv(np.array([[self.th["bg"]]], np.uint8))[0][0, 0])
        vw, vh = (640, 360) if width >= 2560 else (480, 270)
        self.video_box = (width - vw - 32, height - vh - 32, vw, vh)
        rng = np.random.default_rng(seed)
        tw, th = vw + 1600, vh + 600
        small = rng.integers(0, 256, (th // 24, tw // 24, 3), dtype=np.uint8)
        tex = np.asarray(Image.fromarray(small).resize((tw, th), Image.BICUBIC), np.float32)
        fine = Image.fromarray(rng.integers(0, 256, (th, tw), dtype=np.uint8)).filter(ImageFilter.GaussianBlur(1.2))
        tex += (np.asarray(fine, np.float32)[..., None] - 128) * 0.5
        self.texture = np.clip(tex, 0, 255).astype(np.uint8)
        self.frames, self.keys = self._timeline()
        self._static_mask = None

    # Positions in the field.

    def pos(self, n):
        """(row, column) of the caret after `n` characters typed."""
        s = TEXT[:n]
        row = s.count("\n")
        return row, len(s) - (s.rfind("\n") + 1)

    def caret_rect(self, n):
        fx, fy, _, _ = self.field
        row, col = self.pos(n)
        return (fx + self.pad + int(col * self.adv), fy + self.pad + row * self.line_h, 2, self.line_h)

    def cell_rect(self, i):
        """Where character `i` lands (before the caret moves past it)."""
        fx, fy, _, _ = self.field
        row, col = self.pos(i)
        x0 = fx + self.pad + int(math.floor(col * self.adv))
        x1 = fx + self.pad + int(math.ceil((col + 1) * self.adv))
        return (x0, fy + self.pad + row * self.line_h, x1 - x0, self.line_h)

    # Pictures.

    @lru_cache(maxsize=None)
    def field_rgb(self, n, caret):
        fx, fy, fw, fh = self.field
        img = Image.new("RGB", (fw, fh), self.field_bg)
        d = ImageDraw.Draw(img)
        d.rectangle((0, 0, fw - 1, fh - 1), outline=self.th["cm"])
        for r, line in enumerate(TEXT[:n].split("\n")):
            d.text((self.pad, self.pad + r * self.line_h + 3), line, font=self.font, fill=self.th["fg"])
        if caret:
            x, y, w, h = self.caret_rect(n)
            d.rectangle((x - fx, y - fy, x - fx + w - 1, y - fy + h - 1), fill=self.th["fg"])
        return np.asarray(img)

    @lru_cache(maxsize=None)
    def field_nv12(self, n, caret):
        return to_nv12(self.field_rgb(n, caret))

    def video_rgb(self, j):
        _, _, vw, vh = self.video_box
        tw, th = self.texture.shape[1], self.texture.shape[0]
        ox, oy = (3 * j) % (tw - vw), (j // 2) % (th - vh)
        pic = self.texture[oy:oy + vh, ox:ox + vw].copy()
        cx = vw / 2 + vw / 3 * math.sin(j / 20)
        cy = vh / 2 + vh / 3 * math.cos(j / 15)
        yy, xx = np.mgrid[0:vh, 0:vw]
        pic[(xx - cx) ** 2 + (yy - cy) ** 2 < 45 ** 2] = (240, 200, 40)
        return pic

    @lru_cache(maxsize=None)
    def video_nv12(self, j):
        return to_nv12(self.video_rgb(j))

    def first_rgb(self):
        rgb = self.base.copy()
        fx, fy, fw, fh = self.field
        rgb[fy:fy + fh, fx:fx + fw] = self.field_rgb(0, True)
        if self.video:
            vx, vy, vw, vh = self.video_box
            rgb[vy:vy + vh, vx:vx + vw] = self.video_rgb(0)
        return rgb

    def static_mask(self, y0):
        """Text and line pixels of the card outside the field and the video."""
        if self._static_mask is None:
            m = metrics.text_mask(y0, self.card_bg_y)
            for (x, y, w, h) in (self.field, self.video_box):
                m[max(0, y - 2):y + h + 2, max(0, x - 2):x + w + 2] = False
            self._static_mask = m
        return self._static_mask

    # What happens when.

    def _timeline(self):
        rng = np.random.default_rng(self.seed + 1)
        keys, t = [], float(START)
        for _ in TEXT:
            k = int(round(t))
            keys.append(max(k, keys[-1] + 1) if keys else k)
            t += 60 / CPS * (1 + rng.uniform(-0.35, 0.35))
        last = keys[-1]
        refine_at, end = last + REFINE_AFTER, last + PAUSE
        at_key = {k: i for i, k in enumerate(keys)}
        frames = []
        n, caret, last_key, vj = 0, True, 0, 0
        for k in range(end + 1):
            damage, typed = [], None
            if k in at_key:
                i = at_key[k]
                if TEXT[i] == "\n":
                    damage += [self.caret_rect(i), self.caret_rect(i + 1)]
                else:
                    damage.append(union([self.cell_rect(i), self.caret_rect(i), self.caret_rect(i + 1)]))
                    typed = i
                n, caret, last_key = i + 1, True, k
            elif k > 0 and (k - last_key) >= BLINK and (k - last_key) % BLINK == 0:
                caret = not caret
                damage.append(self.caret_rect(n))
            if self.video and k > 0 and k % 2 == 0:
                vj = k // 2
                damage.append(self.video_box)
            refine = k == refine_at
            if k == 0 or damage or refine or self.fill:
                frames.append(dict(k=k, t=k / 60, n=n, caret=caret, vj=vj, damage=damage,
                                   typed=typed, refine=refine))
        return frames, keys

    def shown_at(self, k):
        """Index of the frame on screen at tick `k` (the last one sent by then)."""
        lo, hi = 0, len(self.frames) - 1
        while lo < hi:
            mid = (lo + hi + 1) // 2
            if self.frames[mid]["k"] <= k:
                lo = mid
            else:
                hi = mid - 1
        return lo


class Painter:
    """The screen as NV12, patched frame by frame (only the field and the video
    change)."""

    def __init__(self, scene):
        self.s = scene
        y, u, v = metrics.rgb_to_yuv(scene.first_rgb())
        self.y0 = y.copy()
        u2, v2 = metrics.down420(u), metrics.down420(v)
        self.y = y
        self.uv = np.ascontiguousarray(np.stack([u2, v2], axis=-1).reshape(u2.shape[0], -1))
        self.state = (0, True, 0)

    def prepare(self):
        """Makes every patch before the first frame goes in (kept by the scene), so
        the pace is the encoder's alone."""
        for f in self.s.frames:
            self.s.field_nv12(f["n"], f["caret"])
            if self.s.video:
                self.s.video_nv12(f["vj"])

    def _patch(self, box, yuv):
        x, y, w, h = box
        py, puv = yuv
        self.y[y:y + h, x:x + w] = py
        self.uv[y // 2:(y + h) // 2, x:x + w] = puv

    def frame(self, f):
        n, caret, vj = f["n"], f["caret"], f["vj"]
        if (n, caret) != self.state[:2]:
            self._patch(self.s.field, self.s.field_nv12(n, caret))
        if self.s.video and vj != self.state[2]:
            self._patch(self.s.video_box, self.s.video_nv12(vj))
        self.state = (n, caret, vj)
        return self.y.tobytes() + self.uv.tobytes()
