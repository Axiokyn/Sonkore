#!/usr/bin/env python3
"""What moves in Sonkore, filmed in two builds and compared frame by frame:
before and after a change to the engine (the Axiokyn SDK's crates/gui).

    python3 tools/gui-film.py <reference> <new> [scene…] [--scale 1 1.65] [--strip]

The pictures have a clock of their own (SONKORE_SCREENSHOT_FILM), so the same
frame is the same instant in both. Of each scene it says how many frames
differ and how many different ones there are: a scene where nothing moves
tests nothing, and fails. Of the first frame that differs, a crop in
target/gui-film/changes (the reference above). --strip: every different frame
of the new one, one below the other, in target/gui-film/strips.
The profile is the one of ui-tour.sh.
"""
import argparse
import importlib.util
import shutil
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from PIL import Image, ImageChops

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "target/gui-film"
spec = importlib.util.spec_from_file_location("tour", ROOT / "tools/gui-tour.py")
tour = importlib.util.module_from_spec(spec)
spec.loader.exec_module(tour)

TRACKS = tour.MAIN + "tracks"
SHORT = TRACKS + " SONKORE_SCREENSHOT_SIZE=1000x420"
SETTINGS, EQUALIZER, PITCH = tour.SETTINGS, tour.EQUALIZER, tour.PITCH

# Where, what is done, milliseconds between frames, frames.
SCENES = {
    "switch": (SETTINGS, "click:851,296", 8, 24),
    "switch-back": (SETTINGS, "click:851,296;wait:56;click:851,296", 8, 32),
    "switch-hover": (SETTINGS, "move:851,296;wait:40;move:851,336;click:851,336;move:300,700", 8, 24),
    "equalizer-switch": (EQUALIZER, "click:941,73", 8, 24),
    "pitch-switch": (PITCH, "click:525,71", 8, 24),
    "wheel": (SHORT, "wheel:600,300,-120", 8, 24),
    "wheel-again": (SHORT, "wheel:600,300,-60;wait:50;wheel:600,300,-60;wait:30;wheel:600,300,120", 8, 28),
    "wheel-bar": (SHORT, "wheel:600,300,-120", 50, 28),
    "settings-bar": (SETTINGS, "wheel:700,400,-300", 50, 28),
    "albums-wheel": (tour.MAIN + "albums SONKORE_SCREENSHOT_SIZE=700x420", "wheel:450,300,-200", 16, 90),
    "caret": (TRACKS, "click:700,24", 50, 40),
    "caret-typing": (TRACKS, "click:700,24;key:a;wait:400;key:b", 50, 40),
    "pitch-held": (PITCH, "click:525,71;press:124,161", 25, 40),
    "bands": (EQUALIZER, "click:941,73;wait:200;click:71,580;wait:100;click:164,580", 16, 30),
    "menu": (TRACKS, "click:278,65;wait:64;move:330,150;wait:64;move:330,180;wait:64;key:escape", 16, 20),
    "row-hover": (TRACKS, "move:600,171;wait:32;move:600,211;wait:32;move:600,251;click:600,251;wait:32;key:down", 16, 16),
    "volume": (TRACKS, "drag:1290,796,1220,796;wait:64;wheel:1240,796,120", 16, 16),
    "page": (TRACKS, "click:90,222;wait:64;click:90,146", 16, 16),
    "tip": (SETTINGS, "move:175,417;wait:400;move:300,700", 25, 28),
    "visualizer": (SETTINGS, "click:352,67;wheel:700,400,-4000;wait:200;move:220,157", 16, 40),
}


def frames(scene, program, side, scale, partial):
    envs, events, step, count = SCENES[scene]
    folder = OUT / side / f"{scene}-{scale:g}"
    shutil.rmtree(folder, ignore_errors=True)
    folder.mkdir(parents=True)
    envs = f"{envs} SONKORE_SCREENSHOT_EVENTS={events} SONKORE_SCREENSHOT_FILM={folder},{step},{count}"
    if partial:
        envs += " SONKORE_SCREENSHOT_PARTIAL=1"
    code, errors = tour.take(program, folder / "last.png", envs, scale, "es_AR")
    found = sorted(folder.glob("[0-9]*.png"))
    if code or errors or len(found) != count:
        return [], f"{side}: exit {code}, {len(found)} frames {' | '.join(errors[:2])}"
    return found, ""


