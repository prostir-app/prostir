"""Text clarity bench: runs test cards through Prostir's encoder settings
(crates/prostir/src/encoder.rs, `encoding`) with GStreamer, decodes them back with
ffmpeg and measures what the headset would get.

One stream per setting, at 60 frames/s as Prostir tells the encoder, in the order a
desktop makes them (see `scenario`):
  - other text scrolls for half a second, then the screen switches to the card at
    once (a new file or tab): the first picture of new content, encoded as a P frame
    within one frame's budget ("switch");
  - nothing moves: the source's keepalive 2 s later ("switch+2s"), the keyframe the
    router asks of a still screen (3 s still; it comes with the keepalive at 4 s,
    "still key"), two keepalives after it ("key+4s");
  - the card scrolls in from 177 px down at 3 px a frame and stops ("scroll", its
    last moving frame), the keepalive after it ("scroll+2s").
Frames are pushed at the real pace of 60 frames/s (one monitor's load), not as fast
as the encoder goes, so the PC's own streams are not starved.

Colours: the card is turned into YUV (BT.709, limited range) here, so every encoder
gets the same pixels and the encoder's measure is not mixed with each converter's;
4:2:0 is the chroma averaged over 2x2.

Usage: python3 bench.py OUT_DIR PLAN [1920x1080|2560x1440] [dark|light]
"""

import json
import os
import subprocess
import sys
import time

import gi
import numpy as np

gi.require_version("Gst", "1.0")
gi.require_version("GstVideo", "1.0")
gi.require_version("GstApp", "1.0")
from gi.repository import Gst, GstApp, GstVideo  # noqa: E402,F401

sys.path.insert(0, os.path.dirname(__file__))
import cards  # noqa: E402
import metrics  # noqa: E402

Gst.init(None)

VA_GOP = 1024
X264_GOP = 1 << 30
# GStreamer's VA encoders move their timestamps 1000 hours on (room for DTS).
VA_PTS_OFFSET = 1000 * 3600 * Gst.SECOND
SCROLL_FRAMES = 60


def scenario(boost_keepalives=False):
    """(label, content, offset, time s, action) for each frame; `label` names the
    frames that are measured. Actions: "key" asks a keyframe before the frame,
    "boost" raises the bitrate for this frame only."""
    s = []
    t = 0.0
    for i in range(30):
        s.append((None, "other", 3 * (29 - i), t, None))
        t += 1 / 60
    s.append(("switch", "target", 0, t, None))
    t += 2
    s.append(("switch+2s", "target", 0, t, "boost" if boost_keepalives else None))
    t += 2
    s.append(("still key", "target", 0, t, "key"))
    t += 2
    s.append((None, "target", 0, t, "boost" if boost_keepalives else None))
    t += 2
    s.append(("key+4s", "target", 0, t, None))
    t += 2
    for i in range(SCROLL_FRAMES):
        last = i == SCROLL_FRAMES - 1
        s.append(("scroll" if last else None, "target", 3 * (SCROLL_FRAMES - 1 - i), t, None))
        t += 1 / 60
    t += 2
    s.append(("scroll+2s", "target", 0, t, None))
    return s


