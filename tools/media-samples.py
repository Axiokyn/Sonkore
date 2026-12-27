#!/usr/bin/env python3
"""Compares how Sonkore and ffmpeg decode the files given (samples found
anywhere: conformance sets, a music folder), and checks every seek:

    cargo build --profile fast -p sonkore-media --example check
    python3 -I tools/media-samples.py CHECK FILE ...

CHECK is the example's program. Prints what differs and a count (all, with
SAMPLES=-v); what ffmpeg gives is written to a temporary folder next to `target` and removed."""

import os
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor


# Where the codec's own library is there: ffmpeg's decoders are not always right.
OFFICIAL = {"vorbis": ["-c:a", "libvorbis"], "opus": ["-request_sample_fmt", "flt", "-c:a", "libopus"]}


def one(check, folder, path):
    reference = os.path.join(folder, f"{abs(hash(path))}.f64")
    probe = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "a:0", "-show_entries", "stream=codec_name",
                            "-of", "csv=p=0", path], capture_output=True, text=True)
    codec = (probe.stdout.split() or [""])[0].strip(",")
    # (The compression that comes with AC-3 is for the listener to choose.)
    before = ["-drc_scale", "0"] if codec in ("ac3", "eac3") else OFFICIAL.get(codec, [])
    made = subprocess.run(["ffmpeg", "-nostdin", "-loglevel", "error", "-y", *before, "-i", path,
                           "-map", "0:a:0",
                           "-c:a", "pcm_f64le", "-f", "f64le", reference], capture_output=True, text=True)
    there = os.path.exists(reference) and os.path.getsize(reference) > 0
    if there and codec.startswith("musepack"):
        # ffmpeg leaves in what comes out before the sound; and what is noise
        # for it is louder than the format's own.
        with open(reference, "rb+") as f:
            data = f.read()[481 * 16:]
            f.seek(0)
            f.write(data)
            f.truncate()
    link = os.path.join(folder, f"{abs(hash(path))}{os.path.splitext(path)[1]}")
    # (Its name may have an equals sign.)
    os.symlink(os.path.abspath(path), link)
    argument = f"{link}={reference}" if there else link
    try:
        done = subprocess.run([check, argument], capture_output=True, text=True, timeout=100)
        line = (done.stdout + done.stderr).strip().splitlines()[0]
        line = line.replace(os.path.basename(link), path)
    except subprocess.TimeoutExpired:
        line = f"SLOW {path}"
    except IndexError:
        line = f"DIED {path}"
    if there:
        os.remove(reference)
    os.remove(link)
    if not there:
        line += f" (ffmpeg: {made.stderr.strip().splitlines()[0][:80] if made.stderr.strip() else 'nothing'})"
    return line


def main():
    check, files = sys.argv[1], sys.argv[2:]
    os.makedirs("target/tmp", exist_ok=True)
    with tempfile.TemporaryDirectory(dir=os.path.realpath("target/tmp")) as folder:
        with ThreadPoolExecutor(8) as pool:
            lines = list(pool.map(lambda path: one(check, folder, path), files))
    good = sum(line.startswith("ok") for line in lines)
    for line in lines:
        if not line.startswith("ok") or "-v" in os.environ.get("SAMPLES", ""):
            print(line)
    print(f"{good} of {len(lines)} the same")


main()
