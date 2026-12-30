#!/usr/bin/env python3
"""The same views drawn by two builds of Sonkore, without a screen, compared
pixel by pixel: before and after a change to the engine (the Axiokyn SDK's
crates/gui) or to a design that has to look the same.

    python3 tools/gui-tour.py <reference> <new> [view…] [--scale 1 1.5 1.65] [--lang es_AR en_US] [--near 24]

The views are those of ui-tour.sh, and the same ones after some clicks, keys
and wheel (EVENTS). Pictures in target/gui-tour/{a,b}; of what is different,
crops in target/gui-tour/changes (the reference above). The profile is the
one of ui-tour.sh: run that one first. With --near, only what changes more
than that (of 255) counts: for changes to how edges and letters are painted.
"""
import argparse
import os
import re
import shutil
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from PIL import Image, ImageChops

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "target/gui-tour"
PROFILE = ROOT / "target/ui-tour/profile"
MAIN = "SONKORE_START_PAGE="
WINDOW = "SONKORE_SCREENSHOT_WINDOW="

# A view and what is done in it (see screenshot.rs). The places are those of
# the Spanish windows at their first size.
SETTINGS, EQUALIZER, PITCH = (WINDOW + w for w in ("settings", "equalizer", "pitch"))
ON = "click:941,73;"  # turns the equalizer on
EVENTS = {
    "hover-row": (MAIN + "tracks", "move:600,300"),
    "click-row": (MAIN + "tracks", "click:600,300"),
    "rclick-row": (MAIN + "tracks", "rclick:600,300"),
    "rclick-hover": (MAIN + "tracks", "rclick:600,300;move:660,360"),
    "rclick-corner": (MAIN + "tracks", "rclick:1300,740"),
    "rclick-escape": (MAIN + "tracks", "rclick:600,300;key:escape;move:600,400"),
    "select-all": (MAIN + "tracks", "click:600,300;key:ctrl+a"),
    "arrows": (MAIN + "tracks", "click:600,300;key:down;key:down"),
    "wheel": (MAIN + "tracks SONKORE_SCREENSHOT_SIZE=1000x420", "wheel:600,300,-120"),
    "wheel-end": (MAIN + "tracks SONKORE_SCREENSHOT_SIZE=1000x420", "wheel:600,300,-1200;wheel:600,300,60"),
    "wheel-page": (MAIN + "albums SONKORE_SCREENSHOT_SIZE=700x420", "wheel:450,300,-200"),
    "hover-close": (MAIN + "tracks", "move:1290,18"),
    "hover-minimize": (MAIN + "tracks", "move:1200,18"),
    "press-play": (MAIN + "tracks", "move:558,784;press:558,784"),
    "hover-gear": (MAIN + "tracks", "move:1129,796"),
    "volume-drag": (MAIN + "tracks", "drag:1290,796,1220,796"),
    "volume-wheel": (MAIN + "tracks", "wheel:1240,796,-120"),
    "hover-nav": (MAIN + "tracks", "move:90,222"),
    "nav-albums": (MAIN + "tracks", "click:90,222"),
    "nav-back": (MAIN + "tracks", "click:90,222;click:90,298;click:90,146"),
    "search": (MAIN + "tracks", "click:700,24;key:0;key:3"),
    "search-nothing": (MAIN + "tracks", "click:700,24;key:z;key:z;key:q"),
    "search-select": (MAIN + "tracks", "click:700,24;key:v;key:e;key:r;key:ctrl+a"),
    "sort-menu": (MAIN + "tracks", "click:278,65"),
    "sort-hover": (MAIN + "tracks", "click:278,65;move:330,150"),
    "sort-pick": (MAIN + "tracks", "click:278,65;click:330,150"),
    "header-menu": (MAIN + "tracks", "rclick:500,65"),
    "header-sort": (MAIN + "tracks", "click:1213,65"),
    "column-width": (MAIN + "tracks", "drag:1182,65,1100,65"),
    "side-split": (MAIN + "tracks", "drag:124,325,124,240"),
    "side-width": (MAIN + "tracks", "drag:252,400,330,400"),
    "folder-fold": (MAIN + "tracks", "click:21,389"),
    "folder-click": (MAIN + "tracks", "click:102,453"),
    "folder-menu": (MAIN + "tracks", "rclick:102,453"),
    "new-list": (MAIN + "tracks", "click:227,575"),
    "new-list-name": (MAIN + "tracks", "click:227,575;key:a;key:b;key:c"),
    "filters": (MAIN + "tracks", "click:175,352"),
    "favorite": (MAIN + "tracks", "move:1278,171;click:1278,171"),
    "drag-row": (MAIN + "tracks", "press:600,171;move:500,300;move:400,400"),
    "outputs-open": (MAIN + "tracks", "click:1036,796"),
    "albums-hover": (MAIN + "albums", "move:584,150"),
    "albums-open": (MAIN + "albums", "click:584,150"),
    "albums-menu": (MAIN + "albums", "rclick:584,150"),
    "escape": (MAIN + "tracks", "click:278,65;key:escape"),
    "small-menu": (MAIN + "tracks SONKORE_SCREENSHOT_SIZE=900x560", "rclick:880,460"),
    "settings-wheel": (SETTINGS, "wheel:700,400,-400"),
    "settings-end": (SETTINGS, "wheel:700,400,-4000"),
    "settings-look": (SETTINGS, "click:352,67"),
    "settings-look-end": (SETTINGS, "click:352,67;wheel:700,400,-4000"),
    "settings-audio": (SETTINGS, "click:568,67"),
    "settings-audio-half": (SETTINGS, "click:568,67;wheel:700,400,-700"),
    "settings-audio-end": (SETTINGS, "click:568,67;wheel:700,400,-9000"),
    "settings-library": (SETTINGS, "click:783,67"),
    "settings-library-end": (SETTINGS, "click:783,67;wheel:700,400,-4000"),
    "settings-switches": (SETTINGS, "click:851,296;click:851,336;move:851,376"),
    "settings-segment": (SETTINGS, "click:829,616"),
    "settings-combo": (SETTINGS, "click:766,176"),
    "settings-combo-hover": (SETTINGS, "click:766,176;move:766,260"),
    "settings-combo-pick": (SETTINGS, "click:796,456;move:796,285;click:796,285"),
    "settings-fonts": (SETTINGS, "click:766,216;wheel:766,320,-300"),
    "settings-language": (SETTINGS, "click:766,176;click:766,232"),
    "equalizer-on": (EQUALIZER, "click:941,73"),
    "equalizer-drag": (EQUALIZER, ON + "drag:396,311,396,200"),
    "equalizer-press": (EQUALIZER, ON + "press:667,311;move:667,380"),
    "equalizer-wheel": (EQUALIZER, ON + "wheel:486,311,120"),
    "equalizer-preamp": (EQUALIZER, ON + "drag:380,508,200,508"),
    "equalizer-profiles": (EQUALIZER, ON + "click:57,134;move:100,240"),
    "equalizer-save": (EQUALIZER, ON + "click:177,134"),
    "equalizer-save-name": (EQUALIZER, ON + "click:177,134;key:ctrl+a;key:m;key:i;key:o"),
    "equalizer-bands": (EQUALIZER, ON + "click:164,580"),
    "equalizer-graphic": (EQUALIZER, ON + "click:71,580"),
    "pitch-on": (PITCH, "click:525,71"),
    "pitch-lower": (PITCH, "click:525,71;click:124,161;click:124,161"),
    "pitch-raise": (PITCH, "click:525,71;click:535,220;click:535,280"),
    "pitch-field": (PITCH, "click:525,71;click:314,161;key:ctrl+a;key:-;key:1;key:enter"),
    "pitch-typing": (PITCH, "click:525,71;click:314,161;key:ctrl+a;key:-;key:2"),
    "pitch-step": (PITCH, "click:525,71;click:330,380;move:330,450"),
    "pitch-wheel": (PITCH, "click:525,71;wheel:314,161,120"),
}
# Places between two pixels: how each thing is rounded.
SCROLLS = [33.33, 60, 101.67, 150.5, 202.25, 251, 304.9, 420]


