#!/usr/bin/env python3
"""A made-up library for the screenshots (README, app stores, sonkore.org):
twelve albums with drawn covers and 25 tagged FLAC files (ffmpeg), in
target/readme/Music (made once, ~10 s). The first track has music, for the
visualizer; the others are silence of their length.

    tools/readme/library.py                makes it, prints the folder
    tools/readme/library.py --profile DIR  also makes it the only folder of
                                           the ui-live profile DIR, with three
                                           playlists
"""
import json
import math
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from PIL import Image, ImageDraw

REPO = Path(__file__).resolve().parents[2]
OUT = REPO / "target/readme/Music"
VERSION = "2"

# The covers are drawn at twice their size and reduced.
N = 1000
S = N * 2


def canvas(colour):
    image = Image.new("RGB", (S, S), colour)
    return image, ImageDraw.Draw(image)


def pixels(colour_at):
    """Every pixel from colour_at(x, y), x and y from 0 to 1."""
    n = N // 2
    image = Image.new("RGB", (n, n))
    image.putdata([tuple(round(c) for c in colour_at(x / n, y / n)) for y in range(n) for x in range(n)])
    return image.resize((S, S), Image.BICUBIC)


def mix(a, b, t):
    return [p * (1 - t) + q * t for p, q in zip(a, b)]


def rings():
    image, draw = canvas("#e9c46a")
    for k in range(20, -1, -1):
        r = (k + 1) * S / 15
        draw.ellipse([S / 2 - r, S / 2 - r, S / 2 + r, S / 2 + r], fill="#e9c46a" if k % 2 else "#e76f51")
    return image


def half_sun():
    image, draw = canvas("#bc6c25")
    draw.ellipse([S * 0.1, S * 0.1, S * 0.9, S * 0.9], fill="#fefae0")
    draw.rectangle([0, S * 0.55, S, S], fill="#bc6c25")
    return image


def glow():
    def colour(x, y):
        c = (17, 17, 17)
        for cx, cy, r, light in ((0.7, 0.3, 0.6, (76, 201, 240)), (0.2, 0.78, 0.55, (39, 60, 98))):
            c = mix(c, light, max(0, 1 - math.hypot(x - cx, y - cy) / r))
        return c
    return pixels(colour)


def grid():
    image, draw = canvas("#023047")
    for k in range(9):
        p = k * S / 8
        draw.line([p, 0, p, S], fill="#8ecae6", width=20)
        draw.line([0, p, S, p], fill="#8ecae6", width=20)
    return image


def stripes(a, b, n):
    image, draw = canvas(a)
    for k in range(1, n, 2):
        draw.rectangle([0, k * S / n, S, (k + 1) * S / n - 1], fill=b)
    return image


def dusk():
    image = pixels(lambda x, y: mix((244, 162, 97), (17, 17, 17), y))
    ImageDraw.Draw(image).ellipse([S * 0.3, S * 0.33, S * 0.7, S * 0.73], fill="#ff5d6c")
    return image


def dots():
    image, draw = canvas("#118ab2")
    r = S * 0.043
    for a in range(5):
        for b in range(5):
            x, y = S * (0.11 + 0.2 * a), S * (0.11 + 0.2 * b)
            draw.ellipse([x - r, y - r, x + r, y + r], fill="#06d6a0")
    return image


def horizon():
    image, draw = canvas("#264653")
    draw.rectangle([0, S * 0.62, S, S * 0.66], fill="#f4a261")
    return image


def cone():
    return pixels(lambda x, y: mix((42, 181, 125), (131, 86, 246), abs(math.atan2(y - 0.5, x - 0.5)) / math.pi))


def halves():
    image, draw = canvas("#b5179e")
    draw.polygon([(S, 0), (S, S), (0, S)], fill="#4361ee")
    return image


def slanted():
    image, draw = canvas("#ef476f")
    w = S / 12
    for k in range(-14, 14, 2):
        draw.polygon([(k * w, 0), ((k + 1) * w, 0), ((k + 1) * w + S, S), (k * w + S, S)], fill="#ffd166")
    return image


# artist, album, year, genre, cover, tracks (title, seconds)
ALBUMS = [
    ("Amber Waves", "Morning Tide", 2024, "Ambient", rings, [("First Light", 227), ("High Water", 264), ("Haze", 301)]),
    ("Amber Waves", "Sunrise", 2015, "Ambient", half_sun, [("Sunrise", 324), ("Harbor", 191)]),
    ("Anna Rivers Trio", "Roots", 2019, "Jazz", glow, [("Roots", 316), ("Downstream", 353)]),
    ("Beacon", "Grid", 2024, "Electronic", grid, [("Sleeping City", 228), ("Avenue", 265)]),
    ("Breeze Quartet", "Slow Time", 2018, "Jazz", lambda: stripes("#ff006e", "#3a0ca3", 19), [("Slow Time", 198), ("Three O'Clock Coffee", 235)]),
    ("Electric Andes", "Southern Winds", 2021, "Folk", dusk, [("Southern Winds", 338), ("Salt Flats", 214)]),
    ("Paper Lanterns", "Carousel", 2020, "Indie", slanted, [("Carousel", 247), ("Ferris Wheel", 284)]),
    ("Polar Club", "Low Lights", 2017, "Electronic", dots, [("Low Lights", 251), ("Last Train", 288)]),
    ("Polar Club", "Neon Nights", 2023, "Electronic", horizon, [("Neon Nights", 205), ("Afterparty", 242)]),
    ("Synthia", "Eclipse", 2022, "Synthwave", cone, [("Eclipse", 279), ("Corona", 316)]),
    ("Synthia", "Orbit", 2025, "Synthwave", halves, [("Orbit", 233), ("Apogee", 270)]),
    ("Tidewater", "Shoreline", 2016, "Indie", lambda: stripes("#e8e6df", "#1d2d44", 17), [("Shoreline", 219), ("Driftwood", 256)]),
]
PLAYLISTS = {
    "Focus": ("Roots", "Grid", "Shoreline"),
    "Sunday Morning": ("Morning Tide", "Slow Time"),
    "Road Trip": ("Southern Winds", "Orbit", "Carousel"),
}


