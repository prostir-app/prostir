"""ROI bench: is typed text sharp at once when the changed region is encoded at a
better quantizer (region of interest), what it costs the rest of the picture (a video
in a corner, the still desktop), the bitrate and the encoder's time; and whether a
refinement of the changed region alone (ROI with a strong negative QP offset on one
frame) can stand in for a full keyframe. Scene: `roi_scene.py`.

Two ways in:
  - "gst": Prostir's own GStreamer encoder settings (`bench.encoder`, as
    `encoding` in encoder.rs). GStreamer 1.28 encoders take no ROI, so only the
    baseline and keyframe refinement run here.
  - "ff": libavcodec through `roienc` (roienc.c): hevc_vaapi, h264_vaapi (iHD,
    radeonsi), libx264, and NVENC where present (FFmpeg's NVENC ignores ROI). The
    same settings as Prostir where libavcodec has them: CBR, CPB of 2 s (as
    GStreamer's VA encoders), no B-frames, keyframes only on request, the same
    quality level (`compression_level` = `target-usage`), one frame in flight.
The "ff" baseline without ROI is run next to the "gst" one, so the two can be
compared before the ROI numbers are trusted.

ROI policies (which rectangles get a QP offset in each frame):
  none     nothing;
  auto     this frame's damage, minus "motion" (a rectangle damaged in 6 or more of
           the last 30 ticks: the video) and anything over a quarter of the screen
           (scroll, a new window): what Prostir could do from damage alone;
  recent   like auto, but every damaged rectangle of the last second stays in, as
           one rectangle per text row (so recently typed text keeps being refined);
  field    the whole text field on every frame (an upper bound).
Refinement 0.7 s after the last key: none, key (a keyframe, as the router asks of a
still screen), roiNN (ROI of -NN over everything typed, on that frame only).

Measures, PSNR of luma ("dB") as in the clarity bench:
  glyph    on the pixels of each newly typed character, pooled: on the first frame
           that shows it ("at once"), on screen 0.25 s and 1 s later; and the worst
           tenth of characters at once;
  field    the text in the whole field at the end of typing, before and after the
           refinement, at the end;
  video    the video corner, pooled over typing (what ROI takes from it);
  static   the card's text outside the field and the video;
  bitrate  during typing and in the pause; the largest frame; the refinement frame;
  encoder  ms per frame (avg, p95, max): "gst" from push to pull, "ff" from the
           encoder's input to its packet (the upload to VA memory apart).

Usage:
  python3 roi_bench.py OUT_DIR PLAN [--roienc PATH] [2560x1440|1920x1080] [light|dark]
  python3 roi_bench.py OUT_DIR --table
Plans: smoke, main, refine, x264, nvenc, skip (see PLANS). Results go to
OUT_DIR/results-PLAN.jsonl; finished runs are not run again.
"""

import json
import os
import subprocess
import sys
import time

import numpy as np

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import bench  # noqa: E402  (initialises GStreamer)
import metrics  # noqa: E402
from bench import Gst, GstVideo  # noqa: E402
from roi_scene import Painter, Scene, area, overlap, snap, union  # noqa: E402

MOTION_WINDOW = 30
MOTION_HITS = 6
RECENT = 60
MAX_ROI = 16  # iHD's num_roi_regions for H.264 and HEVC


# Which rectangles get a QP offset.

def is_motion(frames, idx, rect):
    k = frames[idx]["k"]
    hits = 0
    j = idx - 1
    while j >= 0 and frames[j]["k"] > k - MOTION_WINDOW:
        if any(overlap(rect, q) * 2 >= area(rect) for q in frames[j]["damage"]):
            hits += 1
        j -= 1
    return hits >= MOTION_HITS


