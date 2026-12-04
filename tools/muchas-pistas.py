#!/usr/bin/env python3
"""One folder of many short tracks, for lists that scroll a long way (the
mini player's list with a few hundred rows): 200 FLACs of 1 s of silence,
"001.flac"..."200.flac", in target/ui-live/muchas (made once, <1 s).

    tools/muchas-pistas.py                  makes it, prints the folder
    tools/muchas-pistas.py --biblioteca DIR also makes it the only folder of
                                            the ui-live profile DIR (library.json)
"""
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
OUT = REPO / "target" / "ui-live" / "muchas"
VERSION = "1"
TRACKS = 200


def make():
    stamp = OUT / ".version"
    if stamp.exists() and stamp.read_text() == VERSION:
        return
    OUT.parent.mkdir(parents=True, exist_ok=True)
    # Made aside and renamed: several scenarios start at once (ui-live --hilos).
    work = Path(tempfile.mkdtemp(prefix="muchas-", dir=OUT.parent))
    base = work / "base.flac"
    subprocess.run(["ffmpeg", "-nostdin", "-loglevel", "error", "-y", "-f", "lavfi",
                    "-i", "anullsrc=r=44100:cl=stereo", "-t", "1", "-c:a", "flac", str(base)], check=True)
    for i in range(1, TRACKS + 1):
        shutil.copyfile(base, work / f"{i:03d}.flac")
    base.unlink()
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