def encoder(codec, backend, kbps, tu=6, chroma="420", extra=""):
    """The encoder part of Prostir's pipeline, as in `encoding` (encoder.rs), from
    the converter on; `extra` adds properties for experiments (a property may be set
    only once: a rate control in `extra` replaces CBR)."""
    if "rate-control=" in extra:
        rc, extra = extra.split(" ", 1)
    else:
        rc = "rate-control=cbr"
    if backend == "va":
        fmt = "NV12" if chroma == "420" else "VUYA"
        if codec == "h265":
            return (f"vapostproc name=enc_in ! video/x-raw(memory:VAMemory),format={fmt} ! vah265enc name=enc "
                    f"{rc} bitrate={kbps} key-int-max={VA_GOP} b-frames=0 ref-frames=1 "
                    f"target-usage={tu} {extra}",
                    "h265parse config-interval=-1",
                    "video/x-h265,stream-format=byte-stream,alignment=au", "hevc")
        if codec == "h264":
            return (f"vapostproc name=enc_in ! video/x-raw(memory:VAMemory),format=NV12 ! vah264enc name=enc "
                    f"{rc} bitrate={kbps} key-int-max={VA_GOP} b-frames=0 ref-frames=1 "
                    f"target-usage={tu} {extra}",
                    "h264parse config-interval=-1",
                    "video/x-h264,stream-format=byte-stream,alignment=au", "h264")
        if codec == "av1":
            # Not in Prostir yet: the same low-latency shape (CBR, one reference, no
            # frames from the future).
            return (f"vapostproc name=enc_in ! video/x-raw(memory:VAMemory),format=NV12 ! vaav1enc name=enc "
                    f"{rc} bitrate={kbps} key-int-max={VA_GOP} ref-frames=1 gf-group-size=1 "
                    f"hierarchical-level=1 target-usage={tu} {extra}",
                    "av1parse",
                    "video/x-av1,stream-format=obu-stream,alignment=tu", "av1")
    if backend == "x264":
        fmt = "I420" if chroma == "420" else "Y444"
        prof = "high" if chroma == "420" else "high-4:4:4"
        # `threads=4`: Prostir leaves it to x264; four keep this PC's load modest.
        return (f"videoconvert name=enc_in ! video/x-raw,format={fmt} ! x264enc name=enc tune=zerolatency "
                f"speed-preset=superfast bitrate={kbps} key-int-max={X264_GOP} bframes=0 threads=4 {extra}",
                "h264parse config-interval=-1",
                f"video/x-h264,stream-format=byte-stream,alignment=au,profile={prof}", "h264")
    raise ValueError((codec, backend))


def pack(y, u, v, layout):
    if layout == "NV12":
        u2, v2 = metrics.down420(u), metrics.down420(v)
        uv = np.stack([u2, v2], axis=-1).reshape(u2.shape[0], -1)
        return y.tobytes() + uv.tobytes()
    if layout == "I420":
        return y.tobytes() + metrics.down420(u).tobytes() + metrics.down420(v).tobytes()
    if layout == "VUYA":
        a = np.full_like(y, 255)
        return np.stack([v, u, y, a], axis=-1).tobytes()
    if layout == "Y444":
        return y.tobytes() + u.tobytes() + v.tobytes()
    raise ValueError(layout)


def run(target, other, width, height, cfg, out_path, boost, frames):
    """Encodes `frames` (see `scenario`); returns per-frame (bytes, keyframe,
    latency ms) and writes the stream to `out_path`."""
    enc, parse, caps, _ = encoder(**cfg)
    chroma = cfg.get("chroma", "420")
    if cfg["backend"] == "va":
        layout = "NV12" if chroma == "420" else "VUYA"
    else:
        layout = "I420" if chroma == "420" else "Y444"
    # Live, as Prostir tells the encoder (`tell_live`): VA-API keeps no frames back.
    desc = (f"appsrc name=src format=time is-live=true caps=video/x-raw,format={layout},width={width},height={height},"
            f"framerate=60/1,colorimetry=bt709 ! {enc} ! {parse} ! {caps} ! "
            f"appsink name=sink sync=false emit-signals=false max-buffers=200")
    pipe = Gst.parse_launch(desc)
    src = pipe.get_by_name("src")
    sink = pipe.get_by_name("sink")
    enc_el = pipe.get_by_name("enc")
    pipe.set_state(Gst.State.PLAYING)
    # Every frame is made before the first goes in, so the pace is the encoder's alone.
    yuv = {"target": metrics.rgb_to_yuv(target), "other": metrics.rgb_to_yuv(other)}
    cache = {}
    for _, content, offset, _, _ in frames:
        if (content, offset) not in cache:
            cache[(content, offset)] = pack(*(c[offset:offset + height] for c in yuv[content]), layout)
    stats, stream, pushed = [], bytearray(), {}
    for label, content, offset, t, action in frames:
        key = (content, offset)
        if action == "key":
            ev = GstVideo.video_event_new_upstream_force_key_unit(Gst.CLOCK_TIME_NONE, True, 0)
            sink.get_static_pad("sink").push_event(ev)
        if boost and action in ("key", "boost"):
            enc_el.set_property("bitrate", boost)
        buf = Gst.Buffer.new_wrapped(cache[key])
        buf.pts = int(t * Gst.SECOND)
        buf.duration = int(Gst.SECOND / 60)
        pushed[buf.pts] = time.monotonic()
        src.emit("push-buffer", buf)
        collect(sink, stream, stats, pushed, 0.15)
        if boost and action in ("key", "boost"):
            # Back once the frame is out (the property is read per frame).
            while len(stats) < len(pushed) and collect(sink, stream, stats, pushed, 0.5):
                pass
            enc_el.set_property("bitrate", cfg["kbps"])
        time.sleep(1 / 60)
    src.emit("end-of-stream")
    while collect(sink, stream, stats, pushed, 1.0):
        pass
    pipe.set_state(Gst.State.NULL)
    if len(stats) != len(frames):
        raise RuntimeError(f"{len(stats)} frames out of {len(frames)}")
    with open(out_path, "wb") as f:
        f.write(stream)
    return stats


