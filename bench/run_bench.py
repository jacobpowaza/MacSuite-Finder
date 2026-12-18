#!/usr/bin/env python3
"""Run a bench binary N times; collect its BENCH_JSON line plus kernel rusage
(peak RSS, total CPU) and a sampled CPU% timeline from /proc/<pid>/stat.

usage: run_bench.py <name> <binary> [runs] [KEY=VAL ...]
"""
import json, os, subprocess, sys, time, threading

name, binary = sys.argv[1], sys.argv[2]
runs = int(sys.argv[3]) if len(sys.argv) > 3 else 3
extra_env = dict(a.split("=", 1) for a in sys.argv[4:])
TCK = os.sysconf("SC_CLK_TCK")
results = []

def ticks(pid):
    try:
        s = open(f"/proc/{pid}/stat").read()
        f = s.rsplit(")", 1)[1].split()
        return int(f[11]) + int(f[12])
    except Exception:
        return None

for r in range(runs):
    env = dict(os.environ)
    env.update(extra_env)
    t0 = time.time_ns()
    env["BENCH_T0"] = str(t0)
    p = subprocess.Popen([binary], stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env, text=True)
    samples = []
    stop = False

    def sampler():
        last = None
        while not stop:
            t = ticks(p.pid)
            now = time.monotonic()
            if t is not None:
                if last:
                    samples.append((t - last[0]) / TCK / (now - last[1]) * 100)
                last = (t, now)
            time.sleep(0.5)

    th = threading.Thread(target=sampler, daemon=True)
    th.start()
    out_chunks = []
    # read stdout fully then wait4 for rusage
    out = p.stdout.read()
    err = p.stderr.read()
    _, status, ru = os.wait4(p.pid, 0)
    p.returncode = os.waitstatus_to_exitcode(status)
    stop = True
    wall = (time.time_ns() - t0) / 1e9
    j = None
    for line in out.splitlines():
        if line.startswith("BENCH_JSON "):
            j = json.loads(line[len("BENCH_JSON "):])
    rec = {
        "run": r,
        "env": extra_env,
        "exit": p.returncode,
        "wall_s": round(wall, 3),
        "ru_maxrss_kb": ru.ru_maxrss,
        "cpu_user_s": round(ru.ru_utime, 3),
        "cpu_sys_s": round(ru.ru_stime, 3),
        "cpu_percent_total": round((ru.ru_utime + ru.ru_stime) / wall * 100, 1),
        # skip first sample (startup) for a steady-state view
        "cpu_percent_sampled_median": round(sorted(samples[1:])[len(samples[1:]) // 2], 1) if len(samples) > 1 else None,
        "app": j,
    }
    if j is None:
        rec["stderr_tail"] = err[-2000:]
    results.append(rec)
    print(json.dumps(rec), flush=True)
    time.sleep(1.0)

os.makedirs(os.path.join(os.path.dirname(os.path.abspath(__file__)), "results"), exist_ok=True)
# append to any earlier runs of the same config (run_all.sh interleaves configs round-robin)
path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "results", f"{name}.json")
prev = json.load(open(path)) if os.path.exists(path) else []
with open(path, "w") as f:
    json.dump(prev + results, f, indent=1)