def rows(rects, scene):
    """One rectangle per text row (rectangles grouped by their top)."""
    by = {}
    for r in rects:
        by.setdefault(r[1] // scene.line_h, []).append(r)
    return [union(g) for g in by.values()]


def policy_rois(scene, policy, delta, refine):
    """Per frame: a list of (x, y, w, h, delta); and the frames that are keyframes."""
    frames, w, h = scene.frames, scene.w, scene.h
    out, keys = [], []
    kept = []  # (tick, rect) of damage taken as typing
    typed_all = []
    for idx, f in enumerate(frames):
        mine = []
        for r in f["damage"]:
            if area(r) * 4 > w * h or is_motion(frames, idx, r):
                continue
            mine.append(r)
        kept += [(f["k"], r) for r in mine]
        typed_all += mine
        if policy == "none":
            rects = []
        elif policy == "auto":
            rects = mine
        elif policy == "recent":
            rects = rows([r for (k, r) in kept if k > f["k"] - RECENT], scene)
        elif policy == "field":
            rects = [scene.field]
        else:
            raise ValueError(policy)
        rois = [snap(r, w, h) + (delta,) for r in rects]
        key = idx == 0
        if f["refine"] and refine == "key":
            key = True
        elif f["refine"] and refine.startswith("roi") and typed_all:
            d = -int(refine[3:])
            rois = [snap(r, w, h) + (d,) for r in rows(typed_all, scene)]
        if len(rois) > MAX_ROI:
            d = min(r[4] for r in rois)
            rois = [snap(union([r[:4] for r in rois]), w, h) + (d,)]
        out.append([r for r in rois if r[2] > 0 and r[3] > 0])
        keys.append(key)
    return out, keys


# Encoding.

def pace(start, t):
    wait = start + t - time.monotonic()
    if wait > 0:
        time.sleep(wait)


def ff_opts(cfg):
    kb, enc = cfg["kbps"], cfg["encoder"]
    rate = [f"b={kb}k", f"maxrate={kb}k"]
    if enc.endswith("_vaapi"):
        return ["rc_mode=CBR"] + rate + [f"bufsize={2 * kb}k", "g=1024", "bf=0",
                                         f"compression_level={cfg['tu']}", "async_depth=1"]
    if enc == "libx264":
        # As x264enc: CBR with a VBV of 600 ms, superfast, zerolatency, 4 threads
        # (as the clarity bench). AQ stays on (ROI needs it).
        return ["preset=superfast", "tune=zerolatency"] + rate + [
            f"bufsize={kb * 6 // 10}k", "g=100000", "bf=0", "forced-idr=1", "threads=4"]
    if enc.endswith("_nvenc"):
        return ["preset=p4", "tune=ull", "rc=cbr"] + rate + [
            f"bufsize={kb}k", "g=100000", "bf=0", "forced-idr=1", "zerolatency=1", "rc-lookahead=0"]
    raise ValueError(enc)


def run_ff(scene, cfg, rois, keys, path, roienc):
    ctl, st = path + ".ctl", path + ".stats"
    with open(ctl, "w") as fh:
        for f, r, key in zip(scene.frames, rois, keys):
            fh.write(f"{f['k']} {int(key)} {len(r)}" + "".join(f" {x} {y} {w} {h} {d}" for x, y, w, h, d in r) + "\n")
    painter = Painter(scene)
    painter.prepare()
    args = [roienc, cfg["encoder"], str(scene.w), str(scene.h), ctl, path, st] + ff_opts(cfg)
    proc = subprocess.Popen(args, stdin=subprocess.PIPE)
    start = time.monotonic()
    for f in scene.frames:
        data = painter.frame(f)
        pace(start, f["t"])
        proc.stdin.write(data)
        proc.stdin.flush()
    proc.stdin.close()
    if proc.wait() != 0:
        raise RuntimeError(f"roienc failed ({proc.returncode})")
    stats = [None] * len(scene.frames)
    for line in open(st):
        s = json.loads(line)
        if 0 <= s["n"] < len(stats):
            stats[s["n"]] = dict(bytes=s["bytes"], key=s["key"], ms=s["enc_ms"],
                                 upload_ms=s["upload_ms"], waited=s["waited"])
    os.remove(ctl)
    os.remove(st)
    if any(s is None for s in stats):
        raise RuntimeError(f"{sum(s is None for s in stats)} frames did not come out")
    return stats


def run_gst(scene, cfg, keys, path):
    enc, parse, caps, _ = bench.encoder(codec=cfg["codec"], backend=cfg["backend"],
                                        kbps=cfg["kbps"], tu=cfg.get("tu", 6))
    desc = (f"appsrc name=src format=time is-live=true caps=video/x-raw,format=NV12,"
            f"width={scene.w},height={scene.h},framerate=60/1,colorimetry=bt709 ! {enc} ! {parse} ! "
            f"{caps} ! appsink name=sink sync=false emit-signals=false max-buffers=400")
    pipe = Gst.parse_launch(desc)
    src, sink = pipe.get_by_name("src"), pipe.get_by_name("sink")
    pipe.set_state(Gst.State.PLAYING)
    painter = Painter(scene)
    painter.prepare()
    stats, stream, pushed = [], bytearray(), {}
    start = time.monotonic()
    for f, key in zip(scene.frames, keys):
        data = painter.frame(f)
        pace(start, f["t"])
        if key and f["k"] > 0:
            ev = GstVideo.video_event_new_upstream_force_key_unit(Gst.CLOCK_TIME_NONE, True, 0)
            sink.get_static_pad("sink").push_event(ev)
        buf = Gst.Buffer.new_wrapped(data)
        buf.pts = int(f["t"] * Gst.SECOND)
        buf.duration = int(Gst.SECOND / 60)
        pushed[buf.pts] = time.monotonic()
        src.emit("push-buffer", buf)
        bench.collect(sink, stream, stats, pushed, 0.005)
    src.emit("end-of-stream")
    while bench.collect(sink, stream, stats, pushed, 1.0):
        pass
    pipe.set_state(Gst.State.NULL)
    if len(stats) != len(scene.frames):
        raise RuntimeError(f"{len(stats)} frames out of {len(scene.frames)}")
    with open(path, "wb") as fh:
        fh.write(stream)
    return stats


# Measuring.

def psnr_sse(sse, n):
    if n == 0:
        return None
    mse = sse / n
    return 99.0 if mse <= 1e-10 else round(10 * np.log10(255.0 ** 2 / mse), 2)


def decoded_y(path, kind, w, h):
    """The luma of each decoded frame, in order."""
    cmd = ["nice", "-n", "19", "ffmpeg", "-v", "error", "-threads", "2", "-f", kind, "-i", path,
           "-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", "yuv420p", "-"]
    proc = subprocess.Popen(cmd, stdout=subprocess.PIPE)
    fsize = w * h * 3 // 2
    while True:
        b = proc.stdout.read(fsize)
        if len(b) < fsize:
            break
        yield np.frombuffer(b[:w * h], np.uint8).reshape(h, w)
    proc.wait()


def schedule(scene):
    """What to measure on which frame: {frame index: [(what, arg), ...]}."""
    frames = scene.frames
    plan = {}

    def add(idx, item):
        plan.setdefault(idx, []).append(item)

    for idx, f in enumerate(frames):
        if f["typed"] is not None:
            add(idx, ("glyph", ("at once", f["typed"])))
            add(scene.shown_at(f["k"] + 15), ("glyph", ("+0.25s", f["typed"])))
            add(scene.shown_at(f["k"] + 60), ("glyph", ("+1s", f["typed"])))
        if scene.video and scene.video_box in f["damage"]:
            window = "typing" if scene.keys[0] <= f["k"] <= scene.keys[-1] else (
                "pause" if f["k"] > scene.keys[-1] else "before")
            add(idx, ("video", window))
    last_key = scene.keys[-1]
    refine = next(i for i, f in enumerate(frames) if f["refine"])
    add(scene.shown_at(last_key), ("field", "typing end"))
    add(refine - 1, ("field", "before refine"))
    add(refine, ("field", "refined"))
    add(len(frames) - 1, ("field", "end"))
    add(scene.shown_at(last_key), ("static", "typing end"))
    add(len(frames) - 1, ("static", "end"))
    add(len(frames) - 1, ("full", "end"))
    return plan, refine


def measure(scene, path, kind, painter_y0):
    plan, refine = schedule(scene)
    fx, fy, fw, fh = scene.field
    vx, vy, vw, vh = scene.video_box
    acc = {}
    per_glyph = []
    res = dict(field={}, static={}, full={})
    count = 0
    for idx, yd in enumerate(decoded_y(path, kind, scene.w, scene.h)):
        count += 1
        f = scene.frames[idx] if idx < len(scene.frames) else None
        for what, arg in plan.get(idx, ()):
            if what == "glyph":
                when, i = arg
                ref = scene.field_nv12(f["n"], f["caret"])[0]
                bare = scene.field_nv12(f["n"], False)[0]
                x, y, w, h = scene.cell_rect(i)
                sl = (slice(y - fy, y - fy + h), slice(x - fx, x - fx + w - 1))
                m = np.abs(bare[sl].astype(np.int16) - scene.field_bg_y) > 8
                d = ref[sl][m].astype(np.float64) - yd[y:y + h, x:x + w - 1][m]
                sse, n = float((d * d).sum()), int(m.sum())
                a = acc.setdefault(("glyph", when), [0.0, 0])
                a[0] += sse
                a[1] += n
                if when == "at once":
                    per_glyph.append(psnr_sse(sse, n))
            elif what == "video":
                ref = scene.video_nv12(f["vj"])[0]
                d = ref.astype(np.float64) - yd[vy:vy + vh, vx:vx + vw]
                a = acc.setdefault(("video", arg), [0.0, 0])
                a[0] += float((d * d).sum())
                a[1] += d.size
            elif what == "field":
                ref = scene.field_nv12(f["n"], f["caret"])[0]
                m = metrics.text_mask(ref, scene.field_bg_y)
                m[:2] = m[-2:] = False
                m[:, :2] = m[:, -2:] = False
                res["field"][arg] = round(metrics.psnr(ref, yd[fy:fy + fh, fx:fx + fw], m), 2)
            elif what == "static":
                m = scene.static_mask(painter_y0)
                res["static"][arg] = round(metrics.psnr(painter_y0, yd, m), 2)
            elif what == "full":
                full = painter_y0.copy()
                full[fy:fy + fh, fx:fx + fw] = scene.field_nv12(f["n"], f["caret"])[0]
                if scene.video:
                    full[vy:vy + vh, vx:vx + vw] = scene.video_nv12(f["vj"])[0]
                res["full"][arg] = round(metrics.psnr(full, yd), 2)
    if count != len(scene.frames):
        raise RuntimeError(f"decoded {count} frames of {len(scene.frames)}")
    res["glyph"] = {when: psnr_sse(*acc[("glyph", when)]) for (w_, when) in acc if w_ == "glyph"}
    worst = sorted(p for p in per_glyph if p is not None)
    res["glyph"]["worst tenth"] = worst[len(worst) // 10] if worst else None
    res["video"] = {win: psnr_sse(*acc[("video", win)]) for (w_, win) in acc if w_ == "video"}
    return res, refine


def rates(scene, stats, refine):
    frames = scene.frames
    k0, k1 = scene.keys[0], scene.keys[-1]

    def mbit(lo, hi):
        b = sum(s["bytes"] for f, s in zip(frames, stats) if lo <= f["k"] <= hi)
        return round(b * 8 / ((hi - lo + 1) / 60) / 1e6, 2)

    ms = sorted(s["ms"] for s in stats[1:] if s["ms"] is not None and s["ms"] >= 0)
    end = frames[-1]["k"]
    return dict(
        mbit_typing=mbit(k0, k1),
        mbit_pause=mbit(k1 + 1, end),
        max_kb=round(max(s["bytes"] for s in stats[1:]) / 1024, 1),
        first_kb=round(stats[0]["bytes"] / 1024, 1),
        refine_kb=round(stats[refine]["bytes"] / 1024, 1),
        refine_key=stats[refine]["key"],
        keyframes=sum(1 for s in stats if s["key"]),
        frames=len(stats),
        enc_ms_avg=round(sum(ms) / max(len(ms), 1), 2),
        enc_ms_p95=round(ms[int(len(ms) * 0.95)] if ms else -1, 2),
        enc_ms_max=round(ms[-1] if ms else -1, 2),
        upload_ms_avg=round(np.mean([s.get("upload_ms", 0) for s in stats]), 2),
        late_frames=sum(1 for s in stats if s.get("waited", 0) > 0),
    )


# Runs.

def name_of(cfg, scene):
    s = f"{scene.w}x{scene.h}-{scene.theme_name}-{cfg['way']}-{cfg.get('encoder') or cfg['backend'] + '-' + cfg['codec']}"
    if cfg.get("tu") is not None:
        s += f"-tu{cfg['tu']}"
    s += f"-{cfg['kbps'] // 1000}M-{cfg['policy']}"
    if cfg["policy"] != "none":
        s += str(cfg["delta"])
    s += f"-refine_{cfg['refine']}"
    if not scene.video:
        s += "-novideo"
    if scene.fill:
        s += "-fill"
    return s


def run_one(out_dir, scene, cfg, roienc):
    name = name_of(cfg, scene)
    kind = "hevc" if ("hevc" in cfg.get("encoder", "") or cfg.get("codec") == "h265") else "h264"
    path = os.path.join(out_dir, "streams", name + "." + kind)
    rois, keys = policy_rois(scene, cfg["policy"], cfg.get("delta", 0), cfg["refine"])
    if cfg["way"] == "gst":
        stats = run_gst(scene, cfg, keys, path)
    else:
        stats = run_ff(scene, cfg, rois, keys, path, roienc)
    y0 = Painter(scene).y0
    res, refine = measure(scene, path, kind, y0)
    res.update(rates(scene, stats, refine))
    res.update(name=name, cfg=cfg, width=scene.w, height=scene.h, theme=scene.theme_name,
               video=scene.video, fill=scene.fill,
               roi_frames=sum(1 for r in rois if r),
               roi_area=round(float(np.mean([sum(x[2] * x[3] for x in r) for r in rois])) / (scene.w * scene.h), 4),
               sizes=[s["bytes"] for s in stats])
    if not os.environ.get("ROI_KEEP_STREAMS"):
        os.remove(path)
    return res


def va(codec, kbps, policy="none", delta=0, refine="none", tu=4):
    return dict(way="ff", encoder=f"{codec}_vaapi", kbps=kbps * 1000, tu=tu, policy=policy,
                delta=delta, refine=refine)


def gst(codec, kbps, refine="none", backend="va", tu=4):
    c = dict(way="gst", backend=backend, codec={"hevc": "h265", "h264": "h264"}[codec],
             kbps=kbps * 1000, policy="none", delta=0, refine=refine)
    if backend == "va":
        c["tu"] = tu
    return c


def plan_smoke():
    yield dict(video=True), gst("hevc", 33)
    yield dict(video=True), va("hevc", 33)
    yield dict(video=True), va("hevc", 33, "auto", -12)


def plan_main():
    for codec in ("hevc", "h264"):
        for mbit in (33, 60):
            yield dict(video=True), gst(codec, mbit)
            yield dict(video=True), va(codec, mbit)
            for delta in (-6, -12, -20):
                yield dict(video=True), va(codec, mbit, "auto", delta)
            yield dict(video=True), va(codec, mbit, "recent", -12)
            yield dict(video=True), va(codec, mbit, "field", -12)
        # The speed preset: does ROI let the faster mode 6 keep up with mode 4?
        yield dict(video=True), va(codec, 33, tu=6)
        yield dict(video=True), va(codec, 33, "auto", -12, tu=6)


def plan_refine():
    for video in (True, False):
        for codec in ("hevc", "h264"):
            for mbit in (33, 60):
                yield dict(video=video), gst(codec, mbit, refine="key")
                for refine in ("none", "key", "roi12", "roi20", "roi30"):
                    yield dict(video=video), va(codec, mbit, refine=refine)
                yield dict(video=video), va(codec, mbit, "recent", -12, refine="roi20")


def plan_x264():
    for mbit in (33, 60):
        yield dict(video=True), gst("h264", mbit, backend="x264")
        for policy, delta in (("none", 0), ("auto", -6), ("auto", -12), ("recent", -12)):
            yield dict(video=True), dict(way="ff", encoder="libx264", kbps=mbit * 1000,
                                         policy=policy, delta=delta, refine="none")


def plan_nvenc():
    # Where NVIDIA is present: the baseline only (FFmpeg's NVENC ignores ROI; the
    # SDK's qpDeltaMap would need its own code).
    for codec in ("hevc", "h264"):
        for mbit in (33, 60):
            yield dict(video=True), dict(way="ff", encoder=f"{codec}_nvenc", kbps=mbit * 1000,
                                         policy="none", delta=0, refine="none")


def plan_skip():
    # Idea 3: a frame only on damage against one every tick (a source without damage),
    # with and without the video.
    for video in (True, False):
        for fill in (False, True):
            yield dict(video=video, fill=fill), gst("hevc", 33)
            yield dict(video=video, fill=fill), va("hevc", 33)


PLANS = {"smoke": plan_smoke, "main": plan_main, "refine": plan_refine, "x264": plan_x264,
         "nvenc": plan_nvenc, "skip": plan_skip}


def line(r):
    g, fld, v = r["glyph"], r["field"], r["video"]
    return (f"{r['name']:70s} glyph {g.get('at once')}/{g.get('+0.25s')}/{g.get('+1s')} "
            f"worst {g.get('worst tenth')} field {fld.get('typing end')}->{fld.get('refined')} "
            f"video {v.get('typing')} static {r['static'].get('end')} "
            f"{r['mbit_typing']} Mbit/s max {r['max_kb']} KB refine {r['refine_kb']} KB "
            f"enc {r['enc_ms_avg']}/{r['enc_ms_p95']} ms")


def table(out_dir):
    head = ("| run | glyph at once | +0.25 s | +1 s | worst tenth | field typed | refined | end | "
            "video | static | Mbit/s typing | max KB | refine KB | enc ms avg/p95 |")
    print(head)
    print("|" + "---|" * (head.count("|") - 1))
    for fn in sorted(os.listdir(out_dir)):
        if not (fn.startswith("results-") and fn.endswith(".jsonl")):
            continue
        for ln in open(os.path.join(out_dir, fn)):
            r = json.loads(ln)
            g, fld = r["glyph"], r["field"]
            print(f"| {r['name']} | {g.get('at once')} | {g.get('+0.25s')} | {g.get('+1s')} | "
                  f"{g.get('worst tenth')} | {fld.get('typing end')} | {fld.get('refined')} | {fld.get('end')} | "
                  f"{r['video'].get('typing')} | {r['static'].get('end')} | {r['mbit_typing']} | {r['max_kb']} | "
                  f"{r['refine_kb']} | {r['enc_ms_avg']}/{r['enc_ms_p95']} |")


def main():
    args = sys.argv[1:]
    out_dir = args.pop(0)
    if args and args[0] == "--table":
        table(out_dir)
        return
    plan = args.pop(0)
    roienc = os.path.join(out_dir, "roienc")
    if "--roienc" in args:
        i = args.index("--roienc")
        roienc = args[i + 1]
        del args[i:i + 2]
    sizes = [a for a in args if "x" in a] or ["2560x1440"]
    themes = [a for a in args if a in ("light", "dark")] or ["light"]
    os.makedirs(os.path.join(out_dir, "streams"), exist_ok=True)
    results = os.path.join(out_dir, f"results-{plan}.jsonl")
    done = set()
    if os.path.exists(results):
        done = {json.loads(ln)["name"] for ln in open(results)}
    scenes = {}
    for size in sizes:
        w, h = map(int, size.split("x"))
        for theme in themes:
            for skw, cfg in PLANS[plan]():
                key = (w, h, theme, skw.get("video", True), skw.get("fill", False))
                if key not in scenes:
                    scenes[key] = Scene(w, h, theme, video=key[3], fill=key[4])
                scene = scenes[key]
                name = name_of(cfg, scene)
                if name in done:
                    continue
                t0 = time.time()
                try:
                    res = run_one(out_dir, scene, cfg, roienc)
                except Exception as e:  # noqa: BLE001
                    print("FAILED", name, e, flush=True)
                    continue
                with open(results, "a") as fh:
                    fh.write(json.dumps(res) + "\n")
                print(f"{time.time() - t0:4.0f}s " + line(res), flush=True)


if __name__ == "__main__":
    main()