def collect(sink, stream, stats, pushed, wait):
    """Takes whatever the encoder has made by now (waiting up to `wait` s for one)."""
    got = False
    while True:
        sample = sink.emit("try-pull-sample", 0 if got else int(wait * Gst.SECOND))
        if sample is None:
            return got
        got = True
        out = sample.get_buffer()
        ok, info = out.map(Gst.MapFlags.READ)
        stream += bytes(info.data)
        n = info.size
        out.unmap(info)
        pts = out.pts - VA_PTS_OFFSET if out.pts >= VA_PTS_OFFSET else out.pts
        lat = (time.monotonic() - pushed[pts]) * 1e3 if pts in pushed else -1
        stats.append(dict(bytes=n, key=not out.has_flags(Gst.BufferFlags.DELTA_UNIT), ms=round(lat, 2)))


def decode(path, kind, width, height, chroma):
    pix = "yuv420p" if chroma == "420" else "yuv444p"
    cmd = ["nice", "-n", "19", "ffmpeg", "-v", "error", "-threads", "2", "-f",
           {"hevc": "hevc", "h264": "h264", "av1": "obu"}[kind], "-i", path,
           "-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", pix, "-"]
    raw = subprocess.run(cmd, check=True, capture_output=True).stdout
    cw, ch = (width // 2, height // 2) if chroma == "420" else (width, height)
    fsize = width * height + 2 * cw * ch
    out = []
    for k in range(len(raw) // fsize):
        b = raw[k * fsize:(k + 1) * fsize]
        y = np.frombuffer(b[:width * height], np.uint8).reshape(height, width)
        u = np.frombuffer(b[width * height:width * height + cw * ch], np.uint8).reshape(ch, cw)
        v = np.frombuffer(b[width * height + cw * ch:], np.uint8).reshape(ch, cw)
        out.append((y, u, v))
    return out


def label(cfg):
    s = f"{cfg['backend']}-{cfg['codec']}"
    if cfg["backend"] == "va":
        s += f"-tu{cfg.get('tu', 6)}"
    if cfg.get("chroma", "420") != "420":
        s += "-444"
    if cfg.get("extra"):
        s += "-" + cfg["extra"].replace(" ", "+").replace("=", "")
    return s + f"-{cfg['kbps'] // 1000}M"


def bench_one(out_dir, target, other, bands, width, height, theme, cfg, boost, frames, tag):
    name = f"{width}x{height}-{theme}-{label(cfg)}{tag}"
    _, _, _, kind = encoder(**cfg)
    path = os.path.join(out_dir, "streams", name + "." + kind)
    stats = run(target, other, width, height, cfg, path, boost, frames)
    chroma = cfg.get("chroma", "420")
    decoded = decode(path, kind, width, height, chroma)
    ref_rgb = target[:height]
    ref_yuv = metrics.rgb_to_yuv(ref_rgb)
    bg = cards.THEMES[theme]["bg"]
    res = dict(name=name, width=width, height=height, theme=theme, cfg=cfg, boost=boost,
               decoded=len(decoded), at={})
    for k, (lbl, *_rest) in enumerate(frames):
        if lbl and k < len(decoded):
            m = metrics.measure(ref_rgb, ref_yuv, decoded[k], bands, bg, chroma)
            m.update(bytes=stats[k]["bytes"], key=stats[k]["key"])
            res["at"][lbl] = m
    moving = [st for (lbl, c, o, t, a), st in zip(frames, stats) if o > 0 or lbl == "scroll"][1:]
    lat = [st["ms"] for st in moving if st["ms"] >= 0]
    res["enc_ms_avg"] = round(sum(lat) / max(len(lat), 1), 2)
    res["enc_ms_max"] = round(max(lat, default=-1), 2)
    res["move_kbit_per_frame"] = round(sum(st["bytes"] for st in moving) * 8 / max(len(moving), 1) / 1000, 1)
    res["sizes"] = [st["bytes"] for st in stats]
    res["keys"] = [k for k, st in enumerate(stats) if st["key"]]
    os.remove(path)
    return res


def main():
    out_dir, plan = sys.argv[1], sys.argv[2]
    only = sys.argv[3:]
    os.makedirs(os.path.join(out_dir, "streams"), exist_ok=True)
    results = os.path.join(out_dir, f"results-{plan}.jsonl")
    done = set()
    if os.path.exists(results):
        done = {json.loads(line)["name"] for line in open(results)}
    for (w, h) in ((1920, 1080), (2560, 1440)):
        for theme in ("dark", "light"):
            if only and not all(o in (f"{w}x{h}", theme) for o in only):
                continue
            target, bands = cards.make(w, h, theme)
            # Other text: the same card mirrored (other glyphs, the same look).
            other = np.ascontiguousarray(target[:, ::-1])
            for cfg, boost, frames, tag in PLANS[plan]():
                name = f"{w}x{h}-{theme}-{label(cfg)}{tag}"
                if name in done:
                    continue
                # The other two cards only check the main settings (time).
                if plan == "main" and (theme == "light") != (w == 2560) and not (
                        cfg["codec"] == "h265" and cfg["kbps"] in (33_000, 60_000)):
                    continue
                t0 = time.time()
                try:
                    res = bench_one(out_dir, target, other, bands, w, h, theme, cfg, boost, frames, tag)
                except Exception as e:  # noqa: BLE001
                    print("FAILED", name, e, flush=True)
                    continue
                with open(results, "a") as f:
                    f.write(json.dumps(res) + "\n")
                a = res["at"]
                print(f"{name:58s} {time.time() - t0:4.0f}s "
                      + " ".join(f"{k} {v['psnr_y_text']:.1f}/{v['bytes'] / 1024:.0f}K" for k, v in a.items())
                      + f" enc {res['enc_ms_avg']} ms", flush=True)


def plan_main():
    for codec in ("h265", "h264", "av1"):
        for tu in (6, 4):
            for mbit in (33, 60, 100, 200):
                yield dict(codec=codec, backend="va", kbps=mbit * 1000, tu=tu), None, scenario(), ""
    for mbit in (33, 60, 100, 200):
        yield dict(codec="h264", backend="x264", kbps=mbit * 1000), None, scenario(), ""


def plan_extra():
    # 4:4:4 where the encoder makes it (the headset decodes none of it).
    for mbit in (33, 60):
        yield dict(codec="h265", backend="va", kbps=mbit * 1000, tu=4, chroma="444"), None, scenario(), ""
        yield dict(codec="h264", backend="x264", kbps=mbit * 1000, chroma="444"), None, scenario(), ""
    # AV1 screen content tools (palette, intra block copy).
    for mbit in (33, 60):
        yield (dict(codec="av1", backend="va", kbps=mbit * 1000, tu=4,
                    extra="palette-mode=true allow-intrabc=true"), None, scenario(), "")
    # Refinement of a still picture: the still keyframe at a raised bitrate, or the
    # keepalives around it at a raised bitrate (P frames that refine).
    for boost in (100, 200, 400):
        yield dict(codec="h265", backend="va", kbps=33_000, tu=4), boost * 1000, scenario(), f"-boostkey{boost}"
    yield (dict(codec="h265", backend="va", kbps=33_000, tu=4), 200_000, scenario(True), "-boostkeep200")


def plan_cqp():
    # What a still picture costs at a fixed quantizer (every frame at it).
    for qp in (10, 14, 18, 22, 26, 30):
        yield (dict(codec="h265", backend="va", kbps=33_000, tu=4,
                    extra=f"rate-control=cqp qpi={qp} qpp={qp}"), None, scenario(), "")
    for qp in (14, 18, 22, 26):
        yield (dict(codec="h264", backend="va", kbps=33_000, tu=4,
                    extra=f"rate-control=cqp qpi={qp} qpp={qp}"), None, scenario(), "")


def plan_smoke():
    yield dict(codec="h265", backend="va", kbps=33_000, tu=6), None, scenario(), ""


PLANS = {"main": plan_main, "extra": plan_extra, "cqp": plan_cqp, "smoke": plan_smoke}

if __name__ == "__main__":
    main()
