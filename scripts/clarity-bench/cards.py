"""Test cards for the text clarity bench: code-like text at several pixel sizes,
light and dark themes, coloured syntax, grayscale and subpixel antialiasing, UI text
and thin lines. Generated, never captured from a screen.

A card is rendered taller than the screen (`SCROLL` more rows) so the bench can
scroll it; the screen is rows [offset, offset + height). Bands are described in
card coordinates of the final frame (offset 0).
"""

from dataclasses import dataclass

import numpy as np
from PIL import Image, ImageDraw, ImageFont

MONO = "/usr/share/fonts/TTF/JetBrainsMonoNerdFontMono-Regular.ttf"
SANS = "/usr/share/fonts/noto/NotoSans-Regular.ttf"
SCROLL = 180

THEMES = {
    "dark": dict(bg=(30, 30, 46), fg=(205, 214, 244), kw=(203, 166, 247), st=(166, 227, 161),
                 cm=(127, 132, 156), nu=(250, 179, 135), ty=(249, 226, 175), fn=(137, 180, 250)),
    "light": dict(bg=(255, 255, 255), fg=(31, 35, 40), kw=(207, 34, 46), st=(10, 48, 105),
                  cm=(110, 119, 129), nu=(5, 80, 174), ty=(149, 56, 0), fn=(130, 80, 223)),
}

CODE = [
    [("cm", "// Picks the encoder for one output and keeps its settings.")],
    [("kw", "pub fn "), ("fn", "encoding"), ("fg", "(input: &"), ("ty", "Input"), ("fg", ", cfg: &"),
     ("ty", "EncoderConfig"), ("fg", ") -> "), ("ty", "Result"), ("fg", "<"), ("ty", "String"), ("fg", "> {")],
    [("fg", "    "), ("kw", "let "), ("fg", "bitrate_kbps = cfg.bitrate * "), ("nu", "1000"),
     ("fg", "; "), ("cm", "// 30 Mbit/s by default")],
    [("fg", "    "), ("kw", "if "), ("fg", "frame.width() > "), ("nu", "2560"), ("fg", " && !cfg.sharp {"),
     ("fg", " warn!("), ("st", "\"{} is wide: {}x{}\""), ("fg", ", name, w, h); }")],
    [("fg", "    "), ("kw", "match "), ("fg", "(cfg.codec, cfg.backend) { "), ("ty", "Codec"),
     ("fg", "::H265 => "), ("st", "\"vah265enc rate-control=cbr\""), ("fg", ", _ => "), ("st", "\"x264enc\""), ("fg", " }")],
    [("fg", "    let il1|0OoQ = [rn, m, cl, d, I, l, 1, |, 0, O, o]; "), ("cm", "// confusable glyphs")],
    [("fg", "    "), ("kw", "for "), ("fg", "(i, row) "), ("kw", "in "), ("fg", "rows.iter().enumerate() { sum += row[i] * "),
     ("nu", "0.7152"), ("fg", " + row[i + 1] * "), ("nu", "0.0722"), ("fg", "; }")],
    [("fg", "    Ok(format!("), ("st", "\"{source} ! queue max-size-buffers=2 ! {encoder} ! {parser}\""), ("fg", "))")],
    [("fg", "}")],
]


@dataclass
class Band:
    name: str
    y0: int
    y1: int
    size: int  # font pixel size, 0 for lines


def _font(path, size):
    return ImageFont.truetype(path, size)


def _draw_tokens(draw, x, y, tokens, font, theme):
    for kind, text in tokens:
        draw.text((x, y), text, font=font, fill=theme[kind])
        x += draw.textlength(text, font=font)


def subpixel_render(img, x0, y0, tokens, size, theme):
    """Draws `tokens` at (x0, y0) of `img` with horizontal RGB subpixel AA: the line is
    rendered three times wider (font stretched horizontally), filtered with the
    [1 2 3 2 1]/9 LCD filter and each third column is one subpixel."""
    w, h = img.size
    line_h = int(size * 1.6)
    font = _font(MONO, size)
    tmp_w = (w - x0) * 3
    cov_img = Image.new("L", (tmp_w, line_h), 0)
    col = np.zeros((line_h, tmp_w, 3), np.float32)
    x = 0.0
    for kind, text in tokens:
        # Render at normal size into a 1x canvas, then stretch x3 with a box filter:
        # close to hinted-in-y, unhinted-in-x LCD rendering.
        adv = font.getlength(text)
        big = Image.new("L", ((int(adv) + 4) * 3, line_h * 3), 0)
        ImageDraw.Draw(big).text((0, 0), text, font=ImageFont.truetype(MONO, size * 3), fill=255)
        big = big.resize(((int(adv) + 4) * 3, line_h), Image.BOX)
        xi = int(round(x * 3))
        arr = np.asarray(big, np.float32)
        ww = min(arr.shape[1], tmp_w - xi)
        if ww <= 0:
            break
        region = np.asarray(cov_img, np.float32)
        cur = region[:, xi:xi + ww]
        new = np.maximum(cur, arr[:, :ww])
        region = region.copy()
        region[:, xi:xi + ww] = new
        cov_img = Image.fromarray(region.astype(np.uint8))
        mask = arr[:, :ww] > 0
        col[:, xi:xi + ww][mask] = theme[kind]
        x += adv
    cov = np.asarray(cov_img, np.float32) / 255.0
    k = np.array([1, 2, 3, 2, 1], np.float32) / 9.0
    cov = np.apply_along_axis(lambda r: np.convolve(r, k, mode="same"), 1, cov)
    n = tmp_w // 3
    cov = cov[:, : n * 3].reshape(line_h, n, 3)
    # Colour per output pixel: the colour of the middle subpixel's token, else any.
    c = col[:, : n * 3].reshape(line_h, n, 3, 3).max(axis=2)
    bg = np.array(theme["bg"], np.float32)
    base = np.asarray(img, np.float32)
    ys, ye = y0, min(y0 + line_h, h)
    xs, xe = x0, min(x0 + n, w)
    cov = cov[: ye - ys, : xe - xs]
    c = c[: ye - ys, : xe - xs]
    c = np.where(c.sum(axis=2, keepdims=True) > 0, c, bg)
    out = base.copy()
    out[ys:ye, xs:xe] = base[ys:ye, xs:xe] * (1 - cov) + c * cov
    img.paste(Image.fromarray(out.clip(0, 255).astype(np.uint8)))