def music():
    """ffmpeg's expression for 8 s that repeat: four chords, bass, kick, hats
    and snare, loud enough to move the visualizer."""
    chords = [(0, 4, 7, 11), (-3, 0, 4, 7), (5, 9, 12, 16), (7, 11, 14, 17)]

    def note(k, down=1):  # the k-th note of the bar's chord, a whole number of cycles in 8 s
        return "(" + "+".join(f"{round(293.66 / down * 2 ** (c[k] / 12) * 8) / 8}*eq(ld(0),{i})" for i, c in enumerate(chords)) + ")"

    chord = "+".join(f"{1 / h ** 1.1:.3f}*(" + "+".join(f"sin(ld(5)*{h}*{note(k)})" for k in range(4)) + ")" for h in (1, 2, 4, 7))
    return (
        "st(0,floor(t/2));st(1,mod(t,2));st(2,mod(t,.5));st(3,mod(t,.25));st(4,mod(t+.5,1));st(5,2*PI*t);st(6,2*random(7)-1);"
        f".07*min(1,ld(1)/.03)*exp(-ld(1)*.5)*({chord})"
        f"+.28*exp(-ld(2)*3)*sin(ld(5)*{note(0, 4)})"
        "+.36*sin(2*PI*50*ld(2)+6*exp(-ld(2)*30))*exp(-ld(2)*9)"
        "+ld(6)*(.09*exp(-ld(3)*45)+.11*exp(-ld(4)*16))"
    )


def ff(*args):
    subprocess.run(["ffmpeg", "-nostdin", "-loglevel", "error", "-y", *args], check=True)


def track(job):
    path, first, hi_res, seconds, tags = job
    rate = 96000 if hi_res else 44100
    if first:
        loop = path.with_suffix(".wav")
        ff("-f", "lavfi", "-i", f"aevalsrc={music().replace(',', chr(92) + ',').replace(';', chr(92) + ';')}:s={rate}:d=8", "-c:a", "pcm_f32le", str(loop))
        source = ("-stream_loop", "-1", "-i", str(loop), "-af", f"pan=stereo|c0=c0|c1=c0,afade=t=in:d=2,afade=t=out:st={seconds - 3}:d=3,alimiter=limit=.9")
    else:
        source = ("-f", "lavfi", "-i", f"anullsrc=r={rate}:cl=stereo")
    ff(*source, "-t", str(seconds), "-ar", str(rate), "-c:a", "flac", "-sample_fmt", "s32" if hi_res else "s16",
       *(("-bits_per_raw_sample", "24") if hi_res else ()),
       *(x for k, v in tags.items() for x in ("-metadata", f"{k}={v}")), str(path))
    if first:
        loop.unlink()


def make():
    stamp = OUT / ".version"
    if stamp.exists() and stamp.read_text() == VERSION:
        return
    jobs = []
    for artist, album, year, genre, cover, titles in ALBUMS:
        folder = OUT / artist / album
        folder.mkdir(parents=True, exist_ok=True)
        cover().resize((N, N), Image.LANCZOS).save(folder / "cover.jpg", quality=94, subsampling=0)
        for t, (title, seconds) in enumerate(titles, 1):
            tags = dict(title=title, artist=artist, album=album, album_artist=artist, genre=genre, track=t, date=year)
            jobs.append((folder / f"{t:02d} - {title}.flac", not jobs, len(jobs) % 2 == 0, seconds, tags))
    with ThreadPoolExecutor(4) as pool:
        list(pool.map(track, jobs))
    stamp.write_text(VERSION)


def main():
    make()
    args = sys.argv[1:]
    if args[:1] == ["--profile"]:
        data = Path(args[1]) / "data/sonkore"
        lib = data / "library.json"
        lib.write_text(json.dumps({**json.loads(lib.read_text()), "folders": [str(OUT)], "tracks": []}))
        files = sorted(OUT.rglob("*.flac"))
        lists = [{"name": name, "tracks": [str(f) for f in files if f.parent.name in albums]} for name, albums in PLAYLISTS.items()]
        (data / "playlists.json").write_text(json.dumps(lists))
    print(OUT)


if __name__ == "__main__":
    main()