def views():
    text = (ROOT / "tools/ui-tour.sh").read_text()
    found = re.findall(r'^    "([\w-]+)\|(.*)"$', text, re.M)
    out = {n: e for n, e in found if not n.endswith("-150")}
    out.update({n: f"{e} SONKORE_SCREENSHOT_EVENTS={do}" for n, (e, do) in EVENTS.items()})
    out.update({f"settings-at-{y}": f"{SETTINGS} SONKORE_SCREENSHOT_SCROLL={y}" for y in SCROLLS})
    return out


def take(program, to, envs, scale, lang):
    # A profile of its own: what is clicked is saved.
    with tempfile.TemporaryDirectory(dir=OUT) as own:
        for d in "config", "config-mini", "data", "cache":
            shutil.copytree(PROFILE / d, f"{own}/{d}")
            conf = Path(own, d, "sonkore/sonkore.conf")
            if d.startswith("config"):
                conf.write_text(re.sub(r"^compactColumns=.*\n", "", conf.read_text(), flags=re.M))
        return take_in(own, program, to, envs.replace("$profile", own), scale, lang)


def take_in(own, program, to, envs, scale, lang):
    env = {
        "HOME": os.environ["HOME"],
        "PATH": os.environ["PATH"],
        "LANG": f"{lang}.UTF-8",
        "XDG_CONFIG_HOME": f"{own}/config",
        "XDG_DATA_HOME": f"{own}/data",
        "XDG_CACHE_HOME": f"{own}/cache",
        "ALSA_CONFIG_PATH": "/dev/null",
        "SONKORE_ASOUND_ROOT": str(ROOT / "tests/asound"),
        "SONKORE_SCREENSHOT": str(to),
        "SONKORE_SCREENSHOT_SCALE": str(scale),
    }
    env.update(e.split("=", 1) for e in envs.split(" "))
    done = subprocess.run([program], env=env, capture_output=True, text=True, timeout=60)
    errors = [l for l in done.stderr.splitlines() if "panicked" in l or "error" in l.lower()]
    return done.returncode, errors


