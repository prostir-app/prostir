"""Colour conversion and picture measures for the clarity bench (numpy only)."""

import numpy as np

# BT.709, limited range.
KR, KB = 0.2126, 0.0722
KG = 1 - KR - KB


def rgb_to_yuv(rgb):
    """RGB uint8 (H, W, 3) to full-resolution Y, U, V uint8 (limited range)."""
    f = rgb.astype(np.float32) / 255.0
    r, g, b = f[..., 0], f[..., 1], f[..., 2]
    y = KR * r + KG * g + KB * b
    u = (b - y) / (2 * (1 - KB))
    v = (r - y) / (2 * (1 - KR))
    Y = 16 + 219 * y
    U = 128 + 224 * u
    V = 128 + 224 * v
    return tuple(np.clip(np.round(c), 0, 255).astype(np.uint8) for c in (Y, U, V))


def yuv_to_rgb(Y, U, V):
    y = (Y.astype(np.float32) - 16) / 219
    u = (U.astype(np.float32) - 128) / 224
    v = (V.astype(np.float32) - 128) / 224
    r = y + 2 * (1 - KR) * v
    b = y + 2 * (1 - KB) * u
    g = (y - KR * r - KB * b) / KG
    return np.clip(np.stack([r, g, b], -1) * 255, 0, 255)


def down420(c):
    """Chroma plane averaged over 2x2 (what a plain converter does)."""
    c = c.astype(np.float32)
    return np.round((c[0::2, 0::2] + c[1::2, 0::2] + c[0::2, 1::2] + c[1::2, 1::2]) / 4).astype(np.uint8)


def up420(c, shape):
    """Chroma plane back to full size, bilinear (centre sited), as a GPU sampler does."""
    h, w = shape
    c = c.astype(np.float32)
    ys = (np.arange(h) + 0.5) / 2 - 0.5
    xs = (np.arange(w) + 0.5) / 2 - 0.5
    return bilinear(c, ys, xs)


def bilinear(img, ys, xs):
    """Samples `img` (H, W[, C]) at rows `ys` and columns `xs` (pixel centres at
    integers), clamping at the edges: one tap of a GPU's bilinear filter."""
    h, w = img.shape[:2]
    ys = np.clip(ys, 0, h - 1)
    xs = np.clip(xs, 0, w - 1)
    y0 = np.floor(ys).astype(int)
    x0 = np.floor(xs).astype(int)
    y1 = np.minimum(y0 + 1, h - 1)
    x1 = np.minimum(x0 + 1, w - 1)
    fy = (ys - y0)[:, None]
    fx = (xs - x0)[None, :]
    if img.ndim == 3:
        fy = fy[..., None]
        fx = fx[..., None]
    a = img[y0][:, x0]
    b = img[y0][:, x1]
    c = img[y1][:, x0]
    d = img[y1][:, x1]
    return (a * (1 - fx) + b * fx) * (1 - fy) + (c * (1 - fx) + d * fx) * fy


def psnr(a, b, mask=None):
    d = a.astype(np.float64) - b.astype(np.float64)
    if mask is not None:
        d = d[mask]
    mse = np.mean(d * d)
    return 99.0 if mse <= 1e-10 else 10 * np.log10(255.0 ** 2 / mse)


def _box(x, r):
    """Mean over a (2r+1)^2 window via an integral image (valid region only)."""
    k = 2 * r + 1
    s = np.cumsum(np.cumsum(np.pad(x, ((1, 0), (1, 0))), 0), 1)
    return (s[k:, k:] - s[:-k, k:] - s[k:, :-k] + s[:-k, :-k]) / (k * k)


