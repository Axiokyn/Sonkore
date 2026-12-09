#!/usr/bin/env python3
"""Two big hi-res tracks, to see what Play from memory costs in RAM: FLAC
24-bit 96 kHz, 4 min of noise each (~64 MB, it barely compresses), in
target/ui-live/pistas-grandes (made once, ~2 s). Prints the two paths.

    tools/pistas-grandes.py

escenarios/memoria-pistas.txt plays them (argumentos) and checks the memory
(tools/memoria.py).
"""
import os
import shutil
import subprocess
import tempfile
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
OUT = REPO / "target" / "ui-live" / "pistas-grandes"
VERSION = "1"


def make():
    stamp = OUT / ".version"
    if stamp.exists() and stamp.read_text() == VERSION:
        return
    OUT.parent.mkdir(parents=True, exist_ok=True)
    # Made aside and renamed: several scenarios start at once (ui-live --hilos).
    work = Path(tempfile.mkdtemp(prefix="pistas-grandes-", dir=OUT.parent))
    for i in (1, 2):
        subprocess.run(["ffmpeg", "-nostdin", "-loglevel", "error", "-y", "-f", "lavfi",
                        "-i", f"anoisesrc=r=96000:a=0.3:seed={i}", "-ac", "2", "-t", "240",
                        "-c:a", "flac", "-sample_fmt", "s32", "-bits_per_raw_sample", "24",
                        str(work / f"{i}.flac")], check=True)
    (work / ".version").write_text(VERSION)
    if stamp.exists() and stamp.read_text() == VERSION:
        shutil.rmtree(work)  # another run made them meanwhile
        return
    if OUT.exists():
        shutil.rmtree(OUT)
    try:
        os.rename(work, OUT)
    except OSError:
        shutil.rmtree(work)  # another run renamed its own first


if __name__ == "__main__":
    make()
    print(OUT / "1.flac", OUT / "2.flac")
