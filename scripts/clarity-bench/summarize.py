"""Tables from the bench's results (results-*.jsonl) for the plan.

Usage: python3 summarize.py OUT_DIR
"""

import json
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))


def load(out, plan):
    p = os.path.join(out, f"results-{plan}.jsonl")
    return [json.loads(line) for line in open(p)] if os.path.exists(p) else []


def row(r, at, field="psnr_y_text"):
    a = r["at"].get(at)
    return f"{a[field]:.1f}" if a else "-"


def kb(r, at):
    a = r["at"].get(at)
    return f"{a['bytes'] / 1024:.0f}" if a else "-"


def main():
    out = sys.argv[1]
    main_r = load(out, "main")
    print("## Main: Y PSNR on text (dB) / edge keep / KB")
    print("card | setting | switch | switch KB | still key | key KB | key+4s | scroll | scroll KB/frame | move KB/frame avg | edge switch | edge key")
    for r in main_r:
        print(" | ".join([
            f"{r['width']}x{r['height']} {r['theme']}", r["name"].split(r["theme"] + "-")[1],
            row(r, "switch"), kb(r, "switch"), row(r, "still key"), kb(r, "still key"), row(r, "key+4s"),
            row(r, "scroll"), kb(r, "scroll"), f"{r['move_kbit_per_frame'] / 8:.0f}",
            row(r, "switch", "edge_keep"), row(r, "still key", "edge_keep")]))
    print("\n## Bands (small text) at switch and still key")
    for r in main_r:
        if r["cfg"]["kbps"] not in (33_000, 100_000):
            continue
        for at in ("switch", "still key"):
            b = r["at"][at]["bands"]
            print(r["name"], at, " ".join(f"{k}={v['psnr_y_text']:.1f}" for k, v in b.items()))
    print("\n## RGB on text and chroma error (4:2:0 vs 4:4:4)")
    for r in main_r + load(out, "extra"):
        a = r["at"]["still key"] if "still key" in r["at"] else None
        if a and (r["cfg"]["kbps"] == 33_000 or r["cfg"].get("chroma") == "444"):
            print(r["name"], f"rgb_text {a['psnr_rgb_text']:.1f} chroma_err {a['chroma_text_err']:.1f} "
                             f"lcd12 rgb {a['bands']['lcd12']['psnr_rgb_text']:.1f} "
                             f"gray12 rgb {a['bands']['gray12']['psnr_rgb_text']:.1f} KB {a['bytes'] / 1024:.0f}")
    print("\n## Extra")
    for r in load(out, "extra"):
        print(r["name"], " ".join(f"{k}:{v['psnr_y_text']:.1f}/{v['bytes'] / 1024:.0f}K{'*' if v['key'] else ''}"
                                  for k, v in r["at"].items()), "keys", r["keys"])
    print("\n## CQP")
    for r in load(out, "cqp"):
        print(r["name"], " ".join(f"{k}:{v['psnr_y_text']:.1f}/{v['bytes'] / 1024:.0f}K"
                                  for k, v in r["at"].items()), f"move {r['move_kbit_per_frame'] / 8:.0f}KB/f")


if __name__ == "__main__":
    main()