def make(width, height, theme_name):
    """The card (RGB, `height + SCROLL` rows) and its bands (final frame coordinates)."""
    theme = THEMES[theme_name]
    total = height + SCROLL
    img = Image.new("RGB", (width, total), theme["bg"])
    draw = ImageDraw.Draw(img)
    bands = []
    # Bands in order; heights scale with the screen so 1440p shows more lines.
    plan = [("gray10", 10), ("gray11", 11), ("gray12", 12), ("gray13", 13), ("gray14", 14),
            ("gray16", 16), ("lcd12", 12), ("lcd14", 14), ("ui13", 13), ("lines", 0)]
    band_h = height // len(plan)
    y = 0
    for name, size in plan:
        y0 = y
        y1 = y0 + band_h
        if size == 0:
            _lines(img, y0, y1, width, theme)
        else:
            line_h = int(round(size * 1.45))
            yy = y0 + 2
            i = 0
            while yy + line_h <= y1 - 2:
                tokens = CODE[i % len(CODE)]
                # Repeat the line across the screen so wider screens fill up.
                xs = 8
                while xs < width - 50:
                    if name.startswith("lcd"):
                        subpixel_render(img, xs, yy, tokens, size, theme)
                    elif name.startswith("ui"):
                        f = _font(SANS, size)
                        text = "File  Edit  Selection  View  Go  Run  Terminal  Help   Settings > Text Editor > Font Size (px) 13"
                        draw.text((xs, yy), text, font=f, fill=theme["fg"])
                    else:
                        _draw_tokens(draw, xs, yy, tokens, _font(MONO, size), theme)
                    xs += int(_font(MONO, size).getlength("x") * 112) + 24
                yy += line_h
                i += 1
        bands.append(Band(name, y0, y1, size))
        y = y1
    # Rows past the screen (scrolled in): repeat the top of the card.
    img_arr = np.asarray(img).copy()
    img_arr[height:total] = img_arr[0:SCROLL]
    return img_arr, bands


def _lines(img, y0, y1, width, theme):
    a = np.asarray(img).copy()
    fg = np.array(theme["fg"], np.uint8)
    h = y1 - y0
    # Left: 1 px horizontal lines every 2, 3 and 4 px; then vertical; then a checker;
    # then coloured 1 px lines (syntax colours) on the background.
    q = width // 5
    for i, step in enumerate((2, 3, 4)):
        for yy in range(y0 + 4, y1 - 4, step):
            a[yy, i * q // 3 + 8: (i + 1) * q // 3, :] = fg
    for i, step in enumerate((2, 3, 4)):
        x0 = q + i * q // 3 + 8
        for xx in range(x0, q + (i + 1) * q // 3, step):
            a[y0 + 4: y1 - 4, xx, :] = fg
    yy, xx = np.mgrid[y0 + 4: y1 - 4, 2 * q + 8: 3 * q]
    chk = ((yy + xx) % 2 == 0)
    a[y0 + 4: y1 - 4, 2 * q + 8: 3 * q][chk] = fg
    colours = [theme[k] for k in ("kw", "st", "nu", "ty", "fn", "cm")]
    for j, yy in enumerate(range(y0 + 4, y1 - 4, 3)):
        a[yy, 3 * q + 8: 4 * q, :] = colours[j % len(colours)]
    for j, xx in enumerate(range(4 * q + 8, width - 8, 3)):
        a[y0 + 4: y1 - 4, xx, :] = colours[j % len(colours)]
    img.paste(Image.fromarray(a))


if __name__ == "__main__":
    import sys
    out = sys.argv[1]
    for (w, h) in ((1920, 1080), (2560, 1440)):
        for t in THEMES:
            arr, bands = make(w, h, t)
            Image.fromarray(arr[:h]).save(f"{out}/card-{w}x{h}-{t}.png")
            print(w, h, t, [(b.name, b.y0, b.y1) for b in bands])
