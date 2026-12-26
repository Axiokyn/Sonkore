#!/usr/bin/env python3
"""Compares the captures two builds left in the same window scenarios.

    python3 tools/live-diff.py <reference folder> <new folder> [--crops FOLDER] [--over N]

Each folder has one per scenario, with its captures. What plays or moves is
never at the same instant in two runs: those pictures differ, and have to be
looked at (--crops: the area that differs, the reference on the left).
--over N: only counts the pixels that differ by more than N.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from PIL import Image, ImageChops

p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
p.add_argument("reference", type=Path)
p.add_argument("new", type=Path)
p.add_argument("--crops", type=Path)
p.add_argument("--over", type=int, default=0)
a = p.parse_args()


def compare(file):
    name = file.relative_to(a.reference)
    other = a.new / name
    if not other.exists():
        return name, 1, "missing"
    x, y = (Image.open(f).convert("RGB") for f in (file, other))
    if x.size != y.size:
        return name, 1 << 30, f"sizes {x.size} {y.size}"
    r, g, b = ImageChops.difference(x, y).split()
    most = ImageChops.lighter(ImageChops.lighter(r, g), b).point(lambda v: v if v > a.over else 0)
    box = most.getbbox()
    if not box:
        return name, 0, ""
    count = sum(most.histogram()[1:])
    if a.crops:
        a.crops.mkdir(parents=True, exist_ok=True)
        big = (max(0, box[0] - 10), max(0, box[1] - 10), min(x.width, box[2] + 10), min(x.height, box[3] + 10))
        cx, cy = x.crop(big), y.crop(big)
        side = Image.new("RGB", (cx.width * 2 + 8, cx.height), (255, 0, 255))
        side.paste(cx, (0, 0))
        side.paste(cy, (cx.width + 8, 0))
        side.save(a.crops / str(name).replace("/", "--"))
    return name, count, f"{count} pixels, up to {most.getextrema()[1]}, in {box}"


files = sorted(a.reference.rglob("*.png"))
with ThreadPoolExecutor(6) as pool:
    found = list(pool.map(compare, files))
for name, count, what in sorted(found, key=lambda f: -f[1]):
    if count:
        print(f"{name}: {what}")
extra = [str(f.relative_to(a.new)) for f in a.new.rglob("*.png") if not (a.reference / f.relative_to(a.new)).exists()]
if extra:
    print("only in the new one:", " ".join(extra))
print(f"{sum(not f[1] for f in found)} of {len(files)} the same")