def film(job, a):
    scene, scale = job
    name = f"{scene}-{scale:g}"
    said = []
    (x, why_x), (y, why_y) = (
        frames(scene, p, s, scale, w) for p, s, w in ((a.reference, "a", False), (a.new, "b", a.partial)))
    if why_x or why_y:
        return name, True, f"FAILED {why_x} {why_y}"
    different, first, worst, seen = [], None, 0, []
    for i, (fx, fy) in enumerate(zip(x, y)):
        if not seen or fy.read_bytes() != seen[-1].read_bytes():
            seen.append(fy)
        if fx.read_bytes() == fy.read_bytes():
            continue
        px, py = (Image.open(f).convert("RGBA") for f in (fx, fy))
        d = ImageChops.difference(px, py)
        r, g, b, al = d.split()
        most = ImageChops.lighter(ImageChops.lighter(r, g), ImageChops.lighter(b, al))
        most = most.point(lambda v: v if v > a.near else 0)
        box = most.getbbox()
        if not box:
            continue
        different.append(i)
        pixels = sum(most.histogram()[1:])
        if first is None or a.near and pixels > worst:
            worst = pixels
            first = f"frame {i}: {pixels} pixels, up to {most.getextrema()[1]}, in {box}"
            big = (max(0, box[0] - 12), max(0, box[1] - 12), min(px.width, box[2] + 12), min(px.height, box[3] + 12))
            ca, cb = px.crop(big), py.crop(big)
            both = Image.new("RGBA", (ca.width, ca.height * 2 + 6), (255, 0, 255, 255))
            both.paste(ca, (0, 0))
            both.paste(cb, (0, ca.height + 6))
            both.save(OUT / "changes" / f"{name}.png")
    if a.strip and len(seen) > 1:
        strip(name, seen)
    if different:
        said.append(f"{len(different)} of {len(x)} frames differ; {first}")
    if len(seen) < 2:
        said.append("nothing moves")
    return name, bool(said), "; ".join(said) or f"the same {len(x)} frames, {len(seen)} different ones"


def strip(name, seen):
    """What changes in the film, one frame below the other."""
    pictures = [Image.open(f).convert("RGB") for f in seen]
    boxes = [b for p in pictures[1:] if (b := ImageChops.difference(pictures[0], p).getbbox())]
    box = (min(b[0] for b in boxes), min(b[1] for b in boxes), max(b[2] for b in boxes), max(b[3] for b in boxes))
    w, h = box[2] - box[0], min(box[3] - box[1], 120)
    out = Image.new("RGB", (w, (h + 2) * len(pictures)), (255, 0, 255))
    for i, p in enumerate(pictures):
        out.paste(p.crop((box[0], box[1], box[2], box[1] + h)), (0, i * (h + 2)))
    out.save(OUT / "strips" / f"{name}.png")


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("reference")
    p.add_argument("new")
    p.add_argument("scene", nargs="*")
    p.add_argument("--scale", nargs="+", type=float, default=[1.0])
    p.add_argument("--jobs", type=int, default=6)
    p.add_argument("--partial", action="store_true", help="the new one only paints what changes in each frame")
    p.add_argument("--near", type=int, default=0,
                   help="how much a channel can change without being told; the worst frame is the one shown")
    p.add_argument("--strip", action="store_true")
    a = p.parse_args()
    for s in a.scene:
        if s not in SCENES:
            sys.exit(f"no scene {s}: {' '.join(SCENES)}")
    tour.OUT.mkdir(parents=True, exist_ok=True)
    for d in "changes", "strips":
        shutil.rmtree(OUT / d, ignore_errors=True)
        (OUT / d).mkdir(parents=True)
    bad = 0
    with ThreadPoolExecutor(a.jobs) as pool:
        jobs = [(s, scale) for s in a.scene or SCENES for scale in a.scale]
        for name, wrong, what in pool.map(lambda j: film(j, a), jobs):
            bad += wrong
            print(f"{'BAD' if wrong else 'OK '} {name}: {what}")
    # The frames are many and big: only what tells something stays.
    for d in "a", "b":
        shutil.rmtree(OUT / d, ignore_errors=True)
    print(f"{bad} of {len(jobs)} wrong" if bad else "every frame the same")
    return bad > 0


if __name__ == "__main__":
    sys.exit(main())
