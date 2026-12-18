#!/usr/bin/env python3
"""Summarise results/*.json into a markdown table (median across runs, plus min-max)."""
import json, os, statistics, glob

here = os.path.dirname(os.path.abspath(__file__))
ORDER = ["wgpu_vk_fifo", "wgpu_vk_immediate", "wgpu_gl_fifo", "iced_vk_autovsync", "iced_vk_immediate",
         "iced_gl_autovsync", "iced_vk_full_immediate", "gtk4_gl_blur", "gtk4_vulkan_blur", "gtk4_gl_noblur",
         "gtk4_vulkan_noblur", "gtk4_gl_cssbackdrop", "gtk4_vulkan_cssbackdrop"]


def med(xs, fmt="{:.1f}"):
    xs = [x for x in xs if x is not None]
    if not xs:
        return "-"
    m = statistics.median(xs)
    if len(xs) > 1 and min(xs) != max(xs):
        return (fmt + " (" + fmt + "–" + fmt + ")").format(m, min(xs), max(xs))
    return fmt.format(m)


def first_frame(run):
    a = run["app"]
    ff = a["first_frame_ms_since_spawn"]
    # gtk: first tick happens before the first paint; add the tick->after-paint gap
    return ff + a.get("first_paint_minus_first_tick_ms", 0.0)


rdir = os.path.join(here, os.environ.get("RESULTS_DIR", "results"))
found = sorted(os.path.basename(f)[:-5] for f in glob.glob(os.path.join(rdir, "*.json")))
rows = []
for name in [n for n in ORDER if n in found] + [n for n in found if n not in ORDER]:
    p = os.path.join(here, os.environ.get("RESULTS_DIR", "results"), f"{name}.json")
    if not os.path.exists(p):
        continue
    runs = [r for r in json.load(open(p)) if r.get("app")]
    if not runs:
        rows.append(f"| {name} | 0 | failed |")
        continue
    A = [r["app"] for r in runs]
    cf = [a.get("cpu_frame_ms") for a in A]
    pres = [a.get("presentation_interval_ms") for a in A]
    rows.append("| " + " | ".join([
        name,
        str(len(runs)),
        med([first_frame(r) for r in runs], "{:.0f}"),
        med([r["ru_maxrss_kb"] / 1024 for r in runs], "{:.0f}"),
        med([r["cpu_percent_total"] for r in runs]),
        med([a["steady_cpu_percent"] for a in A]),
        med([a["avg_fps"] for a in A]),
        med([a["interval_ms"]["p50"] for a in A], "{:.2f}"),
        med([a["interval_ms"]["p95"] for a in A], "{:.2f}"),
        med([a["interval_ms"]["p99"] for a in A], "{:.2f}"),
        med([a["long_frames_gt_10_42ms"] for a in A], "{:.0f}"),
        med([a["frames"] for a in A], "{:.0f}"),
        med([c["p50"] if c else None for c in cf], "{:.2f}"),
        med([c["p95"] if c else None for c in cf], "{:.2f}"),
        med([c["p99"] if c else None for c in cf], "{:.2f}"),
        med([p["p99"] if p else None for p in pres], "{:.2f}"),
    ]) + " |")

hdr = ("| config | runs | first frame ms (spawn→first present) | peak RSS MB | CPU % (whole process life) | "
       "CPU % (steady, after 1st frame) | avg fps | interval p50 ms | p95 | p99 | frames >10.42 ms | total frames | "
       "CPU/frame p50 ms | p95 | p99 | GDK presentation-interval p99 |")
sep = "|" + "---|" * 16
print(hdr)
print(sep)
print("\n".join(rows))
