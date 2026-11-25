#!/usr/bin/env bash
# The ROI bench in one command (see roi_bench.py for what it measures):
#   scripts/clarity-bench/roi-run.sh [OUT_DIR] [PLAN ...]
# OUT_DIR defaults to ~/.cache/prostir-roi-bench; PLAN to "smoke main refine skip".
# Builds roienc into OUT_DIR, says what the VA driver offers for ROI, runs each plan
# at low priority (results resume where they stopped) and prints the table.
# Needs: python3 with numpy, Pillow, PyGObject (GStreamer 1.28 with the va plugin),
# ffmpeg, the libavcodec and libavutil headers, cc, vainfo.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
out="${1:-$HOME/.cache/prostir-roi-bench}"
shift || true
plans=("$@")
[ ${#plans[@]} -eq 0 ] && plans=(smoke main refine skip)
mkdir -p "$out"

if [ ! -x "$out/roienc" ] || [ "$here/roienc.c" -nt "$out/roienc" ]; then
    cc -O2 -Wall -o "$out/roienc" "$here/roienc.c" $(pkg-config --cflags --libs libavcodec libavutil)
fi

{
    date -Is
    uname -r
    vainfo 2>&1 | grep -E "Driver version" || true
    # ROI and intra refresh as the driver offers them for H.264 and HEVC encoding.
    vainfo -a 2>/dev/null | grep -E "^VAProfile(H264High|HEVCMain)/VAEntrypointEncSlice|EncROI|roi_rc|num_roi|EncIntraRefresh|INTRA_REFRESH" || true
    ffmpeg -hide_banner -version | head -1
    gst-inspect-1.0 --version | head -1
} | tee "$out/system.txt"

for plan in "${plans[@]}"; do
    nice -n 19 python3 "$here/roi_bench.py" "$out" "$plan"
done
python3 "$here/roi_bench.py" "$out" --table | tee "$out/table.md"
