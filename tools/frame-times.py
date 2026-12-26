#!/usr/bin/env python3
"""How long each frame takes, and the CPU and memory, in real windows.

    tools/frame-times.py APP [OTHER...] [--scale 150] [--ui-scale 1.1] [--only NAME...] [--rounds N]

Each build goes through the same movements (tools/ui-live.py, one at a time so
they do not disturb each other) with SONKORE_FRAME_STATS on. "whole" repaints
everything in each frame (SONKORE_FULL_REPAINT): it is the cost of the
painting itself. Always compare release builds with release builds.
"""
import argparse, os, re, subprocess, sys, tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
LINE = re.compile(r"frames (\d+) in ([\d.]+) s: present ([\d.]+) ms, render ([\d.]+) ms.* (\d+) px a frame")
PLAY = "dclick 900 113\nstate playing=true\nwait 0.5\n"
SETTINGS = "click 1074 795\nwindows 2\nfocus last\nwait 0.5\nclick 340 26\nwait 0.4\n"
TURNS = lambda x, y, n: "".join(f"wheel {x} {y} {60 if i // 8 % 2 == 0 else -60}\n" for i in range(n))
ROWS = "".join(f"move {600 + i % 3 * 40} {113 + i * 53 % 640}\nwait 0.03\n" for i in range(90))
WAYS = {
    "still": ("wait 1\ncpu still 4\nsh python3 {repo}/tools/memory.py {pid} still > {mem}\n", {}),
    "playing": (PLAY + "cpu playing 5\nsh python3 {repo}/tools/memory.py {pid} playing > {mem}\n", {}),
    "playing whole": (PLAY + "cpu playing 5\n", {"SONKORE_FULL_REPAINT": "1"}),
    "scrolling": (SETTINGS + TURNS(460, 500, 40), {}),
    "scrolling whole": (SETTINGS + TURNS(460, 500, 40), {"SONKORE_FULL_REPAINT": "1"}),
    "over the rows": (ROWS, {}),
}


def measure(app, way, scale, ui_scale):
    steps, env = WAYS[way]
    with tempfile.TemporaryDirectory(prefix="frames") as folder:
        name = "frames-" + way.replace(" ", "-")
        f = Path(folder) / f"{name}.txt"
        told = Path(folder) / "memory"
        f.write_text("windows 1\n" + steps.replace("{mem}", str(told)))
        r = subprocess.run(
            [sys.executable, ROOT / "tools/ui-live.py", "--app", app, "--scales", str(scale), "--ui-scale", str(ui_scale), f],
            capture_output=True, text=True, env={**os.environ, "SONKORE_FRAME_STATS": "1", **env})
        if r.returncode:
            sys.exit(r.stdout[-1500:])
        logs = sorted((ROOT / "target/ui-live").glob(f"{name}-*/app.log"), key=lambda p: p.stat().st_mtime)
        own = re.findall(r"own ([\d.]+) MB", told.read_text()) if told.exists() else []
        rows = [tuple(map(float, m.groups())) for m in LINE.finditer(logs[-1].read_text(errors="replace"))] if logs else []
    n = sum(x[0] for x in rows)
    mean = lambda i: sum(x[0] * x[i] for x in rows) / n if n else 0
    said = re.findall(r"cpu \S+: ([\d.]+) %", r.stdout)
    return dict(frames=n, present=mean(2), render=mean(3), px=mean(4), cpu=said and float(said[0]), own=own and float(own[0]))


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("app", nargs="+")
    p.add_argument("--scale", type=int, default=150)
    p.add_argument("--ui-scale", type=float, default=1.1)
    p.add_argument("--only", nargs="+", choices=WAYS, default=list(WAYS))
    p.add_argument("--rounds", type=int, default=1, help="the best of so many")
    a = p.parse_args()
    for way in a.only:
        print(way)
        for app in a.app:
            m = min((measure(app, way, a.scale, a.ui_scale) for _ in range(a.rounds)), key=lambda m: (m["render"], m["cpu"] or 0))
            print(f"  {Path(app).name:14} {m['frames']:5.0f} frames, {m['present']:6.2f} ms each (painting {m['render']:6.2f}), {m['px'] / 1000:6.0f} thousand px"
                  + (f", CPU {m['cpu']:.1f} %" if m["cpu"] != [] else "") + (f", memory {m['own']:.1f} MB" if m["own"] != [] else ""), flush=True)


if __name__ == "__main__":
    main()