def ssim_map(a, b, r=3):
    """SSIM with a 7x7 uniform window (as scikit-image's default), on 0..255."""
    a = a.astype(np.float64)
    b = b.astype(np.float64)
    c1, c2 = (0.01 * 255) ** 2, (0.03 * 255) ** 2
    ma, mb = _box(a, r), _box(b, r)
    va = _box(a * a, r) - ma * ma
    vb = _box(b * b, r) - mb * mb
    cov = _box(a * b, r) - ma * mb
    n = (2 * r + 1) ** 2
    va, vb, cov = va * n / (n - 1), vb * n / (n - 1), cov * n / (n - 1)
    m = ((2 * ma * mb + c1) * (2 * cov + c2)) / ((ma * ma + mb * mb + c1) * (va + vb + c2))
    return np.pad(m, r, mode="edge")


def text_mask(ref_y, bg_y):
    """Pixels of glyphs and lines (differ from the background), grown by 1 px."""
    m = np.abs(ref_y.astype(np.int16) - int(bg_y)) > 8
    g = m.copy()
    g[1:] |= m[:-1]
    g[:-1] |= m[1:]
    g[:, 1:] |= m[:, :-1]
    g[:, :-1] |= m[:, 1:]
    return g


def grad(y):
    y = y.astype(np.float64)
    gx = np.zeros_like(y)
    gy = np.zeros_like(y)
    gx[:, 1:-1] = (y[:, 2:] - y[:, :-2]) / 2
    gy[1:-1] = (y[2:] - y[:-2]) / 2
    return np.hypot(gx, gy)


def edge(ref_y, dec_y, mask):
    """Sharpness kept on text: the decoded edge strength over the original's in the
    text mask (1 = as sharp, under 1 = blurred), and the RMS error of the edges."""
    gr, gd = grad(ref_y)[mask], grad(dec_y)[mask]
    keep = gd.sum() / max(gr.sum(), 1e-9)
    rmse = float(np.sqrt(np.mean((gr - gd) ** 2)))
    return float(keep), rmse


def measure(ref_rgb, ref_yuv, dec_yuv, bands, bg_rgb, chroma="420"):
    """All measures of one decoded frame against the original picture."""
    Yr, Ur, Vr = ref_yuv
    Yd, Ud, Vd = dec_yuv
    h, w = Yr.shape
    if chroma == "420":
        Uf, Vf = up420(Ud, (h, w)), up420(Vd, (h, w))
    else:
        Uf, Vf = Ud.astype(np.float32), Vd.astype(np.float32)
    rgb = yuv_to_rgb(Yd, Uf, Vf)
    bg_y = rgb_to_yuv(np.array([[bg_rgb]], np.uint8))[0][0, 0]
    mask = text_mask(Yr, bg_y)
    smap = ssim_map(Yr, Yd)
    keep, ermse = edge(Yr, Yd, mask)
    out = dict(
        psnr_y=round(psnr(Yr, Yd), 2),
        ssim_y=round(float(smap.mean()), 4),
        psnr_rgb=round(psnr(ref_rgb, rgb), 2),
        psnr_rgb_text=round(psnr(ref_rgb, rgb, mask[..., None].repeat(3, -1)), 2),
        psnr_y_text=round(psnr(Yr, Yd, mask), 2),
        chroma_text_err=round(float(np.sqrt(np.mean(
            ((Ur.astype(np.float32) - Uf) ** 2 + (Vr.astype(np.float32) - Vf) ** 2)[mask]))), 2),
        edge_keep=round(keep, 3),
        edge_rmse=round(ermse, 2),
        bands={},
    )
    for b in bands:
        sl = slice(b.y0, b.y1)
        m = mask[sl]
        out["bands"][b.name] = dict(
            psnr_y=round(psnr(Yr[sl], Yd[sl]), 2),
            ssim_y=round(float(smap[sl].mean()), 4),
            psnr_rgb_text=round(psnr(ref_rgb[sl], rgb[sl], m[..., None].repeat(3, -1)), 2),
            psnr_y_text=round(psnr(Yr[sl], Yd[sl], m), 2),
            edge_keep=round(edge(Yr[sl], Yd[sl], m)[0], 3),
        )
    return out
