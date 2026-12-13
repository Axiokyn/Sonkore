#!/usr/bin/env python3
"""A library of many albums with covers, to see what the covers cost in
memory: 400 albums of one 1 s FLAC each, with a 3000 x 3000 JPEG cover
embedded (20 different ones; real ones are that big, and decoding them is
what left glibc's arenas full), in target/ui-live/caratulas (made once, ~15 s).

    tools/caratulas.py                  makes it, prints the folder
    tools/caratulas.py --biblioteca DIR also makes it the only folder of the
                                        ui-live profile DIR (library.json)

401 tracks in all (the base FLAC is one too). escenarios/memoria-caratulas.txt
scrolls the album grid with it and checks the memory (tools/memoria.py).
"""
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
OUT = REPO / "target" / "ui-live" / "caratulas"
VERSION = "2"
ALBUMS = 400


def ff(*args):
    subprocess.run(["ffmpeg", "-nostdin", "-loglevel", "error", "-y", *args], check=True)


def make():
    stamp = OUT / ".version"
    if stamp.exists() and stamp.read_text() == VERSION:
        return
    OUT.parent.mkdir(parents=True, exist_ok=True)
    # Made aside and renamed: several scenarios start at once (ui-live --hilos).
    work = Path(tempfile.mkdtemp(prefix="caratulas-", dir=OUT.parent))
    covers = []
    for i in range(20):
        c = work / f"c{i}.jpg"
        c0, c1 = (i * 1234567) % 0xFFFFFF, (i * 7654321) % 0xFFFFFF
        ff("-f", "lavfi", "-i", f"gradients=s=3000x3000:c0=0x{c0:06x}:c1=0x{c1:06x}:n=2:d=1:seed={i}",
           "-frames:v", "1", str(c))
        covers.append(c)
    base = work / "base.flac"
    ff("-f", "lavfi", "-i", "anullsrc=r=44100:cl=stereo", "-t", "1", "-c:a", "flac", str(base))
    for a in range(ALBUMS):
        folder = work / f"Artista {a:03d}" / f"Album {a:03d}"
        folder.mkdir(parents=True)
        ff("-i", str(base), "-i", str(covers[a % len(covers)]), "-map", "0:a", "-map", "1:v",
           "-c:a", "copy", "-c:v", "copy", "-disposition:v", "attached_pic",
           "-metadata", f"title=Pista {a}", "-metadata", f"artist=Artista {a:03d}",
           "-metadata", f"album=Album {a:03d}", "-metadata", f"album_artist=Artista {a:03d}",
           str(folder / "01.flac"))
    (work / ".version").write_text(VERSION)
    if stamp.exists() and stamp.read_text() == VERSION:
        shutil.rmtree(work)  # another run made it meanwhile
        return
    if OUT.exists():
        shutil.rmtree(OUT)
    try:
        os.rename(work, OUT)
    except OSError:
        shutil.rmtree(work)  # another run renamed its own first


def main():
    make()
    args = sys.argv[1:]
    if args[:1] == ["--biblioteca"]:
        lib = Path(args[1]) / "data/sonkore/library.json"
        data = json.loads(lib.read_text())
        data.update(folders=[str(OUT)], tracks=[])
        lib.write_text(json.dumps(data))
    print(OUT)


if __name__ == "__main__":
    main()