def same_as_start(name, all_views, scale, lang):
    """Whether the events of a view left it as it was (then they test nothing)."""
    start = next((n for n, e in all_views.items() if e == EVENTS[name][0]), None)
    files = [OUT / "a" / f"{n}-{scale:g}-{lang}.png" for n in (name, start)]
    return start is not None and all(f.exists() for f in files) and files[0].read_bytes() == files[1].read_bytes()


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("reference")
    p.add_argument("new")
    p.add_argument("view", nargs="*")
    p.add_argument("--scale", nargs="+", type=float, default=[1.0])
    p.add_argument("--lang", nargs="+", default=["es_AR"])
    p.add_argument("--jobs", type=int, default=8)
    p.add_argument("--partial", action="store_true", help="the new one only paints what changes in each frame")
    p.add_argument("--near", type=int, default=0, help="how much a channel can change without being told")
    p.add_argument("--repeat", action="store_true", help="draw the reference again too")
    a = p.parse_args()
    all_views = views()
    for v in a.view:
        if v not in all_views:
            sys.exit(f"no view {v}: {' '.join(all_views)}")
    names = a.view or list(all_views)
    for d in "a", "b":
        (OUT / d).mkdir(parents=True, exist_ok=True)
    changes = OUT / "changes"
    shutil.rmtree(changes, ignore_errors=True)
    changes.mkdir(parents=True)

    def one(job):
        name, scale, lang = job
        file = f"{name}-{scale:g}-{lang}.png"
        said = []
        for d, program in ("a", a.reference), ("b", a.new):
            to = OUT / d / file
            if d == "a" and to.exists() and not a.repeat:
                continue
            to.unlink(missing_ok=True)
            partial = " SONKORE_SCREENSHOT_PARTIAL=1" if a.partial and d == "b" else ""
            code, errors = take(program, to, all_views[name] + partial, scale, lang)
            if code or errors or not to.exists():
                said.append(f"{d}: exit {code} {' | '.join(errors[:2])}")
        try:
            x, y = (Image.open(OUT / d / file).convert("RGBA") for d in "ab")
        except OSError:
            return file, "FAILED " + "; ".join(said)
        if x.size != y.size:
            return file, f"sizes {x.size} {y.size}"
        d = ImageChops.difference(x, y)
        d = d.point(lambda v: v if v > a.near else 0)
        most = [e[1] for e in d.getextrema()]
        if not any(most):
            return file, "; ".join(said) or None
        box = d.convert("RGBA").getchannel("A").getbbox() if not any(most[:3]) else d.convert("RGB").getbbox()
        r, g, b, al = d.split()
        mask = ImageChops.lighter(ImageChops.lighter(r, g), ImageChops.lighter(b, al)).point(lambda v: 255 if v else 0)
        count = mask.histogram()[255]
        big = (max(0, box[0] - 12), max(0, box[1] - 12), min(x.width, box[2] + 12), min(x.height, box[3] + 12))
        ca, cb = x.crop(big), y.crop(big)
        both = Image.new("RGBA", (ca.width, ca.height * 2 + 6), (255, 0, 255, 255))
        both.paste(ca, (0, 0))
        both.paste(cb, (0, ca.height + 6))
        both.save(changes / file)
        return file, f"{count} pixels, up to {max(most)}, in {box}" + "".join("; " + s for s in said)

    jobs = [(n, s, l) for n in names for s in a.scale for l in a.lang]
    bad = 0
    with ThreadPoolExecutor(a.jobs) as pool:
        for file, what in pool.map(one, jobs):
            if what:
                bad += 1
                print(f"{file}: {what}")
    idle = [n for n in names if n in EVENTS and same_as_start(n, all_views, a.scale[0], a.lang[0])]
    if idle:
        print("these events change nothing:", " ".join(idle))
    print(f"{len(jobs) - bad} of {len(jobs)} the same")
    return bad > 0


if __name__ == "__main__":
    sys.exit(main())
