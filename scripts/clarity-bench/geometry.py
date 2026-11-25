"""Monitor pixels per degree at Prostir's default placement against the headset's,
and the size that makes one monitor pixel one headset pixel ("1:1").

Defaults from prostir-layout: METRES_PER_PIXEL = 1.25 / 2560, the monitors' edges
on a circle of RADIUS = 1.1 m around the eye. A flat monitor's centre is then
sqrt(R^2 - (w/2)^2) away.
"""

import math

MPP = 1.25 / 2560
R = 1.1
PPD = {"Quest 3": 25.0, "Quest 3S / Quest 2": 20.0}

MONITORS = [("1920x1080", 1920, 1080), ("2560x1440", 2560, 1440), ("3440x1440", 3440, 1440),
            ("1440x2560 (вертикальний)", 1440, 2560), ("3840x2160", 3840, 2160)]


def default(w, h):
    width = w * MPP
    d = math.sqrt(R * R - (width / 2) ** 2)
    ppd_c = 1 / math.degrees(math.atan(MPP / d))
    # At the left and right edge: the eye sees a pixel there at R, at an angle.
    x = width / 2
    dtheta_dx = d / (d * d + x * x)
    ppd_e = 1 / math.degrees(dtheta_dx * MPP)
    wdeg = math.degrees(2 * math.asin(width / 2 / R))
    hdeg = math.degrees(2 * math.atan(h * MPP / 2 / d))
    return d, ppd_c, ppd_e, wdeg, hdeg


def one_to_one(w, h, ppd):
    """Flat monitor: the angle of a pixel at its centre is 1/ppd degrees. Angular
    size does not depend on the distance; at the default circle (edges at R) the
    centre distance and pixel size follow."""
    a = math.tan(math.radians(1 / ppd))  # metres per pixel per metre of distance
    wdeg = math.degrees(2 * math.atan(w / 2 * a))
    hdeg = math.degrees(2 * math.atan(h / 2 * a))
    # Edges on the circle of radius R: d^2 + (w a d / 2)^2 = R^2.
    d = R / math.sqrt(1 + (w * a / 2) ** 2)
    mpp = a * d
    cyl = w / ppd  # on a cylinder around the eye every pixel is 1/ppd degrees
    return wdeg, hdeg, d, mpp, cyl


if __name__ == "__main__":
    print("Default placement")
    for name, w, h in MONITORS:
        d, c, e, wd, hd = default(w, h)
        print(f"{name:28s} centre {d:.2f} m, {c:.1f} px/deg centre ({25 / c:.2f} headset px per px), "
              f"{e:.1f} at the edges; {wd:.0f} x {hd:.0f} deg")
    for dev, ppd in PPD.items():
        print(f"1:1 for {dev} ({ppd} px/deg)")
        for name, w, h in MONITORS:
            wd, hd, d, mpp, cyl = one_to_one(w, h, ppd)
            print(f"{name:28s} flat {wd:.0f} x {hd:.0f} deg; at the circle R={R}: centre {d:.2f} m, "
                  f"{mpp * 1000:.3f} mm/px (x{mpp / MPP:.2f} of today), {w * mpp:.2f} x {h * mpp:.2f} m; "
                  f"curved around the eye {cyl:.0f} deg wide; at today's size the centre at "
                  f"{MPP / math.tan(math.radians(1 / ppd)):.2f} m")
